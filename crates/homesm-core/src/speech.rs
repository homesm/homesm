//! Saying a text on the home's speakers (rules.md, "Say on a speaker";
//! module-protocol.md, "Speech clips").
//!
//! A rule's `say` step asks the core, through the engine's
//! [`Output::Say`](homesm_rules::Output), to say a text. The core carries it
//! out on the one command path, with the rule's home's rights:
//!
//! 1. `speech.speak` on the voice part makes the clip. Its result `clip` is
//!    the clip's address on this machine (`http://127.0.0.1:<port>/…`),
//!    where its module serves it; `duration` how long it plays.
//! 2. The core gives the clip an address of its own on the home network,
//!    `http://<this machine>:<port>/clips/<token>.mp3` on its own listener,
//!    the token 32 random characters (160 bits), for [`CLIP_FOR`]. A speaker
//!    that fetches it is answered from the module's address, passed through
//!    as it is read (a `Range` too), so the core holds no clip; only
//!    addresses of the home network are answered.
//! 3. Each player, at once: its volume set when the step gives one, then
//!    `media_playback.play_url` with that address; then the core waits for
//!    the player to leave `playing` (at most the clip's length and
//!    [`END_GRACE`]), and puts the volume back unless someone changed it
//!    meanwhile. What played before is not resumed. Sayings on one player
//!    take turns.
//!
//! The engine hears of the clip's outcome at once and of each player's once
//! it has played the clip and its volume is back, each with evidence in
//! plain words, so the step's trace says what happened.

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use homesm_base::time::now_ms;
use homesm_base::{Cause, Data};
use http_body_util::Empty;
use hyper_util::rt::TokioIo;
use serde_json::{Map, Value as Json, json};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, broadcast, oneshot};
use tokio::time::Instant;

use crate::commands::{self, Who};
use crate::core::{Core, lock};
use crate::events::{Event, Topic};
use crate::ops::Op;

/// How long a clip's address on the home network answers.
pub const CLIP_FOR: Duration = Duration::from_secs(10 * 60);
/// Addresses of clips kept at once; the oldest goes for a new one.
pub const MAX_CLIPS: usize = 32;
/// Sayings carried out at once; one more fails at once.
pub const MAX_SAYINGS: usize = 16;
/// Speakers fetching clips at once; one more is answered 503.
pub const MAX_FETCHES: usize = 4;
/// The time one speaker's fetch may take through the core.
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(60);
/// How long the voice has to make the clip.
pub const SPEAK_DEADLINE_MS: u64 = 30_000;
/// How long a player has to take a volume or the clip's address.
pub const PLAYER_DEADLINE_MS: u64 = 15_000;
/// How long a saying waits for the one before it on the same player.
pub const TURN_WAIT: Duration = Duration::from_secs(60);
/// A player that has not reported `playing` this long after it took the
/// clip is not waited for beyond the clip's length.
pub const PLAYING_WITHIN: Duration = Duration::from_secs(10);
/// Waited beyond the clip's length for the player to leave `playing`.
pub const END_GRACE: Duration = Duration::from_secs(15);
/// The longest wait for a clip to end, whatever its length.
pub const MAX_PLAY: Duration = Duration::from_secs(180);
/// Commands whose end a saying waits for at once.
const MAX_WAITS: usize = 64;
/// Characters of a token, 5 bits each.
const TOKEN: usize = 32;

const SPEECH: &str = "speech";
const PLAYBACK: &str = "media_playback";
const VOLUME: &str = "volume";

/// A clip's address on the home network.
struct Clip {
    /// Where its module serves it, on this machine.
    local: String,
    until: i64,
}

/// What the core keeps for sayings.
pub struct Speech {
    clips: HashMap<String, Clip>,
    /// A turn per player, so that sayings on one player follow each other.
    turns: HashMap<(String, String), Arc<tokio::sync::Mutex<()>>>,
    sayings: usize,
    /// Commands whose end a saying waits for, by operation.
    waits: HashMap<String, oneshot::Sender<Op>>,
    fetches: Arc<Semaphore>,
}

