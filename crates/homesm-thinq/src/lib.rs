//! homesm-thinq: the LG ThinQ module (id `thinq`), for LG's appliances
//! through LG's ThinQ Connect API.
//!
//! The person makes a personal access token on LG's own page and gives it
//! with their country; nothing is registered with LG beyond that. The
//! module reads the devices, their profiles and states, registers itself
//! as a client of LG's push service with a certificate LG signs for a key
//! made here, subscribes each device's status and notifications, and gets
//! every change over MQTT. Commands go to LG's API and are confirmed by the
//! status pushed back (`docs/modules/thinq.md`).

mod api;
#[cfg(test)]
mod broken_tests;
mod cert;
mod model;
mod mqtt;
mod store;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use homesm_base::Data;
use homesm_modkit::https::Client;
use homesm_modkit::{Args, Notifier, Request};
use homesm_oauth::{Secret, setting};
use homesm_protocol::{
    Availability, Choice, Device, Health, HealthState, Identifier, ModuleInfo, Network, NetworkState,
    OpState, Operation, RpcError, SetupFlow, SetupStep, Step, code, connects, purpose,
};
use serde_json::{Value as Json, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::api::{Api, ApiError};
use crate::model::{Flat, Key, Want};
use crate::store::{Known, Secrets, Store};

/// LG's API key, when HomeSM is built with another than the published one.
const API_KEY: Option<&str> = option_env!("HOMESM_THINQ_API_KEY");

/// Commands waiting for their outcome, at most.
const MAX_PENDING: usize = 64;
/// Commands being sent at once, at most.
const MAX_SENDING: usize = 8;
/// The longest a command's outcome is waited for.
const MAX_WAIT: Duration = Duration::from_secs(60);
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
/// Waits before the device list is read again after a failure.
const RETRY: [u64; 4] = [60, 300, 900, 3600];
/// Waits before the push service is tried again: 1 s doubling to 60 s,
/// from 1 s again after a session that lasted five minutes.
const PUSH_BACKOFF_MAX: Duration = Duration::from_secs(60);
const PUSH_SETTLED: Duration = Duration::from_secs(300);
/// Event subscriptions are renewed this long before they end.
const EVENTS_EARLY_MS: i64 = 7 * 24 * 3600 * 1000;
const JOBS: usize = 16;

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("thinq", "LG ThinQ", env!("CARGO_PKG_VERSION"))
        .offers(&["setup"])
        .setup(vec![
            SetupFlow::new("sign_in", "Sign in with LG ThinQ").purpose(purpose::ADD),
            SetupFlow::new("sign_out", "Sign out of LG ThinQ"),
        ])
        .connects(&[connects::SERVICE])
        .brands(&["LG", "LG ThinQ", "ThinQ"])
}

/// Where the module reaches LG: the regional address and LG's published
/// key, or what the tests give.
#[derive(Debug, Clone)]
pub struct Options {
    /// The API's address, in place of the person's region's.
    pub api: Option<String>,
    pub api_key: String,
    /// For tests: event subscriptions renewed this long after they are made.
    pub events_renew_ms: Option<i64>,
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
            api: arg("--api-url"),
            api_key: arg("--api-key")
                .or_else(|| setting("HOMESM_THINQ_API_KEY", API_KEY))
                .unwrap_or_else(|| api::API_KEY.to_owned()),
            events_renew_ms: arg("--events-renew-ms").and_then(|v| v.parse().ok()),
        }
    }

    fn base(&self, country: &str) -> Option<String> {
        if let Some(a) = &self.api {
            return Some(a.clone());
        }
        api::region(country).map(|r| format!("https://api-{r}.lgthinq.com"))
    }
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("thinq");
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

/// The country this machine is set to, from its language setting
/// (`en_GB.UTF-8` gives GB), as the sign-in's suggestion.
fn machine_country() -> Option<String> {
    let lang = ["LC_ALL", "LANG"]
        .iter()
        .find_map(|v| std::env::var(v).ok().filter(|s| !s.is_empty()))?;
    let c = lang.split(['.', '@']).next()?.split('_').nth(1)?;
    (c.len() == 2 && api::region(c).is_some()).then(|| c.to_ascii_uppercase())
}

// ------------------------------------------------------------ the worker

/// A device as LG lists it.
struct Listed {
    known: Known,
    alias: Option<String>,
    state: Json,
}

/// What a sign-in gives.
struct SignedIn {
    secrets: Secrets,
    list: Vec<Listed>,
}

