//! One task per device. It reads the device's description, subscribes to
//! the services whose changes it reports (GENA), renews each subscription
//! when half of its time has passed, turns the changes into readings, sends
//! commands as SOAP actions and confirms them by the changes that follow.
//! A router's byte counters, which no router pushes, are read every
//! [`COUNTERS_EVERY`].
//!
//! A Sonos speaker in another speaker's group plays what the group's
//! coordinator plays: the task then follows the coordinator's AVTransport
//! for what plays, and sends playback commands there; the volume stays the
//! speaker's own.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use homesm_base::{Cause, Data};
use homesm_modkit::{Notifier, xml};
use homesm_protocol::{Availability, CommandParams, OpState, Operation, Reading};
use tokio::sync::{Notify, mpsc};
use tokio::time::Instant;

use crate::denon::{self, Line, Note, Receiver};
use crate::desc::{self, MAX_DESCRIPTION};
use crate::gena::{self, Notice, Routes, SubError};
use crate::http;
use crate::media::{self, Transport, Var};
use crate::profile::{Family, Profile, Service};
use crate::soap::{self, SoapError, arg};
use crate::url::Url;

/// Changes queued for one device's task.
pub const NOTICES: usize = 16;
/// Commands waiting for the device to report their result.
const MAX_PENDING: usize = 16;
/// When a device that cannot be reached is tried again; then every 5 minutes.
const RETRY: [Duration; 3] = [
    Duration::from_secs(5),
    Duration::from_secs(30),
    Duration::from_secs(120),
];
const RETRY_LAST: Duration = Duration::from_secs(300);
/// How often a router's byte counters are read.
pub const COUNTERS_EVERY: Duration = Duration::from_secs(15);
/// A data rate above this is a counter that started again, not traffic.
const MAX_RATE: f64 = 10e9;
/// The longest a task waits to end its subscriptions when it stops.
const GOODBYE: Duration = Duration::from_secs(1);
/// Sonos speakers' AVTransport, the same on every speaker.
const SONOS_TRANSPORT: &str = "urn:schemas-upnp-org:service:AVTransport:1";
const SONOS_TRANSPORT_CONTROL: &str = "/MediaRenderer/AVTransport/Control";
const SONOS_TRANSPORT_EVENT: &str = "/MediaRenderer/AVTransport/Event";
/// Sonos speakers whose description address is known, at most.
const MAX_DIRECTORY: usize = 256;

pub enum ToDevice {
    Command {
        params: CommandParams,
        at: Instant,
    },
    /// The device announced itself at `location`: it is back, moved, or started again.
    Seen {
        location: String,
        boot_id: Option<u32>,
    },
    /// The device said it leaves the network.
    Gone,
    Stop,
}

pub enum FromDevice {
    /// What the device is or where it is changed: to be kept.
    Profile { id: String, profile: Box<Profile> },
}

/// Where Sonos speakers' descriptions are, by speaker id (`RINCON_…`),
/// from their announcements and the group layout.
#[derive(Clone, Default)]
pub struct Directory(Arc<Mutex<HashMap<String, String>>>);

impl Directory {
    pub fn put(&self, rincon: &str, location: &str) {
        let mut m = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if m.len() < MAX_DIRECTORY || m.contains_key(rincon) {
            m.insert(rincon.to_owned(), location.to_owned());
        }
    }
    pub fn get(&self, rincon: &str) -> Option<String> {
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(rincon)
            .cloned()
    }
}

/// What every device task shares.
#[derive(Clone)]
pub struct Shared {
    pub routes: Routes,
    /// The port of the events server.
    pub port: u16,
    pub directory: Directory,
    /// How often a router's counters are read: [`COUNTERS_EVERY`].
    pub counters_every: Duration,
    /// A receiver's control port: [`denon::PORT`].
    pub denon_port: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Svc {
    Transport,
    Rendering,
    Connection,
    /// The AVTransport of the group's coordinator.
    Group,
}

struct Sub {
    svc: Svc,
    event: Url,
    token: String,
    sid: Option<String>,
    renew_at: Instant,
    seq: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
enum Expect {
    /// One of these `TransportState`s.
    State(&'static [&'static str]),
    Volume(i64),
    Mute(bool),
    /// A receiver's line: the state its command asked for.
    Avr(Line),
    /// A receiver's sound mode, as it is reported.
    Mode(&'static str),
}

struct Pending {
    op: String,
    cause: Cause,
    expect: Expect,
    deadline: Instant,
}

struct Group {
    rincon: String,
    base: Url,
    transport: Transport,
}

struct Counts {
    at: Instant,
    received: u64,
    sent: u64,
}

pub struct Task {
    id: String,
    p: Profile,
    online: Arc<AtomicBool>,
    notifier: Notifier,
    up: mpsc::Sender<FromDevice>,
    shared: Shared,
    notice_tx: mpsc::Sender<Notice>,
    notices: mpsc::Receiver<Notice>,
    first: bool,
    subs: Vec<Sub>,
    retry_at: Option<Instant>,
    failures: usize,
    boot_id: Option<u32>,
    own: Transport,
    group: Option<Group>,
    volume: Option<i64>,
    muted: Option<bool>,
    reported: HashMap<(&'static str, &'static str), Data>,
    pending: Vec<Pending>,
    connection: Option<Service>,
    status_by_timer: bool,
    counters_at: Option<Instant>,
    counts: Option<Counts>,
    /// Counters seen above 2³² are 64 bits wide and never wrap.
    wide: bool,
    /// A Denon or Marantz receiver's control session.
    avr: Option<Avr>,
    /// Whether that session is connected, for the module.
    control: Arc<AtomicBool>,
}

impl Task {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        p: Profile,
        online: Arc<AtomicBool>,
        control: Arc<AtomicBool>,
        notifier: Notifier,
        up: mpsc::Sender<FromDevice>,
        shared: Shared,
        first: bool,
    ) -> Task {
        let (notice_tx, notices) = mpsc::channel(NOTICES);
        Task {
            id,
            p,
            online,
            notifier,
            up,
            shared,
            notice_tx,
            notices,
            first,
            subs: Vec::new(),
            retry_at: None,
            failures: 0,
            boot_id: None,
            own: Transport::default(),
            group: None,
            volume: None,
            muted: None,
            reported: HashMap::new(),
            pending: Vec::new(),
            connection: None,
            status_by_timer: false,
            counters_at: None,
            counts: None,
            wide: false,
            avr: None,
            control,
        }
    }

    /// Runs until `stop` is notified (at once, leaving queued commands) or
    /// the module sends [`ToDevice::Stop`].
    pub async fn run(mut self, mut rx: mpsc::Receiver<ToDevice>, stop: Arc<Notify>) {
        self.announce(Availability::Unknown);
        tokio::select! {
            biased;
            _ = stop.notified() => {
                self.forget_subs();
                return;
            }
            _ = self.connect() => {}
        }
        self.start_avr();
        loop {
            let wake = self.next_wake();
            tokio::select! {
                biased;
                _ = stop.notified() => break,
                m = rx.recv() => match m {
                    None | Some(ToDevice::Stop) => break,
                    Some(ToDevice::Command { params, at }) => self.command(params, at).await,
                    Some(ToDevice::Seen { location, boot_id }) => self.seen(location, boot_id).await,
                    Some(ToDevice::Gone) => self.offline("it said it is leaving the network"),
                },
                Some(n) = self.notices.recv() => self.notice(n).await,
                n = avr_note(&mut self.avr) => match n {
                    Some(n) => self.on_avr(n).await,
                    None => self.avr = None,
                },
                _ = tokio::time::sleep_until(wake) => self.tick().await,
            }
        }
        // Dropping the session's command sender ends it.
        self.avr = None;
        let _ = tokio::time::timeout(GOODBYE, self.unsubscribe_all()).await;
        self.forget_subs();
    }

