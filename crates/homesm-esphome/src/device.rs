//! One device: its session, which the device pushes every state change on;
//! its commands, sent on the same connection and confirmed by the state the
//! device sends back; and connecting again with growing pauses when it goes
//! away.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use homesm_base::{Cause, Data};
use homesm_modkit::{Notifier, Reply};
use homesm_protocol::{Availability, CommandParams, Device, OpState, Operation, Reading, RpcError, code};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::checks;
use crate::conn::{self, Conn, Session};
use crate::controls;
use crate::map::{self, Layout, Profile, Role, Values};
use crate::proto::{self, State, StateValue, id};

/// Commands waiting for the device's answer, at most.
const MAX_PENDING: usize = 16;
/// Readings kept per device for confirmations and toggles: one per value
/// of its parts, at most this many.
const MAX_LAST: usize = 1024;
/// A ping when nothing came for this long, and how long its answer may
/// take: a device that lost power closes no connection.
const PING_AFTER: Duration = Duration::from_secs(60);
const PONG_WITHIN: Duration = Duration::from_secs(15);
/// Starting a session, at most.
const ESTABLISH: Duration = Duration::from_secs(10);
/// Pauses before connecting again, growing with each failure.
const BACKOFF_S: [u64; 6] = [1, 2, 5, 10, 30, 60];
/// After this many failures in a row the module looks for the device under
/// another address, and again after every this many more.
pub const LOST_AFTER: u32 = 3;
pub const LOST_AGAIN: u32 = 20;

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// How to reach a device and prove who is asking.
#[derive(Clone, PartialEq)]
pub struct Secrets {
    pub key: Option<[u8; 32]>,
    pub password: String,
    /// An alarm panel's code, given at set-up.
    pub code: Option<String>,
}

/// What the module asks of a device's task.
pub enum ToDevice {
    Command {
        params: Box<CommandParams>,
        reply: Reply<()>,
    },
    /// The device answers at another address now, or with other secrets.
    Settings {
        host: String,
        secrets: Secrets,
    },
    Stop,
}

/// What a device's task tells the module.
#[derive(Debug)]
pub enum FromDevice {
    /// What the device is or can do changed: keep it.
    Profile {
        id: String,
        host: String,
        profile: Box<Profile>,
    },
    /// The device could not be reached several times in a row.
    Lost { id: String },
}

struct Pending {
    op: String,
    cause: Cause,
    key: (u32, u32),
    expect: Vec<Values>,
    deadline: Instant,
}

pub struct Dev {
    id: String,
    mac: String,
    host: String,
    secrets: Secrets,
    profile: Profile,
    layout: Layout,
    notifier: Notifier,
    events: mpsc::Sender<FromDevice>,
    device: Device,
    /// The last value of each part's values.
    last: HashMap<(String, &'static str, &'static str), Data>,
    /// The last state of each entity on a part: at most the entities.
    last_state: HashMap<(u32, u32), StateValue>,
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

async fn read_opt(c: &mut Option<Conn>) -> Result<(u32, Vec<u8>), conn::Error> {
    match c {
        Some(c) => c.read().await,
        None => std::future::pending().await,
    }
}

impl Dev {
    pub fn new(
        id: String,
        mac: String,
        host: String,
        secrets: Secrets,
        profile: Profile,
        notifier: Notifier,
        events: mpsc::Sender<FromDevice>,
    ) -> Dev {
        let layout = map::layout(&profile);
        let device = map::describe(&id, &mac, &profile, &layout, Availability::Unknown);
        Dev {
            id,
            mac,
            host,
            secrets,
            profile,
            layout,
            notifier,
            events,
            device,
            last: HashMap::new(),
            last_state: HashMap::new(),
            pending: VecDeque::new(),
            failures: 0,
        }
    }

    fn connect(&self) -> BoxFuture<Result<Session, conn::Error>> {
        Box::pin(conn::establish(
            self.host.clone(),
            self.secrets.key,
            self.secrets.password.clone(),
            ESTABLISH,
        ))
    }

