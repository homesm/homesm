//! One Shelly device: its RPC WebSocket, on which the device pushes every
//! change of its status and every input event; commands sent on the same
//! connection and confirmed by the status the device reports; reconnecting
//! with growing pauses when it goes away.

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_base::{Cause, Data, Quality};
use homesm_modkit::{Notifier, Reply};
use homesm_protocol::{Availability, CommandParams, Device, OpState, Operation, Reading, RpcError, code};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;

use crate::api::{self, CompKind, Expect, Info, OutState, Profile};
use crate::checks;
use crate::probe;
use crate::rpc::{self, Fail, Frame, Secret, Session};

/// Commands waiting for the device's report, at most.
const MAX_PENDING: usize = 16;
/// Requests waiting for the device's answer, at most.
const MAX_INFLIGHT: usize = 32;
/// Events read from one NotifyEvent, at most.
const MAX_EVENTS: usize = 32;
/// A ping when nothing came for this long, and how long a pong may take:
/// a device that lost power closes no connection.
const PING_AFTER: Duration = Duration::from_secs(60);
const PONG_WITHIN: Duration = Duration::from_secs(15);
/// Pauses before connecting again, growing with each failure.
const BACKOFF_S: [u64; 6] = [1, 2, 5, 10, 30, 60];
/// After a missing or refused password, a pause that keeps well clear of
/// the device's guard against guessing (ten failures in ten minutes).
const AUTH_PAUSE: Duration = Duration::from_secs(600);
/// After this many failures in a row the module looks for the device under
/// another address, and again after every `SEARCH_AGAIN` more.
pub const LOST_AFTER: u32 = 3;
const SEARCH_AGAIN: u32 = 20;

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// What the module asks of a device's task.
#[derive(Debug)]
pub enum ToDevice {
    Command {
        params: CommandParams,
        reply: Reply<()>,
    },
    /// The device answers at another address now.
    Host(String),
    /// The device's password changed.
    Secret(Option<Secret>),
    /// A first-generation device's login changed.
    Basic(Option<crate::gen1::Basic>),
    /// A first-generation device's CoIoT report.
    Push(Box<crate::coiot::Message>),
    Stop,
}

/// What a device's task tells the module.
#[derive(Debug)]
pub enum FromDevice {
    /// What the device can do changed: keep it.
    Profile {
        id: String,
        host: String,
        profile: Profile,
        /// A first-generation device's own part of it.
        gen1: Option<Box<crate::gen1::Gen1>>,
    },
    /// The device could not be reached several times in a row.
    Lost { id: String },
    /// The device asks for a password this module does not have or that it
    /// refuses (`true`), or it took the password (`false`).
    Locked { id: String, locked: bool },
}

struct Connected {
    session: Session,
    info: Info,
    config: Value,
    status: Value,
    early: Vec<Value>,
}

/// Reads what a device is, opens its RPC WebSocket and reads its
/// configuration and status.
async fn connect(host: String, mac: String, secret: Option<Secret>, src: String) -> Result<Connected, Fail> {
    let info = match probe::lookup(&host).await.map_err(Fail::Link)? {
        probe::Ident::Rpc(info) => info,
        probe::Ident::Gen1(_) => {
            return Err(Fail::Link(format!("a first-generation device answers at {host}")));
        }
    };
    if info.mac != mac {
        return Err(Fail::Link(format!(
            "another device ({}) answers at {host}",
            api::mac_colons(&info.mac)
        )));
    }
    let mut session = Session::open(&host, src, secret).await?;
    let mut early = Vec::new();
    let config = session.call("Shelly.GetConfig", json!({}), &mut early).await?;
    let status = session.call("Shelly.GetStatus", json!({}), &mut early).await?;
    Ok(Connected {
        session,
        info,
        config,
        status,
        early,
    })
}

#[derive(Debug)]
enum Purpose {
    Command(String),
    Config,
    Status,
}

#[derive(Debug)]
struct Inflight {
    method: String,
    params: Value,
    purpose: Purpose,
    tries: u8,
}

/// An open connection.
struct Link {
    session: Session,
    inflight: HashMap<u64, Inflight>,
    /// A configuration read after a change, waiting for the status that
    /// follows it.
    config: Option<Value>,
    refreshing: bool,
}

