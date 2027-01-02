//! One camera's task: it connects (Reolink's API or ONVIF), describes the
//! camera, keeps one pull point open for its events, runs its commands one
//! after another, and connects again after 1, 2, 5, 10, 30 and then every
//! 60 seconds when the camera goes away. A camera that refuses the password
//! or shows another certificate is tried again only after 10 minutes: a
//! camera counts failed logins and may lock the account.
//!
//! A camera added by its picture or stream address pushes nothing and has
//! no connection to keep: its task checks it for a connection on an exact
//! timer and takes its pictures when asked (`address.rs`).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bytes::Bytes;
use homesm_base::Data;
use homesm_modkit::Notifier;
use homesm_protocol::{
    Availability, CommandParams, Device, Identifier, OpState, Operation, Part, PartCapability, Versions,
};
use tokio::sync::{Notify, mpsc};
use tokio::time::Instant;

use crate::address::{self, PicError};
use crate::http::DigestLogin;
use crate::onvif::{self, Detection, Notice, Onvif};
use crate::reolink::{self, ReoError, Reolink};
use crate::soap::SoapError;
use crate::store::{Camera, Family, Login, Seen};
use crate::tls::{self, Expect};
use crate::url::Url;
use homesm_modkit::pictures::{self, Pictures};

/// Pauses before connecting again, then every 60 s.
const BACKOFF: [u64; 6] = [1, 2, 5, 10, 30, 60];
/// The pause after a refused password or a changed certificate.
const REFUSED_PAUSE: Duration = Duration::from_secs(600);
/// Pulls waiting for the camera's task, at most.
const PULLS: usize = 8;

/// What the module asks of a camera's task.
#[derive(Debug)]
pub enum ToCamera {
    Command {
        params: Box<CommandParams>,
        at: Instant,
    },
    /// End: unsubscribe, log out, stop.
    Stop,
}

/// What a camera's task tells the module.
#[derive(Debug)]
pub enum FromCamera {
    /// What the camera is and can do changed: kept in `cameras.json`.
    Seen { id: String, seen: Box<Seen> },
    /// Why the camera does not work fully, or `None` when it does.
    Problem { id: String, problem: Option<String> },
}

/// The device as the core sees it.
pub fn device(cam: &Camera, availability: Availability) -> Device {
    let s = &cam.seen;
    let mut values: Vec<&str> = s.detects.iter().filter_map(|d| d.value()).collect();
    if s.stream.is_some() {
        values.push("stream");
    }
    if s.small_stream.is_some() {
        values.push("small_stream");
    }
    // Every Reolink and ONVIF camera takes pictures; one added by its
    // address only when it has a picture address.
    let pictures = cam.family != Family::Url || cam.picture.is_some();
    let features: &[&str] = if pictures { &["snapshot"] } else { &[] };
    let mut parts = vec![
        Part::new(
            "main",
            vec![
                PartCapability::new("camera")
                    .with_values(&values)
                    .with_features(features),
            ],
        )
        .label((!s.name.is_empty()).then(|| s.name.clone())),
    ];
    if s.spotlight {
        parts.push(
            Part::new(
                "spotlight",
                vec![PartCapability::new("onoff"), PartCapability::new("level")],
            )
            .kind("light"),
        );
    }
    if s.siren {
        parts.push(Part::new("siren", vec![PartCapability::new("siren")]).kind("siren"));
    }
    if s.doorbell {
        parts.push(Part::new("doorbell", vec![PartCapability::new("button")]).kind("doorbell"));
    }
    let mut identifiers = Vec::new();
    if let Some(m) = &s.mac {
        identifiers.push(Identifier::new("mac", m.clone()));
    }
    if !s.serial.is_empty() {
        identifiers.push(Identifier::new("serial", s.serial.clone()));
    }
    identifiers.push(Identifier::new("ip", cam.host.clone()));
    let some = |t: &str| (!t.is_empty()).then(|| t.to_owned());
    Device::new(cam.id.clone(), identifiers, availability, parts)
        .maker(some(&s.maker).or_else(|| (cam.family == Family::Reolink).then(|| "Reolink".into())))
        .model(some(&s.model))
        .versions((!s.hardware.is_empty() || !s.software.is_empty()).then(|| {
            Versions::new()
                .hardware(some(&s.hardware))
                .software(some(&s.software))
        }))
        .kind(if s.doorbell { "doorbell" } else { "camera" })
}

