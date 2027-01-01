//! homesm-cars: the cars module (id `cars`): people's cars through their
//! makers' cloud APIs (`docs/modules/cars.md`).
//!
//! A person adds an account at a maker with the set-up conversation `add`:
//! the maker, its sign-in (the maker's page, a code from its app, a key),
//! then the account's cars are found and each becomes a device of kind
//! `car` with one part `main` carrying `vehicle`, with only the values its
//! maker gives and only the features it allows (`car.rs`). Each maker's
//! requests are in a file of its own (`tesla.rs` …), reached through
//! `brands.rs`; an account's requests run in a task of its own, one at a
//! time, so that the module's loop never waits on a maker
//! (`session.rs`). What is kept, in `store.rs`.

mod bmw;
mod brands;
#[cfg(test)]
mod broken_tests;
mod car;
mod session;
mod skoda;
mod store;
mod tesla;
mod volvo;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::time::Duration;

use homesm_base::Data;
use homesm_modkit::https::Client;
use homesm_modkit::{Args, Notifier, Request};
use homesm_oauth::Secret;
use homesm_oauth::oauth::{DeviceAnswer, DeviceCode, Started, read_answer};
use homesm_protocol::{
    Availability, Choice, CommandParams, Device, Health, HealthState, Identifier, Limits, ModuleInfo,
    Network, NetworkState, OpState, Operation, Part, PartCapability, Reading, RpcError, SetupFlow, SetupStep,
    Step, code, connects,
};
use serde_json::{Map, Value as Json, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::brands::{Brand, Found, Read, Sent, SignIn};
use crate::car::{Cmd, Status};
use crate::session::{ApiError, Reg, Session};
use crate::store::{Account, Car, Kept, Secrets, Store};

/// Accounts at most, and cars at most in all.
pub const MAX_ACCOUNTS: usize = 16;
pub const MAX_CARS: usize = 50;
/// Open set-up conversations, at most; and how long one left alone lasts.
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
/// Jobs waiting for an account's task, at most; notes waiting for the loop.
const JOBS: usize = 32;
const EVENTS: usize = 256;
/// The longest a command waits for the car to show it done.
const MAX_WAIT: Duration = Duration::from_secs(60);
/// A failed read is tried again after these minutes (the poll's own
/// interval when that is shorter).
const RETRY_MIN: [i64; 4] = [1, 5, 15, 60];
/// A failed list of an account's cars, again after an hour.
const LIST_RETRY_MS: i64 = 3600 * 1000;

/// The page that shows the code a maker sends a person back with.
pub const REDIRECT: &str = "https://home-sm.com/signed-in/";

/// A registration's value given when HomeSM is built or when it runs.
macro_rules! built {
    ($name:literal) => {
        homesm_oauth::setting($name, option_env!($name))
    };
}

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("cars", "Cars", env!("CARGO_PKG_VERSION"))
        .offers(&["setup"])
        .setup(vec![
            SetupFlow::new("add", "Add a car account").purpose(homesm_protocol::purpose::ADD),
            SetupFlow::new("remove_account", "Remove a car account"),
        ])
        .connects(&[connects::SERVICE])
        .brands(&BRANDS)
}

/// The names people look for.
pub const BRANDS: [&str; 6] = ["Tesla", "Volvo", "Škoda", "Skoda", "BMW", "MINI"];

/// What a maker's registration holds: a client id, a secret, an API key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Needs {
    client_id: bool,
    secret: bool,
    api_key: bool,
}

fn needs(b: Brand) -> Needs {
    match b {
        Brand::Tesla => Needs {
            client_id: true,
            secret: true,
            api_key: false,
        },
        Brand::Volvo => Needs {
            client_id: true,
            secret: true,
            api_key: true,
        },
        Brand::Skoda => Needs {
            client_id: false,
            secret: false,
            api_key: false,
        },
        Brand::Bmw => Needs {
            client_id: true,
            secret: false,
            api_key: false,
        },
    }
}

/// The registration built into HomeSM, or given in its environment.
fn builtin(b: Brand) -> (Option<String>, Option<String>, Option<String>) {
    match b {
        Brand::Tesla => (
            built!("HOMESM_CARS_TESLA_CLIENT_ID"),
            built!("HOMESM_CARS_TESLA_CLIENT_SECRET"),
            None,
        ),
        Brand::Volvo => (
            built!("HOMESM_CARS_VOLVO_CLIENT_ID"),
            built!("HOMESM_CARS_VOLVO_CLIENT_SECRET"),
            built!("HOMESM_CARS_VOLVO_API_KEY"),
        ),
        // The person's own: a CarData client reaches its owner's cars only.
        Brand::Skoda | Brand::Bmw => (None, None, None),
    }
}

/// Where the module reaches the makers and what is registered with them:
/// the defaults, or what the tests give.
#[derive(Debug, Clone)]
pub struct Options {
    pub redirect: String,
    /// A fake that stands in for every host of a maker.
    pub over: BTreeMap<Brand, String>,
    /// The registrations built in, complete as each maker needs them.
    pub regs: BTreeMap<Brand, Reg>,
    /// How often cars are read and the first read after a command, when
    /// the tests ask for other than each maker's own.
    pub poll_ms: Option<i64>,
    pub confirm_ms: Option<i64>,
}

impl Options {
    pub fn from_args(rest: &[String]) -> Options {
        let arg = |name: &str| {
            rest.iter()
                .position(|a| a == name)
                .and_then(|i| rest.get(i + 1))
                .map(|s| s.trim().to_owned())
        };
        let mut over = BTreeMap::new();
        let mut regs = BTreeMap::new();
        for b in Brand::ALL {
            if let Some(u) = arg(&format!("--{}-url", b.id())).filter(|u| !u.is_empty()) {
                over.insert(b, u.trim_end_matches('/').to_owned());
            }
            let (id, secret, key) = builtin(b);
            // An argument, even empty, stands for the built-in value.
            let pick = |name: &str, built: Option<String>| match arg(&format!("--{}-{name}", b.id())) {
                Some(v) => Some(v).filter(|v| !v.is_empty()),
                None => built,
            };
            let id = pick("client-id", id);
            let secret = pick("client-secret", secret);
            let key = pick("api-key", key);
            let n = needs(b);
            let complete = (!n.client_id || id.is_some())
                && (!n.secret || secret.is_some())
                && (!n.api_key || key.is_some());
            if complete && (id.is_some() || key.is_some()) {
                regs.insert(
                    b,
                    Reg {
                        client_id: id.unwrap_or_default(),
                        client_secret: secret.map(Secret::new),
                        api_key: key.map(Secret::new),
                        own: false,
                    },
                );
            }
        }
        Options {
            redirect: arg("--redirect-uri")
                .filter(|r| !r.is_empty())
                .or_else(|| built!("HOMESM_CARS_REDIRECT_URI"))
                .unwrap_or_else(|| REDIRECT.to_owned()),
            over,
            regs,
            poll_ms: arg("--poll-ms").and_then(|v| v.parse().ok()),
            confirm_ms: arg("--confirm-ms").and_then(|v| v.parse().ok()),
        }
    }

