//! One SMHUB, through the SMHUB API 2.0: its event connection
//! (`/ws/v2/events`), whose subscriptions answer each resource's state once
//! and again whenever it changes; its commands and firmware updates over
//! HTTP, followed by the operations the hub pushes; and connecting again
//! with growing pauses when it goes away (`docs/modules/smlight.md`, "An
//! SMHUB").

pub mod model;
pub mod setup;

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_base::Data;
use homesm_base::time::{format_rfc3339, now_ms};
use homesm_modkit::{Notifier, Reply};
use homesm_protocol::{
    Availability, CommandParams, Device, Firmware, FirmwareUpdate, FirmwareUpdating, OpState, Operation,
    OperationStartParams, Reading, RpcError, code,
};
use hyper::Method;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::checks;
use crate::http::{self, Answer, Call, Target};
use crate::slzb::{BACKOFF_S, LOST_AFTER, LOST_AGAIN, MAX_PENDING, Status};
use crate::store::Token;
use crate::tls::{self, Expect};
use crate::updates;
use model::{HubResources, HubSeen};

/// The largest message read from a hub, on its event connection or as an answer.
pub const MAX_MESSAGE: usize = 256 * 1024;
/// A ping when nothing came for this long, and how long its pong may take.
const PING_AFTER: Duration = Duration::from_secs(60);
const PONG_WITHIN: Duration = Duration::from_secs(15);
/// Metrics passed on: one reading a minute, on the minute.
const METRICS_EVERY_MS: i64 = 60_000;
/// A service's action may take this long at most.
const SERVICE_ACTION: Duration = Duration::from_secs(90);
/// The longest an update may take before it is given up as failed.
const UPDATE_LIMIT: Duration = Duration::from_secs(60 * 60);
const SAME_START_MS: i64 = 10_000;
/// The hub's own service that is HomeSM: a radio it holds is offered no update.
pub const HOMESM_SERVICE: &str = "homesm";

pub type Ws = WebSocketStream<http::Stream>;

/// A radio as a check needs it: its index, mode, version and who holds it.
type RadioFacts = (u8, Option<String>, Option<String>, Option<String>);

/// Where a hub is reached: this machine's API without TLS, or another
/// hub's over TLS with its pinned certificate.
pub fn target(host: &str, this_hub: bool, pin: Option<&str>) -> Target {
    if this_hub {
        Target::Plain(http::authority(host, 8000))
    } else {
        Target::Tls(
            http::authority(host, 443),
            Expect::Pin(pin.unwrap_or_default().to_owned()),
        )
    }
}

fn bearer(call: Call, token: Option<&Token>) -> Call {
    match token {
        Some(t) => call.header("authorization", format!("Bearer {}", t.token)),
        None => call,
    }
}

/// What the module asks of a hub's task.
#[derive(Debug)]
pub enum ToHub {
    Command {
        params: CommandParams,
        reply: Reply<()>,
    },
    /// Look for updates; the end goes back as [`FromHub::Checked`].
    Check {
        op: String,
    },
    Install {
        params: OperationStartParams,
        reply: Reply<()>,
    },
    Cancel {
        op: String,
        reply: Reply<()>,
    },
    Host(String),
    /// A token a person gave in the `reconnect` conversation.
    Token(Token),
    /// The certificate a person trusts now.
    Trust(String),
    Now,
    Stop,
}

/// What a hub's task tells the module.
#[derive(Debug)]
pub enum FromHub {
    Seen {
        id: String,
        host: String,
        seen: Box<HubSeen>,
    },
    Status {
        id: String,
        status: Status,
    },
    /// A check ended: how many of its devices were looked up, how many
    /// updates were found, or why it could not look.
    Checked {
        op: String,
        looked: usize,
        found: usize,
        error: Option<String>,
    },
    Lost {
        id: String,
    },
}

enum Failure {
    Unreachable(String),
    SignIn {
        why: String,
    },
    /// Another certificate: its SHA-256, when it could be read.
    Certificate(Option<String>),
}

/// Reads the certificate a hub shows now, for a person to trust it.
async fn learn(host: &str) -> Option<String> {
    let (expect, slot) = Expect::learn();
    let t = Target::Tls(http::authority(host, 443), expect);
    let _ = http::send(&t, &Call::get("/api/v2/health", 4096)).await;
    tls::seen(&slot)
}

