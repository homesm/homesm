//! One Tasmota device. It is read over HTTP with `Status 0` when the module
//! starts it; from then on its state comes over MQTT when it uses the
//! broker set in this module, and is otherwise read over HTTP on an exact
//! timer (`State`, and `Status 10` when it has sensors or an energy meter).
//! Commands are HTTP requests, one at a time, confirmed by the state the
//! device answers with or reports next.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::time::Duration;

use bytes::Bytes;
use homesm_base::{Cause, Quality};
use homesm_modkit::{Notifier, Reply};
use homesm_protocol::{Availability, CommandParams, Device, OpState, Operation, Reading, RpcError, code};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::api::{self, Expect, Profile, Read, Shown};
use crate::checks;
use crate::http;

/// How often a device whose state does not come over MQTT is read.
pub const POLL: Duration = Duration::from_secs(30);
/// After a failed read, the next one this soon.
const RETRY: Duration = Duration::from_secs(5);
/// A device is offline after this many failed reads in a row.
const OFFLINE_AFTER: u32 = 2;
/// Commands waiting for the device's report, and HTTP requests waiting
/// their turn, at most.
const MAX_PENDING: usize = 16;
const MAX_JOBS: usize = 16;

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// What the module asks of a device's task.
#[derive(Debug)]
pub enum ToDevice {
    Command {
        params: CommandParams,
        reply: Reply<()>,
    },
    /// A message on one of its MQTT topics: its prefix (`stat`, `tele`),
    /// its last level (`STATE`, `POWER1`) and what it says.
    Mqtt {
        prefix: String,
        last: String,
        payload: Bytes,
    },
    /// Its state comes over MQTT now (`true`), or is read over HTTP.
    Pushed(bool),
    Host(String),
    Password(Option<String>),
    Stop,
}

/// What a device's task tells the module.
#[derive(Debug)]
pub enum FromDevice {
    /// What the device can do changed: keep it.
    Profile { id: String, profile: Box<Profile> },
    /// The device refuses its web password (`true`), or took it.
    Locked { id: String, locked: bool },
}

enum Job {
    Refresh,
    Poll,
    Command { op: String, command: String },
}

enum Done {
    Refreshed(io::Result<(Value, Option<String>)>),
    Polled(io::Result<(Value, Option<Value>)>),
    Answered {
        op: String,
        command: String,
        result: io::Result<Value>,
    },
}

#[derive(Debug)]
struct Pending {
    op: String,
    part: String,
    expect: Expect,
    cause: Cause,
    deadline: Instant,
    acked: bool,
}

pub struct Tasmota {
    id: String,
    mac: String,
    host: String,
    password: Option<String>,
    profile: Profile,
    notifier: Notifier,
    events: mpsc::Sender<FromDevice>,
    device: Device,
    shown: Shown,
    pending: VecDeque<Pending>,
    jobs: VecDeque<Job>,
    /// Its state comes over MQTT.
    pushed: bool,
    interval: Duration,
    next_poll: Option<Instant>,
    failures: u32,
    locked: bool,
    /// `Status 0` was read since the task started.
    fresh: bool,
    /// The cause of the last command to each part, until its deadline.
    causes: HashMap<String, (Cause, Instant)>,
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

/// `Status 0`, and `FullTopic`, which says whether its topics are the
/// default ones.
async fn refresh(host: String, password: Option<String>) -> io::Result<(Value, Option<String>)> {
    let status = http::command(&host, password.as_deref(), "Status 0").await?;
    if !status["StatusNET"].is_object() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the answer is not Tasmota's",
        ));
    }
    let full = http::command(&host, password.as_deref(), "FullTopic")
        .await
        .ok()
        .and_then(|v| v["FullTopic"].as_str().map(str::to_owned));
    Ok((status, full))
}

/// `State`, and `Status 10` when it has sensors.
async fn poll(host: String, password: Option<String>, sensors: bool) -> io::Result<(Value, Option<Value>)> {
    let state = http::command(&host, password.as_deref(), "State").await?;
    let sns = if sensors {
        let v = http::command(&host, password.as_deref(), "Status 10").await?;
        Some(v["StatusSNS"].clone())
    } else {
        None
    };
    Ok((state, sns))
}

impl Tasmota {
    pub fn new(
        id: String,
        mac: String,
        host: String,
        password: Option<String>,
        profile: Profile,
        notifier: Notifier,
        events: mpsc::Sender<FromDevice>,
    ) -> Tasmota {
        let device = api::describe(&id, &mac, &profile, Availability::Unknown);
        Tasmota {
            id,
            mac,
            host,
            password,
            profile,
            notifier,
            events,
            device,
            shown: Shown::default(),
            pending: VecDeque::new(),
            jobs: VecDeque::new(),
            pushed: false,
            interval: POLL,
            next_poll: None,
            failures: 0,
            locked: false,
            fresh: false,
            causes: HashMap::new(),
        }
    }

