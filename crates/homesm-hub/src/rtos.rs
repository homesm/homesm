//! The light ring and the buzzer, through the hub's own ESPHome firmware.
//!
//! On an SMHUB the second core owns the ring (SPI0) and the buzzer (PWM3)
//! from the start, and runs ESPHome; `smhub-broker` passes ESPHome's native
//! API to Linux on port 6053. The module is one more client of it, beside
//! the hub's own software and Home Assistant: it keeps a session open on
//! `127.0.0.1:6053`, encrypted with the hub's key, while the ring or the
//! buzzer is turned on. The ring is the firmware's light `AmbiLight`; its
//! state is pushed, so a command is confirmed by what the firmware reports.
//! The buzzer is the firmware's action `play_rtttl` (one text, a melody);
//! the firmware does not report sounds, so a sound is `sent`.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use homesm_base::{Cause, Color, Data};
use homesm_esphome::checks;
use homesm_esphome::conn::{self, Conn, Session};
use homesm_esphome::proto::{self, EntityKind, LightCommand, State, StateValue, id};
use homesm_modkit::{Notifier, Reply};
use homesm_protocol::{
    Availability, CommandParams, Device, Identifier, Limits, OpState, Operation, Part, PartCapability,
    Reading, RpcError, code,
};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::Note;
use crate::tones::{self, Tone};

/// Where the hub's ESPHome firmware answers (`--esphome` names another).
pub const DEFAULT_ADDR: &str = "127.0.0.1:6053";
/// The API key every build of the hub's ESPHome firmware ships with,
/// published with its configuration (`smlight-smhub/rtos-config`). A hub
/// whose key was changed on its ESPHome page needs that key instead.
pub const FACTORY_KEY: [u8; 32] = *b"TestingTRNGEncryptionKey12345678";
/// The firmware's light and its action for melodies.
const LIGHT_NAME: &str = "AmbiLight";
const SERVICE: &str = "play_rtttl";
const SERVICE_ARG: &str = "song_str";
pub const LIGHT_DEVICE: &str = "light_ring";
pub const RING: &str = "ring";
pub const BUZZER_DEVICE: &str = "buzzer";
pub const BUZZER: &str = "buzzer";
/// Starting a session, at most; in the set-up flow less, so that its step is
/// answered within the protocol's 5 s.
const ESTABLISH: Duration = Duration::from_secs(10);
pub const PROBE: Duration = Duration::from_millis(4500);
/// A ping after this long without a message, and how long its answer may take.
const PING_AFTER: Duration = Duration::from_secs(60);
const PONG_WITHIN: Duration = Duration::from_secs(15);
/// Pauses before connecting again, growing with each failure.
const BACKOFF_S: [u64; 6] = [1, 2, 5, 10, 30, 60];
/// Commands queued for the task, and waiting for the ring's answer, at most.
pub const QUEUE: usize = 16;
const MAX_PENDING: usize = 16;
/// The longest a repeating tone sounds when started without a duration.
const LONGEST_SOUND: Duration = Duration::from_secs(30 * 60);

/// Which of the two the person turned on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wanted {
    pub light: bool,
    pub buzzer: bool,
}

/// What the module asks of the task.
pub enum ToRtos {
    Command {
        params: Box<CommandParams>,
        reply: Reply<()>,
    },
}

/// What the task tells the module.
#[derive(Debug, Clone, PartialEq)]
pub enum FromRtos {
    /// `None` when everything turned on can be used; otherwise why not.
    Status(Option<String>),
    /// The ring's effects as the firmware lists them now: kept, so that the
    /// ring is described the same while the firmware does not answer.
    Effects(Vec<String>),
}

/// What the firmware has.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    /// The light's key and its effects, by the firmware's names (without "None").
    pub light: Option<(u32, Vec<String>)>,
    pub service: Option<u32>,
}

pub fn find(s: &Session) -> Found {
    let lights: Vec<_> = s
        .entities
        .iter()
        .filter(|e| e.kind == EntityKind::Light)
        .collect();
    let light = lights
        .iter()
        .find(|e| e.name == LIGHT_NAME)
        .or_else(|| lights.first())
        .map(|e| {
            (
                e.key,
                e.effects.iter().filter(|x| *x != "None").cloned().collect(),
            )
        });
    let service = s
        .services
        .iter()
        .find(|x| x.name == SERVICE && x.takes_texts(&[SERVICE_ARG]))
        .map(|x| x.key);
    Found { light, service }
}

