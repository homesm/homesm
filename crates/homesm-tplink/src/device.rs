//! One device. Kasa and Tapo devices push nothing on the home network, so
//! each is read on an exact timer, every 30 seconds counted from when the
//! read was due, and right after each command. It is read whole (what it
//! is, its meters, its outlets) when the task starts and after it could
//! not be reached; commands go one at a time and are confirmed by the read
//! that follows them.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use homesm_base::{Cause, Quality};
use homesm_modkit::{Notifier, Reply};
use homesm_protocol::{Availability, CommandParams, Device, OpState, Operation, Reading, RpcError, code};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::api::{self, Expect, Family, Profile, Snapshot};
use crate::checks;
use crate::link::{Account, Fail, Link, Way};
use crate::{kasa, probe, tapo};

/// How often a device is read.
pub const INTERVAL: Duration = Duration::from_secs(30);
/// After a failed read, the next one this soon.
const RETRY: Duration = Duration::from_secs(5);
/// A device is offline after this many failed reads in a row.
const OFFLINE_AFTER: u32 = 2;
/// Commands waiting for the read that confirms them, and requests waiting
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
    /// It answers here now.
    Moved {
        host: String,
        port: u16,
    },
    /// The module's account changed.
    Account(Option<Account>),
    Stop,
}

/// Why a device cannot be used until a person acts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    /// It holds an account and the module has none.
    NeedsAccount,
    /// It does not accept the module's account.
    Refused,
}

/// What a device's task tells the module.
#[derive(Debug)]
pub enum FromDevice {
    /// What the device is changed: keep it.
    Profile { id: String, profile: Box<Profile> },
    /// It needs the account or refuses it (`Some`), or took it.
    Trouble { id: String, trouble: Option<Trouble> },
}

enum Job {
    Probe,
    /// `timed`: the read the timer was due for, not one after a command.
    Read {
        timed: bool,
    },
    Command {
        op: String,
        request: Value,
    },
}