impl Default for Speech {
    fn default() -> Self {
        Speech {
            clips: HashMap::new(),
            turns: HashMap::new(),
            sayings: 0,
            waits: HashMap::new(),
            fetches: Arc::new(Semaphore::new(MAX_FETCHES)),
        }
    }
}

/// What a rule's `say` step asks for.
#[derive(Debug, Clone)]
pub struct Saying {
    /// Who asks: a home's rules, or a person on the voice's page.
    pub who: Who,
    pub clip_op: String,
    pub voice: (String, String),
    pub text: String,
    pub voice_name: Option<String>,
    /// Each player: (the engine's op, device, part).
    pub players: Vec<(String, String, String)>,
    pub volume: Option<f64>,
    pub cause: Cause,
    /// For a run with a person behind it, the players whose commands go as
    /// that person, by the engine's op; every other player's go as `who`.
    pub play_as: BTreeMap<String, PlayAs>,
}

/// How the commands to one player go in a run with a person behind it
/// (`automation.rs` judges the person): with their own rights, which the
/// one command path checks as it checks their own commands, and the
/// evidence a player gets when that path refuses them (`not_allowed`).
#[derive(Debug, Clone)]
pub struct PlayAs {
    pub who: Who,
    pub refused: String,
}

/// What a player's operation is reported as when the one command path
/// refused its command to the person behind the run: left out, never sent.
pub const NOT_ALLOWED: &str = "not_allowed";

/// How one operation of a saying went, for the engine: (op, `confirmed`,
/// `sent`, `failed` or [`NOT_ALLOWED`], evidence).
pub type Report = Box<dyn Fn(&str, &str, &str) + Send + Sync>;

/// Carries out a saying beside the rule; `report` hears each operation's
/// outcome (op, `confirmed` or `failed`, evidence).
pub fn say(core: &Arc<Core>, s: Saying, report: Report) {
    let core = core.clone();
    tokio::spawn(async move {
        let busy = {
            let mut sp = lock(&core.speech);
            if sp.sayings >= MAX_SAYINGS {
                true
            } else {
                sp.sayings += 1;
                false
            }
        };
        if busy {
            let why = format!("{MAX_SAYINGS} sayings are under way already");
            report(&s.clip_op, "failed", &why);
            for (op, _, _) in &s.players {
                report(op, "failed", &why);
            }
            return;
        }
        carry_out(&core, &s, &report).await;
        lock(&core.speech).sayings -= 1;
    });
}

async fn carry_out(core: &Arc<Core>, s: &Saying, report: &Report) {
    let who = s.who.clone();
    let fail_all = |why: &str| {
        for (op, _, _) in &s.players {
            report(op, "failed", why);
        }
    };
    let mut args = Map::new();
    args.insert("text".into(), json!(s.text));
    if let Some(v) = &s.voice_name {
        args.insert("voice".into(), json!(v));
    }
    let (voice_dev, voice_part) = (&s.voice.0, &s.voice.1);
    let made = run(
        core,
        &who,
        voice_dev,
        voice_part,
        SPEECH,
        "speak",
        args,
        SPEAK_DEADLINE_MS,
        &s.cause,
    )
    .await;
    let (local, duration) = match made {
        Ok(op) if op.state == "confirmed" => match clip_of(&op) {
            Some(c) => {
                report(
                    &s.clip_op,
                    "confirmed",
                    op.evidence.as_deref().unwrap_or("The clip was made."),
                );
                c
            }
            None => {
                let why = "the voice gave no clip on this machine";
                report(&s.clip_op, "failed", why);
                return fail_all(&format!("no clip to play: {why}"));
            }
        },
        Ok(op) => {
            let why = op
                .error
                .or(op.evidence)
                .unwrap_or_else(|| format!("the clip was not made ({})", op.state));
            report(&s.clip_op, "failed", &why);
            return fail_all(&format!("no clip to play: {why}"));
        }
        Err(why) => {
            report(&s.clip_op, "failed", &why);
            return fail_all(&format!("no clip to play: {why}"));
        }
    };
    let url = match clip_address(core).map(|base| publish(core, &base, &local)) {
        Ok(u) => u,
        Err(why) => return fail_all(&why),
    };
    let who = &who;
    let all = s.players.iter().map(|(op, d, p)| {
        let url = url.clone();
        // A run with a person behind it: as that person, where it names them.
        let (who, refused) = match s.play_as.get(op) {
            Some(a) => (&a.who, Some(a.refused.as_str())),
            None => (who, None),
        };
        async move {
            let to = Player {
                device: d,
                part: p,
                refused,
            };
            let (state, evidence) = play_on(core, who, to, &url, duration, s.volume, &s.cause).await;
            report(op, state, &evidence);
        }
    });
    futures_util::future::join_all(all).await;
}

