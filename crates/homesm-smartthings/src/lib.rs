//! homesm-smartthings: the SmartThings module (id `smartthings`), for the
//! devices of a person's SmartThings home through Samsung's SmartThings API.
//!
//! The person signs in on SmartThings' own page (OAuth 2.0, the
//! authorization code with PKCE, `homesm_oauth::oauth`) and chooses one of
//! their locations; the module reads the location's devices and their
//! status, keeps the tokens in `secrets.json` and renews them on an exact
//! timer, and gets every change through SmartThings' event stream (a
//! subscription read as server-sent events). Commands go to SmartThings and
//! are confirmed by the event that reports the new state
//! (`docs/modules/smartthings.md`).

mod api;
#[cfg(test)]
mod broken_tests;
mod model;
mod store;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::Duration;

use homesm_base::Data;
use homesm_modkit::https::Client;
use homesm_modkit::{Args, Notifier, Request};
use homesm_oauth::oauth::{self, App, SecretIn, Started, TokenError, Tokens};
use homesm_oauth::{Secret, setting};
use homesm_protocol::{
    Availability, Choice, Device, Health, HealthState, Identifier, ModuleInfo, Network, NetworkState,
    OpState, Operation, RpcError, SetupFlow, SetupStep, Step, code, connects, purpose,
};
use serde_json::{Value as Json, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::api::ApiError;
use crate::model::{Expect, Status};
use crate::store::{Known, Secrets, Store};

/// The project's registration with SmartThings, when HomeSM is built with it.
const CLIENT_ID: Option<&str> = option_env!("HOMESM_SMARTTHINGS_CLIENT_ID");
const CLIENT_SECRET: Option<&str> = option_env!("HOMESM_SMARTTHINGS_CLIENT_SECRET");
const REDIRECT_URI: Option<&str> = option_env!("HOMESM_SMARTTHINGS_REDIRECT_URI");
/// The page that shows the code SmartThings gives back.
pub const DEFAULT_REDIRECT: &str = "https://home-sm.com/signed-in/";

/// Commands waiting for their outcome, at most.
const MAX_PENDING: usize = 64;
/// Commands being sent at once, at most.
const MAX_SENDING: usize = 16;
/// The longest a command's outcome is waited for.
const MAX_WAIT: Duration = Duration::from_secs(60);
/// Open set-up conversations, and how long one left alone lasts.
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
/// Waits before the device list, or a renewal, is tried again: 1, 5, 15,
/// then 60 minutes.
const RETRY: [u64; 4] = [60, 300, 900, 3600];
/// Waits before the event stream is opened again: 1 s doubling to 60 s,
/// from 1 s again after a stream that lasted five minutes.
const STREAM_BACKOFF_MAX: Duration = Duration::from_secs(60);
const STREAM_SETTLED: Duration = Duration::from_secs(300);
/// Nothing heard on the event stream for this long ends it (SmartThings
/// sends a keep-alive well within it).
const STREAM_SILENCE: Duration = Duration::from_secs(120);
/// Jobs waiting for the worker, at most.
const JOBS: usize = 16;

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("smartthings", "SmartThings", env!("CARGO_PKG_VERSION"))
        .offers(&["setup"])
        .setup(vec![
            SetupFlow::new("sign_in", "Sign in with SmartThings").purpose(purpose::ADD),
            SetupFlow::new("sign_out", "Sign out of SmartThings"),
        ])
        .connects(&[connects::SERVICE])
        .brands(&["SmartThings", "Samsung SmartThings", "Samsung", "Aeotec"])
}

/// Where the module reaches SmartThings and how it is registered there:
/// the defaults and the project's registration, or what the tests give.
#[derive(Debug, Clone)]
pub struct Options {
    pub api: String,
    pub authorize: String,
    pub token: String,
    pub client_id: String,
    pub client_secret: Option<String>,
    pub redirect: String,
    /// For tests: renew the access token this long after it was given.
    pub renew_after_ms: Option<i64>,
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
            api: arg("--api-url").unwrap_or_else(|| api::API.to_owned()),
            authorize: arg("--authorize-url").unwrap_or_else(|| api::AUTHORIZE.to_owned()),
            token: arg("--token-url").unwrap_or_else(|| api::TOKEN.to_owned()),
            client_id: arg("--client-id")
                .or_else(|| setting("HOMESM_SMARTTHINGS_CLIENT_ID", CLIENT_ID))
                .unwrap_or_default(),
            client_secret: arg("--client-secret")
                .or_else(|| setting("HOMESM_SMARTTHINGS_CLIENT_SECRET", CLIENT_SECRET)),
            redirect: arg("--redirect-uri")
                .or_else(|| setting("HOMESM_SMARTTHINGS_REDIRECT_URI", REDIRECT_URI))
                .unwrap_or_else(|| DEFAULT_REDIRECT.to_owned()),
            renew_after_ms: arg("--renew-after-ms").and_then(|v| v.parse().ok()),
        }
    }

    fn app(&self) -> Option<App> {
        (!self.client_id.is_empty()).then(|| App {
            maker: "SmartThings",
            client_id: self.client_id.clone(),
            client_secret: self.client_secret.clone().map(Secret::new),
            secret_in: SecretIn::Basic,
            authorize_url: self.authorize.clone(),
            token_url: self.token.clone(),
            device_url: None,
            redirect_uri: self.redirect.clone(),
            scopes: api::SCOPES.iter().map(|s| (*s).to_owned()).collect(),
        })
    }
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("smartthings");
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

// ------------------------------------------------------------ the worker

enum Job {
    Exchange {
        flow: String,
        code: String,
        verifier: Secret,
    },
    Refresh {
        refresh: Secret,
    },
    Sync {
        token: Secret,
        location: String,
        only: Option<String>,
    },
    Subscribe {
        token: Secret,
        location: String,
        installed_app: String,
        old: Option<String>,
    },
    Unsubscribe {
        token: Secret,
        id: String,
    },
}

