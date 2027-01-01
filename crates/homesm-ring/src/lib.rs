//! homesm-ring: the Ring module (id `ring`): Ring's doorbells and cameras,
//! and the Ring Alarm with its sensors (`docs/modules/ring.md`).
//!
//! The person signs in with their Ring e-mail address and password, and
//! the code Ring then sends; only the tokens are kept. Ring's device list
//! gives the doorbells and cameras (`api.rs`, `model.rs`), read when the
//! module starts, every ten minutes, and a few seconds after a command, as
//! Ring pushes their state only to its own app. A still picture is taken on
//! `snapshot` and served on this machine (`pictures.rs`). The Ring Alarm's
//! devices come over its real-time connection, which pushes every change
//! (`alarm.rs`).

mod alarm;
mod api;
#[cfg(test)]
mod broken_tests;
mod model;
mod store;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::time::Duration;

use homesm_base::Data;
use homesm_modkit::https::Client;
use homesm_modkit::{Args, Notifier, Request};
use homesm_oauth::Secret;
use homesm_oauth::oauth::{TokenError, Tokens};
use homesm_protocol::{
    Availability, Choice, CommandParams, Health, HealthState, ModuleInfo, Network, NetworkState, OpState,
    Operation, RpcError, SetupFlow, SetupStep, Step, code, connects, purpose,
};
use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::alarm::{FromAlarm, ToAlarm};
use crate::api::{ApiError, Hosts, Ring, SignIn};
use crate::model::{Alarm, AlarmKind, Listed};
use crate::store::{Secrets, Store};
use homesm_modkit::pictures::Pictures;

/// The client id Ring's token endpoint takes. Ring offers no developer
/// registration; HomeSM is built with the one the project agrees with Ring
/// (`HOMESM_RING_CLIENT_ID` at build time; the same variable at run time
/// takes precedence). Without one, signing in is not offered.
const CLIENT_ID: Option<&str> = option_env!("HOMESM_RING_CLIENT_ID");

/// How often Ring's device list is read: the cameras' batteries, lights,
/// sirens and connections, which Ring pushes only to its own app.
const LIST_EVERY: Duration = Duration::from_secs(10 * 60);
/// How long after a command the list is read, to see its effect: Ring's
/// list shows a change a few seconds after Ring took it.
const AFTER_COMMAND: Duration = Duration::from_secs(5);
/// Waits before the list is read again after a failure.
const LIST_RETRY: [u64; 4] = [60, 300, 900, 3600];
/// Waits before a renewal of the tokens is tried again after a failure.
const RENEW_RETRY: [u64; 4] = [30, 120, 600, 1800];
/// Open set-up conversations, at most; and how long one lasts.
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
/// Commands waiting for their outcome, at most; and the longest wait.
const MAX_PENDING: usize = homesm_protocol::MAX_COMMANDS;
const MAX_WAIT: Duration = Duration::from_secs(60);
/// Requests to Ring at once, at most.
const MAX_JOBS: usize = 16;
/// Locations with a Ring Alarm, at most.
const MAX_LOCATIONS: usize = 8;
/// A siren sounds this long unless the command says otherwise, and at most
/// this long.
const SIREN_DEFAULT_S: u64 = 30;
const SIREN_MAX_S: u64 = 300;

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("ring", "Ring", env!("CARGO_PKG_VERSION"))
        .offers(&["setup"])
        .setup(vec![
            SetupFlow::new("sign_in", "Sign in to Ring").purpose(purpose::ADD),
            SetupFlow::new("sign_out", "Sign out of Ring"),
        ])
        .connects(&[connects::SERVICE])
        .brands(&["Ring", "Ring Alarm"])
}

/// Where the module reaches Ring: the defaults, or what the tests give.
#[derive(Debug, Clone)]
pub struct Options {
    pub hosts: Hosts,
    pub client_id: String,
    pub list_every: Duration,
}

impl Options {
    pub fn from_args(rest: &[String]) -> Options {
        let arg = |name: &str| {
            rest.iter()
                .position(|a| a == name)
                .and_then(|i| rest.get(i + 1))
                .cloned()
        };
        let d = Hosts::default();
        Options {
            hosts: Hosts {
                oauth: arg("--oauth-url").unwrap_or(d.oauth),
                api: arg("--api-url").unwrap_or(d.api),
                app: arg("--app-url").unwrap_or(d.app),
                snaps: arg("--snaps-url").unwrap_or(d.snaps),
            },
            client_id: arg("--client-id")
                .or_else(|| homesm_oauth::setting("HOMESM_RING_CLIENT_ID", CLIENT_ID))
                .unwrap_or_default(),
            list_every: arg("--list-ms")
                .and_then(|m| m.parse().ok())
                .map(Duration::from_millis)
                .unwrap_or(LIST_EVERY),
        }
    }
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("ring");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let opts = Options::from_args(&args.rest);
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let mut m = Module::new(dir, opts, notifier);
        m.start();
        m.run(requests).await;
    });
    let result = runner.run(&args).await;
    task.abort();
    let _ = task.await;
    result
}

// ------------------------------------------------------------- the module

/// What a request to Ring gave, back in the module's task.
enum Done {
    SignIn {
        flow: String,
        result: SignIn,
    },
    /// After the tokens: the session made and the first list read.
    Session {
        flow: String,
        result: Result<Value, ApiError>,
    },
    Renewed(Result<Tokens, TokenError>),
    Listed(Result<Value, ApiError>),
    Command {
        op: String,
        result: Result<(), ApiError>,
    },
    Snapshot {
        op: String,
        result: Result<Vec<u8>, ApiError>,
    },
}

enum FlowState {
    Credentials,
    /// Waiting for Ring, with what the next step needs.
    Asking {
        email: String,
        password: Secret,
    },
    Code {
        email: String,
        password: Secret,
        to: String,
    },
    /// Signed in, waiting for the session and the list.
    Listing,
    ConfirmOut,
    Ended,
}