    fn noun(&self) -> &'static str {
        self.p.family.noun()
    }

    fn is_online(&self) -> bool {
        self.online.load(Ordering::Relaxed)
    }

    fn announce(&mut self, availability: Availability) {
        let d = self.p.describe(availability, self.first);
        self.first = false;
        self.notifier.device(d);
    }

    fn next_wake(&self) -> Instant {
        let mut t = Instant::now() + Duration::from_secs(3600);
        for p in &self.pending {
            t = t.min(p.deadline);
        }
        if let Some(l) = self.avr.as_ref().and_then(|a| a.learn_until) {
            t = t.min(l);
        }
        if self.is_online() {
            for s in &self.subs {
                t = t.min(s.renew_at);
            }
            if let Some(c) = self.counters_at {
                t = t.min(c);
            }
        } else if let Some(r) = self.retry_at {
            t = t.min(r);
        }
        t
    }

    // ------------------------------------------------------------ connecting

    async fn connect(&mut self) {
        self.forget_subs();
        if let Err(e) = self.refresh().await {
            self.offline(&e);
            return;
        }
        let r = match self.p.family {
            Family::Router => self.connect_router().await,
            Family::Sonos | Family::Renderer => self.connect_media().await,
            Family::Server => self.connect_server().await,
        };
        match r {
            Ok(()) => {
                self.failures = 0;
                self.retry_at = None;
                if !self.online.swap(true, Ordering::Relaxed) {
                    tracing::info!("{} is reachable at {}", self.id, self.p.location);
                    self.notifier.availability(&self.id, Availability::Online);
                }
            }
            Err(e) => self.offline(&e),
        }
    }

    /// Reads the description again: the device's services and what it can
    /// do, kept when they changed.
    async fn refresh(&mut self) -> Result<(), String> {
        let loc = Url::parse(&self.p.location).ok_or("its address is not an http address")?;
        let text = http::get(&loc, MAX_DESCRIPTION)
            .await
            .map_err(|e| format!("its description cannot be read: {e}"))?;
        let root = desc::parse(&loc, &text)?;
        let mut p = Profile::from_description(&loc, &root)
            .ok_or("its description no longer offers what this module uses")?;
        if p.udn != self.p.udn || p.family != self.p.family {
            return Err(format!("another device answers at {loc}"));
        }
        if p.family == Family::Renderer
            && let Some(r) = root.find(crate::profile::RENDERER)
        {
            let transport = scpd(r.service(crate::profile::AV_TRANSPORT), "").await;
            let rendering = scpd(r.service(crate::profile::RENDERING), "Volume").await;
            p.take_scpd(transport.as_ref(), rendering.as_ref());
        }
        // What the receiver's control protocol showed is kept.
        p.receiver = self.p.receiver.clone();
        if p != self.p {
            self.p = p;
            let _ = self
                .up
                .send(FromDevice::Profile {
                    id: self.id.clone(),
                    profile: Box::new(self.p.clone()),
                })
                .await;
            let availability = if self.is_online() {
                Availability::Online
            } else {
                Availability::Unknown
            };
            self.announce(availability);
        }
        Ok(())
    }

    async fn connect_media(&mut self) -> Result<(), String> {
        let services = [
            (Svc::Transport, self.p.transport.clone()),
            (Svc::Rendering, self.p.rendering.clone()),
        ];
        for (svc, s) in services {
            let Some(event) = s.as_ref().and_then(Service::event_url) else {
                continue;
            };
            match self.subscribe(svc, event).await {
                Ok(()) => {}
                Err(SubError::Net(e)) => return Err(format!("it does not answer: {e}")),
                Err(e) => tracing::warn!("{}: {e}; its changes do not arrive", self.id),
            }
        }
        // What it plays and its volume now; the subscriptions' first
        // changes say the same, and what follows them is pushed.
        if let Some(t) = self.p.transport.clone()
            && let Some(control) = t.control_url()
        {
            let vars = read_transport(&control, &t.service_type)
                .await
                .map_err(|e| format!("it does not answer: {e}"))?;
            self.own.apply(&vars);
            self.after_own_transport().await;
            self.report_playback();
        }
        if let Some(r) = self.p.rendering.clone()
            && let Some(control) = r.control_url()
        {
            let master = [("InstanceID", "0"), ("Channel", "Master")];
            if let Ok(a) = soap::call(&control, &r.service_type, "GetVolume", &master).await {
                self.volume = arg(&a, "CurrentVolume").and_then(|v| v.trim().parse().ok());
            }
            if self.p.has("GetMute")
                && let Ok(a) = soap::call(&control, &r.service_type, "GetMute", &master).await
            {
                self.muted = arg(&a, "CurrentMute").and_then(media::boolean);
            }
            self.report_volume();
        }
        Ok(())
    }

    /// A media server: how many entries its top folder holds, which also
    /// shows that its ContentDirectory answers. Nothing is subscribed: a
    /// library is browsed when a person asks.
    async fn connect_server(&mut self) -> Result<(), String> {
        let d = self.p.directory.clone().ok_or("it has no ContentDirectory")?;
        let control = d.control_url().ok_or("its ContentDirectory has no address")?;
        let (_, total) = crate::library::browse(&control, &d.service_type, "0", 0, 1)
            .await
            .map_err(|e| format!("its library does not answer: {e}"))?;
        self.put("media_library", "items", Data::Number(f64::from(total)), None);
        Ok(())
    }

    async fn connect_router(&mut self) -> Result<(), String> {
        // The connection that is up, else the first: a DSL router may list
        // an IP and a PPP connection of which only one is used.
        let mut chosen: Option<(Service, Vec<(String, String)>)> = None;
        for c in self.p.connections.clone() {
            let Some(control) = c.control_url() else { continue };
            match soap::call(&control, &c.service_type, "GetStatusInfo", &[]).await {
                Ok(args) => {
                    let up = arg(&args, "NewConnectionStatus") == Some("Connected");
                    let have_up = chosen
                        .as_ref()
                        .is_some_and(|(_, a)| arg(a, "NewConnectionStatus") == Some("Connected"));
                    if chosen.is_none() || (up && !have_up) {
                        chosen = Some((c, args));
                    }
                }
                Err(e) if e.is_net() => return Err(format!("it does not answer: {e}")),
                Err(_) => {}
            }
        }
        let (c, status) = chosen.ok_or("it answers no connection's status")?;
        self.connection = Some(c.clone());
        let state = arg(&status, "NewConnectionStatus").map(str::to_owned);
        let address = match c.control_url() {
            Some(control) => soap::call(&control, &c.service_type, "GetExternalIPAddress", &[])
                .await
                .ok()
                .and_then(|a| arg(&a, "NewExternalIPAddress").map(str::to_owned)),
            None => None,
        };
        self.report_connection(state.as_deref(), address.as_deref());
        self.status_by_timer = match c.event_url() {
            Some(event) => match self.subscribe(Svc::Connection, event).await {
                Ok(()) => false,
                Err(SubError::Net(e)) => return Err(format!("it does not answer: {e}")),
                Err(e) => {
                    tracing::warn!(
                        "{}: {e}; its connection is read with its counters instead",
                        self.id
                    );
                    true
                }
            },
            None => true,
        };
        self.counts = None;
        self.counters_at = (self.p.counters.is_some() || self.status_by_timer).then(Instant::now);
        Ok(())
    }