/// A client certificate: the key, the certificate, its topic, the server.
type Certified = (Secret, String, String, String);

enum Job {
    SignIn {
        flow: String,
        api: Api,
    },
    Sync {
        api: Api,
        known: Vec<Known>,
    },
    /// A new client certificate (the push service refused the old one).
    Certificate {
        api: Api,
    },
    Subscribe {
        api: Api,
        ids: Vec<String>,
    },
    SignOut {
        api: Api,
        ids: Vec<String>,
    },
}

enum Done {
    SignedIn {
        flow: String,
        result: Result<SignedIn, String>,
    },
    Synced(Result<Vec<Listed>, ApiError>),
    Certified(Result<Certified, ApiError>),
    Subscribed {
        ids: Vec<String>,
        result: Result<(), ApiError>,
    },
    Sent {
        op: String,
        result: Result<(), ApiError>,
    },
    Push {
        generation: u64,
        up: Option<mqtt::Up>,
        end: Option<mqtt::End>,
    },
}

fn client() -> Client {
    Client::new(Vec::new())
}

/// The device list: each device's state, and the profile of those not
/// known yet.
async fn list(c: &Client, api: &Api, known: &[Known]) -> Result<Vec<Listed>, ApiError> {
    let mut out = Vec::new();
    for d in api.devices(c).await? {
        let Some(id) = d.get("deviceId").and_then(Json::as_str) else {
            continue;
        };
        let info = d.get("deviceInfo").cloned().unwrap_or(Json::Null);
        let t = info
            .get("deviceType")
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_owned();
        if model::family(&t).is_none() {
            continue;
        }
        let profile = match known.iter().find(|k| k.id == id && k.device_type == t) {
            Some(k) => k.profile.clone(),
            None => api.profile(c, id).await?,
        };
        let state = api.state(c, id).await.unwrap_or(Json::Null);
        out.push(Listed {
            known: Known {
                id: id.to_owned(),
                device_type: t,
                model: info
                    .get("modelName")
                    .and_then(Json::as_str)
                    .map(|m| m.chars().take(100).collect()),
                profile,
                events_until: known
                    .iter()
                    .find(|k| k.id == id)
                    .map(|k| k.events_until)
                    .unwrap_or(0),
            },
            alias: info
                .get("alias")
                .and_then(Json::as_str)
                .map(str::trim)
                .filter(|a| !a.is_empty())
                .map(|a| a.chars().take(60).collect()),
            state,
        });
    }
    Ok(out)
}

/// Registers the client and has LG sign a new certificate for it.
async fn certify(c: &Client, api: &Api) -> Result<Certified, ApiError> {
    api.register(c).await?;
    let req = tokio::task::spawn_blocking(cert::request)
        .await
        .map_err(|e| ApiError::Failed(format!("no key could be made: {e}")))?
        .map_err(ApiError::Failed)?;
    let (pem, topic) = api.certificate(c, &req.csr_text()).await?;
    let server = api.route(c).await?;
    let key = Secret::new(base64::engine::general_purpose::STANDARD.encode(&req.key));
    Ok((key, pem, topic, server))
}

async fn sign_in(api: &Api) -> Result<SignedIn, String> {
    let c = client();
    let mut list = list(&c, api, &[]).await.map_err(|e| match e {
        ApiError::Token(_) => "LG did not take the access token: copy it again, or make a new one".to_owned(),
        e => e.to_string(),
    })?;
    let (key, pem, topic, server) = certify(&c, api).await.map_err(|e| e.to_string())?;
    let until = homesm_base::time::now_ms() + api::EVENT_HOURS * 3600 * 1000;
    for l in &mut list {
        if api.subscribe(&c, &l.known.id).await.is_ok() {
            l.known.events_until = until;
        }
    }
    let _ = api.subscribe_devices(&c).await;
    Ok(SignedIn {
        secrets: Secrets {
            token: Some(api.token.clone()),
            country: api.country.clone(),
            client_id: api.client_id.clone(),
            key: Some(key),
            certificate: Some(pem),
            topic,
            mqtt: server,
            ..Secrets::default()
        },
        list,
    })
}

