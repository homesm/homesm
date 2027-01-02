//! One light: its WebSocket, which WLED pushes every change on; its
//! commands, sent on the same WebSocket and confirmed by the state WLED
//! sends back; and reconnecting with growing pauses when it goes away.

use std::collections::VecDeque;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_base::{Cause, Data};
use homesm_modkit::{Notifier, Reply};
use homesm_protocol::{Availability, CommandParams, Device, OpState, Operation, Reading, RpcError, code};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::api::{self, Info, Profile};
use crate::{checks, http};

/// The largest message read from a light (its state and info are a few KiB).
const MAX_MESSAGE: usize = 64 * 1024;
/// `/json/eff` and `/presets.json`, at most.
const MAX_EFFECTS_BYTES: usize = 64 * 1024;
const MAX_PRESETS_BYTES: usize = 256 * 1024;
const MAX_INFO_BYTES: usize = 32 * 1024;
/// Commands waiting for the light's answer, at most.
const MAX_PENDING: usize = 16;
/// A ping when nothing came for this long, and how long a pong may take:
/// a light that lost power closes no connection.
const PING_AFTER: Duration = Duration::from_secs(60);
const PONG_WITHIN: Duration = Duration::from_secs(15);
/// Pauses before connecting again, growing with each failure.
const BACKOFF_S: [u64; 6] = [1, 2, 5, 10, 30, 60];
/// After this many failures in a row the module looks for the light under
/// another address.
pub const LOST_AFTER: u32 = 3;
/// And again after every this many more, while it stays away.
pub const LOST_AGAIN: u32 = 20;

type Ws = WebSocketStream<TcpStream>;
type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// What the module asks of a light's task.
#[derive(Debug)]
pub enum ToLight {
    Command {
        params: CommandParams,
        reply: Reply<()>,
    },
    /// The light answers at another address now.
    Host(String),
    Stop,
}

/// What a light's task tells the module.
#[derive(Debug)]
pub enum FromLight {
    /// What the light can do changed: keep it.
    Profile {
        id: String,
        host: String,
        profile: Profile,
    },
    /// The light could not be reached several times in a row.
    Lost { id: String },
}

struct Connected {
    ws: Ws,
    info: Info,
    effects: Option<Vec<String>>,
    presets: Option<Vec<api::Preset>>,
}

/// Reads what a light is, then opens its WebSocket.
async fn connect(host: String, mac: String) -> io::Result<Connected> {
    let info = http::get_json(&host, "/json/info", MAX_INFO_BYTES).await?;
    let info =
        Info::parse(&info).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "not a WLED answer"))?;
    if info.mac != mac {
        return Err(io::Error::other(format!(
            "another light ({}) answers at {host}",
            api::mac_colons(&info.mac)
        )));
    }
    let effects = http::get_json(&host, "/json/eff", MAX_EFFECTS_BYTES)
        .await
        .ok()
        .map(|v| api::parse_effects(&v));
    let presets = http::get_json(&host, "/presets.json", MAX_PRESETS_BYTES)
        .await
        .ok()
        .map(|v| api::parse_presets(&v));
    let stream = http::connect(&host).await?;
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE))
        .max_frame_size(Some(MAX_MESSAGE));
    let url = format!("ws://{}/ws", http::authority(&host));
    let (ws, _) = tokio::time::timeout(
        http::TIMEOUT,
        tokio_tungstenite::client_async_with_config(url, stream, Some(config)),
    )
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "the WebSocket did not open"))?
    .map_err(io::Error::other)?;
    Ok(Connected {
        ws,
        info,
        effects,
        presets,
    })
}

async fn fetch_presets(host: String) -> Option<Vec<api::Preset>> {
    http::get_json(&host, "/presets.json", MAX_PRESETS_BYTES)
        .await
        .ok()
        .map(|v| api::parse_presets(&v))
}

#[derive(Debug)]
struct Pending {
    op: String,
    cause: Cause,
    deadline: Instant,
    acked: bool,
}

pub struct Light {
    pub id: String,
    pub mac: String,
    pub host: String,
    pub profile: Profile,
    notifier: Notifier,
    events: mpsc::Sender<FromLight>,
    device: Device,
    state: Option<Value>,
    info: Option<Info>,
    pending: VecDeque<Pending>,
    failures: u32,
}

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

impl Light {
    pub fn new(
        id: String,
        mac: String,
        host: String,
        profile: Profile,
        notifier: Notifier,
        events: mpsc::Sender<FromLight>,
    ) -> Light {
        let device = api::describe(&id, &mac, &profile, Availability::Unknown);
        Light {
            id,
            mac,
            host,
            profile,
            notifier,
            events,
            device,
            state: None,
            info: None,
            pending: VecDeque::new(),
            failures: 0,
        }
    }