    /// Reads it this often (shorter in tests).
    pub fn with_interval(mut self, interval: Duration) -> Tasmota {
        self.interval = interval;
        self
    }

    /// Serves the device until the module stops it.
    pub async fn run(mut self, mut rx: mpsc::Receiver<ToDevice>) {
        self.notifier.device(self.device.clone());
        self.jobs.push_back(Job::Refresh);
        let mut busy: Option<BoxFuture<Done>> = None;
        loop {
            if busy.is_none() {
                busy = self.next_job();
            }
            let expire_at = self.pending.iter().map(|p| p.deadline).min();
            let poll_at = if self.pushed { None } else { self.next_poll };
            tokio::select! {
                d = opt(&mut busy) => {
                    busy = None;
                    self.done(d);
                }
                _ = sleep_opt(poll_at) => {
                    self.next_poll = None;
                    if !self.jobs.iter().any(|j| matches!(j, Job::Poll | Job::Refresh)) {
                        // A device not read whole since the module started
                        // is read whole.
                        self.jobs.push_back(if self.fresh { Job::Poll } else { Job::Refresh });
                    }
                }
                _ = sleep_opt(expire_at) => self.expire(),
                m = rx.recv() => match m {
                    Some(ToDevice::Command { params, reply }) => self.command(params, reply),
                    Some(ToDevice::Mqtt { prefix, last, payload }) => self.mqtt(&prefix, &last, &payload),
                    Some(ToDevice::Pushed(p)) => {
                        if p != self.pushed {
                            tracing::info!(
                                "{}: its state comes {}",
                                self.id,
                                if p { "over MQTT" } else { "over HTTP every interval" }
                            );
                        }
                        self.pushed = p;
                        if !p && self.next_poll.is_none() {
                            self.next_poll = Some(Instant::now());
                        }
                    }
                    Some(ToDevice::Host(h)) => self.host = h,
                    Some(ToDevice::Password(pw)) => {
                        self.password = pw;
                        self.jobs.push_back(Job::Refresh);
                    }
                    Some(ToDevice::Stop) | None => return,
                },
            }
        }
    }