/// The clip's address on this machine and its length in seconds, from a
/// confirmed `speak`. Only an address on this machine is taken.
fn clip_of(op: &Op) -> Option<(String, Option<f64>)> {
    let r = op.result.as_ref()?;
    let clip = r.get("clip")?.as_str()?;
    local_target(clip)?;
    let duration = r
        .get("duration")
        .and_then(Data::as_f64)
        .filter(|d| d.is_finite() && *d >= 0.0);
    Some((clip.to_owned(), duration))
}

/// The port and path of a clip's address on this machine, as the module
/// protocol gives it (`http://127.0.0.1:<port>/s/<token>.mp3`): the only
/// kind a clip is fetched from, so that no other address of this machine
/// is passed on to the home network.
fn local_target(url: &str) -> Option<(u16, String)> {
    let rest = url.strip_prefix("http://127.0.0.1:")?;
    let (port, path) = rest.split_once('/')?;
    let port: u16 = port.parse().ok().filter(|p| *p != 0)?;
    let token = path.strip_prefix("s/")?.strip_suffix(".mp3")?;
    let ok = (1..=64).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_alphanumeric());
    ok.then(|| (port, format!("/{path}")))
}

/// Gives a clip an address of this core's on the home network.
fn publish(core: &Arc<Core>, base: &str, local: &str) -> String {
    let token = homesm_base::ids::random(TOKEN);
    let now = now_ms();
    let mut sp = lock(&core.speech);
    sp.clips.retain(|_, c| c.until > now);
    while sp.clips.len() >= MAX_CLIPS {
        let oldest = sp
            .clips
            .iter()
            .min_by_key(|(_, c)| c.until)
            .map(|(k, _)| k.clone());
        match oldest {
            Some(k) => {
                sp.clips.remove(&k);
            }
            None => break,
        }
    }
    sp.clips.insert(
        token.clone(),
        Clip {
            local: local.to_owned(),
            until: now + CLIP_FOR.as_millis() as i64,
        },
    );
    format!("{base}/clips/{token}.mp3")
}

/// `http://<address>:<port>` at which speakers on the home network reach
/// this core: the address it listens on, or, listening on every address,
/// the one of the interface the default route leaves through (else the
/// first interface's).
pub fn clip_address(core: &Core) -> Result<String, String> {
    address_for(&core.cfg.listen)
}

fn address_for(listen: &str) -> Result<String, String> {
    let listen: SocketAddr = listen
        .parse()
        .map_err(|_| format!("HomeSM's address {listen} cannot be read"))?;
    let port = listen.port();
    let ip = listen.ip();
    if ip.is_loopback() {
        return Err(format!(
            "HomeSM answers only on this machine ({listen}), so speakers cannot fetch the clip: start it with --listen 0.0.0.0:{port}"
        ));
    }
    let ip = if ip.is_unspecified() {
        own_address().ok_or(
            "this machine has no address on the home network that speakers could fetch the clip from",
        )?
    } else {
        ip
    };
    Ok(match ip {
        IpAddr::V4(v4) => format!("http://{v4}:{port}"),
        IpAddr::V6(v6) => format!("http://[{v6}]:{port}"),
    })
}

