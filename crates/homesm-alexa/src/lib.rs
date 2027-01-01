//! homesm-alexa: the Alexa Devices module (id `alexa`): the Echo speakers
//! and displays of a person's Amazon account (`docs/modules/alexa.md`).
//!
//! The person signs in on Amazon's own sign-in page, as the Alexa app
//! opens it, and pastes the address of the page Amazon ends on; HomeSM
//! never sees the password (`api.rs`). Amazon's web service then gives the
//! devices, what they play, do-not-disturb and the Echo devices' own
//! sensors, read every five minutes and a few seconds after a command, as
//! Amazon pushes nothing to programs outside its own apps; it takes
//! announcements, speech, the volume and playback (`model.rs`).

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
use homesm_oauth::Secret;
use homesm_protocol::{
    Availability, Choice, CommandParams, Health, HealthState, ModuleInfo, Network, NetworkState, OpState,
    Operation, RpcError, SetupFlow, SetupStep, Step, code, connects, purpose,
};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::api::{Alexa, Amazon, AmazonError, App, Hosts, Registered};
use crate::model::{Echo, Listed, Playing, Sensors};
use crate::store::{Account, Secrets, Store};

/// The identity HomeSM signs in to Amazon with: the device type Amazon
/// knows for the program, its name and version. Amazon offers no
/// registration for these interfaces; the identity is given when HomeSM is
/// built (`HOMESM_ALEXA_DEVICE_TYPE`, `HOMESM_ALEXA_APP_NAME`,
/// `HOMESM_ALEXA_APP_VERSION`; the same variables at run
/// time take precedence). Without a device type, signing in is not offered.
const DEVICE_TYPE: Option<&str> = option_env!("HOMESM_ALEXA_DEVICE_TYPE");
const APP_NAME: Option<&str> = option_env!("HOMESM_ALEXA_APP_NAME");
const APP_VERSION: Option<&str> = option_env!("HOMESM_ALEXA_APP_VERSION");

/// How often the devices, what they play, do-not-disturb and the sensors
/// are read.
const READ_EVERY: Duration = Duration::from_secs(5 * 60);
/// How long after a command they are read, to see its effect.
const AFTER_COMMAND: Duration = Duration::from_secs(3);
/// How often the smart-home list is read for the Echo devices' sensors.
const SMART_HOME_EVERY: Duration = Duration::from_secs(6 * 3600);
/// How often the web service's cookies are renewed.
const COOKIES_EVERY: Duration = Duration::from_secs(24 * 3600);
/// Waits before a read or a renewal is tried again after a failure.
const RETRY: [u64; 4] = [60, 300, 900, 3600];
/// Open set-up conversations, at most; and how long one lasts.
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
/// Commands waiting for their outcome, at most; and the longest wait.
const MAX_PENDING: usize = homesm_protocol::MAX_COMMANDS;
const MAX_WAIT: Duration = Duration::from_secs(60);
/// Requests to Amazon running at once, at most.
const MAX_JOBS: usize = 8;

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("alexa", "Alexa Devices", env!("CARGO_PKG_VERSION"))
        .offers(&["setup"])
        .setup(vec![
            SetupFlow::new("sign_in", "Sign in with Amazon").purpose(purpose::ADD),
            SetupFlow::new("sign_out", "Sign out of Amazon"),
        ])
        .connects(&[connects::SERVICE])
        .brands(&["Amazon Alexa", "Alexa", "Amazon Echo", "Echo Show"])
}

/// Where the module reaches Amazon and what it signs in as.
#[derive(Debug, Clone)]
pub struct Options {
    /// The tests' fakes, in place of Amazon's hosts for the country.
    pub hosts: Option<Hosts>,
    /// The tests' address of the sign-in page (its link must be https).
    pub sign_in: Option<String>,
    pub app: Option<App>,
    pub read_every: Duration,
}

