//! One task per device. It keeps one TLS connection to the device's Cast
//! port, opens a virtual connection to the device's receiver and asks its
//! status once; from then on the device pushes every change of the
//! receiver (the app that runs, the volume). When an app with a media
//! session runs, the task opens a virtual connection to the app as well,
//! asks what it plays once, and the app pushes its changes from then on.
//!
//! The task sends a `PING` on an exact timer and answers the device's; a
//! device that sends nothing for two intervals is taken to be gone, and is
//! tried again on a fixed schedule. Commands go to the receiver or to the
//! app as requests with an id, and are confirmed by the status that
//! answers them or by the change that follows.

use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use homesm_base::{Cause, Data};
use homesm_modkit::Notifier;
use homesm_protocol::{Availability, CommandParams, OpState, Operation, Reading};
use rustls::ClientConfig;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{Notify, mpsc};
use tokio::time::Instant;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use crate::proto::{CastMessage, NS_CONNECTION, NS_HEARTBEAT, NS_MEDIA, NS_RECEIVER, RECEIVER, Reader};
use crate::status::{self, CAN_NEXT, CAN_PAUSE, CAN_PREVIOUS, DEFAULT_RECEIVER, Media, Player, Receiver};
use crate::store::Stored;
use crate::tls;

/// When a device that cannot be reached is tried again; then every 5 minutes.
pub const RETRY: [Duration; 4] = [
    Duration::from_secs(1),
    Duration::from_secs(5),
    Duration::from_secs(30),
    Duration::from_secs(120),
];
pub const RETRY_LAST: Duration = Duration::from_secs(300);
/// A `PING` this often; a device that sends nothing for twice this is gone.
pub const HEARTBEAT: Duration = Duration::from_secs(10);
const CONNECT: Duration = Duration::from_secs(3);
const HANDSHAKE: Duration = Duration::from_secs(5);
/// The longest a message takes to be sent.
const WRITE: Duration = Duration::from_secs(5);
/// The receiver's first status after connecting, at most this late.
const STATUS_WAIT: Duration = Duration::from_secs(5);
/// What an app plays, after connecting to it: playback is reported once it
/// says, or after this.
const MEDIA_WAIT: Duration = Duration::from_secs(3);
/// Commands waiting for the device's answer, at most.
pub const MAX_PENDING: usize = 16;
/// The longest a task waits to close its connection when it stops.
const GOODBYE: Duration = Duration::from_secs(1);
/// The longest deadline a command is given.
const LONGEST: Duration = Duration::from_secs(600);

pub enum ToDevice {
    Command {
        params: CommandParams,
        at: Instant,
    },
    /// The device answered a search: its address, name or model may be new.
    Seen(Stored),
    Stop,
}

pub enum FromDevice {
    /// It cannot be reached at its address: worth a search.
    Lost { id: String },
}

/// The timers a task works with.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    pub heartbeat: Duration,
}

