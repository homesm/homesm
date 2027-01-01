//! A camera's still for the home screen (docs/contracts/api.md, "A camera's
//! still"): `GET /devices/{id}/still`, for a camera card and the sheet it
//! opens.
//!
//! - **Shared, in memory only.** The last still of each camera someone looks
//!   at is kept here and given to everyone who asks; it is in no file, no
//!   history, no backup and no activity log. One taken less than [`AGE`] ago
//!   is given again, or as long as the camera's module says for one behind
//!   its maker's cloud ([`every`]; [`NEW_AGE`] when a new one is asked for,
//!   not in a demo);
//!   else the camera's module is asked once, however many ask, and all of
//!   them wait for that one. A camera on a battery is asked only for a new
//!   one.
//! - **No command of a person.** The module is asked with `camera.snapshot`
//!   under an operation of this module's own ([`operation`]), which is none
//!   of the core's: no activity, no history, no topic, no rule.
//! - **Fetched as Chat's stills are** ([`pictures::open`]): the same address
//!   rule, size, type and time, without location and device data. The
//!   module's copy is let go at once.
//! - **Limits:** [`CAMERAS`] cameras, [`ROOM`] bytes of stills, those being
//!   sent with them, [`AT_ONCE`] cameras asked at once; the one looked at
//!   longest ago goes first, and every one [`LOOKED`] after someone last
//!   looked, on one exact timer that ends with the last of them.
//! - **Who may see one** is one function, [`may_see`].

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{FromRequestParts, Path, Query, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use bytes::Bytes;
use homesm_base::time::{format_rfc3339, now_ms};
use homesm_base::{Cause, CauseBy, Data};
use homesm_protocol::{self as proto, method};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{Semaphore, oneshot, watch};
use tokio::time::Instant;

use crate::api::{ApiError, Auth, Limit, Principal, R, St};
use crate::chat::may::sees_camera;
use crate::chat::pictures::{self, STILL_BYTES, STILL_MS};
use crate::core::{Core, lock};
use crate::model::Right;

const CAPABILITY: &str = "camera";
const COMMAND: &str = "snapshot";
/// A still taken less than this ago is given again, whatever a module says.
pub const AGE: Duration = Duration::from_secs(10);
/// The longest a module may make that.
const LONGEST: Duration = Duration::from_secs(3600);
/// ... and this, when a new one is asked for (never in a demo).
pub const NEW_AGE: Duration = Duration::from_secs(3);
/// How long a camera's still is kept after someone last looked at it.
pub const LOOKED: Duration = Duration::from_secs(10 * 60);
/// The cameras whose stills are kept.
pub const CAMERAS: usize = 16;
/// The bytes of all stills together, those of answers being sent with them.
pub const ROOM: usize = 16 * 1024 * 1024;
/// The cameras asked at once; the others wait their turn. A camera's module
/// keeps four stills (`homesm_modkit::pictures`): one place there stays for
/// a notification's.
pub const AT_ONCE: usize = 3;
/// The time a camera has for its still.
const CAMERA_MS: u64 = 10_000;
/// The longest a request waits.
const WAIT: Duration = Duration::from_secs(25);
/// The cause a camera's module is given.
const CAUSE: &str = "camera_card";

/// A camera: a device and its part.
type Camera = (String, String);

/// A still, and when it came.
#[derive(Clone)]
struct Still {
    jpeg: Bytes,
    at_ms: i64,
    at: Instant,
}

/// Why a camera gives no still now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Why {
    Camera,
    Module,
}

impl Why {
    fn error(self) -> ApiError {
        let (code, msg) = match self {
            Why::Camera => ("device_unavailable", "the camera does not answer"),
            Why::Module => ("module_unavailable", "the camera's module is not running"),
        };
        ApiError::new(StatusCode::SERVICE_UNAVAILABLE, code, msg)
    }
}

/// A camera someone looked at.
struct Seen {
    still: Option<Still>,
    /// Why the last ask gave none.
    failed: Option<Why>,
    /// When the last ask was over, whatever came of it.
    asked: Option<Instant>,
    looked: Instant,
    /// The ask under way: its sender goes when the ask is over.
    asking: Option<watch::Receiver<()>>,
}

