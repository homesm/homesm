//! One SLZB device: its WebSocket on SLZB-OS's API v3, which pushes every
//! change of the resources the module subscribes to; its commands and
//! firmware updates, sent over HTTP and confirmed by what the device
//! answers or pushes; and connecting again with growing pauses when it goes
//! away (`docs/modules/smlight.md`, "How it talks to a device").

pub mod model;
pub mod sign;

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_base::time::{format_rfc3339, now_ms};
use homesm_base::{Data, Quality};
use homesm_modkit::{Notifier, Reply};
use homesm_protocol::{
    Availability, CommandParams, Device, Firmware, FirmwareRequired, FirmwareUpdate, FirmwareUpdating,
    OpState, Operation, OperationStartParams, Reading, RpcError, code,
};
use hyper::Method;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::checks;
use crate::http::{self, Answer, Call, Target};
use crate::updates::{self, Offer};
use model::{Resources, Seen};
use sign::{Key, Legacy, Refused};

/// The largest message read from a device, on its WebSocket or as an answer.
pub const MAX_MESSAGE: usize = 64 * 1024;
/// Commands and updates waiting for one device, at most.
pub const MAX_PENDING: usize = 16;
/// A ping when nothing came for this long, and how long its pong may take:
/// SLZB-OS sends no WebSocket pings of its own.
const PING_AFTER: Duration = Duration::from_secs(60);
const PONG_WITHIN: Duration = Duration::from_secs(15);
/// How long the device has to say hello on a new WebSocket.
const HELLO_WITHIN: Duration = Duration::from_secs(3);
/// Pauses before connecting again, growing with each failure.
pub const BACKOFF_S: [u64; 6] = [1, 2, 5, 10, 30, 60];
/// A search for the device's address after this many failures in a row,
/// and again after every this many more.
pub const LOST_AFTER: u32 = 3;
pub const LOST_AGAIN: u32 = 20;
/// The longest an update may take before it is given up as failed.
const UPDATE_LIMIT: Duration = Duration::from_secs(20 * 60);
/// A running time that moved by less than this is the same start.
const SAME_START_MS: i64 = 10_000;
/// Operation progress at most once a second.
const PROGRESS_EVERY: Duration = Duration::from_secs(1);

pub type Ws = WebSocketStream<http::Stream>;

/// What the module asks of a device's task.
#[derive(Debug)]
pub enum ToSlzb {
    Command {
        params: CommandParams,
        reply: Reply<()>,
    },
    /// The outcome of a firmware check: an offer per device id (the device
    /// and its radios), or none.
    Checked {
        at: i64,
        offers: Vec<(String, Option<Offer>)>,
    },
    Install {
        params: OperationStartParams,
        reply: Reply<()>,
    },
    Cancel {
        op: String,
        reply: Reply<()>,
    },
    /// The device answers at another address now.
    Host(String),
    /// A sign-in a person gave in the `reconnect` conversation.
    Key {
        key: Key,
        cookie: Option<String>,
    },
    /// Try to connect now (the `reconnect` conversation).
    Now,
    /// Sign out and stop: the device is removed.
    Remove(oneshot::Sender<()>),
    Stop,
}

/// What a firmware check needs to know of a device.
#[derive(Debug, Clone, PartialEq)]
pub struct Facts {
    pub s3: bool,
    pub ultima: bool,
    pub dev_type: i64,
    pub hw_rev: i64,
    /// `updates.channel`: release, dev or any.
    pub channel: String,
    pub fw: String,
    /// Each radio's number (1 to 3), mode and firmware.
    pub radios: Vec<(u8, String, Option<u64>)>,
}

/// How the module watches a device, for the health.
#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Starting,
    Watching,
    /// Its two sessions are taken: read once, then tried again.
    SessionsTaken,
    NoAnswer(String),
    /// Its sign-in is missing or refused: the `reconnect` conversation asks.
    SignIn(String),
    TooOld(Option<String>),
    /// An SMHUB shows another certificate than the pinned one: its SHA-256.
    Certificate(Option<String>),
}

/// What a device's task tells the module.
#[derive(Debug)]
pub enum FromSlzb {
    /// What the device is changed, or its address: keep it.
    Seen {
        id: String,
        host: String,
        seen: Seen,
    },
    /// What a firmware check needs; `None` while it cannot be used.
    Facts {
        id: String,
        facts: Option<Facts>,
    },
    Status {
        id: String,
        status: Status,
    },
    /// It could not be reached several times in a row.
    Lost {
        id: String,
    },
}

/// A connection that works.
struct Connected {
    ws: Option<Ws>,
    res: Resources,
    cookie: Option<String>,
    subscribed: Vec<&'static str>,
}

/// Why connecting did not work.
enum Failure {
    Unreachable(String),
    TooOld(Legacy),
    /// Missing or refused; `retry`: try again by itself (the device locked
    /// the address for a minute).
    SignIn {
        why: String,
        refused: bool,
    },
    /// The session ended: sign in again at once.
    Session,
}

fn target(host: &str) -> Target {
    Target::Plain(http::authority(host, 80))
}

fn with_cookie(call: Call, cookie: Option<&str>) -> Call {
    match cookie {
        Some(c) => call.header("cookie", format!("{}={c}", sign::COOKIE)),
        None => call,
    }
}

