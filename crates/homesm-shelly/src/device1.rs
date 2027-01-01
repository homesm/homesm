//! One first-generation Shelly device. Its changes arrive as CoIoT reports,
//! which the module passes on; nothing is asked of the device to learn its
//! state. Commands are HTTP requests, one at a time (the device's web server
//! serves one connection at a time), confirmed by the state the device
//! answers with or reports by CoIoT. A device on mains power is read once
//! over HTTP when the module starts and after its settings change; a device
//! on batteries only after its settings change, while it is awake.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use homesm_base::{Cause, Data, Quality};
use homesm_modkit::{Notifier, Reply};
use homesm_protocol::{Availability, CommandParams, Device, OpState, Operation, Reading, RpcError, code};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::api::{self, Expect, OutState, Profile};
use crate::checks;
use crate::coiot::Message;
use crate::device::{FromDevice, ToDevice};
use crate::gen1::{self, Basic, Gen1, Info1, Press, Report};
use crate::http;

/// Commands waiting for the device's report, at most.
const MAX_PENDING: usize = 16;
/// HTTP requests waiting their turn, at most.
const MAX_JOBS: usize = 16;
/// `/shelly`; `/settings`, `/status`, `/cit/d` and a command's answer.
const MAX_INFO_BYTES: usize = 8 * 1024;
const MAX_ANSWER_BYTES: usize = 32 * 1024;
/// A device not heard from for twice its stated period, and at least this
/// long, is offline.
pub const MIN_SILENCE: Duration = Duration::from_secs(30);

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// Why a request failed.
#[derive(Debug, Clone, PartialEq)]
pub enum Fail {
    /// The device refused the login, or asked for one it did not get.
    Auth,
    Other(String),
}

impl From<std::io::Error> for Fail {
    fn from(e: std::io::Error) -> Fail {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            Fail::Auth
        } else {
            Fail::Other(e.to_string())
        }
    }
}

/// Everything the device says about itself over HTTP.
#[derive(Debug, Clone)]
pub struct Fresh {
    pub info: Info1,
    pub settings: Value,
    pub status: Value,
    pub desc: Value,
}

/// Reads `/shelly`, then with the login `/settings`, `/status` and the
/// CoIoT description `/cit/d`, which firmware 1.10 and later serve.
pub async fn read(host: &str, auth: Option<&str>) -> Result<Fresh, Fail> {
    let v = http::get_json(host, "/shelly", MAX_INFO_BYTES).await?;
    let info = Info1::parse(&v)
        .ok_or_else(|| Fail::Other(format!("{host} answered, but not as a first-generation Shelly")))?;
    let settings = http::get_json_as(host, "/settings", MAX_ANSWER_BYTES, auth).await?;
    let status = http::get_json_as(host, "/status", MAX_ANSWER_BYTES, auth).await?;
    let desc = match http::get_json_as(host, "/cit/d", MAX_ANSWER_BYTES, auth).await {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(Fail::Other(format!(
                "its firmware {} is older than 1.10, which this module needs; update it in the device's web page",
                info.version()
            )));
        }
        Err(e) => return Err(e.into()),
    };
    Ok(Fresh {
        info,
        settings,
        status,
        desc,
    })
}

enum Job {
    Refresh,
    Command { op: String, key: String, path: String },
}

enum Done {
    Refreshed(Box<Result<Fresh, Fail>>),
    Answered {
        op: String,
        key: String,
        result: Result<Value, Fail>,
    },
}

#[derive(Debug)]
struct Pending {
    op: String,
    key: String,
    expect: Expect,
    cause: Cause,
    deadline: Instant,
    acked: bool,
}