impl Options {
    pub fn from_args(rest: &[String]) -> Options {
        let arg = |name: &str| {
            rest.iter()
                .position(|a| a == name)
                .and_then(|i| rest.get(i + 1))
                .cloned()
        };
        let hosts = match (arg("--www-url"), arg("--api-url"), arg("--alexa-url")) {
            (Some(www), Some(api), Some(alexa)) => Some(Hosts { www, api, alexa }),
            _ => None,
        };
        let app = arg("--device-type")
            .or_else(|| homesm_oauth::setting("HOMESM_ALEXA_DEVICE_TYPE", DEVICE_TYPE))
            .map(|device_type| App {
                device_type,
                name: homesm_oauth::setting("HOMESM_ALEXA_APP_NAME", APP_NAME)
                    .unwrap_or_else(|| "Amazon Alexa".into()),
                version: homesm_oauth::setting("HOMESM_ALEXA_APP_VERSION", APP_VERSION)
                    .unwrap_or_else(|| "2.2.556530.0".into()),
            });
        Options {
            hosts,
            sign_in: arg("--sign-in-url"),
            app,
            read_every: arg("--read-ms")
                .and_then(|m| m.parse().ok())
                .map(Duration::from_millis)
                .unwrap_or(READ_EVERY),
        }
    }
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("alexa");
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

/// What a read gave.
#[derive(Debug, Default)]
struct ReadOut {
    /// The `csrf` Amazon set, when it set one.
    csrf: Option<String>,
    devices: Option<Value>,
    dnd: Option<Value>,
    players: Vec<(String, Value)>,
    sensors: Option<BTreeMap<String, Sensors>>,
    states: Option<Value>,
}

enum Done {
    Registered {
        flow: String,
        country: String,
        result: Result<Registered, AmazonError>,
    },
    Read {
        flow: Option<String>,
        result: Result<ReadOut, AmazonError>,
    },
    Cookies(Result<Vec<(String, Secret)>, AmazonError>),
    Command {
        op: String,
        result: Result<(), AmazonError>,
        evidence: String,
    },
}

enum FlowState {
    Country,
    Answer {
        country: String,
        url: String,
        verifier: Secret,
    },
    Waiting,
    ConfirmOut,
    Ended,
}

struct Flow {
    at: Instant,
    state: FlowState,
}

#[derive(Debug, Clone, PartialEq)]
enum Want {
    Playing(String, &'static str),
    Volume(String, f64),
    Dnd(String, bool),
    /// Taken by Amazon is all there is to know.
    Taken,
}

struct Pending {
    op: String,
    want: Want,
    deadline: Instant,
    accepted: bool,
    evidence: String,
}

struct Module {
    opts: Options,
    notifier: Notifier,
    dir: PathBuf,
    secrets: Secrets,
    store: Store,
    broken: Option<String>,
    echoes: BTreeMap<String, Listed>,
    dnd: BTreeMap<String, bool>,
    playing: BTreeMap<String, Playing>,
    sensors: BTreeMap<String, Sensors>,
    sensors_at: Option<Instant>,
    done_tx: mpsc::Sender<Done>,
    done_rx: mpsc::Receiver<Done>,
    flows: HashMap<String, Flow>,
    pending: Vec<Pending>,
    next_read: Option<Instant>,
    reading: bool,
    read_failures: usize,
    cookies_at: Option<Instant>,
    renewing: bool,
    renew_failures: usize,
    /// Amazon refused the sign-in: the person signs in again.
    refused: bool,
    cloud: (NetworkState, Option<String>),
    jobs: usize,
}

impl Module {
    fn new(dir: PathBuf, opts: Options, notifier: Notifier) -> Module {
        let (secrets, store, broken) = match store::load(&dir) {
            Ok((s, st)) => (s, st, None),
            Err(e) => (Secrets::default(), Store::default(), Some(e)),
        };
        let (done_tx, done_rx) = mpsc::channel(32);
        Module {
            opts,
            notifier,
            dir,
            secrets,
            store,
            broken,
            echoes: BTreeMap::new(),
            dnd: BTreeMap::new(),
            playing: BTreeMap::new(),
            sensors: BTreeMap::new(),
            sensors_at: None,
            done_tx,
            done_rx,
            flows: HashMap::new(),
            pending: Vec::new(),
            next_read: None,
            reading: false,
            read_failures: 0,
            cookies_at: None,
            renewing: false,
            renew_failures: 0,
            refused: false,
            cloud: (NetworkState::Starting, None),
            jobs: 0,
        }
    }

    fn country(&self) -> Option<(&'static str, &'static str, &'static str, &'static str)> {
        self.secrets
            .account
            .as_ref()
            .and_then(|a| api::country(&a.country))
    }

    fn locale(&self) -> &'static str {
        self.country().map_or("en-US", |c| c.3)
    }

    fn hosts_for(&self, country: &str) -> Hosts {
        self.opts
            .hosts
            .clone()
            .unwrap_or_else(|| Hosts::for_domain(api::country(country).map_or("com", |c| c.2)))
    }

    fn amazon(&self, country: &str) -> Option<Amazon> {
        Some(Amazon {
            hosts: self.hosts_for(country),
            app: self.opts.app.clone()?,
            domain: api::country(country).map_or("com", |c| c.2).to_owned(),
            serial: self.secrets.serial.clone(),
        })
    }

    fn alexa(&self) -> Option<Alexa> {
        let a = self.secrets.account.as_ref()?;
        Some(Alexa {
            base: self.hosts_for(&a.country).alexa,
            cookies: a.cookies.clone(),
            csrf: a.csrf.clone(),
        })
    }

    fn signed_in(&self) -> bool {
        self.secrets.account.is_some()
    }