    fn next_job(&mut self) -> Option<BoxFuture<Done>> {
        loop {
            let job = self.jobs.pop_front()?;
            let host = self.host.clone();
            let pw = self.password.clone();
            return Some(match job {
                Job::Refresh => Box::pin(async move { Done::Refreshed(refresh(host, pw).await) }),
                Job::Poll => {
                    let sensors = self.profile.has_sensors();
                    Box::pin(async move { Done::Polled(poll(host, pw, sensors).await) })
                }
                Job::Command { op, command } => {
                    // A command whose deadline has passed is never sent.
                    if !self.pending.iter().any(|p| p.op == op) {
                        continue;
                    }
                    Box::pin(async move {
                        let result = http::command(&host, pw.as_deref(), &command).await;
                        Done::Answered { op, command, result }
                    })
                }
            });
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
            profile: Box::new(self.profile.clone()),
        });
    }

    /// The next read, `after` from now, unless the state comes over MQTT.
    fn schedule(&mut self, after: Duration) {
        if !self.pushed {
            self.next_poll = Some(Instant::now() + after);
        }
    }

    fn send(&self, reads: Vec<Read>, cause_of: impl Fn(&str) -> Option<Cause>) {
        let at = homesm_base::time::now_ms();
        for r in reads {
            let quality = if r.data.is_null() {
                Quality::Unavailable
            } else {
                Quality::Fresh
            };
            let cause = cause_of(&r.part);
            self.notifier.reading(
                Reading::new(self.id.clone(), r.part, r.capability, r.value, r.data)
                    .at(at)
                    .quality(quality)
                    .cause(cause),
            );
        }
    }

    /// A state message: its readings, and the commands it confirms.
    fn state(&mut self, v: &Value) {
        self.shown.apply(&self.profile, v);
        let reported = api::reported_outputs(v);
        let mut confirmed = Vec::new();
        let mut i = 0;
        while i < self.pending.len() {
            if self.pending[i].expect.met(&self.shown, &reported) {
                if let Some(p) = self.pending.remove(i) {
                    confirmed.push(p);
                }
            } else {
                i += 1;
            }
        }
        let now = Instant::now();
        let causes = &self.causes;
        let reads = api::state_readings(&self.profile, v);
        self.send(reads, |part| {
            confirmed
                .iter()
                .find(|p| p.part == part)
                .map(|p| p.cause.clone())
                .or_else(|| {
                    causes
                        .get(part)
                        .filter(|(_, until)| *until > now)
                        .map(|(c, _)| c.clone())
                })
        });
        for p in confirmed {
            let words = p.expect.words();
            let evidence = if words.is_empty() {
                "The device reported its new state.".to_owned()
            } else {
                format!("The device reported {words}.")
            };
            self.notifier
                .operation(Operation::new(&p.op, OpState::Confirmed).evidence(evidence));
        }
    }

    fn sensors(&self, v: &Value) {
        self.send(api::sensor_readings(&self.profile, v), |_| None);
    }

    fn failed(&mut self, e: &io::Error) {
        self.failures += 1;
        if e.kind() == io::ErrorKind::PermissionDenied {
            self.set_locked(true);
        }
        if self.failures == OFFLINE_AFTER {
            tracing::warn!("{} at {}: {e}", self.id, self.host);
        }
        if self.failures >= OFFLINE_AFTER || e.kind() == io::ErrorKind::PermissionDenied {
            self.set_availability(Availability::Offline);
        }
        let after = if self.failures == 1 { RETRY } else { self.interval };
        self.schedule(after);
    }

    fn done(&mut self, d: Done) {
        match d {
            Done::Refreshed(Ok((status, full))) => {
                let mac = api::hex12(status["StatusNET"]["Mac"].as_str().unwrap_or_default());
                if mac.as_deref() != Some(self.mac.as_str()) {
                    tracing::warn!("{}: another device answers at {}", self.id, self.host);
                    self.failed(&io::Error::other("another device answers"));
                    return;
                }
                self.failures = 0;
                self.fresh = true;
                self.set_locked(false);
                self.set_profile(Profile::build(&status, full.as_deref()));
                self.set_availability(Availability::Online);
                self.state(&status["StatusSTS"]);
                self.sensors(&status["StatusSNS"]);
                self.schedule(self.interval);
            }
            Done::Refreshed(Err(e)) => self.failed(&e),
            Done::Polled(Ok((state, sns))) => {
                self.failures = 0;
                self.set_locked(false);
                self.set_availability(Availability::Online);
                self.state(&state);
                if let Some(s) = sns {
                    self.sensors(&s);
                }
                self.schedule(self.interval);
            }
            Done::Polled(Err(e)) => self.failed(&e),
            Done::Answered { op, command, result } => match result {
                Ok(v) if v["Command"].as_str() == Some("Unknown") => {
                    self.fail_op(&op, &format!("The device does not know the command {command}."))
                }
                Ok(v) => {
                    if let Some(p) = self.pending.iter_mut().find(|p| p.op == op) {
                        p.acked = true;
                    }
                    self.set_availability(Availability::Online);
                    self.state(&v);
                }
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                    self.set_locked(true);
                    self.fail_op(
                        &op,
                        "The device refused its web password; add it again with its password.",
                    );
                }
                Err(e) => self.fail_op(&op, &format!("The device could not be reached: {e}.")),
            },
        }
    }

    /// A message on its MQTT topics.
    fn mqtt(&mut self, prefix: &str, last: &str, payload: &[u8]) {
        let text = String::from_utf8_lossy(payload);
        match (prefix, last) {
            ("tele", "LWT") => match text.trim() {
                "Online" => self.set_availability(Availability::Online),
                "Offline" => self.set_availability(Availability::Offline),
                _ => {}
            },
            ("tele", "STATE") | ("stat", "RESULT") => {
                if let Ok(v) = serde_json::from_slice::<Value>(payload) {
                    self.set_availability(Availability::Online);
                    self.state(&v);
                }
            }
            ("tele", "SENSOR") => {
                if let Ok(v) = serde_json::from_slice::<Value>(payload) {
                    self.sensors(&v);
                }
            }
            ("stat", "STATUS10" | "STATUS8") => {
                if let Ok(v) = serde_json::from_slice::<Value>(payload) {
                    self.sensors(&v["StatusSNS"]);
                }
            }
            ("stat", power) if power.starts_with("POWER") => {
                let mut m = serde_json::Map::new();
                m.insert(power.to_owned(), Value::String(text.trim().to_owned()));
                self.state(&Value::Object(m));
            }
            _ => {}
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
                let update = if p.acked {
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
            .and_then(|()| api::plan(&self.profile, &self.shown, &p));
        let plan = match planned {
            Ok(x) => x,
            Err(e) => {
                let _ = reply.send(Err(e));
                return;
            }
        };
        let _ = reply.send(Ok(()));
        let deadline = Instant::now() + Duration::from_millis(p.deadline_ms.min(600_000));
        self.causes.insert(p.part.clone(), (p.cause.clone(), deadline));
        self.pending.push_back(Pending {
            op: p.op.clone(),
            part: p.part,
            expect: plan.expect,
            cause: p.cause,
            deadline,
            acked: false,
        });
        self.jobs.push_back(Job::Command {
            op: p.op,
            command: plan.command,
        });
    }
}