/// Opens the hub: the SMHUB API 2.0, the sign-in its answer asks for, the
/// event connection and its subscriptions.
async fn connect(
    host: String,
    this_hub: bool,
    pin: Option<String>,
    token: Option<Token>,
) -> Result<(Ws, Value), Failure> {
    let t = target(&host, this_hub, pin.as_deref());
    let a = match http::send(&t, &Call::get("/api/v2/system", MAX_MESSAGE)).await {
        Ok(a) => a,
        Err(e) if tls::refused_certificate(&e) => return Err(Failure::Certificate(learn(&host).await)),
        Err(e) => return Err(Failure::Unreachable(e.to_string())),
    };
    let system = a
        .json()
        .filter(|v| a.ok() && model::is_system(v))
        .ok_or_else(|| Failure::Unreachable(format!("{host} answers, but not with the SMHUB API 2.0")))?;
    if system["auth"]["required"] != false && token.is_none() {
        return Err(Failure::SignIn {
            why: "it asks for sign-in".into(),
        });
    }
    let stream = http::open(&t)
        .await
        .map_err(|e| Failure::Unreachable(e.to_string()))?;
    let mut req = format!("ws://{}/ws/v2/events", t.authority())
        .into_client_request()
        .map_err(|e| Failure::Unreachable(e.to_string()))?;
    if let Some(tk) = &token {
        let v = HeaderValue::from_str(&format!("Bearer {}", tk.token))
            .map_err(|e| Failure::Unreachable(e.to_string()))?;
        req.headers_mut().insert("authorization", v);
    }
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE))
        .max_frame_size(Some(MAX_MESSAGE));
    let (mut ws, _) = match tokio::time::timeout(
        http::TOTAL,
        tokio_tungstenite::client_async_with_config(req, stream, Some(config)),
    )
    .await
    {
        Err(_) => return Err(Failure::Unreachable("the event connection did not open".into())),
        Ok(Err(tokio_tungstenite::tungstenite::Error::Http(r))) if r.status() == 401 || r.status() == 403 => {
            return Err(Failure::SignIn {
                why: "it refused its token".into(),
            });
        }
        Ok(Err(e)) => return Err(Failure::Unreachable(e.to_string())),
        Ok(Ok(w)) => w,
    };
    let names: Vec<&str> = model::RESOURCES
        .iter()
        .copied()
        .filter(|r| !(this_hub && *r == "metrics"))
        .collect();
    ws.send(Message::text(
        json!({"op": "sub", "resources": names}).to_string(),
    ))
    .await
    .map_err(|e| Failure::Unreachable(e.to_string()))?;
    Ok((ws, system))
}

/// What an update installs.
#[derive(Debug, Clone)]
struct Offer {
    version: String,
    /// The radio's mode for a radio's firmware.
    mode: Option<String>,
}

#[derive(Debug)]
struct Update {
    op: String,
    device: String,
    /// 0: the operating system; else the radio's index.
    radio: u8,
    offer: Offer,
    started: Option<Instant>,
    /// The hub's operation that runs it.
    hub_op: Option<String>,
    /// The operating system was installed: waiting for the hub back with it.
    rebooting: bool,
}

#[derive(Debug, Clone)]
enum Kind {
    Restart,
    /// A service's action, and the state it ends in.
    Service {
        want: &'static str,
    },
}

#[derive(Debug)]
struct Pending {
    op: String,
    kind: Kind,
    /// The part (an app's) and its service.
    part: String,
    service: String,
    deadline: Instant,
    sent_at: i64,
    taken: bool,
}

enum Done {
    Command {
        op: String,
        result: io::Result<Answer>,
    },
    Checked {
        op: String,
        offers: Vec<(String, Option<Offer>, Option<String>)>,
        error: Option<String>,
    },
    Install {
        op: String,
        result: io::Result<Answer>,
    },
}

pub struct Hub {
    id: String,
    mac: String,
    host: String,
    this_hub: bool,
    pin: Option<String>,
    token: Option<Token>,
    seen: HubSeen,
    notifier: Notifier,
    events: mpsc::Sender<FromHub>,
    res: HubResources,
    availability: Availability,
    main: Option<Device>,
    radios: Vec<Device>,
    firmware: BTreeMap<String, Firmware>,
    offers: BTreeMap<String, Offer>,
    status: Status,
    /// Its sign-in or certificate was refused: not tried again by itself.
    stuck: bool,
    failures: u32,
    since: Option<i64>,
    /// The last metrics heard, passed on on the minute.
    metrics: Option<Value>,
    metrics_at: Option<Instant>,
    pending: VecDeque<Pending>,
    updates: VecDeque<Update>,
    done_tx: mpsc::Sender<Done>,
    done_rx: Option<mpsc::Receiver<Done>>,
}

type BoxFuture<T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send>>;

async fn opt<T>(f: &mut Option<BoxFuture<T>>) -> T {
    match f {
        Some(f) => f.await,
        None => std::future::pending().await,
    }
}