/// This machine's IPv4 address on the home network.
fn own_address() -> Option<IpAddr> {
    // "Connecting" a UDP socket sends nothing; the system picks the
    // interface of the default route (TEST-NET-1, RFC 5737).
    let routed = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
        .and_then(|s| {
            s.connect((Ipv4Addr::new(192, 0, 2, 1), 9))?;
            s.local_addr()
        })
        .ok()
        .map(|a| a.ip())
        .filter(|ip| !ip.is_unspecified() && !ip.is_loopback());
    routed.or_else(|| {
        crate::interfaces::read()
            .into_iter()
            .filter(|i| i.state == crate::interfaces::State::Connected)
            .flat_map(|i| i.addresses)
            .map(|(ip, _)| ip)
            .find(|ip| matches!(ip, IpAddr::V4(v4) if !v4.is_link_local() && !v4.is_loopback()))
    })
}

/// A player a saying plays on: its device and part, and, for a run with a
/// person behind it, the evidence when the one command path refuses that
/// person its clip.
struct Player<'a> {
    device: &'a str,
    part: &'a str,
    refused: Option<&'a str>,
}

/// One player says the clip: its volume, the clip, the wait for its end,
/// the volume back, each command as `who`. Answers the outcome and the
/// evidence: [`NOT_ALLOWED`] with the player's own evidence when the clip
/// was refused to the person behind the run, nothing sent.
async fn play_on(
    core: &Arc<Core>,
    who: &Who,
    to: Player<'_>,
    url: &str,
    duration: Option<f64>,
    volume: Option<f64>,
    cause: &Cause,
) -> (&'static str, String) {
    let Player {
        device,
        part,
        refused,
    } = to;
    // Sayings on one player take turns.
    let turn = {
        let mut sp = lock(&core.speech);
        sp.turns.retain(|_, t| Arc::strong_count(t) > 1);
        sp.turns
            .entry((device.to_owned(), part.to_owned()))
            .or_default()
            .clone()
    };
    let Ok(_turn) = tokio::time::timeout(TURN_WAIT, turn.lock_owned()).await else {
        return (
            "failed",
            format!(
                "another saying held {} for more than {} s",
                name_of(core, device),
                TURN_WAIT.as_secs()
            ),
        );
    };
    let mut notes: Vec<String> = Vec::new();
    // The volume first, and what it was.
    let has_volume = has(core, device, part, VOLUME);
    let before = number(core, device, part, VOLUME, "volume");
    let mut set_to = None;
    if let Some(v) = volume {
        if has_volume {
            match run(
                core,
                who,
                device,
                part,
                VOLUME,
                "set_volume",
                one("volume", json!(v)),
                PLAYER_DEADLINE_MS,
                cause,
            )
            .await
            {
                Ok(op) if matches!(op.state.as_str(), "confirmed" | "sent") => set_to = Some(v),
                Ok(op) => notes.push(format!(
                    "the volume was not set ({})",
                    op.error.or(op.evidence).unwrap_or(op.state)
                )),
                Err(e) => notes.push(format!("the volume was not set ({e})")),
            }
        } else {
            notes.push("it has no volume to set".into());
        }
    }
    // Changes of its state from before the clip is given, so that none is missed.
    let mut events = core.bus.subscribe();
    let played = run_coded(
        core,
        who,
        device,
        part,
        PLAYBACK,
        "play_url",
        one("url", json!(url)),
        PLAYER_DEADLINE_MS,
        cause,
    )
    .await;
    // Refused to the person behind the run: left out, never sent.
    if let (Err((code, _)), Some(why)) = (&played, refused)
        && crate::automation::refuses_person(code)
    {
        return (NOT_ALLOWED, why.to_owned());
    }
    let played = played.map_err(|(_, e)| e);
    let outcome = match played {
        Ok(op) if matches!(op.state.as_str(), "confirmed" | "sent") => {
            let state = if op.state == "confirmed" {
                "confirmed"
            } else {
                "sent"
            };
            let end = wait_for_end(core, &mut events, device, part, duration).await;
            notes.insert(0, end);
            Ok(state)
        }
        Ok(op) => Err(format!(
            "it did not play the clip: {}",
            op.error.or(op.evidence).unwrap_or(op.state)
        )),
        Err(e) => Err(format!("it did not play the clip: {e}")),
    };
    drop(events);
    // The volume back, unless someone changed it while it spoke.
    if let Some(v) = set_to {
        match before {
            None => notes.push(format!(
                "its volume before was not known, so it stays at {} %",
                round(v)
            )),
            Some(b) if (b - v).abs() < 0.5 => {}
            Some(b) => {
                let now = number(core, device, part, VOLUME, "volume");
                if now.is_some_and(|n| (n - v).abs() > 1.0) {
                    notes.push(format!(
                        "its volume was changed while it spoke, so it is left at {} %",
                        round(now.unwrap_or(v))
                    ));
                } else {
                    match run(
                        core,
                        who,
                        device,
                        part,
                        VOLUME,
                        "set_volume",
                        one("volume", json!(b)),
                        PLAYER_DEADLINE_MS,
                        cause,
                    )
                    .await
                    {
                        Ok(op) if matches!(op.state.as_str(), "confirmed" | "sent") => {
                            notes.push(format!("the volume is back at {} %", round(b)));
                        }
                        Ok(op) => notes.push(format!(
                            "the volume was not put back to {} % ({})",
                            round(b),
                            op.error.or(op.evidence).unwrap_or(op.state)
                        )),
                        Err(e) => notes.push(format!("the volume was not put back to {} % ({e})", round(b))),
                    }
                }
            }
        }
    }
    match outcome {
        Ok(state) => (state, capitalised(&notes.join("; "))),
        Err(why) => {
            notes.insert(0, why);
            ("failed", capitalised(&notes.join("; ")))
        }
    }
}