struct Flow {
    at: Instant,
    state: FlowState,
}

#[derive(Debug, Clone, PartialEq)]
enum Want {
    Light(u64, bool),
    Siren(u64, bool),
    /// The panel at a location reaching a state of the catalogue.
    Mode {
        zid: String,
        state: &'static str,
        seq: u64,
    },
}

struct Pending {
    op: String,
    want: Want,
    deadline: Instant,
    /// Ring took the command.
    accepted: bool,
}

struct AlarmConn {
    tx: mpsc::Sender<ToAlarm>,
    task: JoinHandle<()>,
    alarm: Alarm,
    up: bool,
    why: Option<String>,
    /// The base station each device's documents came from.
    src: BTreeMap<String, String>,
    /// Devices announced on this connection.
    announced: BTreeSet<String>,
}

struct Module {
    opts: Options,
    notifier: Notifier,
    dir: PathBuf,
    secrets: Secrets,
    store: Store,
    broken: Option<String>,
    /// When the tokens were issued, for their renewal.
    issued: i64,
    token_tx: watch::Sender<Option<Secret>>,
    cams: BTreeMap<u64, Listed>,
    alarms: BTreeMap<String, AlarmConn>,
    done_tx: mpsc::Sender<Done>,
    done_rx: mpsc::Receiver<Done>,
    alarm_tx: mpsc::Sender<FromAlarm>,
    alarm_rx: mpsc::Receiver<FromAlarm>,
    flows: HashMap<String, Flow>,
    pending: Vec<Pending>,
    next_list: Option<Instant>,
    listing: bool,
    list_failures: usize,
    renew_at: Option<Instant>,
    renewing: bool,
    renew_failures: usize,
    /// Ring refused the sign-in: the person signs in again.
    refused: bool,
    cloud: (NetworkState, Option<String>),
    jobs: usize,
    seq: u64,
    pictures: Pictures,
}

impl Module {
    fn new(dir: PathBuf, opts: Options, notifier: Notifier) -> Module {
        let (secrets, store, broken) = match store::load(&dir) {
            Ok((s, st)) => (s, st, None),
            Err(e) => (Secrets::default(), Store::default(), Some(e)),
        };
        let (done_tx, done_rx) = mpsc::channel(32);
        let (alarm_tx, alarm_rx) = mpsc::channel(64);
        let (token_tx, _) = watch::channel(secrets.tokens.as_ref().map(|t| t.access.clone()));
        Module {
            opts,
            notifier,
            dir,
            secrets,
            store,
            broken,
            issued: homesm_base::time::now_ms(),
            token_tx,
            cams: BTreeMap::new(),
            alarms: BTreeMap::new(),
            done_tx,
            done_rx,
            alarm_tx,
            alarm_rx,
            flows: HashMap::new(),
            pending: Vec::new(),
            next_list: None,
            listing: false,
            list_failures: 0,
            renew_at: None,
            renewing: false,
            renew_failures: 0,
            refused: false,
            cloud: (NetworkState::Starting, None),
            jobs: 0,
            seq: 0,
            pictures: Pictures::default(),
        }
    }

    fn ring(&self) -> Ring {
        Ring {
            hosts: self.opts.hosts.clone(),
            client_id: self.opts.client_id.clone(),
            hardware_id: self.secrets.hardware_id.clone(),
        }
    }

    fn token(&self) -> Option<Secret> {
        self.secrets.tokens.as_ref().map(|t| t.access.clone())
    }

    fn signed_in(&self) -> bool {
        self.secrets.tokens.is_some()
    }

    fn start(&mut self) {
        if let Some(why) = &self.broken {
            tracing::warn!("{why}");
        }
        // What was known shows at once, until Ring's list says more.
        for cam in self.store.cameras.clone() {
            let l = Listed {
                cam,
                state: model::CamState::default(),
                name: None,
            };
            let mut d = model::cam_device(&l, false);
            d.availability = Availability::Unknown;
            self.notifier.device(d);
            self.cams.insert(l.cam.id, l);
        }
        if let Some(t) = &self.secrets.tokens {
            let now = homesm_base::time::now_ms();
            if t.expires_at - now < 2 * 60_000 {
                self.renew_at = Some(Instant::now());
            } else {
                self.renew_at =
                    Some(Instant::now() + ms(t.renew_at(now.min(t.expires_at - 3_600_000)) - now));
                self.next_list = Some(Instant::now());
            }
        }
        tracing::info!("{} doorbells and cameras known", self.cams.len());
        self.report_health();
    }