    fn start(&mut self) {
        if let Some(why) = &self.broken {
            tracing::warn!("{why}");
        }
        for echo in self.store.echoes.clone() {
            let l = Listed {
                echo,
                online: false,
                software: None,
                name: None,
            };
            let mut d = model::device(&l, false);
            d.availability = Availability::Unknown;
            self.notifier.device(d);
            self.echoes.insert(l.echo.serial.clone(), l);
        }
        if let Some(a) = &self.secrets.account {
            self.next_read = Some(Instant::now());
            let age = homesm_base::time::now_ms() - a.cookies_at;
            let left = COOKIES_EVERY.as_millis() as i64 - age;
            self.cookies_at = Some(Instant::now() + Duration::from_millis(left.max(0) as u64));
        }
        tracing::info!("{} Echo devices known", self.echoes.len());
        self.report_health();
    }

    fn report_health(&self) {
        let mut problems = Vec::new();
        if let Some(why) = &self.broken {
            problems.push(format!("{why}; fix or remove the file, then restart the module"));
        }
        if self.refused {
            problems.push("Sign in with Amazon again: Amazon no longer accepts the sign-in".to_owned());
        }
        let mut networks = Vec::new();
        if self.signed_in() || self.refused {
            networks.push(Network::new("alexa_cloud", self.cloud.0).detail(self.cloud.1.clone()));
            if self.cloud.0 == NetworkState::Failed
                && let Some(d) = &self.cloud.1
            {
                problems.push(d.clone());
            }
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
        if self.broken.is_none()
            && let Err(e) = store::save(&self.dir, &self.store)
        {
            tracing::warn!("writing {} failed: {e}", store::FILE);
        }
    }

    fn save_secrets(&self) {
        if self.broken.is_none()
            && let Err(e) = store::save_secrets(&self.dir, &self.secrets)
        {
            tracing::warn!("writing the secrets failed: {e}");
        }
    }

    fn next_wake(&self) -> Instant {
        let mut at = Instant::now() + Duration::from_secs(24 * 3600);
        for t in [self.next_read, self.cookies_at].into_iter().flatten() {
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
                _ = tokio::time::sleep_until(wake) => self.on_timer(),
            }
        }
        self.save();
        tracing::info!("stopped");
    }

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
                    "the Alexa module has no long operations",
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
                let e = if self.echoes.keys().any(|s| model::echo_id(s) == device) {
                    RpcError::new(
                        code::UNSUPPORTED_COMMAND,
                        "an Echo device is removed in the Alexa app; sign out of Amazon to remove them all",
                    )
                } else {
                    RpcError::new(code::UNKNOWN_DEVICE, format!("no device {device}"))
                };
                let _ = reply.send(Err(e));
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
        if self.cookies_at.is_some_and(|t| t <= now) && !self.renewing {
            self.cookies_at = None;
            self.renew_cookies();
        }
        if self.next_read.is_some_and(|t| t <= now) && !self.reading && !self.renewing {
            self.next_read = None;
            self.read(None);
        }
        let (late, keep): (Vec<Pending>, Vec<Pending>) =
            self.pending.drain(..).partition(|p| p.deadline <= now);
        self.pending = keep;
        for p in late {
            let op = if p.accepted {
                Operation::new(&p.op, OpState::Sent)
                    .evidence(format!("{}; the device did not show it in time", p.evidence))
            } else {
                Operation::new(&p.op, OpState::Unknown).evidence("Amazon did not answer in time".to_owned())
            };
            self.notifier.operation(op);
        }
    }

    fn renew_cookies(&mut self) {
        let (Some(a), Some(amazon)) = (
            self.secrets.account.clone(),
            self.secrets
                .account
                .as_ref()
                .and_then(|a| self.amazon(&a.country)),
        ) else {
            return;
        };
        self.renewing = true;
        self.spawn(async move { Done::Cookies(amazon.cookies(&Client::new(Vec::new()), &a.refresh).await) });
    }

    /// Reads the devices, do-not-disturb, what they play and the sensors;
    /// the end of a sign-in when `flow` is given.
    fn read(&mut self, flow: Option<String>) {
        let Some(alexa) = self.alexa() else {
            return;
        };
        self.reading = true;
        let smart_home = self.sensors_at.is_none_or(|t| t <= Instant::now());
        if smart_home {
            self.sensors_at = Some(Instant::now() + SMART_HOME_EVERY);
        }
        let known: Vec<Echo> = self.echoes.values().map(|l| l.echo.clone()).collect();
        let sensors = self.sensors.clone();
        self.spawn(async move {
            let result = read_all(alexa, known, smart_home, sensors).await;
            Done::Read { flow, result }
        });
    }

    fn read_soon(&mut self) {
        let at = Instant::now() + AFTER_COMMAND;
        self.next_read = Some(self.next_read.map_or(at, |t| t.min(at)));
    }