/// Waits until the player has played the clip: until it leaves `playing`,
/// at most the clip's length and [`END_GRACE`] (or [`MAX_PLAY`]); a player
/// that does not report `playing` within [`PLAYING_WITHIN`] is waited for
/// the clip's length. Answers what happened, in words.
async fn wait_for_end(
    core: &Arc<Core>,
    events: &mut broadcast::Receiver<Arc<Event>>,
    device: &str,
    part: &str,
    duration: Option<f64>,
) -> String {
    let started = Instant::now();
    let length = duration.map(Duration::from_secs_f64);
    let limit = length.map_or(MAX_PLAY, |l| (l + END_GRACE).min(MAX_PLAY));
    // While a demo's past is made nobody listens, and the next moment waits.
    if core.makes_past() {
        let l = length.unwrap_or_default().as_secs_f64();
        return format!("it played the clip ({l:.1} s)");
    }
    let mut seen = false;
    let mut look = true;
    loop {
        if look {
            let playing = text(core, device, part, PLAYBACK, "state").as_deref() == Some("playing");
            if seen && !playing {
                return format!("it played the clip ({:.1} s)", started.elapsed().as_secs_f64());
            }
            seen |= playing;
        }
        let until = if seen {
            started + limit
        } else {
            started + PLAYING_WITHIN.min(limit)
        };
        match tokio::time::timeout_at(until, events.recv()).await {
            // The player's readings: its state is read again.
            Ok(Ok(ev)) => look = matches!(&ev.topic, Topic::Values { device: d, .. } if d == device),
            // Fallen behind: the state is read again.
            Ok(Err(broadcast::error::RecvError::Lagged(_))) => look = true,
            Ok(Err(broadcast::error::RecvError::Closed)) => return "the core is stopping".into(),
            Err(_) if seen => {
                return format!(
                    "it was still playing when the wait ran out after {} s",
                    limit.as_secs()
                );
            }
            Err(_) => {
                // It never said it plays: the clip's length is waited out.
                let rest = length.unwrap_or(MAX_PLAY).min(MAX_PLAY);
                tokio::time::sleep_until(started + rest).await;
                return format!(
                    "it did not report playing; the clip's {} s were waited out",
                    rest.as_secs()
                );
            }
        }
    }
}

/// Sends a command on the one command path and waits for its end, at most
/// its deadline and two seconds.
#[allow(clippy::too_many_arguments)]
async fn run(
    core: &Arc<Core>,
    who: &Who,
    device: &str,
    part: &str,
    capability: &str,
    command: &str,
    args: Map<String, Json>,
    deadline_ms: u64,
    cause: &Cause,
) -> Result<Op, String> {
    run_coded(
        core,
        who,
        device,
        part,
        capability,
        command,
        args,
        deadline_ms,
        cause,
    )
    .await
    .map_err(|(_, e)| e)
}