    fn report_health(&self) {
        let mut problems = Vec::new();
        if let Some(why) = &self.broken {
            problems.push(format!("{why}; fix or remove the file, then restart the module"));
        }
        if self.refused {
            problems.push("Sign in to Ring again: Ring no longer accepts the sign-in".to_owned());
        }
        let mut networks = Vec::new();
        if self.signed_in() || self.refused {
            networks.push(Network::new("ring_cloud", self.cloud.0).detail(self.cloud.1.clone()));
            if self.cloud.0 == NetworkState::Failed
                && let Some(d) = &self.cloud.1
            {
                problems.push(d.clone());
            }
        }
        if !self.alarms.is_empty() {
            let up = self.alarms.values().filter(|a| a.up).count();
            let state = if up == self.alarms.len() {
                NetworkState::Running
            } else if up == 0 {
                NetworkState::Failed
            } else {
                NetworkState::Running
            };
            let why: Vec<String> = self.alarms.values().filter_map(|a| a.why.clone()).collect();
            let detail = if why.is_empty() {
                format!(
                    "the alarm's connection is open at {up} of {} locations",
                    self.alarms.len()
                )
            } else {
                format!(
                    "open at {up} of {} locations; {}",
                    self.alarms.len(),
                    why.join("; ")
                )
            };
            if state == NetworkState::Failed {
                problems.push(detail.clone());
            }
            networks.push(Network::new("ring_alarm", state).detail(detail));
        }
        let health = if !problems.is_empty() {
            Health::new(HealthState::Degraded).detail(problems.join("; "))
        } else if !self.signed_in() {
            Health::ok().detail("Not signed in".to_owned())
        } else {
            Health::ok()
        };
        self.notifier.health(health.networks(networks));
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
            tracing::warn!("writing the secrets failed: {e}");
        }
    }

    fn next_wake(&self) -> Instant {
        let mut at = Instant::now() + Duration::from_secs(24 * 3600);
        for t in [self.next_list, self.renew_at].into_iter().flatten() {
            at = at.min(t);
        }
        for p in &self.pending {
            at = at.min(p.deadline);
        }
        if let Some(f) = self.flows.values().map(|f| f.at + FLOW_TTL).min() {
            at = at.min(f);
        }
        at
    }

    async fn run(&mut self, mut requests: mpsc::Receiver<Request>) {
        loop {
            let wake = self.next_wake();
            tokio::select! {
                r = requests.recv() => match r {
                    Some(r) => if self.handle(r) { break },
                    None => break,
                },
                Some(d) = self.done_rx.recv() => self.on_done(d),
                Some(a) = self.alarm_rx.recv() => self.on_alarm(a),
                _ = tokio::time::sleep_until(wake) => self.on_timer(),
            }
        }
        self.stop_alarms();
        self.save();
        tracing::info!("stopped");
    }

    /// Runs a request to Ring in a task of its own; its result comes back
    /// as a [`Done`].
    fn spawn<F>(&mut self, job: F)
    where
        F: std::future::Future<Output = Done> + Send + 'static,
    {
        self.jobs += 1;
        let tx = self.done_tx.clone();
        tokio::spawn(async move {
            let d = job.await;
            let _ = tx.send(d).await;
        });
    }

    fn handle(&mut self, req: Request) -> bool {
        match req {
            Request::Command { params, reply } => {
                let _ = reply.send(self.command(params));
            }
            Request::OperationStart { reply, .. } => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "the Ring module has no long operations",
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

    // ------------------------------------------------------------ timers

    fn on_timer(&mut self) {
        let now = Instant::now();
        self.flows.retain(|_, f| now.duration_since(f.at) < FLOW_TTL);
        if self.renew_at.is_some_and(|t| t <= now) && !self.renewing {
            self.renew_at = None;
            self.renew();
        }
        if self.next_list.is_some_and(|t| t <= now) && !self.listing && !self.renewing {
            self.next_list = None;
            self.list();
        }
        let (late, keep): (Vec<Pending>, Vec<Pending>) =
            self.pending.drain(..).partition(|p| p.deadline <= now);
        self.pending = keep;
        for p in late {
            let op = if p.accepted {
                Operation::new(&p.op, OpState::Sent).evidence(match p.want {
                    Want::Mode { .. } => {
                        "Ring took the change; the alarm did not report it in time".to_owned()
                    }
                    _ => "Ring took the command; its list did not show the change in time".to_owned(),
                })
            } else {
                Operation::new(&p.op, OpState::Unknown).evidence("Ring did not answer in time".to_owned())
            };
            self.notifier.operation(op);
        }
    }

    fn renew(&mut self) {
        let Some(refresh) = self.secrets.tokens.as_ref().and_then(|t| t.refresh.clone()) else {
            self.signed_out_by_ring("Ring gave no refresh token".into());
            return;
        };
        self.renewing = true;
        let ring = self.ring();
        self.spawn(async move { Done::Renewed(ring.renew(&Client::new(Vec::new()), &refresh).await) });
    }

    fn list(&mut self) {
        let Some(token) = self.token() else {
            return;
        };
        self.listing = true;
        let ring = self.ring();
        self.spawn(async move { Done::Listed(ring.devices(&Client::new(Vec::new()), &token).await) });
    }

    /// Lists again soon, after a command.
    fn list_soon(&mut self) {
        let at = Instant::now() + AFTER_COMMAND;
        self.next_list = Some(self.next_list.map_or(at, |t| t.min(at)));
    }

    fn signed_out_by_ring(&mut self, why: String) {
        tracing::warn!("Ring ended the sign-in: {why}");
        self.refused = true;
        self.cloud = (
            NetworkState::Failed,
            Some(format!("Ring refused the sign-in: {why}")),
        );
        self.secrets.tokens = None;
        self.save_secrets();
        self.token_tx.send_replace(None);
        self.next_list = None;
        self.renew_at = None;
        self.report_health();
    }

    fn tokens(&mut self, t: Tokens) {
        let now = homesm_base::time::now_ms();
        self.issued = now;
        self.renew_at = Some(Instant::now() + ms(t.renew_at(now) - now));
        self.token_tx.send_replace(Some(t.access.clone()));
        self.secrets.tokens = Some(t);
        self.refused = false;
        self.save_secrets();
    }

    // ----------------------------------------------------------- results

    fn on_done(&mut self, d: Done) {
        self.jobs = self.jobs.saturating_sub(1);
        match d {
            Done::SignIn { flow, result } => self.on_sign_in(flow, result),
            Done::Session { flow, result } => {
                let step = match result {
                    Ok(list) => {
                        self.take_list(&list);
                        self.cloud = (NetworkState::Running, None);
                        self.next_list = Some(Instant::now() + self.opts.list_every);
                        let cams = self.cams.len();
                        let bells = self.cams.values().filter(|l| l.cam.doorbell).count();
                        Step::done(
                            "Signed in to Ring",
                            Some(format!(
                                "HomeSM found {bells} doorbells and {} cameras{}.",
                                cams - bells,
                                if self.store_locations().is_empty() {
                                    String::new()
                                } else {
                                    "; a Ring Alarm's devices follow as its connection opens".into()
                                }
                            )),
                        )
                    }
                    Err(e) => {
                        self.cloud = (NetworkState::Failed, Some(e.to_string()));
                        self.next_list = Some(Instant::now() + Duration::from_secs(LIST_RETRY[0]));
                        Step::error(
                            "Signed in, but the devices could not be read",
                            Some(format!("{e}. HomeSM tries again by itself in a minute.")),
                        )
                    }
                };
                self.report_health();
                if let Some(f) = self.flows.get_mut(&flow) {
                    f.state = FlowState::Ended;
                    self.notifier.setup_updated(SetupStep::new(flow, step));
                }
            }
            Done::Renewed(r) => {
                self.renewing = false;
                match r {
                    Ok(t) => {
                        self.renew_failures = 0;
                        self.tokens(t);
                        if self.next_list.is_none() && !self.listing {
                            self.next_list = Some(Instant::now());
                        }
                    }
                    Err(TokenError::Refused(why)) => self.signed_out_by_ring(why),
                    Err(TokenError::Failed(why)) => {
                        let wait = RENEW_RETRY[self.renew_failures.min(RENEW_RETRY.len() - 1)];
                        self.renew_failures += 1;
                        self.renew_at = Some(Instant::now() + Duration::from_secs(wait));
                        self.cloud = (
                            NetworkState::Failed,
                            Some(format!("{why}; tried again in {wait} s")),
                        );
                        self.report_health();
                    }
                }
            }
            Done::Listed(r) => {
                self.listing = false;
                match r {
                    Ok(list) => {
                        self.list_failures = 0;
                        self.take_list(&list);
                        if self.cloud.0 != NetworkState::Running {
                            self.cloud = (NetworkState::Running, None);
                            self.report_health();
                        }
                        let every = Instant::now() + self.opts.list_every;
                        self.next_list = Some(self.next_list.map_or(every, |t| t.min(every)));
                    }
                    Err(ApiError::Unauthorized) => {
                        self.renew_at = Some(Instant::now());
                        self.next_list = Some(Instant::now() + Duration::from_secs(1));
                    }
                    Err(e) => {
                        let wait = match &e {
                            ApiError::TooMany(ms) => (*ms / 1000).max(1) as u64,
                            _ => LIST_RETRY[self.list_failures.min(LIST_RETRY.len() - 1)],
                        };
                        self.list_failures += 1;
                        self.cloud = (
                            NetworkState::Failed,
                            Some(format!("{e}; tried again in {wait} s")),
                        );
                        self.next_list = Some(Instant::now() + Duration::from_secs(wait));
                        self.report_health();
                    }
                }
            }
            Done::Command { op, result } => {
                let Some(i) = self.pending.iter().position(|p| p.op == op) else {
                    return;
                };
                match result {
                    Ok(()) => {
                        self.pending[i].accepted = true;
                        self.list_soon();
                    }
                    Err(e) => {
                        self.pending.remove(i);
                        if e == ApiError::Unauthorized {
                            self.renew_at = Some(Instant::now());
                        }
                        self.notifier
                            .operation(Operation::new(&op, OpState::Failed).error(e.to_string()));
                    }
                }
            }
            Done::Snapshot { op, result } => {
                let pictures = self.pictures.clone();
                let notifier = self.notifier.clone();
                match result {
                    Ok(jpeg) => {
                        let kib = jpeg.len() / 1024;
                        tokio::spawn(async move {
                            let op = match pictures.keep(bytes::Bytes::from(jpeg)).await {
                                Ok(url) => Operation::new(&op, OpState::Confirmed)
                                    .evidence(format!("Ring gave the camera's picture ({kib} KiB)"))
                                    .result("picture", Data::Text(url)),
                                Err(e) => Operation::new(&op, OpState::Failed).error(e),
                            };
                            notifier.operation(op);
                        });
                    }
                    Err(e) => {
                        if e == ApiError::Unauthorized {
                            self.renew_at = Some(Instant::now());
                        }
                        notifier.operation(Operation::new(&op, OpState::Failed).error(e.to_string()));
                    }
                }
            }
        }
    }

    fn store_locations(&self) -> BTreeSet<String> {
        self.cams
            .values()
            .map(|l| l.cam.location.clone())
            .filter(|l| !l.is_empty())
            .collect()
    }

    /// Takes in Ring's device list: devices new, changed and gone; the
    /// values; the alarm's connections; commands waiting for a change.
    fn take_list(&mut self, list: &Value) {
        let listed = model::parse_devices(list);
        let ids: BTreeSet<u64> = listed.iter().map(|l| l.cam.id).collect();
        let gone: Vec<u64> = self.cams.keys().filter(|id| !ids.contains(id)).copied().collect();
        for id in gone {
            self.cams.remove(&id);
            self.notifier.removed(&model::cam_id(id));
        }
        let mut changed = false;
        for l in listed {
            let known = self.store.cameras.iter().position(|c| c.id == l.cam.id);
            let fresh = known.is_none();
            let shape_changed = known.is_some_and(|i| self.store.cameras[i] != l.cam);
            let before = self.cams.get(&l.cam.id).map(|o| (o.cam.clone(), o.state.online));
            if fresh || shape_changed || before.as_ref() != Some(&(l.cam.clone(), l.state.online)) {
                self.notifier.device(model::cam_device(&l, fresh));
            }
            for (part, cap, value, data) in model::cam_values(&l) {
                self.notifier
                    .value(&model::cam_id(l.cam.id), part, cap, value, data);
            }
            match known {
                None => {
                    self.store.cameras.push(l.cam.clone());
                    changed = true;
                }
                Some(i) if shape_changed => {
                    self.store.cameras[i] = l.cam.clone();
                    changed = true;
                }
                _ => {}
            }
            self.cams.insert(l.cam.id, l);
        }
        let before = self.store.cameras.len();
        self.store.cameras.retain(|c| ids.contains(&c.id));
        if changed || before != self.store.cameras.len() {
            self.save();
        }
        // Commands waiting for the list.
        let cams = &self.cams;
        let mut confirmed = Vec::new();
        self.pending.retain(|p| {
            let done = match &p.want {
                Want::Light(id, on) => cams.get(id).and_then(|l| l.state.light_on) == Some(*on),
                Want::Siren(id, on) => cams.get(id).and_then(|l| l.state.siren_on) == Some(*on),
                Want::Mode { .. } => false,
            };
            if done && p.accepted {
                confirmed.push((p.op.clone(), p.want.clone()));
            }
            !(done && p.accepted)
        });
        for (op, want) in confirmed {
            let what = match want {
                Want::Light(_, true) => "Ring's list shows the light on",
                Want::Light(_, false) => "Ring's list shows the light off",
                Want::Siren(_, true) => "Ring's list shows the siren sounding",
                _ => "Ring's list shows the siren quiet",
            };
            self.notifier
                .operation(Operation::new(&op, OpState::Confirmed).evidence(what.to_owned()));
        }
        self.start_alarms(list);
    }

    // ------------------------------------------------------------- alarm

    /// Opens the alarm's connection at each location with a base station.
    fn start_alarms(&mut self, list: &Value) {
        let mut locations = BTreeSet::new();
        for key in ["base_stations", "beams_bridges"] {
            for b in list.get(key).and_then(Value::as_array).into_iter().flatten() {
                if let Some(l) = b
                    .get("location_id")
                    .and_then(Value::as_str)
                    .filter(|l| !l.is_empty())
                {
                    locations.insert(l.to_owned());
                }
            }
        }
        let gone: Vec<String> = self
            .alarms
            .keys()
            .filter(|l| !locations.contains(*l))
            .cloned()
            .collect();
        for l in gone {
            if let Some(a) = self.alarms.remove(&l) {
                a.task.abort();
                for zid in a.announced {
                    self.notifier.removed(&model::alarm_id(&zid));
                    self.store.alarm.retain(|x| *x != model::alarm_id(&zid));
                }
                self.save();
            }
        }
        for l in locations.into_iter().take(MAX_LOCATIONS) {
            if self.alarms.contains_key(&l) {
                continue;
            }
            let (tx, rx) = mpsc::channel(8);
            let task = tokio::spawn(alarm::run(
                l.clone(),
                self.ring(),
                self.token_tx.subscribe(),
                rx,
                self.alarm_tx.clone(),
            ));
            self.alarms.insert(
                l,
                AlarmConn {
                    tx,
                    task,
                    alarm: Alarm::default(),
                    up: false,
                    why: None,
                    src: BTreeMap::new(),
                    announced: BTreeSet::new(),
                },
            );
            self.report_health();
        }
    }

    fn stop_alarms(&mut self) {
        for (_, a) in std::mem::take(&mut self.alarms) {
            a.task.abort();
        }
    }

    fn on_alarm(&mut self, note: FromAlarm) {
        let now = homesm_base::time::now_ms();
        match note {
            FromAlarm::Up { location } => {
                if let Some(a) = self.alarms.get_mut(&location) {
                    a.up = true;
                    a.why = None;
                }
                self.report_health();
            }
            FromAlarm::Down { location, why } => {
                if let Some(a) = self.alarms.get_mut(&location) {
                    a.up = false;
                    a.why = Some(why);
                    for zid in &a.announced {
                        self.notifier
                            .availability(&model::alarm_id(zid), Availability::Offline);
                    }
                    a.announced.clear();
                }
                self.report_health();
            }
            FromAlarm::Refused { location } => {
                if let Some(a) = self.alarms.get_mut(&location) {
                    a.up = false;
                }
                self.renew_at = Some(Instant::now());
            }
            FromAlarm::Answer { seq, ok, .. } => {
                if ok {
                    for p in self.pending.iter_mut() {
                        if matches!(&p.want, Want::Mode { seq: s, .. } if *s == seq) {
                            p.accepted = true;
                        }
                    }
                } else if let Some(i) = self
                    .pending
                    .iter()
                    .position(|p| matches!(&p.want, Want::Mode { seq: s, .. } if *s == seq))
                {
                    let p = self.pending.remove(i);
                    self.notifier.operation(
                        Operation::new(&p.op, OpState::Failed)
                            .error("The Ring Alarm refused the change".to_owned()),
                    );
                }
            }
            FromAlarm::Docs { location, src, body } => {
                let Some(a) = self.alarms.get_mut(&location) else {
                    return;
                };
                let panel_before = a
                    .alarm
                    .panel()
                    .and_then(|z| a.alarm.docs.get(z))
                    .map(|d| model::panel_state(d, now));
                let changed = a.alarm.take(&body);
                let mut new_ids = Vec::new();
                for zid in &changed {
                    if a.alarm.kind(zid).is_none() {
                        continue;
                    }
                    if let Some(s) = &src {
                        a.src.insert(zid.clone(), s.clone());
                    }
                    let id = model::alarm_id(zid);
                    if !a.announced.contains(zid) {
                        let fresh = !self.store.alarm.contains(&id);
                        if let Some(d) = model::alarm_device(&a.alarm, zid, fresh) {
                            self.notifier.device(d);
                            a.announced.insert(zid.clone());
                            if fresh {
                                new_ids.push(id.clone());
                            }
                        }
                    }
                    for (cap, value, data) in model::alarm_values(&a.alarm, zid, now) {
                        self.notifier.value(&id, "main", cap, value, data);
                    }
                }
                // The panel: an alarm going off, and arming waited for.
                if let Some(zid) = a.alarm.panel().map(str::to_owned)
                    && let Some(doc) = a.alarm.docs.get(&zid)
                {
                    let state = model::panel_state(doc, now);
                    if state == "triggered" && panel_before != Some("triggered") {
                        self.notifier
                            .event(&model::alarm_id(&zid), "main", "alarm_panel", "triggered", None);
                    }
                    let mut confirmed = Vec::new();
                    self.pending.retain(|p| match &p.want {
                        Want::Mode {
                            zid: z, state: want, ..
                        } if *z == zid && (state == *want || (state == "arming" && *want != "disarmed")) => {
                            confirmed.push((p.op.clone(), state));
                            false
                        }
                        _ => true,
                    });
                    for (op, s) in confirmed {
                        self.notifier.operation(
                            Operation::new(&op, OpState::Confirmed)
                                .evidence(format!("The Ring Alarm reported {}", words(s))),
                        );
                    }
                }
                if !new_ids.is_empty() {
                    self.store.alarm.extend(new_ids);
                    self.save();
                }
            }
        }
    }

    // ---------------------------------------------------------- commands

    fn command(&mut self, p: CommandParams) -> Result<(), RpcError> {
        let deadline = Instant::now() + Duration::from_millis(p.deadline_ms).min(MAX_WAIT);
        if let Some(zid) = p.device.strip_prefix("ring_alarm_") {
            return self.alarm_command(zid.to_owned(), &p, deadline);
        }
        let Some(l) = model::ring_id(&p.device).and_then(|id| self.cams.get(&id)) else {
            return Err(RpcError::new(
                code::UNKNOWN_DEVICE,
                format!("no device {}", p.device),
            ));
        };
        let (id, light, siren, light_on) = (l.cam.id, l.cam.light, l.cam.siren, l.state.light_on);
        let Some(token) = self.token() else {
            return Err(RpcError::new(code::NOT_READY, "HomeSM is not signed in to Ring"));
        };
        if self.pending.len() >= MAX_PENDING || self.jobs >= MAX_JOBS {
            return Err(RpcError::new(code::BUSY, "too many commands are waiting"));
        }
        let ring = self.ring();
        let op = p.op.clone();
        match (p.part.as_str(), p.capability.as_str(), p.command.as_str()) {
            ("main", "camera", "snapshot") => {
                no_args(&p)?;
                self.spawn(async move {
                    let result = ring.snapshot(&Client::new(Vec::new()), &token, id).await;
                    Done::Snapshot { op, result }
                });
            }
            ("spotlight", "onoff", c @ ("turn_on" | "turn_off" | "toggle")) if light => {
                no_args(&p)?;
                let on = match c {
                    "turn_on" => true,
                    "turn_off" => false,
                    _ => !light_on.unwrap_or(false),
                };
                self.pending.push(Pending {
                    op: op.clone(),
                    want: Want::Light(id, on),
                    deadline,
                    accepted: false,
                });
                self.spawn(async move {
                    let result = ring.light(&Client::new(Vec::new()), &token, id, on).await;
                    Done::Command { op, result }
                });
            }
            ("siren", "siren", c @ ("start" | "stop")) if siren => {
                let seconds = if c == "start" {
                    for k in p.args.keys() {
                        if k != "duration" && k != "tone" {
                            return Err(RpcError::new(
                                code::INVALID_ARGUMENTS,
                                format!("unknown argument {k}"),
                            ));
                        }
                    }
                    if p.args.contains_key("tone") {
                        return Err(RpcError::new(
                            code::INVALID_ARGUMENTS,
                            "a Ring camera's siren has one tone",
                        ));
                    }
                    let s = match p.args.get("duration") {
                        None => SIREN_DEFAULT_S,
                        Some(d) => d
                            .as_str()
                            .and_then(homesm_base::time::parse_duration)
                            .filter(|ms| *ms >= 1000 && *ms <= SIREN_MAX_S as i64 * 1000)
                            .map(|ms| (ms / 1000) as u64)
                            .ok_or_else(|| {
                                RpcError::new(
                                    code::INVALID_ARGUMENTS,
                                    format!("a duration of 1 s to {SIREN_MAX_S} s"),
                                )
                            })?,
                    };
                    Some(s)
                } else {
                    no_args(&p)?;
                    None
                };
                self.pending.push(Pending {
                    op: op.clone(),
                    want: Want::Siren(id, seconds.is_some()),
                    deadline,
                    accepted: false,
                });
                self.spawn(async move {
                    let result = ring.siren(&Client::new(Vec::new()), &token, id, seconds).await;
                    Done::Command { op, result }
                });
            }
            (part, cap, cmd) => {
                return Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    format!("{} has no {cap}.{cmd} on {part}", p.device),
                ));
            }
        }
        Ok(())
    }

    fn alarm_command(&mut self, zid: String, p: &CommandParams, deadline: Instant) -> Result<(), RpcError> {
        let found = self
            .alarms
            .iter()
            .find(|(_, a)| a.announced.contains(&zid))
            .map(|(l, _)| l.clone());
        let Some(location) = found else {
            return Err(RpcError::new(
                code::UNKNOWN_DEVICE,
                format!("no device {}", p.device),
            ));
        };
        let Some(a) = self.alarms.get(&location) else {
            return Err(RpcError::new(
                code::UNKNOWN_DEVICE,
                format!("no device {}", p.device),
            ));
        };
        if a.alarm.kind(&zid) != Some(AlarmKind::Panel) || p.part != "main" || p.capability != "alarm_panel" {
            return Err(RpcError::new(
                code::UNSUPPORTED_COMMAND,
                format!("{} takes no such command", p.device),
            ));
        }
        let state: &'static str = match p.command.as_str() {
            "arm" => {
                let mode = p.args.get("mode").and_then(Data::as_str).unwrap_or_default();
                if p.args.len() != 1 {
                    return Err(RpcError::new(
                        code::INVALID_ARGUMENTS,
                        "arm takes one argument, mode",
                    ));
                }
                match mode {
                    "armed_home" => "armed_home",
                    "armed_away" => "armed_away",
                    _ => {
                        return Err(RpcError::new(
                            code::INVALID_ARGUMENTS,
                            "the Ring Alarm arms at home (armed_home) or away (armed_away)",
                        ));
                    }
                }
            }
            "disarm" => {
                no_args(p)?;
                "disarmed"
            }
            other => {
                return Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    format!("no alarm_panel.{other}"),
                ));
            }
        };
        if !a.up {
            return Err(RpcError::new(
                code::NOT_READY,
                "the alarm's connection is not open",
            ));
        }
        let Some(dst) = a.src.get(&zid).cloned() else {
            return Err(RpcError::new(
                code::NOT_READY,
                "the alarm's base station is not known yet",
            ));
        };
        if self.pending.len() >= MAX_PENDING {
            return Err(RpcError::new(code::BUSY, "too many commands are waiting"));
        }
        self.seq += 1;
        let seq = 1000 + self.seq;
        let mode = model::ring_mode(state).unwrap_or("none");
        a.tx.try_send(ToAlarm::Set {
            seq,
            dst,
            body: alarm::switch_mode(&zid, mode),
        })
        .map_err(|_| RpcError::new(code::BUSY, "the alarm's connection is busy"))?;
        self.pending.push(Pending {
            op: p.op.clone(),
            want: Want::Mode { zid, state, seq },
            deadline,
            accepted: false,
        });
        Ok(())
    }

    fn remove(&mut self, device: &str) -> Result<(), RpcError> {
        // A device is removed in Ring's app; removing it here leaves it
        // until Ring's list no longer has it.
        if model::ring_id(device).is_some_and(|id| self.cams.contains_key(&id))
            || self
                .alarms
                .values()
                .any(|a| a.announced.iter().any(|z| model::alarm_id(z) == device))
        {
            return Err(RpcError::new(
                code::UNSUPPORTED_COMMAND,
                "a Ring device is removed in Ring's app; sign out of Ring to remove them all",
            ));
        }
        Err(RpcError::new(code::UNKNOWN_DEVICE, format!("no device {device}")))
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
                        "Ring's sign-in takes the id of the program that signs in, and this build of HomeSM \
                         has none. Without it Ring cannot be signed in to."
                            .into(),
                    ),
                ),
            ),
            "sign_in" => (FlowState::Credentials, credentials_step(None)),
            "sign_out" if !self.signed_in() => (
                FlowState::Ended,
                Step::done("Not signed in", Some("HomeSM is not signed in to Ring.".into())),
            ),
            "sign_out" => (
                FlowState::ConfirmOut,
                Step::choice(
                    "Sign out of Ring",
                    Some(format!(
                        "HomeSM forgets the sign-in and its {} Ring devices, with what was set up for them. \
                         They stay in Ring's app.",
                        self.cams.len() + self.alarms.values().map(|a| a.announced.len()).sum::<usize>()
                    )),
                    vec![
                        Choice::new("sign_out", "Sign out"),
                        Choice::new("keep", "Stay signed in"),
                    ],
                ),
            ),
            other => {
                return Err(RpcError::new(
                    code::INVALID_ARGUMENTS,
                    format!("no set-up conversation {other}"),
                ));
            }
        };
        self.flows.insert(id.clone(), Flow { at: now, state });
        Ok(SetupStep::new(id, step))
    }

    fn setup_step(&mut self, flow_id: String, input: Map<String, Value>) -> Result<SetupStep, RpcError> {
        let Some(flow) = self.flows.get_mut(&flow_id) else {
            return Err(RpcError::new(
                code::INVALID_ARGUMENTS,
                "this set-up conversation has ended",
            ));
        };
        let text = |k: &str| {
            input
                .get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default()
                .to_owned()
        };
        let state = std::mem::replace(&mut flow.state, FlowState::Ended);
        let step = match state {
            FlowState::Credentials => {
                let email = text("email");
                let password = input
                    .get("password")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                if !email.contains('@') || email.len() > 254 || password.is_empty() || password.len() > 256 {
                    flow.state = FlowState::Credentials;
                    credentials_step(Some(
                        "Enter the e-mail address and the password of your Ring account.",
                    ))
                } else {
                    let password = Secret::new(password);
                    flow.state = FlowState::Asking {
                        email: email.clone(),
                        password: password.clone(),
                    };
                    let ring = self.ring();
                    let f = flow_id.clone();
                    self.spawn(async move {
                        let result = ring
                            .sign_in(&Client::new(Vec::new()), &email, &password, None)
                            .await;
                        Done::SignIn { flow: f, result }
                    });
                    Step::progress("Signing in to Ring", None, 30.0)
                }
            }
            FlowState::Code { email, password, to } => {
                let c: String = text("code").chars().filter(|c| !c.is_whitespace()).collect();
                if c.is_empty() || c.len() > 12 || !c.chars().all(|x| x.is_ascii_digit()) {
                    let step = code_step(&to, Some("Enter the code Ring sent: its digits."));
                    flow.state = FlowState::Code { email, password, to };
                    step
                } else {
                    flow.state = FlowState::Asking {
                        email: email.clone(),
                        password: password.clone(),
                    };
                    let ring = self.ring();
                    let f = flow_id.clone();
                    self.spawn(async move {
                        let result = ring
                            .sign_in(&Client::new(Vec::new()), &email, &password, Some(&c))
                            .await;
                        Done::SignIn { flow: f, result }
                    });
                    Step::progress("Checking the code", None, 60.0)
                }
            }
            FlowState::ConfirmOut => {
                if input.get("choice").and_then(Value::as_str) == Some("sign_out") {
                    self.sign_out();
                    Step::done(
                        "Signed out of Ring",
                        Some("HomeSM no longer reaches Ring.".into()),
                    )
                } else {
                    Step::done("Still signed in", None)
                }
            }
            s @ (FlowState::Asking { .. } | FlowState::Listing) => {
                flow.state = s;
                Step::progress("Waiting for Ring", None, 50.0)
            }
            FlowState::Ended => Step::done("Done", None),
        };
        Ok(SetupStep::new(flow_id, step))
    }

    fn on_sign_in(&mut self, flow: String, result: SignIn) {
        let Some(f) = self.flows.get_mut(&flow) else {
            return;
        };
        let state = std::mem::replace(&mut f.state, FlowState::Ended);
        let (email, password, to) = match state {
            FlowState::Asking { email, password } => (email, password, None::<String>),
            FlowState::Code { email, password, to } => (email, password, Some(to)),
            other => {
                f.state = other;
                return;
            }
        };
        let step = match result {
            SignIn::Tokens(t) => {
                // The password is let go here.
                drop(password);
                f.state = FlowState::Listing;
                self.tokens(t);
                self.cloud = (NetworkState::Starting, None);
                let ring = self.ring();
                let token = self.token();
                let fl = flow.clone();
                self.spawn(async move {
                    let client = Client::new(Vec::new());
                    let result = match token {
                        None => Err(ApiError::Unauthorized),
                        Some(t) => match ring.session(&client, &t).await {
                            Ok(()) => ring.devices(&client, &t).await,
                            Err(e) => Err(e),
                        },
                    };
                    Done::Session { flow: fl, result }
                });
                Step::progress("Reading your Ring devices", None, 80.0)
            }
            SignIn::Code(target) => {
                let s = code_step(&target, None);
                f.state = FlowState::Code {
                    email,
                    password,
                    to: target,
                };
                s
            }
            SignIn::BadCode => {
                let target = to.unwrap_or_else(|| "your phone".into());
                let s = code_step(
                    &target,
                    Some("Ring did not take that code. Enter the newest code Ring sent."),
                );
                f.state = FlowState::Code {
                    email,
                    password,
                    to: target,
                };
                s
            }
            SignIn::Refused(why) => {
                f.state = FlowState::Credentials;
                credentials_step(Some(&why))
            }
            SignIn::Wait(ms) => Step::error(
                "Ring asks to wait",
                Some(format!(
                    "Ring has had too many sign-ins from here. Try again in {} minutes.",
                    (ms / 60_000).max(1)
                )),
            ),
            SignIn::Failed(why) => Step::error("Ring could not be reached", Some(why)),
        };
        self.report_health();
        self.notifier.setup_updated(SetupStep::new(flow, step));
    }

    fn sign_out(&mut self) {
        self.secrets.tokens = None;
        self.refused = false;
        self.save_secrets();
        self.token_tx.send_replace(None);
        for id in std::mem::take(&mut self.cams).into_keys() {
            self.notifier.removed(&model::cam_id(id));
        }
        for (_, a) in std::mem::take(&mut self.alarms) {
            a.task.abort();
            for zid in a.announced {
                self.notifier.removed(&model::alarm_id(&zid));
            }
        }
        for p in self.pending.drain(..) {
            self.notifier
                .operation(Operation::new(&p.op, OpState::Failed).error("signed out of Ring".to_owned()));
        }
        self.store = Store::default();
        self.save();
        self.next_list = None;
        self.renew_at = None;
        self.cloud = (NetworkState::Stopped, None);
        self.report_health();
        tracing::info!("signed out");
    }
}