    /// Serves the light until the module stops it.
    pub async fn run(mut self, mut rx: mpsc::Receiver<ToLight>) {
        self.notifier.device(self.device.clone());
        let mut ws: Option<Ws> = None;
        let mut connecting: Option<BoxFuture<io::Result<Connected>>> =
            Some(Box::pin(connect(self.host.clone(), self.mac.clone())));
        let mut fetching: Option<BoxFuture<Option<Vec<api::Preset>>>> = None;
        let mut retry_at: Option<Instant> = None;
        let mut ping_at: Option<Instant> = None;
        let mut pong_by: Option<Instant> = None;
        loop {
            let expire_at = self.pending.iter().map(|p| p.deadline).min();
            tokio::select! {
                r = opt(&mut connecting) => {
                    connecting = None;
                    match r {
                        Ok(c) => {
                            tracing::info!("{} connected at {}", self.id, self.host);
                            self.failures = 0;
                            self.connected(c.info, c.effects, c.presets);
                            ws = Some(c.ws);
                            ping_at = Some(Instant::now() + PING_AFTER);
                        }
                        Err(e) => {
                            retry_at = Some(self.failed(&e.to_string()));
                        }
                    }
                }
                _ = sleep_opt(retry_at), if connecting.is_none() && ws.is_none() => {
                    retry_at = None;
                    connecting = Some(Box::pin(connect(self.host.clone(), self.mac.clone())));
                }
                msg = next_ws(&mut ws) => {
                    ping_at = Some(Instant::now() + PING_AFTER);
                    pong_by = None;
                    match msg {
                        Some(Ok(Message::Text(t))) => {
                            if let Some(host) = self.message(t.as_str())
                                && fetching.is_none()
                            {
                                fetching = Some(Box::pin(fetch_presets(host)));
                            }
                        }
                        Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                            ws = None;
                            ping_at = None;
                            retry_at = Some(self.failed("the connection closed"));
                        }
                        Some(Ok(_)) => {}
                    }
                }
                _ = sleep_opt(ping_at), if ws.is_some() => {
                    ping_at = None;
                    pong_by = Some(Instant::now() + PONG_WITHIN);
                    if let Some(w) = ws.as_mut()
                        && w.send(Message::Ping(Default::default())).await.is_err()
                    {
                        ws = None;
                        pong_by = None;
                        retry_at = Some(self.failed("the connection broke"));
                    }
                }
                _ = sleep_opt(pong_by), if ws.is_some() => {
                    pong_by = None;
                    ws = None;
                    retry_at = Some(self.failed("no answer to a ping"));
                }
                _ = sleep_opt(expire_at) => self.expire(),
                p = opt(&mut fetching) => {
                    fetching = None;
                    if let Some(p) = p {
                        self.set_presets(p);
                    }
                }
                m = rx.recv() => match m {
                    Some(ToLight::Command { params, reply }) => {
                        if self.command(params, reply, &mut ws).await {
                            ws = None;
                            retry_at = Some(self.failed("sending failed"));
                        }
                    }
                    Some(ToLight::Host(host)) => {
                        if host != self.host {
                            tracing::info!("{} answers at {host} now", self.id);
                            self.host = host;
                            if ws.is_none() {
                                retry_at = None;
                                connecting = Some(Box::pin(connect(self.host.clone(), self.mac.clone())));
                            }
                        }
                    }
                    Some(ToLight::Stop) | None => {
                        if let Some(mut w) = ws.take() {
                            let _ = w.close(None).await;
                        }
                        return;
                    }
                },
            }
        }
    }

    /// Reports the light unreachable; returns when to try again.
    fn failed(&mut self, why: &str) -> Instant {
        self.failures += 1;
        if self.failures == 1 || self.device.availability != Availability::Offline {
            tracing::warn!("{} at {}: {why}", self.id, self.host);
        }
        self.set_availability(Availability::Offline);
        for p in self.pending.drain(..) {
            self.notifier.operation(
                Operation::new(&p.op, OpState::Unknown)
                    .evidence(format!("The light went away before it answered ({why}).")),
            );
        }
        if self.failures == LOST_AFTER
            || (self.failures > LOST_AFTER && self.failures.is_multiple_of(LOST_AGAIN))
        {
            let _ = self.events.try_send(FromLight::Lost { id: self.id.clone() });
        }
        let i = (self.failures as usize)
            .saturating_sub(1)
            .min(BACKOFF_S.len() - 1);
        Instant::now() + Duration::from_secs(BACKOFF_S[i])
    }

    fn set_availability(&mut self, a: Availability) {
        if self.device.availability != a {
            self.device.availability = a;
            self.notifier.availability(&self.id, a);
        }
    }

    fn connected(&mut self, info: Info, effects: Option<Vec<String>>, presets: Option<Vec<api::Preset>>) {
        let mut profile = self.profile.clone();
        profile.update(&info);
        if let Some(e) = effects {
            profile.effects = e;
        }
        if let Some(p) = presets {
            profile.presets = p;
        }
        self.info = Some(info);
        self.set_profile(profile);
        self.set_availability(Availability::Online);
        // Readings come with the first message WLED sends on the WebSocket.
    }

    fn set_profile(&mut self, profile: Profile) {
        if profile == self.profile {
            return;
        }
        self.profile = profile;
        let device = api::describe(&self.id, &self.mac, &self.profile, self.device.availability);
        if device != self.device {
            self.device = device;
            self.notifier.device(self.device.clone());
        }
        let _ = self.events.try_send(FromLight::Profile {
            id: self.id.clone(),
            host: self.host.clone(),
            profile: self.profile.clone(),
        });
    }

    fn set_presets(&mut self, presets: Vec<api::Preset>) {
        let mut p = self.profile.clone();
        p.presets = presets;
        self.set_profile(p);
        if let Some(state) = self.state.clone() {
            self.report(&state, None);
        }
    }

    /// A message from the light. Returns the host to fetch the presets from
    /// when the light shows a preset this module does not know.
    fn message(&mut self, text: &str) -> Option<String> {
        let Ok(v) = serde_json::from_str::<Value>(text) else {
            return None;
        };
        if let Some(info) = Info::parse(&v["info"]) {
            let mut p = self.profile.clone();
            p.update(&info);
            self.set_profile(p);
            for (cap, value, data) in api::signal(&info) {
                self.reading(cap, value, data, None);
            }
            self.info = Some(info);
        }
        let state = &v["state"];
        if !state.is_object() {
            if v["success"].as_bool() == Some(true) {
                for p in self.pending.iter_mut() {
                    p.acked = true;
                }
            }
            return None;
        }
        let state = state.clone();
        let cause = self.pending.front().map(|p| p.cause.clone());
        let reported = self.report(&state, cause);
        let words = api::words(&reported);
        for p in self.pending.drain(..) {
            let evidence = if words.is_empty() {
                "WLED answered with its new state.".to_owned()
            } else {
                format!("WLED reported {words}.")
            };
            self.notifier
                .operation(Operation::new(&p.op, OpState::Confirmed).evidence(evidence));
        }
        let unknown_preset = state["ps"]
            .as_i64()
            .is_some_and(|ps| ps > 0 && !self.profile.presets.iter().any(|p| p.id == ps));
        self.state = Some(state);
        unknown_preset.then(|| self.host.clone())
    }

    /// Sends the readings of a state; returns them.
    fn report(&mut self, state: &Value, cause: Option<Cause>) -> Vec<(&'static str, &'static str, Data)> {
        let readings = api::readings(state, &self.profile);
        for (cap, value, data) in &readings {
            self.reading(cap, value, data.clone(), cause.clone());
        }
        readings
    }

    fn reading(&self, capability: &str, value: &str, data: Data, cause: Option<Cause>) {
        self.notifier
            .reading(Reading::new(self.id.clone(), "main", capability, value, data).cause(cause));
    }

    fn expire(&mut self) {
        let now = Instant::now();
        while let Some(i) = self.pending.iter().position(|p| p.deadline <= now) {
            if let Some(p) = self.pending.remove(i) {
                let update = if p.acked {
                    Operation::new(&p.op, OpState::Sent)
                        .evidence("WLED took the command but sent no new state before the deadline.")
                } else {
                    Operation::new(&p.op, OpState::Unknown)
                        .evidence("WLED did not answer before the deadline.")
                };
                self.notifier.operation(update);
            }
        }
    }

    /// Checks a command and sends it. Returns true when the connection
    /// broke while sending.
    async fn command(&mut self, p: CommandParams, reply: Reply<()>, ws: &mut Option<Ws>) -> bool {
        let checked = checks::check(&self.device.parts, &p)
            .and_then(|()| {
                if p.deadline_ms == 0 {
                    Err(RpcError::new(code::DEADLINE_PASSED, "the deadline has passed"))
                } else if self.pending.len() >= MAX_PENDING {
                    Err(RpcError::new(
                        code::BUSY,
                        "the light has too many commands waiting",
                    ))
                } else {
                    Ok(())
                }
            })
            .and_then(|()| api::command_json(&p, &self.profile, api::main_segment_id(self.state.as_ref())));
        let mut body = match checked {
            Ok(b) => b,
            Err(e) => {
                let _ = reply.send(Err(e));
                return false;
            }
        };
        let _ = reply.send(Ok(()));
        let Some(w) = ws.as_mut() else {
            self.notifier.operation(
                Operation::new(&p.op, OpState::Failed)
                    .error(format!("The light at {} cannot be reached.", self.host)),
            );
            return false;
        };
        // "v": WLED answers with its whole state, also when nothing changed.
        if let Some(o) = body.as_object_mut() {
            o.insert("v".into(), json!(true));
        }
        tracing::debug!("{} <- {body}", self.id);
        if w.send(Message::text(body.to_string())).await.is_err() {
            self.notifier.operation(
                Operation::new(&p.op, OpState::Failed).error("The connection to the light broke."),
            );
            return true;
        }
        self.pending.push_back(Pending {
            op: p.op,
            cause: p.cause,
            deadline: Instant::now() + Duration::from_millis(p.deadline_ms.min(600_000)),
            acked: false,
        });
        false
    }
}