/// Why connecting failed.
#[derive(Debug)]
pub enum Failure {
    /// The camera did not answer, or not as a camera does.
    Unreachable(String),
    /// It refused the user name or password.
    Refused,
    /// It showed another certificate than the one it was added with.
    Certificate,
}

impl Failure {
    fn from_reolink(e: ReoError) -> Failure {
        match e {
            ReoError::Login(_) => Failure::Refused,
            ReoError::Net(e) if tls::refused_certificate(&e) => Failure::Certificate,
            e => Failure::Unreachable(e.to_string()),
        }
    }
    fn from_soap(e: SoapError) -> Failure {
        match e {
            SoapError::Refused => Failure::Refused,
            e => Failure::Unreachable(e.to_string()),
        }
    }
}

/// A connected camera: Reolink's API where it has one, ONVIF where its
/// events come from.
pub struct Conn {
    pub reolink: Option<Reolink>,
    pub onvif: Option<Arc<Onvif>>,
    /// An ONVIF camera's services, for its still pictures; the address of
    /// its pictures once it was asked for.
    pub media: Option<Arc<Onvif>>,
    pub snapshot_uri: Option<Url>,
    pub seen: Seen,
    /// Readings to report at once: what the camera detects now, its
    /// spotlight.
    pub now: Vec<(&'static str, &'static str, &'static str, Data)>,
    /// A Reolink camera's ports, and whether RTSP and ONVIF are on.
    pub ports: Option<reolink::Ports>,
}

/// The Reolink API of a stored camera.
pub fn reolink_api(cam: &Camera, login: &Login) -> Option<Reolink> {
    let api = cam.api.as_ref()?;
    let base = Url {
        https: api.https,
        host: cam.host.clone(),
        port: api.port,
        path: "/".into(),
    };
    let expect = api.certificate.clone().map(Expect::Pin);
    Some(Reolink::new(base, expect, &login.user, &login.password))
}

/// The ONVIF device service of a stored camera.
pub fn onvif_device(cam: &Camera) -> Url {
    Url::http(&cam.host, cam.onvif_port, &cam.onvif_path)
}

/// Connects to a Reolink camera and describes it.
pub async fn connect_reolink(cam: &Camera, mut api: Reolink, login: &Login) -> Result<Conn, Failure> {
    let about = api.about().await.map_err(Failure::from_reolink)?;
    if about.recorder {
        return Err(Failure::Unreachable(
            "it is a recorder or a hub, not a camera: add each camera by its own address".into(),
        ));
    }
    let mut seen = Seen {
        name: about.name.clone(),
        maker: "Reolink".into(),
        model: about.model.clone(),
        hardware: about.hardware.clone(),
        software: about.software.clone(),
        mac: about.mac.clone(),
        serial: about.serial.clone(),
        detects: about.detects.iter().map(|(d, _)| *d).collect(),
        spotlight: about.spotlight,
        siren: about.siren,
        doorbell: about.doorbell,
        ..Seen::default()
    };
    if seen.doorbell && !seen.detects.contains(&Detection::Doorbell) {
        seen.detects.push(Detection::Doorbell);
    }
    let mut now = Vec::new();
    for (d, state) in &about.detects {
        if let (Some(v), Some(s)) = (d.value(), state) {
            now.push(("main", "camera", v, Data::Bool(*s)));
        }
    }
    if about.ports.rtsp_on {
        let told = if about.tells_streams {
            api.rtsp_urls().await.unwrap_or((None, None))
        } else {
            (None, None)
        };
        let (main, sub) = reolink::built_streams(&cam.host, &about);
        seen.stream = told.0.or(Some(main));
        seen.small_stream = told.1.or(Some(sub));
    }
    if about.spotlight {
        match api.white_led().await {
            Ok((on, bright)) => {
                now.push(("spotlight", "onoff", "on", Data::Bool(on)));
                if let Some(b) = bright {
                    now.push(("spotlight", "level", "level", Data::Number(b)));
                }
            }
            Err(e) => tracing::debug!("{}: the spotlight's state: {e}", cam.id),
        }
    }
    let mut onvif = None;
    if about.ports.onvif_on {
        let mut o = Onvif::new(
            Url::http(&cam.host, about.ports.onvif, "/onvif/device_service"),
            &login.user,
            &login.password,
        );
        let found = async {
            let _ = o.sync_clock().await;
            o.find_services().await
        }
        .await;
        match found {
            Ok(()) if o.services.events.is_some() => onvif = Some(Arc::new(o)),
            Ok(()) => seen.no_events = Some("the camera's ONVIF has no event service".into()),
            Err(e) => seen.no_events = Some(format!("the camera's ONVIF did not answer: {e}")),
        }
    } else {
        seen.no_events = Some("ONVIF is off on the camera".into());
    }
    Ok(Conn {
        reolink: Some(api),
        onvif,
        media: None,
        snapshot_uri: None,
        seen,
        now,
        ports: Some(about.ports),
    })
}

/// Connects to an ONVIF camera and describes it.
pub async fn connect_onvif(device: Url, login: &Login) -> Result<Conn, Failure> {
    let mut o = Onvif::new(device, &login.user, &login.password);
    if let Err(e) = o.sync_clock().await
        && e.is_net()
    {
        return Err(Failure::Unreachable(e.to_string()));
    }
    o.find_services().await.map_err(Failure::from_soap)?;
    let info = o.info().await.map_err(Failure::from_soap)?;
    let mac = o.mac().await;
    let streams = o.streams().await.unwrap_or_else(|e| {
        tracing::debug!("{}: no stream addresses: {e}", o.device.host);
        Vec::new()
    });
    let detects = o.detections().await.unwrap_or_default();
    let mut seen = Seen {
        maker: info.manufacturer.chars().take(100).collect(),
        model: info.model.chars().take(100).collect(),
        hardware: info.hardware.chars().take(100).collect(),
        software: info.firmware.chars().take(100).collect(),
        mac,
        serial: info.serial.chars().take(100).collect(),
        doorbell: detects.contains(&Detection::Doorbell),
        detects,
        stream: streams.first().cloned(),
        small_stream: streams.get(1).cloned(),
        ..Seen::default()
    };
    if o.services.events.is_none() {
        seen.no_events = Some("the camera has no event service".into());
    }
    let o = Arc::new(o);
    let onvif = o.services.events.is_some().then(|| o.clone());
    let media = (o.services.media.is_some() || o.services.media2.is_some()).then_some(o);
    Ok(Conn {
        reolink: None,
        onvif,
        media,
        snapshot_uri: None,
        seen,
        now: Vec::new(),
        ports: None,
    })
}

/// What the event task reports.
#[derive(Debug)]
enum Pulled {
    Notices(Vec<Notice>),
    /// The camera went away.
    Lost(String),
    /// The camera keeps its events to itself: the subscription failed.
    Failed(String),
}

/// Keeps one pull point: subscribe, then pull, renewing in time. Ends when
/// told, unsubscribing on the way.
async fn events(o: Arc<Onvif>, tx: mpsc::Sender<Pulled>, stop: Arc<Notify>) {
    let mut p = match o.subscribe().await {
        Ok(p) => p,
        Err(e) => {
            let _ = tx
                .send(if e.is_net() {
                    Pulled::Lost(e.to_string())
                } else {
                    Pulled::Failed(e.to_string())
                })
                .await;
            return;
        }
    };
    let mut stopped = false;
    loop {
        let left = p.ends_at - homesm_base::time::now_ms();
        if left < onvif::RENEW_BEFORE.as_millis() as i64
            && let Err(e) = o.renew(&mut p).await
        {
            if e.is_net() {
                let _ = tx.send(Pulled::Lost(e.to_string())).await;
                return;
            }
            // A camera that lost the subscription (it restarted) gets a new one.
            match o.subscribe().await {
                Ok(n) => p = n,
                Err(e) => {
                    let _ = tx.send(Pulled::Failed(e.to_string())).await;
                    return;
                }
            }
        }
        let r = tokio::select! {
            _ = stop.notified() => {
                stopped = true;
                None
            }
            r = o.pull(&mut p) => Some(r),
        };
        match r {
            None => break,
            Some(Ok(n)) if n.is_empty() => {}
            Some(Ok(n)) => {
                if tx.send(Pulled::Notices(n)).await.is_err() {
                    break;
                }
            }
            Some(Err(e)) if e.is_net() => {
                let _ = tx.send(Pulled::Lost(e.to_string())).await;
                return;
            }
            Some(Err(e)) => {
                tracing::debug!("{}: a pull failed: {e}", o.device.host);
                match o.subscribe().await {
                    Ok(n) => p = n,
                    Err(e) => {
                        let _ = tx.send(Pulled::Failed(e.to_string())).await;
                        return;
                    }
                }
            }
        }
    }
    if stopped {
        o.unsubscribe(&p).await;
    }
}

/// How serving a connection ended.
enum Ending {
    Stop,
    Lost(String),
}

pub struct Task {
    pub cam: Camera,
    pub login: Login,
    pub notifier: Notifier,
    /// Where the module's still pictures are kept and served.
    pub pictures: Pictures,
    pub up: mpsc::Sender<FromCamera>,
    pub online: Arc<AtomicBool>,
    /// The name the person gave in the set-up, sent once with the first
    /// description of a camera just added.
    pub suggested: Option<String>,
    /// How often a camera added by its address is checked for a connection.
    pub check_every: Duration,
}

impl Task {
    fn report_device(&self, availability: Availability) {
        self.notifier.device(device(&self.cam, availability));
    }