/// What a command waits for.
#[derive(Debug, Clone, PartialEq)]
enum Wait {
    /// The app's answer: next and previous have no state of their own.
    Answer,
    /// The volume at this level, 0 to 1.
    Level(f64),
    Muted(bool),
    /// An app that runs, or none.
    App(bool),
    /// The media session in one of these states.
    Player(&'static [Player]),
    /// The Default Media Receiver starting, to play the address.
    Launch(String),
    /// The address loaded and playing.
    Load,
}

struct Pending {
    op: String,
    cause: Cause,
    deadline: Instant,
    /// The id of the request sent; the device's answer carries it.
    request: u32,
    answered: bool,
    wait: Wait,
}

/// The causes of the readings a status brings, by what a command was about.
#[derive(Default)]
struct Causes {
    on: Option<Cause>,
    state: Option<Cause>,
    volume: Option<Cause>,
    muted: Option<Cause>,
}

impl Causes {
    fn add(&mut self, w: &Wait, c: Cause) {
        match w {
            Wait::Level(_) => {
                self.volume.get_or_insert(c);
            }
            Wait::Muted(_) => {
                self.muted.get_or_insert(c);
            }
            Wait::App(_) => {
                self.on.get_or_insert(c.clone());
                self.state.get_or_insert(c);
            }
            Wait::Answer | Wait::Player(_) | Wait::Launch(_) | Wait::Load => {
                self.state.get_or_insert(c);
            }
        }
    }
}

/// A command that needs nothing sent: done, or not possible now.
enum Now {
    Done(String),
    Fail(String),
}

/// What a command sends, and what it then waits for.
struct Plan {
    namespace: &'static str,
    to: String,
    payload: Value,
    wait: Wait,
}

/// One TLS connection to a device.
struct Conn {
    tls: TlsStream<TcpStream>,
    reader: Reader,
    last_request: u32,
}

impl Conn {
    async fn open(host: &str, port: u16, config: Arc<ClientConfig>) -> Result<Conn, String> {
        let addr = format!("{host}:{port}");
        let tcp = tokio::time::timeout(CONNECT, TcpStream::connect((host, port)))
            .await
            .map_err(|_| format!("{addr} did not answer"))?
            .map_err(|e| format!("{addr}: {e}"))?;
        let _ = tcp.set_nodelay(true);
        let tls = tokio::time::timeout(
            HANDSHAKE,
            TlsConnector::from(config).connect(tls::server_name(host), tcp),
        )
        .await
        .map_err(|_| format!("{addr}: no TLS handshake"))?
        .map_err(|e| format!("{addr}: the TLS handshake failed ({e})"))?;
        Ok(Conn {
            tls,
            reader: Reader::default(),
            last_request: 0,
        })
    }

    fn request_id(&mut self) -> u32 {
        self.last_request = self.last_request.wrapping_add(1).max(1);
        self.last_request
    }

    async fn send(&mut self, to: &str, namespace: &str, payload: &Value) -> Result<(), String> {
        let frame = CastMessage::json(to, namespace, payload).frame();
        let write = async {
            self.tls.write_all(&frame).await?;
            self.tls.flush().await
        };
        match tokio::time::timeout(WRITE, write).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => Err(format!("sending to it failed: {e}")),
            Err(_) => Err("sending to it took too long".into()),
        }
    }

    /// The next message; safe to drop while it waits.
    async fn next(&mut self) -> io::Result<CastMessage> {
        loop {
            if let Some(m) = self.reader.take() {
                return Ok(m);
            }
            let n = self.tls.read_buf(self.reader.buffer()).await?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "the device closed the connection",
                ));
            }
        }
    }
}

async fn next_message(conn: &mut Option<Conn>) -> io::Result<CastMessage> {
    match conn {
        Some(c) => c.next().await,
        None => std::future::pending().await,
    }
}

fn connect_message() -> Value {
    json!({"type": "CONNECT", "origin": {}, "userAgent": "homesm"})
}

fn percent(level: f64) -> f64 {
    (level * 100.0).round().clamp(0.0, 100.0)
}

pub struct Task {
    id: String,
    s: Stored,
    online: Arc<AtomicBool>,
    notifier: Notifier,
    up: mpsc::Sender<FromDevice>,
    config: Arc<ClientConfig>,
    timing: Timing,
    conn: Option<Conn>,
    failures: usize,
    retry_at: Option<Instant>,
    ping_at: Option<Instant>,
    heard_at: Instant,
    status_due: Option<Instant>,
    receiver: Option<Receiver>,
    /// The app's transport this task has a virtual connection to.
    joined: Option<String>,
    /// The app's media session; none when it has none open.
    media: Option<Media>,
    media_due: Option<Instant>,
    reported: HashMap<(&'static str, &'static str), Data>,
    pending: Vec<Pending>,
}