/// What a sign-in gives: the tokens, the installed app and the locations.
type SignedIn = (Tokens, String, Vec<(String, String)>);

/// A device as the list gives it.
struct Listed {
    known: Known,
    label: Option<String>,
    status: Status,
    online: bool,
}

enum Note {
    Opened,
    Event(String, Json),
    Ended(String),
}

enum Done {
    Exchanged {
        flow: String,
        result: Result<SignedIn, String>,
    },
    Refreshed(Result<Tokens, TokenError>),
    Synced {
        only: Option<String>,
        result: Result<Vec<Listed>, ApiError>,
    },
    Subscribed(Result<(String, String), ApiError>),
    Sent {
        op: String,
        result: Result<Vec<String>, ApiError>,
    },
    Stream {
        generation: u64,
        note: Note,
    },
}

/// Does the module's requests to SmartThings one at a time, each round on
/// a client of its own.
async fn worker(opts: Options, mut jobs: mpsc::Receiver<Job>, done: mpsc::Sender<Done>) {
    while let Some(job) = jobs.recv().await {
        let c = Client::new(vec!["api.smartthings.com".into()]);
        let base = opts.api.as_str();
        let d = match job {
            Job::Exchange { flow, code, verifier } => {
                let result = match opts.app() {
                    None => Err("Signing in is not available in this build".into()),
                    Some(app) => match api::exchange(&c, &app, &code, &verifier).await {
                        Err(e) => Err(e.to_string()),
                        Ok((t, None)) => {
                            let _ = t;
                            Err(
                                "SmartThings did not say which app the sign-in installed. Start again."
                                    .into(),
                            )
                        }
                        Ok((t, Some(installed))) => match api::locations(&c, base, &t.access).await {
                            Ok(l) => Ok((t, installed, l)),
                            Err(e) => Err(e.to_string()),
                        },
                    },
                };
                Done::Exchanged { flow, result }
            }
            Job::Refresh { refresh } => match opts.app() {
                None => Done::Refreshed(Err(TokenError::Failed("no client id".into()))),
                Some(app) => Done::Refreshed(app.refresh(&c, &refresh).await),
            },
            Job::Sync {
                token,
                location,
                only,
            } => {
                let result = sync(&c, base, &token, &location, only.as_deref()).await;
                Done::Synced { only, result }
            }
            Job::Subscribe {
                token,
                location,
                installed_app,
                old,
            } => {
                if let Some(old) = old {
                    let _ = api::unsubscribe(&c, base, &token, &old).await;
                }
                Done::Subscribed(api::subscribe(&c, base, &token, &location, &installed_app).await)
            }
            Job::Unsubscribe { token, id } => {
                let _ = api::unsubscribe(&c, base, &token, &id).await;
                continue;
            }
        };
        if done.send(d).await.is_err() {
            break;
        }
    }
}

/// The device list (or one device), each with its status and health.
async fn sync(
    c: &Client,
    base: &str,
    token: &Secret,
    location: &str,
    only: Option<&str>,
) -> Result<Vec<Listed>, ApiError> {
    let raw = match only {
        Some(id) => vec![api::device(c, base, token, id).await?],
        None => api::devices(c, base, token, location).await?,
    };
    let mut out = Vec::new();
    for v in raw {
        let Some(known) = model::known(&v) else { continue };
        if v.get("locationId")
            .and_then(Json::as_str)
            .is_some_and(|l| l != location)
        {
            continue;
        }
        let status = model::parse_status(&api::status(c, base, token, &known.id).await?);
        let online = api::online(c, base, token, &known.id).await.unwrap_or(true);
        let label = v
            .get("label")
            .and_then(Json::as_str)
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(|l| l.chars().take(60).collect());
        out.push(Listed {
            known,
            label,
            status,
            online,
        });
    }
    Ok(out)
}

/// Reads the event stream until it ends.
async fn stream(url: String, token: Secret, generation: u64, tx: mpsc::Sender<Done>) {
    let c = Client::new(Vec::new());
    let note = |note| Done::Stream { generation, note };
    let mut s = match api::open_stream(&c, &url, &token).await {
        Ok(s) => s,
        Err(e) => {
            let _ = tx.send(note(Note::Ended(e.to_string()))).await;
            return;
        }
    };
    if tx.send(note(Note::Opened)).await.is_err() {
        return;
    }
    let mut sse = api::Sse::default();
    let why = loop {
        match tokio::time::timeout(STREAM_SILENCE, s.next()).await {
            Err(_) => break format!("nothing heard for {} s", STREAM_SILENCE.as_secs()),
            Ok(None) => break "SmartThings closed the event stream".to_owned(),
            Ok(Some(Err(e))) => break e,
            Ok(Some(Ok(bytes))) => {
                for (event, data) in sse.feed(&bytes) {
                    let v = serde_json::from_str(&data).unwrap_or(Json::String(data));
                    if tx.send(note(Note::Event(event, v))).await.is_err() {
                        return;
                    }
                }
            }
        }
    };
    let _ = tx.send(note(Note::Ended(why))).await;
}

async fn send_command(
    opts: Options,
    token: Secret,
    op: String,
    device: String,
    commands: Vec<Json>,
    tx: mpsc::Sender<Done>,
) {
    let c = Client::new(vec!["api.smartthings.com".into()]);
    let result = api::command(&c, &opts.api, &token, &device, &commands).await;
    let _ = tx.send(Done::Sent { op, result }).await;
}

// ------------------------------------------------------------ the module

struct Dev {
    known: Known,
    status: Status,
    online: bool,
    kind: Option<&'static str>,
    /// The values last sent, by part, capability and value.
    sent: BTreeMap<(String, &'static str, &'static str), Data>,
}