    fn offline(&mut self, why: &str) {
        if self.online.swap(false, Ordering::Relaxed) || self.failures == 0 {
            tracing::info!("{} cannot be reached: {why}", self.id);
            // A receiver in standby still answers on its control port.
            if !self.avr_up() {
                self.notifier.availability(&self.id, Availability::Offline);
            }
        }
        self.forget_subs();
        self.group = None;
        self.reported.clear();
        self.counts = None;
        self.counters_at = None;
        let wait = RETRY.get(self.failures).copied().unwrap_or(RETRY_LAST);
        self.failures += 1;
        self.retry_at = Some(Instant::now() + wait);
        let noun = self.noun();
        // A receiver's commands wait for its control protocol, which may stay.
        let (avr, upnp): (Vec<Pending>, Vec<Pending>) = std::mem::take(&mut self.pending)
            .into_iter()
            .partition(|p| matches!(p.expect, Expect::Avr(_) | Expect::Mode(_)));
        self.pending = avr;
        for p in upnp {
            self.notifier.operation(
                Operation::new(&p.op, OpState::Unknown)
                    .evidence(format!("The {noun} went away before it reported the new state.")),
            );
        }
    }

    async fn seen(&mut self, location: String, boot_id: Option<u32>) {
        let moved = location != self.p.location;
        let restarted = boot_id.is_some() && self.boot_id.is_some() && boot_id != self.boot_id;
        if boot_id.is_some() {
            self.boot_id = boot_id;
        }
        if moved && Url::parse(&location).is_some() {
            tracing::info!("{} moved to {location}", self.id);
            self.p.location = location;
            let _ = self
                .up
                .send(FromDevice::Profile {
                    id: self.id.clone(),
                    profile: Box::new(self.p.clone()),
                })
                .await;
        }
        if moved || restarted || !self.is_online() {
            self.connect().await;
        }
    }

    // ------------------------------------------------------------ subscriptions

    async fn subscribe(&mut self, svc: Svc, event: Url) -> Result<(), SubError> {
        let ip = match event.host.parse::<IpAddr>() {
            Ok(ip) => ip,
            Err(_) => tokio::net::lookup_host(event.authority())
                .await
                .map_err(SubError::Net)?
                .next()
                .map(|a| a.ip())
                .ok_or_else(|| SubError::Net(std::io::Error::other("no address")))?,
        };
        let Some(token) = self.shared.routes.open(ip, self.notice_tx.clone()) else {
            tracing::warn!(
                "{}: no subscription is left (at most {})",
                self.id,
                gena::MAX_ROUTES
            );
            return Err(SubError::Refused(0));
        };
        let r = gena::subscribe(&event, self.shared.port, &token).await;
        match r {
            Ok((sid, time)) => {
                self.shared.routes.set_sid(&token, &sid);
                self.subs.push(Sub {
                    svc,
                    event,
                    token,
                    sid: Some(sid),
                    renew_at: Instant::now() + gena::renew_after(time),
                    seq: None,
                });
                Ok(())
            }
            Err(e) => {
                self.shared.routes.close(&token);
                Err(e)
            }
        }
    }

    async fn renew(&mut self, i: usize) {
        let (event, sid) = (
            self.subs[i].event.clone(),
            self.subs[i].sid.clone().unwrap_or_default(),
        );
        match gena::renew(&event, &sid).await {
            Ok(time) => self.subs[i].renew_at = Instant::now() + gena::renew_after(time),
            Err(SubError::Net(e)) => self.offline(&format!("it does not answer: {e}")),
            // The device no longer knows the subscription (it started again):
            // a new one, whose first change says everything.
            Err(SubError::Refused(_)) => self.resubscribe(i).await,
        }
    }

    async fn resubscribe(&mut self, i: usize) {
        let old = self.subs.remove(i);
        self.shared.routes.close(&old.token);
        if let Some(sid) = &old.sid {
            gena::unsubscribe(&old.event, sid).await;
        }
        match self.subscribe(old.svc, old.event).await {
            Ok(()) => {}
            Err(SubError::Net(e)) => self.offline(&format!("it does not answer: {e}")),
            Err(e) => {
                tracing::warn!("{}: {e}", self.id);
                if old.svc == Svc::Connection {
                    self.status_by_timer = true;
                    self.counters_at.get_or_insert_with(Instant::now);
                }
            }
        }
    }

    async fn unsubscribe_all(&mut self) {
        for s in &self.subs {
            if let Some(sid) = &s.sid {
                gena::unsubscribe(&s.event, sid).await;
            }
        }
    }

    fn forget_subs(&mut self) {
        for s in self.subs.drain(..) {
            self.shared.routes.close(&s.token);
        }
    }

    async fn notice(&mut self, n: Notice) {
        let Some(i) = self.subs.iter().position(|s| s.token == n.token) else {
            return;
        };
        let sub = &mut self.subs[i];
        if sub.sid.as_deref().is_some_and(|s| s != n.sid) {
            return;
        }
        let expected = sub.seq.map(|s| if s == u32::MAX { 1 } else { s + 1 });
        let gap = match expected {
            None => n.seq != 0,
            Some(e) => n.seq != e && n.seq != 0,
        };
        sub.seq = Some(n.seq);
        let svc = sub.svc;
        match svc {
            Svc::Transport | Svc::Group => {
                for (name, value) in &n.props {
                    if name != "LastChange" {
                        continue;
                    }
                    let Ok(vars) = media::last_change(value) else {
                        continue;
                    };
                    if svc == Svc::Transport {
                        self.own.apply(&vars);
                        self.after_own_transport().await;
                    } else if let Some(g) = self.group.as_mut() {
                        g.transport.apply(&vars);
                    }
                }
                self.report_playback();
            }
            Svc::Rendering => {
                for (name, value) in &n.props {
                    if name != "LastChange" {
                        continue;
                    }
                    let Ok(vars) = media::last_change(value) else {
                        continue;
                    };
                    let (v, m) = media::master(&vars);
                    self.volume = v.or(self.volume);
                    self.muted = m.or(self.muted);
                }
                self.report_volume();
            }
            Svc::Connection => {
                let get = |k: &str| {
                    n.props
                        .iter()
                        .find(|(name, _)| name == k)
                        .map(|(_, v)| v.as_str())
                };
                self.report_connection(get("ConnectionStatus"), get("ExternalIPAddress"));
            }
        }
        if gap {
            tracing::debug!("{}: a change was lost; subscribing anew", self.id);
            if let Some(i) = self.subs.iter().position(|s| s.token == n.token) {
                self.resubscribe(i).await;
            }
        }
    }

    // ------------------------------------------------------------ Sonos groups