impl Task {
    pub fn new(
        s: Stored,
        online: Arc<AtomicBool>,
        notifier: Notifier,
        up: mpsc::Sender<FromDevice>,
        config: Arc<ClientConfig>,
        timing: Timing,
    ) -> Task {
        Task {
            id: s.id(),
            s,
            online,
            notifier,
            up,
            config,
            timing,
            conn: None,
            failures: 0,
            retry_at: None,
            ping_at: None,
            heard_at: Instant::now(),
            status_due: None,
            receiver: None,
            joined: None,
            media: None,
            media_due: None,
            reported: HashMap::new(),
            pending: Vec::new(),
        }
    }

    /// Runs until `stop` is notified (at once, leaving queued commands) or
    /// the module sends [`ToDevice::Stop`]. The module has announced the
    /// device before the task starts.
    pub async fn run(mut self, mut rx: mpsc::Receiver<ToDevice>, stop: Arc<Notify>) {
        tokio::select! {
            biased;
            _ = stop.notified() => return,
            _ = self.connect() => {}
        }
        loop {
            let wake = self.next_wake();
            tokio::select! {
                biased;
                _ = stop.notified() => break,
                m = rx.recv() => match m {
                    None | Some(ToDevice::Stop) => break,
                    Some(ToDevice::Command { params, at }) => self.command(params, at).await,
                    Some(ToDevice::Seen(s)) => self.seen(s).await,
                },
                r = next_message(&mut self.conn) => match r {
                    Ok(m) => self.message(m).await,
                    Err(e) => self.offline(&e.to_string()),
                },
                _ = tokio::time::sleep_until(wake) => self.tick().await,
            }
        }
        self.goodbye().await;
    }

    fn is_online(&self) -> bool {
        self.online.load(Ordering::Relaxed)
    }

    fn announce(&self, availability: Availability) {
        self.notifier.device(self.s.describe(availability));
    }

    fn next_wake(&self) -> Instant {
        let mut t = Instant::now() + Duration::from_secs(3600);
        for p in &self.pending {
            t = t.min(p.deadline);
        }
        if self.conn.is_some() {
            for x in [self.ping_at, self.status_due, self.media_due]
                .into_iter()
                .flatten()
            {
                t = t.min(x);
            }
            t = t.min(self.heard_at + self.timing.heartbeat * 2);
        } else if let Some(r) = self.retry_at {
            t = t.min(r);
        }
        t
    }

    // ------------------------------------------------------------ the connection

    async fn connect(&mut self) {
        self.retry_at = None;
        let c = match Conn::open(&self.s.host, self.s.port, self.config.clone()).await {
            Ok(c) => c,
            Err(e) => {
                self.offline(&e);
                return;
            }
        };
        self.conn = Some(c);
        let now = Instant::now();
        self.heard_at = now;
        self.ping_at = Some(now + self.timing.heartbeat);
        self.status_due = Some(now + STATUS_WAIT);
        if self.send(RECEIVER, NS_CONNECTION, connect_message()).await {
            let _ = self
                .request(RECEIVER, NS_RECEIVER, json!({"type": "GET_STATUS"}))
                .await;
        }
    }

    /// Sends a message; a connection that fails is given up.
    async fn send(&mut self, to: &str, namespace: &str, payload: Value) -> bool {
        let Some(c) = self.conn.as_mut() else {
            return false;
        };
        match c.send(to, namespace, &payload).await {
            Ok(()) => true,
            Err(e) => {
                self.offline(&e);
                false
            }
        }
    }

    /// Sends a request with a new id, and returns the id.
    async fn request(&mut self, to: &str, namespace: &str, mut payload: Value) -> Option<u32> {
        let id = self.conn.as_mut()?.request_id();
        if let Some(o) = payload.as_object_mut() {
            o.insert("requestId".into(), json!(id));
        }
        self.send(to, namespace, payload).await.then_some(id)
    }

    fn came_online(&mut self) {
        self.failures = 0;
        self.retry_at = None;
        self.status_due = None;
        if !self.online.swap(true, Ordering::Relaxed) {
            tracing::info!("{} is reachable at {}:{}", self.id, self.s.host, self.s.port);
            self.notifier.availability(&self.id, Availability::Online);
        }
    }