enum FlowState {
    Answer(Started),
    Exchanging,
    Location {
        tokens: Tokens,
        installed: String,
        locations: Vec<(String, String)>,
    },
    Listing,
    Confirm,
    Failed,
    Ended,
}

struct Flow {
    state: FlowState,
    at: Instant,
}

struct Pending {
    op: String,
    device: String,
    expect: Vec<Expect>,
    until: Instant,
    accepted: bool,
}

struct Module {
    notifier: Notifier,
    dir: PathBuf,
    opts: Options,
    secrets: Secrets,
    store: Store,
    broken: Option<String>,
    devices: BTreeMap<String, Dev>,
    flows: HashMap<String, Flow>,
    pending: Vec<Pending>,
    sending: usize,
    jobs: mpsc::Sender<Job>,
    done_tx: mpsc::Sender<Done>,
    done_rx: mpsc::Receiver<Done>,
    worker: JoinHandle<()>,
    // The device list.
    want_sync: bool,
    syncing: bool,
    sync_failures: usize,
    sync_at: Option<Instant>,
    // The event stream.
    want_stream: bool,
    subscribing: bool,
    stream: Option<JoinHandle<()>>,
    generation: u64,
    opened_at: Option<Instant>,
    backoff: Duration,
    stream_at: Option<Instant>,
    sync_on_open: bool,
    // The tokens.
    renewing: bool,
    renew_failures: usize,
    renew_at: Option<Instant>,
    /// SmartThings refused the sign-in: the person signs in again.
    refused: Option<String>,
    cloud: (NetworkState, Option<String>),
    events: (NetworkState, Option<String>),
    last_health: Option<Health>,
}

fn at_ms(ms: i64) -> Instant {
    let now = homesm_base::time::now_ms();
    Instant::now() + Duration::from_millis(ms.saturating_sub(now).max(0) as u64)
}