    /// Follows the coordinator of the group the speaker plays in, or stops
    /// following when it plays on its own again.
    async fn after_own_transport(&mut self) {
        if self.p.family != Family::Sonos {
            return;
        }
        let me = media::rincon(&self.p.udn).unwrap_or_default().to_owned();
        let coordinator = self.own.coordinator().filter(|c| *c != me).map(str::to_owned);
        if self.group.as_ref().map(|g| &g.rincon) == coordinator.as_ref() {
            return;
        }
        if let Some(i) = self.subs.iter().position(|s| s.svc == Svc::Group) {
            let old = self.subs.remove(i);
            self.shared.routes.close(&old.token);
            if let Some(sid) = &old.sid {
                gena::unsubscribe(&old.event, sid).await;
            }
        }
        self.group = None;
        let Some(c) = coordinator else {
            tracing::info!("{} plays on its own", self.id);
            return;
        };
        let Some(base) = self.coordinator_base(&c).await else {
            tracing::warn!(
                "{}: plays in the group of {c}, whose address is not known",
                self.id
            );
            return;
        };
        tracing::info!("{} plays in the group of {c} at {}", self.id, base.authority());
        let mut transport = Transport::default();
        if let Ok(vars) = read_transport(&base.with_path(SONOS_TRANSPORT_CONTROL), SONOS_TRANSPORT).await {
            transport.apply(&vars);
        }
        self.group = Some(Group {
            rincon: c,
            base: base.clone(),
            transport,
        });
        if let Err(e) = self
            .subscribe(Svc::Group, base.with_path(SONOS_TRANSPORT_EVENT))
            .await
        {
            tracing::warn!("{}: the group's changes do not arrive: {e}", self.id);
        }
    }

    /// The address of a Sonos speaker: from announcements, else from the
    /// household's group layout, which this speaker gives.
    async fn coordinator_base(&mut self, rincon: &str) -> Option<Url> {
        if let Some(loc) = self.shared.directory.get(rincon) {
            return Url::parse(&loc).map(|u| u.with_path("/"));
        }
        let g = self.p.groups.clone()?;
        let control = g.control_url()?;
        let a = soap::call(&control, &g.service_type, "GetZoneGroupState", &[])
            .await
            .ok()?;
        for m in media::zone_groups(arg(&a, "ZoneGroupState")?).ok()? {
            if let Some(loc) = &m.location {
                self.shared.directory.put(&m.id, loc);
            }
        }
        let loc = self.shared.directory.get(rincon)?;
        Url::parse(&loc).map(|u| u.with_path("/"))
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

    /// The transport whose state is reported, and the address its relative
    /// addresses are on.
    fn playing(&self) -> (&Transport, Url) {
        match &self.group {
            Some(g) => (&g.transport, g.base.clone()),
            None => (
                &self.own,
                Url::parse(&self.p.location).unwrap_or_else(|| Url {
                    host: String::new(),
                    port: 80,
                    path: "/".into(),
                }),
            ),
        }
    }

    fn report_playback(&mut self) {
        let (t, base) = self.playing();
        let state = t.state.clone();
        let now = t.now_playing(&base);
        let cause = self.confirm(|e, s| match e {
            Expect::State(want) => s.state.as_deref().is_some_and(|x| want.contains(&x)),
            _ => false,
        });
        if let Some(s) = state.as_deref().and_then(media::playback) {
            self.put("media_playback", "state", Data::Text(s.into()), cause);
        }
        let [title, artist, album, art] = now;
        for (value, text) in [
            ("title", title),
            ("artist", artist),
            ("album", album),
            ("art", art),
        ] {
            self.put(
                "media_playback",
                value,
                text.map(Data::Text).unwrap_or(Data::Null),
                None,
            );
        }
    }

    fn report_volume(&mut self) {
        // A receiver's volume is its main zone's, from its control protocol.
        if self.p.rendering.is_none() || self.p.receiver.is_some() {
            return;
        }
        let (volume, muted) = (self.volume, self.muted);
        let cause = self.confirm(|e, _| matches!(e, Expect::Volume(v) if Some(*v) == volume));
        if let Some(v) = volume {
            let pct = self.p.percent(v);
            self.put("volume", "volume", Data::Number(pct), cause);
        }
        let cause = self.confirm(|e, _| matches!(e, Expect::Mute(m) if Some(*m) == muted));
        if let Some(m) = muted
            && self.p.has("GetMute")
        {
            self.put("volume", "muted", Data::Bool(m), cause);
        }
    }

    fn report_connection(&mut self, state: Option<&str>, address: Option<&str>) {
        if let Some(s) = state.and_then(connection_state) {
            let data = Data::Text(s.into());
            // Some routers count again from zero when they connect again.
            if self
                .reported
                .get(&("internet_connection", "state"))
                .is_some_and(|d| *d != data)
            {
                self.counts = None;
            }
            self.put("internet_connection", "state", data, None);
        }
        if let Some(a) = address {
            let a = a.trim();
            let data = if a.is_empty() || a == "0.0.0.0" || a.len() > 64 {
                Data::Null
            } else {
                Data::Text(a.to_owned())
            };
            self.put("internet_connection", "external_address", data, None);
        }
    }

    /// Confirms the commands whose result the device now reports; the cause
    /// of the first, for the readings that show it.
    fn confirm(&mut self, met: impl Fn(&Expect, &Transport) -> bool) -> Option<Cause> {
        let noun = self.noun();
        let (t, _) = self.playing();
        let t = t.clone();
        let mut first = None;
        let mut keep = Vec::new();
        for p in std::mem::take(&mut self.pending) {
            if met(&p.expect, &t) {
                let what = match &p.expect {
                    Expect::State(_) => t
                        .state
                        .as_deref()
                        .and_then(media::playback)
                        .unwrap_or("its state")
                        .to_owned(),
                    Expect::Volume(v) => format!("volume {} %", self.p.percent(*v)),
                    Expect::Mute(true) => "muted".into(),
                    Expect::Mute(false) => "sound on".into(),
                    Expect::Avr(_) | Expect::Mode(_) => "the change".into(),
                };
                self.notifier.operation(
                    Operation::new(&p.op, OpState::Confirmed)
                        .evidence(format!("The {noun} reported {what}.")),
                );
                first.get_or_insert(p.cause);
            } else {
                keep.push(p);
            }
        }
        self.pending = keep;
        first
    }

    // ------------------------------------------------------------ commands

    async fn command(&mut self, p: CommandParams, at: Instant) {
        let noun = self.noun();
        let deadline = at + Duration::from_millis(p.deadline_ms.min(600_000));
        let failed = |e: String| Operation::new(&p.op, OpState::Failed).error(e);
        if Instant::now() >= deadline {
            self.notifier
                .operation(failed("It waited past its deadline and was not sent.".into()));
            return;
        }
        if by_control(&self.p, &p) {
            self.avr_command(p, deadline);
            return;
        }
        if !self.is_online() {
            self.notifier
                .operation(failed(format!("The {noun} cannot be reached.")));
            return;
        }
        let plan = match self.plan(&p) {
            Ok(x) => x,
            Err(e) => {
                self.notifier.operation(failed(e));
                return;
            }
        };
        for (control, service, action, args) in &plan.calls {
            let args: Vec<(&str, &str)> = args.iter().map(|(k, v)| (*k, v.as_str())).collect();
            match tokio::time::timeout_at(deadline, soap::call(control, service, action, &args)).await {
                Err(_) => {
                    self.notifier.operation(
                        Operation::new(&p.op, OpState::Unknown)
                            .evidence(format!("No answer from the {noun} before the deadline.")),
                    );
                    return;
                }
                Ok(Err(e)) => {
                    let evidence = match &e {
                        SoapError::Net(_) => format!("The {noun} could not be reached."),
                        SoapError::Refused { .. } => format!("The {noun} refused it."),
                        SoapError::Bad(_) => format!("The {noun} gave an answer that is not one."),
                    };
                    self.notifier.operation(failed(e.to_string()).evidence(evidence));
                    if e.is_net() {
                        self.offline(&e.to_string());
                    }
                    return;
                }
                Ok(Ok(_)) => {}
            }
        }
        let Some(expect) = plan.expect else {
            self.notifier.operation(
                Operation::new(&p.op, OpState::Confirmed).evidence(format!("The {noun} acknowledged it.")),
            );
            return;
        };
        if self.pending.len() >= MAX_PENDING {
            self.notifier
                .operation(Operation::new(&p.op, OpState::Sent).evidence(format!(
                    "The {noun} acknowledged it; too many commands wait for their result."
                )));
            return;
        }
        let volume = matches!(expect, Expect::Volume(_) | Expect::Mute(_));
        self.pending.push(Pending {
            op: p.op.clone(),
            cause: p.cause.clone(),
            expect,
            deadline,
        });
        // The device may already be in that state, and then reports nothing.
        if volume {
            self.report_volume();
        } else {
            self.report_playback();
        }
    }

    /// The actions a command becomes, and what the device reports when it
    /// has done it.
    fn plan(&self, p: &CommandParams) -> Result<Plan, String> {
        let noun = self.noun();
        let transport = || -> Result<(Url, String), String> {
            if let Some(g) = &self.group {
                return Ok((
                    g.base.with_path(SONOS_TRANSPORT_CONTROL),
                    SONOS_TRANSPORT.to_owned(),
                ));
            }
            let t = self.p.transport.as_ref().ok_or("it has no transport")?;
            Ok((
                t.control_url().ok_or("its transport has no address")?,
                t.service_type.clone(),
            ))
        };
        let rendering = || -> Result<(Url, String), String> {
            let r = self.p.rendering.as_ref().ok_or("it has no volume")?;
            Ok((
                r.control_url().ok_or("its volume has no address")?,
                r.service_type.clone(),
            ))
        };
        let zero = ("InstanceID", "0".to_owned());
        let call = |(url, svc): (Url, String), action: &'static str, args: Vec<(&'static str, String)>| {
            (url, svc, action, args)
        };
        Ok(match (p.capability.as_str(), p.command.as_str()) {
            ("media_playback", "play") => Plan {
                calls: vec![call(transport()?, "Play", vec![zero, ("Speed", "1".into())])],
                expect: Some(Expect::State(&["PLAYING"])),
            },
            ("media_playback", "pause") => {
                let (t, _) = self.playing();
                if t.cannot_pause() || !self.p.has("Pause") {
                    // A radio stream on Sonos cannot pause: it stops.
                    Plan {
                        calls: vec![call(transport()?, "Stop", vec![zero])],
                        expect: Some(Expect::State(&["STOPPED", "NO_MEDIA_PRESENT"])),
                    }
                } else {
                    Plan {
                        calls: vec![call(transport()?, "Pause", vec![zero])],
                        expect: Some(Expect::State(&["PAUSED_PLAYBACK", "STOPPED"])),
                    }
                }
            }
            ("media_playback", "stop") => Plan {
                calls: vec![call(transport()?, "Stop", vec![zero])],
                expect: Some(Expect::State(&["STOPPED", "NO_MEDIA_PRESENT"])),
            },
            ("media_playback", "next") => Plan {
                calls: vec![call(transport()?, "Next", vec![zero])],
                expect: None,
            },
            ("media_playback", "previous") => Plan {
                calls: vec![call(transport()?, "Previous", vec![zero])],
                expect: None,
            },
            ("media_playback", "play_url") => {
                let url = p
                    .args
                    .get("url")
                    .and_then(Data::as_str)
                    .ok_or("play_url needs the argument url")?;
                Plan {
                    calls: vec![
                        call(
                            transport()?,
                            "SetAVTransportURI",
                            vec![
                                zero.clone(),
                                ("CurrentURI", url.to_owned()),
                                ("CurrentURIMetaData", metadata(url)),
                            ],
                        ),
                        call(transport()?, "Play", vec![zero, ("Speed", "1".into())]),
                    ],
                    expect: Some(Expect::State(&["PLAYING"])),
                }
            }
            ("volume", "set_volume") => {
                let pct = p
                    .args
                    .get("volume")
                    .and_then(Data::as_f64)
                    .ok_or("set_volume needs the argument volume")?;
                let raw = self.p.raw(pct);
                Plan {
                    calls: vec![call(
                        rendering()?,
                        "SetVolume",
                        vec![
                            zero,
                            ("Channel", "Master".into()),
                            ("DesiredVolume", raw.to_string()),
                        ],
                    )],
                    expect: Some(Expect::Volume(raw)),
                }
            }
            ("volume", "mute") => {
                let m = p
                    .args
                    .get("muted")
                    .and_then(Data::as_bool)
                    .ok_or("mute needs the argument muted")?;
                Plan {
                    calls: vec![call(
                        rendering()?,
                        "SetMute",
                        vec![
                            zero,
                            ("Channel", "Master".into()),
                            ("DesiredMute", if m { "1" } else { "0" }.into()),
                        ],
                    )],
                    expect: Some(Expect::Mute(m)),
                }
            }
            (c, cmd) => return Err(format!("the {noun} has no command {c}.{cmd}")),
        })
    }

