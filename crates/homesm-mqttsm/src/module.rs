//! The module role (`homesm module mqttsm`, `docs/modules/mqttsm.md#as-a-module`):
//! the broker run by HomeSM's core, its settings and accounts in the module's
//! data folder (`mqttsm.json`), its store beside them, its figures in its
//! health, and four set-up conversations: add an account, remove one, forget
//! a retained message, and MQTT over TLS.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};

use homesm_modkit::{Args, Notifier, Request};
use homesm_protocol::{
    Choice, Health, HealthState, ModuleInfo, RpcError, SetupFlow, SetupStartParams, SetupStep,
    SetupStepParams, Step, code, connects,
};
use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Duration, Instant};

use crate::account::{self, Words};
use crate::auth::{AccountConfig, sha256_secret};
use crate::tls::{self, Certificate};
use crate::{Broker, Handle, Limits, Rules, Settings};

const FILE: &str = "mqttsm.json";
/// MQTT over TLS's certificate (its chain) and key, beside the settings.
const TLS_CERT: &str = "tls-cert.pem";
const TLS_KEY: &str = "tls-key.pem";
/// Open conversations, at most, and how long one is kept.
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(10 * 60);
const MAX_ACCOUNTS: usize = 200;
/// How often the health's figures are sent again.
const REPORT_EVERY: Duration = Duration::from_secs(30);

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("mqttsm", "MQTT broker", env!("CARGO_PKG_VERSION"))
        .offers(&["setup"])
        .setup(vec![
            SetupFlow::new("account", "Add an MQTT account"),
            SetupFlow::new("remove_account", "Remove an MQTT account"),
            SetupFlow::new("forget", "Forget a retained message"),
            SetupFlow::new("tls", "Set up MQTT over TLS"),
        ])
        .connects(&[connects::LAN])
        .brands(&["MQTT"])
}

/// `mqttsm.json`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct ModuleSettings {
    #[serde(default = "default_listen")]
    listen: String,
    #[serde(default)]
    accounts: Vec<AccountConfig>,
    /// Where MQTT over TLS listens, when it is on; its certificate and key
    /// are `tls-cert.pem` and `tls-key.pem` beside this file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tls: Option<String>,
}

fn default_listen() -> String {
    "0.0.0.0:1883".into()
}

impl Default for ModuleSettings {
    fn default() -> Self {
        ModuleSettings {
            listen: default_listen(),
            accounts: Vec::new(),
            tls: None,
        }
    }
}

/// A date as people read it: `2027-02-01`.
fn date(s: i64) -> String {
    let (y, m, d) = homesm_base::time::civil_from_days(s.div_euclid(86_400));
    format!("{y:04}-{m:02}-{d:02}")
}

fn load(dir: &Path) -> Result<ModuleSettings, String> {
    match std::fs::read_to_string(dir.join(FILE)) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{FILE} cannot be read: {e}")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(ModuleSettings::default()),
        Err(e) => Err(format!("{FILE} cannot be read: {e}")),
    }
}

fn save(dir: &Path, s: &ModuleSettings) -> std::io::Result<()> {
    homesm_modkit::files::save_json(dir, FILE, s, true)
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("mqttsm");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    tokio::task::LocalSet::new()
        .run_until(async move {
            let (stop, stopped) = oneshot::channel::<()>();
            let task = tokio::task::spawn_local(serve(dir, notifier, requests, stopped));
            let result = runner.run(&args).await;
            let _ = stop.send(());
            // The broker writes its last changes as it stops.
            let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
            result
        })
        .await
}

enum FlowState {
    /// A program of one's own, or something else; it and the two forms with
    /// the conversation's language.
    AccountChoice(&'static str),
    ProgramForm(&'static str),
    AccountForm(&'static str),
    RemoveChoice,
    ForgetForm,
    TlsForm,
}

/// MQTT over TLS while it is served.
struct TlsOn {
    port: tls::Port,
    files: tls::Files,
    cert: Certificate,
}

struct Flow {
    at: Instant,
    state: FlowState,
}

struct Module {
    notifier: Notifier,
    dir: PathBuf,
    settings: ModuleSettings,
    handle: Handle,
    problem: Option<String>,
    flows: HashMap<String, Flow>,
    last: Option<(usize, usize, Option<String>)>,
    tls: Option<TlsOn>,
    /// Why MQTT over TLS is off although it is set, or why its files could
    /// not be read again.
    tls_problem: Option<String>,
}

async fn serve(
    dir: PathBuf,
    notifier: Notifier,
    mut requests: mpsc::Receiver<Request>,
    mut stop: oneshot::Receiver<()>,
) {
    let (settings, mut problem) = match load(&dir) {
        Ok(s) => (s, None),
        Err(e) => (ModuleSettings::default(), Some(e)),
    };
    let listen = match settings.listen.parse() {
        Ok(a) => a,
        Err(e) => {
            notifier
                .health(Health::new(HealthState::Failing).detail(format!("listen {}: {e}", settings.listen)));
            return refuse_until_stopped(&mut requests, &mut stop).await;
        }
    };
    let bound = Broker::bind(Settings {
        listen: vec![listen],
        unix: cfg!(unix).then(|| dir.join("mqttsm.sock")),
        data: Some(dir.clone()),
        limits: Limits::default(),
        rules: Rules::default(),
        accounts: settings.accounts.clone(),
    })
    .await;
    let broker = match bound {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!("{e}");
            let why = if e.contains("in use") || e.contains("os error 98") || e.contains("os error 10048") {
                format!("{e}: another MQTT broker may be using the port")
            } else {
                e
            };
            notifier.health(Health::new(HealthState::Failing).detail(why));
            return refuse_until_stopped(&mut requests, &mut stop).await;
        }
    };
    if let Some(why) = &broker.loaded {
        problem = Some(why.clone());
    }
    let mut broker = broker;
    let mut control = broker.control_requests();
    let handle = broker.handle();
    let (stop_broker, broker_stopped) = oneshot::channel::<()>();
    let task = tokio::task::spawn_local(broker.run(async {
        let _ = broker_stopped.await;
    }));
    tracing::info!("listening on {listen}");
    let mut m = Module {
        notifier,
        dir,
        settings,
        handle,
        problem,
        flows: HashMap::new(),
        last: None,
        tls: None,
        tls_problem: None,
    };
    if let Some(listen) = m.settings.tls.clone() {
        m.start_tls(&listen);
    }
    m.report_health();
    let mut every = tokio::time::interval(REPORT_EVERY);
    every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            r = requests.recv() => match r {
                Some(r) => {
                    if m.handle_request(r) {
                        break;
                    }
                }
                None => break,
            },
            _ = every.tick() => {
                m.reload_tls();
                m.report_health();
            }
            Some(req) = control.recv() => m.control(&req),
            _ = &mut stop => break,
        }
    }
    // No new connections on the TLS port while the broker stops.
    m.tls = None;
    let _ = stop_broker.send(());
    let _ = task.await;
    tracing::info!("stopped");
}