async fn worker(mut jobs: mpsc::Receiver<Job>, done: mpsc::Sender<Done>) {
    while let Some(job) = jobs.recv().await {
        let c = client();
        let d = match job {
            Job::SignIn { flow, api } => Done::SignedIn {
                flow,
                result: sign_in(&api).await,
            },
            Job::Sync { api, known } => Done::Synced(list(&c, &api, &known).await),
            Job::Certificate { api } => Done::Certified(certify(&c, &api).await),
            Job::Subscribe { api, ids } => {
                let mut result = Ok(());
                for id in &ids {
                    if let Err(e) = api.subscribe(&c, id).await {
                        result = Err(e);
                    }
                }
                let _ = api.subscribe_devices(&c).await;
                Done::Subscribed { ids, result }
            }
            Job::SignOut { api, ids } => {
                for id in &ids {
                    api.unsubscribe(&c, id).await;
                }
                api.unsubscribe_devices(&c).await;
                let _ = api.unregister(&c).await;
                continue;
            }
        };
        if done.send(d).await.is_err() {
            break;
        }
    }
}

async fn send_command(api: Api, op: String, device: String, payload: Json, tx: mpsc::Sender<Done>) {
    let result = api.control(&client(), &device, &payload).await;
    let _ = tx.send(Done::Sent { op, result }).await;
}

async fn push(
    url: String,
    tls: Option<Arc<rustls::ClientConfig>>,
    client_id: String,
    topic: String,
    generation: u64,
    tx: mpsc::Sender<Done>,
) {
    let (up_tx, mut up_rx) = mpsc::channel(64);
    let fwd = tx.clone();
    let forward = tokio::spawn(async move {
        while let Some(up) = up_rx.recv().await {
            if fwd
                .send(Done::Push {
                    generation,
                    up: Some(up),
                    end: None,
                })
                .await
                .is_err()
            {
                break;
            }
        }
    });
    let end = mqtt::session(&url, tls, &client_id, &topic, up_tx).await;
    let _ = forward.await;
    let _ = tx
        .send(Done::Push {
            generation,
            up: None,
            end: Some(end),
        })
        .await;
}

// ------------------------------------------------------------ the module

struct Dev {
    known: Known,
    flat: Flat,
    sent: BTreeMap<(String, &'static str, &'static str), Data>,
}

enum FlowState {
    Token,
    SigningIn,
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
    expect: Vec<(Key, Want)>,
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
    want_sync: bool,
    syncing: bool,
    sync_failures: usize,
    sync_at: Option<Instant>,
    certifying: bool,
    subscribing: bool,
    push: Option<JoinHandle<()>>,
    generation: u64,
    connected_at: Option<Instant>,
    backoff: Duration,
    push_at: Option<Instant>,
    sync_on_connect: bool,
    /// LG did not take the token: the person signs in again.
    refused: bool,
    cloud: (NetworkState, Option<String>),
    events: (NetworkState, Option<String>),
    last_health: Option<Health>,
}