enum Done {
    Probed(Result<(Profile, Snapshot), Fail>),
    Read {
        timed: bool,
        result: Result<Snapshot, Fail>,
    },
    Answered {
        op: String,
        result: Result<Value, Fail>,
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

/// Where a device is and how it is reached, as the module keeps it.
pub struct Place {
    pub id: String,
    pub mac: String,
    pub host: String,
    pub port: u16,
    pub way: Way,
}

pub struct Tplink {
    place: Place,
    account: Option<Account>,
    profile: Profile,
    notifier: Notifier,
    events: mpsc::Sender<FromDevice>,
    device: Device,
    /// Free between requests; a request in progress holds it.
    link: Option<Link>,
    /// The address or the account changed while a request held the link.
    stale_link: bool,
    shown: Snapshot,
    pending: VecDeque<Pending>,
    jobs: VecDeque<Job>,
    interval: Duration,
    /// When the next timed read is due.
    due: Instant,
    next: Option<Instant>,
    failures: u32,
    /// Read whole since the task started, or since it could not be reached.
    fresh: bool,
    trouble: Option<Trouble>,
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

async fn read(link: &mut Link, p: &Profile) -> Result<Snapshot, Fail> {
    match p.family {
        Family::Kasa => kasa::read(link, p).await,
        Family::Tapo => tapo::read(link, p).await,
    }
}

impl Tplink {
    pub fn new(
        place: Place,
        account: Option<Account>,
        profile: Profile,
        notifier: Notifier,
        events: mpsc::Sender<FromDevice>,
    ) -> Tplink {
        let device = api::describe(&place.id, &place.mac, &profile, Availability::Unknown);
        let link = Link::new(&place.host, place.port, place.way, account.clone());
        Tplink {
            place,
            account,
            profile,
            notifier,
            events,
            device,
            link: Some(link),
            stale_link: false,
            shown: Snapshot::default(),
            pending: VecDeque::new(),
            jobs: VecDeque::new(),
            interval: INTERVAL,
            due: Instant::now(),
            next: None,
            failures: 0,
            fresh: false,
            trouble: None,
            causes: HashMap::new(),
        }
    }

    /// Reads it this often (shorter in tests).
    pub fn with_interval(mut self, interval: Duration) -> Tplink {
        self.interval = interval;
        self
    }

    /// Serves the device until the module stops it.
    pub async fn run(mut self, mut rx: mpsc::Receiver<ToDevice>) {
        self.notifier.device(self.device.clone());
        self.jobs.push_back(Job::Probe);
        let mut busy: Option<BoxFuture<(Link, Done)>> = None;
        loop {
            if busy.is_none() {
                busy = self.next_job();
            }
            let expire_at = self.pending.iter().map(|p| p.deadline).min();
            tokio::select! {
                (link, d) = opt(&mut busy) => {
                    busy = None;
                    self.link = Some(link);
                    self.done(d);
                }
                _ = sleep_opt(self.next) => {
                    self.next = None;
                    if !self.jobs.iter().any(|j| matches!(j, Job::Probe | Job::Read { timed: true })) {
                        self.jobs.push_back(if self.fresh { Job::Read { timed: true } } else { Job::Probe });
                    }
                }
                _ = sleep_opt(expire_at) => self.expire(),
                m = rx.recv() => match m {
                    Some(ToDevice::Command { params, reply }) => self.command(params, reply),
                    Some(ToDevice::Moved { host, port }) => {
                        self.place.host = host;
                        self.place.port = port;
                        self.stale_link = true;
                        self.read_whole_now();
                    }
                    Some(ToDevice::Account(a)) => {
                        self.account = a;
                        self.stale_link = true;
                        self.read_whole_now();
                    }
                    Some(ToDevice::Stop) | None => return,
                },
            }
        }
    }

    /// Reads it whole as the next request, for a new address or account.
    fn read_whole_now(&mut self) {
        self.fresh = false;
        self.jobs.retain(|j| !matches!(j, Job::Probe | Job::Read { .. }));
        self.jobs.push_front(Job::Probe);
    }

    fn next_job(&mut self) -> Option<BoxFuture<(Link, Done)>> {
        loop {
            let job = self.jobs.pop_front()?;
            // A command whose deadline has passed is never sent.
            if let Job::Command { op, .. } = &job
                && !self.pending.iter().any(|p| &p.op == op)
            {
                continue;
            }
            let Some(mut link) = self.link.take() else {
                self.jobs.push_front(job);
                return None;
            };
            if self.stale_link {
                self.stale_link = false;
                link.moved(&self.place.host, self.place.port);
                link.set_account(self.account.clone());
            }
            let profile = self.profile.clone();
            return Some(match job {
                Job::Probe => Box::pin(async move {
                    let r = probe::probe(&mut link, Some(profile.family)).await;
                    (link, Done::Probed(r))
                }),
                Job::Read { timed } => Box::pin(async move {
                    let result = read(&mut link, &profile).await;
                    (link, Done::Read { timed, result })
                }),
                Job::Command { op, request } => Box::pin(async move {
                    let result = link.call(&request).await;
                    (link, Done::Answered { op, result })
                }),
            });
        }
    }

    fn set_availability(&mut self, a: Availability) {
        if self.device.availability != a {
            self.device.availability = a;
            self.notifier.availability(&self.place.id, a);
        }
    }

    fn set_trouble(&mut self, trouble: Option<Trouble>) {
        if self.trouble != trouble {
            self.trouble = trouble;
            let _ = self.events.try_send(FromDevice::Trouble {
                id: self.place.id.clone(),
                trouble,
            });
        }
    }

    fn set_profile(&mut self, profile: Profile) {
        if profile == self.profile {
            return;
        }
        self.profile = profile;
        let device = api::describe(
            &self.place.id,
            &self.place.mac,
            &self.profile,
            self.device.availability,
        );
        if device != self.device {
            self.device = device;
            self.notifier.device(self.device.clone());
        }
        let _ = self.events.try_send(FromDevice::Profile {
            id: self.place.id.clone(),
            profile: Box::new(self.profile.clone()),
        });
    }

    /// The next timed read: `interval` after the last was due, or `after`
    /// from now after a failure.
    fn schedule(&mut self, ok: bool) {
        let now = Instant::now();
        self.due = if ok {
            let d = self.due + self.interval;
            if d <= now { now + self.interval } else { d }
        } else if self.failures == 1 {
            now + RETRY.min(self.interval)
        } else {
            now + self.interval
        };
        self.next = Some(self.due);
    }

    /// A read's readings, and the commands it confirms.
    fn report(&mut self, s: Snapshot) {
        let mut confirmed = Vec::new();
        let mut i = 0;
        while i < self.pending.len() {
            if self.pending[i].expect.met(&s) {
                if let Some(p) = self.pending.remove(i) {
                    confirmed.push(p);
                }
            } else {
                i += 1;
            }
        }
        let now = Instant::now();
        let at = homesm_base::time::now_ms();
        for r in api::readings(&self.profile, &s) {
            let cause = confirmed
                .iter()
                .find(|p| p.part == r.part)
                .map(|p| p.cause.clone())
                .or_else(|| {
                    self.causes
                        .get(&r.part)
                        .filter(|(_, until)| *until > now)
                        .map(|(c, _)| c.clone())
                });
            let quality = if r.data.is_null() {
                Quality::Unavailable
            } else {
                Quality::Fresh
            };
            self.notifier.reading(
                Reading::new(self.place.id.clone(), r.part, r.capability, r.value, r.data)
                    .at(at)
                    .quality(quality)
                    .cause(cause),
            );
        }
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
        self.causes.retain(|_, (_, until)| *until > now);
        self.shown = s;
    }

    fn failed(&mut self, e: &Fail) {
        self.failures += 1;
        self.fresh = false;
        match e {
            Fail::NeedsAccount => self.set_trouble(Some(Trouble::NeedsAccount)),
            Fail::Refused => self.set_trouble(Some(Trouble::Refused)),
            _ => {}
        }
        if self.failures == OFFLINE_AFTER {
            tracing::warn!(
                "{} at {}:{}: {}",
                self.place.id,
                self.place.host,
                self.place.port,
                e.words()
            );
        }
        if self.failures >= OFFLINE_AFTER || self.trouble.is_some() {
            self.set_availability(Availability::Offline);
        }
        self.schedule(false);
    }

    /// It answers, as the device it should be.
    fn answered(&mut self, s: &Snapshot) -> bool {
        if !s.mac.is_empty() && s.mac != self.place.mac {
            self.failed(&Fail::Protocol(format!(
                "another device answers at {}",
                self.place.host
            )));
            return false;
        }
        self.failures = 0;
        self.set_trouble(None);
        self.set_availability(Availability::Online);
        true
    }

    fn done(&mut self, d: Done) {
        match d {
            Done::Probed(Ok((p, s))) => {
                if self.answered(&s) {
                    self.fresh = true;
                    self.set_profile(p);
                    self.report(s);
                    self.schedule(true);
                }
            }
            Done::Probed(Err(e)) => self.failed(&e),
            Done::Read { timed, result } => match result {
                Ok(s) => {
                    if self.answered(&s) {
                        self.report(s);
                        if timed {
                            self.schedule(true);
                        }
                    }
                }
                Err(e) => self.failed(&e),
            },
            Done::Answered { op, result } => {
                let refused = match &result {
                    Ok(v) => match self.profile.family {
                        Family::Kasa => kasa::error(v),
                        Family::Tapo => tapo::error(v),
                    },
                    Err(_) => None,
                };
                match (result, refused) {
                    (Ok(_), None) => {
                        if let Some(p) = self.pending.iter_mut().find(|p| p.op == op) {
                            p.acked = true;
                        }
                        // Its state right after the command.
                        if !self
                            .jobs
                            .iter()
                            .any(|j| matches!(j, Job::Probe | Job::Read { .. }))
                        {
                            self.jobs.push_front(if self.fresh {
                                Job::Read { timed: false }
                            } else {
                                Job::Probe
                            });
                        }
                    }
                    (Ok(_), Some(why)) => {
                        self.fail_op(&op, &format!("The device refused the command: {why}."));
                    }
                    (Err(e), _) => {
                        if let Fail::NeedsAccount | Fail::Refused = e {
                            self.set_trouble(Some(if e == Fail::Refused {
                                Trouble::Refused
                            } else {
                                Trouble::NeedsAccount
                            }));
                            self.set_availability(Availability::Offline);
                        }
                        self.fail_op(&op, &format!("The device could not take it: {}.", e.words()));
                    }
                }
            }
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
                        "The device took the command but did not show the new state before the deadline.",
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
            .and_then(|()| match self.profile.family {
                Family::Kasa => kasa::plan(&self.profile, &self.shown, &p).map(|x| (x.request, x.expect)),
                Family::Tapo => tapo::plan(&self.profile, &self.shown, &p).map(|x| (x.request, x.expect)),
            });
        let (request, expect) = match planned {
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
            expect,
            cause: p.cause,
            deadline,
            acked: false,
        });
        self.jobs.push_back(Job::Command { op: p.op, request });
    }
}