    fn refused_by_amazon(&mut self, why: String) {
        tracing::warn!("Amazon ended the sign-in: {why}");
        self.refused = true;
        self.cloud = (
            NetworkState::Failed,
            Some(format!("Amazon refused the sign-in: {why}")),
        );
        self.secrets.account = None;
        self.save_secrets();
        self.next_read = None;
        self.cookies_at = None;
        self.report_health();
    }

    // ----------------------------------------------------------- results

    fn on_done(&mut self, d: Done) {
        self.jobs = self.jobs.saturating_sub(1);
        match d {
            Done::Registered {
                flow,
                country,
                result,
            } => {
                let step = match result {
                    Ok(r) => {
                        let mut csrf = [0u8; 4];
                        let _ = homesm_base::ids::fill(&mut csrf);
                        self.secrets.account = Some(Account {
                            country,
                            refresh: r.refresh,
                            cookies: r.cookies,
                            csrf: Secret::new(format!(
                                "{}",
                                100_000_000 + u32::from_le_bytes(csrf) % 900_000_000
                            )),
                            customer_id: r.customer_id,
                            cookies_at: homesm_base::time::now_ms(),
                        });
                        self.refused = false;
                        self.save_secrets();
                        self.cookies_at = Some(Instant::now() + COOKIES_EVERY);
                        self.sensors_at = None;
                        self.read(Some(flow.clone()));
                        None
                    }
                    Err(AmazonError::Refused(why)) => Some(Step::error(
                        "Amazon did not take the sign-in",
                        Some(format!(
                            "{why}. Start again; an address works for one sign-in only."
                        )),
                    )),
                    Err(e) => Some(Step::error("Amazon could not be reached", Some(e.to_string()))),
                };
                if let Some(step) = step
                    && let Some(f) = self.flows.get_mut(&flow)
                {
                    f.state = FlowState::Ended;
                    self.notifier.setup_updated(SetupStep::new(flow, step));
                }
                self.report_health();
            }
            Done::Read { flow, result } => {
                self.reading = false;
                let step = match result {
                    Ok(out) => {
                        self.read_failures = 0;
                        self.take(out);
                        if self.cloud.0 != NetworkState::Running {
                            self.cloud = (NetworkState::Running, None);
                            self.report_health();
                        }
                        let every = Instant::now() + self.opts.read_every;
                        self.next_read = Some(self.next_read.map_or(every, |t| t.min(every)));
                        Step::done(
                            "Signed in with Amazon",
                            Some(format!("HomeSM found {} Echo devices.", self.echoes.len())),
                        )
                    }
                    Err(AmazonError::Refused(why)) => {
                        // The cookies may have ended before their day: new ones first.
                        if self.renew_failures == 0 && !self.renewing {
                            self.renew_failures = 1;
                            self.renew_cookies();
                            self.next_read = Some(Instant::now() + Duration::from_secs(2));
                        } else {
                            self.refused_by_amazon(why.clone());
                        }
                        Step::error("Amazon refused the sign-in", Some(why))
                    }
                    Err(e) => {
                        let wait = match &e {
                            AmazonError::TooMany(ms) => (*ms / 1000).max(1) as u64,
                            _ => RETRY[self.read_failures.min(RETRY.len() - 1)],
                        };
                        self.read_failures += 1;
                        self.cloud = (
                            NetworkState::Failed,
                            Some(format!("{e}; tried again in {wait} s")),
                        );
                        self.next_read = Some(Instant::now() + Duration::from_secs(wait));
                        self.report_health();
                        Step::error(
                            "Signed in, but the devices could not be read",
                            Some(format!("{e}. HomeSM tries again by itself.")),
                        )
                    }
                };
                if let Some(flow) = flow
                    && let Some(f) = self.flows.get_mut(&flow)
                {
                    f.state = FlowState::Ended;
                    self.notifier.setup_updated(SetupStep::new(flow, step));
                }
            }
            Done::Cookies(r) => {
                self.renewing = false;
                match r {
                    Ok(cookies) => {
                        self.renew_failures = 0;
                        if let Some(a) = self.secrets.account.as_mut() {
                            a.cookies = cookies;
                            a.cookies_at = homesm_base::time::now_ms();
                        }
                        self.save_secrets();
                        self.cookies_at = Some(Instant::now() + COOKIES_EVERY);
                    }
                    Err(AmazonError::Refused(why)) => self.refused_by_amazon(why),
                    Err(e) => {
                        let wait = RETRY[self.renew_failures.min(RETRY.len() - 1)];
                        self.renew_failures += 1;
                        self.cookies_at = Some(Instant::now() + Duration::from_secs(wait));
                        self.cloud = (
                            NetworkState::Failed,
                            Some(format!("{e}; tried again in {wait} s")),
                        );
                        self.report_health();
                    }
                }
            }
            Done::Command { op, result, evidence } => {
                let Some(i) = self.pending.iter().position(|p| p.op == op) else {
                    return;
                };
                match result {
                    Ok(()) if self.pending[i].want == Want::Taken => {
                        self.pending.remove(i);
                        self.notifier
                            .operation(Operation::new(&op, OpState::Sent).evidence(evidence));
                    }
                    Ok(()) => {
                        self.pending[i].accepted = true;
                        self.pending[i].evidence = evidence;
                        self.read_soon();
                    }
                    Err(e) => {
                        self.pending.remove(i);
                        if matches!(e, AmazonError::Refused(_)) {
                            self.read_soon();
                        }
                        self.notifier
                            .operation(Operation::new(&op, OpState::Failed).error(e.to_string()));
                    }
                }
            }
        }
    }