    // ------------------------------------------------------------ timers

    async fn tick(&mut self) {
        let now = Instant::now();
        if self
            .avr
            .as_ref()
            .and_then(|a| a.learn_until)
            .is_some_and(|l| l <= now)
        {
            self.learned().await;
        }
        let noun = self.noun();
        let (late, keep): (Vec<Pending>, Vec<Pending>) = std::mem::take(&mut self.pending)
            .into_iter()
            .partition(|p| p.deadline <= now);
        self.pending = keep;
        for p in late {
            self.notifier
                .operation(Operation::new(&p.op, OpState::Sent).evidence(format!(
                    "The {noun} took the command but did not report the new state before the deadline."
                )));
        }
        if !self.is_online() {
            if self.retry_at.is_some_and(|r| r <= now) {
                self.connect().await;
            }
            return;
        }
        while let Some(i) = self.subs.iter().position(|s| s.renew_at <= Instant::now()) {
            self.renew(i).await;
            if !self.is_online() {
                return;
            }
        }
        if self.counters_at.is_some_and(|c| c <= Instant::now()) {
            self.read_counters().await;
        }
    }

    async fn read_counters(&mut self) {
        let every = self.shared.counters_every;
        let due = self.counters_at.unwrap_or_else(Instant::now);
        let mut next = due + every;
        if next <= Instant::now() {
            next = Instant::now() + every;
        }
        self.counters_at = Some(next);
        if self.status_by_timer
            && let Some(c) = self.connection.clone()
            && let Some(control) = c.control_url()
        {
            let status = soap::call(&control, &c.service_type, "GetStatusInfo", &[]).await;
            let address = soap::call(&control, &c.service_type, "GetExternalIPAddress", &[]).await;
            match (status, address) {
                (Err(e), _) | (_, Err(e)) if e.is_net() => {
                    self.offline(&format!("it does not answer: {e}"));
                    return;
                }
                (s, a) => {
                    let s = s.ok();
                    let a = a.ok();
                    self.report_connection(
                        s.as_ref().and_then(|s| arg(s, "NewConnectionStatus")),
                        a.as_ref().and_then(|a| arg(a, "NewExternalIPAddress")),
                    );
                }
            }
        }
        let Some(c) = self.p.counters.clone() else { return };
        let Some(control) = c.control_url() else { return };
        let received = soap::call(&control, &c.service_type, "GetTotalBytesReceived", &[]).await;
        let sent = soap::call(&control, &c.service_type, "GetTotalBytesSent", &[]).await;
        let at = Instant::now();
        let (received, sent) = match (received, sent) {
            (Ok(r), Ok(s)) => (
                arg(&r, "NewTotalBytesReceived").and_then(|v| v.trim().parse::<u64>().ok()),
                arg(&s, "NewTotalBytesSent").and_then(|v| v.trim().parse::<u64>().ok()),
            ),
            (Err(e), _) | (_, Err(e)) => {
                if e.is_net() {
                    self.offline(&format!("it does not answer: {e}"));
                } else {
                    tracing::warn!("{}: its counters cannot be read: {e}", self.id);
                }
                return;
            }
        };
        let (Some(received), Some(sent)) = (received, sent) else {
            return;
        };
        self.wide |= received > u32::MAX as u64 || sent > u32::MAX as u64;
        if let Some(prev) = &self.counts {
            let secs = at.duration_since(prev.at).as_secs_f64();
            let r = rate(prev.received, received, secs, self.wide);
            let s = rate(prev.sent, sent, secs, self.wide);
            if let Some(r) = r {
                self.put("data_rate", "received", Data::Number(r), None);
            }
            if let Some(s) = s {
                self.put("data_rate", "sent", Data::Number(s), None);
            }
        }
        self.counts = Some(Counts { at, received, sent });
    }
}

