//! One task per TV: it connects with the family's protocol, turns what the
//! TV pushes into readings, sends commands and confirms them by what the
//! TV reports next, and tries again on a schedule when the TV cannot be
//! reached.
//!
//! A TV that is off is often not on the network at all. One whose network
//! address (MAC) is known stays `online` while it cannot be reached, its
//! `on` reported false and its other values unavailable, because `turn_on`
//! still reaches it: a Wake-on-LAN packet. One whose address is not known
//! is `offline`.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use homesm_base::{Cause, Data, Quality};
use homesm_modkit::Notifier;
use homesm_protocol::{Availability, CommandParams, OpState, Operation, Reading};
use tokio::sync::{Notify, mpsc};
use tokio::time::Instant;

use crate::android;
use crate::caps;
use crate::identity::Identity;
use crate::link::{Action, Info, Update};
use crate::samsung;
use crate::store::{App, Family, Key, MAX_APPS, Stored};
use crate::tls::{self, Expect};
use crate::webos;
use crate::wol;
use crate::ws::Fail;

/// Commands queued for one TV's task.
pub const QUEUE: usize = 16;
/// Commands waiting for the TV to report their result.
const MAX_PENDING: usize = 16;
/// When a TV that cannot be reached is tried again: LG and Samsung TVs
/// also announce themselves when they start, which brings them back at
/// once; Android TVs do not, so they are tried more often.
const RETRY: [u64; 4] = [5, 15, 30, 60];
const RETRY_LAST: Duration = Duration::from_secs(120);
const RETRY_ANDROID: [u64; 2] = [5, 15];
const RETRY_ANDROID_LAST: Duration = Duration::from_secs(30);
/// How often a TV that was sent a Wake-on-LAN packet is tried, until the
/// command's deadline.
const WAKE_RETRY: Duration = Duration::from_secs(2);
/// How long registering with a kept key may take (LG, Samsung).
const REGISTER: Duration = Duration::from_secs(10);
/// How often a Samsung TV's power state is read while a power command
/// waits for it.
const SAMSUNG_PENDING: Duration = Duration::from_secs(2);
/// A volume reported within this many percent of the one asked confirms it.
const VOLUME_TOLERANCE: f64 = 0.6;

pub enum ToTv {
    Command {
        params: CommandParams,
        at: Instant,
    },
    /// It announced itself at this address.
    Seen {
        host: String,
    },
    Stop,
}

pub enum FromTv {
    /// What it is or where it is changed: to be kept.
    Changed(Box<Stored>),
    /// A new key from the TV.
    Key { id: String, key: Key },
    /// Whether it must be added again, and why.
    Refused { id: String, why: Option<String> },
}

/// What every TV task shares.
#[derive(Clone)]
pub struct Shared {
    pub notifier: Notifier,
    pub up: mpsc::Sender<FromTv>,
    pub webos: webos::Ports,
    pub samsung: samsung::Ports,
    pub android: android::Ports,
    pub wol_to: std::net::SocketAddr,
    /// How often a Samsung TV's power state is read.
    pub samsung_every: Duration,
}

#[derive(Debug, Clone, PartialEq)]
enum Want {
    On(bool),
    Volume(f64),
    Muted(bool),
    App(String),
    Media(&'static [&'static str]),
    /// The TV's answer is all there is.
    Answer,
}

struct Pending {
    op: String,
    cause: Cause,
    expect: Want,
    deadline: Instant,
    req: Option<u64>,
    acked: bool,
    /// What it waits for, in plain words, for the evidence.
    what: &'static str,
}

#[derive(Default)]
struct State {
    on: Option<bool>,
    volume: Option<f64>,
    steps: Option<u32>,
    muted: Option<bool>,
    app: Option<String>,
    media: Option<&'static str>,
}

enum Conn {
    WebOs(Box<webos::Link>),
    Samsung(Box<samsung::Link>),
    Android(Box<android::Link>),
}

impl Conn {
    async fn next(&mut self) -> Result<Vec<Update>, String> {
        match self {
            Conn::WebOs(l) => l.next().await,
            Conn::Samsung(l) => l.next().await,
            Conn::Android(l) => l.next().await,
        }
    }

    async fn send(&mut self, n: u64, a: &Action, frame: bool) -> Result<Option<u64>, String> {
        match self {
            Conn::WebOs(l) => l.send(n, a).await,
            Conn::Samsung(l) => l.send(n, a, frame).await,
            Conn::Android(l) => l.send(a).await.map(|()| None),
        }
    }

