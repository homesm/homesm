//! One FRITZ!Box: a task that reads its TR-064 every 30 seconds and its
//! smart home's device list every 10 seconds, each on an exact timer, as the
//! box pushes nothing to a client; that runs the commands people and rules
//! send, one request at a time; and that reads again at once after a
//! command, to confirm it.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use homesm_base::time::{format_duration, format_rfc3339, now_ms};
use homesm_base::{Cause, Data, Quality};
use homesm_modkit::local::Target;
use homesm_modkit::{Notifier, Reply};
use homesm_protocol::{Availability, CommandParams, Device, OpState, Operation, Reading, RpcError, code};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::aha::{self, AhaDevice};
use crate::checks;
use crate::model::{self, Dect, GUEST, MAIN, Profile};
use crate::store::Followed;
use crate::tr064::{self, Description, Fail, Tr064, arg};

/// How often TR-064 is read: the line, the running time, the guest Wi-Fi
/// and the followed hosts. A host's leaving shows within this.
pub const TR_INTERVAL: Duration = Duration::from_secs(30);
/// How often the smart home's device list is read: a button's press shows
/// within this.
pub const AHA_INTERVAL: Duration = Duration::from_secs(10);
/// After a failed read, the next one this soon.
const RETRY: Duration = Duration::from_secs(5);
/// The box is offline after this many failed reads in a row.
const OFFLINE_AFTER: u32 = 2;
/// A user without the right to the smart home is asked again this often.
const NO_SMART_HOME_AGAIN: Duration = Duration::from_secs(10 * 60);
/// Jobs waiting for the box, and commands waiting for their outcome.
const MAX_JOBS: usize = 8;
const MAX_PENDING: usize = 16;
/// The box's start moves by up to this much from read to read.
const SAME_START_MS: i64 = 10_000;
/// A restart is given this long to show the box back, whatever the
/// command's own deadline.
const RESTART_WAIT: Duration = Duration::from_secs(5 * 60);

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// The timers, shorter in tests.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    pub tr: Duration,
    pub aha: Duration,
    pub away: Duration,
}

/// What the module asks of a box's task.
#[derive(Debug)]
pub enum ToBox {
    Command(Box<CommandParams>, Reply<()>),
    /// The hosts followed now.
    Hosts(Vec<Followed>),
    /// Smart home devices removed from HomeSM: not reported again.
    Ignored(Vec<String>),
    /// Signed in again (added again): its address and its user.
    Login(Box<Login>),
    Stop,
}

/// Where a box answers and who signs in.
#[derive(Clone)]
pub struct Login {
    pub host: String,
    pub web_port: u16,
    pub tr064_port: u16,
    pub user: String,
    pub password: String,
}

impl std::fmt::Debug for Login {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Login")
            .field("host", &self.host)
            .field("user", &self.user)
            .finish_non_exhaustive()
    }
}

/// What a box's task tells the module.
#[derive(Debug)]
pub enum FromBox {
    /// What the box is changed: keep it.
    Profile { id: String, profile: Profile },
    /// The smart home devices it lists changed: keep them.
    Dect { id: String, dect: Vec<Dect> },
    /// What needs a person, or `None` when nothing does.
    Problem { id: String, problem: Option<String> },
}

/// What the jobs share: the box's two interfaces and their sign-ins.
pub struct Conn {
    pub tr: Tr064,
    pub web: Target,
    pub user: String,
    pub password: String,
    pub sid: Option<String>,
    pub desc: Option<Description>,
}

impl Conn {
    pub fn new(l: &Login) -> Conn {
        Conn {
            tr: Tr064::new(
                Target::plain(l.host.clone(), l.tr064_port),
                l.user.clone(),
                l.password.clone(),
            ),
            web: Target::plain(l.host.clone(), l.web_port),
            user: l.user.clone(),
            password: l.password.clone(),
            sid: None,
            desc: None,
        }
    }

    async fn description(&mut self) -> Result<Description, Fail> {
        if let Some(d) = &self.desc {
            return Ok(d.clone());
        }
        let d = self.tr.describe().await?;
        self.desc = Some(d.clone());
        Ok(d)
    }

    async fn call(
        &mut self,
        service: &str,
        action: &str,
        args: &[(&str, String)],
    ) -> Result<tr064::Args, Fail> {
        let d = self.description().await?;
        let control = d
            .control(service)
            .ok_or_else(|| Fail::Missing(format!("the box has no {service}")))?
            .to_owned();
        self.tr.call(service, &control, action, args).await
    }

    /// AHA-HTTP's session: `None` when the user may not use the smart home.
    async fn session(&mut self) -> Result<Option<String>, Fail> {
        if let Some(s) = &self.sid {
            return Ok(Some(s.clone()));
        }
        let s = aha::login(&self.web, &self.user, &self.password).await?;
        if !s.smart_home {
            return Ok(None);
        }
        self.sid = Some(s.sid.clone());
        Ok(Some(s.sid))
    }