    fn offline(&mut self, why: &str) {
        if self.online.swap(false, Ordering::Relaxed) || self.failures == 0 {
            tracing::info!("{} cannot be reached: {why}", self.id);
            self.notifier.availability(&self.id, Availability::Offline);
        }
        self.conn = None;
        self.receiver = None;
        self.joined = None;
        self.media = None;
        self.media_due = None;
        self.status_due = None;
        self.ping_at = None;
        self.reported.clear();
        for p in std::mem::take(&mut self.pending) {
            self.notifier.operation(
                Operation::new(&p.op, OpState::Unknown)
                    .evidence("The device went away before it reported the result."),
            );
        }
        let wait = RETRY.get(self.failures).copied().unwrap_or(RETRY_LAST);
        self.failures += 1;
        self.retry_at = Some(Instant::now() + wait);
        if self.failures >= 2 {
            let _ = self.up.try_send(FromDevice::Lost { id: self.id.clone() });
        }
    }

    /// What a search found: a new address is used at once when the device
    /// cannot be reached; a new name or model is announced.
    async fn seen(&mut self, s: Stored) {
        let moved = s.host != self.s.host || s.port != self.s.port;
        let described = s.name != self.s.name || s.model != self.s.model || s.ca != self.s.ca;
        self.s = s;
        if described {
            let a = if self.is_online() {
                Availability::Online
            } else {
                Availability::Offline
            };
            self.announce(a);
        }
        if self.conn.is_none() && (moved || self.retry_at.is_some()) {
            tracing::info!("{} answered at {}:{}", self.id, self.s.host, self.s.port);
            self.connect().await;
        }
    }

    async fn goodbye(&mut self) {
        let Some(mut c) = self.conn.take() else {
            return;
        };
        let joined = self.joined.take();
        let close = json!({"type": "CLOSE"});
        let _ = tokio::time::timeout(GOODBYE, async {
            if let Some(t) = &joined {
                let _ = c.send(t, NS_CONNECTION, &close).await;
            }
            let _ = c.send(RECEIVER, NS_CONNECTION, &close).await;
            let _ = c.tls.shutdown().await;
        })
        .await;
    }

    async fn tick(&mut self) {
        let now = Instant::now();
        let (late, keep): (Vec<Pending>, Vec<Pending>) = std::mem::take(&mut self.pending)
            .into_iter()
            .partition(|p| p.deadline <= now);
        self.pending = keep;
        for p in late {
            let op = if p.answered {
                Operation::new(&p.op, OpState::Sent)
                    .evidence("The device took it but did not report the result before the deadline.")
            } else {
                Operation::new(&p.op, OpState::Unknown)
                    .evidence("No answer from the device before the deadline.")
            };
            self.notifier.operation(op);
        }
        if self.conn.is_none() {
            if self.retry_at.is_some_and(|r| r <= now) {
                self.connect().await;
            }
            return;
        }
        if self.status_due.is_some_and(|d| d <= now) {
            self.offline("it did not report its status");
            return;
        }
        if self.heard_at + self.timing.heartbeat * 2 <= now {
            self.offline("it stopped answering");
            return;
        }
        if self.media_due.is_some_and(|d| d <= now) {
            self.media_due = None;
            self.report(&Causes::default());
        }
        if self.ping_at.is_some_and(|p| p <= now) {
            self.ping_at = Some(now + self.timing.heartbeat);
            self.send(RECEIVER, NS_HEARTBEAT, json!({"type": "PING"})).await;
        }
    }

    // ------------------------------------------------------------ messages

