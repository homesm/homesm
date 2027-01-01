//! What a visitor may try in the home of a story (architecture.md, A59):
//! lights, plugs, blinds, heating, fans, media and the vacuum, each by a
//! short list of commands ([`COMMANDS`]) on the simulated devices of a short
//! list of kinds ([`KINDS`]), and the story's scenes that hold nothing else.
//!
//! - No text of a visitor's reaches the home: an argument is a number, a
//!   length of time, a colour or one of the options the device itself lists,
//!   and what is sent on is written anew from what was judged.
//! - What the person they look as may do still counts: the routes judge it
//!   as everywhere else.
//! - All visitors together have a limit of their own ([`PER_SECOND`]), and
//!   each of them a part of it ([`EACH_PER_SECOND`]), so that one who presses
//!   everything leaves the others theirs. There is none for the day: who
//!   comes late in it may try as much as who came first.
//! - Some time after the last thing they tried, and [`LONGEST`] after the
//!   first whoever is still at it, the home is put back ([`rest`]): by the
//!   story's scene for it, and by the simulated module, whose devices go
//!   back to their plans.
//! - What the home itself writes of a command, its row in the activity and
//!   what it set off, is forgotten after some minutes ([`super::days`]).

use std::collections::{BTreeMap, BTreeSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::extract::{FromRequestParts, Request};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use homesm_base::Cause;
use homesm_base::catalogue::{Catalogue, ValueType};
use homesm_base::time::now_ms;
use homesm_protocol::PartCapability;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json, json};
use tokio::sync::Notify;
use tokio::time::Instant;

use super::{Budget, CODE, Demo, MODULE, maker};
use crate::access::Net;
use crate::api::{ApiError, Auth, Limit};
use crate::core::{Core, lock};
use crate::model::Model;

/// Commands the visitors may send a second, all together, and at most
/// [`AT_ONCE`] in a burst. One to a room or a group, and a scene, counts
/// once for every [`DEVICES`] devices it reaches.
pub const PER_SECOND: u32 = 20;
pub const AT_ONCE: u32 = 80;
/// What one visitor may send of them.
pub const EACH_PER_SECOND: u32 = 4;
pub const EACH_AT_ONCE: u32 = 20;
const DEVICES: usize = 4;
/// Visitors told apart at once; the one who tried nothing for longest is
/// forgotten for another.
const MAX_APART: usize = 256;
/// The longest a home stays as visitors made it, however many are at it.
const LONGEST: Duration = Duration::from_secs(10 * 60);
/// The longest body of a request that tries something.
const MAX_BODY: usize = 4 * 1024;
/// The longest text of a length of time (`PT1M30S`).
const MAX_DURATION: usize = 16;
/// How long the scene that puts a home back may take before its devices go
/// back to their plans anyway.
const SCENE_WAIT: Duration = Duration::from_secs(15);

/// The commands a visitor may send, by capability.
const COMMANDS: [(&str, &[&str]); 11] = [
    ("onoff", &["turn_on", "turn_off", "toggle"]),
    ("level", &["set_level"]),
    ("color", &["set_color"]),
    ("color_temperature", &["set_color_temperature"]),
    ("light_effect", &["set_effect", "stop_effect"]),
    (
        "window_covering",
        &["open", "close", "stop", "set_position", "set_tilt"],
    ),
    ("thermostat", &["set_setpoint", "set_mode"]),
    ("fan", &["set_speed"]),
    ("media_playback", &["play", "pause", "stop", "next", "previous"]),
    ("volume", &["set_volume", "mute"]),
    ("vacuum", &["start", "pause", "return_to_dock"]),
];

/// The kinds of devices and parts they may be sent to. Whatever is not
/// here is not a visitor's: locks, the alarm, the siren, the garage door,
/// gates, valves, the stove, the car and its charger, and what the network
/// runs on.
const KINDS: [&str; 18] = [
    "light",
    "plug",
    "switch",
    "fan",
    "air_purifier",
    "air_conditioner",
    "humidifier",
    "dehumidifier",
    "thermostat",
    "radiator_valve",
    "blind",
    "curtain",
    "shutter",
    "media_player",
    "speaker",
    "tv",
    "coffee_maker",
    "vacuum",
];

/// What visitors tried since a home was last put back.
#[derive(Default)]
pub(super) struct Tried {
    budgets: Mutex<Budgets>,
    touched: Mutex<Touched>,
    /// Something was tried: [`rest`] waits for this.
    news: Notify,
}

/// What the visitors may still send, all together and each of them.
struct Budgets {
    all: Budget,
    each: BTreeMap<u64, Budget>,
}

impl Default for Budgets {
    fn default() -> Budgets {
        Budgets {
            all: Budget::new(f64::from(PER_SECOND), AT_ONCE),
            each: BTreeMap::new(),
        }
    }
}