impl Seen {
    fn new(now: Instant) -> Seen {
        Seen {
            still: None,
            failed: None,
            asked: None,
            looked: now,
            asking: None,
        }
    }

    fn under_way(&self) -> Option<watch::Receiver<()>> {
        self.asking.clone().filter(|r| r.has_changed().is_ok())
    }

    /// Whether the camera may be asked again: `least` after the last time.
    fn due(&self, now: Instant, least: Duration) -> bool {
        self.asked.is_none_or(|t| now.duration_since(t) >= least)
    }
}

#[derive(Default)]
struct Cameras {
    seen: HashMap<Camera, Seen>,
    /// Whether the timer that lets them go runs.
    timed: bool,
}

impl Cameras {
    /// Lets the cameras nobody looked at for [`LOOKED`] go; answers when the
    /// next one is due.
    fn sweep(&mut self, now: Instant) -> Option<Instant> {
        self.seen.retain(|_, s| now.duration_since(s.looked) < LOOKED);
        self.seen.values().map(|s| s.looked + LOOKED).min()
    }

    /// Makes a place for one more camera: the one looked at longest ago
    /// goes, but none that is being asked. False when all of them are.
    fn place_for(&mut self, camera: &Camera) -> bool {
        if self.seen.contains_key(camera) || self.seen.len() < CAMERAS {
            return true;
        }
        let oldest = self
            .seen
            .iter()
            .filter(|(_, s)| s.under_way().is_none())
            .min_by_key(|(_, s)| s.looked)
            .map(|(k, _)| k.clone());
        oldest.is_some_and(|k| self.seen.remove(&k).is_some())
    }
}

struct Inner {
    cameras: Mutex<Cameras>,
    /// The bytes of all stills there are ([`Counted`]), at most [`ROOM`].
    alive: Arc<AtomicUsize>,
    turns: Semaphore,
    /// The operations of asks under way, by id: the module asked, and who
    /// waits for its answer. At most [`AT_ONCE`].
    waits: Mutex<HashMap<String, (String, oneshot::Sender<proto::Operation>)>>,
}

/// The stills of the cameras people look at now.
#[derive(Clone)]
pub struct Stills(Arc<Inner>);

impl Default for Stills {
    fn default() -> Self {
        Stills(Arc::new(Inner {
            cameras: Mutex::default(),
            alive: Arc::default(),
            turns: Semaphore::new(AT_ONCE),
            waits: Mutex::default(),
        }))
    }
}

/// The bytes of one still, counted while there is anyone who holds them: the
/// store, or an answer on its way to a slow browser.
struct Counted {
    bytes: Vec<u8>,
    n: usize,
    alive: Arc<AtomicUsize>,
}

impl Counted {
    /// Gives back what was counted beyond what came.
    fn settle(&mut self) {
        self.bytes.shrink_to_fit();
        let n = self.bytes.capacity().min(self.n);
        self.alive.fetch_sub(self.n - n, Ordering::Relaxed);
        self.n = n;
    }
}

impl AsRef<[u8]> for Counted {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        self.alive.fetch_sub(self.n, Ordering::Relaxed);
    }
}

impl Inner {
    /// Room for a still of `n` bytes of a camera: the stills looked at
    /// longest ago go for it, never the camera's own. `None` while answers
    /// being sent hold too much.
    fn room(&self, camera: &Camera, n: usize) -> Option<Counted> {
        let mut c = lock(&self.cameras);
        while self.alive.load(Ordering::Relaxed) + n > ROOM {
            let oldest = c
                .seen
                .iter_mut()
                .filter(|(k, s)| *k != camera && s.still.is_some())
                .min_by_key(|(_, s)| s.looked)?;
            oldest.1.still = None;
            oldest.1.asked = None;
        }
        self.alive.fetch_add(n, Ordering::Relaxed);
        Some(Counted {
            bytes: Vec::with_capacity(n),
            n,
            alive: self.alive.clone(),
        })
    }