fn answer_step(url: &str, error: Option<&str>) -> Step {
    let text = "Open SmartThings' sign-in page, sign in with your Samsung account, choose the location to share \
                and allow HomeSM. SmartThings then sends you to a page that shows a code: copy the code, or that \
                page's whole address, and paste it here.";
    let text = match error {
        Some(e) => format!("{e}\n\n{text}"),
        None => text.to_owned(),
    };
    Step::form(
        "Sign in with SmartThings",
        Some(text),
        json!({
            "type": "object",
            "required": ["answer"],
            "properties": {
                "answer": {"type": "string", "title": "The code or the page's address", "minLength": 1, "maxLength": 2048}
            }
        }),
    )
    .with_link(url, "Open SmartThings' sign-in page")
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
        let (done_tx, done_rx) = mpsc::channel(64);
        let worker = tokio::spawn(worker(opts.clone(), jobs_rx, done_tx.clone()));
        Module {
            notifier,
            dir,
            opts,
            secrets,
            store,
            broken,
            devices: BTreeMap::new(),
            flows: HashMap::new(),
            pending: Vec::new(),
            sending: 0,
            jobs,
            done_tx,
            done_rx,
            worker,
            want_sync: false,
            syncing: false,
            sync_failures: 0,
            sync_at: None,
            want_stream: false,
            subscribing: false,
            stream: None,
            generation: 0,
            opened_at: None,
            backoff: Duration::from_secs(1),
            stream_at: None,
            sync_on_open: false,
            renewing: false,
            renew_failures: 0,
            renew_at: None,
            refused: None,
            cloud: (NetworkState::Stopped, Some("Not signed in".into())),
            events: (NetworkState::Stopped, None),
            last_health: None,
        }
    }

    fn signed_in(&self) -> bool {
        self.secrets.tokens.is_some() && !self.secrets.location.is_empty()
    }

    fn start(&mut self) {
        if let Some(why) = &self.broken {
            tracing::warn!("{why}");
        }
        for k in self.store.devices.clone() {
            let st = Status::new();
            if let Some((kind, _)) = model::plan(&k, &st) {
                self.devices.insert(
                    k.id.clone(),
                    Dev {
                        known: k,
                        status: st,
                        online: true,
                        kind,
                        sent: BTreeMap::new(),
                    },
                );
            }
        }
        // Devices come back at once, as they were; their values follow.
        for id in self.devices.keys().cloned().collect::<Vec<_>>() {
            self.show(&id, None, Availability::Unknown);
        }
        if self.signed_in() && self.broken.is_none() {
            self.cloud = (NetworkState::Starting, None);
            self.want_sync = true;
            self.want_stream = true;
            self.schedule_renewal();
        }
        tracing::info!("{} devices", self.devices.len());
        self.kick();
        self.health();
    }

    fn save(&self) {
        if self.broken.is_some() {
            return;
        }
        if let Err(e) = store::save(&self.dir, &self.store) {
            tracing::warn!("writing {} failed: {e}", store::FILE);
        }
        if let Err(e) = store::save_secrets(&self.dir, &self.secrets) {
            tracing::warn!("writing the secrets failed: {e}");
        }
    }

    fn schedule_renewal(&mut self) {
        self.renew_at = self
            .secrets
            .tokens
            .as_ref()
            .map(|t| match self.opts.renew_after_ms {
                Some(ms) => at_ms(self.secrets.issued_at + ms),
                None => at_ms(t.renew_at(self.secrets.issued_at)),
            });
    }

    /// The access token, while it is valid.
    fn token(&self) -> Option<Secret> {
        let t = self.secrets.tokens.as_ref()?;
        (t.expires_at > homesm_base::time::now_ms() + 30_000).then(|| t.access.clone())
    }

    /// Starts what is wanted and can start now.
    fn kick(&mut self) {
        if !self.signed_in() || self.refused.is_some() || self.broken.is_some() {
            return;
        }
        let now = Instant::now();
        let token = self.token();
        let due = |at: Option<Instant>| at.is_none_or(|t| t <= now);
        let renew_due =
            self.renew_at.is_some_and(|t| t <= now) || (token.is_none() && self.renew_at.is_none());
        if !self.renewing && renew_due {
            let Some(refresh) = self.secrets.tokens.as_ref().and_then(|t| t.refresh.clone()) else {
                self.refuse("SmartThings gave no way to renew the sign-in".into());
                return;
            };
            if self.jobs.try_send(Job::Refresh { refresh }).is_ok() {
                self.renewing = true;
                self.renew_at = None;
            } else {
                self.renew_at = Some(now + Duration::from_secs(1));
            }
        }
        let Some(token) = token else { return };
        if self.want_sync && !self.syncing && due(self.sync_at) {
            let job = Job::Sync {
                token: token.clone(),
                location: self.secrets.location.clone(),
                only: None,
            };
            if self.jobs.try_send(job).is_ok() {
                self.syncing = true;
                self.want_sync = false;
            }
        }
        if self.want_stream && !self.subscribing && self.stream.is_none() && due(self.stream_at) {
            let job = Job::Subscribe {
                token,
                location: self.secrets.location.clone(),
                installed_app: self.secrets.installed_app.clone(),
                old: self.store.subscription.clone(),
            };
            if self.jobs.try_send(job).is_ok() {
                self.subscribing = true;
                self.want_stream = false;
                self.events = (NetworkState::Starting, None);
            }
        }
    }

    fn refuse(&mut self, why: String) {
        tracing::warn!("signed out by SmartThings: {why}");
        self.refused = Some(why);
        self.stop_stream();
        self.cloud = (
            NetworkState::Failed,
            Some("SmartThings ended the sign-in: Sign in with SmartThings again.".into()),
        );
    }

    fn stop_stream(&mut self) {
        if let Some(t) = self.stream.take() {
            t.abort();
        }
        self.generation += 1;
        self.opened_at = None;
        self.events = (NetworkState::Stopped, None);
    }

    // ------------------------------------------------------------ devices

    /// Sends the device to the core, with its name the first time.
    fn show(&mut self, id: &str, name: Option<String>, availability: Availability) {
        let Some(d) = self.devices.get(id) else { return };
        let Some((kind, parts)) = model::plan(&d.known, &d.status) else {
            return;
        };
        let k = &d.known;
        let dev = Device::new(
            id.to_owned(),
            vec![Identifier::new("vendor", format!("smartthings:{id}"))],
            availability,
            parts,
        )
        .maker(k.maker.clone())
        .model(k.model.clone())
        .model_id(k.model_id.clone())
        .kind(kind.map(str::to_owned))
        .suggested_name(name);
        self.notifier.device(dev);
    }

    /// Sends the values that changed, and an appliance's `finished`.
    fn report(&mut self, id: &str) {
        let Some(d) = self.devices.get_mut(id) else { return };
        for (part, cap, value, data) in model::readings(&d.known, &d.status) {
            let key = (part.clone(), cap, value);
            let before = d.sent.get(&key);
            if before == Some(&data) {
                continue;
            }
            let finished = cap == "operational_state"
                && value == "state"
                && data == Data::Text("finished".into())
                && before.is_some();
            self.notifier.value(id, &part, cap, value, data.clone());
            d.sent.insert(key, data);
            if finished {
                self.notifier
                    .event(id, &part, "operational_state", "finished", None);
            }
        }
    }

    fn listed(&mut self, only: Option<&str>, list: Vec<Listed>) {
        let mut seen = Vec::new();
        for l in list {
            let id = l.known.id.clone();
            let Some((kind, _)) = model::plan(&l.known, &l.status) else {
                continue;
            };
            seen.push(id.clone());
            let new = !self.devices.contains_key(&id);
            let changed = self
                .devices
                .get(&id)
                .is_none_or(|d| d.known != l.known || d.kind != kind);
            let online = l.online;
            match self.devices.get_mut(&id) {
                Some(d) => {
                    d.known = l.known;
                    d.status = l.status;
                    d.kind = kind;
                    d.online = online;
                }
                None => {
                    self.devices.insert(
                        id.clone(),
                        Dev {
                            known: l.known,
                            status: l.status,
                            online,
                            kind,
                            sent: BTreeMap::new(),
                        },
                    );
                }
            }
            let availability = if online {
                Availability::Online
            } else {
                Availability::Offline
            };
            if new || changed {
                self.show(&id, if new { l.label } else { None }, availability);
            } else {
                self.notifier.availability(&id, availability);
            }
            self.report(&id);
            self.confirm(&id);
        }
        if only.is_none() {
            let gone: Vec<String> = self
                .devices
                .keys()
                .filter(|id| !seen.contains(id))
                .cloned()
                .collect();
            for id in gone {
                self.remove(&id);
            }
        }
        self.store.devices = self.devices.values().map(|d| d.known.clone()).collect();
        self.save();
    }

    fn remove(&mut self, id: &str) {
        if self.devices.remove(id).is_some() {
            self.notifier.removed(id);
            tracing::info!("{id} left SmartThings");
        }
        self.store.devices.retain(|k| k.id != id);
    }

    // ------------------------------------------------------------ the stream

    fn stream_note(&mut self, generation: u64, note: Note) {
        if generation != self.generation {
            return;
        }
        match note {
            Note::Opened => {
                self.opened_at = Some(Instant::now());
                self.events = (NetworkState::Running, None);
                if self.sync_on_open {
                    self.sync_on_open = false;
                    self.want_sync = true;
                }
            }
            Note::Event(kind, v) => self.stream_event(&kind, &v),
            Note::Ended(why) => {
                self.stream = None;
                let lasted = self.opened_at.take().map(|t| t.elapsed());
                if lasted.is_some_and(|l| l >= STREAM_SETTLED) {
                    self.backoff = Duration::from_secs(1);
                }
                let wait = self.backoff;
                self.backoff = (self.backoff * 2).min(STREAM_BACKOFF_MAX);
                self.stream_at = Some(Instant::now() + wait);
                self.want_stream = true;
                self.sync_on_open = true;
                tracing::info!("the event stream ended: {why}");
                self.events = (
                    NetworkState::Failed,
                    Some(format!("{why}; tried again in {} s", wait.as_secs().max(1))),
                );
            }
        }
    }

    fn stream_event(&mut self, kind: &str, v: &Json) {
        match kind {
            "DEVICE_EVENT" => {
                let Some(e) = v.get("deviceEvent") else { return };
                let s = |k: &str| e.get(k).and_then(Json::as_str).unwrap_or_default();
                let (id, comp, cap, attr) =
                    (s("deviceId"), s("componentId"), s("capability"), s("attribute"));
                let Some(value) = e.get("value") else { return };
                let Some(d) = self.devices.get_mut(id) else { return };
                let id = id.to_owned();
                if cap == "button" && attr == "button" {
                    if let Some((event, count)) = value.as_str().and_then(model::button_event) {
                        let data =
                            count.map(|n| BTreeMap::from([("count".to_owned(), Data::Number(f64::from(n)))]));
                        self.notifier
                            .event(&id, &model::part_id(comp), "button", event, data);
                    }
                    return;
                }
                model::apply(
                    &mut d.status,
                    comp,
                    cap,
                    attr,
                    value,
                    e.get("unit").and_then(Json::as_str),
                );
                if !d.online {
                    d.online = true;
                    self.notifier.availability(&id, Availability::Online);
                }
                self.report(&id);
                self.confirm(&id);
            }
            "DEVICE_LIFECYCLE_EVENT" => {
                let Some(e) = v.get("deviceLifecycleEvent") else {
                    return;
                };
                let id = e
                    .get("deviceId")
                    .and_then(Json::as_str)
                    .unwrap_or_default()
                    .to_owned();
                match e.get("lifecycle").and_then(Json::as_str) {
                    Some("DELETE") => {
                        self.remove(&id);
                        self.save();
                    }
                    Some("CREATE" | "UPDATE") if !id.is_empty() => {
                        if let Some(token) = self.token() {
                            let _ = self.jobs.try_send(Job::Sync {
                                token,
                                location: self.secrets.location.clone(),
                                only: Some(id),
                            });
                        }
                    }
                    _ => {}
                }
            }
            "DEVICE_HEALTH_EVENT" => {
                let Some(e) = v.get("deviceHealthEvent") else {
                    return;
                };
                let id = e.get("deviceId").and_then(Json::as_str).unwrap_or_default();
                let online = e.get("status").and_then(Json::as_str) == Some("ONLINE");
                if let Some(d) = self.devices.get_mut(id)
                    && d.online != online
                {
                    d.online = online;
                    self.notifier.availability(
                        id,
                        if online {
                            Availability::Online
                        } else {
                            Availability::Offline
                        },
                    );
                }
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ results

    fn done(&mut self, d: Done) {
        match d {
            Done::Exchanged { flow, result } => self.exchanged(&flow, result),
            Done::Refreshed(r) => {
                self.renewing = false;
                match r {
                    Ok(t) => {
                        self.secrets.tokens = Some(t);
                        self.secrets.issued_at = homesm_base::time::now_ms();
                        self.renew_failures = 0;
                        // The tests' early renewal is the first one only.
                        self.opts.renew_after_ms = None;
                        self.schedule_renewal();
                        self.save();
                        // The stream was opened with the old token: open it
                        // again with the new one, and read what it missed.
                        if self.stream.is_some() || self.subscribing {
                            self.stop_stream();
                            self.want_stream = true;
                            self.stream_at = None;
                            self.sync_on_open = true;
                        }
                        if self.cloud.0 != NetworkState::Running && !self.syncing {
                            self.want_sync = true;
                        }
                        tracing::info!("the sign-in was renewed");
                    }
                    Err(TokenError::Refused(why)) => self.refuse(why),
                    Err(TokenError::Failed(why)) => {
                        let wait = RETRY[self.renew_failures.min(RETRY.len() - 1)];
                        self.renew_failures += 1;
                        self.renew_at = Some(Instant::now() + Duration::from_secs(wait));
                        if self.token().is_none() {
                            self.cloud = (
                                NetworkState::Failed,
                                Some(format!(
                                    "the sign-in could not be renewed: {why}; tried again in {} minutes",
                                    wait / 60
                                )),
                            );
                        }
                    }
                }
            }
            Done::Synced { only, result } => {
                if only.is_none() {
                    self.syncing = false;
                }
                match result {
                    Ok(list) => {
                        if only.is_none() {
                            self.sync_failures = 0;
                            self.sync_at = None;
                        }
                        self.cloud = (NetworkState::Running, None);
                        self.listed(only.as_deref(), list);
                        if only.is_none() {
                            self.finish_flows();
                        }
                    }
                    Err(ApiError::Auth(_)) => {
                        // Renewed first, then asked again.
                        self.renew_at = Some(Instant::now());
                        self.want_sync |= only.is_none();
                    }
                    Err(e) => {
                        if only.is_none() {
                            let wait = RETRY[self.sync_failures.min(RETRY.len() - 1)];
                            self.sync_failures += 1;
                            self.sync_at = Some(Instant::now() + Duration::from_secs(wait));
                            self.want_sync = true;
                            self.cloud = (
                                NetworkState::Failed,
                                Some(format!("{e}; asked again in {} minutes", wait / 60)),
                            );
                            self.fail_flows(&format!("The devices could not be read: {e}"));
                        }
                    }
                }
            }
            Done::Subscribed(r) => {
                self.subscribing = false;
                match r {
                    Ok((id, url)) => {
                        self.store.subscription = Some(id);
                        self.save();
                        if let Some(token) = self.token() {
                            self.generation += 1;
                            self.stream = Some(tokio::spawn(stream(
                                url,
                                token,
                                self.generation,
                                self.done_tx.clone(),
                            )));
                        } else {
                            self.want_stream = true;
                        }
                    }
                    Err(ApiError::Auth(_)) => {
                        self.renew_at = Some(Instant::now());
                        self.want_stream = true;
                    }
                    Err(e) => {
                        let wait = self.backoff;
                        self.backoff = (self.backoff * 2).min(STREAM_BACKOFF_MAX);
                        self.stream_at = Some(Instant::now() + wait);
                        self.want_stream = true;
                        self.events = (
                            NetworkState::Failed,
                            Some(format!("{e}; tried again in {} s", wait.as_secs())),
                        );
                    }
                }
            }
            Done::Sent { op, result } => {
                self.sending = self.sending.saturating_sub(1);
                self.sent(&op, result);
            }
            Done::Stream { generation, note } => self.stream_note(generation, note),
        }
        self.kick();
        self.health();
    }

    fn exchanged(&mut self, flow: &str, result: Result<SignedIn, String>) {
        let Some(f) = self.flows.get_mut(flow) else { return };
        match result {
            Err(why) => {
                f.state = FlowState::Failed;
                self.notifier.setup_updated(SetupStep::new(
                    flow,
                    Step::error(
                        "Not signed in",
                        Some(format!("{why}. Choose Back to start again.")),
                    ),
                ));
            }
            Ok((_, _, locations)) if locations.is_empty() => {
                f.state = FlowState::Failed;
                self.notifier.setup_updated(SetupStep::new(
                    flow,
                    Step::error(
                        "No location",
                        Some("Your SmartThings account has no location. Add your home in the SmartThings app first.".into()),
                    ),
                ));
            }
            Ok((tokens, installed, locations)) if locations.len() == 1 => {
                let location = locations[0].0.clone();
                f.state = FlowState::Listing;
                self.signed(tokens, installed, location);
                self.notifier.setup_updated(SetupStep::new(
                    flow,
                    Step::progress(
                        "Reading your devices",
                        Some("SmartThings is asked for your devices.".into()),
                        50.0,
                    ),
                ));
            }
            Ok((tokens, installed, locations)) => {
                let choices = locations
                    .iter()
                    .map(|(id, name)| Choice::new(id.clone(), name.clone()))
                    .collect();
                f.state = FlowState::Location {
                    tokens,
                    installed,
                    locations,
                };
                self.notifier.setup_updated(SetupStep::new(
                    flow,
                    Step::choice(
                        "Which home?",
                        Some("Your SmartThings account has several locations. HomeSM takes the devices of one.".into()),
                        choices,
                    ),
                ));
            }
        }
    }

    /// Signed in: the tokens kept, the devices of the location read.
    fn signed(&mut self, tokens: Tokens, installed: String, location: String) {
        if !self.secrets.location.is_empty() && self.secrets.location != location {
            for id in self.devices.keys().cloned().collect::<Vec<_>>() {
                self.remove(&id);
            }
        }
        self.stop_stream();
        self.secrets.tokens = Some(tokens);
        self.secrets.issued_at = homesm_base::time::now_ms();
        self.secrets.installed_app = installed;
        self.secrets.location = location;
        self.refused = None;
        self.renew_failures = 0;
        self.sync_failures = 0;
        self.sync_at = None;
        self.stream_at = None;
        self.backoff = Duration::from_secs(1);
        self.want_sync = true;
        self.want_stream = true;
        self.cloud = (NetworkState::Starting, None);
        self.schedule_renewal();
        self.save();
        tracing::info!("signed in to SmartThings");
    }

    fn finish_flows(&mut self) {
        let n = self.devices.len();
        for (id, f) in self.flows.iter_mut() {
            if matches!(f.state, FlowState::Listing) {
                f.state = FlowState::Ended;
                self.notifier.setup_updated(SetupStep::new(
                    id.clone(),
                    Step::done(
                        "Signed in to SmartThings",
                        Some(match n {
                            1 => "1 device found. Devices added in the SmartThings app later come by themselves.".into(),
                            n => format!("{n} devices found. Devices added in the SmartThings app later come by themselves."),
                        }),
                    ),
                ));
            }
        }
    }

    fn fail_flows(&mut self, why: &str) {
        for (id, f) in self.flows.iter_mut() {
            if matches!(f.state, FlowState::Listing) {
                f.state = FlowState::Ended;
                self.notifier.setup_updated(SetupStep::new(
                    id.clone(),
                    Step::error(
                        "Signed in, but the devices could not be read",
                        Some(format!("{why}. HomeSM asks again by itself.")),
                    ),
                ));
            }
        }
    }

    fn sign_out(&mut self) {
        if let (Some(token), Some(id)) = (self.token(), self.store.subscription.clone()) {
            let _ = self.jobs.try_send(Job::Unsubscribe { token, id });
        }
        self.stop_stream();
        for id in self.devices.keys().cloned().collect::<Vec<_>>() {
            self.remove(&id);
        }
        for p in self.pending.drain(..) {
            self.notifier
                .operation(Operation::new(&p.op, OpState::Failed).error("signed out of SmartThings"));
        }
        self.secrets = Secrets::default();
        self.store = Store::default();
        self.refused = None;
        self.renew_at = None;
        self.want_sync = false;
        self.want_stream = false;
        self.cloud = (NetworkState::Stopped, Some("Not signed in".into()));
        self.save();
        tracing::info!("signed out of SmartThings");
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
        let (state, step) = match (flow, self.opts.app()) {
            ("sign_in", None) => (
                FlowState::Ended,
                Step::error(
                    "Signing in is not available",
                    Some(
                        "SmartThings gives each program that signs people in a client id and a secret of its own, \
                         and this build of HomeSM has none. Without them SmartThings' sign-in cannot be used."
                            .into(),
                    ),
                ),
            ),
            ("sign_in", Some(app)) => {
                let s = app.start(&[]);
                let step = answer_step(&s.url, None);
                (FlowState::Answer(s), step)
            }
            ("sign_out", _) if !self.signed_in() => (
                FlowState::Ended,
                Step::done("Not signed in", Some("HomeSM is not signed in to SmartThings.".into())),
            ),
            ("sign_out", _) => (
                FlowState::Confirm,
                Step::choice(
                    "Sign out of SmartThings",
                    Some(format!(
                        "HomeSM forgets the sign-in and its {} SmartThings devices, with what was set up for them. \
                         They stay in the SmartThings app.",
                        self.devices.len()
                    )),
                    vec![Choice::new("yes", "Sign out"), Choice::new("no", "Stay signed in")],
                ),
            ),
            _ => {
                return Err(RpcError::new(code::INVALID_PARAMS, format!("no set-up conversation {flow}")));
            }
        };
        self.flows.insert(id.clone(), Flow { state, at: now });
        Ok(SetupStep::new(id, step))
    }

    fn setup_step(
        &mut self,
        flow_id: String,
        input: serde_json::Map<String, Json>,
    ) -> Result<SetupStep, RpcError> {
        let app = self.opts.app();
        let f = self
            .flows
            .get_mut(&flow_id)
            .ok_or_else(|| RpcError::new(code::INVALID_PARAMS, "no such set-up conversation"))?;
        f.at = Instant::now();
        let choice = input.get("choice").and_then(Json::as_str).map(str::to_owned);
        let step = match std::mem::replace(&mut f.state, FlowState::Ended) {
            FlowState::Answer(started) => {
                let answer = input.get("answer").and_then(Json::as_str).unwrap_or_default();
                match oauth::read_answer(answer, &started.state, "SmartThings") {
                    Err(e) => {
                        let step = answer_step(&started.url, Some(&e));
                        f.state = FlowState::Answer(started);
                        step
                    }
                    Ok(code) => {
                        let job = Job::Exchange {
                            flow: flow_id.clone(),
                            code,
                            verifier: started.verifier.clone(),
                        };
                        if self.jobs.try_send(job).is_err() {
                            f.state = FlowState::Answer(started);
                            return Err(RpcError::new(
                                code::BUSY,
                                "HomeSM is busy with SmartThings: try again",
                            ));
                        }
                        f.state = FlowState::Exchanging;
                        Step::progress(
                            "Signing in",
                            Some("SmartThings is asked to finish the sign-in.".into()),
                            20.0,
                        )
                    }
                }
            }
            s @ (FlowState::Exchanging | FlowState::Listing) => {
                f.state = s;
                Step::progress("Signing in", None, 50.0)
            }
            FlowState::Location {
                tokens,
                installed,
                locations,
            } => match locations.iter().find(|(id, _)| Some(id) == choice.as_ref()) {
                Some((location, _)) => {
                    let location = location.clone();
                    f.state = FlowState::Listing;
                    self.signed(tokens, installed, location);
                    self.kick();
                    self.health();
                    Step::progress(
                        "Reading your devices",
                        Some("SmartThings is asked for your devices.".into()),
                        50.0,
                    )
                }
                None => {
                    let choices = locations
                        .iter()
                        .map(|(id, name)| Choice::new(id.clone(), name.clone()))
                        .collect();
                    f.state = FlowState::Location {
                        tokens,
                        installed,
                        locations,
                    };
                    Step::choice(
                        "Which home?",
                        Some("Choose one of the locations.".into()),
                        choices,
                    )
                }
            },
            FlowState::Confirm => {
                if choice.as_deref() == Some("yes") {
                    self.sign_out();
                    self.health();
                    Step::done(
                        "Signed out",
                        Some("HomeSM is no longer signed in to SmartThings.".into()),
                    )
                } else {
                    Step::done("Still signed in", None)
                }
            }
            FlowState::Failed => match app {
                Some(app) => {
                    let s = app.start(&[]);
                    let step = answer_step(&s.url, None);
                    f.state = FlowState::Answer(s);
                    step
                }
                None => Step::error("Signing in is not available", None),
            },
            FlowState::Ended => Step::done("Done", None),
        };
        Ok(SetupStep::new(flow_id, step))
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
        let cmd = model::command(&d.known, &d.status, &p.part, &p.capability, &p.command, &p.args)?;
        if self.pending.len() >= MAX_PENDING {
            return Err(RpcError::new(
                code::LIMIT,
                "too many commands are waiting for their outcome",
            ));
        }
        if let Some(why) = cmd.refused {
            self.notifier
                .operation(Operation::new(&p.op, OpState::Failed).error(why));
            return Ok(());
        }
        if !self.signed_in() || self.refused.is_some() {
            return Err(RpcError::new(code::NOT_READY, "not signed in to SmartThings"));
        }
        let token = self
            .token()
            .ok_or_else(|| RpcError::new(code::NOT_READY, "the sign-in is being renewed: try again"))?;
        if self.sending >= MAX_SENDING {
            return Err(RpcError::new(code::BUSY, "SmartThings is busy: try again later"));
        }
        self.sending += 1;
        tokio::spawn(send_command(
            self.opts.clone(),
            token,
            p.op.clone(),
            p.device.clone(),
            cmd.commands,
            self.done_tx.clone(),
        ));
        self.pending.push(Pending {
            op: p.op,
            device: p.device,
            expect: cmd.expect,
            until: Instant::now() + Duration::from_millis(p.deadline_ms).min(MAX_WAIT),
            accepted: false,
        });
        Ok(())
    }

    /// Commands whose values the device now reports are confirmed.
    fn confirm(&mut self, id: &str) {
        let Some(d) = self.devices.get(id) else { return };
        let mut i = 0;
        while i < self.pending.len() {
            let p = &self.pending[i];
            if p.device == id && !p.expect.is_empty() && model::holds(&d.status, &p.expect) {
                let p = self.pending.remove(i);
                self.notifier.operation(
                    Operation::new(&p.op, OpState::Confirmed)
                        .evidence("the device reported the new state through SmartThings"),
                );
            } else {
                i += 1;
            }
        }
    }

    fn sent(&mut self, op: &str, result: Result<Vec<String>, ApiError>) {
        let Some(i) = self.pending.iter().position(|p| p.op == op) else {
            return;
        };
        match result {
            Ok(states) if states.iter().any(|s| s == "FAILED") => {
                let p = self.pending.remove(i);
                self.notifier.operation(
                    Operation::new(&p.op, OpState::Failed)
                        .error("SmartThings says the device did not carry it out"),
                );
            }
            Ok(states) => {
                let p = &mut self.pending[i];
                if p.expect.is_empty() {
                    let p = self.pending.remove(i);
                    let op = if states.iter().any(|s| s == "COMPLETED") {
                        Operation::new(&p.op, OpState::Confirmed)
                            .evidence("SmartThings says the device carried it out")
                    } else {
                        Operation::new(&p.op, OpState::Sent)
                            .evidence("SmartThings accepted it; the device reports no state for it")
                    };
                    self.notifier.operation(op);
                } else {
                    p.accepted = true;
                    let id = p.device.clone();
                    self.confirm(&id);
                }
            }
            Err(e) => {
                if matches!(e, ApiError::Auth(_)) {
                    self.renew_at = Some(Instant::now());
                }
                let p = self.pending.remove(i);
                self.notifier
                    .operation(Operation::new(&p.op, OpState::Failed).error(e.to_string()));
            }
        }
    }

    // ------------------------------------------------------------ timers

    fn next_timer(&self) -> Instant {
        let far = Instant::now() + Duration::from_secs(24 * 3600);
        [self.renew_at, self.sync_at, self.stream_at]
            .into_iter()
            .flatten()
            .chain(self.pending.iter().map(|p| p.until))
            .min()
            .unwrap_or(far)
            .min(far)
    }

    fn timers(&mut self) {
        let now = Instant::now();
        let mut i = 0;
        while i < self.pending.len() {
            if self.pending[i].until <= now {
                let p = self.pending.remove(i);
                self.notifier.operation(if p.accepted {
                    Operation::new(&p.op, OpState::Sent)
                        .evidence("SmartThings accepted it; the device did not report the new state in time")
                } else {
                    Operation::new(&p.op, OpState::Unknown).evidence("no answer before the deadline")
                });
            } else {
                i += 1;
            }
        }
        if self.sync_at.is_some_and(|t| t <= now) {
            self.sync_at = None;
        }
        if self.stream_at.is_some_and(|t| t <= now) {
            self.stream_at = None;
        }
        self.kick();
        self.health();
    }

    fn health(&mut self) {
        let networks = vec![
            Network::new("smartthings_cloud", self.cloud.0).detail(self.cloud.1.clone()),
            Network::new("smartthings_events", self.events.0).detail(self.events.1.clone()),
        ];
        let trouble = if let Some(why) = &self.broken {
            Some(format!("{why}; fix or remove the file, then restart the module"))
        } else if self.refused.is_some() {
            Some("SmartThings ended the sign-in: Sign in with SmartThings again.".to_owned())
        } else if self.cloud.0 == NetworkState::Failed {
            self.cloud.1.clone()
        } else if self.events.0 == NetworkState::Failed && self.signed_in() {
            Some(format!(
                "SmartThings' event stream: {}",
                self.events.1.clone().unwrap_or_default()
            ))
        } else {
            None
        };
        let h = match trouble {
            Some(t) => Health::new(HealthState::Degraded).detail(t).networks(networks),
            None if !self.signed_in() => Health::ok()
                .detail("Not signed in: Sign in with SmartThings.")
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
                Some(d) = self.done_rx.recv() => self.done(d),
                _ = tokio::time::sleep_until(next) => self.timers(),
            }
        }
        self.save();
        self.stop_stream();
        self.worker.abort();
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
                    "devices are added in the SmartThings app; they come by themselves",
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
                    "a SmartThings device is removed in the SmartThings app; it leaves HomeSM then",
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
        self.kick();
        self.health();
        true
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn info_offers_signing_in_and_out() {
        let i = info();
        assert_eq!(i.id, "smartthings");
        assert_eq!(i.setup[0].id, "sign_in");
        assert_eq!(i.setup[1].id, "sign_out");
    }

    #[test]
    fn options_from_arguments() {
        let o = Options::from_args(&[
            "--client-id".into(),
            "cid".into(),
            "--api-url".into(),
            "http://127.0.0.1:1".into(),
        ]);
        assert_eq!(o.api, "http://127.0.0.1:1");
        let app = o.app().unwrap();
        assert_eq!(app.redirect_uri, DEFAULT_REDIRECT);
        assert!(app.scopes.contains(&"sse".to_owned()));
        let s = app.start(&[]);
        assert!(
            s.url
                .starts_with("https://api.smartthings.com/oauth/authorize?response_type=code&client_id=cid")
        );
        assert!(
            Options::from_args(&[]).app().is_none()
                || CLIENT_ID.is_some()
                || std::env::var("HOMESM_SMARTTHINGS_CLIENT_ID").is_ok()
        );
    }
}