/// A module whose broker could not start still answers the core.
async fn refuse_until_stopped(requests: &mut mpsc::Receiver<Request>, stop: &mut oneshot::Receiver<()>) {
    loop {
        tokio::select! {
            r = requests.recv() => match r {
                Some(Request::Shutdown { .. }) | None => return,
                Some(other) => other.refuse(),
            },
            _ = &mut *stop => return,
        }
    }
}

fn flow_id() -> String {
    format!("f_{}", homesm_base::ids::random(10))
}

impl Module {
    fn report_health(&mut self) {
        let st = self.handle.status();
        let mut problems: Vec<String> = [self.problem.clone(), self.tls_problem.clone()]
            .into_iter()
            .flatten()
            .collect();
        if let Some(on) = &self.tls
            && let Some(w) = tls::expiry_warning(on.cert.not_after, homesm_base::time::now_ms() / 1000)
        {
            problems.push(w);
        }
        let problem = (!problems.is_empty()).then(|| problems.join("; "));
        let now = (st.clients, st.retained, problem.clone());
        if self.last.as_ref() == Some(&now) {
            return;
        }
        let tls_port = match &self.tls {
            Some(on) => format!(", TLS on port {}", on.port.addr().port()),
            None => String::new(),
        };
        let figures = format!(
            "{}, {} ({} KiB), {}{tls_port}",
            count(st.clients, "client", "clients"),
            count(st.retained, "retained message", "retained messages"),
            st.retained_bytes / 1024,
            count(st.subscriptions, "subscription", "subscriptions")
        );
        let health = match &problem {
            None => Health::new(HealthState::Ok).detail(figures),
            Some(why) => Health::new(HealthState::Degraded).detail(format!("{why}; {figures}")),
        };
        self.notifier.health(health);
        self.last = Some(now);
    }

    fn tls_files(&self) -> tls::Files {
        tls::Files::new(self.dir.join(TLS_CERT), self.dir.join(TLS_KEY))
    }

    /// Serves MQTT over TLS on `listen` with the certificate in the module's
    /// folder; why not, in the health.
    fn start_tls(&mut self, listen: &str) {
        self.tls = None;
        let on = (|| {
            let addr: SocketAddr = listen.parse().map_err(|e| format!("listen {listen}: {e}"))?;
            let mut files = self.tls_files();
            let cert = files.load()?;
            let port = self.handle.listen_tls(addr, &cert)?;
            Ok::<_, String>(TlsOn { port, files, cert })
        })();
        match on {
            Ok(on) => {
                tracing::info!(
                    "MQTT over TLS on {}, certificate SHA-256 {}",
                    on.port.addr(),
                    on.cert.fingerprint()
                );
                self.tls = Some(on);
                self.tls_problem = None;
            }
            Err(e) => {
                tracing::warn!("MQTT over TLS is off: {e}");
                self.tls_problem = Some(format!("MQTT over TLS is off: {e}"));
            }
        }
    }

    /// Serves the certificate's files again when they changed (a renewal
    /// copied in); keeps the one served when they cannot be read.
    fn reload_tls(&mut self) {
        let Some(on) = &mut self.tls else { return };
        match on.files.changed() {
            None => {}
            Some(Ok(c)) => {
                on.port.replace(&c);
                tracing::info!("the TLS certificate was read again, SHA-256 {}", c.fingerprint());
                on.cert = c;
                self.tls_problem = None;
            }
            Some(Err(e)) => {
                tracing::warn!("{e}; the certificate read before is still served");
                self.tls_problem = Some(format!("{e}; the TLS certificate read before is still served"));
            }
        }
    }

    fn plain_port(&self) -> u16 {
        self.settings
            .listen
            .parse::<SocketAddr>()
            .map(|a| a.port())
            .unwrap_or(1883)
    }

    fn tls_form(&self, text: Option<String>) -> Step {
        let now = match &self.tls {
            Some(on) => format!(
                " It is on now, on port {}, with the certificate {}.",
                on.port.addr().port(),
                on.cert.fingerprint()
            ),
            None => String::new(),
        };
        let port = self.tls.as_ref().map_or(tls::PORT, |on| on.port.addr().port());
        Step::form(
            "MQTT over TLS",
            Some(text.unwrap_or_else(|| {
                format!(
                    "Devices and bridges that can reach the broker encrypted, on a port of its own, and log in \
                     with their account as on port {}. Paste the server's certificate in PEM (its chain after \
                     it) and its private key. An empty certificate turns TLS off.{now}",
                    self.plain_port()
                )
            })),
            json!({
                "type": "object",
                "order": ["certificate", "key", "port"],
                "properties": {
                    "certificate": {
                        "type": "string", "title": "Certificate", "maxLength": tls::MAX_PEM,
                        "description": "From -----BEGIN CERTIFICATE-----"
                    },
                    "key": {
                        "type": "string", "title": "Private key", "format": "password", "maxLength": tls::MAX_PEM,
                        "description": "From -----BEGIN PRIVATE KEY-----; kept readable by HomeSM only"
                    },
                    "port": {"type": "integer", "title": "Port", "minimum": 1, "maximum": 65535, "default": port}
                }
            }),
        )
    }