    async fn message(&mut self, m: CastMessage) {
        self.heard_at = Instant::now();
        let Some(v) = m.payload() else { return };
        let ty = v["type"].as_str().unwrap_or_default().to_owned();
        let rid = v["requestId"]
            .as_u64()
            .and_then(|r| u32::try_from(r).ok())
            .unwrap_or(0);
        let from = m.source_id.as_str();
        match m.namespace.as_str() {
            NS_HEARTBEAT if ty == "PING" => {
                self.send(from, NS_HEARTBEAT, json!({"type": "PONG"})).await;
            }
            NS_CONNECTION if ty == "CLOSE" => {
                if from == RECEIVER {
                    self.offline("it closed the connection");
                } else if self.joined.as_deref() == Some(from) {
                    // The app ended, or closed its side: the receiver's
                    // status that follows says which.
                    self.joined = None;
                    self.media = None;
                    self.media_due = None;
                }
            }
            NS_RECEIVER => match ty.as_str() {
                "RECEIVER_STATUS" => self.receiver_status(&v, rid).await,
                "LAUNCH_ERROR" | "INVALID_REQUEST" => self.refused(rid, &ty, &v),
                _ => {}
            },
            NS_MEDIA if self.joined.as_deref() == Some(from) => match ty.as_str() {
                "MEDIA_STATUS" => {
                    if let Some(media) = status::media(&v, self.media.as_ref()) {
                        self.media = media;
                        self.media_due = None;
                        self.answered(rid);
                        self.settle();
                    }
                }
                "LOAD_FAILED" | "LOAD_CANCELLED" | "INVALID_PLAYER_STATE" | "INVALID_REQUEST" | "ERROR" => {
                    self.refused(rid, &ty, &v)
                }
                _ => {}
            },
            _ => {}
        }
    }

    async fn receiver_status(&mut self, v: &Value, rid: u32) {
        let Some(r) = status::receiver(v, self.receiver.as_ref()) else {
            return;
        };
        let first = self.receiver.is_none();
        let transport = r.app.as_ref().filter(|a| a.media).map(|a| a.transport.clone());
        self.receiver = Some(r);
        if first {
            self.came_online();
        }
        if transport != self.joined {
            if let Some(old) = self.joined.take() {
                // The app may have gone already, and closed it itself.
                self.send(&old, NS_CONNECTION, json!({"type": "CLOSE"})).await;
            }
            self.media = None;
            self.media_due = None;
            if let Some(t) = transport
                && self.send(&t, NS_CONNECTION, connect_message()).await
            {
                self.joined = Some(t.clone());
                self.media_due = Some(Instant::now() + MEDIA_WAIT);
                let _ = self.request(&t, NS_MEDIA, json!({"type": "GET_STATUS"})).await;
            }
        }
        self.answered(rid);
        self.load_launched().await;
        self.settle();
    }

    /// Marks the command the device answered.
    fn answered(&mut self, rid: u32) {
        if rid == 0 {
            return;
        }
        for p in &mut self.pending {
            if p.request == rid {
                p.answered = true;
            }
        }
    }

    /// The device refused a request: its command has failed.
    fn refused(&mut self, rid: u32, ty: &str, v: &Value) {
        let Some(i) = self.pending.iter().position(|p| rid != 0 && p.request == rid) else {
            return;
        };
        let p = self.pending.remove(i);
        let reason = v["reason"]
            .as_str()
            .map(|r| format!(": {}", r.chars().take(64).collect::<String>()))
            .unwrap_or_default();
        let error = match ty {
            "LAUNCH_ERROR" => format!("The device could not start the Default Media Receiver{reason}."),
            "LOAD_FAILED" => "The device could not play the address.".to_owned(),
            "LOAD_CANCELLED" => "Playing the address was cancelled.".to_owned(),
            "INVALID_PLAYER_STATE" => "The app cannot do that now.".to_owned(),
            _ => format!("The device refused it ({ty}{reason})."),
        };
        self.notifier
            .operation(Operation::new(&p.op, OpState::Failed).error(error));
    }