#[derive(Debug)]
struct Pending {
    op: String,
    /// The component's key, `switch:0`.
    comp: String,
    expect: Expect,
    toggle: bool,
    cause: Cause,
    deadline: Instant,
    acked: bool,
}

pub struct Shelly {
    id: String,
    mac: String,
    host: String,
    secret: Option<Secret>,
    profile: Profile,
    info: Option<Info>,
    notifier: Notifier,
    events: mpsc::Sender<FromDevice>,
    device: Device,
    /// What each output component shows (one per component of the profile).
    states: HashMap<String, OutState>,
    /// What its components' readings need of their reports before.
    totals: api::Held,
    /// Buttons held down (one per component at most).
    held: HashSet<String>,
    /// The cause of the last command sent to each output component, until
    /// its deadline and fade have passed: what the component reports
    /// meanwhile without naming another source is that command's doing
    /// (one per component at most).
    causes: HashMap<String, (Cause, Instant)>,
    cfg_rev: Option<u64>,
    pending: VecDeque<Pending>,
    failures: u32,
    locked: bool,
    src: String,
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

async fn next_ws(link: &mut Option<Link>) -> Option<Result<Message, tokio_tungstenite::tungstenite::Error>> {
    match link {
        Some(l) => l.session.ws.next().await,
        None => std::future::pending().await,
    }
}

impl Shelly {
    pub fn new(
        id: String,
        mac: String,
        host: String,
        secret: Option<Secret>,
        profile: Profile,
        notifier: Notifier,
        events: mpsc::Sender<FromDevice>,
    ) -> Shelly {
        let device = api::describe(&id, &mac, &profile, Availability::Unknown);
        Shelly {
            id,
            mac,
            host,
            secret,
            profile,
            info: None,
            notifier,
            events,
            device,
            states: HashMap::new(),
            totals: api::Held::default(),
            held: HashSet::new(),
            causes: HashMap::new(),
            cfg_rev: None,
            pending: VecDeque::new(),
            failures: 0,
            locked: false,
            src: format!("homesm-{}", homesm_base::ids::random(8)),
        }
    }

    fn connector(&self) -> BoxFuture<Result<Connected, Fail>> {
        Box::pin(connect(
            self.host.clone(),
            self.mac.clone(),
            self.secret.clone(),
            self.src.clone(),
        ))
    }