    /// An ask is over: its still, or why there is none, the last one kept.
    fn over(&self, camera: &Camera, got: Result<Bytes, (Why, String)>) {
        let mut c = lock(&self.cameras);
        let Some(s) = c.seen.get_mut(camera) else { return };
        let now = Instant::now();
        s.asked = Some(now);
        match got {
            Ok(jpeg) => {
                s.failed = None;
                s.still = Some(Still {
                    jpeg,
                    at_ms: now_ms(),
                    at: now,
                });
            }
            Err((why, reason)) => {
                if s.failed.is_none() {
                    tracing::info!(device = camera.0, "a camera gave no still: {reason}");
                }
                s.failed = Some(why);
            }
        }
    }
}

/// Lets each camera go [`LOOKED`] after someone last looked at it; ends when
/// none is left.
async fn let_go_in_time(stills: Weak<Inner>) {
    loop {
        let next = {
            let Some(s) = stills.upgrade() else { return };
            let mut c = lock(&s.cameras);
            match c.sweep(Instant::now()) {
                Some(t) => t,
                None => {
                    c.timed = false;
                    return;
                }
            }
        };
        tokio::time::sleep_until(next).await;
    }
}

/// An operation update from a module: whether it answers an ask of this
/// module's own, which is none of the core's operations.
pub fn operation(core: &Core, module: &str, upd: &proto::Operation) -> bool {
    let mut waits = lock(&core.stills.0.waits);
    if waits.get(&upd.op).is_none_or(|(m, _)| m != module) {
        return false;
    }
    if upd.state.is_final()
        && let Some((_, tx)) = waits.remove(&upd.op)
    {
        let _ = tx.send(upd.clone());
    }
    true
}

/// Forgets an ask's operation when it is over.
struct Forget<'a>(&'a Inner, &'a str);

impl Drop for Forget<'_> {
    fn drop(&mut self) {
        lock(&self.0.waits).remove(self.1);
    }
}

/// Whether a camera can be asked now.
fn reachable(core: &Core, camera: &Camera) -> Result<(), Why> {
    let module = {
        let m = lock(&core.model);
        let d = m
            .devices
            .get(&camera.0)
            .filter(|d| {
                d.waiting.is_none()
                    && !crate::firmware::too_old(d)
                    && d.info.availability != proto::Availability::Offline
            })
            .ok_or(Why::Camera)?;
        d.module.clone()
    };
    if core.host.is_running(&module) {
        Ok(())
    } else {
        Err(Why::Module)
    }
}

/// Asks a camera's module for a still: its address on this machine.
async fn picture(core: &Arc<Core>, camera: &Camera) -> Result<(u16, String), (Why, String)> {
    reachable(core, camera).map_err(|w| (w, "it cannot be reached".to_owned()))?;
    let failed = |e: &str| (Why::Camera, e.to_owned());
    let (module, device, part) = {
        let m = lock(&core.model);
        let d = m.devices.get(&camera.0).ok_or_else(|| failed("it is gone"))?;
        (
            d.module.clone(),
            d.module_device.clone(),
            d.module_part(&camera.1).to_owned(),
        )
    };
    let op = homesm_base::ids::new("op_");
    let (tx, rx) = oneshot::channel();
    lock(&core.stills.0.waits).insert(op.clone(), (module.clone(), tx));
    let _forget = Forget(&core.stills.0, &op);
    let cause = Cause {
        by: CauseBy::System,
        id: Some(CAUSE.into()),
        parent: None,
    };
    let params = json!({
        "op": op, "device": device, "part": part, "capability": CAPABILITY, "command": COMMAND,
        "args": {}, "deadline_ms": CAMERA_MS, "cause": cause,
    });
    core.host
        .call(&module, method::COMMAND, params, 5_000)
        .await
        .map_err(|e| failed(&e.message))?;
    let upd = tokio::time::timeout(Duration::from_millis(CAMERA_MS + 1_000), rx)
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or_else(|| failed("no answer in time"))?;
    let empty = BTreeMap::new();
    upd.result
        .as_ref()
        .unwrap_or(&empty)
        .get("picture")
        .and_then(Data::as_str)
        .ok_or_else(|| failed(upd.error.as_deref().unwrap_or("no picture in the answer")))
        .and_then(|a| pictures::address_of(a).ok_or_else(|| failed("not a still's address on this machine")))
}