    /// A smart home request, signed in again once when the session ended.
    async fn switch(
        &mut self,
        cmd: &str,
        ain: Option<&str>,
        extra: &[(&str, String)],
        limit: usize,
    ) -> Result<Option<String>, Fail> {
        for _ in 0..2 {
            let Some(sid) = self.session().await? else {
                return Ok(None);
            };
            match aha::switch(&self.web, &sid, cmd, ain, extra, limit).await {
                Err(Fail::Session) => self.sid = None,
                other => return other.map(Some),
            }
        }
        Err(Fail::Refused("the FRITZ!Box ends every session at once".into()))
    }
}

/// What one TR-064 read found.
#[derive(Debug, Clone, Default)]
pub struct TrRead {
    pub serial: String,
    pub model: String,
    pub firmware: String,
    pub uptime_s: Option<i64>,
    /// The line's state and speeds, for a box that reaches the internet.
    pub line: Option<(&'static str, Option<f64>, Option<f64>)>,
    pub guest_service: Option<String>,
    pub guest_on: Option<bool>,
    /// Each followed host's MAC and whether the box sees it now.
    pub hosts: Vec<(String, bool)>,
}

fn number(args: &tr064::Args, name: &str) -> Option<f64> {
    arg(args, name)?
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
}

/// Reads the box: what it is, its line, its guest Wi-Fi and the followed
/// hosts.
pub async fn read_tr(c: &mut Conn, followed: &[String]) -> Result<TrRead, Fail> {
    let desc = c.description().await?;
    let info = c.call(tr064::DEVICE_INFO, "GetInfo", &[]).await?;
    let mut r = TrRead {
        serial: arg(&info, "SerialNumber").unwrap_or_default().to_owned(),
        model: arg(&info, "ModelName")
            .filter(|m| !m.is_empty())
            .map_or_else(|| desc.model.clone(), str::to_owned),
        firmware: arg(&info, "SoftwareVersion").unwrap_or_default().to_owned(),
        uptime_s: number(&info, "UpTime").map(|v| v as i64),
        ..TrRead::default()
    };
    if desc.control(tr064::COMMON_IF).is_some() {
        let l = c.call(tr064::COMMON_IF, "GetCommonLinkProperties", &[]).await?;
        r.line = Some((
            model::line_state(arg(&l, "PhysicalLinkStatus").unwrap_or_default()),
            number(&l, "Layer1DownstreamMaxBitRate"),
            number(&l, "Layer1UpstreamMaxBitRate"),
        ));
    }
    if let Some(g) = desc.guest_wifi() {
        let w = c.call(&g, "GetInfo", &[]).await?;
        r.guest_on = arg(&w, "Enable").map(|v| v == "1");
        r.guest_service = Some(g);
    }
    if !followed.is_empty() && desc.control(tr064::HOSTS).is_some() {
        r.hosts = hosts(c, followed).await?;
    }
    Ok(r)
}

/// Whether each followed host is seen: from the host list where the box
/// gives one (FRITZ!OS 7.10 on), else asked one by one.
async fn hosts(c: &mut Conn, followed: &[String]) -> Result<Vec<(String, bool)>, Fail> {
    match c.call(tr064::HOSTS, "X_AVM-DE_GetHostListPath", &[]).await {
        Ok(a) => {
            let path = arg(&a, "X_AVM-DE_HostListPath").unwrap_or_default().to_owned();
            if !path.starts_with('/') {
                return Err(Fail::Other("the box gave no host list".into()));
            }
            let doc = c.tr.get(&path, tr064::MAX_HOST_LIST).await?;
            let list = tr064::hosts(&doc).map_err(Fail::Other)?;
            Ok(followed
                .iter()
                .map(|m| (m.clone(), list.iter().any(|h| &h.mac == m && h.active)))
                .collect())
        }
        Err(Fail::Missing(_)) => {
            let mut out = Vec::new();
            for m in followed {
                let active = match c
                    .call(
                        tr064::HOSTS,
                        "GetSpecificHostEntry",
                        &[("NewMACAddress", tr064::mac_colons(m).to_ascii_uppercase())],
                    )
                    .await
                {
                    Ok(a) => arg(&a, "Active") == Some("1"),
                    // A host the box no longer knows is not there.
                    Err(Fail::Other(_)) | Err(Fail::Missing(_)) => false,
                    Err(e) => return Err(e),
                };
                out.push((m.clone(), active));
            }
            Ok(out)
        }
        Err(e) => Err(e),
    }
}

/// The host list, for a person choosing what to follow.
pub async fn host_list(c: &mut Conn) -> Result<Vec<tr064::Host>, Fail> {
    let a = c.call(tr064::HOSTS, "X_AVM-DE_GetHostListPath", &[]).await?;
    let path = arg(&a, "X_AVM-DE_HostListPath").unwrap_or_default().to_owned();
    if !path.starts_with('/') {
        return Err(Fail::Other("the box gave no host list".into()));
    }
    let doc = c.tr.get(&path, tr064::MAX_HOST_LIST).await?;
    tr064::hosts(&doc).map_err(Fail::Other)
}

/// Reads the smart home's device list; `None` when the user may not use
/// the smart home.
pub async fn read_aha(c: &mut Conn) -> Result<Option<Vec<AhaDevice>>, Fail> {
    match c.switch("getdevicelistinfos", None, &[], aha::MAX_LIST).await? {
        Some(doc) => aha::devices(&doc).map(Some).map_err(Fail::Other),
        None => Ok(None),
    }
}

/// A request a command makes.
#[derive(Debug, Clone)]
enum Act {
    Tr064 {
        service: String,
        action: &'static str,
        args: Vec<(&'static str, String)>,
    },
    Aha {
        cmd: &'static str,
        ain: String,
        extra: Vec<(&'static str, String)>,
    },
}

async fn act(c: &mut Conn, a: &Act) -> Result<(), Fail> {
    match a {
        Act::Tr064 {
            service,
            action,
            args,
        } => {
            let args: Vec<(&str, String)> = args.iter().map(|(k, v)| (*k, v.clone())).collect();
            c.call(service, action, &args).await.map(|_| ())
        }
        Act::Aha { cmd, ain, extra } => {
            let extra: Vec<(&str, String)> = extra.iter().map(|(k, v)| (*k, v.clone())).collect();
            match c.switch(cmd, Some(ain), &extra, 4096).await? {
                Some(_) => Ok(()),
                None => Err(Fail::Refused(
                    "the FRITZ!Box user may not use the smart home".into(),
                )),
            }
        }
    }
}

/// What a command waits to see.
#[derive(Debug, Clone, PartialEq)]
enum Expect {
    On(bool),
    Setpoint(f64),
    Mode(&'static str),
    Level(f64),
    Position(f64),
    /// Taken is enough: a blind that stops.
    Taken,
    /// The box back with a later start.
    Restart,
}

#[derive(Debug)]
struct Pending {
    op: String,
    device: String,
    part: String,
    expect: Expect,
    cause: Cause,
    deadline: Instant,
    taken: bool,
    sent_at: i64,
}

enum Job {
    Tr,
    Aha,
    Act(String, Act),
}

enum Done {
    Tr(Result<TrRead, Fail>),
    Aha(Result<Option<Vec<AhaDevice>>, Fail>),
    Act(String, bool, Result<(), Fail>),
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

pub struct FritzBox {
    id: String,
    serial: String,
    notifier: Notifier,
    events: mpsc::Sender<FromBox>,
    timing: Timing,
    conn: Option<Conn>,
    profile: Profile,
    device: Device,
    dect: Vec<Dect>,
    ignored: Vec<String>,
    /// Each smart home device's description and whether it is present.
    dect_devices: HashMap<String, Device>,
    hosts: Vec<Followed>,
    /// When the box last saw each followed host.
    seen: HashMap<String, Instant>,
    started: Instant,
    since: Option<i64>,
    guest_on: Option<bool>,
    presses: HashMap<String, i64>,
    /// Each valve's comfort temperature in half degrees.
    komfort_of: HashMap<String, u32>,
    /// The last value sent of each, so that only changes go out.
    last: HashMap<(String, String, &'static str, &'static str), Data>,
    pending: Vec<Pending>,
    queue: VecDeque<Job>,
    busy: Option<BoxFuture<(Conn, Done)>>,
    tr_due: Instant,
    aha_due: Instant,
    tr_queued: bool,
    aha_queued: bool,
    aha_off_until: Option<Instant>,
    failures: u32,
    aha_failures: u32,
    problem: Option<String>,
    aha_problem: Option<String>,
    relogin: Option<Login>,
}

impl FritzBox {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        serial: String,
        login: &Login,
        profile: Profile,
        dect: Vec<Dect>,
        ignored: Vec<String>,
        hosts: Vec<Followed>,
        timing: Timing,
        notifier: Notifier,
        events: mpsc::Sender<FromBox>,
    ) -> FritzBox {
        let device = model::describe_box(&id, &serial, &profile, Availability::Unknown);
        let now = Instant::now();
        FritzBox {
            id,
            serial,
            notifier,
            events,
            timing,
            conn: Some(Conn::new(login)),
            profile,
            device,
            dect,
            ignored,
            dect_devices: HashMap::new(),
            hosts,
            seen: HashMap::new(),
            started: now,
            since: None,
            guest_on: None,
            presses: HashMap::new(),
            komfort_of: HashMap::new(),
            last: HashMap::new(),
            pending: Vec::new(),
            queue: VecDeque::new(),
            busy: None,
            tr_due: now,
            aha_due: now,
            tr_queued: false,
            aha_queued: false,
            aha_off_until: None,
            failures: 0,
            aha_failures: 0,
            problem: None,
            aha_problem: None,
            relogin: None,
        }
    }

    /// Serves the box until the module stops it.
    pub async fn run(mut self, mut rx: mpsc::Receiver<ToBox>) {
        self.notifier.device(self.device.clone());
        let known = self.dect.clone();
        for d in &known {
            self.describe_dect(d, Availability::Unknown);
        }
        for h in self.hosts.clone() {
            self.describe_host(&h);
        }
        loop {
            if self.busy.is_none()
                && let Some(job) = self.queue.pop_front()
            {
                self.start(job);
            }
            let wake = self.wake();
            tokio::select! {
                r = opt(&mut self.busy) => {
                    self.busy = None;
                    let (conn, done) = r;
                    self.conn = Some(match self.relogin.take() {
                        Some(l) => Conn::new(&l),
                        None => conn,
                    });
                    self.done(done);
                }
                _ = sleep_opt(wake) => self.tick(),
                m = rx.recv() => match m {
                    Some(ToBox::Command(p, reply)) => self.command(*p, reply),
                    Some(ToBox::Hosts(h)) => self.set_hosts(h),
                    Some(ToBox::Ignored(i)) => {
                        for ain in &i {
                            let id = model::dect_id(ain);
                            self.dect_devices.remove(&id);
                            self.last.retain(|k, _| k.0 != id);
                        }
                        self.dect.retain(|d| !i.contains(&d.ain));
                        self.ignored = i;
                    }
                    Some(ToBox::Login(l)) => {
                        // A job holds the connection while it runs: the
                        // next one takes the new sign-in.
                        if self.busy.is_some() {
                            self.relogin = Some(*l);
                        } else {
                            self.conn = Some(Conn::new(&l));
                        }
                        self.aha_off_until = None;
                        self.tr_due = Instant::now();
                        self.aha_due = Instant::now();
                    }
                    Some(ToBox::Stop) | None => return,
                },
            }
        }
    }

    /// When the task must next wake: a read due, a command's deadline.
    fn wake(&self) -> Option<Instant> {
        let mut at: Option<Instant> = None;
        let mut take = |t: Instant| at = Some(at.map_or(t, |a: Instant| a.min(t)));
        if !self.tr_queued {
            take(self.tr_due);
        }
        if !self.aha_queued {
            take(self.aha_off_until.map_or(self.aha_due, |u| u.max(self.aha_due)));
        }
        for p in &self.pending {
            take(p.deadline);
        }
        at
    }

    fn tick(&mut self) {
        let now = Instant::now();
        if !self.tr_queued && self.tr_due <= now {
            self.push(Job::Tr);
        }
        let allowed = self.aha_off_until.is_none_or(|u| u <= now);
        if !self.aha_queued && self.aha_due <= now && allowed {
            self.aha_off_until = None;
            self.push(Job::Aha);
        }
        self.expire(now);
    }

    /// Queues a job. Reads are always taken (one of each at most); commands
    /// are counted before they are queued.
    fn push(&mut self, job: Job) {
        match job {
            Job::Tr => self.tr_queued = true,
            Job::Aha => self.aha_queued = true,
            Job::Act(..) => {}
        }
        self.queue.push_back(job);
    }

    /// A read at once, ahead of what waits: after a command.
    fn read_now(&mut self, aha: bool) {
        if aha && !self.aha_queued {
            self.aha_queued = true;
            self.queue.push_front(Job::Aha);
        } else if !aha && !self.tr_queued {
            self.tr_queued = true;
            self.queue.push_front(Job::Tr);
        }
    }

    fn start(&mut self, job: Job) {
        let Some(mut c) = self.conn.take() else {
            tracing::warn!("{}: no connection for the next request", self.id);
            return;
        };
        let fut: BoxFuture<(Conn, Done)> = match job {
            Job::Tr => {
                let followed: Vec<String> = self.hosts.iter().map(|h| h.mac.clone()).collect();
                Box::pin(async move {
                    let r = read_tr(&mut c, &followed).await;
                    (c, Done::Tr(r))
                })
            }
            Job::Aha => Box::pin(async move {
                let r = read_aha(&mut c).await;
                (c, Done::Aha(r))
            }),
            Job::Act(op, a) => {
                let aha = matches!(a, Act::Aha { .. });
                Box::pin(async move {
                    let r = act(&mut c, &a).await;
                    (c, Done::Act(op, aha, r))
                })
            }
        };
        self.busy = Some(fut);
    }

    fn done(&mut self, d: Done) {
        match d {
            Done::Tr(r) => {
                self.tr_queued = false;
                self.tr_done(r);
            }
            Done::Aha(r) => {
                self.aha_queued = false;
                self.aha_done(r);
            }
            Done::Act(op, aha, r) => self.act_done(&op, aha, r),
        }
        self.confirm();
    }

    /// The next time a read is due: exactly one interval after the last
    /// one was due, or one interval from now when that has passed.
    fn next(due: Instant, interval: Duration) -> Instant {
        let next = due + interval;
        let now = Instant::now();
        if next <= now { now + interval } else { next }
    }

    // ------------------------------------------------------------- values

    /// Sends a value when it changed since it was last sent.
    fn put(&mut self, device: &str, part: &str, cap: &'static str, value: &'static str, data: Data) {
        let key = (device.to_owned(), part.to_owned(), cap, value);
        if self.last.get(&key) == Some(&data) {
            return;
        }
        let cause = self
            .pending
            .iter()
            .find(|p| p.taken && p.device == device && p.part == part)
            .map(|p| p.cause.clone());
        let quality = if data == Data::Null {
            Quality::Unavailable
        } else {
            Quality::Fresh
        };
        self.notifier.reading(
            Reading::new(device, part, cap, value, data.clone())
                .quality(quality)
                .cause(cause),
        );
        self.last.insert(key, data);
    }

    fn current(&self, device: &str, part: &str, cap: &'static str, value: &'static str) -> Option<&Data> {
        self.last.get(&(device.to_owned(), part.to_owned(), cap, value))
    }

    fn set_problem(&mut self, problem: Option<String>) {
        if self.problem != problem {
            self.problem = problem;
            self.tell_problem();
        }
    }

    fn set_aha_problem(&mut self, problem: Option<String>) {
        if self.aha_problem != problem {
            self.aha_problem = problem;
            self.tell_problem();
        }
    }

    fn tell_problem(&self) {
        let words: Vec<&str> = [&self.problem, &self.aha_problem]
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect();
        let _ = self.events.try_send(FromBox::Problem {
            id: self.id.clone(),
            problem: (!words.is_empty()).then(|| words.join("; ")),
        });
    }

    fn online(&mut self) {
        if self.device.availability == Availability::Online {
            return;
        }
        self.device.availability = Availability::Online;
        self.notifier.availability(&self.id, Availability::Online);
        for h in &self.hosts {
            self.notifier
                .availability(&model::host_id(&h.mac), Availability::Online);
        }
    }

    /// The box cannot be reached: nor can what it knows.
    fn offline(&mut self) {
        if self.device.availability == Availability::Offline {
            return;
        }
        self.device.availability = Availability::Offline;
        self.notifier.availability(&self.id, Availability::Offline);
        for h in &self.hosts {
            self.notifier
                .availability(&model::host_id(&h.mac), Availability::Offline);
        }
        for (id, d) in self.dect_devices.iter_mut() {
            if d.availability != Availability::Offline {
                d.availability = Availability::Offline;
                self.notifier.availability(id, Availability::Offline);
            }
        }
        self.last.clear();
    }

    fn describe_host(&mut self, h: &Followed) {
        let id = model::host_id(&h.mac);
        let mut d = model::describe_host(&id, &h.mac, &h.name, &self.id);
        if self.device.availability == Availability::Offline {
            d.availability = Availability::Offline;
        }
        self.notifier.device(d);
        let ms = i64::try_from(self.timing.away.as_millis()).unwrap_or(i64::MAX);
        self.put(
            &id,
            MAIN,
            "presence",
            "away_after",
            Data::Text(format_duration(ms)),
        );
    }

    fn set_hosts(&mut self, hosts: Vec<Followed>) {
        let new: Vec<Followed> = hosts
            .iter()
            .filter(|h| !self.hosts.iter().any(|o| o.mac == h.mac))
            .cloned()
            .collect();
        self.seen.retain(|m, _| hosts.iter().any(|h| &h.mac == m));
        let gone: Vec<String> = self
            .hosts
            .iter()
            .filter(|o| !hosts.iter().any(|h| h.mac == o.mac))
            .map(|o| model::host_id(&o.mac))
            .collect();
        self.last.retain(|k, _| !gone.contains(&k.0));
        self.hosts = hosts;
        for h in &new {
            self.describe_host(h);
        }
        if !new.is_empty() {
            self.read_now(false);
        }
    }

    /// Sends a smart home device's description when it changed, or its
    /// availability alone.
    fn describe_dect(&mut self, k: &Dect, availability: Availability) {
        let Some(mut dev) = model::describe_dect(k, &self.id) else {
            return;
        };
        dev.availability = availability;
        let id = dev.device.clone();
        let seen = self.dect_devices.get(&id).map(|old| {
            let mut o = old.clone();
            o.availability = availability;
            (o == dev, old.availability != availability)
        });
        match seen {
            Some((true, false)) => return,
            Some((true, true)) => self.notifier.availability(&id, availability),
            _ => self.notifier.device(dev.clone()),
        }
        if availability != Availability::Online {
            self.last.retain(|key, _| key.0 != id);
        }
        self.dect_devices.insert(id, dev);
    }

    // -------------------------------------------------------- TR-064 reads

    fn tr_done(&mut self, r: Result<TrRead, Fail>) {
        // Another box at the address (the home's router replaced, an address
        // given to another machine) is not this one.
        let r = r.and_then(|t| {
            if !t.serial.is_empty() && model::box_id(&t.serial).as_deref() != Some(self.id.as_str()) {
                Err(Fail::Other("another FRITZ!Box answers at its address".into()))
            } else {
                Ok(t)
            }
        });
        match r {
            Ok(t) => {
                self.failures = 0;
                self.set_problem(None);
                let profile = Profile {
                    model: t.model.clone(),
                    firmware: t.firmware.clone(),
                    line: t.line.is_some(),
                    guest: t.guest_service.clone(),
                };
                if profile != self.profile {
                    self.profile = profile.clone();
                    let _ = self.events.try_send(FromBox::Profile {
                        id: self.id.clone(),
                        profile,
                    });
                }
                let was = self.device.availability;
                let device = model::describe_box(&self.id, &self.serial, &self.profile, was);
                if device != self.device {
                    self.device = device;
                    self.device.availability = Availability::Online;
                    self.notifier.device(self.device.clone());
                    if was != Availability::Online {
                        for h in &self.hosts {
                            self.notifier
                                .availability(&model::host_id(&h.mac), Availability::Online);
                        }
                    }
                } else {
                    self.online();
                }
                let id = self.id.clone();
                if let Some(up) = t.uptime_s {
                    let candidate = now_ms() - up * 1000;
                    let since = match self.since {
                        Some(s) if (candidate - s).abs() < SAME_START_MS => s,
                        _ => candidate / 1000 * 1000,
                    };
                    self.since = Some(since);
                    self.put(&id, MAIN, "uptime", "since", Data::Text(format_rfc3339(since)));
                }
                if let Some((state, down, up)) = t.line {
                    self.put(&id, MAIN, "internet_line", "state", Data::Text(state.into()));
                    self.put(
                        &id,
                        MAIN,
                        "internet_line",
                        "download_rate",
                        down.map_or(Data::Null, Data::Number),
                    );
                    self.put(
                        &id,
                        MAIN,
                        "internet_line",
                        "upload_rate",
                        up.map_or(Data::Null, Data::Number),
                    );
                }
                if let Some(on) = t.guest_on {
                    self.guest_on = Some(on);
                    self.put(&id, GUEST, "onoff", "on", Data::Bool(on));
                }
                self.presence(&t.hosts);
                self.tr_due = Self::next(self.tr_due, self.timing.tr);
            }
            Err(e) => {
                self.failures += 1;
                let refused = matches!(e, Fail::Refused(_));
                if refused {
                    self.set_problem(Some(format!(
                        "{}: {e}; add the box again with the right user and password",
                        self.id
                    )));
                }
                if self.failures == OFFLINE_AFTER || (refused && self.failures == 1) {
                    tracing::warn!("{}: {e}", self.id);
                }
                if self.failures >= OFFLINE_AFTER || refused {
                    self.offline();
                }
                let after = if self.failures == 1 {
                    RETRY.min(self.timing.tr)
                } else {
                    self.timing.tr
                };
                self.tr_due = Instant::now() + after;
            }
        }
    }

    /// Each followed host: present while the box sees it, away once it has
    /// not seen it for the module's away time.
    fn presence(&mut self, seen: &[(String, bool)]) {
        let now = Instant::now();
        for (mac, active) in seen {
            if *active {
                self.seen.insert(mac.clone(), now);
            }
            let present = if *active {
                Some(true)
            } else {
                let from = self.seen.get(mac).copied().unwrap_or(self.started);
                (now.duration_since(from) >= self.timing.away).then_some(false)
            };
            if let Some(p) = present {
                self.put(&model::host_id(mac), MAIN, "presence", "present", Data::Bool(p));
            }
        }
    }

    // ---------------------------------------------------- the smart home

    fn aha_done(&mut self, r: Result<Option<Vec<AhaDevice>>, Fail>) {
        match r {
            Ok(Some(list)) => {
                self.aha_failures = 0;
                self.set_aha_problem(None);
                let listed: Vec<&AhaDevice> =
                    list.iter().filter(|d| !self.ignored.contains(&d.ain)).collect();
                let mut known = Vec::with_capacity(listed.len());
                for d in &listed {
                    let mut k = Dect::of(d);
                    // A device out of reach lists its values empty: keep what
                    // it had when it was last there.
                    if !d.present
                        && let Some(old) = self.dect.iter().find(|o| o.ain == k.ain)
                    {
                        k = old.clone();
                    }
                    known.push(k);
                }
                let old = std::mem::take(&mut self.dect);
                for o in &old {
                    if !known.iter().any(|k| k.ain == o.ain) {
                        let id = model::dect_id(&o.ain);
                        if self.dect_devices.remove(&id).is_some() {
                            self.notifier.removed(&id);
                        }
                        self.last.retain(|key, _| key.0 != id);
                    }
                }
                if known != old {
                    let _ = self.events.try_send(FromBox::Dect {
                        id: self.id.clone(),
                        dect: known.clone(),
                    });
                }
                self.dect = known.clone();
                for (k, d) in known.iter().zip(listed) {
                    let availability = if d.present {
                        Availability::Online
                    } else {
                        Availability::Offline
                    };
                    self.describe_dect(k, availability);
                    if d.present && k.kind().is_some() {
                        let id = model::dect_id(&k.ain);
                        for (part, cap, value, data) in model::dect_values(d, k) {
                            self.put(&id, &part, cap, value, data);
                        }
                        self.buttons(&id, d);
                        if let Some(c) = d
                            .hkr
                            .as_ref()
                            .and_then(|h| h.komfort)
                            .filter(|c| aha::celsius(*c).is_some())
                        {
                            self.komfort_of.insert(id, c);
                        }
                    }
                }
                self.aha_due = Self::next(self.aha_due, self.timing.aha);
            }
            Ok(None) => {
                self.set_aha_problem(Some(
                    "the FRITZ!Box user may not use the smart home (the right Smart Home): its FRITZ!SmartHome devices are not read"
                        .into(),
                ));
                let again = Instant::now() + NO_SMART_HOME_AGAIN;
                self.aha_off_until = Some(again);
                self.aha_due = again;
            }
            Err(e) => {
                self.aha_failures += 1;
                if matches!(e, Fail::Refused(_)) {
                    self.set_aha_problem(Some(format!("the smart home: {e}")));
                }
                if self.aha_failures == OFFLINE_AFTER {
                    tracing::warn!("{}: the smart home: {e}", self.id);
                }
                if self.aha_failures >= OFFLINE_AFTER {
                    let known = self.dect.clone();
                    for k in &known {
                        if self.dect_devices.contains_key(&model::dect_id(&k.ain)) {
                            self.describe_dect(k, Availability::Offline);
                        }
                    }
                }
                let after = if self.aha_failures == 1 {
                    RETRY.min(self.timing.aha)
                } else {
                    self.timing.aha
                };
                self.aha_due = Instant::now() + after;
            }
        }
    }

    /// A button's press shows as a later `lastpressedtimestamp`: one event
    /// per read, however often it was pressed since.
    fn buttons(&mut self, id: &str, d: &AhaDevice) {
        for (i, b) in d.buttons.iter().enumerate() {
            let Some(ts) = b.last else {
                continue;
            };
            if let Some(old) = self.presses.insert(b.identifier.clone(), ts)
                && ts > old
            {
                self.notifier
                    .event(id, &Dect::button_part(i), "button", "pressed", None);
            }
        }
    }

    // ----------------------------------------------------------- commands

    fn command(&mut self, p: CommandParams, reply: Reply<()>) {
        let planned = self.plan(&p).and_then(|plan| {
            if p.deadline_ms == 0 {
                Err(RpcError::new(code::DEADLINE_PASSED, "the deadline has passed"))
            } else if self.queue.len() >= MAX_JOBS || self.pending.len() >= MAX_PENDING {
                Err(RpcError::new(
                    code::BUSY,
                    "the FRITZ!Box has too many commands waiting",
                ))
            } else {
                Ok(plan)
            }
        });
        match planned {
            Ok((act, expect)) => {
                let mut wait = Duration::from_millis(p.deadline_ms);
                if expect == Expect::Restart {
                    wait = wait.max(RESTART_WAIT);
                }
                self.pending.push(Pending {
                    op: p.op.clone(),
                    device: p.device.clone(),
                    part: p.part.clone(),
                    expect,
                    cause: p.cause.clone(),
                    deadline: Instant::now() + wait,
                    taken: false,
                    sent_at: now_ms(),
                });
                self.queue.push_back(Job::Act(p.op, act));
                let _ = reply.send(Ok(()));
            }
            Err(e) => {
                let _ = reply.send(Err(e));
            }
        }
    }

    fn plan(&self, p: &CommandParams) -> Result<(Act, Expect), RpcError> {
        let num = |name: &str| p.args.get(name).and_then(Data::as_f64);
        if p.device == self.id {
            checks::check(&self.device.parts, p)?;
            return match (p.capability.as_str(), p.command.as_str()) {
                ("restart", _) => Ok((
                    Act::Tr064 {
                        service: tr064::DEVICE_CONFIG.into(),
                        action: "Reboot",
                        args: Vec::new(),
                    },
                    Expect::Restart,
                )),
                ("onoff", cmd) => {
                    let service = self.profile.guest.clone().ok_or_else(|| {
                        RpcError::new(code::UNSUPPORTED_COMMAND, "the box has no guest Wi-Fi")
                    })?;
                    let on = match cmd {
                        "turn_on" => true,
                        "turn_off" => false,
                        _ => !self.guest_on.unwrap_or(false),
                    };
                    Ok((
                        Act::Tr064 {
                            service,
                            action: "SetEnable",
                            args: vec![("NewEnable", if on { "1" } else { "0" }.into())],
                        },
                        Expect::On(on),
                    ))
                }
                _ => Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "the box does not take it",
                )),
            };
        }
        if self.hosts.iter().any(|h| model::host_id(&h.mac) == p.device) {
            return Err(RpcError::new(
                code::UNSUPPORTED_COMMAND,
                "a host followed as presence takes no commands",
            ));
        }
        let dev = self
            .dect_devices
            .get(&p.device)
            .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no device {}", p.device)))?;
        checks::check(&dev.parts, p)?;
        let k = self
            .dect
            .iter()
            .find(|d| model::dect_id(&d.ain) == p.device)
            .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no device {}", p.device)))?;
        let ain = k.ain.clone();
        let aha = |cmd: &'static str, extra: Vec<(&'static str, String)>| Act::Aha {
            cmd,
            ain: ain.clone(),
            extra,
        };
        Ok(match (p.capability.as_str(), p.command.as_str()) {
            ("onoff", cmd) => {
                let now = self
                    .current(&p.device, MAIN, "onoff", "on")
                    .and_then(Data::as_bool);
                let on = match cmd {
                    "turn_on" => true,
                    "turn_off" => false,
                    _ => !now.unwrap_or(false),
                };
                let act = if k.has(aha::bit::SOCKET) {
                    aha(if on { "setswitchon" } else { "setswitchoff" }, Vec::new())
                } else {
                    aha(
                        "setsimpleonoff",
                        vec![("onoff", if on { "1" } else { "0" }.into())],
                    )
                };
                (act, Expect::On(on))
            }
            ("level", _) => {
                let v = num("level").unwrap_or(0.0).round().clamp(0.0, 100.0);
                (
                    aha("setlevelpercentage", vec![("level", format!("{v}"))]),
                    Expect::Level(v),
                )
            }
            ("thermostat", "set_setpoint") => {
                let half = aha::half_degrees(num("setpoint").unwrap_or(20.0));
                (
                    aha("sethkrtsoll", vec![("param", half.to_string())]),
                    Expect::Setpoint(f64::from(half) / 2.0),
                )
            }
            ("thermostat", "set_mode") => {
                let mode = p.args.get("mode").and_then(Data::as_str).unwrap_or_default();
                match mode {
                    "off" => (
                        aha("sethkrtsoll", vec![("param", aha::HKR_OFF.to_string())]),
                        Expect::Mode("off"),
                    ),
                    "heat" => {
                        let komfort = self.komfort_of.get(&p.device).copied().unwrap_or(42);
                        (
                            aha("sethkrtsoll", vec![("param", komfort.to_string())]),
                            Expect::Mode("heat"),
                        )
                    }
                    _ => {
                        return Err(RpcError::new(
                            code::INVALID_ARGUMENTS,
                            "a FRITZ!DECT valve is off or heats",
                        ));
                    }
                }
            }
            ("window_covering", "open") => (
                aha("setblind", vec![("target", "open".into())]),
                Expect::Position(100.0),
            ),
            ("window_covering", "close") => (
                aha("setblind", vec![("target", "close".into())]),
                Expect::Position(0.0),
            ),
            ("window_covering", "stop") => (aha("setblind", vec![("target", "stop".into())]), Expect::Taken),
            ("window_covering", "set_position") => {
                let pos = num("position").unwrap_or(0.0).round().clamp(0.0, 100.0);
                (
                    aha("setlevelpercentage", vec![("level", format!("{}", 100.0 - pos))]),
                    Expect::Position(pos),
                )
            }
            _ => {
                return Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    format!("{} {} is not offered for this device", p.capability, p.command),
                ));
            }
        })
    }

    fn act_done(&mut self, op: &str, aha: bool, r: Result<(), Fail>) {
        let Some(i) = self.pending.iter().position(|p| p.op == op) else {
            return;
        };
        match r {
            Ok(()) => {
                let restart = self.pending[i].expect == Expect::Restart;
                self.pending[i].taken = true;
                if !restart {
                    self.read_now(aha);
                }
            }
            Err(e) => {
                let p = self.pending.remove(i);
                if matches!(e, Fail::Refused(_)) {
                    self.set_problem(Some(format!("{}: {e}", self.id)));
                }
                self.notifier.operation(
                    Operation::new(&p.op, OpState::Failed)
                        .error(format!("The FRITZ!Box did not do it: {e}.")),
                );
            }
        }
    }

    /// The words that confirm a command a read now shows done.
    fn shown(&self, p: &Pending) -> Option<String> {
        if !p.taken {
            return None;
        }
        let close = |d: Option<&Data>, v: f64| d.and_then(Data::as_f64).is_some_and(|x| (x - v).abs() < 1.0);
        match &p.expect {
            Expect::Restart => (self.device.availability == Availability::Online
                && self.since.is_some_and(|s| s >= p.sent_at - 2000))
            .then(|| "The FRITZ!Box started again.".to_owned()),
            Expect::On(on) => (self.current(&p.device, &p.part, "onoff", "on") == Some(&Data::Bool(*on)))
                .then(|| format!("The FRITZ!Box reported it {}.", if *on { "on" } else { "off" })),
            Expect::Setpoint(v) => close(self.current(&p.device, MAIN, "thermostat", "setpoint"), *v)
                .then(|| format!("The FRITZ!Box reported {v} °C.")),
            Expect::Mode(m) => (self.current(&p.device, MAIN, "thermostat", "mode")
                == Some(&Data::Text((*m).to_owned())))
            .then(|| format!("The FRITZ!Box reported the mode {m}.")),
            Expect::Level(v) => close(self.current(&p.device, MAIN, "level", "level"), *v)
                .then(|| format!("The FRITZ!Box reported {v} %.")),
            Expect::Position(v) => close(self.current(&p.device, MAIN, "window_covering", "position"), *v)
                .then(|| format!("The FRITZ!Box reported the position {v} %.")),
            Expect::Taken => Some("The FRITZ!Box took the command.".to_owned()),
        }
    }

    /// Commands whose outcome a read now shows.
    fn confirm(&mut self) {
        let mut i = 0;
        while i < self.pending.len() {
            match self.shown(&self.pending[i]) {
                Some(w) => {
                    let p = self.pending.remove(i);
                    self.notifier
                        .operation(Operation::new(&p.op, OpState::Confirmed).evidence(w));
                }
                None => i += 1,
            }
        }
    }

    fn expire(&mut self, now: Instant) {
        while let Some(i) = self.pending.iter().position(|p| p.deadline <= now) {
            let p = self.pending.remove(i);
            self.queue
                .retain(|j| !matches!(j, Job::Act(op, _) if *op == p.op));
            let update = match (p.taken, &p.expect) {
                (true, Expect::Restart) => Operation::new(&p.op, OpState::Sent)
                    .evidence("The FRITZ!Box took the restart but was not back before the deadline."),
                (true, _) => Operation::new(&p.op, OpState::Sent).evidence(
                    "The FRITZ!Box took the command; the device had not reported the new state before the deadline.",
                ),
                (false, _) => Operation::new(&p.op, OpState::Unknown)
                    .evidence("The FRITZ!Box did not answer before the deadline."),
            };
            self.notifier.operation(update);
        }
    }
}