/// How an effect is shown: the firmware calls four of them "Rainbow
/// Effect" and the like.
pub fn effect_title(firmware: &str) -> String {
    firmware.strip_suffix(" Effect").unwrap_or(firmware).to_owned()
}

/// Opens a session: encrypted with `key`, or plain for a firmware without
/// encryption.
async fn open(addr: &str, key: [u8; 32], within: Duration) -> Result<Session, conn::Error> {
    match conn::establish(addr.to_owned(), Some(key), String::new(), within).await {
        Err(conn::Error::NotEncrypted) => conn::establish(addr.to_owned(), None, String::new(), within).await,
        r => r,
    }
}

/// Why the firmware cannot be used, in words for a person.
pub fn words(addr: &str, e: &conn::Error) -> String {
    match e {
        conn::Error::WrongKey | conn::Error::Handshake(_) => format!(
            "the hub's ESPHome firmware refused the key; give the key shown on the hub's ESPHome page ({e})"
        ),
        conn::Error::Unreachable(_) | conn::Error::Closed | conn::Error::TimedOut => format!(
            "the hub's ESPHome firmware does not answer at {addr} ({e}); it runs on the hub's second core, and smhub-broker passes it on"
        ),
        other => format!("the hub's ESPHome firmware at {addr} cannot be used: {other}"),
    }
}

/// What a missing piece of the firmware means, or `None` when what is
/// wanted is there.
pub fn missing(found: &Found, wanted: Wanted) -> Option<String> {
    let mut gone = Vec::new();
    if wanted.light && found.light.is_none() {
        gone.push("no light ring (the light AmbiLight)");
    }
    if wanted.buzzer && found.service.is_none() {
        gone.push("no buzzer (the action play_rtttl)");
    }
    (!gone.is_empty()).then(|| format!("the hub's ESPHome firmware has {}", gone.join(" and ")))
}

/// Tries the firmware once, for the set-up flow.
pub async fn probe(addr: &str, key: [u8; 32]) -> Result<Found, String> {
    match open(addr, key, PROBE).await {
        Ok(s) => {
            let f = find(&s);
            s.conn.close().await;
            Ok(f)
        }
        Err(e) => Err(words(addr, &e)),
    }
}

pub fn light_device(effects: &[String], online: bool) -> Device {
    let mut caps = vec![
        PartCapability::new("onoff"),
        PartCapability::new("level").with_features(&["transition"]),
        PartCapability::new("color"),
    ];
    if !effects.is_empty() {
        caps.push(PartCapability::new("light_effect").with_limit(
            "effect",
            Limits::new().options(effects.iter().map(|e| effect_title(e)).collect::<Vec<_>>()),
        ));
    }
    hub_device(
        LIGHT_DEVICE,
        "SMHUB light ring",
        "light",
        "Hub light ring",
        online,
        RING,
        "Light ring",
        caps,
    )
}

pub fn buzzer_device(online: bool) -> Device {
    let caps = vec![
        PartCapability::new("siren")
            .with_features(&["tones"])
            .with_values(&["tone"])
            .with_limit("tone", Limits::new().options(tones::ids())),
    ];
    hub_device(
        BUZZER_DEVICE,
        "SMHUB buzzer",
        "siren",
        "Hub buzzer",
        online,
        BUZZER,
        "Buzzer",
        caps,
    )
}

/// One of the hub's own pieces of hardware as a device of one or more parts.
#[allow(clippy::too_many_arguments)]
pub fn hub_device(
    id: &str,
    model: &str,
    kind: &str,
    name: &str,
    online: bool,
    part: &str,
    label: &str,
    caps: Vec<PartCapability>,
) -> Device {
    Device::new(
        id,
        vec![Identifier::new("vendor", format!("hub:{id}"))],
        if online {
            Availability::Online
        } else {
            Availability::Offline
        },
        vec![Part::new(part, caps).label(label)],
    )
    .maker("SMLIGHT")
    .model(model)
    .kind(kind)
    .suggested_name(name)
}