    /// Takes in what a read gave.
    fn take(&mut self, out: ReadOut) {
        if let (Some(c), Some(a)) = (&out.csrf, self.secrets.account.as_mut())
            && a.csrf.expose() != c
        {
            a.csrf = Secret::new(c.clone());
            self.save_secrets();
        }
        if let Some(s) = out.sensors {
            self.sensors = s;
        }
        if let Some(list) = &out.devices {
            let mut listed = model::parse_devices(list);
            for l in &mut listed {
                let s = self.sensors.get(&l.echo.serial);
                l.echo.temperature = s.is_some_and(|s| s.temperature.is_some());
                l.echo.illuminance = s.is_some_and(|s| s.illuminance.is_some());
            }
            let serials: Vec<String> = listed.iter().map(|l| l.echo.serial.clone()).collect();
            let gone: Vec<String> = self
                .echoes
                .keys()
                .filter(|s| !serials.contains(s))
                .cloned()
                .collect();
            for s in gone {
                self.echoes.remove(&s);
                self.notifier.removed(&model::echo_id(&s));
            }
            let mut changed = false;
            for l in listed {
                let known = self.store.echoes.iter().position(|e| e.serial == l.echo.serial);
                let fresh = known.is_none();
                let before = self
                    .echoes
                    .get(&l.echo.serial)
                    .map(|o| (o.echo.clone(), o.online, o.software.clone()));
                if before != Some((l.echo.clone(), l.online, l.software.clone())) {
                    self.notifier.device(model::device(&l, fresh));
                }
                match known {
                    None => {
                        self.store.echoes.push(l.echo.clone());
                        changed = true;
                    }
                    Some(i) if self.store.echoes[i] != l.echo => {
                        self.store.echoes[i] = l.echo.clone();
                        changed = true;
                    }
                    _ => {}
                }
                self.echoes.insert(l.echo.serial.clone(), l);
            }
            let n = self.store.echoes.len();
            self.store.echoes.retain(|e| serials.contains(&e.serial));
            if changed || n != self.store.echoes.len() {
                self.save();
            }
        }
        if let Some(d) = &out.dnd {
            for (serial, on) in model::parse_dnd(d) {
                if self.echoes.contains_key(&serial) {
                    self.notifier.value(
                        &model::echo_id(&serial),
                        "do_not_disturb",
                        "onoff",
                        "on",
                        Data::Bool(on),
                    );
                    self.dnd.insert(serial, on);
                }
            }
        }
        for (serial, v) in &out.players {
            let Some(l) = self.echoes.get(serial) else {
                continue;
            };
            let p = model::parse_player(v);
            for (cap, value, data) in model::playing_values(&p) {
                if cap == "volume" && !l.echo.volume {
                    continue;
                }
                self.notifier
                    .value(&model::echo_id(serial), "main", cap, value, data);
            }
            self.playing.insert(serial.clone(), p);
        }
        if let Some(st) = &out.states {
            let states = model::parse_states(st);
            for (serial, s) in &self.sensors {
                if !self.echoes.contains_key(serial) {
                    continue;
                }
                let id = model::echo_id(serial);
                if let Some((Some(t), _)) = s.temperature.as_ref().and_then(|e| states.get(e)) {
                    self.notifier.value(
                        &id,
                        "main",
                        "temperature_measurement",
                        "temperature",
                        Data::Number((t * 10.0).round() / 10.0),
                    );
                }
                if let Some((_, Some(l))) = s.illuminance.as_ref().and_then(|e| states.get(e)) {
                    self.notifier.value(
                        &id,
                        "main",
                        "illuminance_measurement",
                        "illuminance",
                        Data::Number(l.round()),
                    );
                }
            }
        }
        // Commands waiting for what the read shows.
        let (playing, dnd) = (&self.playing, &self.dnd);
        let mut confirmed = Vec::new();
        self.pending.retain(|p| {
            let done = p.accepted
                && match &p.want {
                    Want::Playing(s, state) => playing.get(s).is_some_and(|x| x.state == *state),
                    Want::Volume(s, v) => playing
                        .get(s)
                        .and_then(|x| x.volume)
                        .is_some_and(|x| (x - v).abs() < 1.0),
                    Want::Dnd(s, on) => dnd.get(s) == Some(on),
                    Want::Taken => false,
                };
            if done {
                confirmed.push((p.op.clone(), p.want.clone()));
            }
            !done
        });
        for (op, want) in confirmed {
            let what = match want {
                Want::Playing(_, s) => format!("Amazon reports the device {s}"),
                Want::Volume(_, v) => format!("Amazon reports the volume at {v} %"),
                Want::Dnd(_, true) => "Amazon reports do not disturb on".to_owned(),
                _ => "Amazon reports do not disturb off".to_owned(),
            };
            self.notifier
                .operation(Operation::new(&op, OpState::Confirmed).evidence(what));
        }
    }