    fn poll_ms(&self, b: Brand, cars: usize) -> i64 {
        self.poll_ms.unwrap_or_else(|| b.poll_for(cars))
    }
    fn confirm_ms(&self, b: Brand) -> i64 {
        self.confirm_ms.unwrap_or_else(|| b.confirm_ms())
    }
    fn session(&self, b: Brand, reg: Reg) -> Session {
        Session::new(b, self.over.get(&b).cloned(), self.redirect.clone(), reg)
    }
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("cars");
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

// ---------------------------------------------------------------- the tasks

/// What a person chose while adding an account.
#[derive(Debug, Clone)]
struct Ctx {
    brand: Brand,
    reg: Reg,
    /// Tesla's region (`eu`, `na`).
    region: String,
    /// A key the person made at the maker, and the cars' VINs.
    key: Option<Secret>,
    vins: Vec<String>,
}

/// Work of a set-up conversation for the makers.
enum SignJob {
    /// Trade the code from the maker's page for tokens, then find the cars.
    Exchange {
        flow: String,
        ctx: Box<Ctx>,
        code: String,
        verifier: Secret,
    },
    /// Find the cars with the key the person entered.
    Keys { flow: String, ctx: Box<Ctx> },
    /// Ask for a device code; `note` goes on its step.
    DeviceStart {
        flow: String,
        ctx: Box<Ctx>,
        note: Option<String>,
    },
    /// Ask once whether the person entered the code.
    DeviceAsk {
        flow: String,
        ctx: Box<Ctx>,
        code: Box<DeviceCode>,
        verifier: Secret,
    },
}

/// Work of an account's task.
enum Job {
    List,
    Read {
        car: Box<Car>,
    },
    Command {
        op: String,
        car: Box<Car>,
        cmd: Cmd,
        until: Instant,
    },
    Renew,
}

/// A car found by a new sign-in, with its first read.
type FoundRead = (Found, Option<Result<Read, ApiError>>);

enum FlowEnd {
    Done {
        session: Box<Session>,
        cars: Vec<FoundRead>,
    },
    Failed {
        title: String,
        text: String,
    },
    /// A device code to show (again), with a note.
    Code {
        ctx: Box<Ctx>,
        code: Box<DeviceCode>,
        verifier: Secret,
        note: Option<String>,
    },
}

enum Ev {
    Flow {
        flow: String,
        end: FlowEnd,
    },
    Listed {
        account: String,
        result: Result<Vec<Found>, ApiError>,
    },
    Read {
        account: String,
        car: String,
        result: Result<Read, ApiError>,
    },
    Sent {
        op: String,
        result: Result<Sent, ApiError>,
    },
    Renewed {
        account: String,
        result: Result<(), ApiError>,
    },
    /// The account's tokens or state changed: kept at once.
    Keep {
        account: String,
        tokens: Box<Option<homesm_oauth::oauth::Tokens>>,
        issued: i64,
        state: Json,
    },
}

/// A new sign-in: the tokens, the account's own preparations, its cars and
/// a first read of each.
async fn finish(mut s: Session, c: &Client) -> Result<(Session, Vec<FoundRead>), ApiError> {
    brands::prepare(&mut s, c).await?;
    let found = brands::list(&mut s, c).await?;
    let mut out = Vec::new();
    for f in found.into_iter().take(MAX_CARS) {
        let car = Car {
            id: car::device_id(&f.vin),
            vin: f.vin.clone(),
            maker_id: f.maker_id.clone(),
            maker: f.maker.clone(),
            model: f.model.clone(),
            features: Vec::new(),
            values: Vec::new(),
            extra: f.extra.clone(),
        };
        let r = brands::read(&mut s, c, &car).await;
        let stop = matches!(r, Err(ApiError::Limited { .. } | ApiError::SignedOut(_)));
        out.push((f, Some(r)));
        if stop {
            break;
        }
    }
    Ok((s, out))
}

async fn sign_worker(opts: Options, mut jobs: mpsc::Receiver<SignJob>, ev: mpsc::Sender<Ev>) {
    while let Some(job) = jobs.recv().await {
        let client = Client::new(Vec::new());
        let (flow, end) = match job {
            SignJob::Exchange {
                flow,
                ctx,
                code,
                verifier,
            } => {
                let mut s = opts.session(ctx.brand, ctx.reg.clone());
                if ctx.brand == Brand::Tesla {
                    s.set("base", json!(tesla::region_base(&ctx.region)));
                }
                let now = homesm_base::time::now_ms();
                let req = brands::exchange_request(&s, &code, &verifier);
                let tokens = match client.send(&req).await {
                    Ok(r) => brands::app(&s).read_tokens(&r, now, None).map_err(ApiError::from),
                    Err(e) => Err(ApiError::Failed(format!(
                        "{} could not be reached: {e}",
                        ctx.brand.maker()
                    ))),
                };
                let end = match tokens {
                    Ok(t) => {
                        s.use_tokens(t, now);
                        found(finish(s, &client).await, ctx.brand)
                    }
                    Err(e) => FlowEnd::Failed {
                        title: "Signing in did not work".into(),
                        text: e.to_string(),
                    },
                };
                (flow, end)
            }
            SignJob::Keys { flow, ctx } => {
                let mut s = opts.session(ctx.brand, ctx.reg.clone());
                if let Some(k) = &ctx.key {
                    for v in &ctx.vins {
                        s.keys.insert(v.clone(), k.clone());
                    }
                }
                (flow, found(finish(s, &client).await, ctx.brand))
            }
            SignJob::DeviceStart { flow, ctx, note } => {
                let s = opts.session(ctx.brand, ctx.reg.clone());
                let verifier = Secret::new(homesm_base::ids::secret(64));
                let now = homesm_base::time::now_ms();
                let end = match client.send(&bmw::device_start_request(&s, &verifier)).await {
                    Ok(r) => match brands::app(&s).read_device_code(&r, now) {
                        Ok(code) => FlowEnd::Code {
                            ctx,
                            code: Box::new(code),
                            verifier,
                            note,
                        },
                        Err(e) => FlowEnd::Failed {
                            title: format!("{} gave no code", s.brand.maker()),
                            text: e.to_string(),
                        },
                    },
                    Err(e) => FlowEnd::Failed {
                        title: format!("{} gave no code", s.brand.maker()),
                        text: format!("{} could not be reached: {e}", s.brand.maker()),
                    },
                };
                (flow, end)
            }
            SignJob::DeviceAsk {
                flow,
                ctx,
                code,
                verifier,
            } => {
                let mut s = opts.session(ctx.brand, ctx.reg.clone());
                let maker = s.brand.maker();
                let now = homesm_base::time::now_ms();
                let answer = match client
                    .send(&bmw::device_ask_request(&s, &code.device_code, &verifier))
                    .await
                {
                    Ok(r) => brands::app(&s)
                        .read_device_answer(&r, now)
                        .map_err(ApiError::from),
                    Err(e) => Err(ApiError::Failed(format!("{maker} could not be reached: {e}"))),
                };
                let end = match answer {
                    Ok(DeviceAnswer::Pending | DeviceAnswer::SlowDown) => FlowEnd::Code {
                        ctx,
                        code,
                        verifier,
                        note: Some(format!(
                            "{maker} has not seen the code entered yet. Enter it on the page, then choose Next again."
                        )),
                    },
                    Ok(DeviceAnswer::Expired) => {
                        let _ = verifier;
                        FlowEnd::Failed {
                            title: "The code ran out".into(),
                            text: "The code lasts a few minutes. Start again for a new one.".into(),
                        }
                    }
                    Ok(DeviceAnswer::Denied) => FlowEnd::Failed {
                        title: "Not allowed".into(),
                        text: format!(
                            "{maker} says access was not allowed. Start again and allow HomeSM on the page."
                        ),
                    },
                    Ok(DeviceAnswer::Done(t)) => {
                        s.use_tokens(t, now);
                        found(finish(s, &client).await, ctx.brand)
                    }
                    Err(e) => FlowEnd::Failed {
                        title: "Signing in did not work".into(),
                        text: e.to_string(),
                    },
                };
                (flow, end)
            }
        };
        if ev.send(Ev::Flow { flow, end }).await.is_err() {
            return;
        }
    }
}

fn found(r: Result<(Session, Vec<FoundRead>), ApiError>, brand: Brand) -> FlowEnd {
    match r {
        Ok((s, cars)) => FlowEnd::Done {
            session: Box::new(s),
            cars,
        },
        Err(e) => FlowEnd::Failed {
            title: match brand.sign_in() {
                SignIn::Keys => format!("{} did not take the key", brand.maker()),
                _ => format!("Signed in, but {}'s cars could not be read", brand.maker()),
            },
            text: e.to_string(),
        },
    }
}

async fn account_worker(
    account: String,
    mut s: Session,
    mut jobs: mpsc::Receiver<Job>,
    ev: mpsc::Sender<Ev>,
) {
    while let Some(job) = jobs.recv().await {
        let client = Client::new(Vec::new());
        let out = match job {
            Job::List => Ev::Listed {
                account: account.clone(),
                result: brands::list(&mut s, &client).await,
            },
            Job::Read { car } => Ev::Read {
                account: account.clone(),
                car: car.id.clone(),
                result: brands::read(&mut s, &client, &car).await,
            },
            Job::Command { op, car, cmd, until } => {
                let result = if Instant::now() >= until {
                    Err(ApiError::Failed(
                        "the deadline passed before the command could be sent".into(),
                    ))
                } else {
                    brands::command(&mut s, &client, &car, cmd, until).await
                };
                Ev::Sent { op, result }
            }
            Job::Renew => Ev::Renewed {
                account: account.clone(),
                result: s.renew(&client).await,
            },
        };
        if s.renewed || s.state_changed {
            s.renewed = false;
            s.state_changed = false;
            let keep = Ev::Keep {
                account: account.clone(),
                tokens: Box::new(s.tokens.clone()),
                issued: s.issued_at,
                state: s.state.clone(),
            };
            if ev.send(keep).await.is_err() {
                return;
            }
        }
        if ev.send(out).await.is_err() {
            return;
        }
    }
}

// ---------------------------------------------------------------- the module

struct AccountRt {
    kept: Account,
    brand: Brand,
    jobs: mpsc::Sender<Job>,
    task: JoinHandle<()>,
    /// Why the person must sign in again.
    refused: Option<String>,
    /// What failed last, while it fails.
    trouble: Option<String>,
    renew_at: Option<Instant>,
    renew_fails: usize,
    next_list: Instant,
    listing: bool,
}

struct CarRt {
    account: String,
    availability: Availability,
    announced: Option<Vec<Part>>,
    /// The name from the maker's app, sent once when it first appears.
    name: Option<String>,
    next_read: Instant,
    reading: bool,
    fails: usize,
    /// What was last sent of each value, and when it was observed.
    sent: HashMap<&'static str, (Data, i64)>,
    last_read: Option<i64>,
}

struct Pending {
    car: String,
    cmd: Cmd,
    until: Instant,
    /// The maker took it, in these words.
    accepted: Option<String>,
    reads: usize,
    next_read: Option<Instant>,
}

enum FlowState {
    Brand,
    Region(Brand),
    Details(Box<Ctx>),
    Code {
        ctx: Box<Ctx>,
        started: Box<Started>,
    },
    Device {
        ctx: Box<Ctx>,
        code: Box<DeviceCode>,
        verifier: Secret,
    },
    Working,
    PickAccount,
    Confirm(String),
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
    store: Store,
    secrets: Secrets,
    broken: Option<String>,
    accounts: BTreeMap<String, AccountRt>,
    cars: BTreeMap<String, CarRt>,
    sign: mpsc::Sender<SignJob>,
    ev_tx: mpsc::Sender<Ev>,
    ev_rx: mpsc::Receiver<Ev>,
    flows: HashMap<String, Flow>,
    pending: HashMap<String, Pending>,
    last_health: Option<Health>,
}

fn in_ms(ms: i64) -> Instant {
    Instant::now() + Duration::from_millis(ms.max(0) as u64)
}

fn waiting(title: &str, text: &str) -> Step {
    Step::progress(title, Some(text.into()), 50.0)
}

fn busy() -> RpcError {
    RpcError::new(code::BUSY, "busy: try again in a moment")
}

fn field(title: &str, description: &str, secret: bool) -> Json {
    let mut f = json!({"type": "string", "title": title, "description": description, "minLength": 1, "maxLength": 512});
    if secret && let Some(o) = f.as_object_mut() {
        o.insert("format".into(), json!("password"));
    }
    f
}

fn entered<'a>(input: &'a Map<String, Json>, key: &str) -> Option<&'a str> {
    input
        .get(key)
        .and_then(Json::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// The car as the core sees it.
fn device(car: &Car, availability: Availability, name: Option<String>) -> Device {
    let values: Vec<&str> = car::VALUES
        .iter()
        .copied()
        .filter(|v| car.values.iter().any(|x| x == v))
        .collect();
    let features: Vec<&str> = car.features.iter().map(String::as_str).collect();
    let mut cap = PartCapability::new("vehicle")
        .with_values(&values)
        .with_features(&features);
    if car.features.iter().any(|f| f == "charge_limit") {
        let step = car.extra.get("limit_step").and_then(Json::as_f64);
        cap = cap.with_limit("charge_limit", Limits::range(50.0, 100.0).step(step));
    }
    Device::new(
        car.id.clone(),
        vec![Identifier::new("serial", car.vin.clone())],
        availability,
        vec![Part::new("main", vec![cap])],
    )
    .maker(car.maker.clone())
    .model(car.model.clone())
    .kind("car")
    .suggested_name(name)
}

/// An account in words: "the Tesla account (Model 3, Model Y)".
fn label(a: &Account, brand: Brand) -> String {
    let models: Vec<String> = a
        .cars
        .iter()
        .map(|c| c.model.clone().unwrap_or_else(|| c.maker.clone()))
        .collect();
    if models.is_empty() {
        format!("the {} account", brand.maker())
    } else {
        format!("the {} account ({})", brand.maker(), models.join(", "))
    }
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
        let (sign, sign_rx) = mpsc::channel(JOBS);
        let (ev_tx, ev_rx) = mpsc::channel(EVENTS);
        tokio::spawn(sign_worker(opts.clone(), sign_rx, ev_tx.clone()));
        Module {
            notifier,
            dir,
            opts,
            store,
            secrets,
            broken,
            accounts: BTreeMap::new(),
            cars: BTreeMap::new(),
            sign,
            ev_tx,
            ev_rx,
            flows: HashMap::new(),
            pending: HashMap::new(),
            last_health: None,
        }
    }

    fn start(&mut self) {
        if let Some(why) = &self.broken {
            tracing::warn!("{why}");
        }
        let kept = self.store.accounts.clone();
        for (i, a) in kept.into_iter().enumerate() {
            let Some(brand) = Brand::from_id(&a.brand) else {
                tracing::warn!(
                    "an account of {}, which this version does not know, is left as it is",
                    a.brand
                );
                continue;
            };
            let k = self.secrets.accounts.get(&a.id).cloned().unwrap_or_default();
            let Some(reg) = self.reg_of(brand, &k) else {
                tracing::warn!("{}: no registration with {}", a.id, brand.maker());
                continue;
            };
            let mut s = self.opts.session(brand, reg);
            s.tokens = k.tokens.clone();
            s.issued_at = k.issued_at;
            s.keys = k.keys.clone();
            s.state = if a.state.is_null() {
                json!({})
            } else {
                a.state.clone()
            };
            s.restore_budget(homesm_base::time::now_ms());
            let id = a.id.clone();
            self.spawn(a, brand, s, Some(Duration::from_secs(2 + i as u64)));
            self.announce_all(&id);
        }
        tracing::info!("{} accounts, {} cars", self.accounts.len(), self.cars.len());
        self.health();
    }

    /// The account's registration: the person's own, or the one built in.
    fn reg_of(&self, brand: Brand, k: &Kept) -> Option<Reg> {
        if k.client_id.is_some() || k.api_key.is_some() {
            return Some(Reg {
                client_id: k.client_id.clone().unwrap_or_default(),
                client_secret: k.client_secret.clone(),
                api_key: k.api_key.clone(),
                own: true,
            });
        }
        let n = needs(brand);
        if !n.client_id && !n.secret && !n.api_key {
            return Some(Reg::default());
        }
        self.opts.regs.get(&brand).cloned()
    }

    /// Starts an account's task with its session; its cars are read after
    /// `first` (now when `None`).
    fn spawn(&mut self, a: Account, brand: Brand, s: Session, first: Option<Duration>) {
        let (jobs, rx) = mpsc::channel(JOBS);
        let renew_at = s
            .tokens
            .as_ref()
            .filter(|t| t.refresh.is_some())
            .map(|t| in_ms(t.renew_at(s.issued_at) - homesm_base::time::now_ms()));
        let task = tokio::spawn(account_worker(a.id.clone(), s, rx, self.ev_tx.clone()));
        let first = Instant::now() + first.unwrap_or_default();
        for c in &a.cars {
            let rt = self.cars.entry(c.id.clone()).or_insert_with(|| CarRt {
                account: a.id.clone(),
                availability: Availability::Unknown,
                announced: None,
                name: None,
                next_read: first,
                reading: false,
                fails: 0,
                sent: HashMap::new(),
                last_read: None,
            });
            rt.account = a.id.clone();
            rt.next_read = first;
        }
        if let Some(old) = self.accounts.remove(&a.id) {
            old.task.abort();
        }
        self.accounts.insert(
            a.id.clone(),
            AccountRt {
                next_list: in_ms(brand.list_ms()),
                kept: a,
                brand,
                jobs,
                task,
                refused: None,
                trouble: None,
                renew_at,
                renew_fails: 0,
                listing: false,
            },
        );
    }

    fn save(&mut self) {
        if self.broken.is_some() {
            return;
        }
        self.store.accounts = self.accounts.values().map(|a| a.kept.clone()).collect();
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

    fn car(&self, id: &str) -> Option<&Car> {
        let rt = self.cars.get(id)?;
        self.accounts
            .get(&rt.account)?
            .kept
            .cars
            .iter()
            .find(|c| c.id == id)
    }

    fn car_mut(&mut self, id: &str) -> Option<&mut Car> {
        let account = self.cars.get(id)?.account.clone();
        self.accounts
            .get_mut(&account)?
            .kept
            .cars
            .iter_mut()
            .find(|c| c.id == id)
    }

    // ------------------------------------------------------------ devices

    fn announce_all(&mut self, account: &str) {
        let ids: Vec<String> = self
            .accounts
            .get(account)
            .map(|a| a.kept.cars.iter().map(|c| c.id.clone()).collect())
            .unwrap_or_default();
        for id in ids {
            self.announce(&id);
        }
    }

    fn announce(&mut self, id: &str) {
        let Some(car) = self.car(id).cloned() else { return };
        let Some(rt) = self.cars.get_mut(id) else { return };
        let d = device(&car, rt.availability, rt.name.take());
        if rt.announced.as_ref() != Some(&d.parts) || d.suggested_name.is_some() {
            rt.announced = Some(d.parts.clone());
            self.notifier.device(d);
        }
    }

    fn set_availability(&mut self, id: &str, av: Availability) {
        if let Some(rt) = self.cars.get_mut(id)
            && rt.availability != av
        {
            rt.availability = av;
            if rt.announced.is_some() {
                self.notifier.availability(id, av);
            }
        }
    }

    /// Sends what a read gave, at the time the car reported it.
    fn publish(&mut self, id: &str, status: &Status) {
        let now = homesm_base::time::now_ms();
        let at = status.at.filter(|t| *t > 0).map_or(now, |t| t.min(now));
        let Some(rt) = self.cars.get_mut(id) else { return };
        if rt.announced.is_none() {
            return;
        }
        for (value, data) in status.values() {
            if rt.sent.get(value) == Some(&(data.clone(), at)) {
                continue;
            }
            self.notifier
                .reading(Reading::new(id, "main", "vehicle", value, data.clone()).at(at));
            rt.sent.insert(value, (data, at));
        }
    }

    /// The values a read gave that the car's part did not have yet: the
    /// part has them from now on.
    fn learn(&mut self, id: &str, status: &Status) -> bool {
        let given = status.given();
        let Some(car) = self.car_mut(id) else { return false };
        let mut learned = false;
        for v in given {
            if !car.values.iter().any(|x| x == v) {
                car.values.push(v.to_owned());
                learned = true;
            }
        }
        if learned {
            car.values
                .sort_by_key(|v| car::VALUES.iter().position(|x| x == v));
        }
        learned
    }

    // ------------------------------------------------------------ events

    fn event(&mut self, e: Ev) {
        match e {
            Ev::Flow { flow, end } => self.flow_ended(flow, end),
            Ev::Keep {
                account,
                tokens,
                issued,
                state,
            } => {
                let Some(a) = self.accounts.get_mut(&account) else {
                    return;
                };
                a.renew_at = tokens
                    .as_ref()
                    .as_ref()
                    .filter(|t| t.refresh.is_some())
                    .map(|t| in_ms(t.renew_at(issued) - homesm_base::time::now_ms()));
                let changed = a.kept.state != state;
                a.kept.state = state;
                if changed {
                    self.save();
                }
                let k = self.secrets.accounts.entry(account).or_default();
                k.tokens = *tokens;
                k.issued_at = issued;
                self.save_secrets();
            }
            Ev::Renewed { account, result } => match result {
                Ok(()) => {
                    if let Some(a) = self.accounts.get_mut(&account) {
                        a.renew_fails = 0;
                    }
                }
                Err(e) => self.account_failed(&account, &e, true),
            },
            Ev::Listed { account, result } => {
                if let Some(a) = self.accounts.get_mut(&account) {
                    a.listing = false;
                }
                match result {
                    Ok(found) => self.listed(&account, found),
                    Err(e) => {
                        if let Some(a) = self.accounts.get_mut(&account) {
                            a.next_list = in_ms(LIST_RETRY_MS);
                        }
                        self.account_failed(&account, &e, false);
                    }
                }
            }
            Ev::Read { account, car, result } => self.read_done(&account, &car, result),
            Ev::Sent { op, result } => self.sent(op, result),
        }
        self.health();
    }

    /// What failed for an account: a sign-in that no longer works asks the
    /// person to sign in again; anything else is tried again later.
    fn account_failed(&mut self, account: &str, e: &ApiError, renewal: bool) {
        let Some(a) = self.accounts.get_mut(account) else {
            return;
        };
        match e {
            ApiError::SignedOut(why) => {
                tracing::warn!("{} refused the sign-in of {}: {why}", a.brand.maker(), a.kept.id);
                a.refused = Some(why.clone());
                a.renew_at = None;
            }
            e => {
                a.trouble = Some(e.to_string());
                if renewal {
                    let wait = RETRY_MIN[a.renew_fails.min(RETRY_MIN.len() - 1)] * 60_000;
                    a.renew_fails += 1;
                    a.renew_at = Some(in_ms(wait));
                }
            }
        }
    }

    fn listed(&mut self, account: &str, found: Vec<Found>) {
        let Some(a) = self.accounts.get_mut(account) else {
            return;
        };
        a.next_list = in_ms(a.brand.list_ms());
        a.trouble = None;
        let vins: BTreeSet<String> = found.iter().map(|f| f.vin.clone()).collect();
        let gone: Vec<String> = a
            .kept
            .cars
            .iter()
            .filter(|c| !vins.contains(&c.vin))
            .map(|c| c.id.clone())
            .collect();
        a.kept.cars.retain(|c| vins.contains(&c.vin));
        for id in &gone {
            if let Some(rt) = self.cars.remove(id)
                && rt.announced.is_some()
            {
                self.notifier.removed(id);
            }
        }
        let mut added = Vec::new();
        for f in found {
            let id = car::device_id(&f.vin);
            if let Some(c) = self
                .accounts
                .get_mut(account)
                .and_then(|a| a.kept.cars.iter_mut().find(|c| c.vin == f.vin))
            {
                c.maker_id = f.maker_id;
                if !f.extra.is_null() && f.extra != json!({}) {
                    c.extra = f.extra;
                }
                continue;
            }
            if self.cars.contains_key(&id) || self.cars.len() >= MAX_CARS {
                continue;
            }
            added.push((f, None));
        }
        self.keep_cars(account, added);
        self.save();
    }

    /// Cars an account found that HomeSM does not have yet: kept, read and
    /// announced. Gives their models, and how many were already in HomeSM
    /// through another account.
    fn keep_cars(&mut self, account: &str, cars: Vec<FoundRead>) -> (Vec<String>, usize) {
        let mut models = Vec::new();
        let mut elsewhere = 0;
        let poll = self
            .accounts
            .get(account)
            .map(|a| self.opts.poll_ms(a.brand, a.kept.cars.len().max(cars.len())));
        let Some(poll) = poll else {
            return (models, elsewhere);
        };
        for (f, read) in cars {
            let id = car::device_id(&f.vin);
            if let Some(rt) = self.cars.get(&id)
                && rt.account != account
            {
                elsewhere += 1;
                continue;
            }
            if self.cars.len() >= MAX_CARS && !self.cars.contains_key(&id) {
                break;
            }
            models.push(f.model.clone().unwrap_or_else(|| f.maker.clone()));
            let mut c = Car {
                id: id.clone(),
                vin: f.vin.clone(),
                maker_id: f.maker_id.clone(),
                maker: f.maker.clone(),
                model: f.model.clone(),
                features: f.features.iter().map(|s| (*s).to_owned()).collect(),
                values: Vec::new(),
                extra: f.extra.clone(),
            };
            let status = match &read {
                Some(Ok(r)) => {
                    if let Some(x) = &r.extra {
                        c.extra = x.clone();
                    }
                    r.status.clone()
                }
                _ => Status::default(),
            };
            c.values = status.given().into_iter().map(str::to_owned).collect();
            let before = self
                .accounts
                .get(account)
                .and_then(|a| a.kept.cars.iter().find(|x| x.id == id))
                .map(|x| x.values.clone())
                .unwrap_or_default();
            for v in before {
                if !c.values.contains(&v) {
                    c.values.push(v);
                }
            }
            if c.values.is_empty() {
                // Nothing read yet (a sleeping car): what such a car gives.
                c.values = brand_values(self.accounts[account].brand);
            }
            c.values.sort_by_key(|v| car::VALUES.iter().position(|x| x == v));
            if let Some(a) = self.accounts.get_mut(account) {
                a.kept.cars.retain(|x| x.id != id);
                a.kept.cars.push(c);
            }
            let availability = match &read {
                Some(Ok(r)) if r.online == Some(false) => Availability::Offline,
                Some(Ok(_)) => Availability::Online,
                _ => Availability::Unknown,
            };
            self.cars.insert(
                id.clone(),
                CarRt {
                    account: account.to_owned(),
                    availability,
                    announced: None,
                    name: f.name.clone(),
                    next_read: in_ms(match &read {
                        Some(Ok(_)) => poll,
                        _ => 5_000,
                    }),
                    reading: false,
                    fails: 0,
                    sent: HashMap::new(),
                    last_read: read
                        .as_ref()
                        .and_then(|r| r.as_ref().ok())
                        .map(|_| homesm_base::time::now_ms()),
                },
            );
            self.announce(&id);
            self.publish(&id, &status);
        }
        (models, elsewhere)
    }

    fn read_done(&mut self, account: &str, id: &str, result: Result<Read, ApiError>) {
        let Some((brand, n)) = self.accounts.get(account).map(|a| (a.brand, a.kept.cars.len())) else {
            return;
        };
        let poll = self.opts.poll_ms(brand, n);
        let Some(rt) = self.cars.get_mut(id) else { return };
        rt.reading = false;
        match result {
            Ok(r) => {
                rt.fails = 0;
                rt.next_read = in_ms(poll);
                rt.last_read = Some(homesm_base::time::now_ms());
                if let Some(a) = self.accounts.get_mut(account) {
                    a.trouble = None;
                }
                if let Some(x) = r.extra.clone()
                    && let Some(c) = self.car_mut(id)
                {
                    c.extra = x;
                }
                let learned = self.learn(id, &r.status);
                let av = if r.online == Some(false) {
                    Availability::Offline
                } else {
                    Availability::Online
                };
                self.set_availability(id, av);
                if learned || r.extra.is_some() {
                    self.announce(id);
                    self.save();
                }
                self.publish(id, &r.status);
                self.settle(id, &r.status);
            }
            Err(e) => {
                let wait = match &e {
                    ApiError::Limited { wait_ms, .. } => *wait_ms,
                    _ => {
                        let w = RETRY_MIN[rt.fails.min(RETRY_MIN.len() - 1)] * 60_000;
                        rt.fails += 1;
                        w.min(poll)
                    }
                };
                rt.next_read = in_ms(wait);
                if let ApiError::Offline(_) = e {
                    self.set_availability(id, Availability::Offline);
                    return;
                }
                self.account_failed(account, &e, false);
            }
        }
    }

    /// Settles the commands a read shows done.
    fn settle(&mut self, id: &str, status: &Status) {
        let Some(brand) = self
            .cars
            .get(id)
            .and_then(|c| self.accounts.get(&c.account))
            .map(|a| a.brand)
        else {
            return;
        };
        let confirm = self.opts.confirm_ms(brand);
        let mut done = Vec::new();
        for (op, p) in self.pending.iter_mut().filter(|(_, p)| p.car == id) {
            if p.accepted.is_none() {
                continue;
            }
            if p.cmd.shown(status) == Some(true) {
                done.push((op.clone(), p.cmd));
                continue;
            }
            if p.reads < brand.confirm_reads() {
                let next = Instant::now() + Duration::from_millis((confirm << p.reads.min(4)) as u64);
                p.next_read = (next < p.until).then_some(next);
            } else {
                p.next_read = None;
            }
        }
        for (op, cmd) in done {
            self.pending.remove(&op);
            self.notifier
                .operation(Operation::new(&op, OpState::Confirmed).evidence(format!(
                    "{} through {}",
                    cmd.shows(),
                    brand.maker()
                )));
        }
    }

    fn sent(&mut self, op: String, result: Result<Sent, ApiError>) {
        let Some((car, cmd)) = self.pending.get(&op).map(|p| (p.car.clone(), p.cmd)) else {
            return;
        };
        let Some(brand) = self
            .cars
            .get(&car)
            .and_then(|c| self.accounts.get(&c.account))
            .map(|a| a.brand)
        else {
            return;
        };
        match result {
            Ok(Sent::Accepted(words)) => {
                let shown = self
                    .car(&car)
                    .is_some_and(|c| c.values.iter().any(|v| v == shown_by(cmd)));
                let confirm = self.opts.confirm_ms(brand);
                let Some(p) = self.pending.get_mut(&op) else {
                    return;
                };
                if !shown || brand.confirm_reads() == 0 {
                    self.pending.remove(&op);
                    self.notifier.operation(
                        Operation::new(&op, OpState::Sent)
                            .evidence(format!("{words}; {} gives no way to see it done", brand.maker())),
                    );
                    return;
                }
                p.accepted = Some(words);
                let next = in_ms(confirm);
                p.next_read = (next < p.until).then_some(next);
            }
            Ok(Sent::Done(state, words)) => {
                self.pending.remove(&op);
                let o = Operation::new(&op, state);
                self.notifier.operation(if state == OpState::Failed {
                    o.error(words)
                } else {
                    o.evidence(words)
                });
            }
            Err(e) => {
                self.pending.remove(&op);
                self.notifier
                    .operation(Operation::new(&op, OpState::Failed).error(e.to_string()));
                if let Some(account) = self.cars.get(&car).map(|c| c.account.clone())
                    && matches!(e, ApiError::SignedOut(_))
                {
                    self.account_failed(&account, &e, false);
                }
            }
        }
    }

    // ------------------------------------------------------------ commands

    fn command(&mut self, p: CommandParams) -> Result<(), RpcError> {
        let unknown = || RpcError::new(code::UNKNOWN_DEVICE, format!("no car {}", p.device));
        let car = self.car(&p.device).cloned().ok_or_else(unknown)?;
        let rt = self.cars.get(&p.device).ok_or_else(unknown)?;
        if rt.announced.is_none() {
            return Err(unknown());
        }
        let unsupported = || {
            RpcError::new(
                code::UNSUPPORTED_COMMAND,
                format!("the car does not take {}", p.command),
            )
        };
        if p.part != "main" || p.capability != "vehicle" {
            return Err(RpcError::new(
                code::UNSUPPORTED_COMMAND,
                format!("the car has no {} on {}", p.capability, p.part),
            ));
        }
        let cmd = car::command(&p.command, &p.args)
            .map_err(|e| RpcError::new(code::INVALID_ARGUMENTS, e))?
            .ok_or_else(unsupported)?;
        if !car.features.iter().any(|f| f == cmd.feature()) {
            return Err(unsupported());
        }
        let account = rt.account.clone();
        let a = self
            .accounts
            .get(&account)
            .ok_or_else(|| RpcError::new(code::NOT_READY, "the car's account is not ready"))?;
        if let Some(why) = &a.refused {
            return Err(RpcError::new(
                code::NOT_READY,
                again(a.brand, &label(&a.kept, a.brand), why),
            ));
        }
        if self.pending.len() >= homesm_protocol::MAX_COMMANDS {
            return Err(RpcError::new(
                code::BUSY,
                "too many commands are waiting for their outcome",
            ));
        }
        let until = Instant::now() + Duration::from_millis(p.deadline_ms).min(MAX_WAIT);
        a.jobs
            .try_send(Job::Command {
                op: p.op.clone(),
                car: Box::new(car),
                cmd,
                until,
            })
            .map_err(|_| busy())?;
        self.pending.insert(
            p.op,
            Pending {
                car: p.device,
                cmd,
                until,
                accepted: None,
                reads: 0,
                next_read: None,
            },
        );
        Ok(())
    }

    // ------------------------------------------------------------ set-up

    fn brands_step(&self) -> Step {
        Step::choice(
            "Add a car account",
            Some(
                "Choose the maker of the car. HomeSM reads the car through the maker's own service, with your \
                 account there; what it can read and do depends on the maker."
                    .into(),
            ),
            Brand::ALL
                .iter()
                .map(|b| Choice::new(b.id(), b.title()).text(b.about().to_owned()))
                .collect(),
        )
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
            "add" if self.accounts.len() >= MAX_ACCOUNTS => (
                FlowState::Ended,
                Step::error(
                    "No more accounts",
                    Some(format!("HomeSM keeps at most {MAX_ACCOUNTS} car accounts.")),
                ),
            ),
            "add" => (FlowState::Brand, self.brands_step()),
            "remove_account" if self.accounts.is_empty() => (
                FlowState::Ended,
                Step::done(
                    "No car account",
                    Some("HomeSM has no car account to remove.".into()),
                ),
            ),
            "remove_account" => (
                FlowState::PickAccount,
                Step::choice(
                    "Remove a car account",
                    Some("Choose the account to remove.".into()),
                    self.accounts
                        .values()
                        .map(|a| {
                            Choice::new(a.kept.id.clone(), capital(&label(&a.kept, a.brand)))
                                .text(cars_in_words(a.kept.cars.len()))
                        })
                        .collect(),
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

    /// The step after the maker (and its region) were chosen: the form of
    /// what the person enters, or the maker's sign-in at once.
    fn details(&mut self, flow: &str, brand: Brand, region: String) -> Result<Step, RpcError> {
        let builtin = self.opts.regs.get(&brand).cloned();
        let ctx = Ctx {
            brand,
            reg: builtin.clone().unwrap_or_default(),
            region,
            key: None,
            vins: Vec::new(),
        };
        if fields(brand, builtin.is_some()).is_empty() {
            return self.begin(flow, ctx);
        }
        let step = details_form(brand, builtin.is_some(), &self.opts.redirect);
        if let Some(f) = self.flows.get_mut(flow) {
            f.state = FlowState::Details(Box::new(ctx));
        }
        Ok(step)
    }

    /// The maker's sign-in.
    fn begin(&mut self, flow: &str, ctx: Ctx) -> Result<Step, RpcError> {
        match ctx.brand.sign_in() {
            SignIn::Code => {
                let mut s = self.opts.session(ctx.brand, ctx.reg.clone());
                if ctx.brand == Brand::Tesla {
                    s.set("base", json!(tesla::region_base(&ctx.region)));
                }
                let started = brands::start(&s);
                let step = code_step(ctx.brand, &started, None);
                if let Some(f) = self.flows.get_mut(flow) {
                    f.state = FlowState::Code {
                        ctx: Box::new(ctx),
                        started: Box::new(started),
                    };
                }
                Ok(step)
            }
            SignIn::Device => {
                let maker = ctx.brand.maker();
                self.sign
                    .try_send(SignJob::DeviceStart {
                        flow: flow.to_owned(),
                        ctx: Box::new(ctx),
                        note: None,
                    })
                    .map_err(|_| busy())?;
                if let Some(f) = self.flows.get_mut(flow) {
                    f.state = FlowState::Working;
                }
                Ok(waiting(
                    &format!("Asking {maker} for a code"),
                    "This takes a few seconds.",
                ))
            }
            SignIn::Keys => {
                let maker = ctx.brand.maker();
                self.sign
                    .try_send(SignJob::Keys {
                        flow: flow.to_owned(),
                        ctx: Box::new(ctx),
                    })
                    .map_err(|_| busy())?;
                if let Some(f) = self.flows.get_mut(flow) {
                    f.state = FlowState::Working;
                }
                Ok(waiting(
                    &format!("Asking {maker} for the cars"),
                    "This takes a few seconds.",
                ))
            }
        }
    }

    fn setup_step(&mut self, flow_id: String, input: Map<String, Json>) -> Result<SetupStep, RpcError> {
        let f = self.flows.get_mut(&flow_id).ok_or_else(|| {
            RpcError::new(
                code::INVALID_ARGUMENTS,
                "this set-up conversation has ended; start it again",
            )
        })?;
        f.at = Instant::now();
        let choice = input.get("choice").and_then(Json::as_str).map(str::to_owned);
        let state = std::mem::replace(&mut f.state, FlowState::Working);
        let step = match state {
            FlowState::Brand => {
                let Some(brand) = choice.as_deref().and_then(Brand::from_id) else {
                    f.state = FlowState::Brand;
                    return Err(RpcError::new(code::INVALID_ARGUMENTS, "choose a maker"));
                };
                if brand == Brand::Tesla {
                    f.state = FlowState::Region(brand);
                    region_step()
                } else {
                    self.details(&flow_id, brand, String::new())?
                }
            }
            FlowState::Region(brand) => match choice.as_deref() {
                Some(r @ ("eu" | "na")) => self.details(&flow_id, brand, r.to_owned())?,
                _ => {
                    f.state = FlowState::Region(brand);
                    return Err(RpcError::new(code::INVALID_ARGUMENTS, "choose the region"));
                }
            },
            FlowState::Details(mut ctx) => {
                let builtin = self.opts.regs.contains_key(&ctx.brand);
                let mut missing = Vec::new();
                let mut wrong = None;
                let mut reg = Reg {
                    own: true,
                    ..Reg::default()
                };
                for fl in fields(ctx.brand, builtin) {
                    let v = entered(&input, fl.id).map(str::to_owned);
                    let Some(v) = v else {
                        missing.push(fl.what);
                        continue;
                    };
                    match fl.id {
                        "client_id" => reg.client_id = v,
                        "client_secret" => reg.client_secret = Some(Secret::new(v)),
                        "api_key" => reg.api_key = Some(Secret::new(v)),
                        "key" => ctx.key = Some(Secret::new(v)),
                        "vins" => match car::vins(&v) {
                            Ok(vins) => ctx.vins = vins,
                            Err(e) => wrong = Some(e),
                        },
                        _ => {}
                    }
                }
                let problem = match (missing.is_empty(), wrong) {
                    (false, _) => Some(format!("Enter {}.", missing.join(" and "))),
                    (true, Some(e)) => Some(e),
                    (true, None) => None,
                };
                if let Some(p) = problem {
                    let step = details_form(ctx.brand, builtin, &self.opts.redirect).text(format!(
                        "{p} {}",
                        details_text(ctx.brand, builtin, &self.opts.redirect)
                    ));
                    if let Some(f) = self.flows.get_mut(&flow_id) {
                        f.state = FlowState::Details(ctx);
                    }
                    return Ok(SetupStep::new(flow_id, step));
                }
                if !builtin && reg.client_id.len() + reg.api_key.as_ref().map_or(0, |k| k.expose().len()) > 0
                {
                    ctx.reg = reg;
                }
                self.begin(&flow_id, *ctx)?
            }
            FlowState::Code { ctx, started } => {
                let answer = input.get("answer").and_then(Json::as_str).unwrap_or_default();
                match read_answer(answer, &started.state, ctx.brand.maker()) {
                    Err(e) => {
                        let step = code_step(ctx.brand, &started, Some(&e));
                        f.state = FlowState::Code { ctx, started };
                        step
                    }
                    Ok(code) => {
                        let job = SignJob::Exchange {
                            flow: flow_id.clone(),
                            ctx: ctx.clone(),
                            code,
                            verifier: started.verifier.clone(),
                        };
                        if self.sign.try_send(job).is_err() {
                            f.state = FlowState::Code { ctx, started };
                            return Err(busy());
                        }
                        waiting(
                            &format!("Signing in with {}", ctx.brand.maker()),
                            "This takes a few seconds; then the cars are read.",
                        )
                    }
                }
            }
            FlowState::Device { ctx, code, verifier } => {
                let maker = ctx.brand.maker();
                let job = SignJob::DeviceAsk {
                    flow: flow_id.clone(),
                    ctx: ctx.clone(),
                    code: code.clone(),
                    verifier: verifier.clone(),
                };
                if self.sign.try_send(job).is_err() {
                    f.state = FlowState::Device { ctx, code, verifier };
                    return Err(busy());
                }
                waiting(&format!("Checking with {maker}"), "This takes a few seconds.")
            }
            FlowState::Working => {
                f.state = FlowState::Working;
                waiting("Working", "This takes a few seconds.")
            }
            FlowState::PickAccount => match choice.filter(|c| self.accounts.contains_key(c)) {
                Some(account) => {
                    let a = &self.accounts[&account];
                    let step = Step::choice(
                        format!("Remove {}", label(&a.kept, a.brand)),
                        Some(format!(
                            "HomeSM forgets the account, its sign-in and its {}, with what was set up for them. \
                             The cars stay in {}'s app.",
                            cars_in_words(a.kept.cars.len()),
                            a.brand.maker()
                        )),
                        vec![Choice::new("remove", "Remove")],
                    );
                    if let Some(f) = self.flows.get_mut(&flow_id) {
                        f.state = FlowState::Confirm(account);
                    }
                    step
                }
                None => {
                    f.state = FlowState::PickAccount;
                    return Err(RpcError::new(code::INVALID_ARGUMENTS, "choose an account"));
                }
            },
            FlowState::Confirm(account) => {
                if choice.as_deref() != Some("remove") {
                    f.state = FlowState::Confirm(account);
                    return Err(RpcError::new(code::INVALID_ARGUMENTS, "choose Remove"));
                }
                f.state = FlowState::Ended;
                self.remove_account(&account);
                Step::done(
                    "Account removed",
                    Some("HomeSM forgot the account and its cars.".into()),
                )
            }
            FlowState::Ended => {
                // Back from an error, or after the end: from the start.
                f.state = FlowState::Brand;
                self.brands_step()
            }
        };
        Ok(SetupStep::new(flow_id, step))
    }

    fn flow_ended(&mut self, flow: String, end: FlowEnd) {
        let Some(f) = self.flows.get_mut(&flow) else {
            return;
        };
        f.state = FlowState::Ended;
        let step = match end {
            FlowEnd::Failed { title, text } => Step::error(title, Some(text)),
            FlowEnd::Done { session, cars } => self.added(*session, cars),
            FlowEnd::Code {
                ctx,
                code,
                verifier,
                note,
            } => {
                let step = device_step(ctx.brand, &code, note.as_deref());
                if let Some(f) = self.flows.get_mut(&flow) {
                    f.state = FlowState::Device { ctx, code, verifier };
                }
                step
            }
        };
        self.notifier.setup_updated(SetupStep::new(flow, step));
    }

    /// A sign-in that worked: a new account, or an account signed in again
    /// (one of its cars was found again).
    fn added(&mut self, s: Session, cars: Vec<FoundRead>) -> Step {
        let brand = s.brand;
        let vins: BTreeSet<&str> = cars.iter().map(|(f, _)| f.vin.as_str()).collect();
        let again = self
            .accounts
            .values()
            .find(|a| a.brand == brand && a.kept.cars.iter().any(|c| vins.contains(c.vin.as_str())))
            .map(|a| a.kept.id.clone());
        let id = again.clone().unwrap_or_else(|| homesm_base::ids::new("a_"));
        let mut kept = Kept {
            tokens: s.tokens.clone(),
            issued_at: s.issued_at,
            keys: s.keys.clone(),
            ..Kept::default()
        };
        if s.reg.own {
            kept.client_id = Some(s.reg.client_id.clone()).filter(|c| !c.is_empty());
            kept.client_secret = s.reg.client_secret.clone();
            kept.api_key = s.reg.api_key.clone();
        }
        self.secrets.accounts.insert(id.clone(), kept);
        self.save_secrets();
        let account = match self.accounts.get(&id) {
            Some(a) => {
                let mut k = a.kept.clone();
                k.state = s.state.clone();
                k
            }
            None => Account {
                id: id.clone(),
                brand: brand.id().to_owned(),
                state: s.state.clone(),
                cars: Vec::new(),
            },
        };
        self.spawn(account, brand, s, Some(Duration::from_secs(3600 * 24)));
        let (mut found, elsewhere) = self.keep_cars(&id, cars.clone());
        // Cars of an account signed in again are read on their schedule.
        let poll = self.opts.poll_ms(brand, cars.len());
        for (f, _) in &cars {
            if let Some(rt) = self.cars.get_mut(&car::device_id(&f.vin))
                && rt.account == id
            {
                rt.next_read = rt.next_read.min(in_ms(poll));
            }
        }
        if again.is_some() {
            found = self.accounts[&id]
                .kept
                .cars
                .iter()
                .map(|c| c.model.clone().unwrap_or_else(|| c.maker.clone()))
                .collect();
        }
        self.save();
        self.health();
        let mut text = match found.len() {
            0 => format!(
                "No cars were found in the account. Cars added to it at {} later come by themselves within a day.",
                brand.maker()
            ),
            1 => format!("One car was found: {}.", found[0]),
            n => format!("{n} cars were found: {}.", found.join(", ")),
        };
        if elsewhere > 0 {
            text.push_str(&format!(
                " {} through another account already, and stay there.",
                match elsewhere {
                    1 => "One is in HomeSM".to_owned(),
                    n => format!("{n} are in HomeSM"),
                }
            ));
        }
        let title = if again.is_some() {
            format!("Signed in to {} again", brand.maker())
        } else {
            format!("Signed in to {}", brand.maker())
        };
        Step::done(title, Some(text))
    }

    fn remove_account(&mut self, account: &str) {
        let Some(a) = self.accounts.remove(account) else {
            return;
        };
        a.task.abort();
        for c in &a.kept.cars {
            if let Some(rt) = self.cars.remove(&c.id)
                && rt.announced.is_some()
            {
                self.notifier.removed(&c.id);
            }
        }
        let ids: BTreeSet<&str> = a.kept.cars.iter().map(|c| c.id.as_str()).collect();
        let ops: Vec<String> = self
            .pending
            .iter()
            .filter(|(_, p)| ids.contains(p.car.as_str()))
            .map(|(op, _)| op.clone())
            .collect();
        for op in ops {
            self.pending.remove(&op);
            self.notifier.operation(
                Operation::new(&op, OpState::Failed).error("the car's account was removed".to_owned()),
            );
        }
        self.secrets.accounts.remove(account);
        self.save_secrets();
        self.save();
        tracing::info!("removed an account of {}", a.brand.maker());
    }

    // ------------------------------------------------------------ timers

    fn next_timer(&self) -> Instant {
        let mut t = Instant::now() + Duration::from_secs(3600);
        for a in self.accounts.values() {
            if a.refused.is_some() {
                continue;
            }
            if let Some(r) = a.renew_at {
                t = t.min(r);
            }
            if !a.listing {
                t = t.min(a.next_list);
            }
        }
        for c in self.cars.values() {
            if !c.reading && self.accounts.get(&c.account).is_some_and(|a| a.refused.is_none()) {
                t = t.min(c.next_read);
            }
        }
        for p in self.pending.values() {
            t = t.min(p.until);
            if let Some(r) = p.next_read {
                t = t.min(r);
            }
        }
        t
    }

    fn timers(&mut self) {
        let now = Instant::now();
        for a in self.accounts.values_mut() {
            if a.refused.is_some() {
                continue;
            }
            if a.renew_at.is_some_and(|t| t <= now) && a.jobs.try_send(Job::Renew).is_ok() {
                a.renew_at = None;
            }
            if !a.listing && a.next_list <= now {
                if a.jobs.try_send(Job::List).is_ok() {
                    a.listing = true;
                } else {
                    a.next_list = now + Duration::from_secs(60);
                }
            }
        }
        // Commands waiting to be seen done come first.
        let confirm: Vec<(String, String)> = self
            .pending
            .iter()
            .filter(|(_, p)| p.next_read.is_some_and(|t| t <= now))
            .map(|(op, p)| (op.clone(), p.car.clone()))
            .collect();
        for (op, car) in confirm {
            if let Some(p) = self.pending.get_mut(&op) {
                p.next_read = None;
                p.reads += 1;
            }
            if let Some(rt) = self.cars.get_mut(&car) {
                rt.next_read = now;
            }
        }
        let due: Vec<String> = self
            .cars
            .iter()
            .filter(|(_, c)| !c.reading && c.next_read <= now)
            .map(|(id, _)| id.clone())
            .collect();
        for id in due {
            let Some(car) = self.car(&id).cloned() else {
                continue;
            };
            let Some(rt) = self.cars.get_mut(&id) else {
                continue;
            };
            let Some(a) = self.accounts.get(&rt.account) else {
                continue;
            };
            if a.refused.is_some() {
                continue;
            }
            if a.jobs.try_send(Job::Read { car: Box::new(car) }).is_ok() {
                rt.reading = true;
            } else {
                rt.next_read = now + Duration::from_secs(30);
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
            let maker = self
                .cars
                .get(&p.car)
                .and_then(|c| self.accounts.get(&c.account))
                .map_or("The maker", |a| a.brand.maker());
            self.notifier.operation(match p.accepted {
                Some(words) => Operation::new(&op, OpState::Sent).evidence(format!(
                    "{words}; the car did not show it done before the deadline"
                )),
                None => Operation::new(&op, OpState::Unknown)
                    .evidence(format!("{maker} did not answer before the deadline")),
            });
        }
        self.health();
    }

    // ------------------------------------------------------------ health

    fn health(&mut self) {
        let mut problems = Vec::new();
        if let Some(why) = &self.broken {
            problems.push(format!("{why}; fix or remove the file, then restart the module"));
        }
        let mut networks = Vec::new();
        for a in self.accounts.values() {
            let name = label(&a.kept, a.brand);
            let online = a
                .kept
                .cars
                .iter()
                .filter(|c| {
                    self.cars
                        .get(&c.id)
                        .is_some_and(|r| r.availability == Availability::Online)
                })
                .count();
            let (state, detail) = match (&a.refused, &a.trouble) {
                (Some(why), _) => {
                    problems.push(again(a.brand, &name, why));
                    (NetworkState::Failed, again(a.brand, "it", why))
                }
                (None, Some(t)) => {
                    problems.push(format!("{}: {t}", capital(&name)));
                    (NetworkState::Failed, t.clone())
                }
                _ => (
                    NetworkState::Running,
                    format!("{online} of {} reached", cars_in_words(a.kept.cars.len())),
                ),
            };
            networks.push(
                Network::new(a.kept.id.clone(), state)
                    .title(capital(&name).chars().take(60).collect::<String>())
                    .detail(detail),
            );
        }
        networks.truncate(32);
        let h = if !problems.is_empty() {
            Health::new(HealthState::Degraded)
                .detail(problems.join("; "))
                .networks(networks)
        } else if self.accounts.is_empty() {
            Health::ok().detail("No car account yet: Add a car account.".to_owned())
        } else {
            Health::ok().networks(networks)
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
        for a in self.accounts.values() {
            a.task.abort();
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
                    "cars come with the account they are in: Add a car account",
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
                    "a car leaves HomeSM with its account (Remove a car account), or when it leaves the account at its maker",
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

/// The values a car of the maker has before anything was read of it: what
/// the maker gives.
fn brand_values(b: Brand) -> Vec<String> {
    let v: &[&str] = match b {
        Brand::Tesla => &car::ELECTRIC,
        Brand::Volvo => &[
            "charge_level",
            "range",
            "charging",
            "charge_power",
            "charge_limit",
            "charge_ends_at",
            "latitude",
            "longitude",
            "locked",
            "doors_open",
            "windows_open",
            "odometer",
        ],
        Brand::Bmw => &[
            "charge_level",
            "range",
            "charging",
            "charge_power",
            "charge_limit",
            "charge_ends_at",
            "latitude",
            "longitude",
            "locked",
            "doors_open",
            "windows_open",
            "climate",
            "odometer",
        ],
        Brand::Skoda => &[
            "charge_level",
            "range",
            "charging",
            "charge_power",
            "charge_limit",
            "charge_ends_at",
            "latitude",
            "longitude",
            "locked",
            "doors_open",
            "windows_open",
            "climate",
            "odometer",
        ],
    };
    v.iter().map(|s| (*s).to_owned()).collect()
}

/// The value that shows a command done.
fn shown_by(cmd: Cmd) -> &'static str {
    match cmd {
        Cmd::Lock | Cmd::Unlock => "locked",
        Cmd::StartCharging | Cmd::StopCharging => "charging",
        Cmd::SetChargeLimit(_) => "charge_limit",
        Cmd::ClimateOn | Cmd::ClimateOff => "climate",
    }
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

fn cars_in_words(n: usize) -> String {
    match n {
        1 => "1 car".to_owned(),
        n => format!("{n} cars"),
    }
}

fn region_step() -> Step {
    Step::choice(
        "Where the car is",
        Some(
            "Tesla keeps each account's cars in one region. Choose where the car was bought and is driven."
                .into(),
        ),
        vec![
            Choice::new("eu", "Europe, the Middle East and Africa"),
            Choice::new("na", "North America and Asia-Pacific"),
        ],
    )
}

/// What a person tells the maker's sign-in when it is not built in: an
/// application's registration, a key, the cars' VINs.
#[derive(Debug, Clone, Copy)]
struct FormField {
    id: &'static str,
    title: &'static str,
    description: &'static str,
    /// In "Enter …".
    what: &'static str,
    secret: bool,
}

const CLIENT_ID: FormField = FormField {
    id: "client_id",
    title: "Client id",
    description: "The application's client id",
    what: "the client id",
    secret: false,
};
const CLIENT_SECRET: FormField = FormField {
    id: "client_secret",
    title: "Client secret",
    description: "The application's client secret",
    what: "the client secret",
    secret: true,
};
const API_KEY: FormField = FormField {
    id: "api_key",
    title: "API key",
    description: "The application's API key",
    what: "the API key",
    secret: true,
};
const VINS: FormField = FormField {
    id: "vins",
    title: "VIN",
    description: "The car's VIN (17 letters and digits); several, separated by commas, for a key of several cars",
    what: "the VIN",
    secret: false,
};

/// The fields of the form: the registration's when none is built in, and
/// the maker's own.
fn fields(brand: Brand, builtin: bool) -> Vec<FormField> {
    let mut f = Vec::new();
    let n = needs(brand);
    if !builtin {
        if n.client_id {
            f.push(CLIENT_ID);
        }
        if n.secret {
            f.push(CLIENT_SECRET);
        }
        if n.api_key {
            f.push(API_KEY);
        }
    }
    if brand == Brand::Skoda {
        f.push(FormField {
            id: "key",
            title: "Key",
            description: "The key made in the MyŠkoda app",
            what: "the key",
            secret: true,
        });
        f.push(VINS);
    }
    f
}

/// What the form says: where a person gets their own registration or key
/// at the maker, and the address they register.
fn details_text(brand: Brand, builtin: bool, redirect: &str) -> String {
    let _ = builtin;
    match brand {
        Brand::Tesla => format!(
            "This HomeSM has no registration with Tesla of its own, so it uses yours. At developer.tesla.com, \
             create an application for the Fleet API with the scopes for vehicle information, location, commands \
             and charging commands, and register this exact address as its redirect address: {redirect} . \
             Tesla also asks the application's public key to be hosted on a domain of yours and the application \
             to be registered in your region (Tesla's \"partner account\"). Then enter its client id and client \
             secret here."
        ),
        Brand::Volvo => format!(
            "This HomeSM has no registration with Volvo of its own, so it uses yours. At developer.volvocars.com, \
             create an application with the Connected Vehicle, Location and Energy APIs and the scopes for doors, \
             windows, locks, odometer, fuel, statistics, locking, climatization, location and the energy state, \
             and register this exact address as its redirect address: {redirect} . Then enter the application's \
             client id and client secret, and its VCC API key (the primary one), here."
        ),
        Brand::Bmw => "BMW lets each owner make a CarData client of their own. In the MyBMW (or MINI) portal, \
             under BMW CarData, choose Create CarData Client, subscribe it to CarData API and CarData Stream, wait \
             a minute, and enter its client id here. BMW allows a client 50 requests a day: HomeSM reads a car \
             every 30 minutes at most, less often with several cars."
            .to_owned(),
        Brand::Skoda => "In the MyŠkoda app, under Profile › Smart Home, make a key for the car (go.skoda.eu/api-keys \
             says how); the app shows it once. Enter it here with the car's VIN. Škoda allows 20 requests an hour \
             for a car: HomeSM reads it every 15 minutes."
            .to_owned(),
    }
}

fn details_form(brand: Brand, builtin: bool, redirect: &str) -> Step {
    let mut props = Map::new();
    let mut order = Vec::new();
    for f in fields(brand, builtin) {
        props.insert(f.id.into(), field(f.title, f.description, f.secret));
        order.push(f.id);
    }
    let title = if brand.sign_in() == SignIn::Keys {
        format!("Your key from {}", brand.maker())
    } else {
        format!("Your registration with {}", brand.maker())
    };
    Step::form(
        title,
        Some(details_text(brand, builtin, redirect)),
        json!({"type": "object", "properties": props, "order": order, "required": order}),
    )
}

/// What the person does when an account's sign-in or key no longer works.
fn again(brand: Brand, name: &str, why: &str) -> String {
    match brand.sign_in() {
        SignIn::Keys => format!("Make a new key for {name} and enter it with Add a car account: {why}"),
        _ => format!("Sign in again to {name}: {why}"),
    }
}

/// The step with a device code: the maker's page as a link and a QR code.
fn device_step(brand: Brand, code: &DeviceCode, note: Option<&str>) -> Step {
    let maker = brand.maker();
    let url = code
        .verification_uri_complete
        .clone()
        .unwrap_or_else(|| bmw::page(&code.verification_uri, &code.user_code));
    let minutes = ((code.expires_at - homesm_base::time::now_ms()).max(60_000) / 60_000).max(1);
    let mut text = format!(
        "Open {maker}'s page and sign in with the account of the {maker} app. Enter the code {} where the page \
         asks for it, and allow access. Then choose Next here. The code lasts {minutes} minutes.",
        code.user_code
    );
    if let Some(n) = note {
        text = format!("{n} {text}");
    }
    let mut step = Step::form(
        format!("Sign in with {maker}"),
        Some(text),
        json!({"type": "object", "properties": {}}),
    )
    .with_link(url.clone(), format!("Open {maker}'s page"));
    if url.len() <= homesm_protocol::MAX_QR_TEXT {
        step = step.with_qr(url, "Scan it to open the page on a phone");
    }
    step
}

/// The step that links to the maker's sign-in page and takes back the
/// code.
fn code_step(brand: Brand, started: &Started, note: Option<&str>) -> Step {
    let maker = brand.maker();
    let mut text = format!(
        "Open {maker}'s sign-in page, sign in with the account of {maker}'s app and allow HomeSM to see and \
         control the cars. {maker} then sends you to a page of HomeSM's that shows a code: copy it, or the \
         page's whole address, and paste it here."
    );
    if let Some(n) = note {
        text = format!("{n} {text}");
    }
    Step::form(
        format!("Sign in with {maker}"),
        Some(text),
        json!({
            "type": "object",
            "required": ["answer"],
            "properties": {
                "answer": {"type": "string", "title": "The code or the page's address", "minLength": 1, "maxLength": 2048}
            }
        }),
    )
    .with_link(started.url.clone(), format!("Open {maker}'s sign-in page"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_offers_adding_and_removing_accounts() {
        let i = info();
        assert_eq!(i.id, "cars");
        assert_eq!(i.setup[0].id, "add");
        assert_eq!(
            i.setup[0].purpose.as_deref(),
            Some("add"),
            "listed under Add a device"
        );
        assert_eq!(i.setup[1].id, "remove_account");
        assert_eq!(i.connects, ["service"]);
    }

    #[test]
    fn a_car_is_a_device_of_kind_car_with_what_its_maker_gives() {
        let c = Car {
            id: "car_1".into(),
            vin: "5YJ3E1EA7KF317000".into(),
            maker_id: String::new(),
            maker: "Tesla".into(),
            model: Some("Model 3".into()),
            features: vec!["lock".into(), "charge_limit".into()],
            values: vec!["charge_level".into(), "locked".into()],
            extra: Json::Null,
        };
        let d = device(&c, Availability::Online, Some("Silver bullet".into()));
        assert_eq!(d.kind.as_deref(), Some("car"));
        assert_eq!(d.identifiers[0].scheme, "serial");
        assert_eq!(d.parts.len(), 1);
        let cap = &d.parts[0].capabilities[0];
        assert_eq!(cap.capability, "vehicle");
        assert_eq!(cap.values, ["charge_level", "locked"]);
        assert_eq!(cap.features, ["lock", "charge_limit"]);
        assert_eq!(cap.limits["charge_limit"].min, Some(50.0));
    }

    #[test]
    fn registrations_come_from_arguments_first() {
        let o = Options::from_args(&[
            "--tesla-client-id".into(),
            "cid".into(),
            "--tesla-client-secret".into(),
            "cs".into(),
        ]);
        assert_eq!(o.regs[&Brand::Tesla].client_id, "cid");
        let o = Options::from_args(&["--tesla-client-id".into(), "".into()]);
        assert!(
            !o.regs.contains_key(&Brand::Tesla),
            "an empty argument stands for none"
        );
        let o = Options::from_args(&["--tesla-client-id".into(), "cid".into()]);
        assert!(!o.regs.contains_key(&Brand::Tesla), "Tesla needs the secret too");
        assert_eq!(o.redirect, REDIRECT);
    }
}