    async fn close(self) {
        match self {
            Conn::WebOs(l) => l.close().await,
            Conn::Samsung(l) => l.close().await,
            Conn::Android(l) => l.close().await,
        }
    }
}

/// Why connecting failed.
enum Down {
    /// It cannot be reached now: tried again later.
    Away(String),
    /// It refuses this module: it must be added again.
    Refused(String),
}

enum Exit {
    Stop,
    Lost(String),
}

pub struct Tv {
    id: String,
    rec: Stored,
    key: Option<Key>,
    identity: Option<Arc<Identity>>,
    shared: Shared,
    connected: Arc<AtomicBool>,
    state: State,
    reported: HashMap<(&'static str, &'static str), Data>,
    pending: Vec<Pending>,
    seq: u64,
    failures: usize,
    retry_at: Option<Instant>,
    /// Tried every [`WAKE_RETRY`] until then, after a Wake-on-LAN packet.
    waking_until: Option<Instant>,
    /// A Samsung TV's next reading of its power state.
    read_at: Option<Instant>,
    /// The TV's own name, sent once as the suggested name.
    name: Option<String>,
    refused: Option<String>,
    availability: Option<Availability>,
}

impl Tv {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        rec: Stored,
        key: Option<Key>,
        identity: Option<Arc<Identity>>,
        shared: Shared,
        connected: Arc<AtomicBool>,
        name: Option<String>,
    ) -> Tv {
        let rec_refused = rec.refused.clone();
        Tv {
            id: rec.id.clone(),
            rec,
            key,
            identity,
            shared,
            connected,
            state: State::default(),
            reported: HashMap::new(),
            pending: Vec::new(),
            seq: 0,
            failures: 0,
            retry_at: None,
            waking_until: None,
            read_at: None,
            name,
            refused: rec_refused,
            availability: None,
        }
    }

    /// Runs until `stop` is notified or the module sends [`ToTv::Stop`].
    pub async fn run(mut self, mut rx: mpsc::Receiver<ToTv>, stop: Arc<Notify>) {
        self.announce(Availability::Unknown);
        loop {
            if self.refused.is_none() {
                let c = tokio::select! {
                    biased;
                    _ = stop.notified() => return,
                    c = self.connect() => c,
                };
                match c {
                    Ok(conn) => match self.connected(conn, &mut rx, &stop).await {
                        Exit::Stop => return,
                        Exit::Lost(why) => self.down(&why),
                    },
                    Err(Down::Away(why)) => self.down(&why),
                    Err(Down::Refused(why)) => self.refuse(why).await,
                }
            }
            // Away (or refused): wait for the next try, a command, an announcement.
            loop {
                let wake = self.next_wake();
                tokio::select! {
                    biased;
                    _ = stop.notified() => return,
                    m = rx.recv() => match m {
                        None | Some(ToTv::Stop) => return,
                        Some(ToTv::Command { params, at }) => self.command_away(params, at).await,
                        Some(ToTv::Seen { host }) => {
                            self.moved(host).await;
                            if self.refused.is_none() {
                                break;
                            }
                        }
                    },
                    _ = tokio::time::sleep_until(wake) => {
                        self.expire();
                        let due = self.retry_at.is_some_and(|t| t <= Instant::now())
                            || self.waking_until.is_some_and(|t| t > Instant::now());
                        if due && self.refused.is_none() {
                            break;
                        }
                        if self.waking_until.is_some_and(|t| t <= Instant::now()) {
                            self.waking_until = None;
                        }
                    }
                }
            }
        }
    }

    fn wakeable(&self) -> bool {
        !self.rec.macs.is_empty()
    }

    fn announce(&mut self, availability: Availability) {
        self.availability = Some(availability);
        let d = caps::device(&self.rec, availability, self.name.take());
        self.shared.notifier.device(d);
    }

    fn set_availability(&mut self, a: Availability) {
        if self.availability != Some(a) {
            self.availability = Some(a);
            self.shared.notifier.availability(&self.id, a);
        }
    }

    /// Keeps what changed and tells the core when its description changed.
    async fn changed(&mut self) {
        let _ = self
            .shared
            .up
            .send(FromTv::Changed(Box::new(self.rec.clone())))
            .await;
        let a = self.availability.unwrap_or(Availability::Unknown);
        let d = caps::device(&self.rec, a, None);
        self.shared.notifier.device(d);
    }

    fn next_wake(&self) -> Instant {
        let mut t = Instant::now() + Duration::from_secs(3600);
        for p in &self.pending {
            t = t.min(p.deadline);
        }
        if self.connected.load(Ordering::Relaxed) {
            if let Some(r) = self.read_at {
                t = t.min(r);
            }
        } else {
            if let Some(r) = self.retry_at {
                t = t.min(r);
            }
            if self.waking_until.is_some_and(|w| w > Instant::now()) {
                t = t.min(Instant::now() + WAKE_RETRY);
            }
        }
        t
    }

    // ------------------------------------------------------------ readings

    fn report(&mut self, cap: &'static str, value: &'static str, data: Data, cause: Option<Cause>) {
        if self.reported.get(&(cap, value)) == Some(&data) {
            return;
        }
        self.reported.insert((cap, value), data.clone());
        self.shared
            .notifier
            .reading(Reading::new(self.id.clone(), "main", cap, value, data).cause(cause));
    }

    /// The values a TV has besides `on`, as no value: it is away or in standby.
    fn report_quiet(&mut self, quality: Quality) {
        let mut vals: Vec<(&'static str, &'static str)> = Vec::new();
        if matches!(self.rec.family, Family::WebOs | Family::Android) {
            vals.extend([("volume", "volume"), ("volume", "muted"), ("tv_remote", "app")]);
        }
        if self.rec.family == Family::WebOs {
            vals.push(("tv_remote", "input"));
        }
        for (cap, value) in vals {
            if quality == Quality::Fresh && cap == "volume" {
                continue;
            }
            let key = (cap, value);
            if self.reported.get(&key) == Some(&Data::Null) {
                continue;
            }
            self.reported.insert(key, Data::Null);
            self.shared
                .notifier
                .reading(Reading::new(self.id.clone(), "main", cap, value, Data::Null).quality(quality));
        }
        if self.rec.family == Family::WebOs {
            self.report("media_playback", "state", Data::Text("off".into()), None);
        }
    }

    /// The cause of the pending command that `fits` confirms, if any.
    fn cause_for(&self, fits: impl Fn(&Want) -> bool) -> Option<Cause> {
        self.pending
            .iter()
            .find(|p| fits(&p.expect))
            .map(|p| p.cause.clone())
    }

    fn app_name(&self, id: &str) -> Option<String> {
        if self.rec.family == Family::Android && android::is_system(id) {
            return None;
        }
        let a = self.rec.apps.iter().find(|a| a.id == id)?;
        caps::app_options(&self.rec)
            .into_iter()
            .find(|(_, x)| x.id == a.id)
            .map(|(n, _)| n)
    }

    fn report_app(&mut self) {
        let on = self.state.on != Some(false);
        let app = self.state.app.clone().filter(|_| on);
        let fits = |e: &Want| matches!(e, Want::App(a) if Some(a) == app.as_ref());
        let cause = self.cause_for(fits);
        if matches!(self.rec.family, Family::WebOs | Family::Android) {
            let name = app.as_deref().and_then(|a| self.app_name(a));
            self.report(
                "tv_remote",
                "app",
                name.map_or(Data::Null, Data::Text),
                cause.clone(),
            );
        }
        if self.rec.family == Family::WebOs {
            let input = app.as_deref().and_then(|a| {
                self.rec
                    .inputs
                    .iter()
                    .find(|i| i.app == a)
                    .map(|i| i.label.clone())
            });
            self.report("tv_remote", "input", input.map_or(Data::Null, Data::Text), cause);
        }
    }

    // ------------------------------------------------------------ connecting

    async fn connect(&mut self) -> Result<Conn, Down> {
        let host = self.rec.host.clone();
        match self.rec.family {
            Family::WebOs => self.connect_webos(&host).await,
            Family::Samsung => self.connect_samsung(&host).await,
            Family::Android => self.connect_android(&host).await,
        }
    }

    fn expect(&self) -> (Expect, Option<Arc<std::sync::Mutex<Option<tls::Seen>>>>) {
        match &self.rec.pin {
            Some(p) => (Expect::Pin(p.clone()), None),
            None => {
                let (e, slot) = Expect::learn();
                (e, Some(slot))
            }
        }
    }

    async fn connect_webos(&mut self, host: &str) -> Result<Conn, Down> {
        let key = self
            .key
            .clone()
            .ok_or_else(|| Down::Refused("no client key is kept for it".into()))?;
        let (expect, slot) = self.expect();
        let (mut ws, secure) = webos::open(host, self.shared.webos, Some(self.rec.secure), expect)
            .await
            .map_err(fail)?;
        let mut changed = false;
        if secure && let Some(s) = slot.as_ref().and_then(tls::seen) {
            self.rec.pin = Some(s.sha256);
            changed = true;
        }
        if secure != self.rec.secure {
            self.rec.secure = secure;
            changed = true;
        }
        if let Err(e) = webos::hello(&mut ws).await {
            return Err(Down::Away(e));
        }
        match webos::register(&mut ws, Some(&key), REGISTER).await {
            Ok(_) => {}
            Err(webos::RegError::Prompted) => {
                return Err(Down::Refused(
                    "the TV asks again whether to allow HomeSM: it has forgotten it".into(),
                ));
            }
            Err(webos::RegError::Denied(e)) => {
                return Err(Down::Refused(format!("the TV refuses HomeSM ({e})")));
            }
            Err(webos::RegError::Fail(e)) => return Err(Down::Away(e)),
        }
        let pin = if secure { self.rec.pin.clone() } else { None };
        let (link, info) = webos::Link::start(ws, pin).await.map_err(Down::Away)?;
        if self.take_info(info) || changed {
            self.changed().await;
        }
        Ok(Conn::WebOs(Box::new(link)))
    }

    async fn connect_samsung(&mut self, host: &str) -> Result<Conn, Down> {
        let info = samsung::info(host, self.shared.samsung)
            .await
            .map_err(Down::Away)?;
        let mut changed = self.take_info(Info {
            maker: Some("Samsung".into()),
            model: Some(info.model.clone()).filter(|m| !m.is_empty()),
            software: None,
            macs: info.mac.clone().into_iter().collect(),
        });
        if info.frame != self.rec.frame {
            self.rec.frame = info.frame;
            changed = true;
        }
        if info.udn.is_some() && info.udn != self.rec.udn {
            self.rec.udn = info.udn.clone();
            changed = true;
        }
        if changed {
            self.changed().await;
        }
        let (expect, slot) = self.expect();
        let r = samsung::open(
            host,
            self.shared.samsung,
            self.rec.secure,
            self.key.as_ref(),
            expect,
            REGISTER,
        )
        .await;
        let (mut link, key) = match r {
            Ok(x) => x,
            Err(samsung::OpenError::Denied) => {
                return Err(Down::Refused("the TV refuses HomeSM's remote".into()));
            }
            Err(samsung::OpenError::NoAnswer) => {
                return Err(Down::Refused(
                    "the TV asks again whether to allow HomeSM: it has forgotten it".into(),
                ));
            }
            Err(samsung::OpenError::Fail(f)) => return Err(fail(f)),
        };
        if self.rec.secure
            && self.rec.pin.is_none()
            && let Some(s) = slot.as_ref().and_then(tls::seen)
        {
            self.rec.pin = Some(s.sha256);
            self.changed().await;
        }
        if let Some(k) = key
            && Some(&k) != self.key.as_ref()
        {
            self.key = Some(k.clone());
            let _ = self
                .shared
                .up
                .send(FromTv::Key {
                    id: self.id.clone(),
                    key: k,
                })
                .await;
        }
        let _ = link.ask_apps().await;
        self.state.on = Some(info.power.unwrap_or(true));
        self.read_at = Some(Instant::now() + self.shared.samsung_every);
        Ok(Conn::Samsung(Box::new(link)))
    }

    async fn connect_android(&mut self, host: &str) -> Result<Conn, Down> {
        let id = self
            .identity
            .clone()
            .ok_or_else(|| Down::Refused("this module's identity for Android TVs is not kept".into()))?;
        let (expect, slot) = self.expect();
        let link = android::open(host, self.shared.android.remote, &id, expect)
            .await
            .map_err(fail)?;
        if let Some(s) = slot.as_ref().and_then(tls::seen) {
            self.rec.pin = Some(s.sha256);
            self.changed().await;
        }
        Ok(Conn::Android(Box::new(link)))
    }

    /// Takes what the TV said about itself; whether anything changed.
    fn take_info(&mut self, i: Info) -> bool {
        let mut changed = false;
        for (have, new) in [
            (&mut self.rec.maker, i.maker),
            (&mut self.rec.model, i.model),
            (&mut self.rec.software, i.software),
        ] {
            if let Some(n) = new
                && *have != n
            {
                *have = n;
                changed = true;
            }
        }
        for m in i.macs {
            if !self.rec.macs.contains(&m) && self.rec.macs.len() < 4 {
                self.rec.macs.push(m);
                changed = true;
            }
        }
        if self.rec.macs.is_empty()
            && let Some(m) = wol::neighbour(&self.rec.host)
        {
            self.rec.macs.push(m);
            changed = true;
        }
        changed
    }

    async fn connected(&mut self, mut conn: Conn, rx: &mut mpsc::Receiver<ToTv>, stop: &Notify) -> Exit {
        self.failures = 0;
        self.retry_at = None;
        self.waking_until = None;
        self.connected.store(true, Ordering::Relaxed);
        tracing::info!("{} is connected at {}", self.id, self.rec.host);
        self.set_availability(Availability::Online);
        if self.take_info(Info::default()) {
            self.changed().await;
        }
        // An LG TV that answers is on until its power state says otherwise
        // (older software has no power state at all).
        if self.rec.family == Family::WebOs && self.state.on.is_none() {
            self.state.on = Some(true);
        }
        if let Some(on) = self.state.on {
            self.power(on);
        }
        let exit = loop {
            let wake = self.next_wake();
            tokio::select! {
                biased;
                _ = stop.notified() => break Exit::Stop,
                m = rx.recv() => match m {
                    None | Some(ToTv::Stop) => break Exit::Stop,
                    Some(ToTv::Command { params, at }) => {
                        if let Err(e) = self.command(&mut conn, params, at).await {
                            break Exit::Lost(e);
                        }
                    }
                    Some(ToTv::Seen { host }) => {
                        if host != self.rec.host {
                            self.moved(host).await;
                            break Exit::Lost("it is at another address now".into());
                        }
                    }
                },
                u = conn.next() => match u {
                    Ok(updates) => {
                        for u in updates {
                            self.apply(u).await;
                        }
                    }
                    Err(e) => break Exit::Lost(e),
                },
                _ = tokio::time::sleep_until(wake) => {
                    self.expire();
                    if self.read_at.is_some_and(|t| t <= Instant::now()) {
                        self.read_samsung().await;
                    }
                }
            }
        };
        self.connected.store(false, Ordering::Relaxed);
        self.read_at = None;
        if let Exit::Stop = exit {
            conn.close().await;
        }
        exit
    }

    async fn read_samsung(&mut self) {
        let waiting = self.pending.iter().any(|p| matches!(p.expect, Want::On(_)));
        self.read_at = Some(
            Instant::now()
                + if waiting {
                    SAMSUNG_PENDING
                } else {
                    self.shared.samsung_every
                },
        );
        match samsung::info(&self.rec.host, self.shared.samsung).await {
            Ok(i) => self.apply(Update::Power(i.power.unwrap_or(true))).await,
            Err(e) => tracing::debug!("{}: {e}", self.id),
        }
    }

    fn down(&mut self, why: &str) {
        self.connected.store(false, Ordering::Relaxed);
        if self.failures == 0 {
            tracing::info!("{} cannot be reached: {why}", self.id);
        }
        let (steps, last): (&[u64], Duration) = match self.rec.family {
            Family::Android => (&RETRY_ANDROID, RETRY_ANDROID_LAST),
            _ => (&RETRY, RETRY_LAST),
        };
        let wait = steps
            .get(self.failures)
            .map(|s| Duration::from_secs(*s))
            .unwrap_or(last);
        self.failures += 1;
        self.retry_at = Some(Instant::now() + wait);
        // A TV told to turn off leaves the network: that is its answer.
        self.settle_on(false, "It went off the network after it was told to turn off.");
        self.away();
    }

    /// Unreachable: off, as far as anyone can tell, when it can be woken.
    fn away(&mut self) {
        if self.wakeable() {
            self.set_availability(Availability::Online);
            self.state = State::default();
            self.power_report(false, None);
            self.report_quiet(Quality::Unavailable);
            // A command to turn it off is done: it is off.
            self.settle_on(false, "It does not answer on the network, as when it is off.");
        } else {
            self.set_availability(Availability::Offline);
            self.reported.clear();
            self.state = State::default();
            for p in std::mem::take(&mut self.pending) {
                self.shared.notifier.operation(
                    Operation::new(&p.op, OpState::Unknown)
                        .evidence("The TV went away before it reported the result."),
                );
            }
        }
    }

    async fn refuse(&mut self, why: String) {
        tracing::warn!("{}: {why}", self.id);
        self.refused = Some(why.clone());
        self.rec.refused = Some(why.clone());
        self.changed().await;
        self.retry_at = None;
        let _ = self
            .shared
            .up
            .send(FromTv::Refused {
                id: self.id.clone(),
                why: Some(why),
            })
            .await;
        self.connected.store(false, Ordering::Relaxed);
        self.away();
    }

    async fn moved(&mut self, host: String) {
        if host != self.rec.host {
            tracing::info!("{} is at {host} now", self.id);
            self.rec.host = host;
            self.changed().await;
        }
        if self.refused.is_none() {
            self.retry_at = Some(Instant::now());
        }
    }

    // ------------------------------------------------------------ updates

    fn power_report(&mut self, on: bool, cause: Option<Cause>) {
        self.report("onoff", "on", Data::Bool(on), cause);
    }

    fn power(&mut self, on: bool) {
        self.state.on = Some(on);
        let cause = self.cause_for(|e| *e == Want::On(on));
        self.power_report(on, cause);
        if on {
            if self.rec.family == Family::WebOs
                && let Some(m) = self.state.media
            {
                let c = self.cause_for(|e| matches!(e, Want::Media(s) if s.contains(&m)));
                self.report("media_playback", "state", Data::Text(m.into()), c);
            }
            self.report_app();
        } else {
            self.report_quiet(Quality::Fresh);
        }
        self.settle_on(
            on,
            if on {
                "The TV reported on."
            } else {
                "The TV reported off."
            },
        );
    }

    fn settle_on(&mut self, on: bool, evidence: &str) {
        self.settle(|e| *e == Want::On(on), evidence);
    }

    /// Confirms the commands waiting for what `fits`.
    fn settle(&mut self, fits: impl Fn(&Want) -> bool, evidence: &str) {
        let (done, rest): (Vec<Pending>, Vec<Pending>) = std::mem::take(&mut self.pending)
            .into_iter()
            .partition(|p| fits(&p.expect));
        self.pending = rest;
        for p in done {
            self.shared
                .notifier
                .operation(Operation::new(&p.op, OpState::Confirmed).evidence(evidence));
        }
    }

    async fn apply(&mut self, u: Update) {
        match u {
            Update::Power(on) => {
                if self.state.on != Some(on) || !self.reported.contains_key(&("onoff", "on")) {
                    self.power(on);
                } else {
                    self.settle_on(
                        on,
                        if on {
                            "The TV reported on."
                        } else {
                            "The TV reported off."
                        },
                    );
                }
            }
            Update::Volume(v) => {
                self.state.volume = Some(v);
                let fits = |e: &Want| matches!(e, Want::Volume(t) if (t - v).abs() <= VOLUME_TOLERANCE);
                let cause = self.cause_for(fits);
                self.report("volume", "volume", Data::Number(v), cause);
                self.settle(fits, "The TV reported the new volume.");
            }
            Update::VolumeSteps(n) => self.state.steps = Some(n),
            Update::Muted(m) => {
                self.state.muted = Some(m);
                let cause = self.cause_for(|e| *e == Want::Muted(m));
                self.report("volume", "muted", Data::Bool(m), cause);
                self.settle(|e| *e == Want::Muted(m), "The TV reported it.");
            }
            Update::App(app) => {
                if self.rec.family == Family::Android
                    && let Some(p) = &app
                    && !android::is_system(p)
                    && !self.rec.apps.iter().any(|a| &a.id == p)
                    && self.rec.apps.len() < MAX_APPS
                {
                    self.rec.apps.push(App {
                        id: p.clone(),
                        name: crate::store::name(p),
                        kind: None,
                    });
                    self.changed().await;
                }
                self.state.app = app.clone();
                self.report_app();
                if let Some(a) = app {
                    self.settle(|e| *e == Want::App(a.clone()), "The TV reported it in front.");
                }
            }
            Update::Apps(apps) => {
                if self.rec.family != Family::Android && apps != self.rec.apps {
                    self.rec.apps = apps;
                    self.changed().await;
                    self.report_app();
                }
            }
            Update::Inputs(inputs) => {
                if inputs != self.rec.inputs {
                    self.rec.inputs = inputs;
                    self.changed().await;
                    self.report_app();
                }
            }
            Update::Media(m) => {
                self.state.media = Some(m);
                if self.state.on != Some(false) {
                    let fits = |e: &Want| matches!(e, Want::Media(s) if s.contains(&m));
                    let cause = self.cause_for(fits);
                    self.report("media_playback", "state", Data::Text(m.into()), cause);
                    self.settle(fits, "The TV reported what plays.");
                }
            }
            Update::Info(i) => {
                if self.take_info(i) {
                    self.changed().await;
                }
            }
            Update::Done(n, r) => {
                let Some(i) = self.pending.iter().position(|p| p.req == Some(n)) else {
                    return;
                };
                match r {
                    Ok(()) if self.pending[i].expect == Want::Answer => {
                        let p = self.pending.remove(i);
                        self.shared.notifier.operation(
                            Operation::new(&p.op, OpState::Confirmed).evidence("The TV acknowledged it."),
                        );
                    }
                    Ok(()) => self.pending[i].acked = true,
                    Err(e) => {
                        let p = self.pending.remove(i);
                        self.shared
                            .notifier
                            .operation(Operation::new(&p.op, OpState::Failed).error(e));
                    }
                }
            }
        }
    }

    /// Ends the commands whose deadline has passed.
    fn expire(&mut self) {
        let now = Instant::now();
        let (late, rest): (Vec<Pending>, Vec<Pending>) = std::mem::take(&mut self.pending)
            .into_iter()
            .partition(|p| p.deadline <= now);
        self.pending = rest;
        for p in late {
            let op = if p.acked {
                Operation::new(&p.op, OpState::Sent).evidence(format!(
                    "The TV acknowledged it; it did not report {} before the deadline.",
                    p.what
                ))
            } else {
                Operation::new(&p.op, OpState::Unknown)
                    .evidence(format!("The TV did not report {} before the deadline.", p.what))
            };
            self.shared.notifier.operation(op);
        }
    }

    // ------------------------------------------------------------ commands

    fn deadline(p: &CommandParams, at: Instant) -> Instant {
        at + Duration::from_millis(p.deadline_ms)
    }

    fn finish(&self, op: &str, state: OpState, evidence: &str) {
        self.shared
            .notifier
            .operation(Operation::new(op, state).evidence(evidence));
    }

    fn fail(&self, op: &str, error: String) {
        self.shared
            .notifier
            .operation(Operation::new(op, OpState::Failed).error(error));
    }

    fn wait(&mut self, p: &CommandParams, at: Instant, expect: Want, req: Option<u64>, what: &'static str) {
        if self.pending.len() >= MAX_PENDING {
            let old = self.pending.remove(0);
            self.finish(&old.op, OpState::Unknown, "Too many commands waited for the TV.");
        }
        self.pending.push(Pending {
            op: p.op.clone(),
            cause: p.cause.clone(),
            expect,
            deadline: Self::deadline(p, at),
            req,
            acked: false,
            what,
        });
    }

    /// A command while the TV cannot be reached: only turning it on means
    /// anything, with Wake-on-LAN.
    async fn command_away(&mut self, p: CommandParams, at: Instant) {
        if Self::deadline(&p, at) <= Instant::now() {
            return self.fail(&p.op, "the deadline passed before it could be sent".into());
        }
        let on = match (p.capability.as_str(), p.command.as_str()) {
            ("onoff", "turn_on" | "toggle") => true,
            ("onoff", "turn_off") => false,
            _ => return self.fail(&p.op, "the TV cannot be reached".into()),
        };
        if !on {
            return self.finish(
                &p.op,
                OpState::Confirmed,
                "It does not answer on the network, as when it is off.",
            );
        }
        if let Some(why) = &self.refused {
            return self.fail(&p.op, format!("add the TV again first: {why}"));
        }
        match wol::wake(&self.rec.macs, self.shared.wol_to).await {
            Ok(n) if n > 0 => {
                tracing::info!("{}: Wake-on-LAN sent to {n} addresses", self.id);
                let deadline = Self::deadline(&p, at);
                self.waking_until = Some(deadline);
                self.retry_at = Some(Instant::now() + WAKE_RETRY);
                self.wait(&p, at, Want::On(true), None, "on");
            }
            Ok(_) => self.fail(
                &p.op,
                "its network address is not known: turn it on once by hand".into(),
            ),
            Err(e) => self.fail(&p.op, format!("Wake-on-LAN could not be sent: {e}")),
        }
    }

    /// Sends a command to a connected TV. An error is the connection's.
    async fn command(&mut self, conn: &mut Conn, p: CommandParams, at: Instant) -> Result<(), String> {
        if Self::deadline(&p, at) <= Instant::now() {
            self.fail(&p.op, "the deadline passed before it could be sent".into());
            return Ok(());
        }
        self.seq += 1;
        let n = self.seq;
        let text = |k: &str| match p.args.get(k) {
            Some(Data::Text(t)) => t.clone(),
            _ => String::new(),
        };
        let family = self.rec.family;
        let on = self.state.on;
        // (actions, what confirms them, what is waited for)
        let plan: (Vec<Action>, Option<Want>, &'static str) =
            match (p.capability.as_str(), p.command.as_str()) {
                ("onoff", c) => {
                    let want = match c {
                        "turn_on" => true,
                        "turn_off" => false,
                        _ => on != Some(true),
                    };
                    if on == Some(want) {
                        self.finish(
                            &p.op,
                            OpState::Confirmed,
                            if want { "It is on." } else { "It is off." },
                        );
                        return Ok(());
                    }
                    if !want {
                        (vec![Action::PowerOff], Some(Want::On(false)), "off")
                    } else if family == Family::Samsung && !self.rec.macs.is_empty() {
                        // In standby a Samsung TV may not take keys; the packet wakes it.
                        let _ = wol::wake(&self.rec.macs, self.shared.wol_to).await;
                        (vec![Action::PowerOn], Some(Want::On(true)), "on")
                    } else {
                        (vec![Action::PowerOn], Some(Want::On(true)), "on")
                    }
                }
                ("volume", "set_volume") => {
                    let v = match p.args.get("volume") {
                        Some(Data::Number(v)) => *v,
                        _ => 0.0,
                    };
                    match family {
                        Family::Android => {
                            let (Some(cur), Some(steps)) = (self.state.volume, self.state.steps) else {
                                self.fail(&p.op, "the TV has not reported its volume yet".into());
                                return Ok(());
                            };
                            let to = (v * steps as f64 / 100.0).round();
                            let from = (cur * steps as f64 / 100.0).round();
                            let target = (to * 100.0 / steps as f64).round();
                            if to == from {
                                self.finish(&p.op, OpState::Confirmed, "The volume is there already.");
                                return Ok(());
                            }
                            let n = ((to - from) as i32).clamp(-android::MAX_STEPS, android::MAX_STEPS);
                            (
                                vec![Action::VolumeSteps(n)],
                                Some(Want::Volume(target)),
                                "the new volume",
                            )
                        }
                        _ => (
                            vec![Action::SetVolume(v)],
                            Some(Want::Volume(v.round())),
                            "the new volume",
                        ),
                    }
                }
                ("volume", "mute") => {
                    let m = matches!(p.args.get("muted"), Some(Data::Bool(true)));
                    if family == Family::Android && self.state.muted == Some(m) {
                        self.finish(&p.op, OpState::Confirmed, "It is so already.");
                        return Ok(());
                    }
                    (vec![Action::Mute(m)], Some(Want::Muted(m)), "the mute")
                }
                ("media_playback", c) => {
                    let (a, s): (Action, &'static [&'static str]) = match c {
                        "play" => (Action::Play, &["playing"]),
                        "pause" => (Action::Pause, &["paused", "stopped"]),
                        _ => (Action::Stop, &["stopped"]),
                    };
                    (vec![a], Some(Want::Media(s)), "what plays")
                }
                ("tv_remote", "press") => (vec![Action::Key(text("key"))], None, ""),
                ("tv_remote", "launch") => {
                    let Some(app) = caps::app_named(&self.rec, &text("app")).cloned() else {
                        self.fail(&p.op, "the TV no longer has this app".into());
                        return Ok(());
                    };
                    let expect = match family {
                        Family::Samsung => Want::Answer,
                        _ => Want::App(app.id.clone()),
                    };
                    (vec![Action::Launch(app)], Some(expect), "the app in front")
                }
                ("tv_remote", "choose_input") => {
                    let label = text("input");
                    let Some(i) = self.rec.inputs.iter().find(|i| i.label == label).cloned() else {
                        self.fail(&p.op, "the TV no longer has this input".into());
                        return Ok(());
                    };
                    let app = i.app.clone();
                    (vec![Action::Input(i)], Some(Want::App(app)), "the input in front")
                }
                (cap, cmd) => {
                    self.fail(&p.op, format!("{cap} has no command {cmd}"));
                    return Ok(());
                }
            };
        let (actions, expect, what) = plan;
        let mut req = None;
        for a in &actions {
            match conn.send(n, a, self.rec.frame).await {
                Ok(r) => req = req.or(r),
                Err(e) if e.starts_with("sending failed") || e.starts_with("the pointer") => {
                    self.fail(&p.op, e.clone());
                    return Err(e);
                }
                Err(e) => {
                    self.fail(&p.op, e);
                    return Ok(());
                }
            }
        }
        match expect {
            None => self.finish(
                &p.op,
                OpState::Sent,
                "The key was sent; the TV gives no answer to a key.",
            ),
            Some(e) => {
                self.wait(&p, at, e, req, what);
                // A Samsung TV is asked for its power state sooner.
                if family == Family::Samsung
                    && matches!(actions.first(), Some(Action::PowerOff | Action::PowerOn))
                {
                    self.read_at = Some(Instant::now() + SAMSUNG_PENDING);
                }
            }
        }
        Ok(())
    }
}

fn fail(f: Fail) -> Down {
    match f {
        Fail::Certificate => Down::Refused(
            "it shows another certificate than when it was added; add it again if it is the same TV".into(),
        ),
        Fail::Rejected(why) => Down::Refused(why),
        Fail::Net(e) => Down::Away(e.to_string()),
        Fail::Protocol(e) => Down::Away(e),
    }
}