pub struct Shelly1 {
    id: String,
    mac: String,
    host: String,
    basic: Option<Basic>,
    profile: Profile,
    gen1: Gen1,
    notifier: Notifier,
    events: mpsc::Sender<FromDevice>,
    device: Device,
    /// What each output component shows (one per component).
    states: HashMap<String, OutState>,
    /// What its components' readings need of their reports before.
    totals: api::Held,
    /// Each button's count of events (one per button).
    counts: HashMap<String, u64>,
    /// The count of changes to its settings.
    config: Option<u64>,
    /// The cause of the last command to each output component, until its
    /// deadline and fade have passed (one per component).
    causes: HashMap<String, (Cause, Instant)>,
    pending: VecDeque<Pending>,
    jobs: VecDeque<Job>,
    /// When the device is offline unless it reports first.
    silent_at: Option<Instant>,
    /// The shortest silence that makes it offline.
    floor: Duration,
    locked: bool,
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

impl Shelly1 {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        mac: String,
        host: String,
        basic: Option<Basic>,
        profile: Profile,
        gen1: Gen1,
        notifier: Notifier,
        events: mpsc::Sender<FromDevice>,
    ) -> Shelly1 {
        let device = api::describe(&id, &mac, &profile, Availability::Unknown);
        Shelly1 {
            id,
            mac,
            host,
            basic,
            profile,
            gen1,
            notifier,
            events,
            device,
            states: HashMap::new(),
            totals: api::Held::default(),
            counts: HashMap::new(),
            config: None,
            causes: HashMap::new(),
            pending: VecDeque::new(),
            jobs: VecDeque::new(),
            silent_at: None,
            floor: MIN_SILENCE,
            locked: false,
        }
    }

    /// The shortest silence that makes the device offline (shorter in tests).
    pub fn with_floor(mut self, floor: Duration) -> Shelly1 {
        self.floor = floor;
        self
    }

    /// How long the device may stay silent before it counts as offline.
    fn window(&self, validity: Option<Duration>) -> Duration {
        let period = validity.unwrap_or(Duration::from_secs(u64::from(self.gen1.period_s)));
        (period * 2).max(self.floor)
    }

    /// Serves the device until the module stops it.
    pub async fn run(mut self, mut rx: mpsc::Receiver<ToDevice>) {
        self.notifier.device(self.device.clone());
        if !self.gen1.sleeps {
            self.jobs.push_back(Job::Refresh);
        }
        self.silent_at = Some(Instant::now() + self.window(None));
        let mut busy: Option<BoxFuture<Done>> = None;
        loop {
            if busy.is_none() {
                busy = self.next_job();
            }
            let expire_at = self.pending.iter().map(|p| p.deadline).min();
            tokio::select! {
                d = opt(&mut busy) => {
                    busy = None;
                    self.done(d);
                }
                _ = sleep_opt(self.silent_at) => {
                    self.silent_at = None;
                    if self.device.availability != Availability::Offline {
                        tracing::warn!("{} sent no report within its period", self.id);
                    }
                    self.set_availability(Availability::Offline);
                }
                _ = sleep_opt(expire_at) => self.expire(),
                m = rx.recv() => match m {
                    Some(ToDevice::Command { params, reply }) => self.command(params, reply),
                    Some(ToDevice::Push(m)) => self.push(&m),
                    Some(ToDevice::Host(host)) => {
                        if host != self.host {
                            tracing::info!("{} answers at {host} now", self.id);
                            self.host = host;
                        }
                    }
                    Some(ToDevice::Basic(basic)) => {
                        self.basic = basic;
                        self.set_locked(false);
                        if !self.gen1.sleeps {
                            self.refresh();
                        }
                    }
                    Some(ToDevice::Secret(_)) => {}
                    Some(ToDevice::Stop) | None => return,
                },
            }
        }
    }

    fn refresh(&mut self) {
        if !self.jobs.iter().any(|j| matches!(j, Job::Refresh)) && self.jobs.len() < MAX_JOBS {
            self.jobs.push_back(Job::Refresh);
        }
    }