async fn sleep_opt(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

async fn next_ws(ws: &mut Option<Ws>) -> Option<Result<Message, tokio_tungstenite::tungstenite::Error>> {
    match ws {
        Some(ws) => ws.next().await,
        None => std::future::pending().await,
    }
}

/// The next whole minute from now.
fn next_minute() -> Instant {
    let now = now_ms();
    let wait = METRICS_EVERY_MS - now.rem_euclid(METRICS_EVERY_MS);
    Instant::now() + Duration::from_millis(wait.max(1) as u64)
}

impl Hub {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        mac: String,
        host: String,
        this_hub: bool,
        pin: Option<String>,
        token: Option<Token>,
        seen: HubSeen,
        notifier: Notifier,
        events: mpsc::Sender<FromHub>,
    ) -> Hub {
        let (done_tx, done_rx) = mpsc::channel(MAX_PENDING + 4);
        Hub {
            id,
            mac,
            host,
            this_hub,
            pin,
            token,
            seen,
            notifier,
            events,
            res: HubResources::default(),
            availability: Availability::Unknown,
            main: None,
            radios: Vec::new(),
            firmware: BTreeMap::new(),
            offers: BTreeMap::new(),
            status: Status::Starting,
            stuck: false,
            failures: 0,
            since: None,
            metrics: None,
            metrics_at: None,
            pending: VecDeque::new(),
            updates: VecDeque::new(),
            done_tx,
            done_rx: Some(done_rx),
        }
    }

    fn name(&self) -> String {
        [&self.seen.hostname, &self.seen.product]
            .into_iter()
            .find(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| "The SMHUB".into())
    }

    fn target(&self) -> Target {
        target(&self.host, self.this_hub, self.pin.as_deref())
    }

    fn connecting(&self) -> BoxFuture<Result<(Ws, Value), Failure>> {
        Box::pin(connect(
            self.host.clone(),
            self.this_hub,
            self.pin.clone(),
            self.token.clone(),
        ))
    }

    /// Serves the hub until the module stops it.
    pub async fn run(mut self, mut rx: mpsc::Receiver<ToHub>) {
        let Some(mut done_rx) = self.done_rx.take() else {
            return;
        };
        self.describe();
        let mut ws: Option<Ws> = None;
        let mut connecting: Option<BoxFuture<Result<(Ws, Value), Failure>>> = Some(self.connecting());
        let mut retry_at: Option<Instant> = None;
        let mut ping_at: Option<Instant> = None;
        let mut pong_by: Option<Instant> = None;
        loop {
            let expire_at = self
                .pending
                .iter()
                .map(|p| p.deadline)
                .chain(
                    self.updates
                        .front()
                        .and_then(|u| u.started)
                        .map(|s| s + UPDATE_LIMIT),
                )
                .min();
            tokio::select! {
                r = opt(&mut connecting) => {
                    connecting = None;
                    match r {
                        Ok((w, system)) => {
                            self.failures = 0;
                            ws = Some(w);
                            ping_at = Some(Instant::now() + PING_AFTER);
                            self.res.set("system", system);
                            self.set_availability(Availability::Online);
                            self.set_status(Status::Watching);
                            self.changed("system");
                            tracing::info!("{} watched at {}", self.id, self.host);
                        }
                        Err(f) => retry_at = self.failed(f),
                    }
                }
                _ = sleep_opt(retry_at), if connecting.is_none() && ws.is_none() => {
                    retry_at = None;
                    connecting = Some(self.connecting());
                }
                msg = next_ws(&mut ws) => {
                    ping_at = Some(Instant::now() + PING_AFTER);
                    pong_by = None;
                    match msg {
                        Some(Ok(Message::Text(t))) => {
                            if self.message(t.as_str()) && let Some(w) = ws.as_mut() {
                                // The hub fell behind: every state once more.
                                let names: Vec<&str> = model::RESOURCES
                                    .iter()
                                    .copied()
                                    .filter(|r| !(self.this_hub && *r == "metrics"))
                                    .collect();
                                let _ = w.send(Message::text(json!({"op": "unsub", "resources": names}).to_string())).await;
                                let _ = w.send(Message::text(json!({"op": "sub", "resources": names}).to_string())).await;
                            }
                        }
                        Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                            ws = None;
                            ping_at = None;
                            retry_at = self.failed(Failure::Unreachable("the event connection closed".into()));
                        }
                        Some(Ok(_)) => {}
                    }
                }
                _ = sleep_opt(ping_at), if ws.is_some() => {
                    ping_at = None;
                    pong_by = Some(Instant::now() + PONG_WITHIN);
                    let ping = json!({"op": "ping"}).to_string();
                    if let Some(w) = ws.as_mut() && w.send(Message::text(ping)).await.is_err() {
                        ws = None;
                        pong_by = None;
                        retry_at = self.failed(Failure::Unreachable("the connection broke".into()));
                    }
                }
                _ = sleep_opt(pong_by), if ws.is_some() => {
                    pong_by = None;
                    ws = None;
                    retry_at = self.failed(Failure::Unreachable("no answer to a ping".into()));
                }
                _ = sleep_opt(self.metrics_at) => {
                    self.metrics_at = None;
                    self.report_metrics();
                }
                _ = sleep_opt(expire_at) => self.expire(),
                Some(d) = done_rx.recv() => self.done(d),
                m = rx.recv() => match m {
                    Some(ToHub::Command { params, reply }) => self.command(params, reply),
                    Some(ToHub::Check { op }) => self.check(op),
                    Some(ToHub::Install { params, reply }) => {
                        let _ = reply.send(self.install(&params));
                    }
                    Some(ToHub::Cancel { op, reply }) => {
                        let _ = reply.send(self.cancel(&op));
                    }
                    Some(ToHub::Host(h)) => {
                        if h != self.host {
                            self.host = h;
                            self.seen_changed();
                            if ws.is_none() {
                                retry_at = None;
                                connecting = Some(self.connecting());
                            }
                        }
                    }
                    Some(ToHub::Token(t)) => {
                        self.token = Some(t);
                        self.stuck = false;
                        if ws.is_none() {
                            retry_at = None;
                            connecting = Some(self.connecting());
                        }
                    }
                    Some(ToHub::Trust(pin)) => {
                        self.pin = Some(pin);
                        self.stuck = false;
                        if ws.is_none() {
                            retry_at = None;
                            connecting = Some(self.connecting());
                        }
                    }
                    Some(ToHub::Now) => {
                        if ws.is_none() && connecting.is_none() {
                            retry_at = None;
                            connecting = Some(self.connecting());
                        }
                    }
                    Some(ToHub::Stop) | None => {
                        if let Some(mut w) = ws.take() {
                            let _ = w.close(None).await;
                        }
                        return;
                    }
                },
            }
        }
    }

    fn set_status(&mut self, s: Status) {
        if self.status != s {
            self.status = s.clone();
            let _ = self.events.try_send(FromHub::Status {
                id: self.id.clone(),
                status: s,
            });
        }
    }

    fn set_availability(&mut self, a: Availability) {
        if self.availability == a {
            return;
        }
        self.availability = a;
        self.notifier.availability(&self.id, a);
        for r in &mut self.radios {
            r.availability = a;
            self.notifier.availability(&r.device, a);
        }
        if let Some(m) = self.main.as_mut() {
            m.availability = a;
        }
    }

    fn failed(&mut self, f: Failure) -> Option<Instant> {
        self.set_availability(Availability::Offline);
        self.metrics_at = None;
        match f {
            Failure::Unreachable(why) => {
                if self.failures == 0 {
                    tracing::warn!("{} at {}: {why}", self.id, self.host);
                }
                self.set_status(Status::NoAnswer(why));
            }
            Failure::SignIn { why } => {
                tracing::warn!("{} at {}: {why}", self.id, self.host);
                self.stuck = true;
                self.set_status(Status::SignIn(why));
            }
            Failure::Certificate(pin) => {
                tracing::warn!("{} at {} shows another certificate", self.id, self.host);
                self.stuck = true;
                self.set_status(Status::Certificate(pin));
            }
        }
        let pending: Vec<Pending> = self.pending.drain(..).collect();
        for p in pending {
            if matches!(p.kind, Kind::Restart) && p.taken {
                self.pending.push_back(p);
                continue;
            }
            self.notifier.operation(
                Operation::new(&p.op, OpState::Unknown).evidence("The hub went away before it answered."),
            );
        }
        if self.stuck {
            return None;
        }
        self.failures += 1;
        if self.failures == LOST_AFTER
            || (self.failures > LOST_AFTER && self.failures.is_multiple_of(LOST_AGAIN))
        {
            let _ = self.events.try_send(FromHub::Lost { id: self.id.clone() });
        }
        let i = (self.failures as usize)
            .saturating_sub(1)
            .min(BACKOFF_S.len() - 1);
        Some(Instant::now() + Duration::from_secs(BACKOFF_S[i]))
    }

    fn describe(&mut self) {
        let (main, radios) = model::describe(
            &self.id,
            &self.mac,
            &self.seen,
            self.this_hub,
            self.availability,
            &self.firmware,
        );
        if self.main.as_ref() != Some(&main) {
            self.notifier.device(main.clone());
            self.main = Some(main);
        }
        for old in &self.radios {
            if !radios.iter().any(|r| r.device == old.device) {
                self.notifier.removed(&old.device);
            }
        }
        for r in &radios {
            if !self.radios.contains(r) {
                self.notifier.device(r.clone());
            }
        }
        self.radios = radios;
    }

    fn seen_changed(&mut self) {
        let _ = self.events.try_send(FromHub::Seen {
            id: self.id.clone(),
            host: self.host.clone(),
            seen: Box::new(self.seen.clone()),
        });
    }

    /// A message on the event connection. Returns true when the hub asks to
    /// subscribe again.
    fn message(&mut self, text: &str) -> bool {
        let Ok(v) = serde_json::from_str::<Value>(text) else {
            return false;
        };
        match v["type"].as_str() {
            Some("state") => {
                if let Some(r) = v["resource"].as_str().filter(|r| model::RESOURCES.contains(r)) {
                    self.res.set(r, v["data"].clone());
                    self.changed(r);
                }
                false
            }
            Some("operation") => {
                self.operation(&v["data"]);
                false
            }
            Some("reload") => true,
            _ => false,
        }
    }

    fn reading(&self, device: &str, part: String, cap: &str, value: &str, data: Data) {
        self.notifier
            .reading(Reading::new(device, part, cap, value, data));
    }

    fn changed(&mut self, r: &str) {
        let seen = self.res.seen(&self.seen);
        if seen != self.seen {
            self.seen = seen;
            self.seen_changed();
        }
        self.describe();
        match r {
            "system" => {
                if let Some(up) = self.res.get("system")["uptime_s"].as_f64() {
                    let since = now_ms() - (up * 1000.0) as i64;
                    self.confirm_restart(since);
                }
                self.update_after_reconnect();
            }
            "metrics" => {
                let first = self.metrics.is_none();
                self.metrics = Some(self.res.get("metrics").clone());
                if first {
                    self.report_metrics();
                } else if self.metrics_at.is_none() {
                    self.metrics_at = Some(next_minute());
                }
            }
            "network" => {
                if let Some(m) = self.res.mac()
                    && m != self.mac
                {
                    tracing::warn!("{} at {} names another cable address ({m})", self.id, self.host);
                }
                for (part, cap, value, data) in model::network_values(self.res.get("network")) {
                    self.reading(&self.id, part, cap, value, data);
                }
            }
            "services" | "apps" => {
                for (part, cap, value, data) in model::program_values(&self.res, &self.seen) {
                    self.reading(&self.id, part, cap, value, data);
                }
                if r == "services" {
                    self.confirm_services();
                }
            }
            "radios" => {
                for (index, vals) in model::radio_values(self.res.get("radios")) {
                    let rid = model::radio_id(&self.id, index);
                    for (part, cap, value, data) in vals {
                        self.reading(&rid, part, cap, value, data);
                    }
                }
            }
            _ => {}
        }
    }

    /// The last metrics heard, as readings: one a minute.
    fn report_metrics(&mut self) {
        let Some(m) = self.metrics.clone() else {
            return;
        };
        for (part, cap, value, data) in model::metrics_values(&m) {
            self.reading(&self.id, part, cap, value, data);
        }
        if let Some(up) = m["uptime_s"].as_f64() {
            let candidate = now_ms() - (up * 1000.0) as i64;
            let since = match self.since {
                Some(s) if (candidate - s).abs() < SAME_START_MS => s,
                _ => candidate / 1000 * 1000,
            };
            self.since = Some(since);
            self.reading(
                &self.id,
                "main".into(),
                "uptime",
                "since",
                Data::Text(format_rfc3339(since)),
            );
        }
        if self.availability == Availability::Online {
            self.metrics_at = Some(next_minute());
        }
    }

    // ------------------------------------------------------------ commands

    fn command(&mut self, p: CommandParams, reply: Reply<()>) {
        let parts = if p.device == self.id {
            self.main.as_ref().map(|m| m.parts.clone())
        } else {
            self.radios
                .iter()
                .find(|r| r.device == p.device)
                .map(|r| r.parts.clone())
        };
        let Some(parts) = parts else {
            let _ = reply.send(Err(RpcError::new(
                code::UNKNOWN_DEVICE,
                format!("no device {}", p.device),
            )));
            return;
        };
        let checked = checks::check(&parts, &p).and_then(|()| {
            if self.availability != Availability::Online {
                Err(RpcError::new(code::NOT_READY, "the hub cannot be reached"))
            } else if self.pending.len() >= MAX_PENDING {
                Err(RpcError::new(code::BUSY, "the hub has too many commands waiting"))
            } else {
                Ok(())
            }
        });
        if let Err(e) = checked {
            let _ = reply.send(Err(e));
            return;
        }
        let deadline = Duration::from_millis(p.deadline_ms.min(600_000));
        let (kind, service, call) = if p.part == "main" {
            (
                Kind::Restart,
                String::new(),
                Call::send(Method::POST, "/api/v2/system/reboot", json!({}), 4096),
            )
        } else {
            let Some(app) = self
                .seen
                .apps
                .iter()
                .find(|a| model::part_id("app_", a) == p.part)
            else {
                let _ = reply.send(Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "this part cannot be started or stopped",
                )));
                return;
            };
            let service = self.res.service_of(app);
            let (action, want) = match p.command.as_str() {
                "stop" => ("stop", "stopped"),
                "start" => ("start", "running"),
                _ => ("restart", "running"),
            };
            let call = Call::send(
                Method::POST,
                format!("/api/v2/services/{service}/{action}"),
                json!({}),
                MAX_MESSAGE,
            )
            .total(deadline.min(SERVICE_ACTION));
            (Kind::Service { want }, service, call)
        };
        let _ = reply.send(Ok(()));
        self.pending.push_back(Pending {
            op: p.op.clone(),
            kind,
            part: p.part.clone(),
            service,
            deadline: Instant::now() + deadline,
            sent_at: now_ms(),
            taken: false,
        });
        let call = bearer(call, self.token.as_ref());
        let t = self.target();
        let tx = self.done_tx.clone();
        let op = p.op;
        tokio::spawn(async move {
            let result = http::send(&t, &call).await;
            let _ = tx.send(Done::Command { op, result }).await;
        });
    }

    fn refusal(a: &Answer) -> String {
        let v = a.json().unwrap_or_default();
        let message = v["error"]["message"].as_str().unwrap_or_default();
        match (a.status, v["error"]["code"].as_str()) {
            (401, _) => "The hub refused HomeSM's sign-in.".into(),
            (409, _) | (_, Some("busy")) => format!("The hub is busy: {message}"),
            (s, Some(c)) => format!("The hub refused it (HTTP {s}, {c}): {message}"),
            (s, None) => format!("The hub refused it (HTTP {s})."),
        }
    }

    fn command_done(&mut self, op: &str, result: io::Result<Answer>) {
        let Some(i) = self.pending.iter().position(|p| p.op == op) else {
            return;
        };
        match result {
            Ok(a) if a.ok() => {
                let Some(p) = self.pending.get_mut(i) else {
                    return;
                };
                p.taken = true;
                if let Kind::Service { want } = p.kind
                    && let Some(state) = a
                        .json()
                        .and_then(|v| v["state"].as_str().and_then(model::program_state))
                    && state == want
                {
                    let part = p.part.clone();
                    self.pending.remove(i);
                    self.notifier.operation(
                        Operation::new(op, OpState::Confirmed)
                            .evidence(format!("The hub reported it {state}.")),
                    );
                    self.reading(&self.id, part, "program", "state", Data::Text(state.into()));
                }
            }
            Ok(a) => {
                self.pending.remove(i);
                self.notifier
                    .operation(Operation::new(op, OpState::Failed).error(Self::refusal(&a)));
            }
            Err(e) => {
                self.pending.remove(i);
                self.notifier.operation(
                    Operation::new(op, OpState::Failed).error(format!("The hub did not answer ({e}).")),
                );
            }
        }
    }

    /// A service action the hub took ends when `services` shows its state.
    fn confirm_services(&mut self) {
        let services = self.res.get("services")["services"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let mut keep = VecDeque::new();
        for p in self.pending.drain(..) {
            let state = services
                .iter()
                .find(|s| s["name"] == p.service.as_str())
                .and_then(|s| s["state"].as_str())
                .and_then(model::program_state);
            match (&p.kind, state) {
                (Kind::Service { want }, Some(s)) if p.taken && s == *want => {
                    self.notifier.operation(
                        Operation::new(&p.op, OpState::Confirmed)
                            .evidence(format!("The hub reported it {s}.")),
                    );
                }
                (Kind::Service { .. }, Some("failed")) if p.taken => {
                    self.notifier.operation(
                        Operation::new(&p.op, OpState::Failed).error("The program failed as it started."),
                    );
                }
                _ => keep.push_back(p),
            }
        }
        self.pending = keep;
    }

    fn confirm_restart(&mut self, since: i64) {
        let name = self.name();
        let mut keep = VecDeque::new();
        for p in self.pending.drain(..) {
            if matches!(p.kind, Kind::Restart) && p.taken && since >= p.sent_at - 2000 {
                self.notifier.operation(
                    Operation::new(&p.op, OpState::Confirmed).evidence(format!("{name} started again.")),
                );
            } else {
                keep.push_back(p);
            }
        }
        self.pending = keep;
    }

    fn expire(&mut self) {
        let now = Instant::now();
        while let Some(i) = self.pending.iter().position(|p| p.deadline <= now) {
            if let Some(p) = self.pending.remove(i) {
                let text = if p.taken {
                    "The hub took it but did not show the new state before the deadline."
                } else {
                    "The hub did not answer before the deadline."
                };
                self.notifier
                    .operation(Operation::new(&p.op, OpState::Unknown).evidence(text));
            }
        }
        if self
            .updates
            .front()
            .and_then(|u| u.started)
            .is_some_and(|s| s + UPDATE_LIMIT <= now)
        {
            self.update_end(false, Some("The update did not end within an hour.".into()));
        }
    }

    fn done(&mut self, d: Done) {
        match d {
            Done::Command { op, result } => self.command_done(&op, result),
            Done::Checked { op, offers, error } => self.checked(op, offers, error),
            Done::Install { op, result } => self.install_done(&op, result),
        }
    }

    // ------------------------------------------------------------ firmware

    /// Asks the hub for its updates: the operating system's, each radio's.
    fn check(&mut self, op: String) {
        if self.availability != Availability::Online {
            let _ = self.events.try_send(FromHub::Checked {
                op,
                looked: 0,
                found: 0,
                error: None,
            });
            return;
        }
        let t = self.target();
        let token = self.token.clone();
        let id = self.id.clone();
        let radios: Vec<RadioFacts> = self
            .seen
            .radios
            .iter()
            .map(|r| {
                (
                    r.index,
                    r.mode.clone(),
                    r.version.clone(),
                    self.res.radio_user(r.index),
                )
            })
            .collect();
        let tx = self.done_tx.clone();
        tokio::spawn(async move {
            let call = bearer(
                Call::send(Method::POST, "/api/v2/updates/check", json!({}), MAX_MESSAGE),
                token.as_ref(),
            )
            .total(Duration::from_secs(30));
            let answer = http::send(&t, &call).await;
            let (updates, error) = match answer {
                Ok(a) if a.ok() => (a.json().unwrap_or_default(), None),
                Ok(a) => (Value::Null, Some(Self::refusal(&a))),
                Err(e) => (Value::Null, Some(e.to_string())),
            };
            let mut offers = Vec::new();
            if error.is_none() {
                offers.push((id.clone(), os_offer(&updates["os"]), os_notes(&updates["os"])));
            }
            let dev = updates["os"]["channel"] == "dev";
            for (index, mode, version, user) in radios {
                let rid = model::radio_id(&id, index);
                let (Some(mode), Some(version)) = (mode, version) else {
                    offers.push((rid, None, None));
                    continue;
                };
                // The hub stops the program that holds a radio while it flashes it:
                // a radio HomeSM itself holds is flashed on the hub's own page.
                if user.as_deref() == Some(HOMESM_SERVICE) {
                    offers.push((rid, None, None));
                    continue;
                }
                let call = bearer(
                    Call::get(
                        format!("/api/v2/radios/{index}/firmware?mode={mode}"),
                        MAX_MESSAGE,
                    ),
                    token.as_ref(),
                )
                .total(Duration::from_secs(20));
                let list = match http::send(&t, &call).await {
                    Ok(a) if a.ok() => a.json().unwrap_or_default(),
                    _ => continue,
                };
                let best = list.as_array().into_iter().flatten().find(|f| {
                    let v = f["version"].as_str().unwrap_or_default();
                    model::newer(v, &version) && (dev || f["dev"] != true)
                });
                let offer = best.and_then(|f| {
                    Some(Offer {
                        version: f["version"].as_str()?.to_owned(),
                        mode: Some(mode.clone()),
                    })
                });
                let notes = best.and_then(|f| f["notes"].as_str()).map(updates::plain_text);
                offers.push((rid, offer, notes));
            }
            let _ = tx.send(Done::Checked { op, offers, error }).await;
        });
    }

    fn checked(
        &mut self,
        op: String,
        offers: Vec<(String, Option<Offer>, Option<String>)>,
        error: Option<String>,
    ) {
        let at = now_ms();
        let looked = offers.len();
        let mut found = 0;
        for (device, offer, notes) in offers {
            let fw = self.firmware.entry(device.clone()).or_default();
            fw.checked_at = Some(at);
            fw.update = offer.as_ref().map(|o| {
                FirmwareUpdate::new(o.version.clone())
                    .notes(notes.clone().filter(|n| !n.is_empty()))
                    .keep_powered(true)
            });
            match offer {
                Some(o) => {
                    found += 1;
                    self.offers.insert(device, o);
                }
                None => {
                    self.offers.remove(&device);
                }
            }
        }
        self.describe();
        let _ = self.events.try_send(FromHub::Checked {
            op,
            looked,
            found,
            error: error.filter(|_| looked == 0),
        });
    }

    fn install(&mut self, p: &OperationStartParams) -> Result<(), RpcError> {
        let device = p
            .device
            .clone()
            .ok_or_else(|| RpcError::new(code::INVALID_ARGUMENTS, "a firmware update names its device"))?;
        let radio = if device == self.id {
            0
        } else {
            device
                .strip_prefix(&format!("{}_r", self.id))
                .and_then(|n| n.parse::<u8>().ok())
                .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no device {device}")))?
        };
        let offer = self
            .offers
            .get(&device)
            .filter(|o| Some(o.version.as_str()) == p.firmware_version())
            .cloned()
            .ok_or_else(|| {
                RpcError::new(
                    code::INVALID_ARGUMENTS,
                    "no update of that version is offered; look for updates again",
                )
            })?;
        if self.updates.iter().any(|u| u.device == device) {
            return Err(RpcError::new(code::BUSY, "the device is being updated already"));
        }
        if self.availability != Availability::Online {
            return Err(RpcError::new(code::NOT_READY, "the hub cannot be reached"));
        }
        if self.updates.len() >= MAX_PENDING {
            return Err(RpcError::new(code::LIMIT, "too many updates wait for this hub"));
        }
        self.firmware.entry(device.clone()).or_default().updating =
            Some(FirmwareUpdating::new(p.op.clone(), offer.version.clone()));
        self.updates.push_back(Update {
            op: p.op.clone(),
            device,
            radio,
            offer,
            started: None,
            hub_op: None,
            rebooting: false,
        });
        self.describe();
        if self.updates.len() == 1 {
            self.start_update();
        } else {
            self.notifier.operation(
                Operation::new(&p.op, OpState::Queued)
                    .evidence("Waiting for the update that runs on this hub to end."),
            );
        }
        Ok(())
    }

    fn start_update(&mut self) {
        let Some(u) = self.updates.front_mut() else {
            return;
        };
        u.started = Some(Instant::now());
        let call = if u.radio == 0 {
            Call::send(
                Method::POST,
                "/api/v2/updates/os/install",
                json!({"version": u.offer.version}),
                MAX_MESSAGE,
            )
        } else {
            Call::send(
                Method::POST,
                format!("/api/v2/radios/{}/flash", u.radio),
                json!({"mode": u.offer.mode, "version": u.offer.version}),
                MAX_MESSAGE,
            )
        };
        let op = u.op.clone();
        self.notifier.operation(
            Operation::new(&op, OpState::Running)
                .progress(0.0)
                .evidence(format!("The hub installs {}.", u.offer.version)),
        );
        let call = bearer(call, self.token.as_ref());
        let t = self.target();
        let tx = self.done_tx.clone();
        tokio::spawn(async move {
            let result = http::send(&t, &call).await;
            let _ = tx.send(Done::Install { op, result }).await;
        });
    }

    fn install_done(&mut self, op: &str, result: io::Result<Answer>) {
        if self.updates.front().is_none_or(|u| u.op != op) {
            return;
        }
        match result {
            Ok(a) if a.ok() => {
                let hub_op = a.json().and_then(|v| v["id"].as_str().map(str::to_owned));
                if let Some(u) = self.updates.front_mut() {
                    u.hub_op = hub_op;
                }
            }
            Ok(a) => self.update_end(false, Some(Self::refusal(&a))),
            Err(e) => self.update_end(false, Some(format!("The hub did not answer ({e})."))),
        }
    }

    /// An operation the hub pushed: the progress of the update that runs.
    fn operation(&mut self, o: &Value) {
        let Some(u) = self.updates.front() else {
            return;
        };
        if u.hub_op.is_none() || o["id"].as_str() != u.hub_op.as_deref() {
            return;
        }
        match o["state"].as_str() {
            Some("running") => {
                let pct = o["progress"].as_f64().unwrap_or(0.0).clamp(0.0, 100.0).floor();
                let step = o["step"].as_str().unwrap_or("installing");
                self.notifier.operation(
                    Operation::new(&u.op, OpState::Running)
                        .progress(pct)
                        .evidence(format!("The hub is {}.", step.replace('_', " "))),
                );
            }
            Some("succeeded") if u.radio == 0 => {
                let reboot = o["reboot_needed"] != false;
                if let Some(u) = self.updates.front_mut() {
                    u.rebooting = true;
                }
                if reboot {
                    let call = bearer(
                        Call::send(Method::POST, "/api/v2/system/reboot", json!({}), 4096),
                        self.token.as_ref(),
                    );
                    let t = self.target();
                    tokio::spawn(async move {
                        let _ = http::send(&t, &call).await;
                    });
                }
                let op = self.updates.front().map(|u| u.op.clone()).unwrap_or_default();
                self.notifier.operation(
                    Operation::new(&op, OpState::Running)
                        .progress(100.0)
                        .evidence("Installed; the hub restarts with it."),
                );
            }
            Some("succeeded") => self.update_end(true, None),
            Some("failed") => {
                let e = o["error"]
                    .as_str()
                    .unwrap_or("the hub did not take it")
                    .to_owned();
                self.update_end(false, Some(format!("The update failed: {e}.")));
            }
            _ => {}
        }
    }

    /// The hub is back: an operating system update ends when it runs it.
    fn update_after_reconnect(&mut self) {
        let Some(u) = self.updates.front() else {
            return;
        };
        if u.radio == 0 && u.rebooting && self.seen.os_version == u.offer.version {
            self.update_end(true, None);
        }
    }

    fn update_end(&mut self, ok: bool, error: Option<String>) {
        let Some(u) = self.updates.pop_front() else {
            return;
        };
        let fw = self.firmware.entry(u.device.clone()).or_default();
        fw.updating = None;
        if ok {
            fw.update = None;
            self.offers.remove(&u.device);
            self.notifier.operation(
                Operation::new(&u.op, OpState::Done).evidence(format!("It runs {} now.", u.offer.version)),
            );
        } else {
            self.notifier.operation(
                Operation::new(&u.op, OpState::Failed)
                    .error(error.unwrap_or_else(|| "The update failed.".into())),
            );
        }
        self.describe();
        if !self.updates.is_empty() {
            self.start_update();
        }
    }

    fn cancel(&mut self, op: &str) -> Result<(), RpcError> {
        let Some(i) = self.updates.iter().position(|u| u.op == op) else {
            return Ok(());
        };
        if i == 0 {
            return Err(RpcError::new(
                code::BUSY,
                "the hub installs this update already; it cannot be stopped",
            ));
        }
        if let Some(u) = self.updates.remove(i) {
            if let Some(fw) = self.firmware.get_mut(&u.device) {
                fw.updating = None;
            }
            self.notifier.operation(Operation::new(&u.op, OpState::Cancelled));
            self.describe();
        }
        Ok(())
    }
}