/// Reads resources; a resource the device has not (404) is left out.
async fn read(
    t: &Target,
    cookie: Option<&str>,
    names: &[&'static str],
) -> Result<Vec<(&'static str, Value)>, Failure> {
    let mut out = Vec::new();
    for name in names {
        let call = with_cookie(Call::get(format!("/api/v3/{name}"), MAX_MESSAGE), cookie);
        let a = http::send(t, &call)
            .await
            .map_err(|e| Failure::Unreachable(e.to_string()))?;
        match a.status {
            200 => {
                if let Some(v) = a.json() {
                    out.push((*name, v));
                }
            }
            401 => return Err(Failure::Session),
            404 => {}
            s if *name == "system" => {
                return Err(Failure::Unreachable(format!("/api/v3/system answered HTTP {s}")));
            }
            _ => {}
        }
    }
    Ok(out)
}

async fn open_ws(t: &Target, cookie: Option<&str>) -> io::Result<(Ws, bool)> {
    let stream = http::open(t).await?;
    let mut req = format!("ws://{}/api/v3/ws", t.authority())
        .into_client_request()
        .map_err(io::Error::other)?;
    if let Some(c) = cookie {
        let v = HeaderValue::from_str(&format!("{}={c}", sign::COOKIE)).map_err(io::Error::other)?;
        req.headers_mut().insert("cookie", v);
    }
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE))
        .max_frame_size(Some(MAX_MESSAGE));
    let (mut ws, _) = tokio::time::timeout(
        http::TOTAL,
        tokio_tungstenite::client_async_with_config(req, stream, Some(config)),
    )
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "the WebSocket did not open"))?
    .map_err(io::Error::other)?;
    // The first message: hello, or why the device closes.
    let first = tokio::time::timeout(HELLO_WITHIN, ws.next())
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "the device said no hello"))?;
    let text = match first {
        Some(Ok(Message::Text(t))) => t.to_string(),
        _ => return Err(io::Error::other("the WebSocket closed at once")),
    };
    let v: Value = serde_json::from_str(&text).unwrap_or_default();
    match (v["t"].as_str(), v["code"].as_str()) {
        (Some("hello"), _) => Ok((ws, true)),
        (Some("error"), Some("too_many_sessions")) => {
            let _ = ws.close(None).await;
            Ok((ws, false))
        }
        (Some("error"), Some("auth_required")) => {
            Err(io::Error::new(io::ErrorKind::PermissionDenied, "auth_required"))
        }
        (_, code) => Err(io::Error::other(format!(
            "the device refused the WebSocket ({})",
            code.unwrap_or("no reason")
        ))),
    }
}