// ---------------------------------------------------------------- receivers

/// How long the module listens to a receiver's answers before it says
/// what the receiver has (its zones and inputs).
const LEARN: Duration = Duration::from_secs(3);
/// A receiver whose control port never answered is no longer tried after
/// this many failures, until the module starts again.
const AVR_GIVE_UP: u32 = 3;

/// A receiver's control session, as the device's task holds it.
pub struct Avr {
    tx: mpsc::Sender<String>,
    rx: mpsc::Receiver<Note>,
    up: bool,
    failures: u32,
    /// While its first answers arrive.
    learn_until: Option<Instant>,
    state: AvrState,
    reported: HashMap<(String, &'static str, &'static str), Data>,
}

#[derive(Debug, Clone, Default)]
struct Zone {
    answered: bool,
    on: Option<bool>,
    volume: Option<f64>,
    muted: Option<bool>,
    input: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct AvrState {
    /// By zone: 1 the main zone, 2 and 3.
    zones: [Zone; 3],
    mode: Option<&'static str>,
    in_use: Vec<(String, bool)>,
    names: Vec<(String, String)>,
}

impl AvrState {
    fn zone(&mut self, z: u8) -> Option<&mut Zone> {
        self.zones.get_mut(usize::from(z).checked_sub(1)?)
    }

    /// Takes a line; whether it says something of the state.
    fn apply(&mut self, l: &Line) {
        match l {
            Line::Power(false) => {
                for z in &mut self.zones {
                    if z.answered {
                        z.on = Some(false);
                    }
                }
            }
            Line::ZonePower(z, on) => {
                if let Some(z) = self.zone(*z) {
                    z.answered = true;
                    z.on = Some(*on);
                }
            }
            Line::Volume(z, v) => {
                if let Some(z) = self.zone(*z) {
                    z.answered = true;
                    z.volume = Some(*v);
                }
            }
            Line::Mute(z, m) => {
                if let Some(z) = self.zone(*z) {
                    z.answered = true;
                    z.muted = Some(*m);
                }
            }
            Line::Input(z, code) => {
                if let Some(z) = self.zone(*z) {
                    z.answered = true;
                    z.input = Some(code.clone());
                }
            }
            Line::Mode(raw) => {
                if let Some(m) = denon::sound_mode(raw) {
                    self.mode = Some(m);
                }
            }
            Line::InUse(code, used) => {
                if self.in_use.len() < denon::MAX_INPUTS && !self.in_use.iter().any(|(c, _)| c == code) {
                    self.in_use.push((code.clone(), *used));
                }
            }
            Line::Named(code, name) => {
                if let Some(n) = self.names.iter_mut().find(|(c, _)| c == code) {
                    n.1 = name.clone();
                } else if self.names.len() < denon::MAX_INPUTS {
                    self.names.push((code.clone(), name.clone()));
                }
            }
            Line::Power(true) | Line::Other => {}
        }
    }

    /// Whether the state is already what a command asks for.
    fn has(&self, l: &Line) -> bool {
        let zone = |z: &u8| self.zones.get(usize::from(*z).wrapping_sub(1));
        match l {
            Line::ZonePower(z, on) => zone(z).is_some_and(|x| x.on == Some(*on)),
            Line::Volume(z, v) => zone(z).is_some_and(|x| x.volume == Some(*v)),
            Line::Mute(z, m) => zone(z).is_some_and(|x| x.muted == Some(*m)),
            Line::Input(z, c) => zone(z).is_some_and(|x| x.input.as_deref() == Some(c.as_str())),
            _ => false,
        }
    }

    /// What the receiver is, from what it answered.
    fn receiver(&self) -> Receiver {
        let zones = denon::ZONES
            .iter()
            .copied()
            .filter(|z| self.zones.get(usize::from(*z) - 1).is_some_and(|x| x.answered))
            .collect();
        let name = |code: &str| {
            self.names
                .iter()
                .find(|(c, _)| c == code)
                .map(|(_, n)| n.clone())
                .unwrap_or_else(|| denon::input_name(code).to_owned())
        };
        let codes: Vec<String> = if self.in_use.iter().any(|(_, u)| *u) {
            self.in_use
                .iter()
                .filter(|(_, u)| *u)
                .map(|(c, _)| c.clone())
                .collect()
        } else {
            self.names.iter().map(|(c, _)| c.clone()).collect()
        };
        let mut inputs: Vec<denon::Input> = Vec::new();
        for c in codes {
            let n = name(&c);
            // Two inputs of one name cannot be told apart in a choice.
            if !inputs.iter().any(|i| i.name == n) {
                inputs.push(denon::Input { code: c, name: n });
            }
        }
        Receiver { zones, inputs }
    }
}

/// The next note of a receiver's session, or never without one.
async fn avr_note(avr: &mut Option<Avr>) -> Option<Note> {
    match avr {
        Some(a) => a.rx.recv().await,
        None => std::future::pending().await,
    }
}

/// Whether a command goes over a receiver's control protocol: everything
/// of its other parts, and the main zone's power and volume.
pub fn by_control(p: &Profile, c: &CommandParams) -> bool {
    p.receiver.is_some() && (c.part != "main" || matches!(c.capability.as_str(), "onoff" | "volume"))
}

/// The zone a part is: `main` and `input` 1, `zone2` and `zone2_input` 2.
fn zone_of(part: &str) -> Option<u8> {
    match part {
        "main" | "input" | "sound_mode" => Some(1),
        p => {
            let z: u8 = p.strip_prefix("zone")?.split('_').next()?.parse().ok()?;
            denon::ZONES.contains(&z).then_some(z)
        }
    }
}

impl Task {
    fn avr_up(&self) -> bool {
        self.avr.as_ref().is_some_and(|a| a.up)
    }