    fn problem(&self, problem: Option<String>) {
        let _ = self.up.try_send(FromCamera::Problem {
            id: self.cam.id.clone(),
            problem,
        });
    }

    fn offline(&self) {
        self.online.store(false, Ordering::Relaxed);
        self.notifier.availability(&self.cam.id, Availability::Offline);
    }

    async fn connect(&self) -> Result<Conn, Failure> {
        match self.cam.family {
            Family::Reolink => {
                let api = reolink_api(&self.cam, &self.login)
                    .ok_or_else(|| Failure::Unreachable("its API is not known".into()))?;
                connect_reolink(&self.cam, api, &self.login).await
            }
            Family::Onvif => connect_onvif(onvif_device(&self.cam), &self.login).await,
            Family::Url => Err(Failure::Unreachable("it has no connection to keep".into())),
        }
    }

    pub async fn run(mut self, mut rx: mpsc::Receiver<ToCamera>) {
        if self.cam.family == Family::Url {
            return self.run_address(rx).await;
        }
        self.notifier
            .device(device(&self.cam, Availability::Unknown).suggested_name(self.suggested.take()));
        let mut tries = 0usize;
        loop {
            let pause = match self.connect().await {
                Ok(conn) => {
                    tries = 0;
                    match self.serve(conn, &mut rx).await {
                        Ending::Stop => return,
                        Ending::Lost(why) => {
                            tracing::info!("{} went away: {why}", self.cam.id);
                            self.offline();
                            Duration::from_secs(BACKOFF[0])
                        }
                    }
                }
                Err(f) => {
                    self.offline();
                    let pause = match &f {
                        Failure::Unreachable(why) => {
                            tracing::debug!("{} cannot be reached: {why}", self.cam.id);
                            self.problem(None);
                            Duration::from_secs(BACKOFF[tries.min(BACKOFF.len() - 1)])
                        }
                        Failure::Refused => {
                            tracing::warn!("{} refused its user name or password", self.cam.id);
                            self.problem(Some(format!(
                                "{} refuses its user name or password: add it again with the right ones",
                                self.cam.host
                            )));
                            REFUSED_PAUSE
                        }
                        Failure::Certificate => {
                            tracing::warn!("{} showed another certificate", self.cam.id);
                            self.problem(Some(format!(
                                "{} shows another certificate than when it was added: add it again if it was reset",
                                self.cam.host
                            )));
                            REFUSED_PAUSE
                        }
                    };
                    tries += 1;
                    pause
                }
            };
            if self.wait(pause, &mut rx).await {
                return;
            }
        }
    }