/// [`run`], with the code of the one command path's refusal beside its
/// words (`internal` where the refusal is the saying's own).
#[allow(clippy::too_many_arguments)]
async fn run_coded(
    core: &Arc<Core>,
    who: &Who,
    device: &str,
    part: &str,
    capability: &str,
    command: &str,
    args: Map<String, Json>,
    deadline_ms: u64,
    cause: &Cause,
) -> Result<Op, (&'static str, String)> {
    let j = commands::command(
        core,
        who,
        device,
        part,
        capability,
        command,
        &args,
        deadline_ms,
        cause.clone(),
        None,
    )
    .await
    .map_err(|e| (e.code, e.message.clone()))?;
    let id = j["id"].as_str().unwrap_or_default().to_owned();
    let (tx, rx) = oneshot::channel();
    {
        let mut sp = lock(&core.speech);
        if sp.waits.len() >= MAX_WAITS {
            return Err((
                "internal",
                format!("{MAX_WAITS} commands of sayings wait already"),
            ));
        }
        sp.waits.insert(id.clone(), tx);
    }
    // It may have ended before the wait was set.
    if let Some(op) = lock(&core.ops).get(&id).filter(|o| o.is_final()).cloned() {
        lock(&core.speech).waits.remove(&id);
        return Ok(op);
    }
    let got = tokio::time::timeout(Duration::from_millis(deadline_ms + 2000), rx).await;
    lock(&core.speech).waits.remove(&id);
    match got {
        Ok(Ok(op)) => Ok(op),
        _ => Err(("internal", format!("{command} had no outcome in time"))),
    }
}

/// A command ended: a saying waiting for it goes on.
pub fn op_ended(core: &Arc<Core>, op: &Op) {
    let wait = lock(&core.speech).waits.remove(&op.id);
    if let Some(tx) = wait {
        let _ = tx.send(op.clone());
    }
}

fn one(k: &str, v: Json) -> Map<String, Json> {
    let mut m = Map::new();
    m.insert(k.into(), v);
    m
}

fn has(core: &Core, device: &str, part: &str, capability: &str) -> bool {
    lock(&core.model)
        .devices
        .get(device)
        .is_some_and(|d| d.part_capability(part, capability).is_some())
}

fn current(core: &Core, device: &str, part: &str, capability: &str, value: &str) -> Option<Data> {
    let key = (
        device.to_owned(),
        part.to_owned(),
        capability.to_owned(),
        value.to_owned(),
    );
    lock(&core.model).values.get(&key).map(|v| v.data.clone())
}

fn number(core: &Core, device: &str, part: &str, capability: &str, value: &str) -> Option<f64> {
    current(core, device, part, capability, value).and_then(|d| d.as_f64())
}

fn text(core: &Core, device: &str, part: &str, capability: &str, value: &str) -> Option<String> {
    current(core, device, part, capability, value).and_then(|d| d.as_str().map(str::to_owned))
}

fn name_of(core: &Core, device: &str) -> String {
    lock(&core.model)
        .devices
        .get(device)
        .map_or_else(|| device.to_owned(), |d| d.name.clone())
}

fn round(v: f64) -> String {
    format!("{}", v.round())
}