    /// Serves the device until the module stops it.
    pub async fn run(mut self, mut rx: mpsc::Receiver<ToDevice>) {
        self.notifier.device(self.device.clone());
        let mut c: Option<Conn> = None;
        let mut connecting = Some(self.connect());
        let mut retry_at: Option<Instant> = None;
        let mut ping_at: Option<Instant> = None;
        let mut pong_by: Option<Instant> = None;
        loop {
            let expire_at = self.pending.iter().map(|p| p.deadline).min();
            tokio::select! {
                r = opt(&mut connecting) => {
                    connecting = None;
                    match r {
                        Ok(s) => match self.connected(s).await {
                            Ok(conn) => {
                                self.failures = 0;
                                c = Some(conn);
                                ping_at = Some(Instant::now() + PING_AFTER);
                            }
                            Err(why) => retry_at = Some(self.failed(&why)),
                        },
                        Err(e) => retry_at = Some(self.failed(&e.to_string())),
                    }
                }
                _ = sleep_opt(retry_at), if connecting.is_none() && c.is_none() => {
                    retry_at = None;
                    connecting = Some(self.connect());
                }
                m = read_opt(&mut c) => {
                    ping_at = Some(Instant::now() + PING_AFTER);
                    pong_by = None;
                    let outcome = match m {
                        Ok((t, data)) => self.message(t, &data, &mut c).await,
                        Err(e) => Err(e.to_string()),
                    };
                    if let Err(why) = outcome {
                        c = None;
                        ping_at = None;
                        retry_at = Some(self.failed(&why));
                    }
                }
                _ = sleep_opt(ping_at), if c.is_some() => {
                    ping_at = None;
                    pong_by = Some(Instant::now() + PONG_WITHIN);
                    if let Some(conn) = c.as_mut()
                        && conn.send(&[(id::PING_REQUEST, &[])]).await.is_err()
                    {
                        c = None;
                        pong_by = None;
                        retry_at = Some(self.failed("the connection broke"));
                    }
                }
                _ = sleep_opt(pong_by), if c.is_some() => {
                    pong_by = None;
                    c = None;
                    retry_at = Some(self.failed("no answer to a ping"));
                }
                _ = sleep_opt(expire_at) => self.expire(),
                m = rx.recv() => match m {
                    Some(ToDevice::Command { params, reply }) => {
                        if self.command(*params, reply, &mut c).await {
                            c = None;
                            ping_at = None;
                            retry_at = Some(self.failed("sending failed"));
                        }
                    }
                    Some(ToDevice::Settings { host, secrets }) => {
                        if host != self.host || secrets != self.secrets {
                            tracing::info!("{} answers at {host} now", self.id);
                            self.host = host;
                            self.secrets = secrets;
                            if let Some(old) = c.take() {
                                old.close().await;
                            }
                            ping_at = None;
                            pong_by = None;
                            retry_at = None;
                            connecting = Some(self.connect());
                        }
                    }
                    Some(ToDevice::Stop) | None => {
                        if let Some(old) = c.take() {
                            old.close().await;
                        }
                        return;
                    }
                },
            }
        }
    }

    /// A session started: checks it is this device, keeps what it says
    /// about itself, and asks for its states.
    async fn connected(&mut self, s: Session) -> Result<Conn, String> {
        let mac = map::normalize_mac(&s.info.mac_address).unwrap_or_default();
        if mac != self.mac {
            s.conn.close().await;
            return Err(format!(
                "another device ({}) answers at {}",
                map::mac_colons(&mac),
                self.host
            ));
        }
        tracing::info!(
            "{} connected at {}, {}: {}",
            self.id,
            self.host,
            if s.conn.encrypted() { "encrypted" } else { "plain" },
            s.hello.server_info
        );
        let profile = Profile::from_session(&s.info, s.entities);
        self.set_profile(profile);
        let mut c = s.conn;
        c.send(&[(id::SUBSCRIBE_STATES_REQUEST, &[])])
            .await
            .map_err(|e| e.to_string())?;
        self.set_availability(Availability::Online);
        // What the parts have from what the device is, not from its
        // states: an LD2450's field of view and range.
        let now = homesm_base::time::now_ms();
        for (part, cap, value, data) in &self.layout.fixed {
            self.notifier
                .reading(Reading::new(self.id.clone(), part.clone(), *cap, *value, data.clone()).at(now));
        }
        Ok(c)
    }