fn no_args(p: &CommandParams) -> Result<(), RpcError> {
    if p.args.is_empty() {
        Ok(())
    } else {
        Err(RpcError::new(
            code::INVALID_ARGUMENTS,
            format!("{} takes no arguments", p.command),
        ))
    }
}

fn ms(n: i64) -> Duration {
    Duration::from_millis(n.max(0) as u64)
}

/// A panel's state in words.
fn words(state: &str) -> &'static str {
    match state {
        "armed_home" => "armed at home",
        "armed_away" => "armed away",
        "arming" => "arming",
        "disarmed" => "disarmed",
        "pending" => "an entry delay",
        _ => "an alarm",
    }
}

fn credentials_step(error: Option<&str>) -> Step {
    let mut text =
        "Your Ring account's e-mail address and password. HomeSM sends the password to Ring once, \
                    to sign in, and never keeps it."
            .to_owned();
    if let Some(e) = error {
        text = format!("{e}\n\n{text}");
    }
    Step::form(
        "Sign in to Ring",
        Some(text),
        json!({
            "type": "object",
            "required": ["email", "password"],
            "properties": {
                "email": {"type": "string", "title": "E-mail address", "minLength": 3, "maxLength": 254},
                "password": {"type": "string", "title": "Password", "format": "password", "minLength": 1, "maxLength": 256}
            }
        }),
    )
}

fn code_step(to: &str, error: Option<&str>) -> Step {
    let mut text = format!("Ring sent a code to {to}. Enter it here.");
    if let Some(e) = error {
        text = format!("{e}\n\n{text}");
    }
    Step::form(
        "Enter Ring's code",
        Some(text),
        json!({
            "type": "object",
            "required": ["code"],
            "properties": {"code": {"type": "string", "title": "Code", "minLength": 4, "maxLength": 12}}
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_offers_sign_in_and_out() {
        let i = info();
        assert_eq!(i.id, "ring");
        assert_eq!(i.setup[0].id, "sign_in");
        assert_eq!(i.setup[1].id, "sign_out");
    }

    #[test]
    fn options_from_arguments() {
        let o = Options::from_args(&[
            "--api-url".into(),
            "http://127.0.0.1:1".into(),
            "--client-id".into(),
            "c".into(),
        ]);
        assert_eq!(o.hosts.api, "http://127.0.0.1:1");
        assert_eq!(o.hosts.oauth, api::OAUTH_URL);
        assert_eq!(o.client_id, "c");
        assert_eq!(o.list_every, LIST_EVERY);
    }
}