/// What the ring showed last.
#[derive(Debug, Clone, PartialEq)]
struct View {
    on: bool,
    /// 0 to 100.
    level: f64,
    rgb: Option<(u8, u8, u8)>,
    /// As shown (`effect_title`); `None` without one.
    effect: Option<String>,
}

impl View {
    fn of(l: &proto::LightState) -> View {
        let max = l.red.max(l.green).max(l.blue);
        let c = |x: f32| ((x / max).clamp(0.0, 1.0) * 255.0).round() as u8;
        View {
            on: l.on,
            level: (f64::from(l.brightness) * 100.0).round(),
            rgb: (max > 0.0 && max.is_finite()).then(|| (c(l.red), c(l.green), c(l.blue))),
            effect: match l.effect.as_str() {
                "" | "None" => None,
                e => Some(effect_title(e)),
            },
        }
    }

    fn readings(&self) -> Vec<(&'static str, &'static str, Data)> {
        let mut out = vec![
            ("onoff", "on", Data::Bool(self.on)),
            ("level", "level", Data::Number(self.level)),
        ];
        if let Some((r, g, b)) = self.rgb {
            out.push(("color", "color", Data::Color(Color::rgb(r, g, b))));
        }
        out.push((
            "light_effect",
            "effect",
            self.effect.clone().map(Data::Text).unwrap_or(Data::Null),
        ));
        out
    }