impl Budgets {
    /// Takes a command that reaches so many devices for the visitor `who`
    /// at `now`, or says after how many seconds it may come again.
    fn take(&mut self, who: u64, now: i64, devices: usize) -> Result<(), i64> {
        let commands = cost(devices);
        if self.each.len() >= MAX_APART && !self.each.contains_key(&who) {
            let idle = self
                .each
                .iter()
                .min_by_key(|(_, b)| b.left.map_or(0, |(_, at)| at))
                .map(|(k, _)| *k);
            if let Some(k) = idle {
                self.each.remove(&k);
            }
        }
        let own = self
            .each
            .entry(who)
            .or_insert_with(|| Budget::new(f64::from(EACH_PER_SECOND), EACH_AT_ONCE));
        let theirs = own.wait(now, commands);
        if let Some(wait) = theirs.max(self.all.wait(now, commands)) {
            return Err(wait);
        }
        own.take(commands);
        self.all.take(commands);
        Ok(())
    }
}

/// Who a request is counted for: the address it came from, and the last one
/// in `X-Forwarded-For`, which the proxy before a public demo added: those
/// before it are the visitor's to write. The header is believed for nothing
/// else, and who reaches a demo without a proxy and makes up addresses still
/// shares the visitors' limit.
pub(super) fn counted_for(parts: &Parts) -> u64 {
    counted_from(crate::api::peer_of(&parts.extensions), &parts.headers)
}

/// [`counted_for`], by the address a request came from and its headers.
pub(super) fn counted_from(peer: Option<IpAddr>, headers: &HeaderMap) -> u64 {
    let named = headers
        .get_all("x-forwarded-for")
        .iter()
        .next_back()
        .and_then(|v| v.to_str().ok()?.rsplit(',').next()?.trim().parse().ok());
    let mut h = DefaultHasher::new();
    peer.map(Net::of).hash(&mut h);
    named.map(Net::of).hash(&mut h);
    h.finish()
}

/// What a command counts for that reaches so many devices.
fn cost(devices: usize) -> u32 {
    u32::try_from(devices.div_ceil(DEVICES))
        .unwrap_or(EACH_AT_ONCE)
        .clamp(1, EACH_AT_ONCE)
}

#[derive(Debug, Default)]
struct Touched {
    homes: BTreeSet<String>,
    first: Option<Instant>,
    last: Option<Instant>,
}

impl Touched {
    fn at(&mut self, now: Instant, homes: BTreeSet<String>) {
        self.homes.extend(homes);
        self.first.get_or_insert(now);
        self.last = Some(now);
    }

    /// When the homes are put back, `after` the last thing that was tried.
    fn due(&self, after: Duration) -> Option<Instant> {
        Some((self.last? + after).min(self.first? + LONGEST))
    }
}

/// A request that tries something, by its path as routed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Try {
    Device(String),
    Place(String),
    Scene(String),
}

/// Whether a request tries something: `POST` to a device's or a place's
/// commands, or to a scene's run.
pub(super) fn asked(method: &Method, path: &str) -> Option<Try> {
    if *method != Method::POST {
        return None;
    }
    let mut parts = path.strip_prefix("/api/v1/")?.split('/');
    let mut next = || parts.next().filter(|p| !p.is_empty());
    let what = match (next()?, next()?) {
        ("devices", id) if next()? == "command" => Try::Device(id.to_owned()),
        ("places", id) if next()? == "command" => Try::Place(id.to_owned()),
        ("automation", "scenes") => {
            let id = next()?;
            (next()? == "run").then(|| Try::Scene(id.to_owned()))?
        }
        _ => return None,
    };
    parts.next().is_none().then_some(what)
}

/// `POST /devices/{id}/command`, as the API reads it.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct DeviceCommand {
    part: String,
    capability: String,
    command: String,
    #[serde(default)]
    args: Map<String, Json>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    timeout: Option<String>,
}

/// `POST /places/{id}/command`, as the API reads it.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PlaceCommand {
    kind: String,
    #[serde(default)]
    include_inner_places: bool,
    capability: String,
    command: String,
    #[serde(default)]
    args: Map<String, Json>,
}

/// A request that may go on: how many devices it reaches, the homes it
/// touches, and its body, written anew.
#[derive(Debug)]
struct Judged {
    devices: usize,
    homes: BTreeSet<String>,
    body: String,
}

/// The refusal of what is not in the lists.
fn not_to_try() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        CODE,
        "this is a demo: a visitor tries its lights, plugs, blinds, heating, fans, media, vacuum and scenes, and nothing else",
    )
}