fn token_step(error: Option<&str>) -> Step {
    let text = "On LG's page for personal access tokens, sign in with your LG account and make a token with every \
                permission it offers (seeing all devices, controlling them, their status and their events). Copy the \
                token and paste it here, with the country your LG account belongs to, as two letters.";
    let text = match error {
        Some(e) => format!("{e}\n\n{text}"),
        None => text.to_owned(),
    };
    let mut country = json!({"type": "string", "title": "Country", "pattern": "^[A-Za-z]{2}$", "minLength": 2, "maxLength": 2});
    if let Some(c) = machine_country() {
        country["default"] = json!(c);
    }
    Step::form(
        "Sign in with LG ThinQ",
        Some(text),
        json!({
            "type": "object",
            "required": ["token", "country"],
            "properties": {
                "token": {"type": "string", "title": "Personal access token", "format": "password", "minLength": 8, "maxLength": 512},
                "country": country
            }
        }),
    )
    .with_link(api::PAT_PAGE, "Open LG's page for access tokens")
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
        let worker = tokio::spawn(worker(jobs_rx, done_tx.clone()));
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
            certifying: false,
            subscribing: false,
            push: None,
            generation: 0,
            connected_at: None,
            backoff: Duration::from_secs(1),
            push_at: None,
            sync_on_connect: false,
            refused: false,
            cloud: (NetworkState::Stopped, Some("Not signed in".into())),
            events: (NetworkState::Stopped, None),
            last_health: None,
        }
    }

    fn signed_in(&self) -> bool {
        self.secrets.token.is_some()
    }

    fn api(&self) -> Option<Api> {
        let token = self.secrets.token.clone()?;
        Some(Api {
            base: self.opts.base(&self.secrets.country)?,
            token,
            country: self.secrets.country.clone(),
            client_id: self.secrets.client_id.clone(),
            api_key: self.opts.api_key.clone(),
        })
    }

    fn start(&mut self) {
        if let Some(why) = &self.broken {
            tracing::warn!("{why}");
        }
        for k in self.store.devices.clone() {
            self.devices.insert(
                k.id.clone(),
                Dev {
                    known: k,
                    flat: Flat::new(),
                    sent: BTreeMap::new(),
                },
            );
        }
        for id in self.devices.keys().cloned().collect::<Vec<_>>() {
            self.show(&id, None, Availability::Unknown);
        }
        if self.signed_in() && self.broken.is_none() {
            self.cloud = (NetworkState::Starting, None);
            self.want_sync = true;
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

    /// Starts what is wanted and can start now.
    fn kick(&mut self) {
        if !self.signed_in() || self.refused || self.broken.is_some() {
            return;
        }
        let Some(api) = self.api() else { return };
        let now = Instant::now();
        let due = |at: Option<Instant>| at.is_none_or(|t| t <= now);
        if self.want_sync && !self.syncing && due(self.sync_at) {
            let known = self.devices.values().map(|d| d.known.clone()).collect();
            if self
                .jobs
                .try_send(Job::Sync {
                    api: api.clone(),
                    known,
                })
                .is_ok()
            {
                self.syncing = true;
                self.want_sync = false;
            }
        }
        let have_cert = self.secrets.key.is_some()
            && self.secrets.certificate.is_some()
            && !self.secrets.topic.is_empty();
        if !have_cert && !self.certifying && due(self.push_at) {
            if self.jobs.try_send(Job::Certificate { api: api.clone() }).is_ok() {
                self.certifying = true;
            }
        } else if have_cert && self.push.is_none() && !self.certifying && due(self.push_at) {
            self.connect();
        }
        // Event subscriptions that end soon, or were never made.
        let soon = homesm_base::time::now_ms() + EVENTS_EARLY_MS;
        let ids: Vec<String> = self
            .devices
            .values()
            .filter(|d| d.known.events_until < soon)
            .map(|d| d.known.id.clone())
            .collect();
        if !ids.is_empty()
            && !self.subscribing
            && !self.syncing
            && self.jobs.try_send(Job::Subscribe { api, ids }).is_ok()
        {
            self.subscribing = true;
        }
    }

    fn connect(&mut self) {
        let url = self.secrets.mqtt.clone();
        let tls = if url.starts_with("mqtts://") || url.starts_with("ssl://") {
            let key = self
                .secrets
                .key
                .as_ref()
                .and_then(|k| base64::engine::general_purpose::STANDARD.decode(k.expose()).ok())
                .unwrap_or_default();
            let certs = cert::pem_certificates(self.secrets.certificate.as_deref().unwrap_or_default());
            match mqtt::tls(certs, key) {
                Ok(c) => Some(c),
                Err(e) => {
                    self.events = (NetworkState::Failed, Some(e));
                    // A certificate that cannot be used is made again.
                    self.secrets.certificate = None;
                    self.push_at = Some(Instant::now() + self.backoff);
                    return;
                }
            }
        } else {
            None
        };
        self.generation += 1;
        self.events = (NetworkState::Starting, None);
        self.push = Some(tokio::spawn(push(
            url,
            tls,
            self.secrets.client_id.clone(),
            self.secrets.topic.clone(),
            self.generation,
            self.done_tx.clone(),
        )));
    }

    fn stop_push(&mut self) {
        if let Some(t) = self.push.take() {
            t.abort();
        }
        self.generation += 1;
        self.connected_at = None;
        self.events = (NetworkState::Stopped, None);
    }

    fn refuse(&mut self) {
        tracing::warn!("LG did not take the access token");
        self.refused = true;
        self.stop_push();
        self.cloud = (
            NetworkState::Failed,
            Some("LG did not take the access token: Sign in with LG ThinQ again with a new token.".into()),
        );
    }

    // ------------------------------------------------------------ devices

    fn show(&mut self, id: &str, name: Option<String>, availability: Availability) {
        let Some(d) = self.devices.get(id) else { return };
        let Some((kind, parts)) = model::plan(&d.known, &d.flat) else {
            return;
        };
        let dev = Device::new(
            id.to_owned(),
            vec![Identifier::new("vendor", format!("thinq:{id}"))],
            availability,
            parts,
        )
        .maker("LG")
        .model(d.known.model.clone())
        .model_id(
            d.known
                .device_type
                .trim_start_matches("DEVICE_")
                .to_ascii_lowercase(),
        )
        .kind(kind.map(str::to_owned))
        .suggested_name(name);
        self.notifier.device(dev);
    }

    /// Sends the values that changed, and an appliance's `finished`.
    fn report(&mut self, id: &str) {
        let Some(d) = self.devices.get_mut(id) else { return };
        let now = homesm_base::time::now_ms();
        for (part, cap, value, data) in model::readings(&d.known, &d.flat, now) {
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

    fn listed(&mut self, list: Vec<Listed>) {
        let mut seen = Vec::new();
        for l in list {
            let id = l.known.id.clone();
            let mut flat = Flat::new();
            model::flatten(&l.state, &mut flat);
            if model::plan(&l.known, &flat).is_none() {
                continue;
            }
            seen.push(id.clone());
            let new = !self.devices.contains_key(&id);
            let changed = self
                .devices
                .get(&id)
                .is_none_or(|d| d.known.profile != l.known.profile);
            match self.devices.get_mut(&id) {
                Some(d) => {
                    d.known.device_type = l.known.device_type;
                    d.known.model = l.known.model;
                    d.known.profile = l.known.profile;
                    d.flat = flat;
                }
                None => {
                    self.devices.insert(
                        id.clone(),
                        Dev {
                            known: l.known,
                            flat,
                            sent: BTreeMap::new(),
                        },
                    );
                }
            }
            if new || changed {
                self.show(&id, if new { l.alias } else { None }, Availability::Online);
            } else {
                self.notifier.availability(&id, Availability::Online);
            }
            self.report(&id);
            self.confirm(&id);
        }
        let gone: Vec<String> = self
            .devices
            .keys()
            .filter(|id| !seen.contains(id))
            .cloned()
            .collect();
        for id in gone {
            self.remove(&id);
        }
        self.store.devices = self.devices.values().map(|d| d.known.clone()).collect();
        self.save();
    }

    fn remove(&mut self, id: &str) {
        if self.devices.remove(id).is_some() {
            self.notifier.removed(id);
            tracing::info!("{id} left LG ThinQ");
        }
        self.store.devices.retain(|k| k.id != id);
    }

    /// A message of the push service.
    fn message(&mut self, bytes: &[u8]) {
        let Ok(v) = serde_json::from_slice::<Json>(bytes) else {
            return;
        };
        let id = v
            .get("deviceId")
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_owned();
        match v.get("pushType").and_then(Json::as_str) {
            Some("DEVICE_STATUS") => {
                let Some(d) = self.devices.get_mut(&id) else {
                    return;
                };
                if let Some(r) = v.get("report") {
                    model::flatten(r, &mut d.flat);
                }
                self.report(&id);
                self.confirm(&id);
            }
            Some("DEVICE_PUSH") => {
                let Some(d) = self.devices.get(&id) else { return };
                let Some(code) = v.get("pushCode").and_then(Json::as_str) else {
                    return;
                };
                let has_program = model::plan(&d.known, &d.flat).is_some_and(|(_, parts)| {
                    parts.iter().any(|p| {
                        p.part == "main" && p.capabilities.iter().any(|c| c.capability == "operational_state")
                    })
                });
                if has_program && let Some(text) = model::push_event(code) {
                    let data = BTreeMap::from([("text".to_owned(), Data::Text(text))]);
                    self.notifier
                        .event(&id, "main", "operational_state", "alert", Some(data));
                }
            }
            Some("DEVICE_REGISTERED") => self.want_sync = true,
            Some("DEVICE_UNREGISTERED") => {
                self.remove(&id);
                self.save();
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ results

    fn signed_in_done(&mut self, flow: String, result: Result<SignedIn, String>) {
        let Some(f) = self.flows.get_mut(&flow) else {
            return;
        };
        match result {
            Err(why) => {
                f.state = FlowState::Failed;
                self.notifier.setup_updated(SetupStep::new(
                    flow,
                    Step::error("Not signed in", Some(format!("{why}. Choose Back to try again."))),
                ));
            }
            Ok(s) => {
                f.state = FlowState::Ended;
                self.stop_push();
                for id in self.devices.keys().cloned().collect::<Vec<_>>() {
                    self.remove(&id);
                }
                self.secrets = s.secrets;
                self.refused = false;
                self.sync_failures = 0;
                self.sync_at = None;
                self.push_at = None;
                self.backoff = Duration::from_secs(1);
                self.cloud = (NetworkState::Running, None);
                let n = s.list.len();
                self.listed(s.list);
                if let Some(ms) = self.opts.events_renew_ms {
                    let until = homesm_base::time::now_ms() + ms + EVENTS_EARLY_MS;
                    for d in self.devices.values_mut() {
                        d.known.events_until = d.known.events_until.min(until);
                    }
                    self.store.devices = self.devices.values().map(|d| d.known.clone()).collect();
                }
                self.save();
                tracing::info!("signed in to LG ThinQ");
                self.notifier.setup_updated(SetupStep::new(
                    flow,
                    Step::done(
                        "Signed in to LG ThinQ",
                        Some(match n {
                            1 => "1 appliance found. Appliances added in the LG ThinQ app later come by themselves.".into(),
                            n => format!("{n} appliances found. Appliances added in the LG ThinQ app later come by themselves."),
                        }),
                    ),
                ));
            }
        }
    }

    fn done(&mut self, d: Done) {
        match d {
            Done::SignedIn { flow, result } => self.signed_in_done(flow, result),
            Done::Synced(r) => {
                self.syncing = false;
                match r {
                    Ok(list) => {
                        self.sync_failures = 0;
                        self.cloud = (NetworkState::Running, None);
                        self.listed(list);
                    }
                    Err(ApiError::Token(_)) => self.refuse(),
                    Err(e) => {
                        let wait = RETRY[self.sync_failures.min(RETRY.len() - 1)];
                        self.sync_failures += 1;
                        self.sync_at = Some(Instant::now() + Duration::from_secs(wait));
                        self.want_sync = true;
                        self.cloud = (
                            NetworkState::Failed,
                            Some(format!("{e}; asked again in {} minutes", wait / 60)),
                        );
                    }
                }
            }
            Done::Certified(r) => {
                self.certifying = false;
                match r {
                    Ok((key, pem, topic, server)) => {
                        self.secrets.key = Some(key);
                        self.secrets.certificate = Some(pem);
                        self.secrets.topic = topic;
                        self.secrets.mqtt = server;
                        self.save();
                    }
                    Err(ApiError::Token(_)) => self.refuse(),
                    Err(e) => {
                        let wait = self.backoff;
                        self.backoff = (self.backoff * 2).min(PUSH_BACKOFF_MAX);
                        self.push_at = Some(Instant::now() + wait);
                        self.events = (
                            NetworkState::Failed,
                            Some(format!("{e}; tried again in {} s", wait.as_secs())),
                        );
                    }
                }
            }
            Done::Subscribed { ids, result } => {
                self.subscribing = false;
                match result {
                    Ok(()) => {
                        let until = homesm_base::time::now_ms()
                            + match self.opts.events_renew_ms {
                                Some(ms) => ms + EVENTS_EARLY_MS,
                                None => api::EVENT_HOURS * 3600 * 1000,
                            };
                        for id in ids {
                            if let Some(d) = self.devices.get_mut(&id) {
                                d.known.events_until = until;
                            }
                        }
                        self.store.devices = self.devices.values().map(|d| d.known.clone()).collect();
                        self.save();
                    }
                    Err(ApiError::Token(_)) => self.refuse(),
                    Err(e) => {
                        tracing::warn!("event subscriptions failed: {e}");
                        // Tried again in an hour.
                        let until = homesm_base::time::now_ms() + 3600 * 1000 + EVENTS_EARLY_MS;
                        for id in ids {
                            if let Some(d) = self.devices.get_mut(&id) {
                                d.known.events_until = d.known.events_until.max(until);
                            }
                        }
                    }
                }
            }
            Done::Sent { op, result } => {
                self.sending = self.sending.saturating_sub(1);
                self.sent(&op, result);
            }
            Done::Push { generation, up, end } => {
                if generation != self.generation {
                    return;
                }
                match (up, end) {
                    (Some(mqtt::Up::Connected), _) => {
                        self.connected_at = Some(Instant::now());
                        self.events = (NetworkState::Running, None);
                        if self.sync_on_connect {
                            self.sync_on_connect = false;
                            self.want_sync = true;
                        }
                    }
                    (Some(mqtt::Up::Message(m)), _) => self.message(&m),
                    (None, Some(end)) => self.push_ended(end),
                    _ => {}
                }
            }
        }
        self.kick();
        self.health();
    }

    fn push_ended(&mut self, end: mqtt::End) {
        self.push = None;
        let lasted = self.connected_at.take().map(|t| t.elapsed());
        if lasted.is_some_and(|l| l >= PUSH_SETTLED) {
            self.backoff = Duration::from_secs(1);
        }
        let wait = self.backoff;
        self.backoff = (self.backoff * 2).min(PUSH_BACKOFF_MAX);
        self.push_at = Some(Instant::now() + wait);
        self.sync_on_connect = true;
        let why = match end {
            mqtt::End::Refused(why) => {
                // A new certificate before the next try.
                self.secrets.certificate = None;
                why
            }
            mqtt::End::Broken(why) => why,
        };
        tracing::info!("LG's push service: {why}");
        self.events = (
            NetworkState::Failed,
            Some(format!("{why}; tried again in {} s", wait.as_secs())),
        );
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
            "sign_in" => (FlowState::Token, token_step(None)),
            "sign_out" if !self.signed_in() => (
                FlowState::Ended,
                Step::done(
                    "Not signed in",
                    Some("HomeSM is not signed in to LG ThinQ.".into()),
                ),
            ),
            "sign_out" => (
                FlowState::Confirm,
                Step::choice(
                    "Sign out of LG ThinQ",
                    Some(format!(
                        "HomeSM forgets the access token and its {} LG appliances, with what was set up for them. \
                         They stay in the LG ThinQ app; the token stays valid until you delete it on LG's page.",
                        self.devices.len()
                    )),
                    vec![
                        Choice::new("yes", "Sign out"),
                        Choice::new("no", "Stay signed in"),
                    ],
                ),
            ),
            _ => {
                return Err(RpcError::new(
                    code::INVALID_PARAMS,
                    format!("no set-up conversation {flow}"),
                ));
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
        let Some(f) = self.flows.get_mut(&flow_id) else {
            return Err(RpcError::new(code::INVALID_PARAMS, "no such set-up conversation"));
        };
        f.at = Instant::now();
        let step = match std::mem::replace(&mut f.state, FlowState::Ended) {
            FlowState::Token => {
                let token = input
                    .get("token")
                    .and_then(Json::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_owned();
                let country = input
                    .get("country")
                    .and_then(Json::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_ascii_uppercase();
                if token.len() < 8 || token.chars().any(char::is_whitespace) {
                    f.state = FlowState::Token;
                    token_step(Some(
                        "That is not an access token: copy the whole token from LG's page.",
                    ))
                } else {
                    let base = if api::region(&country).is_some() {
                        self.opts.base(&country)
                    } else {
                        None
                    };
                    match base {
                        None => {
                            f.state = FlowState::Token;
                            token_step(Some(&format!(
                                "LG ThinQ does not serve the country {country}: give the two letters of your LG account's country."
                            )))
                        }
                        Some(base) => {
                            let client_id = if self.secrets.client_id.is_empty() {
                                format!("homesm-{}", homesm_base::ids::random(24))
                            } else {
                                self.secrets.client_id.clone()
                            };
                            let api = Api {
                                base,
                                token: Secret::new(token),
                                country,
                                client_id,
                                api_key: self.opts.api_key.clone(),
                            };
                            if self
                                .jobs
                                .try_send(Job::SignIn {
                                    flow: flow_id.clone(),
                                    api,
                                })
                                .is_err()
                            {
                                f.state = FlowState::Token;
                                return Err(RpcError::new(
                                    code::BUSY,
                                    "HomeSM is busy with LG ThinQ: try again",
                                ));
                            }
                            f.state = FlowState::SigningIn;
                            Step::progress(
                                "Signing in",
                                Some("LG ThinQ is asked for your appliances, and HomeSM registers for their changes.".into()),
                                30.0,
                            )
                        }
                    }
                }
            }
            FlowState::SigningIn => {
                f.state = FlowState::SigningIn;
                Step::progress("Signing in", None, 50.0)
            }
            FlowState::Confirm => {
                if input.get("choice").and_then(Json::as_str) == Some("yes") {
                    self.sign_out();
                    self.health();
                    Step::done(
                        "Signed out",
                        Some("HomeSM is no longer signed in to LG ThinQ.".into()),
                    )
                } else {
                    Step::done("Still signed in", None)
                }
            }
            FlowState::Failed => {
                f.state = FlowState::Token;
                token_step(None)
            }
            FlowState::Ended => Step::done("Done", None),
        };
        Ok(SetupStep::new(flow_id, step))
    }

    fn sign_out(&mut self) {
        if let Some(api) = self.api() {
            let ids = self.devices.keys().cloned().collect();
            let _ = self.jobs.try_send(Job::SignOut { api, ids });
        }
        self.stop_push();
        for id in self.devices.keys().cloned().collect::<Vec<_>>() {
            self.remove(&id);
        }
        for p in self.pending.drain(..) {
            self.notifier
                .operation(Operation::new(&p.op, OpState::Failed).error("signed out of LG ThinQ"));
        }
        self.secrets = Secrets::default();
        self.store = Store::default();
        self.refused = false;
        self.want_sync = false;
        self.cloud = (NetworkState::Stopped, Some("Not signed in".into()));
        self.save();
        tracing::info!("signed out of LG ThinQ");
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
        let cmd = model::command(&d.known, &d.flat, &p.part, &p.capability, &p.command, &p.args)?;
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
        let api = self
            .api()
            .filter(|_| !self.refused)
            .ok_or_else(|| RpcError::new(code::NOT_READY, "not signed in to LG ThinQ"))?;
        if self.sending >= MAX_SENDING {
            return Err(RpcError::new(code::BUSY, "LG ThinQ is busy: try again later"));
        }
        self.sending += 1;
        tokio::spawn(send_command(
            api,
            p.op.clone(),
            p.device.clone(),
            cmd.payload,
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

    /// Commands LG accepted whose values the appliance now reports are
    /// confirmed.
    fn confirm(&mut self, id: &str) {
        let Some(d) = self.devices.get(id) else { return };
        let mut i = 0;
        while i < self.pending.len() {
            let p = &self.pending[i];
            if p.device == id && p.accepted && model::holds(&d.flat, &p.expect) {
                let p = self.pending.remove(i);
                self.notifier.operation(
                    Operation::new(&p.op, OpState::Confirmed)
                        .evidence("the appliance reported the new state through LG ThinQ"),
                );
            } else {
                i += 1;
            }
        }
    }

    fn sent(&mut self, op: &str, result: Result<(), ApiError>) {
        let Some(i) = self.pending.iter().position(|p| p.op == op) else {
            return;
        };
        match result {
            Ok(()) => {
                self.pending[i].accepted = true;
                let id = self.pending[i].device.clone();
                self.confirm(&id);
            }
            Err(e) => {
                if matches!(e, ApiError::Token(_)) {
                    self.refuse();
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
        let events = self
            .devices
            .values()
            .map(|d| d.known.events_until - EVENTS_EARLY_MS)
            .min()
            .filter(|_| self.signed_in() && !self.refused && !self.subscribing)
            .map(|ms| {
                let now = homesm_base::time::now_ms();
                Instant::now() + Duration::from_millis(ms.saturating_sub(now).max(1000) as u64)
            });
        [self.sync_at, self.push_at, events]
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
                        .evidence("LG ThinQ accepted it; the appliance did not report the new state in time")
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
        if self.push_at.is_some_and(|t| t <= now) {
            self.push_at = None;
        }
        self.kick();
        self.health();
    }

    fn health(&mut self) {
        let networks = vec![
            Network::new("thinq_cloud", self.cloud.0).detail(self.cloud.1.clone()),
            Network::new("thinq_push", self.events.0).detail(self.events.1.clone()),
        ];
        let trouble = if let Some(why) = &self.broken {
            Some(format!("{why}; fix or remove the file, then restart the module"))
        } else if self.refused {
            Some("LG did not take the access token: Sign in with LG ThinQ again with a new token.".to_owned())
        } else if self.cloud.0 == NetworkState::Failed {
            self.cloud.1.clone()
        } else if self.events.0 == NetworkState::Failed && self.signed_in() {
            Some(format!(
                "LG's push service: {}",
                self.events.1.clone().unwrap_or_default()
            ))
        } else {
            None
        };
        let h = match trouble {
            Some(t) => Health::new(HealthState::Degraded).detail(t).networks(networks),
            None if !self.signed_in() => Health::ok()
                .detail("Not signed in: Sign in with LG ThinQ.")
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
        self.stop_push();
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
                    "appliances are added in the LG ThinQ app; they come by themselves",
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
                    "an LG appliance is removed in the LG ThinQ app; it leaves HomeSM then",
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
    use super::*;

    #[test]
    fn info_offers_signing_in_and_out() {
        let i = info();
        assert_eq!(i.id, "thinq");
        assert_eq!(i.setup[0].id, "sign_in");
        assert_eq!(i.setup[1].id, "sign_out");
    }

    #[test]
    fn the_region_s_address() {
        let o = Options::from_args(&[]);
        assert_eq!(o.base("si").as_deref(), Some("https://api-eic.lgthinq.com"));
        assert_eq!(o.base("XX"), None);
        let o = Options::from_args(&["--api-url".into(), "http://127.0.0.1:9".into()]);
        assert_eq!(o.base("XX").as_deref(), Some("http://127.0.0.1:9"));
    }
}