    /// Plays the address of a `play_url` once the Default Media Receiver runs.
    async fn load_launched(&mut self) {
        let ready =
            self.receiver.as_ref().and_then(|r| r.app.as_ref()).filter(|a| {
                a.app_id == DEFAULT_RECEIVER && self.joined.as_deref() == Some(a.transport.as_str())
            });
        let Some(transport) = ready.map(|a| a.transport.clone()) else {
            return;
        };
        for i in 0..self.pending.len() {
            let Wait::Launch(url) = &self.pending[i].wait else {
                continue;
            };
            let load = status::load(url);
            match self.request(&transport, NS_MEDIA, load).await {
                Some(rid) => {
                    if let Some(p) = self.pending.get_mut(i) {
                        p.wait = Wait::Load;
                        p.request = rid;
                        p.answered = false;
                    }
                }
                // The connection failed: the commands are reported with it.
                None => return,
            }
        }
    }

    /// What a command now rests on: done, failed, or still waiting.
    fn outcome(&self, p: &Pending) -> Option<Result<String, String>> {
        let r = self.receiver.as_ref();
        let app = r.and_then(|r| r.app.as_ref());
        let media = self.media.as_ref().filter(|_| app.is_some());
        match &p.wait {
            Wait::Answer => p.answered.then(|| Ok("The app acknowledged it.".to_owned())),
            Wait::Level(want) => {
                let now = r.and_then(|r| r.level);
                let met = now.is_some_and(|n| (n - want).abs() < 0.005);
                (p.answered || met).then(|| {
                    Ok(match now {
                        Some(n) => format!("The device reported volume {} %.", percent(n)),
                        None => "The device acknowledged it.".to_owned(),
                    })
                })
            }
            Wait::Muted(want) => {
                let now = r.and_then(|r| r.muted);
                (p.answered || now == Some(*want)).then(|| {
                    Ok(match now {
                        Some(true) => "The device reported that it is muted.".to_owned(),
                        Some(false) => "The device reported its sound on.".to_owned(),
                        None => "The device acknowledged it.".to_owned(),
                    })
                })
            }
            Wait::App(true) => app.map(|a| Ok(format!("The device reported that it runs {}.", a.name))),
            Wait::App(false) => app
                .is_none()
                .then(|| Ok("The device reported that nothing is cast.".to_owned())),
            Wait::Player(states) => media.filter(|m| states.contains(&m.player)).map(|m| {
                Ok(format!(
                    "The app reported {}.",
                    m.player.state().unwrap_or("its state")
                ))
            }),
            Wait::Launch(_) => None,
            Wait::Load => match media {
                Some(m) if m.player == Player::Playing => {
                    Some(Ok("The device reported that it plays the address.".to_owned()))
                }
                Some(m)
                    if p.answered
                        && m.player == Player::Idle
                        && m.idle_reason.as_deref() == Some("ERROR") =>
                {
                    Some(Err("The device could not play the address.".to_owned()))
                }
                _ => None,
            },
        }
    }

    /// Ends the commands whose result the device has now reported, and
    /// reports the readings, with the cause of the command that changed them.
    fn settle(&mut self) {
        let mut causes = Causes::default();
        let mut keep = Vec::new();
        for p in std::mem::take(&mut self.pending) {
            match self.outcome(&p) {
                None => keep.push(p),
                Some(Ok(evidence)) => {
                    self.notifier
                        .operation(Operation::new(&p.op, OpState::Confirmed).evidence(evidence));
                    causes.add(&p.wait, p.cause);
                }
                Some(Err(error)) => self
                    .notifier
                    .operation(Operation::new(&p.op, OpState::Failed).error(error)),
            }
        }
        self.pending = keep;
        self.report(&causes);
    }

    // ------------------------------------------------------------ readings

    fn put(&mut self, capability: &'static str, value: &'static str, data: Data, cause: Option<Cause>) {
        if cause.is_none() && self.reported.get(&(capability, value)) == Some(&data) {
            return;
        }
        self.reported.insert((capability, value), data.clone());
        self.notifier
            .reading(Reading::new(self.id.clone(), "main", capability, value, data).cause(cause));
    }