    /// Waits before connecting again, refusing commands meanwhile. True when
    /// told to stop.
    async fn wait(&self, pause: Duration, rx: &mut mpsc::Receiver<ToCamera>) -> bool {
        let until = Instant::now() + pause;
        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(until) => return false,
                m = rx.recv() => match m {
                    Some(ToCamera::Command { params, .. }) => self.notifier.operation(
                        Operation::new(&params.op, OpState::Failed).error("the camera cannot be reached"),
                    ),
                    Some(ToCamera::Stop) | None => return true,
                },
            }
        }
    }

    fn reading(&self, part: &str, cap: &str, value: &str, data: Data, cause: Option<&homesm_base::Cause>) {
        let mut r = homesm_protocol::Reading::new(self.cam.id.clone(), part, cap, value, data);
        r.cause = cause.cloned();
        self.notifier.reading(r);
    }

    async fn serve(&mut self, mut conn: Conn, rx: &mut mpsc::Receiver<ToCamera>) -> Ending {
        let mut seen = std::mem::take(&mut conn.seen);
        // What the camera told once and does not tell on every connection
        // stays known.
        if seen.mac.is_none() {
            seen.mac = self.cam.seen.mac.clone();
        }
        if seen != self.cam.seen {
            self.cam.seen = seen.clone();
            let _ = self.up.try_send(FromCamera::Seen {
                id: self.cam.id.clone(),
                seen: Box::new(seen),
            });
        }
        self.online.store(true, Ordering::Relaxed);
        self.report_device(Availability::Online);
        self.problem(
            self.cam
                .seen
                .no_events
                .clone()
                .map(|why| format!("{} reports no motion: {why}", self.cam.host)),
        );
        for (part, cap, value, data) in std::mem::take(&mut conn.now) {
            self.reading(part, cap, value, data, None);
        }
        for (v, s) in [
            ("stream", &self.cam.seen.stream),
            ("small_stream", &self.cam.seen.small_stream),
        ] {
            if let Some(s) = s {
                self.reading("main", "camera", v, Data::Text(s.clone()), None);
            }
        }
        tracing::info!("{} connected", self.cam.id);
        let (tx, mut pulls) = mpsc::channel(PULLS);
        let stop = Arc::new(Notify::new());
        let mut puller = conn
            .onvif
            .clone()
            .map(|o| tokio::spawn(events(o, tx, stop.clone())));
        let mut siren_until: Option<Instant> = None;
        // The doorbell's last state: a press is a change to pressed.
        let mut ringing = false;
        let ending = loop {
            tokio::select! {
                m = rx.recv() => match m {
                    Some(ToCamera::Command { params, at }) => {
                        match self.command(&mut conn, *params, at).await {
                            Ok(Some(until)) => siren_until = until,
                            Ok(None) => {}
                            Err(why) => break Ending::Lost(why),
                        }
                    }
                    Some(ToCamera::Stop) | None => break Ending::Stop,
                },
                p = pulls.recv(), if puller.is_some() => match p {
                    Some(Pulled::Notices(n)) => self.notices(n, &mut ringing),
                    Some(Pulled::Lost(why)) => break Ending::Lost(why),
                    Some(Pulled::Failed(why)) => {
                        tracing::info!("{}: no events: {why}", self.cam.id);
                        self.problem(Some(format!("{} sends no events: {why}", self.cam.host)));
                        puller = None;
                    }
                    None => puller = None,
                },
                _ = sleep_until(siren_until) => {
                    siren_until = None;
                    if let Some(api) = conn.reolink.as_mut() {
                        match api.siren(false).await {
                            Ok(()) => self.reading("siren", "siren", "active", Data::Bool(false), None),
                            Err(e) => tracing::warn!("{}: the siren did not stop: {e}", self.cam.id),
                        }
                    }
                }
            }
        };
        stop.notify_one();
        if let Some(p) = puller {
            let mut p = p;
            if tokio::time::timeout(Duration::from_secs(4), &mut p)
                .await
                .is_err()
            {
                p.abort();
            }
        }
        if let Some(api) = conn.reolink.as_mut() {
            if siren_until.is_some() {
                let _ = api.siren(false).await;
            }
            if matches!(ending, Ending::Stop) {
                api.logout().await;
            }
        }
        ending
    }

    /// Reports what a pull brought: detections as readings, a doorbell's
    /// press as an event. A detection the camera did not list is added to
    /// its part.
    fn notices(&mut self, notices: Vec<Notice>, ringing: &mut bool) {
        let mut changed = false;
        for n in notices {
            if !self.cam.seen.detects.contains(&n.what) {
                self.cam.seen.detects.push(n.what);
                self.cam.seen.detects.sort();
                if n.what == Detection::Doorbell {
                    self.cam.seen.doorbell = true;
                }
                changed = true;
            }
            match n.what.value() {
                Some(v) => self.reading("main", "camera", v, Data::Bool(n.state), None),
                None => {
                    if n.state && !*ringing && !n.initial {
                        self.notifier
                            .event(&self.cam.id, "doorbell", "button", "pressed", None);
                    }
                    *ringing = n.state;
                }
            }
        }
        if changed {
            self.report_device(Availability::Online);
            let _ = self.up.try_send(FromCamera::Seen {
                id: self.cam.id.clone(),
                seen: Box::new(self.cam.seen.clone()),
            });
        }
    }

    /// Runs one command within its deadline and reports its outcome. A
    /// siren started for a time returns when it is to stop; a camera that
    /// cannot be reached returns why.
    async fn command(
        &mut self,
        conn: &mut Conn,
        p: CommandParams,
        at: Instant,
    ) -> Result<Option<Option<Instant>>, String> {
        let deadline = at + Duration::from_millis(p.deadline_ms);
        if Instant::now() >= deadline {
            self.notifier.operation(
                Operation::new(&p.op, OpState::Failed)
                    .error("the deadline passed before the command could be sent"),
            );
            return Ok(None);
        }
        if (p.part.as_str(), p.capability.as_str(), p.command.as_str()) == ("main", "camera", "snapshot") {
            return self.snapshot(conn, &p.op, deadline).await.map(|()| None);
        }
        let Some(api) = conn.reolink.as_mut() else {
            self.notifier
                .operation(Operation::new(&p.op, OpState::Failed).error("this camera takes no commands"));
            return Ok(None);
        };
        let id = self.cam.id.clone();
        let run = async {
            match (p.part.as_str(), p.capability.as_str(), p.command.as_str()) {
                ("spotlight", "onoff" | "level", cmd) => {
                    let (on, bright) = match cmd {
                        "turn_on" => (true, None),
                        "turn_off" => (false, None),
                        "toggle" => (!api.white_led().await?.0, None),
                        _ => {
                            let level = p.args.get("level").and_then(Data::as_f64).unwrap_or(100.0);
                            (true, Some(level.round().clamp(0.0, 100.0) as u8))
                        }
                    };
                    api.set_white_led(on, bright).await?;
                    let (now_on, now_bright) = api.white_led().await?;
                    Ok(Outcome::Spotlight {
                        on,
                        bright,
                        now_on,
                        now_bright,
                    })
                }
                ("siren", "siren", "start") => {
                    api.siren(true).await?;
                    let d = p
                        .args
                        .get("duration")
                        .and_then(Data::as_str)
                        .and_then(homesm_base::time::parse_duration)
                        .filter(|ms| *ms > 0)
                        .map(|ms| Instant::now() + Duration::from_millis(ms as u64));
                    Ok(Outcome::Siren { on: true, until: d })
                }
                ("siren", "siren", "stop") => {
                    api.siren(false).await?;
                    Ok(Outcome::Siren {
                        on: false,
                        until: None,
                    })
                }
                _ => Err(ReoError::Bad(format!(
                    "{} has no command {} here",
                    p.capability, p.command
                ))),
            }
        };
        let r = tokio::time::timeout_at(deadline, run).await;
        let cause = Some(&p.cause);
        match r {
            Err(_) => {
                self.notifier.operation(
                    Operation::new(&p.op, OpState::Unknown)
                        .evidence("The camera did not answer before the deadline."),
                );
                Ok(None)
            }
            Ok(Err(e)) => {
                tracing::info!("{id}: {} {} failed: {e}", p.capability, p.command);
                self.notifier
                    .operation(Operation::new(&p.op, OpState::Failed).error(format!("{e}")));
                if let ReoError::Net(n) = &e {
                    return Err(n.to_string());
                }
                Ok(None)
            }
            Ok(Ok(Outcome::Spotlight {
                on,
                bright,
                now_on,
                now_bright,
            })) => {
                self.reading("spotlight", "onoff", "on", Data::Bool(now_on), cause);
                if let Some(b) = now_bright {
                    self.reading("spotlight", "level", "level", Data::Number(b), cause);
                }
                let level_ok = match (bright, now_bright) {
                    (Some(want), Some(got)) => (f64::from(want) - got).abs() <= 1.0,
                    (Some(_), None) => false,
                    (None, _) => true,
                };
                let said = match (now_on, now_bright) {
                    (true, Some(b)) => format!("on at {b:.0} %"),
                    (true, None) => "on".into(),
                    (false, _) => "off".into(),
                };
                let op = if now_on == on && level_ok {
                    Operation::new(&p.op, OpState::Confirmed)
                        .evidence(format!("The camera reported its spotlight {said}."))
                } else {
                    Operation::new(&p.op, OpState::Sent).evidence(format!(
                        "The camera accepted the command but reported its spotlight {said}."
                    ))
                };
                self.notifier.operation(op);
                Ok(None)
            }
            Ok(Ok(Outcome::Siren { on, until })) => {
                self.reading("siren", "siren", "active", Data::Bool(on), cause);
                self.notifier
                    .operation(Operation::new(&p.op, OpState::Sent).evidence(
                        "The camera accepted the command; it does not report whether its siren sounds.",
                    ));
                Ok(Some(until))
            }
        }
    }
}