fn capitalised(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

// ------------------------------------------------------------------ trying a sentence

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartRef {
    device: String,
    part: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SayBody {
    part: String,
    text: String,
    voice_name: Option<String>,
    on: Vec<PartRef>,
    volume: Option<f64>,
}

/// `POST /devices/{id}/say`: a person has a voice say a text on players,
/// as a rule's `say` does, with their own rights. The operation (kind
/// `say`) has a part for the clip and one for each player, and ends with
/// the worst of their outcomes.
pub async fn device_say(
    State(core): State<Arc<Core>>,
    crate::api::Auth(p): crate::api::Auth,
    Path(id): Path<String>,
    crate::api::Body(b): crate::api::Body<SayBody>,
) -> Result<Response, crate::api::ApiError> {
    use crate::api::ApiError;
    use crate::model::Right;
    crate::api::visible_device(&core, &p, &id, Right::Control)?;
    let text = b.text.trim().to_owned();
    if text.is_empty() || text.chars().count() > homesm_rules::doc::MAX_SAY_TEXT {
        return Err(ApiError::invalid("/text", "a text of 1 to 1,000 characters"));
    }
    if b.on.is_empty() || b.on.len() > homesm_rules::doc::MAX_SAY_TARGETS {
        return Err(ApiError::invalid("/on", "1 to 8 players"));
    }
    if b.volume.is_some_and(|v| !(0.0..=100.0).contains(&v)) {
        return Err(ApiError::invalid("/volume", "a volume from 0 to 100 %"));
    }
    let mut players: Vec<(String, String, String)> = Vec::new();
    {
        let m = lock(&core.model);
        let d = m.devices.get(&id).ok_or_else(|| ApiError::not_found("device"))?;
        let pc = d
            .part_capability(&b.part, SPEECH)
            .ok_or_else(|| ApiError::unsupported(format!("part {} has no capability speech", b.part)))?;
        if let Some(v) = &b.voice_name {
            let known = pc
                .limits
                .get("voice")
                .and_then(|l| l.options.as_ref())
                .is_none_or(|o| o.iter().any(|x| x == v));
            if !known {
                return Err(ApiError::invalid("/voice_name", "not one of the voice's voices"));
            }
        }
        for (i, x) in b.on.iter().enumerate() {
            let at = format!("/on/{i}");
            let right = p.device_right(&m, &x.device);
            let plays = m
                .devices
                .get(&x.device)
                .filter(|_| right >= Right::See)
                .ok_or_else(|| ApiError::invalid(format!("{at}/device"), "no such device"))?
                .part_capability(&x.part, PLAYBACK)
                .is_some_and(|c| c.features.iter().any(|f| f == "play_url"));
            if !plays {
                return Err(ApiError::invalid(
                    format!("{at}/part"),
                    "this part does not play addresses",
                ));
            }
            if right < Right::Control {
                return Err(ApiError::forbidden("you may not control this player"));
            }
            if players.iter().any(|(_, d, q)| *d == x.device && *q == x.part) {
                return Err(ApiError::invalid(at, "this player is named twice"));
            }
            players.push((format!("p{i}"), x.device.clone(), x.part.clone()));
        }
    }
    let mut op = Op::new("say", p.cause(), Some(p.person.clone()));
    op.device = Some(id.clone());
    op.part = Some(b.part.clone());
    op.capability = Some(SPEECH.into());
    op.command = Some("speak".into());
    op.parts = std::iter::once(("clip".to_owned(), id.clone(), b.part.clone()))
        .chain(players.iter().cloned())
        .map(|(sub, device, part)| crate::ops::OpPart {
            device,
            part,
            op: sub,
            state: "queued".into(),
            evidence: None,
        })
        .collect();
    let op_id = op.id.clone();
    let json = op.json();
    lock(&core.ops).insert(op);
    core.bus.send(
        Topic::Operations {
            person: Some(p.person.clone()),
        },
        json.clone(),
    );
    let (core2, person, oid) = (core.clone(), p.person.clone(), op_id.clone());
    let report: Report = Box::new(move |sub, state, evidence| {
        let done = {
            let mut ops = lock(&core2.ops);
            let Some(o) = ops.get_mut(&oid) else { return };
            if let Some(x) = o.parts.iter_mut().find(|x| x.op == sub) {
                x.state = state.into();
                x.evidence = Some(evidence.into());
            }
            if o.parts.iter().all(|x| x.state != "queued") {
                let worst = ["failed", "unknown", "sent"]
                    .into_iter()
                    .find(|w| o.parts.iter().any(|x| x.state == *w))
                    .unwrap_or("confirmed");
                let said = o
                    .parts
                    .iter()
                    .filter(|x| x.op != "clip" && matches!(x.state.as_str(), "confirmed" | "sent"))
                    .count();
                let words = format!("Said on {said} of {} players.", o.parts.len() - 1);
                if worst == "failed" || worst == "unknown" {
                    o.finish(worst, None, Some(words));
                } else {
                    o.finish(worst, Some(words), None);
                }
            }
            o.json()
        };
        core2.bus.send(
            Topic::Operations {
                person: Some(person.clone()),
            },
            done,
        );
    });
    say(
        &core,
        Saying {
            who: p.who(),
            clip_op: "clip".into(),
            voice: (id, b.part),
            text,
            voice_name: b.voice_name,
            players,
            volume: b.volume,
            cause: p.cause(),
            play_as: BTreeMap::new(),
        },
        report,
    );
    crate::api::accepted(json)
}

// ------------------------------------------------------------------ the clips' addresses

pub fn routes() -> Router<Arc<Core>> {
    Router::new().route("/clips/{name}", get(serve))
}

/// `GET` (and `HEAD`) `/clips/<token>.mp3`: the clip, passed through from
/// its module's address, to a speaker on the home network.
async fn serve(State(core): State<Arc<Core>>, Path(name): Path<String>, req: Request) -> Response {
    let home_network = crate::api::peer_of(req.extensions()).is_some_and(crate::access::is_home_network);
    let local = name.strip_suffix(".mp3").and_then(|token| {
        let now = now_ms();
        lock(&core.speech)
            .clips
            .get(token)
            .filter(|c| c.until > now)
            .map(|c| c.local.clone())
    });
    let (Some(local), true) = (local, home_network) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some((port, path)) = local_target(&local) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let permit = lock(&core.speech).fetches.clone().try_acquire_owned();
    let Ok(permit) = permit else {
        let mut r = StatusCode::SERVICE_UNAVAILABLE.into_response();
        r.headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
        return r;
    };
    let head = req.method() == Method::HEAD;
    let range = req
        .headers()
        .get(header::RANGE)
        .filter(|v| v.len() <= 100)
        .cloned();
    match fetch(port, &path, head, range, permit).await {
        Ok(r) => r,
        Err(e) => {
            tracing::debug!("a clip could not be fetched from its module: {e}");
            StatusCode::BAD_GATEWAY.into_response()
        }
    }
}

/// Asks the module for the clip and answers with what it sends, as it
/// arrives. The permit is held until the module's connection ends.
async fn fetch(
    port: u16,
    path: &str,
    head: bool,
    range: Option<HeaderValue>,
    permit: OwnedSemaphorePermit,
) -> Result<Response, String> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let stream = tokio::time::timeout(Duration::from_secs(5), tokio::net::TcpStream::connect(addr))
        .await
        .map_err(|_| "the module did not answer".to_owned())?
        .map_err(|e| format!("the module cannot be reached: {e}"))?;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = tokio::time::timeout(FETCH_TIMEOUT, conn).await;
        drop(permit);
    });
    let mut b = hyper::Request::builder()
        .method(if head { Method::HEAD } else { Method::GET })
        .uri(path)
        .header(header::HOST, format!("127.0.0.1:{port}"))
        .header(header::CONNECTION, "close");
    if let Some(r) = range {
        b = b.header(header::RANGE, r);
    }
    let request = b.body(Empty::<bytes::Bytes>::new()).map_err(|e| e.to_string())?;
    let res = tokio::time::timeout(Duration::from_secs(5), sender.send_request(request))
        .await
        .map_err(|_| "the module did not answer in time".to_owned())?
        .map_err(|e| e.to_string())?;
    let status = res.status();
    // Only a clip is passed on: a body of another type is not.
    let mp3 = res
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|v| v.as_bytes().starts_with(b"audio/mpeg"));
    if status.is_success() && !mp3 {
        return Err("the module's answer is no MP3 clip".into());
    }
    let mut out = Response::builder().status(status);
    for h in [
        header::CONTENT_TYPE,
        header::CONTENT_LENGTH,
        header::CONTENT_RANGE,
        header::ACCEPT_RANGES,
    ] {
        if let Some(v) = res.headers().get(&h) {
            out = out.header(h, v.clone());
        }
    }
    out = out.header(header::CACHE_CONTROL, "no-store");
    let body = if head {
        Body::empty()
    } else {
        Body::new(res.into_body())
    };
    out.body(body).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests;