    fn report(&mut self, c: &Causes) {
        let Some(r) = self.receiver.clone() else {
            return;
        };
        if self.s.screen() {
            self.put("onoff", "on", Data::Bool(r.app.is_some()), c.on.clone());
        }
        if let Some(l) = r.level {
            self.put("volume", "volume", Data::Number(percent(l)), c.volume.clone());
        }
        if let Some(m) = r.muted {
            self.put("volume", "muted", Data::Bool(m), c.muted.clone());
        }
        if self.media_due.is_some() {
            // What the app plays follows in a moment.
            return;
        }
        let media = r.app.as_ref().and(self.media.clone());
        let state = match (&r.app, &media) {
            (None, _) => Some("off"),
            (Some(_), None) => Some("stopped"),
            (Some(_), Some(m)) => m.player.state(),
        };
        if let Some(s) = state {
            self.put("media_playback", "state", Data::Text(s.into()), c.state.clone());
        }
        let text = |v: Option<&String>| v.cloned().map_or(Data::Null, Data::Text);
        let m = media.as_ref();
        self.put(
            "media_playback",
            "title",
            text(m.and_then(|m| m.title.as_ref())),
            None,
        );
        self.put(
            "media_playback",
            "artist",
            text(m.and_then(|m| m.artist.as_ref())),
            None,
        );
        self.put(
            "media_playback",
            "album",
            text(m.and_then(|m| m.album.as_ref())),
            None,
        );
        self.put(
            "media_playback",
            "art",
            text(m.and_then(|m| m.art.as_ref())),
            None,
        );
    }

    // ------------------------------------------------------------ commands

    async fn command(&mut self, p: CommandParams, at: Instant) {
        let deadline = at + Duration::from_millis(p.deadline_ms).min(LONGEST);
        let failed = |e: &str| Operation::new(&p.op, OpState::Failed).error(e);
        if Instant::now() >= deadline {
            self.notifier
                .operation(failed("It waited past its deadline and was not sent."));
            return;
        }
        let Some(r) = self.receiver.clone().filter(|_| self.conn.is_some()) else {
            self.notifier.operation(failed("The device cannot be reached."));
            return;
        };
        if self.pending.len() >= MAX_PENDING {
            self.notifier
                .operation(failed("Too many commands wait for the device's answer."));
            return;
        }
        let plan = match self.plan(&p, &r) {
            Ok(plan) => plan,
            Err(Now::Done(evidence)) => {
                self.notifier
                    .operation(Operation::new(&p.op, OpState::Confirmed).evidence(evidence));
                return;
            }
            Err(Now::Fail(e)) => {
                self.notifier.operation(failed(e.as_str()));
                return;
            }
        };
        let Some(request) = self.request(&plan.to, plan.namespace, plan.payload).await else {
            self.notifier
                .operation(failed("The device could not be reached.").evidence("Sending it failed."));
            return;
        };
        self.pending.push(Pending {
            op: p.op,
            cause: p.cause,
            deadline,
            request,
            answered: false,
            wait: plan.wait,
        });
    }