impl Task {
    /// A camera added by its picture or stream address. It pushes nothing,
    /// so a connection to its host and port is opened (and closed at once)
    /// on an exact timer: accepted, it is online. A picture asked for is
    /// taken whether it was found online or not, and what comes of it
    /// decides too: a picture is online, nothing answering offline.
    async fn run_address(mut self, mut rx: mpsc::Receiver<ToCamera>) {
        let picture = self.login.picture.as_deref().and_then(Url::parse);
        let expect = match (&picture, &self.cam.picture) {
            (Some(u), Some(p)) if u.https && p.checked => Some(Expect::Authorities),
            (Some(u), Some(p)) if u.https => Some(Expect::Pin(p.certificate.clone().unwrap_or_default())),
            _ => None,
        };
        let at = address::check_at(&self.login, self.cam.seen.stream.as_deref());
        let login = DigestLogin::with_basic(&self.login.user, &self.login.password);
        self.notifier
            .device(device(&self.cam, Availability::Unknown).suggested_name(self.suggested.take()));
        let mut online = None;
        let mut next = Instant::now();
        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(next) => {
                    next += self.check_every;
                    if next < Instant::now() {
                        // The machine slept: the next check is a whole
                        // interval from now.
                        next = Instant::now() + self.check_every;
                    }
                    let up = match &at {
                        Some((host, port)) => match address::reachable(host, *port).await {
                            Ok(()) => true,
                            Err(why) => {
                                tracing::debug!("{} cannot be reached: {why}", self.cam.id);
                                false
                            }
                        },
                        None => false,
                    };
                    self.set_online(&mut online, up);
                }
                m = rx.recv() => match m {
                    Some(ToCamera::Command { params, at: t }) => {
                        let deadline = t + Duration::from_millis(params.deadline_ms);
                        let op = params.op.as_str();
                        let Some(url) = &picture else {
                            self.notifier.operation(
                                Operation::new(op, OpState::Failed).error("this camera has no picture address"),
                            );
                            continue;
                        };
                        if Instant::now() >= deadline {
                            self.notifier.operation(
                                Operation::new(op, OpState::Failed)
                                    .error("the deadline passed before the command could be sent"),
                            );
                            continue;
                        }
                        let r = tokio::time::timeout_at(deadline, address::fetch(url, expect.as_ref(), &login)).await;
                        let taken = match r {
                            Err(_) => None,
                            Ok(Ok(jpeg)) => {
                                self.set_online(&mut online, true);
                                self.problem(None);
                                Some(Ok(jpeg))
                            }
                            Ok(Err(e)) => {
                                let lost = matches!(e, PicError::Lost(_));
                                self.set_online(&mut online, !lost);
                                if let Some(p) = e.problem(&self.cam.host) {
                                    tracing::warn!("{}: {p}", self.cam.id);
                                    self.problem(Some(p));
                                }
                                Some(Err(Snap::Failed(e.text())))
                            }
                        };
                        // A camera that is away is found so above; the
                        // task goes on either way.
                        let _ = self.picture_outcome(op, taken).await;
                    }
                    Some(ToCamera::Stop) | None => return,
                },
            }
        }
    }

    /// Reports a camera added by its address online or offline, when that
    /// changes; online, with its stream's address.
    fn set_online(&self, now: &mut Option<bool>, up: bool) {
        if *now == Some(up) {
            return;
        }
        *now = Some(up);
        if up {
            self.online.store(true, Ordering::Relaxed);
            self.report_device(Availability::Online);
            if let Some(s) = &self.cam.seen.stream {
                self.reading("main", "camera", "stream", Data::Text(s.clone()), None);
            }
            tracing::info!("{} can be reached", self.cam.id);
        } else {
            tracing::info!("{} cannot be reached", self.cam.id);
            self.offline();
        }
    }

    /// Takes a still picture within the deadline and keeps it to be served;
    /// the outcome's result is its address. A camera that cannot be reached
    /// returns why.
    async fn snapshot(&self, conn: &mut Conn, op: &str, deadline: Instant) -> Result<(), String> {
        let take = async {
            if let Some(api) = conn.reolink.as_mut() {
                return api.snap().await.map_err(|e| match e {
                    ReoError::Net(n) => Snap::Lost(n.to_string()),
                    e => Snap::Failed(e.to_string()),
                });
            }
            let o = conn
                .media
                .clone()
                .ok_or_else(|| Snap::Failed("the camera has no media service for pictures".into()))?;
            let soap = |e: SoapError| match e {
                SoapError::Net(n) => Snap::Lost(n.to_string()),
                e => Snap::Failed(e.to_string()),
            };
            let uri = match &conn.snapshot_uri {
                Some(u) => u.clone(),
                None => {
                    let u = o.snapshot_uri().await.map_err(soap)?;
                    conn.snapshot_uri = Some(u.clone());
                    u
                }
            };
            o.snapshot(&uri).await.map_err(soap)
        };
        let r = tokio::time::timeout_at(deadline, take).await.ok();
        self.picture_outcome(op, r).await
    }

    /// Reports what came of a picture asked for (`None`: the deadline
    /// passed), keeping a picture to be served; the outcome's result is its
    /// address. A camera that cannot be reached returns why.
    async fn picture_outcome(&self, op: &str, taken: Option<Result<Bytes, Snap>>) -> Result<(), String> {
        let jpeg = match taken {
            None => {
                self.notifier.operation(
                    Operation::new(op, OpState::Unknown)
                        .evidence("The camera did not answer before the deadline."),
                );
                return Ok(());
            }
            Some(Err(Snap::Lost(why))) => {
                self.notifier
                    .operation(Operation::new(op, OpState::Failed).error(why.clone()));
                return Err(why);
            }
            Some(Err(Snap::Failed(why))) => {
                tracing::info!("{}: no picture: {why}", self.cam.id);
                self.notifier
                    .operation(Operation::new(op, OpState::Failed).error(why));
                return Ok(());
            }
            Some(Ok(jpeg)) => jpeg,
        };
        let kib = jpeg.len().div_ceil(1024);
        match self.pictures.keep(jpeg).await {
            Ok(address) => self.notifier.operation(
                Operation::new(op, OpState::Confirmed)
                    .evidence(format!(
                        "The camera took a picture of {kib} KiB; it is kept for {} minutes.",
                        pictures::KEPT_FOR.as_secs() / 60
                    ))
                    .result("picture", Data::Text(address)),
            ),
            Err(why) => self
                .notifier
                .operation(Operation::new(op, OpState::Failed).error(why)),
        }
        Ok(())
    }
}