/// Fetches a still into memory, as [`pictures::fetch`] does into a file.
async fn fetch(stills: &Inner, camera: &Camera, port: u16, path: &str) -> Result<Bytes, String> {
    let mut coming = pictures::open(port, path).await?;
    let n = coming.announced.unwrap_or(STILL_BYTES) as usize;
    let mut into = stills
        .room(camera, n)
        .ok_or("there is no room for it beside the stills being sent")?;
    while coming.next(&mut into.bytes).await? {}
    // A JPEG has nothing to write again.
    coming.finish(&mut into.bytes)?;
    into.settle();
    Ok(Bytes::from_owner(into))
}

/// One ask of a camera, for everyone who waits for it.
async fn ask(core: Arc<Core>, camera: Camera, done: watch::Sender<()>) {
    let stills = core.stills.0.clone();
    let _turn = stills.turns.acquire().await;
    let address = picture(&core, &camera).await;
    let got = match &address {
        Ok((port, path)) => tokio::time::timeout(
            Duration::from_millis(STILL_MS),
            fetch(&stills, &camera, *port, path),
        )
        .await
        .unwrap_or_else(|_| Err("it was not fetched in time".into()))
        .map_err(|e| (Why::Camera, e)),
        Err(e) => Err(e.clone()),
    };
    stills.over(&camera, got);
    drop(done);
    if let Ok((port, path)) = address {
        let _ = tokio::time::timeout(Duration::from_secs(2), pictures::let_go(port, &path)).await;
    }
}

/// How long after a camera was asked it may be asked again when nobody
/// pressed for a still and it reported nothing: as its module says for the
/// part, never less than [`AGE`].
fn every(camera: &proto::PartCapability) -> Duration {
    camera
        .still_every_s
        .map_or(AGE, |s| Duration::from_secs(s.into()).clamp(AGE, LONGEST))
}

/// How long after a camera was asked it may be asked again, `every` its own
/// time: for a new still sooner, but not by a demo's visitors.
fn again_after(new: bool, every: Duration, demo: bool) -> Duration {
    if new && !demo { NEW_AGE } else { every }
}

/// How a camera part takes stills.
struct Takes {
    /// Its device has a battery.
    battery: bool,
    every: Duration,
}

/// The still of a camera for someone who looks at it now, and whether the
/// camera answers; `None` for a camera on a battery that has none kept and
/// is not to be asked.
async fn look(
    core: &Arc<Core>,
    camera: &Camera,
    Takes { battery, every }: Takes,
    new: bool,
) -> Result<Option<(Still, bool)>, ApiError> {
    let stills = &core.stills.0;
    let least = again_after(new, every, core.is_demo());
    let can = reachable(core, camera).is_ok();
    let under_way = {
        let now = Instant::now();
        let mut c = lock(&stills.cameras);
        if !c.place_for(camera) {
            let mut e = ApiError::limit_reached(
                Limit::CameraStills,
                format!("{CAMERAS} cameras are asked for a still at once"),
            );
            e.retry_after_s = Some(AGE.as_secs() as i64);
            return Err(e);
        }
        if !c.timed {
            c.timed = true;
            tokio::spawn(let_go_in_time(Arc::downgrade(stills)));
        }
        let s = c.seen.entry(camera.clone()).or_insert_with(|| Seen::new(now));
        s.looked = now;
        let mut under_way = s.under_way();
        if under_way.is_none() && can && (new || !battery) && s.due(now, least) {
            let (done, wait) = watch::channel(());
            s.asking = Some(wait.clone());
            tokio::spawn(ask(core.clone(), camera.clone(), done));
            under_way = Some(wait);
        }
        under_way
    };
    let mut why = None;
    if let Some(mut wait) = under_way
        && tokio::time::timeout(WAIT, wait.changed()).await.is_err()
    {
        why = Some(Why::Camera);
    }
    let why = why.or(reachable(core, camera).err());
    let c = lock(&stills.cameras);
    let seen = c.seen.get(camera);
    let why = why.or(seen.and_then(|s| s.failed));
    match seen.and_then(|s| s.still.clone()) {
        Some(s) => Ok(Some((s, why.is_none()))),
        None if battery && !new => Ok(None),
        None => Err(why.unwrap_or(Why::Camera).error()),
    }
}