    /// Whether this shows what was asked: a level within 1 %, each colour
    /// channel within 3 of 255, everything else exactly.
    fn shows(&self, want: &[(&'static str, Data)]) -> bool {
        want.iter().all(|(what, d)| match (*what, d) {
            ("on", Data::Bool(b)) => self.on == *b,
            ("level", Data::Number(n)) => (self.level - n).abs() <= 1.0,
            ("color", Data::Color(c)) => match (c.to_rgb(), self.rgb) {
                (Some(w), Some(g)) => [(w.0, g.0), (w.1, g.1), (w.2, g.2)]
                    .iter()
                    .all(|(a, b)| a.abs_diff(*b) <= 3),
                _ => false,
            },
            ("effect", Data::Text(t)) => self.effect.as_deref() == Some(t.as_str()),
            ("effect", Data::Null) => self.effect.is_none(),
            _ => false,
        })
    }

    fn words(&self) -> String {
        if !self.on {
            return "off".into();
        }
        let mut w = format!("on, brightness {} %", self.level);
        if let Some((r, g, b)) = self.rgb {
            w.push_str(&format!(", colour #{r:02x}{g:02x}{b:02x}"));
        }
        if let Some(e) = &self.effect {
            w.push_str(&format!(", effect {e}"));
        }
        w
    }
}

struct Pending {
    op: String,
    cause: Cause,
    want: Vec<(&'static str, Data)>,
    deadline: Instant,
}

/// A tone being sounded: when it goes out (again), and when it ends. The
/// firmware's player refuses a melody while it plays one ("Already
/// playing") and has no stop, so a melody goes out only once the one before
/// has ended, and none is cut short.
struct Sound {
    tone: &'static Tone,
    length: Duration,
    next: Option<Instant>,
    end: Instant,
    /// The command's operation, reported `sent` when its first melody goes out.
    op: Option<String>,
}

/// How long the firmware takes to play a melody of this length: its player
/// moves to the next note in its own loop, a little after each note's time.
fn playing_time(length: Duration) -> Duration {
    length * 115 / 100 + Duration::from_millis(150)
}

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

pub struct Rtos {
    notifier: Notifier,
    addr: String,
    key: [u8; 32],
    wanted: Wanted,
    /// The firmware's effect names; shown without " Effect".
    effects: Vec<String>,
    found: Found,
    view: Option<View>,
    pending: VecDeque<Pending>,
    sound: Option<Sound>,
    /// The last melody this module sent plays until then.
    playing_until: Instant,
    failures: usize,
    online: bool,
    out: mpsc::Sender<Note>,
    status: Option<Option<String>>,
}

async fn read_opt(c: &mut Option<Conn>) -> Result<(u32, Vec<u8>), conn::Error> {
    match c {
        Some(c) => c.read().await,
        None => std::future::pending().await,
    }
}

async fn sleep_opt(at: Option<Instant>) {
    match at {
        Some(t) => tokio::time::sleep_until(t).await,
        None => std::future::pending().await,
    }
}

async fn opt<T>(f: &mut Option<BoxFuture<T>>) -> T {
    match f {
        Some(f) => f.await,
        None => std::future::pending().await,
    }
}

impl Rtos {
    pub fn new(
        notifier: Notifier,
        addr: String,
        key: [u8; 32],
        wanted: Wanted,
        effects: Vec<String>,
        out: mpsc::Sender<Note>,
    ) -> Rtos {
        Rtos {
            notifier,
            addr,
            key,
            wanted,
            effects,
            found: Found {
                light: None,
                service: None,
            },
            view: None,
            pending: VecDeque::new(),
            sound: None,
            playing_until: Instant::now(),
            failures: 0,
            online: false,
            out,
            status: None,
        }
    }

    fn announce(&self) {
        if self.wanted.light {
            self.notifier.device(light_device(
                &self.effects,
                self.online && self.found.light.is_some(),
            ));
        }
        if self.wanted.buzzer {
            self.notifier
                .device(buzzer_device(self.online && self.found.service.is_some()));
        }
    }

    async fn status(&mut self, s: Option<String>) {
        if self.status.as_ref() != Some(&s) {
            if let Some(why) = &s {
                tracing::warn!("light ring and buzzer: {why}");
            }
            self.status = Some(s.clone());
            let _ = self.out.send(Note::Rtos(FromRtos::Status(s))).await;
        }
    }

    fn connect(&self) -> BoxFuture<Result<Session, conn::Error>> {
        let (addr, key) = (self.addr.clone(), self.key);
        Box::pin(async move { open(&addr, key, ESTABLISH).await })
    }

    /// Serves the ring and the buzzer until the module stops the task.
    pub async fn run(mut self, mut rx: mpsc::Receiver<ToRtos>) {
        self.announce();
        if self.wanted.buzzer {
            self.buzzer_readings(false, None);
        }
        let mut c: Option<Conn> = None;
        let mut connecting = Some(self.connect());
        let mut retry_at: Option<Instant> = None;
        let mut ping_at: Option<Instant> = None;
        let mut pong_by: Option<Instant> = None;
        loop {
            let expire_at = self.pending.iter().map(|p| p.deadline).min();
            let sound_at = self
                .sound
                .as_ref()
                .map(|s| s.next.map_or(s.end, |n| n.min(s.end)));
            let mut broke: Option<String> = None;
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
                            Err(why) => broke = Some(why),
                        },
                        Err(e) => broke = Some(words(&self.addr, &e)),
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
                        Err(e) => Err(words(&self.addr, &e)),
                    };
                    if let Err(why) = outcome {
                        broke = Some(why);
                    }
                }
                _ = sleep_opt(ping_at), if c.is_some() => {
                    ping_at = None;
                    pong_by = Some(Instant::now() + PONG_WITHIN);
                    if let Some(conn) = c.as_mut()
                        && conn.send(&[(id::PING_REQUEST, &[])]).await.is_err()
                    {
                        broke = Some("the connection to the hub's ESPHome firmware broke".into());
                    }
                }
                _ = sleep_opt(pong_by), if c.is_some() => {
                    broke = Some("the hub's ESPHome firmware did not answer a ping".into());
                }
                _ = sleep_opt(expire_at) => self.expire(),
                _ = sleep_opt(sound_at) => {
                    if let Err(why) = self.sound_due(&mut c).await {
                        broke = Some(why);
                    }
                }
                m = rx.recv() => match m {
                    Some(ToRtos::Command { params, reply }) => {
                        if let Err(why) = self.command(*params, reply, &mut c).await {
                            broke = Some(why);
                        }
                    }
                    None => break,
                },
            }
            if let Some(why) = broke {
                if let Some(old) = c.take() {
                    old.close().await;
                }
                ping_at = None;
                pong_by = None;
                retry_at = Some(self.failed(why).await);
            }
        }
        if let Some(old) = c.take() {
            old.close().await;
        }
    }

    /// A session started: what the firmware has, then its states.
    async fn connected(&mut self, s: Session) -> Result<Conn, String> {
        let found = find(&s);
        let mut conn = s.conn;
        if let Some((_, effects)) = &found.light
            && *effects != self.effects
        {
            self.effects = effects.clone();
            let _ = self
                .out
                .send(Note::Rtos(FromRtos::Effects(effects.clone())))
                .await;
        }
        self.found = found;
        self.online = true;
        self.announce();
        tracing::info!(
            "the hub's ESPHome firmware at {}: light ring {}, buzzer {}",
            self.addr,
            if self.found.light.is_some() {
                "found"
            } else {
                "missing"
            },
            if self.found.service.is_some() {
                "found"
            } else {
                "missing"
            },
        );
        conn.send(&[(id::SUBSCRIBE_STATES_REQUEST, &[])])
            .await
            .map_err(|e| words(&self.addr, &e))?;
        let missing = missing(&self.found, self.wanted);
        self.status(missing).await;
        Ok(conn)
    }

    /// The session ended: everything waiting fails, and the next try waits.
    async fn failed(&mut self, why: String) -> Instant {
        for p in self.pending.drain(..) {
            self.notifier.operation(
                Operation::new(&p.op, OpState::Failed)
                    .error(format!("the session ended before the ring answered: {why}")),
            );
        }
        if self.drop_sound("the session with the hub's ESPHome firmware ended") {
            self.buzzer_readings(false, None);
        }
        if self.online {
            self.online = false;
            self.announce();
        }
        self.view = None;
        self.status(Some(why)).await;
        let pause = BACKOFF_S[self.failures.min(BACKOFF_S.len() - 1)];
        self.failures += 1;
        Instant::now() + Duration::from_secs(pause)
    }

    async fn message(&mut self, t: u32, data: &[u8], c: &mut Option<Conn>) -> Result<(), String> {
        let answer: Option<(u32, Vec<u8>)> = match t {
            id::PING_REQUEST => Some((id::PING_RESPONSE, Vec::new())),
            id::DISCONNECT_REQUEST => {
                if let Some(conn) = c.as_mut() {
                    let _ = conn.send(&[(id::DISCONNECT_RESPONSE, &[])]).await;
                }
                return Err("the hub's ESPHome firmware ended the session (it restarts)".into());
            }
            id::GET_TIME_REQUEST => {
                let now = (homesm_base::time::now_ms() / 1000).clamp(0, i64::from(u32::MAX)) as u32;
                Some((id::GET_TIME_RESPONSE, proto::get_time_response(now)))
            }
            _ => {
                if let Ok(Some(State {
                    key,
                    value: StateValue::Light(l),
                    ..
                })) = State::decode(t, data)
                    && self.found.light.as_ref().is_some_and(|(k, _)| *k == key)
                {
                    self.light_state(View::of(&l));
                }
                None
            }
        };
        if let (Some((t, msg)), Some(conn)) = (answer, c.as_mut()) {
            conn.send(&[(t, &msg)]).await.map_err(|e| words(&self.addr, &e))?;
        }
        Ok(())
    }

    /// The ring reported: its readings, and the commands it now shows.
    fn light_state(&mut self, v: View) {
        if !self.wanted.light {
            return;
        }
        let at = homesm_base::time::now_ms();
        let done: Vec<Pending> = {
            let (shown, waiting): (Vec<Pending>, Vec<Pending>) =
                self.pending.drain(..).partition(|p| v.shows(&p.want));
            self.pending = waiting.into();
            shown
        };
        let cause = done.first().map(|p| p.cause.clone());
        for (capability, value, data) in v.readings() {
            self.notifier.reading(
                Reading::new(LIGHT_DEVICE, RING, capability, value, data)
                    .at(at)
                    .cause(cause.clone()),
            );
        }
        for p in done {
            self.notifier.operation(
                Operation::new(&p.op, OpState::Confirmed)
                    .evidence(format!("The light ring reported {}.", v.words())),
            );
        }
        self.view = Some(v);
    }

    fn expire(&mut self) {
        let now = Instant::now();
        let (late, waiting): (Vec<Pending>, Vec<Pending>) =
            self.pending.drain(..).partition(|p| p.deadline <= now);
        self.pending = waiting.into();
        for p in late {
            self.notifier.operation(
                Operation::new(&p.op, OpState::Unknown)
                    .evidence("The light ring did not report the change before the deadline."),
            );
        }
    }

    fn buzzer_readings(&self, active: bool, tone: Option<&str>) {
        self.notifier
            .value(BUZZER_DEVICE, BUZZER, "siren", "active", Data::Bool(active));
        if let Some(t) = tone {
            self.notifier
                .value(BUZZER_DEVICE, BUZZER, "siren", "tone", Data::Text(t.into()));
        }
    }

    /// Ends the tone being sounded, if any; a command whose melody has not
    /// gone out yet fails with `why`. Whether there was one.
    fn drop_sound(&mut self, why: &str) -> bool {
        let Some(s) = self.sound.take() else {
            return false;
        };
        if let Some(op) = s.op {
            self.notifier
                .operation(Operation::new(&op, OpState::Failed).error(why));
        }
        true
    }

    async fn play(&self, c: &mut Option<Conn>, melody: &str) -> Result<(), String> {
        let (Some(conn), Some(key)) = (c.as_mut(), self.found.service) else {
            return Ok(());
        };
        let msg = proto::execute_service(key, &[melody]);
        conn.send(&[(id::EXECUTE_SERVICE, &msg)])
            .await
            .map_err(|e| words(&self.addr, &e))
    }

    /// A tone goes out (again), or its time is over.
    async fn sound_due(&mut self, c: &mut Option<Conn>) -> Result<(), String> {
        let now = Instant::now();
        let Some(s) = self.sound.as_mut() else {
            return Ok(());
        };
        if s.next.is_some_and(|n| now >= n) {
            let (melody, title, op) = (s.tone.rtttl, s.tone.title, s.op.take());
            let until = now + playing_time(s.length);
            s.next = (until < s.end).then_some(until);
            s.end = s.end.max(until);
            self.playing_until = until;
            self.play(c, melody).await?;
            if let Some(op) = op {
                self.notifier
                    .operation(Operation::new(&op, OpState::Sent).evidence(format!(
                        "The hub's ESPHome firmware was asked to sound {title}; it does not report sounds."
                    )));
            }
        } else if now >= s.end {
            self.sound = None;
            self.buzzer_readings(false, None);
        }
        Ok(())
    }

    /// Checks a command at once and answers; then sends it.
    async fn command(
        &mut self,
        p: CommandParams,
        reply: Reply<()>,
        c: &mut Option<Conn>,
    ) -> Result<(), String> {
        let parts = match p.device.as_str() {
            LIGHT_DEVICE if self.wanted.light => light_device(&self.effects, true).parts,
            BUZZER_DEVICE if self.wanted.buzzer => buzzer_device(true).parts,
            _ => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNKNOWN_DEVICE,
                    format!("no device {}", p.device),
                )));
                return Ok(());
            }
        };
        if let Err(e) = checks::check(&parts, &p) {
            let _ = reply.send(Err(e));
            return Ok(());
        }
        if p.deadline_ms == 0 {
            let _ = reply.send(Err(RpcError::new(
                code::DEADLINE_PASSED,
                "the command's deadline has passed",
            )));
            return Ok(());
        }
        let usable = c.is_some()
            && if p.device == LIGHT_DEVICE {
                self.found.light.is_some()
            } else {
                self.found.service.is_some()
            };
        if !usable {
            let why = self
                .status
                .clone()
                .flatten()
                .unwrap_or_else(|| "the hub's ESPHome firmware is not connected yet".into());
            let _ = reply.send(Err(RpcError::new(code::NOT_READY, why)));
            return Ok(());
        }
        if p.device == LIGHT_DEVICE {
            self.light_command(p, reply, c).await
        } else {
            self.buzzer_command(p, reply, c).await
        }
    }

    async fn light_command(
        &mut self,
        p: CommandParams,
        reply: Reply<()>,
        c: &mut Option<Conn>,
    ) -> Result<(), String> {
        let Some((key, _)) = self.found.light.clone() else {
            return Ok(());
        };
        let mut cmd = LightCommand {
            key,
            ..Default::default()
        };
        let mut want: Vec<(&'static str, Data)> = Vec::new();
        let transition = match p.args.get("transition") {
            Some(Data::Text(t)) => homesm_base::time::parse_duration(t).map(|ms| ms.clamp(0, 600_000) as u32),
            _ => None,
        };
        match (p.capability.as_str(), p.command.as_str()) {
            ("onoff", "turn_on") => cmd.state = Some(true),
            ("onoff", "turn_off") => cmd.state = Some(false),
            ("onoff", _) => cmd.state = Some(!self.view.as_ref().is_some_and(|v| v.on)),
            ("level", _) => {
                let level = p.args.get("level").and_then(Data::as_f64).unwrap_or(100.0);
                cmd.state = Some(true);
                // ESPHome turns a light off at brightness 0.
                cmd.brightness = Some((level.max(1.0) / 100.0) as f32);
                cmd.transition_ms = transition;
                want.push(("level", Data::Number(level.max(1.0).round())));
            }
            ("color", _) => {
                let rgb = match p.args.get("color") {
                    Some(Data::Color(col)) => col.to_rgb(),
                    _ => None,
                };
                let Some((r, g, b)) = rgb.filter(|(r, g, b)| (*r, *g, *b) != (0, 0, 0)) else {
                    let _ = reply.send(Err(RpcError::new(
                        code::INVALID_ARGUMENTS,
                        "black is no colour for the ring; turn it off instead",
                    )));
                    return Ok(());
                };
                let max = f32::from(r.max(g).max(b));
                cmd.state = Some(true);
                cmd.rgb = Some((f32::from(r) / max, f32::from(g) / max, f32::from(b) / max));
                cmd.color_brightness = Some(1.0);
                cmd.transition_ms = transition;
                let full = |x: u8| ((f32::from(x) / max) * 255.0).round() as u8;
                want.push(("color", Data::Color(Color::rgb(full(r), full(g), full(b)))));
            }
            ("light_effect", "set_effect") => {
                let shown = match p.args.get("effect") {
                    Some(Data::Text(t)) => t.clone(),
                    _ => String::new(),
                };
                let Some(firmware) = self.effects.iter().find(|e| effect_title(e) == shown) else {
                    let _ = reply.send(Err(RpcError::new(
                        code::INVALID_ARGUMENTS,
                        format!("the ring has no effect {shown}"),
                    )));
                    return Ok(());
                };
                cmd.state = Some(true);
                cmd.effect = Some(firmware.clone());
                want.push(("effect", Data::Text(shown)));
            }
            _ => {
                cmd.effect = Some("None".into());
                want.push(("effect", Data::Null));
            }
        }
        if let Some(s) = cmd.state {
            want.insert(0, ("on", Data::Bool(s)));
        }
        if self.pending.len() >= MAX_PENDING {
            let _ = reply.send(Err(RpcError::new(
                code::BUSY,
                "the ring has too many commands waiting; try again",
            )));
            return Ok(());
        }
        let _ = reply.send(Ok(()));
        if let Some(v) = &self.view
            && v.shows(&want)
        {
            self.notifier.operation(
                Operation::new(&p.op, OpState::Confirmed)
                    .evidence(format!("The light ring already reported {}.", v.words())),
            );
            return Ok(());
        }
        let msg = cmd.encode();
        if let Some(conn) = c.as_mut() {
            conn.send(&[(id::LIGHT_COMMAND, &msg)])
                .await
                .map_err(|e| words(&self.addr, &e))?;
        }
        self.pending.push_back(Pending {
            op: p.op,
            cause: p.cause,
            want,
            deadline: Instant::now() + Duration::from_millis(p.deadline_ms.min(600_000)),
        });
        Ok(())
    }

    async fn buzzer_command(
        &mut self,
        p: CommandParams,
        reply: Reply<()>,
        c: &mut Option<Conn>,
    ) -> Result<(), String> {
        let _ = reply.send(Ok(()));
        let now = Instant::now();
        if p.command == "stop" {
            let was = self.sound.as_ref().map(|s| s.tone.title);
            self.drop_sound("it was stopped before it went out");
            self.buzzer_readings(false, None);
            let left = self.playing_until.saturating_duration_since(now);
            let evidence = match was {
                Some(t) if left > Duration::ZERO => format!(
                    "{} sounds no more; the hub's ESPHome firmware plays the melody it started to its end, within {:.1} s, since it cannot stop one.",
                    t,
                    left.as_secs_f64()
                ),
                Some(t) => format!("{t} sounds no more."),
                None => "The buzzer was not sounding a tone of the hub's.".into(),
            };
            self.notifier
                .operation(Operation::new(&p.op, OpState::Sent).evidence(evidence));
            return Ok(());
        }
        let tone = match p.args.get("tone") {
            Some(Data::Text(t)) => tones::get(t),
            _ => tones::get(tones::DEFAULT),
        };
        let Some(tone) = tone else {
            return Ok(()); // checked against the part's options before
        };
        let length = tones::length(tone.rtttl).unwrap_or(Duration::from_secs(1));
        let duration = match p.args.get("duration") {
            Some(Data::Text(d)) => {
                homesm_base::time::parse_duration(d).map(|ms| Duration::from_millis(ms.max(0) as u64))
            }
            _ => None,
        };
        // A melody of the module's that still plays is let finish first.
        let first = now.max(self.playing_until);
        let end = first
            + match (duration, tone.repeats) {
                (Some(d), _) => d.min(LONGEST_SOUND),
                (None, true) => LONGEST_SOUND,
                (None, false) => Duration::ZERO,
            };
        self.drop_sound("another tone was asked for before it went out");
        self.sound = Some(Sound {
            tone,
            length,
            next: Some(first),
            end,
            op: Some(p.op),
        });
        self.buzzer_readings(true, Some(tone.id));
        if first <= now {
            self.sound_due(c).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn state(on: bool, brightness: f32, rgb: (f32, f32, f32), effect: &str) -> proto::LightState {
        proto::LightState {
            on,
            brightness,
            color_brightness: 1.0,
            red: rgb.0,
            green: rgb.1,
            blue: rgb.2,
            color_temperature: 0.0,
            effect: effect.into(),
        }
    }

    #[test]
    fn the_rings_state_in_the_catalogues_terms() {
        let v = View::of(&state(true, 0.3, (1.0, 0.5, 0.0), "Rainbow Effect"));
        assert_eq!(v.level, 30.0);
        assert_eq!(v.rgb, Some((255, 128, 0)));
        assert_eq!(v.effect.as_deref(), Some("Rainbow"));
        assert!(v.shows(&[("on", Data::Bool(true)), ("level", Data::Number(31.0))]));
        assert!(!v.shows(&[("level", Data::Number(32.0))]));
        assert!(v.shows(&[("color", Data::Color(Color::rgb(254, 126, 2)))]));
        assert!(!v.shows(&[("color", Data::Color(Color::rgb(255, 0, 0)))]));
        assert!(v.shows(&[("effect", Data::Text("Rainbow".into()))]));
        assert!(!v.shows(&[("effect", Data::Null)]));
        assert_eq!(v.words(), "on, brightness 30 %, colour #ff8000, effect Rainbow");
        let off = View::of(&state(false, 0.0, (0.0, 0.0, 0.0), "None"));
        assert_eq!(off.rgb, None);
        assert!(off.shows(&[("effect", Data::Null), ("on", Data::Bool(false))]));
        assert_eq!(off.words(), "off");
        let r = off.readings();
        assert!(r.contains(&("light_effect", "effect", Data::Null)));
        assert!(!r.iter().any(|(c, _, _)| *c == "color"));
    }

    #[test]
    fn devices() {
        let effects = vec!["Pulse".to_owned(), "Rainbow Effect".to_owned()];
        let d = light_device(&effects, true);
        assert_eq!(d.kind.as_deref(), Some("light"));
        let fx = d.parts[0]
            .capabilities
            .iter()
            .find(|c| c.capability == "light_effect")
            .unwrap();
        assert_eq!(
            fx.limits["effect"].options.as_deref(),
            Some(&["Pulse".to_owned(), "Rainbow".to_owned()][..])
        );
        assert!(
            !light_device(&[], false).parts[0]
                .capabilities
                .iter()
                .any(|c| c.capability == "light_effect")
        );
        let b = buzzer_device(false);
        assert_eq!(b.availability, Availability::Offline);
        assert_eq!(b.parts[0].capabilities[0].features, ["tones"]);
    }

    #[test]
    fn what_is_missing_is_said() {
        let none = Found {
            light: None,
            service: None,
        };
        let both = Wanted {
            light: true,
            buzzer: true,
        };
        assert_eq!(
            missing(&none, both).unwrap(),
            "the hub's ESPHome firmware has no light ring (the light AmbiLight) and no buzzer (the action play_rtttl)"
        );
        assert_eq!(
            missing(
                &none,
                Wanted {
                    light: false,
                    buzzer: false
                }
            ),
            None
        );
        assert!(words("127.0.0.1:6053", &conn::Error::WrongKey).contains("refused the key"));
    }
}