    // ---------------------------------------------------------- commands

    fn command(&mut self, p: CommandParams) -> Result<(), RpcError> {
        let deadline = Instant::now() + Duration::from_millis(p.deadline_ms).min(MAX_WAIT);
        let Some(l) = self
            .echoes
            .values()
            .find(|l| model::echo_id(&l.echo.serial) == p.device)
        else {
            return Err(RpcError::new(
                code::UNKNOWN_DEVICE,
                format!("no device {}", p.device),
            ));
        };
        let echo = l.echo.clone();
        let Some(alexa) = self.alexa() else {
            return Err(RpcError::new(
                code::NOT_READY,
                "HomeSM is not signed in with Amazon",
            ));
        };
        if self.pending.len() >= MAX_PENDING || self.jobs >= MAX_JOBS {
            return Err(RpcError::new(code::BUSY, "too many commands are waiting"));
        }
        let customer = if echo.customer.is_empty() {
            self.secrets
                .account
                .as_ref()
                .map(|a| a.customer_id.clone())
                .unwrap_or_default()
        } else {
            echo.customer.clone()
        };
        let locale = self.locale();
        let (serial, kind) = (echo.serial.clone(), echo.device_type.clone());
        let op = p.op.clone();
        enum Job {
            Media(&'static str),
            Sequence(Value),
            Dnd(bool),
        }
        let (job, want, evidence) = match (p.part.as_str(), p.capability.as_str(), p.command.as_str()) {
            ("main", "media_playback", c) if echo.audio => {
                no_args(&p)?;
                let (cmd, want) = match c {
                    "play" => ("PlayCommand", Want::Playing(serial.clone(), "playing")),
                    "pause" => ("PauseCommand", Want::Playing(serial.clone(), "paused")),
                    "stop" => ("PauseCommand", Want::Playing(serial.clone(), "paused")),
                    "next" => ("NextCommand", Want::Taken),
                    "previous" => ("PreviousCommand", Want::Taken),
                    other => {
                        return Err(RpcError::new(
                            code::UNSUPPORTED_COMMAND,
                            format!("an Echo device has no media_playback.{other}"),
                        ));
                    }
                };
                (Job::Media(cmd), want, "Amazon took it".to_owned())
            }
            ("main", "volume", "set_volume") if echo.volume => {
                let v = p
                    .args
                    .get("volume")
                    .and_then(Data::as_f64)
                    .filter(|v| (0.0..=100.0).contains(v) && p.args.len() == 1)
                    .ok_or_else(|| {
                        RpcError::new(code::INVALID_ARGUMENTS, "set_volume takes volume, 0 to 100")
                    })?
                    .round();
                (
                    Job::Sequence(model::set_volume(&echo, &customer, locale, v as u32)),
                    Want::Volume(serial.clone(), v),
                    "Amazon took it".to_owned(),
                )
            }
            ("announcements", "messaging", "send") => {
                for k in p.args.keys() {
                    if !["text", "title", "importance", "reference"].contains(&k.as_str()) {
                        return Err(RpcError::new(
                            code::INVALID_ARGUMENTS,
                            format!("an Echo device takes no {k} with an announcement"),
                        ));
                    }
                }
                let text = p
                    .args
                    .get("text")
                    .and_then(Data::as_str)
                    .filter(|t| !t.trim().is_empty())
                    .ok_or_else(|| RpcError::new(code::INVALID_ARGUMENTS, "send takes a text"))?;
                let title = p.args.get("title").and_then(Data::as_str).unwrap_or("HomeSM");
                let low = p.args.get("importance").and_then(Data::as_str) == Some("low");
                let (said, cut) = model::speech(text);
                let seq = if low {
                    model::speak(&echo, &customer, locale, &said)
                } else {
                    model::announce(&echo, &customer, locale, title, &said)
                };
                let mut ev = if low {
                    "Amazon took the text to say; an Echo device does not confirm that it spoke".to_owned()
                } else {
                    "Amazon took the announcement; an Echo device does not confirm that it spoke".to_owned()
                };
                if cut {
                    ev.push_str(&format!("; the text was cut to {} characters", model::MAX_SPEECH));
                }
                (Job::Sequence(seq), Want::Taken, ev)
            }
            ("do_not_disturb", "onoff", c @ ("turn_on" | "turn_off" | "toggle")) => {
                no_args(&p)?;
                let on = match c {
                    "turn_on" => true,
                    "turn_off" => false,
                    _ => !self.dnd.get(&serial).copied().unwrap_or(false),
                };
                (
                    Job::Dnd(on),
                    Want::Dnd(serial.clone(), on),
                    "Amazon took it".to_owned(),
                )
            }
            (part, cap, cmd) => {
                return Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    format!("{} has no {cap}.{cmd} on {part}", p.device),
                ));
            }
        };
        self.pending.push(Pending {
            op: op.clone(),
            want,
            deadline,
            accepted: false,
            evidence: evidence.clone(),
        });
        self.spawn(async move {
            let c = Client::new(Vec::new());
            let result = match job {
                Job::Media(cmd) => alexa.media(&c, &serial, &kind, cmd).await,
                Job::Sequence(s) => alexa.sequence(&c, &s).await,
                Job::Dnd(on) => alexa.set_dnd(&c, &serial, &kind, on).await,
            };
            Done::Command { op, result, evidence }
        });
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
            "sign_in" if self.opts.app.is_none() => (
                FlowState::Ended,
                Step::error(
                    "Signing in is not available",
                    Some(
                        "Amazon's sign-in for Echo devices takes the identity of the program that signs in, and \
                         this build of HomeSM has none. Without it HomeSM cannot sign in with Amazon."
                            .into(),
                    ),
                ),
            ),
            "sign_in" => (
                FlowState::Country,
                Step::choice(
                    "Where is your Amazon account?",
                    Some("Choose the country of the Amazon shop your Alexa account belongs to.".into()),
                    api::COUNTRIES
                        .iter()
                        .map(|(code, name, domain, _)| Choice::new(*code, *name).text(format!("amazon.{domain}")))
                        .collect(),
                ),
            ),
            "sign_out" if !self.signed_in() => (
                FlowState::Ended,
                Step::done("Not signed in", Some("HomeSM is not signed in with Amazon.".into())),
            ),
            "sign_out" => (
                FlowState::ConfirmOut,
                Step::choice(
                    "Sign out of Amazon",
                    Some(format!(
                        "HomeSM forgets the sign-in and its {} Echo devices, with what was set up for them. \
                         They stay in the Alexa app.",
                        self.echoes.len()
                    )),
                    vec![Choice::new("sign_out", "Sign out"), Choice::new("keep", "Stay signed in")],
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
        let Some(flow) = self.flows.get(&flow_id) else {
            return Err(RpcError::new(
                code::INVALID_ARGUMENTS,
                "this set-up conversation has ended",
            ));
        };
        let at = flow.at;
        let state = match self.flows.get_mut(&flow_id) {
            Some(f) => std::mem::replace(&mut f.state, FlowState::Ended),
            None => FlowState::Ended,
        };
        let (next, step) = match state {
            FlowState::Country => {
                let chosen = input.get("choice").and_then(Value::as_str).and_then(api::country);
                match (chosen, self.opts.app.clone()) {
                    (Some((code, _, domain, locale)), Some(app)) => {
                        let mut hosts = self.hosts_for(code);
                        if let Some(u) = &self.opts.sign_in {
                            hosts.www = u.clone();
                        }
                        let verifier = Secret::new(homesm_base::ids::secret(64));
                        let url = api::sign_in_url(
                            &hosts,
                            domain,
                            &api::client_id(&self.secrets.serial, &app.device_type),
                            &homesm_oauth::oauth::challenge(verifier.expose()),
                            locale,
                        );
                        let step = answer_step(&url, None);
                        (
                            FlowState::Answer {
                                country: code.to_owned(),
                                url,
                                verifier,
                            },
                            step,
                        )
                    }
                    _ => (
                        FlowState::Ended,
                        Step::error(
                            "Choose a country",
                            Some("Start again and choose a country from the list.".into()),
                        ),
                    ),
                }
            }
            FlowState::Answer {
                country,
                url,
                verifier,
            } => {
                let answer = input.get("answer").and_then(Value::as_str).unwrap_or_default();
                match (api::code_from(answer), self.amazon(&country)) {
                    (Ok(code), Some(amazon)) => {
                        let f = flow_id.clone();
                        self.spawn(async move {
                            let result = amazon.register(&Client::new(Vec::new()), &code, &verifier).await;
                            Done::Registered {
                                flow: f,
                                country,
                                result,
                            }
                        });
                        (
                            FlowState::Waiting,
                            Step::progress("Signing in with Amazon", None, 50.0),
                        )
                    }
                    (Err(why), _) => {
                        let step = answer_step(&url, Some(&why));
                        (
                            FlowState::Answer {
                                country,
                                url,
                                verifier,
                            },
                            step,
                        )
                    }
                    (Ok(_), None) => (FlowState::Ended, Step::error("Signing in is not available", None)),
                }
            }
            FlowState::ConfirmOut => {
                if input.get("choice").and_then(Value::as_str) == Some("sign_out") {
                    self.sign_out();
                    (
                        FlowState::Ended,
                        Step::done(
                            "Signed out of Amazon",
                            Some("HomeSM no longer reaches the Echo devices.".into()),
                        ),
                    )
                } else {
                    (FlowState::Ended, Step::done("Still signed in", None))
                }
            }
            FlowState::Waiting => (
                FlowState::Waiting,
                Step::progress("Waiting for Amazon", None, 50.0),
            ),
            FlowState::Ended => (FlowState::Ended, Step::done("Done", None)),
        };
        self.flows.insert(flow_id.clone(), Flow { at, state: next });
        Ok(SetupStep::new(flow_id, step))
    }

    fn sign_out(&mut self) {
        self.secrets.account = None;
        self.refused = false;
        self.save_secrets();
        for serial in std::mem::take(&mut self.echoes).into_keys() {
            self.notifier.removed(&model::echo_id(&serial));
        }
        for p in self.pending.drain(..) {
            self.notifier
                .operation(Operation::new(&p.op, OpState::Failed).error("signed out of Amazon".to_owned()));
        }
        self.store = Store::default();
        self.save();
        self.dnd.clear();
        self.playing.clear();
        self.sensors.clear();
        self.next_read = None;
        self.cookies_at = None;
        self.cloud = (NetworkState::Stopped, None);
        self.report_health();
        tracing::info!("signed out");
    }
}

/// A full read: the devices, do-not-disturb, each player, and the sensors
/// (the smart-home list when `smart_home`, else the entities known).
async fn read_all(
    mut alexa: Alexa,
    known: Vec<Echo>,
    smart_home: bool,
    known_sensors: BTreeMap<String, Sensors>,
) -> Result<ReadOut, AmazonError> {
    let c = Client::new(Vec::new());
    let (devices, csrf) = alexa.devices(&c).await?;
    if let Some(v) = &csrf {
        alexa.csrf = Secret::new(v.clone());
    }
    let dnd = alexa.dnd(&c).await?;
    let listed: Vec<Echo> = {
        let l = model::parse_devices(&devices);
        if l.is_empty() && !known.is_empty() {
            known
        } else {
            l.into_iter().map(|l| l.echo).collect()
        }
    };
    let mut players = Vec::new();
    for e in listed.iter().filter(|e| e.audio) {
        match alexa.player(&c, &e.serial, &e.device_type).await {
            Ok(v) => players.push((e.serial.clone(), v)),
            Err(AmazonError::Refused(why)) => return Err(AmazonError::Refused(why)),
            Err(e2) => tracing::debug!("the player of {} could not be read: {e2}", e.serial),
        }
    }
    let sensors = if smart_home {
        match alexa.smart_home(&c).await {
            Ok(v) => Some(model::sensors(&v)),
            Err(AmazonError::Refused(why)) => return Err(AmazonError::Refused(why)),
            Err(e) => {
                tracing::debug!("the smart-home list could not be read: {e}");
                None
            }
        }
    } else {
        None
    };
    let entities: Vec<String> = sensors
        .as_ref()
        .unwrap_or(&known_sensors)
        .values()
        .flat_map(|s| [s.temperature.clone(), s.illuminance.clone()])
        .flatten()
        .take(64)
        .collect();
    let states = if entities.is_empty() {
        None
    } else {
        alexa.states(&c, &entities).await.ok()
    };
    Ok(ReadOut {
        csrf,
        devices: Some(devices),
        dnd: Some(dnd),
        players,
        sensors,
        states,
    })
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

fn answer_step(url: &str, error: Option<&str>) -> Step {
    let mut text = "Open Amazon's sign-in page and sign in, with the code Amazon sends if it asks for one. \
                    Amazon then shows a page that says nothing, or that it cannot be found: copy that page's \
                    whole address from the browser's address bar and paste it here. HomeSM never sees your \
                    password."
        .to_owned();
    if let Some(e) = error {
        text = format!("{e}\n\n{text}");
    }
    Step::form(
        "Sign in with Amazon",
        Some(text),
        json!({
            "type": "object",
            "required": ["answer"],
            "properties": {
                "answer": {"type": "string", "title": "The address of the page Amazon ended on", "minLength": 1, "maxLength": 4096}
            }
        }),
    )
    .with_link(url, "Open Amazon's sign-in page")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_offers_sign_in_and_out() {
        let i = info();
        assert_eq!(i.id, "alexa");
        assert_eq!(i.setup[0].id, "sign_in");
    }

    #[test]
    fn options_need_a_device_type_to_sign_in() {
        assert!(Options::from_args(&[]).app.is_none() || DEVICE_TYPE.is_some());
        let o = Options::from_args(&["--device-type".into(), "T".into()]);
        assert_eq!(o.app.map(|a| a.device_type), Some("T".into()));
    }
}