    /// What a command sends, and what it waits for.
    fn plan(&self, p: &CommandParams, r: &Receiver) -> Result<Plan, Now> {
        let to_receiver = |payload: Value, wait: Wait| Plan {
            namespace: NS_RECEIVER,
            to: RECEIVER.into(),
            payload,
            wait,
        };
        let launch = |wait: Wait| to_receiver(json!({"type": "LAUNCH", "appId": DEFAULT_RECEIVER}), wait);
        let stop = || match &r.app {
            None => Err(Now::Done("Nothing was cast.".into())),
            Some(a) => Ok(to_receiver(
                json!({"type": "STOP", "sessionId": a.session}),
                Wait::App(false),
            )),
        };
        let app_name = r
            .app
            .as_ref()
            .map(|a| a.name.as_str())
            .filter(|n| !n.is_empty())
            .unwrap_or("The app");
        let open: Option<(&String, &Media)> = match (&self.joined, self.media.as_ref()) {
            (Some(t), Some(m)) if r.app.is_some() => Some((t, m)),
            _ => None,
        };
        let session = || match open {
            Some((t, m)) => Ok((t.clone(), m)),
            None => Err(Now::Fail(
                "Nothing is loaded to play: no app plays anything here.".into(),
            )),
        };
        let to_app = |t: String, payload: Value, wait: Wait| Plan {
            namespace: NS_MEDIA,
            to: t,
            payload,
            wait,
        };
        match (p.capability.as_str(), p.command.as_str()) {
            ("volume", "set_volume") => {
                if r.fixed {
                    return Err(Now::Fail(
                        "Its volume is fixed: it follows what the device is connected to.".into(),
                    ));
                }
                let pct = p.args.get("volume").and_then(Data::as_f64).unwrap_or(0.0);
                let level = ((pct.clamp(0.0, 100.0) / 100.0) * 1000.0).round() / 1000.0;
                Ok(to_receiver(
                    json!({"type": "SET_VOLUME", "volume": {"level": level}}),
                    Wait::Level(level),
                ))
            }
            ("volume", "mute") => {
                let m = p.args.get("muted").and_then(Data::as_bool).unwrap_or(true);
                Ok(to_receiver(
                    json!({"type": "SET_VOLUME", "volume": {"muted": m}}),
                    Wait::Muted(m),
                ))
            }
            ("onoff", "turn_on") => match &r.app {
                Some(a) => Err(Now::Done(format!("It already runs {}.", a.name))),
                None => Ok(launch(Wait::App(true))),
            },
            ("onoff", "toggle") if r.app.is_none() => Ok(launch(Wait::App(true))),
            ("onoff", "turn_off" | "toggle") | ("media_playback", "stop") => stop(),
            ("media_playback", "play") => {
                let (t, m) = session()?;
                if m.player == Player::Playing {
                    return Err(Now::Done("It already plays.".into()));
                }
                Ok(to_app(
                    t,
                    json!({"type": "PLAY", "mediaSessionId": m.session}),
                    Wait::Player(&[Player::Playing]),
                ))
            }
            ("media_playback", "pause") => {
                let (t, m) = session()?;
                if m.player == Player::Paused {
                    return Err(Now::Done("It is already paused.".into()));
                }
                if !m.can(CAN_PAUSE) {
                    return Err(Now::Fail(format!("{app_name} cannot pause what it plays.")));
                }
                Ok(to_app(
                    t,
                    json!({"type": "PAUSE", "mediaSessionId": m.session}),
                    Wait::Player(&[Player::Paused]),
                ))
            }
            ("media_playback", c @ ("next" | "previous")) => {
                let (t, m) = session()?;
                let (bit, jump, what) = if c == "next" {
                    (CAN_NEXT, 1, "skip to the next")
                } else {
                    (CAN_PREVIOUS, -1, "go back to the previous")
                };
                if !m.can(bit) {
                    return Err(Now::Fail(format!("{app_name} cannot {what} item.")));
                }
                Ok(to_app(
                    t,
                    json!({"type": "QUEUE_UPDATE", "mediaSessionId": m.session, "jump": jump}),
                    Wait::Answer,
                ))
            }
            ("media_playback", "play_url") => {
                let url = p
                    .args
                    .get("url")
                    .and_then(Data::as_str)
                    .unwrap_or_default()
                    .to_owned();
                match (&r.app, &self.joined) {
                    (Some(a), Some(t)) if a.app_id == DEFAULT_RECEIVER && *t == a.transport => {
                        Ok(to_app(t.clone(), status::load(&url), Wait::Load))
                    }
                    _ => Ok(launch(Wait::Launch(url))),
                }
            }
            (cap, cmd) => Err(Now::Fail(format!("The device has no command {cap}.{cmd}."))),
        }
    }
}