    fn set_profile(&mut self, profile: Profile) {
        // Each energy meter goes on reading the sensor it read.
        let (profile, layout) = map::relayout(profile, &self.layout);
        if profile == self.profile {
            return;
        }
        if layout.parts.is_empty() {
            tracing::warn!(
                "{} lists nothing this module can show; it is kept as it was",
                self.id
            );
            return;
        }
        self.profile = profile;
        self.layout = layout;
        self.last.clear();
        self.last_state.clear();
        let device = map::describe(
            &self.id,
            &self.mac,
            &self.profile,
            &self.layout,
            self.device.availability,
        );
        if device != self.device {
            self.device = device;
            self.notifier.device(self.device.clone());
        }
        let _ = self.events.try_send(FromDevice::Profile {
            id: self.id.clone(),
            host: self.host.clone(),
            profile: Box::new(self.profile.clone()),
        });
    }

    /// Reports the device unreachable; returns when to try again.
    fn failed(&mut self, why: &str) -> Instant {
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
        if self.failures == LOST_AFTER
            || (self.failures > LOST_AFTER && self.failures.is_multiple_of(LOST_AGAIN))
        {
            let _ = self.events.try_send(FromDevice::Lost { id: self.id.clone() });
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

    /// A message from the device. An error ends the connection.
    async fn message(&mut self, t: u32, data: &[u8], c: &mut Option<Conn>) -> Result<(), String> {
        let answer: Option<(u32, Vec<u8>)> = match t {
            id::PING_REQUEST => Some((id::PING_RESPONSE, Vec::new())),
            id::DISCONNECT_REQUEST => {
                if let Some(conn) = c.as_mut() {
                    let _ = conn.send(&[(id::DISCONNECT_RESPONSE, &[])]).await;
                }
                return Err("the device ended the connection".into());
            }
            id::GET_TIME_REQUEST => {
                let now = (homesm_base::time::now_ms() / 1000).clamp(0, i64::from(u32::MAX)) as u32;
                Some((id::GET_TIME_RESPONSE, proto::get_time_response(now)))
            }
            _ => {
                match State::decode(t, data) {
                    Ok(Some(s)) => {
                        // A device that sends its states at once waits for
                        // the kit's queue rather than losing them.
                        self.notifier.room().await;
                        self.state(&s);
                    }
                    Ok(None) => {}
                    Err(e) => tracing::debug!("{}: message {t} unreadable: {e}", self.id),
                }
                None
            }
        };
        if let (Some((t, body)), Some(conn)) = (answer, c.as_mut()) {
            conn.send(&[(t, &body)]).await.map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn state(&mut self, s: &State) {
        let Some(m) = self.layout.entity(s.key, s.device_id) else {
            return;
        };
        if let (Role::Button { events }, StateValue::Event(t)) = (&m.role, &s.value) {
            if let Some((_, event, count)) = events.iter().find(|(name, _, _)| name == t) {
                let data = count
                    .map(|n| std::iter::once(("count".to_owned(), Data::Number(f64::from(n)))).collect());
                self.notifier.event(&self.id, &m.part, "button", event, data);
            }
            return;
        }
        let key = (s.key, s.device_id);
        if matches!(m.role, Role::Alarm { .. })
            && controls::triggered(&s.value)
            && !self.last_state.get(&key).is_some_and(controls::triggered)
        {
            self.notifier
                .event(&self.id, &m.part, "alarm_panel", "triggered", None);
        }
        // A value summed from sensors takes the others' last states.
        let last = |key: u32, sub: u32| match self.last_state.get(&(key, sub)) {
            Some(StateValue::Number(n)) => Some(*n),
            _ => None,
        };
        let values = map::readings_with(m, &s.value, &last);
        let part = m.part.clone();
        self.last_state.insert(key, s.value.clone());
        if values.is_empty() {
            return;
        }
        let cause = self
            .pending
            .iter()
            .find(|p| p.key == key)
            .map(|p| p.cause.clone());
        let now = homesm_base::time::now_ms();
        for (cap, value, data) in &values {
            if self.last.len() < MAX_LAST || self.last.contains_key(&(part.clone(), *cap, *value)) {
                self.last.insert((part.clone(), *cap, *value), data.clone());
            }
            self.notifier.reading(
                Reading::new(self.id.clone(), part.clone(), *cap, *value, data.clone())
                    .at(now)
                    .cause(cause.clone()),
            );
        }
        let mut i = 0;
        while i < self.pending.len() {
            let shown = (self.pending[i].key == key)
                .then(|| {
                    self.pending[i]
                        .expect
                        .iter()
                        .find(|set| map::all_shown(set, &values))
                        .map(map::words)
                })
                .flatten();
            match shown {
                Some(words) => {
                    if let Some(p) = self.pending.remove(i) {
                        self.notifier.operation(
                            Operation::new(&p.op, OpState::Confirmed)
                                .evidence(format!("The device reported {words}.")),
                        );
                    }
                }
                None => i += 1,
            }
        }
    }

    fn expire(&mut self) {
        let now = Instant::now();
        while let Some(i) = self.pending.iter().position(|p| p.deadline <= now) {
            if let Some(p) = self.pending.remove(i) {
                self.notifier.operation(
                    Operation::new(&p.op, OpState::Unknown)
                        .evidence("The device sent no state that shows the command before the deadline."),
                );
            }
        }
    }

    /// The expected set the device already shows, if one is.
    fn already<'a>(&self, part: &str, expect: &'a [Values]) -> Option<&'a Values> {
        expect.iter().find(|set| {
            let shown: Values = set
                .iter()
                .filter_map(|(cap, value, _)| {
                    self.last
                        .get(&(part.to_owned(), *cap, *value))
                        .map(|d| (*cap, *value, d.clone()))
                })
                .collect();
            map::all_shown(set, &shown)
        })
    }

    /// Checks a command and sends it. Returns true when the connection
    /// broke while sending.
    async fn command(&mut self, p: CommandParams, reply: Reply<()>, c: &mut Option<Conn>) -> bool {
        let planned = checks::check(&self.device.parts, &p)
            .and_then(|()| {
                if p.deadline_ms == 0 {
                    Err(RpcError::new(code::DEADLINE_PASSED, "the deadline has passed"))
                } else if self.pending.len() >= MAX_PENDING {
                    Err(RpcError::new(
                        code::BUSY,
                        "the device has too many commands waiting",
                    ))
                } else {
                    Ok(())
                }
            })
            .and_then(|()| {
                let m = self.layout.target(&p.part, &p.capability).ok_or_else(|| {
                    RpcError::new(
                        code::UNSUPPORTED_COMMAND,
                        format!("part {} takes no {} commands", p.part, p.capability),
                    )
                })?;
                let on = self
                    .last
                    .get(&(p.part.clone(), "onoff", "on"))
                    .and_then(Data::as_bool);
                let ctx = map::Context {
                    on,
                    state: self.last_state.get(&(m.key, m.device_id)),
                    code: self.secrets.code.as_deref(),
                };
                Ok((m.key, m.device_id, map::plan(m, &p, &ctx)?))
            });
        let (key, device_id, plan) = match planned {
            Ok(x) => x,
            Err(e) => {
                let _ = reply.send(Err(e));
                return false;
            }
        };
        let _ = reply.send(Ok(()));
        let Some(conn) = c.as_mut() else {
            self.notifier.operation(
                Operation::new(&p.op, OpState::Failed)
                    .error(format!("The device at {} cannot be reached.", self.host)),
            );
            return false;
        };
        tracing::debug!("{} <- message {} for {}", self.id, plan.msg_type, p.part);
        if conn.send(&[(plan.msg_type, &plan.body)]).await.is_err() {
            self.notifier.operation(
                Operation::new(&p.op, OpState::Failed).error("The connection to the device broke."),
            );
            return true;
        }
        if plan.expect.is_empty() {
            self.notifier.operation(
                Operation::new(&p.op, OpState::Sent)
                    .evidence("The press went out; ESPHome does not confirm a button press."),
            );
        } else if let Some(set) = self.already(&p.part, &plan.expect) {
            // ESPHome sends no state when nothing changes.
            self.notifier.operation(
                Operation::new(&p.op, OpState::Confirmed)
                    .evidence(format!("The device already reported {}.", map::words(set))),
            );
        } else {
            self.pending.push_back(Pending {
                op: p.op,
                cause: p.cause,
                key: (key, device_id),
                expect: plan.expect,
                deadline: Instant::now() + Duration::from_millis(p.deadline_ms.min(600_000)),
            });
        }
        false
    }
}