    /// Serves the device until the module stops it.
    pub async fn run(mut self, mut rx: mpsc::Receiver<ToDevice>) {
        self.notifier.device(self.device.clone());
        let mut link: Option<Link> = None;
        let mut connecting: Option<BoxFuture<Result<Connected, Fail>>> = Some(self.connector());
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
                            link = Some(self.connected(c));
                            ping_at = Some(Instant::now() + PING_AFTER);
                        }
                        Err(e) => retry_at = Some(self.failed(&e)),
                    }
                }
                _ = sleep_opt(retry_at), if connecting.is_none() && link.is_none() => {
                    retry_at = None;
                    connecting = Some(self.connector());
                }
                msg = next_ws(&mut link) => {
                    ping_at = Some(Instant::now() + PING_AFTER);
                    pong_by = None;
                    let broke = match msg {
                        Some(Ok(Message::Text(t))) => match link.as_mut() {
                            Some(l) => self.frame(t.as_str(), l).await,
                            None => false,
                        },
                        Some(Ok(Message::Close(_))) | Some(Err(_)) | None => true,
                        Some(Ok(_)) => false,
                    };
                    if broke {
                        link = None;
                        ping_at = None;
                        retry_at = Some(self.failed(&Fail::Link("the connection closed".into())));
                    }
                }
                _ = sleep_opt(ping_at), if link.is_some() => {
                    ping_at = None;
                    pong_by = Some(Instant::now() + PONG_WITHIN);
                    if let Some(l) = link.as_mut()
                        && l.session.ws.send(Message::Ping(Default::default())).await.is_err()
                    {
                        link = None;
                        pong_by = None;
                        retry_at = Some(self.failed(&Fail::Link("the connection broke".into())));
                    }
                }
                _ = sleep_opt(pong_by), if link.is_some() => {
                    pong_by = None;
                    link = None;
                    retry_at = Some(self.failed(&Fail::Link("no answer to a ping".into())));
                }
                _ = sleep_opt(expire_at) => self.expire(link.as_mut()),
                m = rx.recv() => match m {
                    Some(ToDevice::Command { params, reply }) => {
                        if self.command(params, reply, &mut link).await {
                            link = None;
                            retry_at = Some(self.failed(&Fail::Link("sending failed".into())));
                        }
                    }
                    Some(ToDevice::Host(host)) => {
                        if host != self.host {
                            tracing::info!("{} answers at {host} now", self.id);
                            self.host = host;
                            if link.is_none() && connecting.is_none() {
                                retry_at = None;
                                connecting = Some(self.connector());
                            }
                        }
                    }
                    Some(ToDevice::Secret(secret)) => {
                        self.secret = secret;
                        if link.is_none() && connecting.is_none() {
                            retry_at = None;
                            connecting = Some(self.connector());
                        }
                    }
                    Some(ToDevice::Basic(_) | ToDevice::Push(_)) => {}
                    Some(ToDevice::Stop) | None => {
                        if let Some(mut l) = link.take() {
                            let _ = l.session.ws.close(None).await;
                        }
                        return;
                    }
                },
            }
        }
    }

    /// Reports the device unreachable; returns when to try again.
    fn failed(&mut self, why: &Fail) -> Instant {
        self.failures += 1;
        if self.failures == 1 || self.device.availability != Availability::Offline {
            tracing::warn!("{} at {}: {why}", self.id, self.host);
        }
        self.set_availability(Availability::Offline);
        for p in self.pending.drain(..) {
            self.notifier.operation(
                Operation::new(&p.op, OpState::Unknown)
                    .evidence(format!("The device went away before it answered ({why}).")),
            );
        }
        if self.failures >= LOST_AFTER && (self.failures - LOST_AFTER).is_multiple_of(SEARCH_AGAIN) {
            let _ = self.events.try_send(FromDevice::Lost { id: self.id.clone() });
        }
        if matches!(why, Fail::Auth(_)) {
            self.set_locked(true);
            return Instant::now() + AUTH_PAUSE;
        }
        let i = (self.failures as usize)
            .saturating_sub(1)
            .min(BACKOFF_S.len() - 1);
        Instant::now() + Duration::from_secs(BACKOFF_S[i])
    }

    fn set_locked(&mut self, locked: bool) {
        if self.locked != locked {
            self.locked = locked;
            let _ = self.events.try_send(FromDevice::Locked {
                id: self.id.clone(),
                locked,
            });
        }
    }

    fn set_availability(&mut self, a: Availability) {
        if self.device.availability != a {
            self.device.availability = a;
            self.notifier.availability(&self.id, a);
        }
    }

    fn connected(&mut self, c: Connected) -> Link {
        self.failures = 0;
        self.set_locked(false);
        let mut profile = Profile::build(&c.info, &c.config, &c.status);
        if profile.components.is_empty() && !self.profile.components.is_empty() {
            // A device that says nothing of its parts (a sleeping sensor
            // between wake-ups) keeps the ones it had.
            profile.components = self.profile.components.clone();
        }
        self.set_profile(profile);
        self.info = Some(c.info);
        self.cfg_rev = c.status["sys"]["cfg_rev"].as_u64();
        self.states.clear();
        self.held.clear();
        self.causes.clear();
        self.set_availability(Availability::Online);
        self.status(&c.status);
        for e in &c.early {
            self.input_events(e);
        }
        Link {
            session: c.session,
            inflight: HashMap::new(),
            config: None,
            refreshing: false,
        }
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
        let _ = self.events.try_send(FromDevice::Profile {
            id: self.id.clone(),
            host: self.host.clone(),
            profile: self.profile.clone(),
            gen1: None,
        });
    }

    fn reading(&self, part: &str, capability: &str, value: &str, data: Data, cause: Option<Cause>) {
        let quality = if data.is_null() {
            Quality::Unavailable
        } else {
            Quality::Fresh
        };
        self.notifier.reading(
            Reading::new(self.id.clone(), part, capability, value, data)
                .quality(quality)
                .cause(cause),
        );
    }

    /// A frame from the device. Returns true when the connection broke.
    async fn frame(&mut self, text: &str, l: &mut Link) -> bool {
        let Some(f) = rpc::parse(text) else {
            return false;
        };
        match f {
            Frame::Notify { method, params } => {
                let changed = match method.as_str() {
                    "NotifyStatus" | "NotifyFullStatus" => self.status(&params),
                    "NotifyEvent" => self.input_events(&params),
                    _ => false,
                };
                if changed {
                    return self.refresh(l).await;
                }
                false
            }
            Frame::Result { id, result } => {
                self.result(id, result, l);
                false
            }
            Frame::Error { id, code, message } => self.error(id, code, message, l).await,
        }
    }

    /// A status, whole or the part that changed. Returns true when the
    /// device's configuration changed.
    fn status(&mut self, params: &Value) -> bool {
        let Some(obj) = params.as_object() else {
            return false;
        };
        let mut changed = false;
        for (key, delta) in obj {
            match key.as_str() {
                "ts" => {}
                "wifi" => {
                    if self.profile.signal
                        && let Some(d) = api::signal(delta)
                    {
                        self.reading(api::DEVICE_PART, "signal", "strength", d, None);
                    }
                }
                "sys" => {
                    if let Some(rev) = delta["cfg_rev"].as_u64() {
                        changed |= self.cfg_rev.is_some_and(|r| r != rev);
                        self.cfg_rev = Some(rev);
                    }
                }
                _ => self.component(key, delta),
            }
        }
        changed
    }

    fn component(&mut self, key: &str, delta: &Value) {
        let Some(c) = self.profile.comp(key).cloned() else {
            return;
        };
        let mut confirmed = Vec::new();
        let mut cause = None;
        if c.kind.has_state() {
            let state = self.states.entry(key.to_owned()).or_default();
            state.apply(delta);
            let state = state.clone();
            let has_output = delta.get("output").is_some();
            let mut i = 0;
            while i < self.pending.len() {
                let p = &self.pending[i];
                let met = if p.comp != key {
                    None
                } else if p.expect.is_empty() {
                    // A toggle sent while the state was not known: the next
                    // report of the output confirms it.
                    has_output.then_some(false)
                } else {
                    p.expect.met(&state)
                };
                match met {
                    Some(fading) => {
                        if let Some(p) = self.pending.remove(i) {
                            cause.get_or_insert_with(|| p.cause.clone());
                            confirmed.push((p, fading));
                        }
                    }
                    None => i += 1,
                }
            }
            // A report that names another source (a button, a timer, the
            // cloud) is not a command's; one that names none, or this
            // connection, during a command's time is that command's.
            match delta["source"].as_str() {
                Some(s) if !s.eq_ignore_ascii_case("ws_in") => {
                    self.causes.remove(key);
                }
                _ => {
                    if cause.is_none()
                        && let Some((c, until)) = self.causes.get(key)
                        && *until > Instant::now()
                    {
                        cause = Some(c.clone());
                    }
                }
            }
        }
        for r in api::readings_held(&c, delta, &mut self.totals) {
            self.reading(&r.part, r.capability, r.value, r.data, cause.clone());
        }
        for (p, fading) in confirmed {
            self.confirm(&p, fading);
        }
    }

    fn confirm(&self, p: &Pending, fading: bool) {
        let words = p.expect.words();
        let evidence = match (fading, words.is_empty()) {
            (true, _) => format!("The device reported that it is fading to {words}."),
            (false, true) => "The device reported its new state.".to_owned(),
            (false, false) => format!("The device reported {words}."),
        };
        self.notifier
            .operation(Operation::new(&p.op, OpState::Confirmed).evidence(evidence));
    }

    /// Input events. Returns true when the device's configuration changed.
    fn input_events(&mut self, params: &Value) -> bool {
        let mut changed = false;
        let Some(events) = params["events"].as_array() else {
            return false;
        };
        for e in events.iter().take(MAX_EVENTS) {
            let comp = e["component"].as_str().unwrap_or_default();
            let event = e["event"].as_str().unwrap_or_default();
            if event == "config_changed" {
                changed = true;
                continue;
            }
            let Some(c) = self.profile.comp(comp) else {
                continue;
            };
            if c.kind != CompKind::Button {
                continue;
            }
            let part = c.part();
            let mut held = self.held.contains(comp);
            let mapped = api::button_event(event, &mut held);
            if held {
                self.held.insert(comp.to_owned());
            } else {
                self.held.remove(comp);
            }
            if let Some((name, count)) = mapped {
                self.notifier
                    .event(&self.id, &part, "button", name, api::event_data(count));
            }
        }
        changed
    }

    /// Reads the configuration and the status again, after a change of the
    /// configuration. Returns true when the connection broke.
    async fn refresh(&mut self, l: &mut Link) -> bool {
        if l.refreshing || l.inflight.len() + 2 > MAX_INFLIGHT {
            return false;
        }
        l.refreshing = true;
        for (method, purpose) in [
            ("Shelly.GetConfig", Purpose::Config),
            ("Shelly.GetStatus", Purpose::Status),
        ] {
            let params = json!({});
            match l.session.send(method, &params).await {
                Ok(id) => {
                    l.inflight.insert(
                        id,
                        Inflight {
                            method: method.into(),
                            params,
                            purpose,
                            tries: 0,
                        },
                    );
                }
                Err(_) => return true,
            }
        }
        false
    }

    fn result(&mut self, id: u64, result: Value, l: &mut Link) {
        let Some(f) = l.inflight.remove(&id) else {
            return;
        };
        match f.purpose {
            Purpose::Command(op) => {
                let Some(i) = self.pending.iter().position(|p| p.op == op) else {
                    return;
                };
                let p = &mut self.pending[i];
                p.acked = true;
                if p.toggle
                    && p.expect.output.is_none()
                    && let Some(was) = result["was_on"].as_bool()
                {
                    p.expect.output = Some(!was);
                }
                // A state that was already the target is not reported again.
                let state = self.states.get(&p.comp).cloned().unwrap_or_default();
                if !p.expect.is_empty()
                    && let Some(fading) = p.expect.met(&state)
                    && let Some(p) = self.pending.remove(i)
                {
                    self.confirm(&p, fading);
                }
            }
            Purpose::Config => l.config = Some(result),
            Purpose::Status => {
                l.refreshing = false;
                if let (Some(config), Some(info)) = (l.config.take(), self.info.clone()) {
                    self.set_profile(Profile::build(&info, &config, &result));
                }
                self.cfg_rev = result["sys"]["cfg_rev"].as_u64().or(self.cfg_rev);
                self.status(&result);
            }
        }
    }

    /// An error answer. Returns true when the connection broke.
    async fn error(&mut self, id: Option<u64>, code: i64, message: String, l: &mut Link) -> bool {
        let Some(id) = id else {
            return false;
        };
        let Some(mut f) = l.inflight.remove(&id) else {
            return false;
        };
        if code == 401 {
            let retry = if rpc::may_retry(f.tries, &message) {
                l.session.challenge(&message)
            } else {
                Err(rpc::refused())
            };
            match retry {
                Ok(()) => {
                    f.tries += 1;
                    return match l.session.send(&f.method, &f.params).await {
                        Ok(id) => {
                            l.inflight.insert(id, f);
                            false
                        }
                        Err(_) => true,
                    };
                }
                Err(e) => {
                    tracing::warn!("{}: {e}", self.id);
                    self.set_locked(true);
                    if let Purpose::Command(op) = &f.purpose {
                        self.fail_op(
                            op,
                            "The device asks for a password it did not get; add it again with its password.",
                        );
                    }
                    if matches!(f.purpose, Purpose::Status) {
                        l.refreshing = false;
                    }
                    return false;
                }
            }
        }
        match f.purpose {
            Purpose::Command(op) => {
                self.fail_op(
                    &op,
                    &format!("The device refused the command: {message} ({code})."),
                );
            }
            Purpose::Config | Purpose::Status => {
                tracing::warn!("{}: {} failed: {message} ({code})", self.id, f.method);
                l.refreshing = false;
                l.config = None;
            }
        }
        false
    }

    fn fail_op(&mut self, op: &str, error: &str) {
        if let Some(i) = self.pending.iter().position(|p| p.op == op)
            && let Some(p) = self.pending.remove(i)
        {
            self.notifier
                .operation(Operation::new(&p.op, OpState::Failed).error(error));
        }
    }

    fn expire(&mut self, link: Option<&mut Link>) {
        let now = Instant::now();
        while let Some(i) = self.pending.iter().position(|p| p.deadline <= now) {
            if let Some(p) = self.pending.remove(i) {
                let on_the_way = self.states.get(&p.comp).and_then(|s| p.expect.on_the_way(s));
                let update = if let Some(doing) = on_the_way {
                    // A cover takes longer than most deadlines.
                    Operation::new(&p.op, OpState::Sent).evidence(format!(
                        "The device reported that it is {doing}, but had not arrived by the deadline."
                    ))
                } else if p.acked {
                    Operation::new(&p.op, OpState::Sent).evidence(
                        "The device took the command but did not report the new state before the deadline.",
                    )
                } else {
                    Operation::new(&p.op, OpState::Unknown)
                        .evidence("The device did not answer before the deadline.")
                };
                self.notifier.operation(update);
            }
        }
        if let Some(l) = link {
            // Answers to commands that have ended are not waited for.
            let pending = &self.pending;
            l.inflight.retain(|_, f| match &f.purpose {
                Purpose::Command(op) => pending.iter().any(|p| &p.op == op),
                _ => true,
            });
        }
    }

    /// Checks a command and sends it. Returns true when the connection
    /// broke while sending.
    async fn command(&mut self, p: CommandParams, reply: Reply<()>, link: &mut Option<Link>) -> bool {
        let inflight = link.as_ref().map_or(0, |l| l.inflight.len());
        let planned = checks::check(&self.device.parts, &p)
            .and_then(|()| {
                if p.deadline_ms == 0 {
                    Err(RpcError::new(code::DEADLINE_PASSED, "the deadline has passed"))
                } else if self.pending.len() >= MAX_PENDING || inflight >= MAX_INFLIGHT {
                    Err(RpcError::new(
                        code::BUSY,
                        "the device has too many commands waiting",
                    ))
                } else {
                    Ok(())
                }
            })
            .and_then(|()| {
                let c = self.profile.comp_of_part(&p.part).ok_or_else(|| {
                    RpcError::new(
                        code::UNSUPPORTED_COMMAND,
                        format!("part {} takes no commands", p.part),
                    )
                })?;
                Ok((c.key(), api::plan(c, &p)?))
            });
        let (key, mut plan) = match planned {
            Ok(x) => x,
            Err(e) => {
                let _ = reply.send(Err(e));
                return false;
            }
        };
        let _ = reply.send(Ok(()));
        let Some(l) = link.as_mut() else {
            self.notifier.operation(
                Operation::new(&p.op, OpState::Failed)
                    .error(format!("The device at {} cannot be reached.", self.host)),
            );
            return false;
        };
        if plan.toggle {
            plan.expect.output = self.states.get(&key).and_then(|s| s.output).map(|o| !o);
        }
        let fade = plan.params["transition_duration"]
            .as_f64()
            .map_or(Duration::ZERO, |s| Duration::from_millis((s * 1000.0) as u64));
        match l.session.send(&plan.method, &plan.params).await {
            Ok(id) => {
                l.inflight.insert(
                    id,
                    Inflight {
                        method: plan.method,
                        params: plan.params,
                        purpose: Purpose::Command(p.op.clone()),
                        tries: 0,
                    },
                );
                let deadline = Instant::now() + Duration::from_millis(p.deadline_ms.min(600_000));
                self.causes
                    .insert(key.clone(), (p.cause.clone(), deadline + fade));
                self.pending.push_back(Pending {
                    op: p.op,
                    comp: key,
                    expect: plan.expect,
                    toggle: plan.toggle,
                    cause: p.cause,
                    deadline,
                    acked: false,
                });
                false
            }
            Err(_) => {
                self.notifier.operation(
                    Operation::new(&p.op, OpState::Failed).error("The connection to the device broke."),
                );
                true
            }
        }
    }
}