    /// Starts the control session of a device that may be a receiver.
    fn start_avr(&mut self) {
        if self.avr.is_some() || !self.p.may_be_receiver() {
            return;
        }
        let Some(host) = Url::parse(&self.p.location).map(|u| u.host) else {
            return;
        };
        let (tx, commands) = mpsc::channel(denon::QUEUE);
        let (notes_tx, rx) = mpsc::channel(denon::QUEUE);
        tokio::spawn(denon::run(host, self.shared.denon_port, notes_tx, commands));
        self.avr = Some(Avr {
            tx,
            rx,
            up: false,
            failures: 0,
            learn_until: None,
            state: AvrState::default(),
            reported: HashMap::new(),
        });
    }

    async fn on_avr(&mut self, n: Note) {
        let Some(a) = self.avr.as_mut() else { return };
        match n {
            Note::Up => {
                a.up = true;
                a.failures = 0;
                a.state = AvrState::default();
                a.reported.clear();
                a.learn_until = Some(Instant::now() + LEARN);
                self.control.store(true, Ordering::Relaxed);
                tracing::info!("{}: its control port answers", self.id);
                if !self.is_online() {
                    self.notifier.availability(&self.id, Availability::Online);
                }
            }
            Note::Down(why) => {
                let was = a.up;
                a.up = false;
                a.failures += 1;
                a.learn_until = None;
                let give_up = self.p.receiver.is_none() && a.failures >= AVR_GIVE_UP;
                self.control.store(false, Ordering::Relaxed);
                if was {
                    tracing::info!("{}: its control port is lost: {why}", self.id);
                    if !self.is_online() {
                        self.notifier.availability(&self.id, Availability::Offline);
                    }
                }
                for p in std::mem::take(&mut self.pending) {
                    if matches!(p.expect, Expect::Avr(_) | Expect::Mode(_)) {
                        self.notifier.operation(
                            Operation::new(&p.op, OpState::Unknown)
                                .evidence("The receiver's control connection broke before it answered."),
                        );
                    } else {
                        self.pending.push(p);
                    }
                }
                if give_up {
                    tracing::info!("{}: no control port answers ({why}); a plain player", self.id);
                    self.avr = None;
                }
            }
            Note::Line(l) => {
                a.state.apply(&l);
                if a.learn_until.is_none() {
                    self.report_avr(Some(&l));
                }
            }
        }
    }

    /// The first answers are in: the receiver's zones and inputs are kept,
    /// the device described again when they changed, and its state sent.
    async fn learned(&mut self) {
        let Some(a) = self.avr.as_mut() else { return };
        a.learn_until = None;
        // Only a receiver that answered for its main zone is one.
        if !a.state.zones[0].answered {
            return;
        }
        let r = a.state.receiver();
        if self.p.receiver.as_ref() != Some(&r) {
            tracing::info!(
                "{}: a receiver with {} zones and {} inputs",
                self.id,
                r.zones.len() + 1,
                r.inputs().len()
            );
            self.p.receiver = Some(r);
            let _ = self
                .up
                .send(FromDevice::Profile {
                    id: self.id.clone(),
                    profile: Box::new(self.p.clone()),
                })
                .await;
            self.announce(Availability::Online);
        }
        self.report_avr(None);
    }

    fn avr_put(
        &mut self,
        part: String,
        capability: &'static str,
        value: &'static str,
        data: Data,
        cause: Option<Cause>,
    ) {
        let Some(a) = self.avr.as_mut() else { return };
        let key = (part.clone(), capability, value);
        if cause.is_none() && a.reported.get(&key) == Some(&data) {
            return;
        }
        a.reported.insert(key, data.clone());
        self.notifier
            .reading(Reading::new(self.id.clone(), part, capability, value, data).cause(cause));
    }

    /// Confirms the receiver's commands that a line shows done.
    fn avr_confirm(&mut self, l: &Line) -> Option<Cause> {
        let mode = match l {
            Line::Mode(raw) => denon::sound_mode(raw),
            _ => None,
        };
        let mut first = None;
        let mut keep = Vec::new();
        for p in std::mem::take(&mut self.pending) {
            let met = match &p.expect {
                Expect::Avr(want) => want == l,
                Expect::Mode(want) => mode == Some(*want),
                _ => false,
            };
            if met {
                self.notifier.operation(
                    Operation::new(&p.op, OpState::Confirmed).evidence("The receiver reported the change."),
                );
                first.get_or_insert(p.cause);
            } else {
                keep.push(p);
            }
        }
        self.pending = keep;
        first
    }

    /// Sends the receiver's readings: those a line changed, or all.
    fn report_avr(&mut self, line: Option<&Line>) {
        let Some(r) = self.p.receiver.clone() else { return };
        let Some(a) = self.avr.as_ref() else { return };
        let state = a.state.clone();
        let cause = line.and_then(|l| self.avr_confirm(l));
        for (i, z) in state.zones.iter().enumerate() {
            let n = i as u8 + 1;
            if n > 1 && !r.zones.contains(&n) {
                continue;
            }
            let (part, input_part) = if n == 1 {
                ("main".to_owned(), "input".to_owned())
            } else {
                (format!("zone{n}"), format!("zone{n}_input"))
            };
            if let Some(on) = z.on {
                self.avr_put(part.clone(), "onoff", "on", Data::Bool(on), cause.clone());
            }
            if let Some(v) = z.volume {
                self.avr_put(
                    part.clone(),
                    "volume",
                    "volume",
                    Data::Number(denon::percent(v)),
                    cause.clone(),
                );
            }
            if let Some(m) = z.muted {
                self.avr_put(part.clone(), "volume", "muted", Data::Bool(m), cause.clone());
            }
            if let Some(code) = &z.input {
                let name = if code == "SOURCE" {
                    denon::SAME_AS_MAIN.to_owned()
                } else {
                    r.name_of(code)
                };
                self.avr_put(input_part, "choice", "option", Data::Text(name), cause.clone());
            }
        }
        if let Some(m) = state.mode {
            self.avr_put(
                "sound_mode".into(),
                "choice",
                "option",
                Data::Text(m.into()),
                cause,
            );
        }
    }