/// Judges a request that tries something: what the lists do not hold is
/// refused here, before any route sees it.
fn judge(core: &Arc<Core>, home: &str, what: &Try, body: &[u8]) -> Result<Judged, ApiError> {
    let unread = |e: serde_json::Error| ApiError::bad_request(format!("the body cannot be read: {e}"));
    match what {
        Try::Device(id) => {
            let c: DeviceCommand = serde_json::from_slice(body).map_err(unread)?;
            if c.timeout.as_ref().is_some_and(|t| t.len() > MAX_DURATION) {
                return Err(not_to_try());
            }
            // A group's command goes to each of its members.
            let parts = crate::helpers::members(core, id)
                .filter(|l| !l.is_empty())
                .unwrap_or_else(|| vec![(id.clone(), c.part.clone())]);
            let m = lock(&core.model);
            let mut homes = BTreeSet::new();
            for (d, part) in &parts {
                homes.insert(to_part(&m, d, part, &c.capability, &c.command, &c.args)?);
            }
            drop(m);
            Ok(Judged {
                devices: parts.len(),
                homes,
                body: serde_json::to_string(&c).map_err(unread)?,
            })
        }
        Try::Place(id) => {
            let c: PlaceCommand = serde_json::from_slice(body).map_err(unread)?;
            if !KINDS.contains(&c.kind.as_str()) {
                return Err(not_to_try());
            }
            let m = lock(&core.model);
            let mut homes = BTreeSet::new();
            let mut reached = 0;
            for (d, part) in m.parts_of_kind_in(id, &c.kind, c.include_inner_places) {
                let has = m
                    .devices
                    .get(&d)
                    .is_some_and(|d| d.part_capability(&part, &c.capability).is_some());
                if has {
                    homes.insert(to_part(&m, &d, &part, &c.capability, &c.command, &c.args)?);
                    reached += 1;
                }
            }
            drop(m);
            if reached == 0 {
                // Nothing there takes it: the command is judged all the same.
                allowed(&c.command, &PartCapability::new(&c.capability), &c.args)?;
            }
            Ok(Judged {
                devices: reached,
                homes,
                body: serde_json::to_string(&c).map_err(unread)?,
            })
        }
        Try::Scene(id) => {
            let body: Json = if body.iter().all(u8::is_ascii_whitespace) {
                json!({})
            } else {
                serde_json::from_slice(body).map_err(unread)?
            };
            if body != json!({}) {
                return Err(not_to_try());
            }
            let scene = crate::automation::entry_of(core, home, "scene", id)
                .ok_or_else(|| ApiError::not_found("document"))?;
            let settings = scene["document"]["settings"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let m = lock(&core.model);
            if !settings.iter().all(|s| in_a_scene(&m, s)) {
                return Err(not_to_try());
            }
            let reached: BTreeSet<String> = settings
                .iter()
                .flat_map(|s| {
                    let t = &s["target"];
                    match (t["device"].as_str(), t["place"].as_str(), t["kind"].as_str()) {
                        (Some(d), _, _) => vec![d.to_owned()],
                        (_, Some(p), Some(kind)) => m
                            .parts_of_kind_in(p, kind, t["include_inner_places"] == true)
                            .into_iter()
                            .map(|(d, _)| d)
                            .collect(),
                        _ => Vec::new(),
                    }
                })
                .collect();
            drop(m);
            Ok(Judged {
                devices: reached.len(),
                homes: BTreeSet::from([home.to_owned()]),
                body: body.to_string(),
            })
        }
    }
}

/// Whether a scene's setting is of a kind and a capability visitors may
/// try. Its command and arguments are the story's.
fn in_a_scene(m: &Model, setting: &Json) -> bool {
    let target = &setting["target"];
    let kind = match (target["device"].as_str(), target["part"].as_str()) {
        (Some(d), Some(part)) => match m.devices.get(d).filter(|d| d.module == MODULE) {
            Some(d) => d.part_kind(part),
            None => return false,
        },
        _ => target["kind"].as_str().unwrap_or_default().to_owned(),
    };
    KINDS.contains(&kind.as_str())
        && setting["capability"]
            .as_str()
            .is_some_and(|c| COMMANDS.iter().any(|(known, _)| *known == c))
}

/// Judges a command to a device's part; the home the device is in.
fn to_part(
    m: &Model,
    device: &str,
    part: &str,
    capability: &str,
    command: &str,
    args: &Map<String, Json>,
) -> Result<String, ApiError> {
    let d = m
        .devices
        .get(device)
        .ok_or_else(|| ApiError::not_found("device"))?;
    if d.module != MODULE || !KINDS.contains(&d.part_kind(part).as_str()) {
        return Err(not_to_try());
    }
    let has = d.part_capability(part, capability).ok_or_else(not_to_try)?;
    allowed(command, has, args)?;
    Ok(d.home.clone())
}

/// Judges a command by the list, and its arguments by the catalogue and by
/// what the part itself offers. An option passes only where the part lists
/// its options: the catalogue leaves some of them to the device, and any
/// text would do.
fn allowed(command: &str, has: &PartCapability, args: &Map<String, Json>) -> Result<(), ApiError> {
    if !COMMANDS
        .iter()
        .any(|(c, commands)| *c == has.capability && commands.contains(&command))
    {
        return Err(not_to_try());
    }
    let def = Catalogue::get()
        .capability(&has.capability)
        .and_then(|c| c.command(command))
        .ok_or_else(not_to_try)?;
    for a in &def.args {
        let Some(v) = args.get(&a.id).filter(|v| !v.is_null()) else {
            continue;
        };
        let fine = match a.kind {
            ValueType::Number | ValueType::Integer | ValueType::Boolean | ValueType::Color => true,
            ValueType::Duration => v.as_str().is_some_and(|s| s.len() <= MAX_DURATION),
            ValueType::Enum => {
                let listed = has
                    .limits
                    .get(&a.id)
                    .and_then(|l| l.options.as_ref())
                    .or_else(|| has.limits.values().find_map(|l| l.options.as_ref()))
                    .unwrap_or(&a.options);
                v.as_str().is_some_and(|s| listed.iter().any(|o| o == s))
            }
            ValueType::Text | ValueType::Instant | ValueType::TimeOfDay => false,
        };
        if !fine {
            return Err(not_to_try());
        }
    }
    crate::commands::check_args(def, has, args).map(|_| ())
}

/// A request that tries something: judged, counted, and sent on to its
/// route, which judges the person's rights as ever.
pub(super) async fn pass(core: &Arc<Core>, demo: &Demo, what: Try, req: Request, next: Next) -> Response {
    let (mut parts, body) = req.into_parts();
    let Auth(p) = match Auth::from_request_parts(&mut parts, core).await {
        Ok(p) => p,
        Err(e) => return e.into_response(),
    };
    let Ok(body) = to_bytes(body, MAX_BODY).await else {
        return ApiError::bad_request("the body is longer than any command").into_response();
    };
    let judged = match judge(core, &p.home, &what, &body) {
        Ok(j) => j,
        Err(e) => return e.into_response(),
    };
    let taken = lock(&demo.tried.budgets).take(counted_for(&parts), now_ms(), judged.devices);
    if let Err(wait) = taken {
        let mut e = ApiError::limit_reached(
            Limit::DemoRequests,
            "the demo's visitors try many things just now",
        );
        e.retry_after_s = Some(wait);
        return e.into_response();
    }
    parts
        .headers
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    parts
        .headers
        .insert(header::CONTENT_LENGTH, HeaderValue::from(judged.body.len()));
    let answer = next
        .run(Request::from_parts(parts, Body::from(judged.body)))
        .await;
    if answer.status().is_success() {
        lock(&demo.tried.touched).at(Instant::now(), judged.homes);
        demo.tried.news.notify_one();
    }
    answer
}

/// Puts the home back after visitors tried things: once nothing was tried
/// for the story's time, or [`LONGEST`] after the first thing, the scene the
/// story names for each home they touched runs, and then the simulated
/// devices go back to their plans.
pub(super) async fn rest(core: Arc<Core>) {
    let Some(demo) = &core.demo else { return };
    loop {
        demo.tried.news.notified().await;
        let kept = lock(&demo.kept).clone();
        let after = Duration::from_secs(u64::from(kept.rest_after_s));
        loop {
            let due = lock(&demo.tried.touched).due(after);
            match due {
                Some(t) if t > Instant::now() => tokio::time::sleep_until(t).await,
                _ => break,
            }
        }
        let homes = std::mem::take(&mut *lock(&demo.tried.touched)).homes;
        if homes.is_empty() {
            continue;
        }
        let since = Instant::now();
        for (home, scene) in kept.rest.iter().filter(|(h, _)| homes.contains(h)) {
            let run =
                match crate::automation::run_for(&core, home, "scene", scene, None, false, Cause::system()) {
                    Ok(run) => run,
                    Err(e) => {
                        tracing::warn!("the demo's scene {scene} did not run: {}", e.message);
                        continue;
                    }
                };
            while crate::automation::busy(&core)
                .iter()
                .any(|b| b.starts_with(&format!("scenes/{scene},")))
                && since.elapsed() < SCENE_WAIT
            {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            tracing::debug!("the demo's home {home} was put back by {scene} ({run})");
        }
        if let Err(e) = maker::world(&core, None, &[]).await {
            tracing::warn!("the demo's devices did not go back to their plans: {e}");
        }
    }
}

#[cfg(test)]
mod tests;