    /// The answer of the TLS form: the certificate served on the port asked
    /// for, its files written, the settings saved; or TLS off.
    fn set_tls(&mut self, input: &Map<String, Value>) -> Result<Step, String> {
        let text = |k: &str| -> String {
            input
                .get(k)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_owned()
        };
        let chain = text("certificate");
        if chain.is_empty() {
            let was = self.tls.is_some() || self.settings.tls.is_some();
            let mut next = self.settings.clone();
            next.tls = None;
            save(&self.dir, &next).map_err(|e| format!("{FILE} cannot be written: {e}."))?;
            self.settings = next;
            self.tls = None;
            self.tls_problem = None;
            let _ = std::fs::remove_file(self.dir.join(TLS_KEY));
            let _ = std::fs::remove_file(self.dir.join(TLS_CERT));
            self.report_health();
            return Ok(Step::done(
                if was {
                    "MQTT over TLS is off"
                } else {
                    "MQTT over TLS stays off"
                },
                Some(format!(
                    "Devices reach the broker on port {} only.",
                    self.plain_port()
                )),
            ));
        }
        let key = text("key");
        if key.is_empty() {
            return Err("The private key is needed with the certificate.".into());
        }
        let cert = Certificate::from_pem(&chain, &key).map_err(|e| format!("{}.", capital(&e)))?;
        let port = input
            .get("port")
            .and_then(Value::as_u64)
            .and_then(|p| u16::try_from(p).ok())
            .filter(|p| *p > 0)
            .unwrap_or(tls::PORT);
        if port == self.plain_port() {
            return Err(format!(
                "Port {port} is the broker's plain port; TLS needs another one."
            ));
        }
        let ip = self
            .settings
            .listen
            .parse::<SocketAddr>()
            .map_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED), |a| a.ip());
        let addr = SocketAddr::new(ip, port);
        // A new port is bound first, beside the old one, so that a port in
        // use leaves everything as it was.
        let same = self.tls.as_ref().is_some_and(|on| on.port.addr().port() == port);
        let new_port = if same {
            None
        } else {
            Some(
                self.handle
                    .listen_tls(addr, &cert)
                    .map_err(|e| format!("{}.", capital(&e)))?,
            )
        };
        let mut next = self.settings.clone();
        next.tls = Some(addr.to_string());
        let kept =
            homesm_modkit::files::write_private(&self.dir, TLS_CERT, tls::normalize_pem(&chain).as_bytes())
                .and_then(|()| {
                    homesm_modkit::files::write_private(
                        &self.dir,
                        TLS_KEY,
                        tls::normalize_pem(&key).as_bytes(),
                    )
                })
                .and_then(|()| save(&self.dir, &next));
        if let Err(e) = kept {
            // A new port is dropped; the old port and certificate stay.
            return Err(format!("The certificate cannot be kept: {e}."));
        }
        self.settings = next;
        let files = self.tls_files().noted();
        let fingerprint = cert.fingerprint();
        let until = cert
            .not_after
            .map(|s| format!(" It is valid until {}.", date(s)))
            .unwrap_or_default();
        match new_port {
            // The old port, if any, closes as it is replaced.
            Some(p) => self.tls = Some(TlsOn { port: p, files, cert }),
            None => {
                if let Some(on) = &mut self.tls {
                    on.port.replace(&cert);
                    on.files = files;
                    on.cert = cert;
                }
            }
        }
        self.tls_problem = None;
        self.report_health();
        Ok(Step::done(
            "MQTT over TLS is on",
            Some(format!(
                "Port {port}, with the certificate whose SHA-256 is {fingerprint}.{until} Devices log in with \
                 their account, as on port {}.",
                self.plain_port()
            )),
        ))
    }

    /// Answers a request; true on shutdown.
    fn handle_request(&mut self, req: Request) -> bool {
        match req {
            Request::SetupStart { params, reply } => {
                let _ = reply.send(self.setup_start(&params));
            }
            Request::SetupStep { params, reply } => {
                let _ = reply.send(Ok(self.setup_step(&params)));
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

    fn open(&mut self, state: FlowState) -> String {
        self.flows.retain(|_, f| f.at.elapsed() < FLOW_TTL);
        while self.flows.len() >= MAX_FLOWS {
            let oldest = self
                .flows
                .iter()
                .min_by_key(|(_, f)| f.at)
                .map(|(k, _)| k.clone());
            match oldest {
                Some(k) => self.flows.remove(&k),
                None => break,
            };
        }
        let id = flow_id();
        self.flows.insert(
            id.clone(),
            Flow {
                at: Instant::now(),
                state,
            },
        );
        id
    }

    fn setup_start(&mut self, p: &SetupStartParams) -> Result<SetupStep, RpcError> {
        let step = match p.flow.as_str() {
            "account" => {
                let lang = homesm_words::shown(p.language.as_deref().unwrap_or_default());
                let id = self.open(FlowState::AccountChoice(lang));
                return Ok(SetupStep::new(id, account::choice_step(&Words::of(lang), None)));
            }
            "remove_account" => {
                if self.settings.accounts.is_empty() {
                    return Ok(SetupStep::new(
                        flow_id(),
                        Step::done("There are no MQTT accounts", None),
                    ));
                }
                let choices = self
                    .settings
                    .accounts
                    .iter()
                    .map(|a| {
                        Choice::new(a.name.clone(), a.name.clone())
                            .text((!a.note.is_empty()).then(|| a.note.clone()))
                    })
                    .collect();
                let id = self.open(FlowState::RemoveChoice);
                SetupStep::new(
                    id,
                    Step::choice(
                        "Which account?",
                        Some("Its clients are disconnected at once.".into()),
                        choices,
                    ),
                )
            }
            "tls" => {
                let id = self.open(FlowState::TlsForm);
                return Ok(SetupStep::new(id, self.tls_form(None)));
            }
            "forget" => {
                let id = self.open(FlowState::ForgetForm);
                SetupStep::new(
                    id,
                    Step::form(
                        "Forget a retained message",
                        Some(
                            "The broker stops giving it to new subscriptions, as when its device clears it."
                                .into(),
                        ),
                        json!({
                            "type": "object",
                            "required": ["topic"],
                            "properties": {
                                "topic": { "type": "string", "title": "Topic", "minLength": 1, "maxLength": 1024 }
                            }
                        }),
                    ),
                )
            }
            other => {
                return Err(RpcError::new(
                    code::INVALID_PARAMS,
                    format!("no set-up flow {other}: account, remove_account, forget, tls"),
                ));
            }
        };
        Ok(step)
    }

    fn setup_step(&mut self, p: &SetupStepParams) -> SetupStep {
        let id = p.flow_id.clone();
        let Some(flow) = self.flows.remove(&id) else {
            return SetupStep::new(
                id,
                Step::error(
                    "This conversation has ended",
                    Some("Start it again from the module's page.".into()),
                ),
            );
        };
        let step = match flow.state {
            FlowState::AccountChoice(lang) => {
                let w = &Words::of(lang);
                let (state, step) = match p.input.get("choice").and_then(Value::as_str) {
                    Some("program") => (FlowState::ProgramForm(lang), account::program_form(w, None)),
                    Some("other") => (FlowState::AccountForm(lang), account::other_form(w, None)),
                    _ => (
                        FlowState::AccountChoice(lang),
                        account::choice_step(w, Some(w.pick.to_owned())),
                    ),
                };
                self.flows.insert(
                    id.clone(),
                    Flow {
                        at: Instant::now(),
                        state,
                    },
                );
                step
            }
            FlowState::ProgramForm(lang) => self.add_program(lang, &p.input).unwrap_or_else(|why| {
                self.flows.insert(
                    id.clone(),
                    Flow {
                        at: Instant::now(),
                        state: FlowState::ProgramForm(lang),
                    },
                );
                account::program_form(&Words::of(lang), Some(why))
            }),
            FlowState::AccountForm(lang) => self.add_account(lang, &p.input).unwrap_or_else(|why| {
                self.flows.insert(
                    id.clone(),
                    Flow {
                        at: Instant::now(),
                        state: FlowState::AccountForm(lang),
                    },
                );
                account::other_form(&Words::of(lang), Some(why))
            }),
            FlowState::RemoveChoice => {
                let name = p
                    .input
                    .get("choice")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                self.remove_account(&name)
            }
            FlowState::TlsForm => self.set_tls(&p.input).unwrap_or_else(|why| {
                self.flows.insert(
                    id.clone(),
                    Flow {
                        at: Instant::now(),
                        state: FlowState::TlsForm,
                    },
                );
                self.tls_form(Some(why))
            }),
            FlowState::ForgetForm => {
                let t = p
                    .input
                    .get("topic")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim();
                if self.handle.forget(t) {
                    Step::done("Forgotten", Some(format!("{t} is no longer retained.")))
                } else {
                    Step::done(
                        "Nothing to forget",
                        Some(format!("No message is retained on {t}.")),
                    )
                }
            }
        };
        SetupStep::new(id, step)
    }

    /// An account for a program of one's own: its name, and the topics a
    /// program needs, written out.
    fn add_program(&mut self, lang: &'static str, input: &Map<String, Value>) -> Result<Step, String> {
        let w = &Words::of(lang);
        let name = account::program_name(w, input.get("name"))?;
        // A name taken by an account is said so below; a tree another
        // account uses is not given to a program.
        if !self.settings.accounts.iter().any(|a| a.name == name)
            && !account::tree_is_free(&name, &self.settings.accounts)
        {
            return Err(w.reserved.replace("{name}", &name));
        }
        let (publish, subscribe) = account::program_filters(&name);
        let rules = w.program_rules.replace("{name}", &name);
        self.make_account(lang, name, publish, subscribe, w.program.to_owned(), &rules)
    }

    /// Any other account, with the topics the person wrote.
    fn add_account(&mut self, lang: &'static str, input: &Map<String, Value>) -> Result<Step, String> {
        let w = &Words::of(lang);
        let name = input
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned();
        if name.is_empty()
            || name.len() > account::MAX_USER
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
        {
            return Err(w.bad_user.to_owned());
        }
        for k in ["publish", "subscribe"] {
            let typed = input.get(k).and_then(Value::as_str).unwrap_or_default();
            if typed.chars().count() > account::MAX_FILTERS {
                return Err(w.too_long.replace("{max}", &account::MAX_FILTERS.to_string()));
            }
        }
        let publish = account::filters(input.get("publish"));
        let subscribe = account::filters(input.get("subscribe"));
        let all: Vec<String> = publish.iter().chain(&subscribe).cloned().collect();
        if let Some(f) = account::bad_filter(&all) {
            return Err(w.bad_filter.replace("{filter}", f));
        }
        if let Some((f, program)) = account::in_program_tree(&name, &all, &self.settings.accounts) {
            return Err(w.program_tree.replace("{filter}", &f).replace("{name}", &program));
        }
        let rules = account::other_rules(w, &publish, &subscribe);
        let note: String = input
            .get("note")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .chars()
            .take(account::MAX_NOTE)
            .collect();
        self.make_account(lang, name, publish, subscribe, note, &rules)
    }

    /// Makes the account with a random password; the last step shows the
    /// password once, the address and port, and its rules.
    fn make_account(
        &mut self,
        lang: &'static str,
        name: String,
        publish: Vec<String>,
        subscribe: Vec<String>,
        note: String,
        rules: &str,
    ) -> Result<Step, String> {
        let w = &Words::of(lang);
        if self.settings.accounts.iter().any(|a| a.name == name) {
            return Err(w.exists.replace("{name}", &name));
        }
        if self.settings.accounts.len() >= MAX_ACCOUNTS {
            return Err(w.full.replace("{max}", &MAX_ACCOUNTS.to_string()));
        }
        let password = homesm_base::ids::secret(32);
        let account = AccountConfig {
            name: name.clone(),
            password: sha256_secret(password.as_bytes()),
            publish,
            subscribe,
            max_packet: None,
            note,
        };
        let mut next = self.settings.clone();
        next.accounts.push(account);
        self.apply(next).map_err(|e| format!("{e}."))?;
        let tls_port = self.tls.as_ref().map(|on| on.port.addr().port());
        Ok(Step::done(
            w.ready,
            Some(account::ready_text(
                w,
                &name,
                &password,
                self.plain_port(),
                tls_port,
                rules,
            )),
        ))
    }

    fn remove_account(&mut self, name: &str) -> Step {
        let mut next = self.settings.clone();
        next.accounts.retain(|a| a.name != name);
        if next.accounts.len() == self.settings.accounts.len() {
            return Step::error("No such account", Some(format!("There is no account {name}.")));
        }
        match self.apply(next) {
            Ok(kicked) => Step::done("The account is removed", Some(disconnected(kicked))),
            Err(e) => Step::error("The account could not be removed", Some(e)),
        }
    }

    /// A request of one of HomeSM's own modules on the control topic: an
    /// account set (made or replaced, with a new random password) or removed.
    /// The answer goes to the topic the request names.
    fn control(&mut self, payload: &[u8]) {
        let Ok(req) = serde_json::from_slice::<Value>(payload) else {
            tracing::warn!("a control request that is not JSON was dropped");
            return;
        };
        let reply = req
            .get("reply")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if !reply.starts_with(homesm_mqtt::control::REPLY) || reply.len() > 256 {
            tracing::warn!(
                "a control request without a reply topic under {} was dropped",
                homesm_mqtt::control::REPLY
            );
            return;
        }
        let request = req.get("request").cloned().unwrap_or(Value::Null);
        let answer = match req.get("command").and_then(Value::as_str) {
            Some("set_account") => self.control_set(req.get("account")),
            Some("remove_account") => {
                let name = req.get("name").and_then(Value::as_str).unwrap_or_default();
                let mut next = self.settings.clone();
                next.accounts.retain(|a| a.name != name);
                let removed = next.accounts.len() != self.settings.accounts.len();
                if removed {
                    self.apply(next).map(|_| json!({"removed": true}))
                } else {
                    Ok(json!({"removed": false}))
                }
            }
            _ => Err("the command is set_account or remove_account".to_string()),
        };
        let body = match answer {
            Ok(mut v) => {
                v["request"] = request;
                v["ok"] = true.into();
                v
            }
            Err(e) => json!({"request": request, "ok": false, "error": e}),
        };
        self.handle.publish(&reply, body.to_string().as_bytes());
    }

    fn control_set(&mut self, account: Option<&Value>) -> Result<Value, String> {
        let a = account.ok_or("set_account needs an account")?;
        let name = a
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned();
        if name.is_empty()
            || name.len() > 64
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
        {
            return Err("an account's name holds 1 to 64 letters, digits, . _ and -".into());
        }
        let list = |k: &str| -> Vec<String> {
            a.get(k)
                .and_then(Value::as_array)
                .map(|l| l.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                .unwrap_or_default()
        };
        let password = homesm_base::ids::secret(32);
        let config = AccountConfig {
            name: name.clone(),
            password: sha256_secret(password.as_bytes()),
            publish: list("publish"),
            subscribe: list("subscribe"),
            max_packet: a
                .get("max_packet")
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok()),
            note: a
                .get("note")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .chars()
                .take(200)
                .collect(),
        };
        let mut next = self.settings.clone();
        let count = next.accounts.len();
        match next.accounts.iter_mut().find(|x| x.name == name) {
            Some(x) => *x = config,
            None if count >= MAX_ACCOUNTS => {
                return Err(format!("the broker keeps at most {MAX_ACCOUNTS} accounts"));
            }
            None => next.accounts.push(config),
        }
        self.apply(next)?;
        let port = self
            .settings
            .listen
            .parse::<std::net::SocketAddr>()
            .map(|a| a.port())
            .unwrap_or(1883);
        Ok(json!({"account": name, "password": password, "port": port}))
    }

    /// Saves new settings and gives the broker the new accounts.
    fn apply(&mut self, next: ModuleSettings) -> Result<usize, String> {
        let kicked = self.handle.set_accounts(&next.accounts)?;
        save(&self.dir, &next).map_err(|e| format!("{FILE} cannot be written: {e}"))?;
        self.settings = next;
        Ok(kicked)
    }
}

/// A message from below as the start of a sentence.
fn capital(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// A count with its digit and its word: "1 client", "2 clients".
fn count(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

/// What removing an account did to the clients that used it.
fn disconnected(n: usize) -> String {
    if n == 1 {
        "1 client that used it was disconnected.".to_owned()
    } else {
        format!("{n} clients that used it were disconnected.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_client_is_one_client() {
        assert_eq!(count(1, "client", "clients"), "1 client");
        assert_eq!(count(0, "client", "clients"), "0 clients");
        assert_eq!(count(2, "client", "clients"), "2 clients");
        assert_eq!(
            count(1, "retained message", "retained messages"),
            "1 retained message"
        );
        assert_eq!(count(1, "subscription", "subscriptions"), "1 subscription");
        assert_eq!(disconnected(1), "1 client that used it was disconnected.");
        assert_eq!(disconnected(0), "0 clients that used it were disconnected.");
        assert_eq!(disconnected(3), "3 clients that used it were disconnected.");
    }

    #[test]
    fn info_offers_four_flows() {
        let i = info();
        assert_eq!(i.id, "mqttsm");
        assert_eq!(
            i.setup.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(),
            ["account", "remove_account", "forget", "tls"]
        );
    }

    #[test]
    fn settings_read_back_what_was_written() {
        let dir = std::env::temp_dir().join(format!("mqttsm-module-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(load(&dir).unwrap(), ModuleSettings::default());
        let s = ModuleSettings {
            listen: "0.0.0.0:1884".into(),
            accounts: vec![AccountConfig {
                name: "zigbee2mqtt".into(),
                password: sha256_secret(b"x"),
                publish: vec!["zigbee2mqtt/#".into()],
                subscribe: vec![],
                max_packet: Some(8 << 20),
                note: "the bridge".into(),
            }],
            tls: Some("0.0.0.0:8883".into()),
        };
        save(&dir, &s).unwrap();
        assert_eq!(load(&dir).unwrap(), s);
        std::fs::write(dir.join(FILE), "{").unwrap();
        assert!(load(&dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A module asks for an account on the control topic: it is saved, its
    /// password and the port come in the answer, and it logs in with its own
    /// rights only; removed, it no longer does.
    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn a_module_asks_for_an_account_on_the_control_topic() {
        use homesm_mqtt::client::{self, Address, Event, Options};
        tokio::task::LocalSet::new()
            .run_until(async {
                let dir = std::env::temp_dir().join(format!("mqttsm-ask-{}", std::process::id()));
                let _ = std::fs::remove_dir_all(&dir);
                std::fs::create_dir_all(&dir).unwrap();
                let sock = dir.join("mqttsm.sock");
                let b = Broker::bind(Settings {
                    listen: vec!["127.0.0.1:0".parse().unwrap()],
                    unix: Some(sock.clone()),
                    data: None,
                    limits: Limits::default(),
                    rules: Rules::default(),
                    accounts: Vec::new(),
                })
                .await
                .unwrap();
                let addr = b.local_addrs()[0];
                let handle = b.handle();
                let (stop, stopped) = oneshot::channel::<()>();
                let task = tokio::task::spawn_local(b.run(async {
                    let _ = stopped.await;
                }));
                let (notifier, _requests, _runner) = homesm_modkit::start(info());
                let mut m = Module {
                    notifier,
                    dir: dir.clone(),
                    settings: ModuleSettings {
                        listen: addr.to_string(),
                        accounts: Vec::new(),
                        tls: None,
                    },
                    handle,
                    problem: None,
                    flows: HashMap::new(),
                    last: None,
                    tls: None,
                    tls_problem: None,
                };
                let reply = format!("{}tasmota", homesm_mqtt::control::REPLY);
                let (local, mut le) = client::start(Options::new("tasmota-module", Address::Unix(sock.clone())), 8);
                assert_eq!(le.recv().await, Some(Event::Connected));
                local.try_subscribe_many(vec![reply.clone(), "ready".into()]).unwrap();
                // A round trip, so the subscriptions are in place.
                local.try_publish("ready".into(), b"1".to_vec(), false).unwrap();
                assert!(matches!(le.recv().await, Some(Event::Message(_))));
                let req = json!({
                    "request": "r1",
                    "reply": reply,
                    "command": "set_account",
                    "account": {"name": "tasmota-plug", "publish": ["tele/plug/#"], "subscribe": ["cmnd/plug/#"], "note": "a plug"}
                });
                m.control(req.to_string().as_bytes());
                let Some(Event::Message(msg)) = le.recv().await else { panic!() };
                let answer: Value = serde_json::from_slice(&msg.payload).unwrap();
                assert_eq!(answer["ok"], true, "{answer}");
                assert_eq!(answer["request"], "r1");
                assert_eq!(answer["port"], addr.port());
                let password = answer["password"].as_str().unwrap().to_owned();
                assert_eq!(password.len(), 32);
                assert_eq!(load(&dir).unwrap().accounts[0].name, "tasmota-plug");
                // The account logs in over the network.
                let o = Options::new(
                    "plug",
                    Address::Tcp {
                        host: "127.0.0.1".into(),
                        port: addr.port(),
                    },
                )
                .credentials("tasmota-plug", &password);
                assert_eq!(client::try_connect(&o).await, Ok(()));
                // Removed, it no longer does.
                let req = json!({"request": "r2", "reply": reply, "command": "remove_account", "name": "tasmota-plug"});
                m.control(req.to_string().as_bytes());
                let Some(Event::Message(msg)) = le.recv().await else { panic!() };
                let answer: Value = serde_json::from_slice(&msg.payload).unwrap();
                assert_eq!((answer["ok"].clone(), answer["removed"].clone()), (json!(true), json!(true)));
                assert!(client::try_connect(&o).await.is_err());
                drop(local);
                let _ = stop.send(());
                let _ = task.await;
                let _ = std::fs::remove_dir_all(&dir);
            })
            .await;
    }

    /// The account conversation: "A program of my own" in German, by its
    /// name only, with the filters a program needs written out; a name of
    /// the wrong shape and one taken refused with the form again; "Something
    /// else" with several filters separated by commas and spaces.
    #[tokio::test(flavor = "current_thread")]
    async fn an_account_for_a_program_of_one_s_own_and_for_something_else() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let dir = std::env::temp_dir().join(format!("mqttsm-program-{}", std::process::id()));
                let _ = std::fs::remove_dir_all(&dir);
                std::fs::create_dir_all(&dir).unwrap();
                let b = Broker::bind(Settings {
                    listen: vec!["127.0.0.1:0".parse().unwrap()],
                    unix: None,
                    data: None,
                    limits: Limits::default(),
                    rules: Rules::default(),
                    accounts: Vec::new(),
                })
                .await
                .unwrap();
                let addr = b.local_addrs()[0];
                let handle = b.handle();
                let (stop, stopped) = oneshot::channel::<()>();
                let task = tokio::task::spawn_local(b.run(async {
                    let _ = stopped.await;
                }));
                let (notifier, _requests, _runner) = homesm_modkit::start(info());
                let mut m = Module {
                    notifier,
                    dir: dir.clone(),
                    settings: ModuleSettings {
                        listen: addr.to_string(),
                        accounts: Vec::new(),
                        tls: None,
                    },
                    handle,
                    problem: None,
                    flows: HashMap::new(),
                    last: None,
                    tls: None,
                    tls_problem: None,
                };
                let start = |lang: &str| {
                    let mut p = SetupStartParams::new("account");
                    p.language = Some(lang.into());
                    p
                };
                let step = |id: &str, input: Value| {
                    SetupStepParams::new(id, input.as_object().cloned().unwrap_or_default())
                };
                // The choice, in the language the conversation starts with.
                let s = m.setup_start(&start("de-DE")).unwrap();
                assert_eq!(s.step.title, "Ein neues MQTT-Konto");
                let choices = s.step.choices.clone().unwrap();
                assert_eq!(
                    choices.iter().map(|c| (c.id.as_str(), c.title.as_str())).collect::<Vec<_>>(),
                    [("program", "Ein eigenes Programm"), ("other", "Etwas anderes")]
                );
                let id = s.flow_id.clone();
                let f = m.setup_step(&step(&id, json!({"choice": "program"})));
                assert_eq!(f.step.title, "Ein eigenes Programm");
                assert!(f.step.text.as_deref().unwrap().contains("homeassistant/device/<name>/config"));
                let f = m.setup_step(&step(&id, json!({"name": "Greenhouse"})));
                assert!(f.step.text.as_deref().unwrap().starts_with("Der Name darf nur"), "{:?}", f.step);
                let done = m.setup_step(&step(&id, json!({"name": "greenhouse"})));
                assert_eq!(done.step.title, "Das Konto ist bereit");
                let text = done.step.text.clone().unwrap();
                assert!(text.contains("Benutzername: greenhouse"), "{text}");
                assert!(text.contains(&format!("Port {}", addr.port())), "{text}");
                assert!(text.contains("unter homeassistant/device/greenhouse/config und homeassistant/+/greenhouse/+/config"), "{text}");
                let password = text
                    .lines()
                    .find_map(|l| l.strip_prefix("Passwort: "))
                    .unwrap()
                    .to_owned();
                let kept = load(&dir).unwrap().accounts;
                assert_eq!(kept[0].name, "greenhouse");
                assert_eq!(
                    kept[0].publish,
                    [
                        "greenhouse/#",
                        "homeassistant/+/greenhouse/+/config",
                        "homeassistant/device/greenhouse/config"
                    ]
                );
                assert_eq!(kept[0].subscribe, ["greenhouse/#"]);
                assert_eq!(kept[0].note, "Ein eigenes Programm");
                // It logs in with the password shown once.
                let o = homesm_mqtt::client::Options::new(
                    "greenhouse",
                    homesm_mqtt::client::Address::Tcp {
                        host: "127.0.0.1".into(),
                        port: addr.port(),
                    },
                )
                .credentials("greenhouse", &password);
                assert_eq!(homesm_mqtt::client::try_connect(&o).await, Ok(()));
                // The same name again: refused, the form again.
                let s = m.setup_start(&start("en")).unwrap();
                m.setup_step(&step(&s.flow_id, json!({"choice": "program"})));
                let f = m.setup_step(&step(&s.flow_id, json!({"name": "greenhouse"})));
                assert_eq!(f.step.text.as_deref(), Some("There is already an account greenhouse."));
                // Something else: several filters, separated by commas.
                let s = m.setup_start(&start("it")).unwrap();
                let f = m.setup_step(&step(&s.flow_id, json!({"choice": "other"})));
                assert!(f.step.form.as_ref().unwrap().to_string().contains("Filtri di topic separati da virgole"));
                let done = m.setup_step(&step(
                    &s.flow_id,
                    json!({"name": "zigbee2mqtt", "publish": "zigbee2mqtt/#, homeassistant/#", "subscribe": "zigbee2mqtt/# a/b"}),
                ));
                assert_eq!(done.step.title, "L'account è pronto");
                let kept = load(&dir).unwrap().accounts;
                assert_eq!(kept[1].publish, ["zigbee2mqtt/#", "homeassistant/#"]);
                assert_eq!(kept[1].subscribe, ["zigbee2mqtt/#", "a/b"]);
                // A program may not take the tree another account has, nor
                // a reserved one.
                for name in ["a", "zigbee2mqtt", "tasmota"] {
                    let s = m.setup_start(&start("en")).unwrap();
                    m.setup_step(&step(&s.flow_id, json!({"choice": "program"})));
                    let f = m.setup_step(&step(&s.flow_id, json!({"name": name})));
                    assert!(f.step.form.is_some(), "{name}");
                    assert!(f.step.text.as_deref().unwrap().starts_with(&format!("The topics that begin with {name} ")), "{name}");
                }
                // Something else: no filter in a program's tree, every piece a
                // filter, 4,000 characters at most; each named in its language.
                for (input, why) in [
                    (json!({"name": "spy", "subscribe": "greenhouse/#"}), "greenhouse/# is among the topics of the program greenhouse"),
                    (json!({"name": "odd", "publish": "a/#, b/#/c"}), "b/#/c is not a topic filter"),
                    (json!({"name": "long", "publish": "a/".repeat(2001)}), "Topic filters may be 4000 characters long at most."),
                ] {
                    let s = m.setup_start(&start("en")).unwrap();
                    m.setup_step(&step(&s.flow_id, json!({"choice": "other"})));
                    let f = m.setup_step(&step(&s.flow_id, input));
                    assert!(f.step.form.is_some(), "{why}");
                    assert!(f.step.text.as_deref().unwrap().starts_with(why), "{why}: {:?}", f.step.text);
                }
                assert_eq!(load(&dir).unwrap().accounts.len(), 2, "none of them made");
                let _ = stop.send(());
                let _ = task.await;
                let _ = std::fs::remove_dir_all(&dir);
            })
            .await;
    }

    /// MQTT over TLS through its set-up form: a certificate pasted without
    /// its line breaks is served on the port asked for and kept for HomeSM's
    /// user only; another one replaces it on the same port; a key that does
    /// not fit is refused with the form again; an empty certificate turns it
    /// off.
    #[tokio::test(flavor = "current_thread")]
    async fn mqtt_over_tls_is_set_up_with_a_pasted_certificate() {
        use rustls::pki_types::pem::PemObject;
        use rustls::pki_types::{CertificateDer, ServerName};
        const A: &str = include_str!("../tests/certs/a.pem");
        const A_KEY: &str = include_str!("../tests/certs/a.key.pem");
        const B: &str = include_str!("../tests/certs/b.pem");
        const B_KEY: &str = include_str!("../tests/certs/b.key.pem");
        // What a client trusting `pem` is shown on `port`, or none.
        async fn shown(port: u16, pem: &str) -> Option<CertificateDer<'static>> {
            let mut roots = rustls::RootCertStore::empty();
            roots
                .add(CertificateDer::from_pem_slice(pem.as_bytes()).unwrap())
                .unwrap();
            let config = homesm_tls::Link::Outside
                .client()
                .unwrap()
                .with_root_certificates(roots)
                .with_no_client_auth();
            let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.ok()?;
            let s = tokio_rustls::TlsConnector::from(std::sync::Arc::new(config))
                .connect(ServerName::try_from("localhost").unwrap(), tcp)
                .await
                .ok()?;
            Some(s.get_ref().1.peer_certificates()?[0].clone())
        }
        tokio::task::LocalSet::new()
            .run_until(async {
                let dir = std::env::temp_dir().join(format!("mqttsm-tls-flow-{}", std::process::id()));
                let _ = std::fs::remove_dir_all(&dir);
                std::fs::create_dir_all(&dir).unwrap();
                let b = Broker::bind(Settings {
                    listen: vec!["127.0.0.1:0".parse().unwrap()],
                    unix: None,
                    data: None,
                    limits: Limits::default(),
                    rules: Rules::default(),
                    accounts: Vec::new(),
                })
                .await
                .unwrap();
                let addr = b.local_addrs()[0];
                let handle = b.handle();
                let (stop, stopped) = oneshot::channel::<()>();
                let task = tokio::task::spawn_local(b.run(async {
                    let _ = stopped.await;
                }));
                let (notifier, _requests, _runner) = homesm_modkit::start(info());
                let mut m = Module {
                    notifier,
                    dir: dir.clone(),
                    settings: ModuleSettings {
                        listen: addr.to_string(),
                        accounts: Vec::new(),
                        tls: None,
                    },
                    handle,
                    problem: None,
                    flows: HashMap::new(),
                    last: None,
                    tls: None,
                    tls_problem: None,
                };
                let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                let port = free.local_addr().unwrap().port();
                drop(free);
                let step = |m: &mut Module, input: Value| {
                    let start: SetupStartParams = serde_json::from_value(json!({"flow": "tls"})).unwrap();
                    let s = m.setup_start(&start).unwrap();
                    assert!(s.step.form.is_some(), "a form first");
                    let Value::Object(input) = input else { panic!() };
                    m.setup_step(&SetupStepParams::new(s.flow_id, input)).step
                };

                // Pasted into one line, as a browser's text field leaves it.
                let s = step(&mut m, json!({"certificate": A.replace('\n', " "), "key": A_KEY.replace('\n', ""), "port": port}));
                assert_eq!(s.title, "MQTT over TLS is on", "{s:?}");
                assert!(s.text.as_deref().unwrap().contains("9E:20:5D"), "{s:?}");
                assert_eq!(load(&dir).unwrap().tls, Some(format!("127.0.0.1:{port}")));
                assert!(std::fs::read_to_string(dir.join(TLS_KEY)).unwrap().starts_with("-----BEGIN PRIVATE KEY-----\n"));
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let mode = std::fs::metadata(dir.join(TLS_KEY)).unwrap().permissions().mode();
                    assert_eq!(mode & 0o777, 0o600);
                }
                let a = CertificateDer::from_pem_slice(A.as_bytes()).unwrap();
                assert_eq!(shown(port, A).await, Some(a));

                // Another certificate on the same port.
                let s = step(&mut m, json!({"certificate": B, "key": B_KEY, "port": port}));
                assert_eq!(s.title, "MQTT over TLS is on", "{s:?}");
                let b = CertificateDer::from_pem_slice(B.as_bytes()).unwrap();
                assert_eq!(shown(port, B).await, Some(b.clone()));

                // A key that does not fit: the form again, and B still served.
                let s = step(&mut m, json!({"certificate": A, "key": B_KEY, "port": port}));
                assert!(s.form.is_some(), "{s:?}");
                assert!(s.text.as_deref().unwrap().contains("cannot be served"), "{s:?}");
                assert_eq!(shown(port, B).await, Some(b));
                // The plain port is not TLS's.
                let s = step(&mut m, json!({"certificate": A, "key": A_KEY, "port": addr.port()}));
                assert!(s.text.as_deref().unwrap().contains("plain port"), "{s:?}");

                // Off.
                let s = step(&mut m, json!({"certificate": "", "port": port}));
                assert_eq!(s.title, "MQTT over TLS is off", "{s:?}");
                assert_eq!(load(&dir).unwrap().tls, None);
                assert!(!dir.join(TLS_KEY).exists());
                tokio::time::sleep(Duration::from_millis(50)).await;
                assert_eq!(shown(port, B).await, None, "the port is closed");

                let _ = stop.send(());
                let _ = task.await;
                let _ = std::fs::remove_dir_all(&dir);
            })
            .await;
    }
}