/// Whether the asker may see a camera's still now, the one check of it: a
/// person (no token of a tool, an AI assistant or another home), who may
/// control that part of the device now, for a still asked for shows the home
/// at any moment, as the command that takes one does; at a wall panel (`panel`, what a page in
/// panel mode says it is) only a camera whose card is on the screen the
/// panel shows, as Chat's stills. A person's hours and the home network are
/// judged before it, with every request ([`Auth`]).
async fn may_see(core: &Core, p: &Principal, camera: &Camera, panel: Option<&str>) -> Result<(), ApiError> {
    if !p.is_person() {
        return Err(ApiError::forbidden(
            "a camera's still is for a person's session, not a token",
        ));
    }
    let (device, part) = camera;
    {
        let m = lock(&core.model);
        if p.device_right(&m, device) < Right::Control || !sees_camera(&m, &p.home, &p.person, device, part) {
            return Err(ApiError::not_found("device"));
        }
    }
    let Some(panel) = panel else { return Ok(()) };
    let (home, panel, device) = (p.home.clone(), panel.to_owned(), device.clone());
    let shown = core
        .db
        .call(move |dbs| pictures::on_panel_screen(dbs, &home, &panel, &device))
        .await?;
    if shown.unwrap_or(true) {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "this camera is not on the screen this panel shows",
        ))
    }
}

/// How a camera part takes stills, when it takes any that can come here.
fn takes_stills(core: &Core, (device, part): &Camera) -> Result<Takes, ApiError> {
    let m = lock(&core.model);
    let d = m
        .devices
        .get(device)
        .ok_or_else(|| ApiError::not_found("device"))?;
    if d.module == crate::homes::MODULE {
        return Err(ApiError::unsupported(
            "a camera of another home: its stills stay in that home",
        ));
    }
    let camera = d
        .part_capability(part, CAPABILITY)
        .filter(|c| c.features.iter().any(|f| f == COMMAND))
        .ok_or_else(|| ApiError::unsupported(format!("part {part} is no camera that takes stills")))?;
    Ok(Takes {
        battery: d
            .info
            .parts
            .iter()
            .any(|p| p.capabilities.iter().any(|c| c.capability == "battery")),
        every: every(camera),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StillQuery {
    #[serde(default)]
    part: Option<String>,
    #[serde(default)]
    new: bool,
    #[serde(default)]
    panel: Option<String>,
}

/// `GET /devices/{id}/still`.
pub async fn device_still(
    State(core): St,
    Path(id): Path<String>,
    Query(q): Query<StillQuery>,
    req: Request,
) -> R {
    let (mut parts, _) = req.into_parts();
    let camera = (id, q.part.unwrap_or_else(|| "main".into()));
    let panel = q.panel.as_deref();
    let Auth(p) = Auth::from_request_parts(&mut parts, &core).await?;
    may_see(&core, &p, &camera, panel).await?;
    let takes = takes_stills(&core, &camera)?;
    let got = look(&core, &camera, takes, q.new).await;
    // The camera may have taken its time: a session ended meanwhile, or a
    // right that went, gets nothing.
    let Auth(p) = Auth::from_request_parts(&mut parts, &core).await?;
    may_see(&core, &p, &camera, panel).await?;
    let Some((still, answering)) = got? else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    let len = still.jpeg.len() as u64;
    let mut r = pictures::served(Body::from(still.jpeg), "image/jpeg", len);
    let h = r.headers_mut();
    h.insert(
        "x-still-taken",
        HeaderValue::from_str(&format_rfc3339(still.at_ms)).map_err(|e| ApiError::internal(e.to_string()))?,
    );
    h.insert(header::AGE, HeaderValue::from(still.at.elapsed().as_secs()));
    h.insert(
        "x-still-answering",
        HeaderValue::from_static(if answering { "true" } else { "false" }),
    );
    Ok(r)
}

#[cfg(test)]
mod tests;