    /// The next HTTP request: a command whose deadline has passed is never
    /// sent.
    fn next_job(&mut self) -> Option<BoxFuture<Done>> {
        loop {
            let job = self.jobs.pop_front()?;
            let host = self.host.clone();
            let auth = self.basic.as_ref().map(Basic::header);
            match job {
                Job::Refresh => {
                    return Some(Box::pin(async move {
                        Done::Refreshed(Box::new(read(&host, auth.as_deref()).await))
                    }));
                }
                Job::Command { op, key, path } => {
                    if !self.pending.iter().any(|p| p.op == op) {
                        continue;
                    }
                    return Some(Box::pin(async move {
                        let result = http::get_json_as(&host, &path, MAX_ANSWER_BYTES, auth.as_deref())
                            .await
                            .map_err(Fail::from);
                        Done::Answered { op, key, result }
                    }));
                }
            }
        }
    }

    fn set_availability(&mut self, a: Availability) {
        if self.device.availability != a {
            self.device.availability = a;
            self.notifier.availability(&self.id, a);
        }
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

    fn set_profile(&mut self, profile: Profile, gen1: Gen1) {
        if profile == self.profile && gen1 == self.gen1 {
            return;
        }
        self.profile = profile;
        self.gen1 = gen1;
        let device = api::describe(&self.id, &self.mac, &self.profile, self.device.availability);
        if device != self.device {
            self.device = device;
            self.notifier.device(self.device.clone());
        }
        let _ = self.events.try_send(FromDevice::Profile {
            id: self.id.clone(),
            host: self.host.clone(),
            profile: self.profile.clone(),
            gen1: Some(Box::new(self.gen1.clone())),
        });
    }

    /// A CoIoT report.
    fn push(&mut self, m: &Message) {
        let Ok(payload) = serde_json::from_slice::<Value>(&m.payload) else {
            return;
        };
        self.silent_at = Some(Instant::now() + self.window(m.validity));
        self.set_availability(Availability::Online);
        let r = gen1::coiot_report(&self.gen1, &payload);
        self.report(r, true);
    }

    /// What a report says. Button events come only from reports pushed by
    /// the device; a status read over HTTP only sets where their counts are.
    fn report(&mut self, r: Report, pushed: bool) {
        for (key, delta) in r.deltas {
            self.component(&key, &Value::Object(delta));
        }
        for p in r.presses {
            self.press(p, pushed);
        }
        if let Some(c) = r.config {
            if self.config.is_some_and(|x| x != c) {
                tracing::info!("{}: its settings changed", self.id);
                self.refresh();
            }
            self.config = Some(c);
        }
    }

    fn press(&mut self, p: Press, pushed: bool) {
        let Some(c) = self.profile.comp(&p.key) else {
            return;
        };
        let part = c.part();
        let last = self.counts.insert(p.key, p.count);
        if pushed
            && last.is_some_and(|l| l != p.count)
            && let Some((name, count)) = gen1::press_event(&p.event)
        {
            self.notifier
                .event(&self.id, &part, "button", name, api::event_data(count));
        }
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

    /// A component's reported state: its readings, and the commands it
    /// confirms.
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
                let met = if p.key != key {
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
            if cause.is_none()
                && let Some((c, until)) = self.causes.get(key)
                && *until > Instant::now()
            {
                cause = Some(c.clone());
            }
        }
        for r in api::readings_held(&c, delta, &mut self.totals) {
            self.reading(&r.part, r.capability, r.value, r.data, cause.clone());
        }
        for (p, fading) in confirmed {
            let words = p.expect.words();
            let evidence = match (fading, words.is_empty()) {
                (true, _) => format!("The device reported that it is fading to {words}."),
                (false, true) => "The device reported its new state.".to_owned(),
                (false, false) => format!("The device reported {words}."),
            };
            self.notifier
                .operation(Operation::new(&p.op, OpState::Confirmed).evidence(evidence));
        }
    }

    fn done(&mut self, d: Done) {
        match d {
            Done::Refreshed(r) => match *r {
                Ok(f) => {
                    if f.info.mac != self.mac {
                        tracing::warn!("{}: another device answers at {}", self.id, self.host);
                        return;
                    }
                    self.set_locked(false);
                    let (profile, gen1) = gen1::build(&f.info, &f.settings, &f.status, &f.desc);
                    self.set_profile(profile, gen1);
                    self.set_availability(Availability::Online);
                    self.silent_at = Some(Instant::now() + self.window(None));
                    let r = gen1::status_report(&self.profile, &f.status);
                    self.report(r, false);
                }
                Err(Fail::Auth) => {
                    tracing::warn!("{}: the device refuses its login", self.id);
                    self.set_locked(true);
                }
                Err(Fail::Other(why)) => {
                    tracing::warn!("{} at {}: {why}", self.id, self.host);
                    if self.device.availability == Availability::Unknown {
                        self.set_availability(Availability::Offline);
                    }
                }
            },
            Done::Answered { op, key, result } => match result {
                Ok(v) => {
                    if let Some(p) = self.pending.iter_mut().find(|p| p.op == op) {
                        p.acked = true;
                    }
                    if let Some(c) = self.profile.comp(&key).cloned() {
                        let delta = gen1::answer_delta(&c, &v);
                        self.set_availability(Availability::Online);
                        self.component(&key, &Value::Object(delta));
                    }
                }
                Err(Fail::Auth) => {
                    self.set_locked(true);
                    self.fail_op(
                        &op,
                        "The device refused its login; add it again with its user name and password.",
                    );
                }
                Err(Fail::Other(why)) => {
                    self.fail_op(&op, &format!("The device did not take the command: {why}."));
                }
            },
        }
    }

    fn fail_op(&mut self, op: &str, error: &str) {
        if let Some(i) = self.pending.iter().position(|p| p.op == op)
            && let Some(p) = self.pending.remove(i)
        {
            self.notifier
                .operation(Operation::new(&p.op, OpState::Failed).error(error));
        }
    }

    fn expire(&mut self) {
        let now = Instant::now();
        while let Some(i) = self.pending.iter().position(|p| p.deadline <= now) {
            if let Some(p) = self.pending.remove(i) {
                let on_the_way = self.states.get(&p.key).and_then(|s| p.expect.on_the_way(s));
                let update = if let Some(doing) = on_the_way {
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
    }

    /// Checks a command and queues its request.
    fn command(&mut self, p: CommandParams, reply: Reply<()>) {
        let planned = checks::check(&self.device.parts, &p)
            .and_then(|()| {
                if p.deadline_ms == 0 {
                    Err(RpcError::new(code::DEADLINE_PASSED, "the deadline has passed"))
                } else if self.pending.len() >= MAX_PENDING || self.jobs.len() >= MAX_JOBS {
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
                let plan = api::plan(c, &p)?;
                let path = gen1::request(&self.gen1, c, &plan).ok_or_else(|| {
                    RpcError::new(
                        code::UNSUPPORTED_COMMAND,
                        format!("a first-generation Shelly has no {}.{}", p.capability, p.command),
                    )
                })?;
                Ok((c.key(), plan, path))
            });
        let (key, mut plan, path) = match planned {
            Ok(x) => x,
            Err(e) => {
                let _ = reply.send(Err(e));
                return;
            }
        };
        let _ = reply.send(Ok(()));
        if plan.toggle {
            plan.expect.output = self.states.get(&key).and_then(|s| s.output).map(|o| !o);
        }
        let fade = plan.params["transition_duration"]
            .as_f64()
            .map_or(Duration::ZERO, |s| Duration::from_millis((s * 1000.0) as u64));
        let deadline = Instant::now() + Duration::from_millis(p.deadline_ms.min(600_000));
        self.causes
            .insert(key.clone(), (p.cause.clone(), deadline + fade));
        self.pending.push_back(Pending {
            op: p.op.clone(),
            key: key.clone(),
            expect: plan.expect,
            cause: p.cause,
            deadline,
            acked: false,
        });
        self.jobs.push_back(Job::Command { op: p.op, key, path });
    }
}