    /// A command for a receiver: the line it becomes, written, and
    /// confirmed when the receiver says the new state.
    fn avr_command(&mut self, p: CommandParams, deadline: Instant) {
        let failed = |e: &str| Operation::new(&p.op, OpState::Failed).error(e.to_owned());
        let Some(r) = self.p.receiver.clone() else { return };
        let Some(a) = self.avr.as_ref() else {
            self.notifier
                .operation(failed("The receiver's control port cannot be reached."));
            return;
        };
        if !a.up {
            self.notifier
                .operation(failed("The receiver's control port cannot be reached."));
            return;
        }
        let Some(zone) = zone_of(&p.part) else {
            self.notifier.operation(failed("The receiver has no such part."));
            return;
        };
        let option = p.args.get("option").and_then(Data::as_str).unwrap_or_default();
        let (line, expect) = match (p.capability.as_str(), p.command.as_str()) {
            ("onoff", cmd) => {
                let now = a.state.zones.get(usize::from(zone) - 1).and_then(|z| z.on);
                let on = match cmd {
                    "turn_on" => true,
                    "turn_off" => false,
                    _ => !now.unwrap_or(false),
                };
                (denon::power(zone, on), None)
            }
            ("volume", "set_volume") => {
                let pct = p.args.get("volume").and_then(Data::as_f64).unwrap_or_default();
                (denon::volume(zone, denon::level(pct)), None)
            }
            ("volume", "mute") => {
                let m = p.args.get("muted").and_then(Data::as_bool).unwrap_or_default();
                (denon::mute(zone, m), None)
            }
            ("choice", "choose") if p.part == "sound_mode" => {
                match denon::SOUND_MODES.iter().find(|(n, _)| *n == option) {
                    Some((name, cmd)) => (format!("MS{cmd}"), Some(Expect::Mode(name))),
                    None => {
                        self.notifier
                            .operation(failed("The receiver has no such sound mode."));
                        return;
                    }
                }
            }
            ("choice", "choose") => {
                let code = if zone > 1 && option == denon::SAME_AS_MAIN {
                    Some("SOURCE".to_owned())
                } else {
                    r.input_by_name(option).map(|i| i.code)
                };
                match code {
                    Some(c) => (denon::input(zone, &c), None),
                    None => {
                        self.notifier.operation(failed("The receiver has no such input."));
                        return;
                    }
                }
            }
            _ => {
                self.notifier
                    .operation(failed("The receiver has no such command."));
                return;
            }
        };
        let expect = expect.unwrap_or_else(|| Expect::Avr(denon::parse(&line)));
        if a.tx.try_send(line).is_err() {
            self.notifier
                .operation(failed("The receiver is busy; try again."));
            return;
        }
        let done = matches!(&expect, Expect::Avr(l) if a.state.has(l))
            || matches!(&expect, Expect::Mode(m) if a.state.mode == Some(*m));
        if done {
            self.notifier.operation(
                Operation::new(&p.op, OpState::Confirmed).evidence("The receiver was in that state already."),
            );
            return;
        }
        if self.pending.len() >= MAX_PENDING {
            self.notifier.operation(
                Operation::new(&p.op, OpState::Sent)
                    .evidence("The command was written; too many commands wait for their result."),
            );
            return;
        }
        self.pending.push(Pending {
            op: p.op.clone(),
            cause: p.cause.clone(),
            expect,
            deadline,
        });
    }
}

/// An action to call: the control address, the service type, the action
/// and its in arguments.
type Call = (Url, String, &'static str, Vec<(&'static str, String)>);

struct Plan {
    calls: Vec<Call>,
    expect: Option<Expect>,
}

/// Reads a service description, if the device has one there.
async fn scpd(s: Option<&desc::Svc>, variable: &str) -> Option<desc::Scpd> {
    let url = s?.scpd.as_ref()?;
    let text = http::get(url, MAX_DESCRIPTION).await.ok()?;
    desc::scpd(&text, variable).ok()
}

/// What an AVTransport plays now, read with actions and named as in its
/// `LastChange`.
async fn read_transport(control: &Url, service: &str) -> Result<Vec<Var>, SoapError> {
    let zero = [("InstanceID", "0")];
    let mut vars = Vec::new();
    let var = |name: &str, val: Option<&str>| {
        val.map(|v| Var {
            name: name.into(),
            channel: None,
            val: v.to_owned(),
        })
    };
    let t = soap::call(control, service, "GetTransportInfo", &zero).await?;
    vars.extend(var("TransportState", arg(&t, "CurrentTransportState")));
    if let Ok(m) = soap::call(control, service, "GetMediaInfo", &zero).await {
        vars.extend(var("AVTransportURI", arg(&m, "CurrentURI")));
        vars.extend(var("AVTransportURIMetaData", arg(&m, "CurrentURIMetaData")));
    }
    if let Ok(p) = soap::call(control, service, "GetPositionInfo", &zero).await {
        vars.extend(var("CurrentTrackMetaData", arg(&p, "TrackMetaData")));
    }
    Ok(vars)
}

/// The DIDL-Lite that goes with an address to play: renderers that follow
/// DLNA want one, with the kind of audio guessed from the address.
pub fn metadata(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
    let mime = [
        (".flac", "audio/flac"),
        (".aac", "audio/aac"),
        (".m4a", "audio/mp4"),
        (".mp4", "audio/mp4"),
        (".ogg", "audio/ogg"),
        (".opus", "audio/ogg"),
        (".wav", "audio/wav"),
        (".m3u8", "application/vnd.apple.mpegurl"),
    ]
    .iter()
    .find(|(ext, _)| path.ends_with(ext))
    .map_or("audio/mpeg", |(_, m)| m);
    format!(
        "<DIDL-Lite xmlns=\"urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" \
         xmlns:upnp=\"urn:schemas-upnp-org:metadata-1-0/upnp/\"><item id=\"0\" parentID=\"-1\" restricted=\"1\">\
         <dc:title>HomeSM</dc:title><upnp:class>object.item.audioItem.audioBroadcast</upnp:class>\
         <res protocolInfo=\"http-get:*:{mime}:*\">{}</res></item></DIDL-Lite>",
        xml::escape(url)
    )
}

/// A router's connection state as the catalogue names it.
pub fn connection_state(s: &str) -> Option<&'static str> {
    match s.trim() {
        "Connected" => Some("connected"),
        "Connecting" | "Authenticating" => Some("connecting"),
        "PendingDisconnect" | "Disconnecting" => Some("disconnecting"),
        "Disconnected" => Some("disconnected"),
        "Unconfigured" => Some("unconfigured"),
        _ => None,
    }
}

/// Bits per second between two readings of a byte counter `secs` apart.
/// A 32-bit counter that went from its upper half to its lower half went
/// past 2³² and wraps; any other that went back started again (the router
/// restarted or reconnected), and gives no rate.
pub fn rate(prev: u64, now: u64, secs: f64, wide: bool) -> Option<f64> {
    if secs < 1.0 {
        return None;
    }
    let delta = if now >= prev {
        now - prev
    } else if !wide && prev > 1 << 31 && prev <= u32::MAX as u64 && now < 1 << 31 {
        now + (1u64 << 32) - prev
    } else {
        return None;
    };
    let bits = (delta as f64 * 8.0 / secs).round();
    (bits <= MAX_RATE).then_some(bits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_rates_from_counters() {
        // 15 MB in 15 s is 8 Mbit/s.
        assert_eq!(rate(1_000_000, 16_000_000, 15.0, false), Some(8_000_000.0));
        // A 32-bit counter wraps.
        assert_eq!(rate(u32::MAX as u64 - 999, 1000, 2.0, false), Some(8000.0));
        // A 64-bit counter that goes back started again.
        assert_eq!(rate(5_000_000_000, 10, 15.0, true), None);
        // So does a 32-bit one that goes back from its lower half,
        assert_eq!(rate(1_000_000, 10, 15.0, false), None);
        // and anything faster than 10 Gbit/s.
        assert_eq!(rate(0, 20_000_000_000, 1.0, true), None);
        assert_eq!(rate(1, 2, 0.1, false), None);
    }

    #[test]
    fn connection_states() {
        assert_eq!(connection_state("Connected"), Some("connected"));
        assert_eq!(connection_state("PendingDisconnect"), Some("disconnecting"));
        assert_eq!(connection_state("Unconfigured"), Some("unconfigured"));
        assert_eq!(connection_state("Bogus"), None);
    }

    #[test]
    fn metadata_for_an_address() {
        let m = metadata("http://radio.example.org/live.aac?x=1&y=2");
        assert!(m.contains("http-get:*:audio/aac:*"), "{m}");
        assert!(m.contains(">http://radio.example.org/live.aac?x=1&amp;y=2</res>"));
        assert!(metadata("http://x/stream").contains("audio/mpeg"));
        assert!(media::didl(&m).is_some(), "it reads back");
    }
}