/// Why no picture was taken.
enum Snap {
    /// The camera could not be reached.
    Lost(String),
    Failed(String),
}

enum Outcome {
    Spotlight {
        on: bool,
        bright: Option<u8>,
        now_on: bool,
        now_bright: Option<f64>,
    },
    Siren {
        on: bool,
        until: Option<Instant>,
    },
}

async fn sleep_until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Picture;

    fn by_address(picture: bool, stream: bool) -> Camera {
        Camera {
            id: "url_k3j4h5g6f7d8".into(),
            family: Family::Url,
            host: "192.168.1.40".into(),
            api: None,
            onvif_port: 0,
            onvif_path: String::new(),
            picture: picture.then_some(Picture {
                https: false,
                checked: true,
                certificate: None,
            }),
            seen: Seen {
                stream: stream.then(|| "rtsp://192.168.1.40/live".into()),
                ..Seen::default()
            },
        }
    }

    #[test]
    fn a_camera_by_address_offers_what_its_addresses_give() {
        let v = |c: &Camera| serde_json::to_value(device(c, Availability::Online)).unwrap();
        let both = v(&by_address(true, true));
        assert_eq!(both["kind"], "camera");
        assert_eq!(
            both["parts"],
            serde_json::json!([{"part": "main", "capabilities": [
                {"capability": "camera", "features": ["snapshot"], "values": ["stream"]}
            ]}])
        );
        assert_eq!(
            both["identifiers"],
            serde_json::json!([{"scheme": "ip", "value": "192.168.1.40"}])
        );
        assert!(both.get("maker").is_none() && both.get("model").is_none());
        let stream = v(&by_address(false, true));
        assert_eq!(
            stream["parts"][0]["capabilities"][0],
            serde_json::json!({"capability": "camera", "values": ["stream"]})
        );
        let picture = v(&by_address(true, false));
        assert_eq!(
            picture["parts"][0]["capabilities"][0],
            serde_json::json!({"capability": "camera", "features": ["snapshot"]})
        );
    }
}