/// The operating system's update: the first newer release of the hub's channel.
fn os_offer(os: &Value) -> Option<Offer> {
    let channel = os["channel"].as_str().unwrap_or("stable");
    os["releases"]
        .as_array()?
        .iter()
        .find(|r| r["newer"] == true && (channel == "dev" || r["channel"] == "stable"))
        .and_then(|r| {
            Some(Offer {
                version: r["version"].as_str()?.to_owned(),
                mode: None,
            })
        })
}

/// Its changelog (Markdown) as plain text.
fn os_notes(os: &Value) -> Option<String> {
    let v = os_offer(os)?.version;
    let r = os["releases"]
        .as_array()?
        .iter()
        .find(|r| r["version"] == v.as_str())?;
    let md = r["changelog"].as_str()?;
    let text: String = md.chars().filter(|c| !matches!(c, '*' | '#' | '`')).collect();
    Some(updates::plain_text(&text))
}

/// For the test against a real hub: its event connection for a while, then
/// closed; what it said, read as the module reads it.
#[cfg(test)]
pub async fn watch_for(host: &str, pin: Option<String>, d: Duration) -> Vec<String> {
    let Ok((mut ws, _)) = connect(host.to_owned(), false, pin, None).await else {
        return vec!["the event connection did not open".into()];
    };
    let mut res = HubResources::default();
    let mut out = Vec::new();
    let _ = tokio::time::timeout(d, async {
        while let Some(Ok(Message::Text(m))) = ws.next().await {
            let v: Value = serde_json::from_str(m.as_str()).unwrap_or_default();
            if let Some(r) = v["resource"].as_str() {
                res.set(r, v["data"].clone());
                out.push(format!("state {r}"));
            }
        }
    })
    .await;
    let _ = ws.close(None).await;
    let seen = res.seen(&HubSeen::default());
    out.push(format!("mac {:?} seen {seen:?}", res.mac()));
    out.push(format!("metrics {:?}", model::metrics_values(res.get("metrics"))));
    out.push(format!("network {:?}", model::network_values(res.get("network"))));
    out.push(format!("programs {:?}", model::program_values(&res, &seen)));
    out.push(format!("radios {:?}", model::radio_values(res.get("radios"))));
    out.push(format!("os offer {:?}", os_offer(&res.get("updates")["os"])));
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn the_os_update_is_the_first_newer_release_of_its_channel() {
        let os = json!({"current": "1.0.2", "channel": "stable", "releases": [
            {"version": "1.1.0.dev1", "channel": "dev", "newer": true, "changelog": "dev"},
            {"version": "1.0.3", "channel": "stable", "newer": true, "changelog": "### Fixes\n* **Wi-Fi** works"},
            {"version": "1.0.2", "channel": "stable", "newer": false}
        ]});
        assert_eq!(os_offer(&os).unwrap().version, "1.0.3");
        assert_eq!(os_notes(&os).unwrap(), "Fixes Wi-Fi works");
        let mut dev = os.clone();
        dev["channel"] = json!("dev");
        assert_eq!(os_offer(&dev).unwrap().version, "1.1.0.dev1");
        let path = format!("{}/tests/fixtures/smhub/updates.json", env!("CARGO_MANIFEST_DIR"));
        let recorded: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert!(os_offer(&recorded["os"]).is_none(), "the hub runs the newest");
    }

    #[test]
    fn targets() {
        assert!(matches!(target("127.0.0.1", true, None), Target::Plain(a) if a == "127.0.0.1:8000"));
        assert!(
            matches!(target("192.168.1.72", false, Some("ab")), Target::Tls(a, Expect::Pin(p)) if a == "192.168.1.72:443" && p == "ab")
        );
    }
}