async fn subscribe(ws: &mut Ws, names: &[&'static str]) -> io::Result<()> {
    let m = json!({ "op": "sub", "r": names }).to_string();
    ws.send(Message::text(m)).await.map_err(io::Error::other)
}

/// Opens the device: API v3, the sign-in, the WebSocket, its
/// subscriptions and one read of each resource. With `ws_only` (its
/// sessions were taken) it only tries the WebSocket again, and reads
/// nothing unless it opens.
async fn connect(
    host: String,
    mac: String,
    key: Option<Key>,
    mut cookie: Option<String>,
    refused: bool,
    ws_only: bool,
) -> Result<Connected, Failure> {
    let t = target(&host);
    if !ws_only {
        match sign::health(&t).await {
            Err(e) => return Err(Failure::Unreachable(e.to_string())),
            Ok(sign::Health::Not) => {
                return Err(match sign::legacy(&t).await {
                    Some(l) => Failure::TooOld(l),
                    None => Failure::Unreachable(format!("{host} answers, but not as an SLZB device")),
                });
            }
            Ok(sign::Health::V3(_)) => {}
        }
        let a = sign::auth(&t, cookie.as_deref())
            .await
            .map_err(|e| Failure::Unreachable(e.to_string()))?;
        if a.enabled && !a.signed_in {
            if refused {
                return Err(Failure::SignIn {
                    why: "it refused its sign-in".into(),
                    refused: true,
                });
            }
            let Some(k) = &key else {
                return Err(Failure::SignIn {
                    why: "it asks for its password".into(),
                    refused: true,
                });
            };
            match sign::login(&t, k).await {
                Ok(c) => cookie = Some(c),
                Err(Refused::Wrong) => {
                    return Err(Failure::SignIn {
                        why: "it refused its sign-in".into(),
                        refused: true,
                    });
                }
                Err(Refused::Locked) => {
                    return Err(Failure::SignIn {
                        why: Refused::Locked.words(),
                        refused: false,
                    });
                }
                Err(Refused::Failed(e)) => return Err(Failure::Unreachable(e)),
            }
        } else if !a.enabled {
            cookie = None;
        }
    }
    let (ws, open) = match open_ws(&t, cookie.as_deref()).await {
        Ok((ws, open)) => (ws, open),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return Err(Failure::Session),
        Err(e) => return Err(Failure::Unreachable(e.to_string())),
    };
    if !open && ws_only {
        return Ok(Connected {
            ws: None,
            res: Resources::default(),
            cookie,
            subscribed: Vec::new(),
        });
    }
    let mut ws = open.then_some(ws);
    let mut subscribed: Vec<&'static str> = model::ALWAYS.to_vec();
    if let Some(w) = ws.as_mut()
        && subscribe(w, &subscribed).await.is_err()
    {
        ws = None;
    }
    let mut res = Resources::default();
    for (name, v) in read(&t, cookie.as_deref(), &model::ALWAYS).await? {
        res.set(name, v);
    }
    let extra = res.extra();
    if !extra.is_empty() {
        for (name, v) in read(&t, cookie.as_deref(), &extra).await? {
            res.set(name, v);
        }
        if let Some(w) = ws.as_mut()
            && subscribe(w, &extra).await.is_err()
        {
            ws = None;
        }
        subscribed.extend(extra);
    }
    if let Some(m) = res.chip_mac()
        && m != mac
    {
        return Err(Failure::Unreachable(format!(
            "another SLZB device ({}) answers at {host}",
            model::colons(&m)
        )));
    }
    if ws.is_some() {
        // The device looks the internet up when asked; the result is pushed.
        let call = with_cookie(
            Call::send(Method::POST, "/api/v3/internet/check", json!({}), 4096),
            cookie.as_deref(),
        );
        let _ = http::send(&t, &call).await;
    }
    Ok(Connected {
        ws,
        res,
        cookie,
        subscribed,
    })
}

/// What a command does once accepted.
#[derive(Debug, Clone)]
enum Kind {
    Restart,
    Leds { part: String, on: bool },
    RadioRestart(u8),
}

/// The outcome of a request the task sent beside its loop.
enum Done {
    Command {
        op: String,
        kind: Kind,
        result: io::Result<Answer>,
    },
    Resync(Result<Vec<(&'static str, Value)>, String>),
    Install {
        op: String,
        result: io::Result<Answer>,
    },
}

#[derive(Debug)]
struct Pending {
    op: String,
    kind: Kind,
    deadline: Instant,
    /// For a restart: when it was sent, and whether the device took it.
    sent_at: i64,
    taken: bool,
}

/// A firmware update of the device or one of its radios.
#[derive(Debug)]
struct Update {
    op: String,
    /// The device id (the device's or a radio's).
    device: String,
    /// 0: SLZB-OS; 1 to 3: a radio.
    radio: u8,
    offer: Offer,
    started: Option<Instant>,
    /// The device took it (it answered the request).
    taken: bool,
    last_percent: Option<u64>,
    last_report: Option<Instant>,
}

pub struct Slzb {
    id: String,
    mac: String,
    host: String,
    key: Option<Key>,
    cookie: Option<String>,
    refused: bool,
    seen: Seen,
    notifier: Notifier,
    events: mpsc::Sender<FromSlzb>,
    res: Resources,
    subscribed: Vec<&'static str>,
    availability: Availability,
    main: Option<Device>,
    radios: Vec<Device>,
    firmware: BTreeMap<String, Firmware>,
    offers: BTreeMap<String, Offer>,
    required: Option<FirmwareRequired>,
    status: Status,
    failures: u32,
    sessions_taken: bool,
    since: Option<i64>,
    /// When the device's `system.uptimeMs` was last read or pushed.
    uptime_at: i64,
    /// The internet's state was reported: a look-up keeps it.
    internet_known: bool,
    pending: VecDeque<Pending>,
    /// The first runs, the others wait; at most [`MAX_PENDING`].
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

impl Slzb {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        mac: String,
        host: String,
        seen: Seen,
        key: Option<Key>,
        cookie: Option<String>,
        notifier: Notifier,
        events: mpsc::Sender<FromSlzb>,
    ) -> Slzb {
        let (done_tx, done_rx) = mpsc::channel(MAX_PENDING + 4);
        Slzb {
            id,
            mac,
            host,
            key,
            cookie,
            refused: false,
            seen,
            notifier,
            events,
            res: Resources::default(),
            subscribed: Vec::new(),
            availability: Availability::Unknown,
            main: None,
            radios: Vec::new(),
            firmware: BTreeMap::new(),
            offers: BTreeMap::new(),
            required: None,
            status: Status::Starting,
            failures: 0,
            sessions_taken: false,
            since: None,
            uptime_at: 0,
            internet_known: false,
            pending: VecDeque::new(),
            updates: VecDeque::new(),
            done_tx,
            done_rx: Some(done_rx),
        }
    }

    fn name(&self) -> String {
        if !self.seen.name.is_empty() {
            self.seen.name.clone()
        } else if !self.seen.model.is_empty() {
            self.seen.model.clone()
        } else {
            "The SLZB device".into()
        }
    }

    fn connecting(&self, ws_only: bool) -> BoxFuture<Result<Connected, Failure>> {
        Box::pin(connect(
            self.host.clone(),
            self.mac.clone(),
            self.key.clone(),
            self.cookie.clone(),
            self.refused,
            ws_only,
        ))
    }

    /// Serves the device until the module stops it.
    pub async fn run(mut self, mut rx: mpsc::Receiver<ToSlzb>) {
        let Some(mut done_rx) = self.done_rx.take() else {
            return;
        };
        self.describe();
        let mut ws: Option<Ws> = None;
        let mut connecting: Option<BoxFuture<Result<Connected, Failure>>> = Some(self.connecting(false));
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
                        Ok(c) => {
                            let watching = c.ws.is_some();
                            let read = !c.res.get("system").is_null();
                            self.cookie = c.cookie;
                            if read {
                                self.connected(c.res, c.subscribed, watching);
                            }
                            if watching {
                                self.failures = 0;
                                self.sessions_taken = false;
                                ws = c.ws;
                                ping_at = Some(Instant::now() + PING_AFTER);
                                tracing::info!("{} watched at {}", self.id, self.host);
                            } else {
                                self.sessions_taken = true;
                                retry_at = Some(self.backoff(false));
                            }
                        }
                        Err(f) => retry_at = self.failed(f),
                    }
                }
                _ = sleep_opt(retry_at), if connecting.is_none() && ws.is_none() => {
                    retry_at = None;
                    connecting = Some(self.connecting(self.sessions_taken));
                }
                msg = next_ws(&mut ws) => {
                    ping_at = Some(Instant::now() + PING_AFTER);
                    pong_by = None;
                    match msg {
                        Some(Ok(Message::Text(t))) => {
                            if self.message(t.as_str()) && let Some(w) = ws.as_mut() {
                                // A radio now runs the device's own network: follow it too.
                                let extra: Vec<&'static str> = self
                                    .res
                                    .extra()
                                    .into_iter()
                                    .filter(|n| !self.subscribed.contains(n))
                                    .collect();
                                if !extra.is_empty() {
                                    let _ = subscribe(w, &extra).await;
                                    self.subscribed.extend(extra);
                                    self.resync();
                                }
                            }
                        }
                        Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                            ws = None;
                            ping_at = None;
                            retry_at = self.failed(Failure::Unreachable("the connection closed".into()));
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
                _ = sleep_opt(expire_at) => self.expire(),
                Some(d) = done_rx.recv() => self.done(d),
                m = rx.recv() => match m {
                    Some(ToSlzb::Command { params, reply }) => self.command(params, reply),
                    Some(ToSlzb::Checked { at, offers }) => self.checked(at, offers),
                    Some(ToSlzb::Install { params, reply }) => {
                        let _ = reply.send(self.install(&params));
                    }
                    Some(ToSlzb::Cancel { op, reply }) => {
                        let _ = reply.send(self.cancel(&op));
                    }
                    Some(ToSlzb::Host(host)) => {
                        if host != self.host {
                            tracing::info!("{} answers at {host} now", self.id);
                            self.host = host;
                            self.seen_changed();
                            if ws.is_none() {
                                retry_at = None;
                                connecting = Some(self.connecting(false));
                            }
                        }
                    }
                    Some(ToSlzb::Key { key, cookie }) => {
                        self.key = Some(key);
                        self.cookie = cookie;
                        self.refused = false;
                        if ws.is_none() {
                            retry_at = None;
                            connecting = Some(self.connecting(false));
                        }
                    }
                    Some(ToSlzb::Now) => {
                        if ws.is_none() && connecting.is_none() {
                            retry_at = None;
                            connecting = Some(self.connecting(false));
                        }
                    }
                    Some(ToSlzb::Remove(done)) => {
                        if let Some(mut w) = ws.take() {
                            let _ = w.close(None).await;
                        }
                        if let Some(c) = &self.cookie {
                            sign::logout(&target(&self.host), c).await;
                        }
                        let _ = done.send(());
                        return;
                    }
                    Some(ToSlzb::Stop) | None => {
                        if let Some(mut w) = ws.take() {
                            let _ = w.close(None).await;
                        }
                        return;
                    }
                },
            }
        }
    }

    /// When to try again; `lost`: the device did not answer, so that a
    /// search for its address is due after a few failures.
    fn backoff(&mut self, lost: bool) -> Instant {
        self.failures += 1;
        if lost && self.failures == LOST_AFTER
            || (lost && self.failures > LOST_AFTER && self.failures.is_multiple_of(LOST_AGAIN))
        {
            let _ = self.events.try_send(FromSlzb::Lost { id: self.id.clone() });
        }
        let i = (self.failures as usize)
            .saturating_sub(1)
            .min(BACKOFF_S.len() - 1);
        Instant::now() + Duration::from_secs(BACKOFF_S[i])
    }

    fn set_status(&mut self, s: Status) {
        if self.status != s {
            self.status = s.clone();
            let _ = self.events.try_send(FromSlzb::Status {
                id: self.id.clone(),
                status: s,
            });
        }
    }

    /// Reports why connecting failed; returns when to try again (never, for
    /// a sign-in it refused).
    fn failed(&mut self, f: Failure) -> Option<Instant> {
        self.sessions_taken = false;
        let was = self.availability;
        match f {
            Failure::Unreachable(why) => {
                if was != Availability::Offline || self.failures == 0 {
                    tracing::warn!("{} at {}: {why}", self.id, self.host);
                }
                self.required = None;
                self.set_availability(Availability::Offline);
                self.set_status(Status::NoAnswer(why));
            }
            Failure::TooOld(l) => {
                tracing::warn!(
                    "{} at {} runs {} without API v3",
                    self.id,
                    self.host,
                    l.installed.as_deref().unwrap_or("an SLZB-OS")
                );
                let req = FirmwareRequired::new(updates::SLZB_MINIMUM).installed(l.installed.clone());
                if self.required.as_ref() != Some(&req) {
                    self.required = Some(req);
                    self.describe();
                }
                self.set_availability(Availability::Online);
                self.unavailable();
                self.set_status(Status::TooOld(l.installed));
            }
            Failure::SignIn { why, refused } => {
                tracing::warn!("{} at {}: {why}", self.id, self.host);
                self.refused = refused;
                self.cookie = None;
                self.set_availability(Availability::Offline);
                self.set_status(Status::SignIn(why));
            }
            Failure::Session => {
                self.cookie = None;
                self.set_availability(Availability::Offline);
                return Some(Instant::now() + Duration::from_secs(1));
            }
        }
        let _ = self.events.try_send(FromSlzb::Facts {
            id: self.id.clone(),
            facts: None,
        });
        let pending: Vec<Pending> = self.pending.drain(..).collect();
        for p in pending {
            // A restart the device took ends when it is back.
            if matches!(p.kind, Kind::Restart) && p.taken {
                self.pending.push_back(p);
                continue;
            }
            self.notifier.operation(
                Operation::new(&p.op, OpState::Unknown).evidence("The device went away before it answered."),
            );
        }
        if self.refused {
            return None;
        }
        Some(self.backoff(true))
    }

    /// Values with no data, while the device cannot be used.
    fn unavailable(&self) {
        let mut devices: Vec<&Device> = self.radios.iter().collect();
        if let Some(m) = &self.main {
            devices.push(m);
        }
        let cat = homesm_base::catalogue::Catalogue::get();
        for d in devices {
            for p in &d.parts {
                for c in &p.capabilities {
                    let Some(def) = cat.capability(&c.capability) else {
                        continue;
                    };
                    for v in &def.values {
                        if v.optional && !c.values.contains(&v.id) {
                            continue;
                        }
                        self.notifier.reading(
                            Reading::new(
                                d.device.clone(),
                                p.part.clone(),
                                c.capability.clone(),
                                v.id.clone(),
                                Data::Null,
                            )
                            .quality(Quality::Unavailable),
                        );
                    }
                }
            }
        }
    }

    fn set_availability(&mut self, a: Availability) {
        if self.availability == a {
            return;
        }
        self.availability = a;
        self.notifier.availability(&self.id, a);
        let radios: Vec<(String, u8)> = self
            .seen
            .radios
            .iter()
            .map(|r| (model::radio_id(&self.id, r.number()), r.idx))
            .collect();
        for (rid, idx) in radios {
            let ra = self.radio_availability(idx);
            if let Some(d) = self.radios.iter_mut().find(|d| d.device == rid)
                && d.availability != ra
            {
                d.availability = ra;
                self.notifier.availability(&rid, ra);
            }
        }
        if let Some(m) = self.main.as_mut() {
            m.availability = a;
        }
    }

    fn radio_availability(&self, idx: u8) -> Availability {
        match self.availability {
            Availability::Online if self.required.is_none() && !model::radio_down(&self.res, idx) => {
                Availability::Online
            }
            Availability::Unknown => Availability::Unknown,
            _ => Availability::Offline,
        }
    }

    /// Describes the device and its radios again; reports what changed.
    fn describe(&mut self) {
        let avail = self.availability;
        let d = {
            let ra = |idx: u8| self.radio_availability(idx);
            model::describe(
                &self.id,
                &self.mac,
                &self.seen,
                avail,
                &ra,
                &self.firmware,
                self.required.as_ref(),
            )
        };
        if self.main.as_ref() != Some(&d.main) {
            self.notifier.device(d.main.clone());
            self.main = Some(d.main);
        }
        for old in &self.radios {
            if !d.radios.iter().any(|r| r.device == old.device) {
                self.notifier.removed(&old.device);
            }
        }
        for r in &d.radios {
            if !self.radios.contains(r) {
                self.notifier.device(r.clone());
            }
        }
        self.radios = d.radios;
    }

    fn facts(&self) -> Option<Facts> {
        if self.required.is_some() || self.availability != Availability::Online {
            return None;
        }
        Some(Facts {
            s3: self.seen.s3,
            ultima: self.seen.ultima,
            dev_type: self.seen.dev_type?,
            hw_rev: self.seen.hw_rev?,
            channel: self.res.get("updates")["channel"]
                .as_str()
                .unwrap_or("release")
                .to_owned(),
            fw: self.seen.fw.clone(),
            radios: self
                .seen
                .radios
                .iter()
                .map(|r| (r.number(), r.mode.clone(), r.fw))
                .collect(),
        })
    }

    fn seen_changed(&mut self) {
        let _ = self.events.try_send(FromSlzb::Seen {
            id: self.id.clone(),
            host: self.host.clone(),
            seen: self.seen.clone(),
        });
    }

    /// The device answered: what it reported, read once.
    fn connected(&mut self, res: Resources, subscribed: Vec<&'static str>, watching: bool) {
        self.res = res;
        self.uptime_at = now_ms();
        self.subscribed = subscribed;
        self.required = None;
        let seen = self.res.seen();
        if seen != self.seen {
            self.seen = seen;
            self.seen_changed();
        }
        self.set_availability(Availability::Online);
        self.describe();
        let quality = if watching { Quality::Fresh } else { Quality::Stale };
        for name in ["system", "network", "internet", "leds", "radios"] {
            self.report(name, quality);
        }
        self.set_status(if watching {
            Status::Watching
        } else {
            Status::SessionsTaken
        });
        let _ = self.events.try_send(FromSlzb::Facts {
            id: self.id.clone(),
            facts: self.facts(),
        });
        self.confirm_restart();
        self.update_after_reconnect();
    }

    /// Sends the readings that come from one resource.
    fn report(&mut self, name: &str, quality: Quality) {
        let values: Vec<(String, model::Values)> = match name {
            "system" => {
                let mut v = model::system_values(self.res.get("system"), &self.seen);
                if let Some(up) = self.res.get("system")["uptimeMs"].as_f64() {
                    let candidate = self.uptime_at - up as i64;
                    let since = match self.since {
                        Some(s) if (candidate - s).abs() < SAME_START_MS => s,
                        _ => candidate / 1000 * 1000,
                    };
                    self.since = Some(since);
                    v.push((
                        "main".into(),
                        "uptime",
                        "since",
                        Data::Text(format_rfc3339(since)),
                    ));
                }
                vec![(self.id.clone(), v)]
            }
            "network" | "lte" => vec![(
                self.id.clone(),
                model::network_values(self.res.get("network"), self.res.get("lte"), &self.seen),
            )],
            "internet" => {
                let v = model::internet_values(self.res.get("internet"), self.internet_known);
                self.internet_known |= v
                    .iter()
                    .any(|(_, _, _, d)| matches!(d, Data::Text(t) if t != "connecting"));
                vec![(self.id.clone(), v)]
            }
            "leds" => vec![(self.id.clone(), model::led_values(self.res.get("leds")))],
            "radios" => {
                let host = http::host_of(&http::authority(&self.host, 80)).to_owned();
                model::radio_values(self.res.get("radios"), &host)
                    .into_iter()
                    .map(|(n, v)| (model::radio_id(&self.id, n), v))
                    .collect()
            }
            _ => Vec::new(),
        };
        for (device, vals) in values {
            for (part, cap, value, data) in vals {
                self.notifier
                    .reading(Reading::new(device.clone(), part, cap, value, data).quality(quality));
            }
        }
    }

    /// A message on the WebSocket. Returns true when the radios changed.
    fn message(&mut self, text: &str) -> bool {
        let Ok(v) = serde_json::from_str::<Value>(text) else {
            return false;
        };
        match v["t"].as_str() {
            Some("res") => {
                let Some(r) = v["r"].as_str() else {
                    return false;
                };
                if !self.subscribed.contains(&r) {
                    return false;
                }
                let d = &v["d"];
                if r == "system" && d["uptimeMs"].is_number() {
                    self.uptime_at = now_ms();
                }
                self.res.apply(r, d);
                self.changed(r);
                r == "radios"
            }
            Some("resync") => {
                self.resync();
                false
            }
            _ => false,
        }
    }

    /// A resource changed: what the device is, its readings, an update's progress.
    fn changed(&mut self, r: &str) {
        let seen = self.res.seen();
        if seen != self.seen {
            self.seen = seen;
            self.seen_changed();
            self.describe();
        }
        match r {
            "system" | "network" | "internet" | "leds" | "radios" | "lte" => self.report(r, Quality::Fresh),
            "zhb" | "otbr" => self.describe_availability(),
            "updates" => {}
            "ota" | "radioflash" => self.progress(r),
            _ => {}
        }
        if matches!(r, "system" | "updates" | "radios") {
            let _ = self.events.try_send(FromSlzb::Facts {
                id: self.id.clone(),
                facts: self.facts(),
            });
        }
        if r == "radios" {
            self.describe_availability();
            self.update_after_reconnect();
        }
    }

    fn describe_availability(&mut self) {
        let radios: Vec<(String, u8)> = self
            .seen
            .radios
            .iter()
            .map(|r| (model::radio_id(&self.id, r.number()), r.idx))
            .collect();
        for (rid, idx) in radios {
            let ra = self.radio_availability(idx);
            if let Some(d) = self.radios.iter_mut().find(|d| d.device == rid)
                && d.availability != ra
            {
                d.availability = ra;
                self.notifier.availability(&rid, ra);
            }
        }
    }

    /// Reads the subscribed resources again, once (the device dropped messages).
    fn resync(&mut self) {
        let t = target(&self.host);
        let cookie = self.cookie.clone();
        let names = self.subscribed.clone();
        let tx = self.done_tx.clone();
        tokio::spawn(async move {
            let r = read(&t, cookie.as_deref(), &names).await.map_err(|f| match f {
                Failure::Unreachable(e) => e,
                _ => "the session ended".to_owned(),
            });
            let _ = tx.send(Done::Resync(r)).await;
        });
    }

    fn done(&mut self, d: Done) {
        match d {
            Done::Resync(Ok(list)) => {
                self.uptime_at = now_ms();
                for (name, v) in list {
                    self.res.set(name, v);
                    self.changed(name);
                }
            }
            Done::Resync(Err(e)) => tracing::debug!("{}: reading again failed: {e}", self.id),
            Done::Command { op, kind, result } => self.command_done(&op, kind, result),
            Done::Install { op, result } => self.install_done(&op, result),
        }
    }

    // ------------------------------------------------------------ commands

    fn usable(&self) -> Result<(), RpcError> {
        if self.required.is_some() {
            return Err(RpcError::new(
                code::NOT_READY,
                "the device's firmware is too old: update it first",
            ));
        }
        if self.availability != Availability::Online {
            return Err(RpcError::new(code::NOT_READY, "the device cannot be reached"));
        }
        Ok(())
    }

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
        let checked = checks::check(&parts, &p)
            .and_then(|()| self.usable())
            .and_then(|()| {
                if self.pending.len() >= MAX_PENDING {
                    Err(RpcError::new(
                        code::BUSY,
                        "the device has too many commands waiting",
                    ))
                } else {
                    Ok(())
                }
            });
        if let Err(e) = checked {
            let _ = reply.send(Err(e));
            return;
        }
        let kind = if p.device == self.id {
            match (p.part.as_str(), p.command.as_str()) {
                ("main", "restart") => Kind::Restart,
                (part, cmd) => {
                    let leds = self.res.get("leds");
                    let now = match part {
                        "leds" => leds["disabled"].as_bool().map(|d| !d),
                        _ => leds["nightMode"]["enabled"].as_bool(),
                    }
                    .unwrap_or(false);
                    let on = match cmd {
                        "turn_on" => true,
                        "turn_off" => false,
                        _ => !now,
                    };
                    Kind::Leds {
                        part: part.to_owned(),
                        on,
                    }
                }
            }
        } else {
            let n = p
                .device
                .rsplit_once("_r")
                .and_then(|(_, n)| n.parse::<u8>().ok())
                .unwrap_or(1);
            Kind::RadioRestart(n)
        };
        let _ = reply.send(Ok(()));
        let call = match &kind {
            Kind::Restart => Call::send(Method::POST, "/api/v3/system/reboot", json!({}), 4096),
            Kind::Leds { part, on } => {
                let body = model::leds_patch(part, *on, self.res.get("leds")).unwrap_or_else(|| json!({}));
                Call::send(Method::PATCH, "/api/v3/leds", body, MAX_MESSAGE)
            }
            Kind::RadioRestart(n) => Call::send(
                Method::POST,
                format!("/api/v3/radios/{n}/restart"),
                json!({}),
                4096,
            ),
        };
        let call = with_cookie(call, self.cookie.as_deref());
        self.pending.push_back(Pending {
            op: p.op.clone(),
            kind: kind.clone(),
            deadline: Instant::now() + Duration::from_millis(p.deadline_ms.min(600_000)),
            sent_at: now_ms(),
            taken: false,
        });
        let t = target(&self.host);
        let tx = self.done_tx.clone();
        let op = p.op;
        tokio::spawn(async move {
            let result = http::send(&t, &call).await;
            let _ = tx.send(Done::Command { op, kind, result }).await;
        });
    }

    fn refusal(&self, a: &Answer) -> String {
        match (a.status, a.error_code().as_deref()) {
            (409, Some("update_running")) => {
                "An update runs on the device; try again when it is done.".into()
            }
            (503, Some("no_memory")) => format!("{} had no memory to do it.", self.name()),
            (401, _) => "The device asked to sign in again.".into(),
            (s, Some(c)) => format!("The device refused it (HTTP {s}, {c})."),
            (s, None) => format!("The device refused it (HTTP {s})."),
        }
    }

    fn command_done(&mut self, op: &str, kind: Kind, result: io::Result<Answer>) {
        let Some(i) = self.pending.iter().position(|p| p.op == op) else {
            return;
        };
        let answer = match result {
            Ok(a) if a.ok() => a,
            Ok(a) => {
                self.pending.remove(i);
                let e = self.refusal(&a);
                self.notifier
                    .operation(Operation::new(op, OpState::Failed).error(e));
                return;
            }
            Err(e) => {
                self.pending.remove(i);
                self.notifier.operation(
                    Operation::new(op, OpState::Failed).error(format!("The device did not answer ({e}).")),
                );
                return;
            }
        };
        match kind {
            Kind::Restart => {
                if let Some(p) = self.pending.get_mut(i) {
                    p.taken = true;
                }
            }
            Kind::Leds { part, on } => {
                self.pending.remove(i);
                if let Some(state) = answer.json().map(|v| v["state"].clone()).filter(Value::is_object) {
                    self.res.set("leds", state);
                    self.report("leds", Quality::Fresh);
                }
                let leds = self.res.get("leds");
                let now = match part.as_str() {
                    "leds" => leds["disabled"].as_bool().map(|d| !d),
                    _ => leds["nightMode"]["enabled"].as_bool(),
                };
                let what = if part == "leds" {
                    "its LEDs"
                } else {
                    "its LED night mode"
                };
                let words = if now == Some(true) { "on" } else { "off" };
                let state = if now == Some(on) {
                    OpState::Confirmed
                } else {
                    OpState::Sent
                };
                self.notifier.operation(
                    Operation::new(op, state).evidence(format!("{} reported {what} {words}.", self.name())),
                );
            }
            Kind::RadioRestart(n) => {
                self.pending.remove(i);
                self.notifier.operation(
                    Operation::new(op, OpState::Confirmed)
                        .evidence(format!("{} restarted radio {n}.", self.name())),
                );
            }
        }
    }

    /// A restart the device took ends when it is back with a later start.
    fn confirm_restart(&mut self) {
        let Some(since) = self.since else {
            return;
        };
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
                let text = match p.kind {
                    Kind::Restart if p.taken => {
                        "The device took the restart but was not back before the deadline."
                    }
                    _ => "The device did not answer before the deadline.",
                };
                self.notifier
                    .operation(Operation::new(&p.op, OpState::Unknown).evidence(text));
            }
        }
        if let Some(u) = self.updates.front()
            && u.started.is_some_and(|s| s + UPDATE_LIMIT <= now)
        {
            self.update_end(false, Some("The update did not end within 20 minutes.".into()));
        }
    }

    // ------------------------------------------------------------ firmware

    fn checked(&mut self, at: i64, offers: Vec<(String, Option<Offer>)>) {
        for (device, offer) in offers {
            let fw = self.firmware.entry(device.clone()).or_default();
            fw.checked_at = Some(at);
            fw.update = offer.as_ref().map(|o| {
                FirmwareUpdate::new(o.version.clone())
                    .notes(o.notes.clone())
                    .keep_powered(true)
            });
            match offer {
                Some(o) => {
                    self.offers.insert(device, o);
                }
                None => {
                    self.offers.remove(&device);
                }
            }
        }
        self.describe();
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
                .filter(|n| self.seen.radios.iter().any(|r| r.number() == *n))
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
        self.usable()?;
        if self.updates.len() >= MAX_PENDING {
            return Err(RpcError::new(
                code::LIMIT,
                "too many updates wait for this device",
            ));
        }
        let fw = self.firmware.entry(device.clone()).or_default();
        fw.updating = Some(FirmwareUpdating::new(p.op.clone(), offer.version.clone()));
        self.updates.push_back(Update {
            op: p.op.clone(),
            device,
            radio,
            offer,
            started: None,
            taken: false,
            last_percent: None,
            last_report: None,
        });
        self.describe();
        if self.updates.len() == 1 {
            self.start_update();
        } else {
            self.notifier.operation(
                Operation::new(&p.op, OpState::Queued)
                    .evidence("Waiting for the update that runs on this device to end."),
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
                "/api/v3/ota/url",
                json!({ "url": u.offer.link }),
                4096,
            )
        } else {
            let mode = self
                .seen
                .radios
                .iter()
                .find(|r| r.number() == u.radio)
                .map(|r| (r.mode.clone(), r.baud))
                .unwrap_or_default();
            let version: u64 = u.offer.version.parse().unwrap_or(0);
            Call::send(
                Method::POST,
                format!("/api/v3/radios/{}/flash", u.radio),
                json!({
                    "url": u.offer.link,
                    "version": version,
                    "mode": mode.0,
                    "channel": if u.offer.prod { "release" } else { "dev" },
                    "baud": u.offer.baud.or(mode.1),
                    "eraseNvm": false,
                }),
                4096,
            )
        };
        let what = if u.radio == 0 {
            "SLZB-OS".to_owned()
        } else {
            format!("radio {}'s firmware", u.radio)
        };
        self.notifier.operation(
            Operation::new(&u.op, OpState::Running)
                .progress(0.0)
                .evidence(format!(
                    "The device downloads {what} {} from SMLIGHT.",
                    u.offer.version
                )),
        );
        let call = with_cookie(call, self.cookie.as_deref());
        let t = target(&self.host);
        let tx = self.done_tx.clone();
        let op = u.op.clone();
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
                if let Some(u) = self.updates.front_mut() {
                    u.taken = true;
                }
            }
            Ok(a) => {
                let e = self.refusal(&a);
                self.update_end(false, Some(e));
            }
            Err(e) => self.update_end(false, Some(format!("The device did not answer ({e})."))),
        }
    }

    /// `ota` or `radioflash` changed: the running update's progress.
    fn progress(&mut self, r: &str) {
        let Some(u) = self.updates.front() else {
            return;
        };
        if (r == "ota") != (u.radio == 0) {
            return;
        }
        let v = self.res.get(r).clone();
        if r == "radioflash" && v["idx"].as_u64().is_some_and(|i| i + 1 != u64::from(u.radio)) {
            return;
        }
        let state = v["state"].as_str().unwrap_or_default();
        match state {
            "downloading" | "writing" | "bootloader" | "erasing" | "flashing" => {
                let pct = v["percent"].as_u64().unwrap_or(0).min(100);
                let due = u.last_percent != Some(pct)
                    && u.last_report.is_none_or(|t| t.elapsed() >= PROGRESS_EVERY);
                if due && let Some(u) = self.updates.front_mut() {
                    u.last_percent = Some(pct);
                    u.last_report = Some(Instant::now());
                    let words = match state {
                        "downloading" => "The device downloads the image.",
                        "writing" => "The device writes the new firmware.",
                        "bootloader" => "The radio starts its bootloader.",
                        "erasing" => "The radio's memory is erased.",
                        _ => "The radio is flashed.",
                    };
                    self.notifier.operation(
                        Operation::new(&u.op, OpState::Running)
                            .progress(pct as f64)
                            .evidence(words),
                    );
                }
            }
            "done" if u.radio == 0 => {
                let op = u.op.clone();
                self.notifier.operation(
                    Operation::new(&op, OpState::Running)
                        .progress(100.0)
                        .evidence("Written; the device restarts with it."),
                );
            }
            "done" => self.update_end(true, None),
            "error" => {
                let e = v["error"]
                    .as_str()
                    .unwrap_or("the device did not take it")
                    .to_owned();
                self.update_end(false, Some(format!("The update failed: {e}.")));
            }
            _ => {}
        }
    }

    /// After the device came back or its radios changed: an update that
    /// runs ends when the device or radio reports the new version.
    fn update_after_reconnect(&mut self) {
        let Some(u) = self.updates.front() else {
            return;
        };
        if !u.taken {
            return;
        }
        let now = if u.radio == 0 {
            Some(self.seen.fw.clone())
        } else {
            self.seen
                .radios
                .iter()
                .find(|r| r.number() == u.radio)
                .and_then(|r| r.fw.map(|f| f.to_string()))
        };
        if now.as_deref() == Some(u.offer.version.as_str()) {
            self.update_end(true, None);
        } else if u.radio == 0 && self.res.get("ota")["state"] == "error" {
            let e = self.res.get("ota")["error"]
                .as_str()
                .unwrap_or("the device did not take it")
                .to_owned();
            self.update_end(false, Some(format!("The update failed: {e}.")));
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
            if u.radio > 0
                && let Some(r) = self.seen.radios.iter_mut().find(|r| r.number() == u.radio)
            {
                r.fw = u.offer.version.parse().ok();
            }
            let what = if u.radio == 0 {
                format!("{} runs {} now.", self.name(), u.offer.version)
            } else {
                format!("Radio {} runs {} now.", u.radio, u.offer.version)
            };
            self.notifier
                .operation(Operation::new(&u.op, OpState::Done).evidence(what));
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
                "the device installs this update already; it cannot be stopped",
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

/// For the test against a real device: one read of every resource, and the
/// values they give.
#[cfg(test)]
pub async fn read_once(t: &Target) -> (Resources, Vec<(String, model::Values)>) {
    let mut res = Resources::default();
    let names: Vec<&'static str> = model::ALWAYS.to_vec();
    if let Ok(list) = read(t, None, &names).await {
        for (n, v) in list {
            res.set(n, v);
        }
    }
    let extra = res.extra();
    if let Ok(list) = read(t, None, &extra).await {
        for (n, v) in list {
            res.set(n, v);
        }
    }
    let seen = res.seen();
    let host = http::host_of(t.authority()).to_owned();
    let mut values = vec![
        (
            "system".to_owned(),
            model::system_values(res.get("system"), &seen),
        ),
        (
            "network".to_owned(),
            model::network_values(res.get("network"), res.get("lte"), &seen),
        ),
        (
            "internet".to_owned(),
            model::internet_values(res.get("internet"), false),
        ),
        ("leds".to_owned(), model::led_values(res.get("leds"))),
    ];
    for (n, v) in model::radio_values(res.get("radios"), &host) {
        values.push((format!("radio {n}"), v));
    }
    (res, values)
}

/// For the test against a real device: the WebSocket, subscribed for a
/// while, then closed; the messages it pushed.
#[cfg(test)]
pub async fn watch_for(t: &Target, d: Duration) -> Vec<String> {
    let Ok((mut ws, true)) = open_ws(t, None).await else {
        return vec!["the WebSocket did not open".into()];
    };
    let _ = subscribe(&mut ws, &model::ALWAYS).await;
    let mut out = Vec::new();
    let _ = tokio::time::timeout(d, async {
        while let Some(Ok(Message::Text(m))) = ws.next().await {
            out.push(m.to_string());
        }
    })
    .await;
    let _ = ws.close(None).await;
    out
}
