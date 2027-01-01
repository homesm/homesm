//! homesm-camera: the camera module (id `camera`): Reolink cameras and
//! doorbells through Reolink's HTTP API, any ONVIF Profile S or T camera,
//! and any camera by the address of its still picture or of its video
//! stream (`docs/modules/camera.md`).
//!
//! Cameras are found with WS-Discovery or added by address, with a user
//! name and password of the camera, and kept in `cameras.json` (the logins
//! in `secrets.json`, mode 0600). Each camera gets a task that describes it,
//! keeps one ONVIF pull point open for its motion, person, vehicle and
//! animal detections and its doorbell, and sends its commands (a Reolink
//! camera's spotlight and siren). The stream addresses are reported for
//! other programs. A still picture (`camera.snapshot`) is kept in memory
//! and served on this machine only, at the address that is the command's
//! result (`pictures.rs`); no video passes through this module. A camera
//! added by its picture or stream address tells nothing: it is checked for
//! a connection on an exact timer, and its picture is taken when asked
//! (`address.rs`).

mod address;
#[cfg(test)]
mod broken_tests;
mod camera;
mod digest;
mod discovery;
mod http;
mod onvif;
mod reolink;
mod soap;
mod store;
mod tls;
mod url;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use homesm_base::Data;
use homesm_modkit::{Args, Notifier, Reply, Request};
use homesm_protocol::{
    Choice, CommandParams, Health, HealthState, ModuleInfo, RpcError, SetupFlow, SetupStartParams, SetupStep,
    SetupStepParams, Step, code, connects, purpose,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::camera::{FromCamera, Task, ToCamera};
use crate::discovery::Found;
use crate::reolink::Reolink;
use crate::store::{Api, Camera, Family, Login, Picture, Secrets, Seen, Store};
use crate::tls::Expect;
use crate::url::{MAX_URL, Url};

/// Cameras at most.
const MAX_CAMERAS: usize = 32;
/// Commands queued for one camera's task, at most.
const CAMERA_QUEUE: usize = 16;
/// Notes from the cameras' tasks and from searches, at most.
const EVENTS: usize = 64;
/// Open set-up conversations, at most; and how long one lasts.
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
/// How long a search listens for answers (`--discovery-ms`).
const DISCOVERY: Duration = Duration::from_secs(3);
/// The longest user name and password taken, in characters.
const MAX_USER: usize = 64;
const MAX_PASSWORD: usize = 128;
/// The longest a siren sounds for one command.
const MAX_SIREN_MS: i64 = 30 * 60 * 1000;
/// How often a camera added by its address is checked for a connection
/// (`--check-ms`).
const CHECK_EVERY: Duration = Duration::from_secs(5 * 60);

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("camera", "Cameras", env!("CARGO_PKG_VERSION"))
        .offers(&["setup", "remove"])
        .setup(vec![SetupFlow::new("add", "Add a camera").purpose(purpose::ADD)])
        .connects(&[connects::LAN])
        .brands(&[
            "Reolink",
            "ONVIF",
            "Hikvision",
            "Dahua",
            "Amcrest",
            "Axis",
            "TP-Link Tapo",
            "IP camera",
            "RTSP",
            "MJPEG",
        ])
}

/// The module's own options, after the kit's.
#[derive(Debug, Clone)]
struct Options {
    /// How long a search listens.
    discovery: Duration,
    /// Where searches go: WS-Discovery's group, or one address in tests.
    discovery_to: SocketAddr,
    /// The ports Reolink's API is tried on, HTTPS and HTTP, for a camera
    /// whose address has none (`--reolink-ports`, for tests).
    reolink_ports: (u16, u16),
    /// How often a camera added by its address is checked for a connection
    /// (`--check-ms`, for tests).
    check_every: Duration,
}

impl Options {
    fn parse(rest: &[String]) -> Options {
        let val = |name: &str| {
            rest.iter()
                .position(|a| a == name)
                .and_then(|i| rest.get(i + 1))
                .cloned()
        };
        Options {
            discovery: val("--discovery-ms")
                .and_then(|v| v.parse().ok())
                .map(Duration::from_millis)
                .unwrap_or(DISCOVERY),
            discovery_to: val("--discovery-to")
                .and_then(|v| v.parse().ok())
                .unwrap_or(SocketAddr::V4(discovery::GROUP)),
            reolink_ports: val("--reolink-ports")
                .and_then(|v| {
                    let (a, b) = v.split_once(',')?;
                    Some((a.parse().ok()?, b.parse().ok()?))
                })
                .unwrap_or((443, 80)),
            check_every: val("--check-ms")
                .and_then(|v| v.parse().ok())
                .filter(|ms| *ms > 0)
                .map(Duration::from_millis)
                .unwrap_or(CHECK_EVERY),
        }
    }
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("camera");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let opts = Options::parse(&args.rest);
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let mut m = Module::new(dir, notifier, opts);
        m.start();
        m.run(requests).await;
    });
    let result = runner.run(&args).await;
    // The module's own task ends on `shutdown`; it is waited for, so that
    // the cameras are unsubscribed and logged out of.
    if tokio::time::timeout(Duration::from_secs(6), task).await.is_err() {
        tracing::debug!("the module's task did not end in time");
    }
    result
}

/// Where a camera to add is.
#[derive(Debug, Clone)]
struct Target {
    host: String,
    port: Option<u16>,
    /// The device service WS-Discovery gave.
    device: Option<Url>,
    title: String,
}

/// A camera that answered with the login, ready to add.
#[derive(Debug)]
struct Probed {
    cam: Camera,
    login: Login,
    /// A Reolink camera whose RTSP or ONVIF is off: its ports as they are,
    /// to turn them on if the person agrees.
    ports_off: Option<Value>,
    /// The name the person gave a camera added by its address.
    name: Option<String>,
    /// What the person should know of it once it is added.
    note: Option<String>,
}

enum Event {
    Found {
        flow: String,
        found: Vec<Found>,
    },
    Probed {
        flow: String,
        result: Result<Box<Probed>, String>,
    },
    PortsOn {
        flow: String,
        result: Result<Box<Probed>, String>,
    },
}

#[derive(Debug)]
enum FlowState {
    Searching,
    Pick(Vec<Found>),
    /// A found camera: its login.
    Login(Target),
    /// An address and a login.
    Address,
    /// The address of a picture or a stream, and a login.
    ByUrl,
    /// Connecting; on a refusal, back to the step that led here.
    Probing(Back),
    /// A Reolink camera with RTSP or ONVIF off: turn them on?
    Ports(Box<Probed>),
}

/// Where a set-up goes back to when connecting failed.
#[derive(Debug)]
enum Back {
    /// A camera that was found: its login.
    Login(Target),
    /// A camera entered by its address.
    Address,
    /// A camera entered by its picture or stream address, with what was
    /// entered.
    ByUrl(Box<address::Form>),
}

struct Flow {
    at: Instant,
    state: FlowState,
}

struct Handle {
    tx: mpsc::Sender<ToCamera>,
    task: JoinHandle<()>,
    online: Arc<AtomicBool>,
}

struct Module {
    notifier: Notifier,
    dir: PathBuf,
    opts: Options,
    store: Store,
    secrets: Secrets,
    broken: Option<String>,
    cameras: HashMap<String, Handle>,
    /// What keeps cameras from working fully, by camera.
    problems: HashMap<String, String>,
    up_tx: mpsc::Sender<FromCamera>,
    up_rx: mpsc::Receiver<FromCamera>,
    events_tx: mpsc::Sender<Event>,
    events_rx: mpsc::Receiver<Event>,
    flows: HashMap<String, Flow>,
    /// The still pictures the cameras took, served on this machine.
    pictures: homesm_modkit::pictures::Pictures,
}

/// The id a person picked: `{"choice": id}`, or `id`, `value`.
fn picked(input: &serde_json::Map<String, Value>) -> Option<String> {
    ["choice", "id", "value"]
        .iter()
        .find_map(|k| input.get(*k).and_then(Value::as_str).map(str::to_owned))
}

fn progress(text: &str) -> Step {
    Step::progress("Cameras", Some(text.into()), 0.0)
}

fn login_fields() -> (Value, Value) {
    (
        json!({
            "type": "string", "title": "User name", "minLength": 1, "maxLength": MAX_USER, "default": "admin",
            "description": "A user of the camera; for Reolink, the one you sign in to its app with"
        }),
        json!({ "type": "string", "title": "Password", "format": "password", "maxLength": MAX_PASSWORD }),
    )
}

fn login_step(title: &str, text: Option<String>) -> Step {
    let (user, password) = login_fields();
    Step::form(
        title,
        Some(text.unwrap_or_else(|| {
            "The camera's user name and password. They are kept only in this module's files.".into()
        })),
        json!({
            "type": "object",
            "required": ["user", "password"],
            "order": ["user", "password"],
            "properties": { "user": user, "password": password }
        }),
    )
}

fn address_step(text: Option<String>) -> Step {
    let (user, password) = login_fields();
    Step::form(
        "The camera's address",
        Some(text.unwrap_or_else(|| {
            "Its IP address or name, with :port when its web or ONVIF port is not the usual one; and its user name and password."
                .into()
        })),
        json!({
            "type": "object",
            "required": ["address", "user", "password"],
            "order": ["address", "user", "password"],
            "properties": {
                "address": {
                    "type": "string", "title": "Address", "minLength": 1, "maxLength": 259,
                    "description": "Such as 192.168.1.20 or 192.168.1.30:8000"
                },
                "user": user,
                "password": password
            }
        }),
    )
}

/// The form for a camera by its picture or stream address, with what was
/// entered before (never the password).
fn url_step(text: Option<String>, given: &serde_json::Map<String, Value>) -> Step {
    let field = |mut f: Value, key: &str| {
        if let Some(v) = given.get(key) {
            f["default"] = v.clone();
        }
        f
    };
    Step::form(
        "A camera by its address",
        Some(text.unwrap_or_else(|| {
            "The address of its still picture, of its video stream, or both. The picture is fetched once now; \
             the address and the login are kept only in this module's files."
                .into()
        })),
        json!({
            "type": "object",
            "order": ["picture", "stream", "user", "password", "check_certificate", "name"],
            "properties": {
                "picture": field(json!({
                    "type": "string", "title": "Picture address", "maxLength": MAX_URL,
                    "description": "Where the camera gives a still JPEG picture, such as http://192.168.1.40/snapshot.jpg"
                }), "picture"),
                "stream": field(json!({
                    "type": "string", "title": "Stream address", "maxLength": MAX_URL,
                    "description": "Its video for other programs: RTSP, RTSPS, or HTTP for MJPEG or HLS, such as rtsp://192.168.1.40:554/stream1"
                }), "stream"),
                "user": field(json!({
                    "type": "string", "title": "User name", "maxLength": MAX_USER,
                    "description": "When the camera asks for one for its picture"
                }), "user"),
                "password": { "type": "string", "title": "Password", "format": "password", "maxLength": MAX_PASSWORD },
                "check_certificate": field(json!({
                    "type": "boolean", "title": "Check the certificate", "default": true,
                    "description": "For an https picture address: on, an authority this machine trusts must vouch for it, as for a website; off, the camera's own certificate is taken now, and only that one later"
                }), "check_certificate"),
                "name": field(json!({
                    "type": "string", "title": "Name", "maxLength": address::MAX_NAME,
                    "description": "Optional, such as Porch"
                }), "name")
            }
        }),
    )
}

/// Finds out whether what was entered for a camera by its address works:
/// its picture fetched once, its stream's host and port accepting a
/// connection.
async fn probe_url(form: address::Form) -> Result<Box<Probed>, String> {
    let checked = address::check(&form).await?;
    let picture = form.picture.as_ref().map(|u| Picture {
        https: u.https,
        checked: u.https && form.checked,
        certificate: checked.certificate,
    });
    let cam = Camera {
        id: String::new(),
        family: Family::Url,
        host: form.host(),
        api: None,
        onvif_port: 0,
        onvif_path: String::new(),
        picture,
        seen: Seen {
            stream: form.stream.as_ref().map(|s| s.shown.clone()),
            ..Seen::default()
        },
    };
    let note = checked.basic_in_clear.then(|| {
        "The camera asks for its password in the clear (HTTP Basic), and its address is not HTTPS: \
         the password crosses the home network readable each time a picture is taken."
            .to_owned()
    });
    let login = Login {
        user: form.user,
        password: form.password,
        picture: form.picture.map(|u| u.to_string()),
    };
    Ok(Box::new(Probed {
        cam,
        login,
        ports_off: None,
        name: form.name,
        note,
    }))
}

/// A text with its first letter in capitals.
fn capital(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

fn ports_step(p: &Probed) -> Step {
    let off: Vec<&str> = [
        ("RTSP", p.cam.seen.stream.is_none()),
        ("ONVIF", p.cam.seen.no_events.is_some()),
    ]
    .into_iter()
    .filter_map(|(n, off)| off.then_some(n))
    .collect();
    Step::choice(
        format!("Turn on {} on the camera?", off.join(" and ")),
        Some(
            "The camera reports motion through ONVIF, and other programs play its video through RTSP. \
             This changes the camera's network settings, as its app would."
                .into(),
        ),
        vec![
            Choice::new("turn_on", format!("Turn on {}", off.join(" and "))),
            Choice::new("leave", "Leave them off").text("The camera is added without what they give"),
        ],
    )
}

/// A login from a form: the user name and password, within their limits.
fn login_from(input: &serde_json::Map<String, Value>) -> Result<Login, String> {
    let user = input
        .get("user")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    let password = input.get("password").and_then(Value::as_str).unwrap_or_default();
    if user.is_empty() || user.chars().count() > MAX_USER {
        return Err(format!("A user name of 1 to {MAX_USER} characters is needed."));
    }
    if password.chars().count() > MAX_PASSWORD {
        return Err(format!("A password has at most {MAX_PASSWORD} characters."));
    }
    Ok(Login {
        user: user.to_owned(),
        password: password.to_owned(),
        picture: None,
    })
}

/// The ports a camera's Reolink API is tried on: HTTPS first, as it keeps
/// the password off the network.
fn reolink_tries(port: Option<u16>, usual: (u16, u16)) -> Vec<(bool, u16)> {
    match port {
        Some(p) => vec![(true, p), (false, p)],
        None => vec![(true, usual.0), (false, usual.1)],
    }
}

/// The ONVIF device services a camera is tried at.
fn onvif_tries(t: &Target) -> Vec<Url> {
    if let Some(d) = &t.device {
        return vec![d.on_host(&t.host)];
    }
    let ports: Vec<u16> = match t.port {
        Some(p) => vec![p],
        None => vec![80, 8000, 8080],
    };
    ports
        .into_iter()
        .map(|p| Url::http(&t.host, p, "/onvif/device_service"))
        .collect()
}

/// Finds out what answers at `t` with `login`: Reolink's API first, then
/// ONVIF. A camera that refuses the login is not tried another way.
async fn probe(t: Target, login: Login, usual: (u16, u16)) -> Result<Box<Probed>, String> {
    let host = t.host.clone();
    for (https, port) in reolink_tries(t.port, usual) {
        let (expect, slot) = if https {
            let (e, s) = Expect::learn();
            (Some(e), Some(s))
        } else {
            (None, None)
        };
        let base = Url {
            https,
            host: host.clone(),
            port,
            path: "/".into(),
        };
        let mut api = Reolink::new(base, expect, &login.user, &login.password);
        match api.login().await {
            Ok(()) => {}
            Err(reolink::ReoError::Login(_)) => {
                return Err("The camera refused the user name or password.".into());
            }
            Err(e) => {
                tracing::debug!("{host}:{port}: not Reolink's API: {e}");
                continue;
            }
        }
        let certificate = slot.as_ref().and_then(tls::seen);
        if https && certificate.is_none() {
            return Err("The camera's certificate could not be read.".into());
        }
        let mut cam = Camera {
            id: String::new(),
            family: Family::Reolink,
            host: host.clone(),
            api: Some(Api {
                https,
                port,
                certificate,
            }),
            onvif_port: 8000,
            onvif_path: "/onvif/device_service".into(),
            picture: None,
            seen: Seen::default(),
        };
        // The same login serves the description, and is ended after it:
        // the camera's task logs in again for itself.
        let conn = camera::connect_reolink(&cam, api, &login)
            .await
            .map_err(|f| match f {
                camera::Failure::Unreachable(why) => format!("The camera did not answer as expected: {why}."),
                camera::Failure::Refused => "The camera refused the user name or password.".into(),
                camera::Failure::Certificate => {
                    "The camera changed its certificate while it was added.".into()
                }
            })?;
        if let Some(mut r) = conn.reolink {
            r.logout().await;
        }
        let ports = conn.ports.unwrap_or_default();
        cam.onvif_port = ports.onvif;
        cam.seen = conn.seen;
        cam.id = store::camera_id(Family::Reolink, cam.seen.mac.as_deref(), &cam.seen.serial, &host)
            .ok_or("The camera tells neither its MAC address nor its serial number.")?;
        let ports_off = (!ports.rtsp_on || !ports.onvif_on).then_some(ports.raw);
        return Ok(Box::new(Probed {
            cam,
            login,
            ports_off,
            name: None,
            note: None,
        }));
    }
    let mut last = String::from("nothing answered");
    for device in onvif_tries(&t) {
        match camera::connect_onvif(device.clone(), &login).await {
            Ok(conn) => {
                let endpoint = device.to_string();
                let seen = conn.seen;
                let id = store::camera_id(Family::Onvif, seen.mac.as_deref(), &seen.serial, &endpoint)
                    .ok_or("The camera tells neither its MAC address nor its serial number.")?;
                let cam = Camera {
                    id,
                    family: Family::Onvif,
                    host: host.clone(),
                    api: None,
                    onvif_port: device.port,
                    onvif_path: device.path.clone(),
                    picture: None,
                    seen,
                };
                return Ok(Box::new(Probed {
                    cam,
                    login,
                    ports_off: None,
                    name: None,
                    note: None,
                }));
            }
            Err(camera::Failure::Refused) => {
                return Err("The camera refused the user name or password.".into());
            }
            Err(camera::Failure::Certificate) => last = "the certificate changed".into(),
            Err(camera::Failure::Unreachable(why)) => {
                tracing::debug!("{device}: {why}");
                last = why;
            }
        }
    }
    Err(format!(
        "No camera answered at {host} with Reolink's API or ONVIF ({last})."
    ))
}

impl Module {
    fn new(dir: PathBuf, notifier: Notifier, opts: Options) -> Module {
        let (store, secrets, broken) = match store::load(&dir) {
            Ok((s, k)) => (s, k, None),
            Err(e) => (Store::default(), Secrets::default(), Some(e)),
        };
        let (up_tx, up_rx) = mpsc::channel(EVENTS);
        let (events_tx, events_rx) = mpsc::channel(EVENTS);
        Module {
            notifier,
            dir,
            opts,
            store,
            secrets,
            broken,
            cameras: HashMap::new(),
            problems: HashMap::new(),
            up_tx,
            up_rx,
            events_tx,
            events_rx,
            flows: HashMap::new(),
            pictures: homesm_modkit::pictures::Pictures::default(),
        }
    }

    fn start(&mut self) {
        for c in self.store.cameras.clone() {
            self.spawn(c, None);
        }
        if let Some(why) = &self.broken {
            tracing::warn!("{why}");
        }
        tracing::info!("{} cameras", self.cameras.len());
        self.notifier.health(self.health());
    }

    fn health(&self) -> Health {
        let (state, detail) = if let Some(why) = &self.broken {
            (
                HealthState::Degraded,
                Some(format!("{why}; fix or remove the file, then restart the module")),
            )
        } else if !self.problems.is_empty() {
            let mut p: Vec<&str> = self.problems.values().map(String::as_str).collect();
            p.sort_unstable();
            let mut text = p.join("; ");
            if text.len() > 480 {
                text = text.chars().take(470).collect::<String>() + "…";
            }
            (HealthState::Degraded, Some(text))
        } else {
            (HealthState::Ok, None)
        };
        Health::new(state).detail(detail)
    }

    /// Starts a camera's task; `suggested` is the name the person gave a
    /// camera just added.
    fn spawn(&mut self, cam: Camera, suggested: Option<String>) {
        let login = match self.secrets.logins.get(&cam.id) {
            Some(l) => l.clone(),
            // A camera by its stream's address alone needs no login.
            None if cam.family == Family::Url && cam.picture.is_none() => Login::default(),
            None => {
                let what = if cam.family == Family::Url {
                    "no picture address"
                } else {
                    "no user name and password"
                };
                self.problems
                    .insert(cam.id.clone(), format!("{} has {what}: add it again", cam.host));
                return;
            }
        };
        let (tx, rx) = mpsc::channel(CAMERA_QUEUE);
        let online = Arc::new(AtomicBool::new(false));
        let id = cam.id.clone();
        let task = Task {
            cam,
            login,
            notifier: self.notifier.clone(),
            pictures: self.pictures.clone(),
            up: self.up_tx.clone(),
            online: online.clone(),
            suggested,
            check_every: self.opts.check_every,
        };
        let task = tokio::spawn(task.run(rx));
        self.cameras.insert(id, Handle { tx, task, online });
    }

    fn save(&self) {
        if self.broken.is_some() {
            return;
        }
        if let Err(e) = store::save(&self.dir, &self.store) {
            tracing::warn!("writing {} failed: {e}", store::FILE);
        }
        if let Err(e) = store::save_secrets(&self.dir, &self.secrets) {
            tracing::warn!("writing {} failed: {e}", store::SECRETS);
        }
    }

    async fn run(&mut self, mut requests: mpsc::Receiver<Request>) {
        loop {
            tokio::select! {
                r = requests.recv() => match r {
                    Some(r) => {
                        if self.handle(r) {
                            break;
                        }
                    }
                    None => break,
                },
                Some(u) = self.up_rx.recv() => self.on_camera(u),
                Some(e) = self.events_rx.recv() => self.event(e),
            }
        }
        for h in self.cameras.values() {
            let _ = h.tx.try_send(ToCamera::Stop);
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        for (_, h) in self.cameras.drain() {
            if tokio::time::timeout_at(deadline, h.task).await.is_err() {
                tracing::debug!("a camera's task did not end in time");
            }
        }
        tracing::info!("stopped");
    }

    /// Answers a request. Returns true on shutdown.
    fn handle(&mut self, req: Request) -> bool {
        match req {
            Request::Command { params, reply } => {
                let _ = reply.send(self.command(params));
            }
            Request::OperationStart { reply, .. } => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "the camera module has no long operations",
                )));
            }
            Request::OperationCancel { reply, .. } => {
                let _ = reply.send(Ok(()));
            }
            Request::SetupStart { params, reply } => {
                let _ = reply.send(self.setup_start(params));
            }
            Request::SetupStep { params, reply } => self.setup_step(params, reply),
            Request::RemoveDevice { device, reply } => {
                let _ = reply.send(self.remove(&device));
            }
            Request::Backup { folder, reply } => {
                let r = homesm_modkit::copy_for_backup(&self.dir, &folder)
                    .map_err(|e| RpcError::new(code::INTERNAL, format!("backup failed: {e}")));
                let _ = reply.send(r);
            }
            Request::Shutdown { reason } => {
                tracing::info!("shutting down ({reason:?})");
                return true;
            }
            other => other.refuse(),
        }
        false
    }

    /// Checks a command at once and hands it to the camera's task.
    fn command(&mut self, p: CommandParams) -> Result<(), RpcError> {
        let cam = self
            .store
            .cameras
            .iter()
            .find(|c| c.id == p.device)
            .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no camera {}", p.device)))?;
        let by_url = cam.family == Family::Url;
        check(&cam.seen, by_url && cam.picture.is_none(), &p)?;
        if p.deadline_ms == 0 {
            return Err(RpcError::new(code::DEADLINE_PASSED, "the deadline has passed"));
        }
        let h = self
            .cameras
            .get(&p.device)
            .ok_or_else(|| RpcError::new(code::NOT_READY, "the camera has no login: add it again"))?;
        // A camera by its address is checked only every few minutes: a
        // picture asked for is tried whatever the last check found.
        if !by_url && !h.online.load(Ordering::Relaxed) {
            return Err(RpcError::new(code::NOT_READY, "the camera cannot be reached"));
        }
        h.tx.try_send(ToCamera::Command {
            params: Box::new(p),
            at: Instant::now(),
        })
        .map_err(|_| RpcError::new(code::BUSY, "the camera is busy; try again"))
    }

    fn remove(&mut self, id: &str) -> Result<(), RpcError> {
        if !self.store.cameras.iter().any(|c| c.id == id) {
            return Err(RpcError::new(code::UNKNOWN_DEVICE, format!("no camera {id}")));
        }
        self.stop_camera(id);
        self.store.cameras.retain(|c| c.id != id);
        self.secrets.logins.remove(id);
        self.problems.remove(id);
        self.save();
        self.notifier.removed(id);
        self.notifier.health(self.health());
        tracing::info!("removed {id}");
        Ok(())
    }

    /// Stops a camera's task, which unsubscribes and logs out on its way.
    fn stop_camera(&mut self, id: &str) {
        if let Some(h) = self.cameras.remove(id) {
            let _ = h.tx.try_send(ToCamera::Stop);
            let mut task = h.task;
            tokio::spawn(async move {
                if tokio::time::timeout(Duration::from_secs(5), &mut task)
                    .await
                    .is_err()
                {
                    task.abort();
                }
            });
        }
    }

    fn on_camera(&mut self, u: FromCamera) {
        match u {
            FromCamera::Seen { id, seen } => {
                if let Some(c) = self.store.cameras.iter_mut().find(|c| c.id == id)
                    && c.seen != *seen
                {
                    c.seen = *seen;
                    self.save();
                }
            }
            FromCamera::Problem { id, problem } => {
                // A camera removed meanwhile has no problems.
                if !self.cameras.contains_key(&id) {
                    return;
                }
                match problem {
                    Some(p) => self.problems.insert(id, p),
                    None => self.problems.remove(&id),
                };
                // The kit sends the health only when it changed.
                self.notifier.health(self.health());
            }
        }
    }

    fn event(&mut self, e: Event) {
        match e {
            Event::Found { flow, found } => {
                let Some(f) = self.flows.get(&flow) else { return };
                if !matches!(f.state, FlowState::Searching) {
                    return;
                }
                let step = self.pick_step(&found, None);
                self.set_state(&flow, FlowState::Pick(found));
                self.notifier.setup_updated(SetupStep::new(flow, step));
            }
            Event::Probed { flow, result } | Event::PortsOn { flow, result } => {
                if !self
                    .flows
                    .get(&flow)
                    .is_some_and(|f| matches!(f.state, FlowState::Probing(_)))
                {
                    return;
                }
                let back = match self.flows.get_mut(&flow).map(|f| &mut f.state) {
                    Some(FlowState::Probing(b)) => std::mem::replace(b, Back::Address),
                    _ => Back::Address,
                };
                let step = match (result, back) {
                    (Err(why), Back::Login(t)) => {
                        self.set_state(&flow, FlowState::Login(t));
                        login_step("The camera's login", Some(why))
                    }
                    (Err(why), Back::Address) => {
                        self.set_state(&flow, FlowState::Address);
                        address_step(Some(why))
                    }
                    (Err(why), Back::ByUrl(form)) => {
                        self.set_state(&flow, FlowState::ByUrl);
                        url_step(Some(why), &form.defaults())
                    }
                    (Ok(p), _) if p.ports_off.is_some() => {
                        let step = ports_step(&p);
                        self.set_state(&flow, FlowState::Ports(p));
                        step
                    }
                    (Ok(p), _) => {
                        self.flows.remove(&flow);
                        self.add(*p)
                    }
                };
                self.notifier.setup_updated(SetupStep::new(flow, step));
            }
        }
    }

    /// The id of a camera added by its address: the one already here with
    /// the same picture address (or the same stream, for a camera without
    /// one), or a new random one. It says nothing of the address, whose
    /// query may carry a password.
    fn url_id(&self, cam: &Camera, login: &Login) -> String {
        self.store
            .cameras
            .iter()
            .find(|c| {
                c.family == Family::Url
                    && match &login.picture {
                        Some(p) => self.secrets.logins.get(&c.id).and_then(|l| l.picture.as_ref()) == Some(p),
                        None => c.picture.is_none() && c.seen.stream == cam.seen.stream,
                    }
            })
            .map(|c| c.id.clone())
            .unwrap_or_else(|| format!("url_{}", homesm_base::ids::random(12)))
    }

    /// Adds a camera, or gives one already here its new address and login.
    fn add(&mut self, p: Probed) -> Step {
        let Probed {
            mut cam,
            login,
            name,
            note,
            ..
        } = p;
        if cam.family == Family::Url && cam.id.is_empty() {
            cam.id = self.url_id(&cam, &login);
        }
        let title = if let Some(n) = &name {
            n.clone()
        } else if !cam.seen.name.is_empty() {
            cam.seen.name.clone()
        } else if !cam.seen.model.is_empty() {
            cam.seen.model.clone()
        } else if cam.family == Family::Url {
            format!("the camera at {}", cam.host)
        } else {
            cam.host.clone()
        };
        let id = cam.id.clone();
        let here = self.store.cameras.iter().position(|c| c.id == id);
        if here.is_none() && self.store.cameras.len() >= MAX_CAMERAS {
            return Step::error(
                "No more cameras",
                Some(format!("This module serves at most {MAX_CAMERAS} cameras.")),
            );
        }
        self.stop_camera(&id);
        match here {
            Some(i) => self.store.cameras[i] = cam.clone(),
            None => self.store.cameras.push(cam.clone()),
        }
        // A camera by its stream alone has no login to keep.
        if cam.family == Family::Url && cam.picture.is_none() {
            self.secrets.logins.remove(&id);
        } else {
            self.secrets.logins.insert(id.clone(), login);
        }
        self.problems.remove(&id);
        self.save();
        self.spawn(cam, name);
        self.notifier.health(self.health());
        tracing::info!("added {id}");
        if here.is_some() {
            let text = match note {
                Some(n) => format!("It has its new address and login. {n}"),
                None => "It has its new address and login.".into(),
            };
            Step::done(format!("{} is already here", capital(&title)), Some(text))
        } else {
            Step::done(format!("Added {title}"), note)
        }
    }

    fn pick_step(&self, found: &[Found], text: Option<&str>) -> Step {
        let mut choices: Vec<Choice> = found
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let here = self
                    .store
                    .cameras
                    .iter()
                    .any(|c| c.family != Family::Url && c.host == f.device.host);
                let title = [f.name.as_str(), f.hardware.as_str()]
                    .into_iter()
                    .find(|s| !s.is_empty())
                    .unwrap_or("Camera")
                    .to_owned();
                let model = if f.hardware.is_empty() || f.hardware == title {
                    String::new()
                } else {
                    format!("{}, ", f.hardware)
                };
                Choice::new(format!("c{i}"), title).text(format!(
                    "{model}{}{}",
                    f.device.host,
                    if here { ", already added" } else { "" }
                ))
            })
            .collect();
        choices.push(
            Choice::new("address", "Enter an address")
                .text("For a camera that was not found, or whose ONVIF is off"),
        );
        choices.push(
            Choice::new("url", "Enter a picture or stream address").text(
                "For any other camera: where it gives a still picture, or its video for other programs",
            ),
        );
        let text = text.map(str::to_owned).or_else(|| {
            Some(match found.len() {
                0 => "No camera answered WS-Discovery on this network.".to_owned(),
                1 => "One camera answered.".to_owned(),
                n => format!("{n} cameras answered."),
            })
        });
        Step::choice("Which camera?", text, choices)
    }

    fn open(&mut self, state: FlowState) -> String {
        self.flows.retain(|_, f| f.at.elapsed() < FLOW_TTL);
        if self.flows.len() >= MAX_FLOWS
            && let Some(oldest) = self
                .flows
                .iter()
                .min_by_key(|(_, f)| f.at)
                .map(|(k, _)| k.clone())
        {
            self.flows.remove(&oldest);
        }
        let id = format!("f_{}", homesm_base::ids::random(10));
        self.flows.insert(
            id.clone(),
            Flow {
                at: Instant::now(),
                state,
            },
        );
        id
    }

    fn set_state(&mut self, flow_id: &str, state: FlowState) {
        if let Some(f) = self.flows.get_mut(flow_id) {
            f.state = state;
            f.at = Instant::now();
        }
    }

    fn setup_start(&mut self, p: SetupStartParams) -> Result<SetupStep, RpcError> {
        if p.flow != "add" {
            return Err(RpcError::new(
                code::INVALID_PARAMS,
                format!("no set-up flow {}: add", p.flow),
            ));
        }
        if let Some(why) = &self.broken {
            return Ok(SetupStep::new(
                format!("f_{}", homesm_base::ids::random(10)),
                Step::error("The list of cameras cannot be read", Some(why.clone())),
            ));
        }
        let flow_id = self.open(FlowState::Searching);
        let (tx, to, wait) = (
            self.events_tx.clone(),
            self.opts.discovery_to,
            self.opts.discovery,
        );
        let flow = flow_id.clone();
        tokio::spawn(async move {
            let found = match discovery::search(to, wait).await {
                Ok(f) => f,
                Err(e) => {
                    tracing::warn!("the WS-Discovery search failed: {e}");
                    Vec::new()
                }
            };
            let _ = tx.send(Event::Found { flow, found }).await;
        });
        Ok(SetupStep::new(
            flow_id,
            progress("Asking the network for cameras for a few seconds."),
        ))
    }

    fn start_probe(&mut self, flow_id: &str, target: Target, login: Login, found: bool) -> Step {
        let back = if found {
            Back::Login(target.clone())
        } else {
            Back::Address
        };
        self.set_state(flow_id, FlowState::Probing(back));
        let (tx, usual) = (self.events_tx.clone(), self.opts.reolink_ports);
        let flow = flow_id.to_owned();
        tokio::spawn(async move {
            let result = probe(target, login, usual).await;
            let _ = tx.send(Event::Probed { flow, result }).await;
        });
        progress("Connecting to the camera.")
    }

    fn setup_step(&mut self, p: SetupStepParams, reply: Reply<SetupStep>) {
        let flow_id = p.flow_id.clone();
        let Some(flow) = self.flows.get_mut(&flow_id) else {
            let _ = reply.send(Ok(SetupStep::new(
                flow_id,
                Step::error(
                    "This conversation has ended",
                    Some("Start it again from the module's page.".into()),
                ),
            )));
            return;
        };
        let state = std::mem::replace(&mut flow.state, FlowState::Probing(Back::Address));
        let step = match state {
            FlowState::Searching => {
                self.set_state(&flow_id, FlowState::Searching);
                progress("Still looking.")
            }
            FlowState::Probing(back) => {
                self.set_state(&flow_id, FlowState::Probing(back));
                progress("Connecting to the camera.")
            }
            FlowState::Pick(found) => match picked(&p.input) {
                Some(c) if c == "address" => {
                    self.set_state(&flow_id, FlowState::Address);
                    address_step(None)
                }
                Some(c) if c == "url" => {
                    self.set_state(&flow_id, FlowState::ByUrl);
                    url_step(None, &serde_json::Map::new())
                }
                Some(c) => match c
                    .strip_prefix('c')
                    .and_then(|i| i.parse::<usize>().ok())
                    .and_then(|i| found.get(i))
                {
                    Some(f) => {
                        let target = Target {
                            host: f.device.host.clone(),
                            port: Some(f.device.port),
                            device: Some(f.device.clone()),
                            title: f.name.clone(),
                        };
                        let title = if target.title.is_empty() {
                            "The camera's login".to_owned()
                        } else {
                            format!("{}'s login", target.title)
                        };
                        self.set_state(&flow_id, FlowState::Login(target));
                        login_step(&title, None)
                    }
                    None => {
                        let step = self.pick_step(&found, Some("Pick one of the list."));
                        self.set_state(&flow_id, FlowState::Pick(found));
                        step
                    }
                },
                None => {
                    let step = self.pick_step(&found, Some("Pick one of the list."));
                    self.set_state(&flow_id, FlowState::Pick(found));
                    step
                }
            },
            FlowState::Login(target) => match login_from(&p.input) {
                Ok(login) => {
                    // A found camera's Reolink API is on its usual ports,
                    // whatever port its ONVIF service has.
                    let t = Target { port: None, ..target };
                    self.start_probe(&flow_id, t, login, true)
                }
                Err(why) => {
                    self.set_state(&flow_id, FlowState::Login(target));
                    login_step("The camera's login", Some(why))
                }
            },
            FlowState::Address => {
                let address = p
                    .input
                    .get("address")
                    .and_then(Value::as_str)
                    .and_then(url::host_and_port);
                match (address, login_from(&p.input)) {
                    (None, _) => {
                        self.set_state(&flow_id, FlowState::Address);
                        address_step(Some("An address such as 192.168.1.20 is needed.".into()))
                    }
                    (_, Err(why)) => {
                        self.set_state(&flow_id, FlowState::Address);
                        address_step(Some(why))
                    }
                    (Some((host, port)), Ok(login)) => {
                        let t = Target {
                            title: host.clone(),
                            host,
                            port,
                            device: None,
                        };
                        self.start_probe(&flow_id, t, login, false)
                    }
                }
            }
            FlowState::ByUrl => match address::read_form(&p.input, MAX_USER, MAX_PASSWORD) {
                Ok(form) => {
                    let text = match (form.picture.is_some(), form.stream.is_some()) {
                        (true, true) => "Fetching the picture, and connecting to the stream's address.",
                        (true, false) => "Fetching the picture.",
                        _ => "Connecting to the stream's address.",
                    };
                    self.set_state(&flow_id, FlowState::Probing(Back::ByUrl(Box::new(form.clone()))));
                    let tx = self.events_tx.clone();
                    let flow = flow_id.clone();
                    tokio::spawn(async move {
                        let result = probe_url(form).await;
                        let _ = tx.send(Event::Probed { flow, result }).await;
                    });
                    progress(text)
                }
                Err(why) => {
                    self.set_state(&flow_id, FlowState::ByUrl);
                    url_step(Some(why), &address::entered(&p.input))
                }
            },
            FlowState::Ports(probed) => match picked(&p.input).as_deref() {
                Some("turn_on") => {
                    let (tx, usual) = (self.events_tx.clone(), self.opts.reolink_ports);
                    let flow = flow_id.clone();
                    self.set_state(&flow_id, FlowState::Probing(Back::Address));
                    tokio::spawn(async move {
                        let result = turn_on_ports(*probed, usual).await;
                        let _ = tx.send(Event::PortsOn { flow, result }).await;
                    });
                    progress("Turning them on, and connecting again.")
                }
                Some("leave") => {
                    self.flows.remove(&flow_id);
                    let mut p = *probed;
                    p.ports_off = None;
                    self.add(p)
                }
                _ => {
                    let step = ports_step(&probed);
                    self.set_state(&flow_id, FlowState::Ports(probed));
                    step
                }
            },
        };
        let _ = reply.send(Ok(SetupStep::new(flow_id, step)));
    }
}

/// Turns a Reolink camera's RTSP and ONVIF on, waits for its services to
/// start, and describes it again.
async fn turn_on_ports(p: Probed, usual: (u16, u16)) -> Result<Box<Probed>, String> {
    let raw = p.ports_off.clone().unwrap_or(Value::Null);
    let mut api = camera::reolink_api(&p.cam, &p.login).ok_or("The camera's API is not known.")?;
    api.turn_on_ports(&raw)
        .await
        .map_err(|e| format!("The camera did not turn them on: {e}."))?;
    api.logout().await;
    // The camera starts the services it turned on in a few seconds.
    tokio::time::sleep(Duration::from_secs(3)).await;
    let target = Target {
        host: p.cam.host.clone(),
        port: p.cam.api.as_ref().map(|a| a.port),
        device: None,
        title: String::new(),
    };
    let mut again = probe(target, p.login, usual).await?;
    // Turned on as asked, or not: either way the camera is added now.
    again.ports_off = None;
    Ok(again)
}

/// Checks a command against what the camera can do: 1002 for a command it
/// does not have (`snapshot` for a camera added by its stream alone), 1003
/// for arguments that are missing, unknown, of the wrong type or out of
/// range.
fn check(s: &Seen, no_pictures: bool, c: &CommandParams) -> Result<(), RpcError> {
    let unsupported = |m: String| Err(RpcError::new(code::UNSUPPORTED_COMMAND, m));
    let invalid = |arg: &str, m: String| {
        Err(RpcError::new(code::INVALID_ARGUMENTS, m).with_data(json!({ "argument": arg })))
    };
    let needs: &[&str] = match (c.part.as_str(), c.capability.as_str(), c.command.as_str()) {
        ("spotlight", "onoff", "turn_on" | "turn_off" | "toggle") if s.spotlight => &[],
        ("spotlight", "level", "set_level") if s.spotlight => &["level"],
        ("siren", "siren", "start") if s.siren => &[],
        ("siren", "siren", "stop") if s.siren => &[],
        ("main", "camera", "snapshot") if no_pictures => {
            return unsupported("the camera has no picture address: it was added by its stream alone".into());
        }
        ("main", "camera", "snapshot") => &[],
        ("main", "camera", cmd) => return unsupported(format!("a camera has no command {cmd}")),
        (part, cap, cmd) => return unsupported(format!("the camera has no {cap} {cmd} on a part {part}")),
    };
    let optional: &[&str] = if c.command == "start" { &["duration"] } else { &[] };
    for name in c.args.keys() {
        if !needs.contains(&name.as_str()) && !optional.contains(&name.as_str()) {
            return invalid(name, format!("{} has no argument {name} here", c.command));
        }
    }
    for name in needs {
        if c.args.get(*name).is_none_or(Data::is_null) {
            return invalid(name, format!("{} needs the argument {name}", c.command));
        }
    }
    if let Some(v) = c.args.get("level") {
        match v {
            Data::Number(n) if n.is_finite() && (0.0..=100.0).contains(n) => {}
            _ => return invalid("level", "level is a number from 0 to 100".into()),
        }
    }
    if let Some(v) = c.args.get("duration").filter(|v| !v.is_null()) {
        let ok = v
            .as_str()
            .and_then(homesm_base::time::parse_duration)
            .is_some_and(|ms| ms > 0 && ms <= MAX_SIREN_MS);
        if !ok {
            return invalid(
                "duration",
                "duration is a time of at most 30 minutes (PT30S)".into(),
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn info_offers_one_flow() {
        let i = info();
        assert_eq!(i.id, "camera");
        assert_eq!(i.setup[0].id, "add");
    }

    #[test]
    fn options_are_read() {
        let o = Options::parse(&[
            "--discovery-ms".into(),
            "300".into(),
            "--discovery-to".into(),
            "127.0.0.1:43702".into(),
        ]);
        assert_eq!(o.discovery, Duration::from_millis(300));
        assert_eq!(o.discovery_to.port(), 43702);
        assert_eq!(Options::parse(&[]).discovery_to, SocketAddr::V4(discovery::GROUP));
        assert_eq!(Options::parse(&[]).reolink_ports, (443, 80));
        assert_eq!(
            Options::parse(&["--reolink-ports".into(), "4443,4080".into()]).reolink_ports,
            (4443, 4080)
        );
    }

    fn cmd(part: &str, cap: &str, command: &str, args: &[(&str, Data)]) -> CommandParams {
        CommandParams::new("op", "reolink_ec71db123456", part, cap, command)
            .args(
                args.iter()
                    .map(|(k, v)| ((*k).to_owned(), v.clone()))
                    .collect::<BTreeMap<_, _>>(),
            )
            .cause(homesm_base::Cause::new(homesm_base::CauseBy::Person, "p"))
    }

    #[test]
    fn commands_are_checked() {
        let s = Seen {
            spotlight: true,
            siren: true,
            ..Seen::default()
        };
        assert!(check(&s, false, &cmd("spotlight", "onoff", "turn_on", &[])).is_ok());
        assert!(
            check(
                &s,
                false,
                &cmd(
                    "spotlight",
                    "level",
                    "set_level",
                    &[("level", Data::Number(40.0))]
                )
            )
            .is_ok()
        );
        assert!(check(&s, false, &cmd("siren", "siren", "start", &[])).is_ok());
        assert!(
            check(
                &s,
                false,
                &cmd(
                    "siren",
                    "siren",
                    "start",
                    &[("duration", Data::Text("PT30S".into()))]
                )
            )
            .is_ok()
        );
        let code_of = |s: &Seen, c: CommandParams| check(s, false, &c).unwrap_err().code;
        assert!(check(&s, false, &cmd("main", "camera", "snapshot", &[])).is_ok());
        assert!(check(&Seen::default(), false, &cmd("main", "camera", "snapshot", &[])).is_ok());
        assert_eq!(
            check(&Seen::default(), true, &cmd("main", "camera", "snapshot", &[]))
                .unwrap_err()
                .code,
            1002,
            "a camera by its stream alone takes no picture"
        );
        assert_eq!(code_of(&s, cmd("main", "camera", "record", &[])), 1002);
        assert_eq!(
            code_of(
                &s,
                cmd("main", "camera", "snapshot", &[("width", Data::Number(640.0))])
            ),
            1003
        );
        assert_eq!(
            code_of(&Seen::default(), cmd("spotlight", "onoff", "turn_on", &[])),
            1002
        );
        assert_eq!(code_of(&s, cmd("spotlight", "level", "set_level", &[])), 1003);
        assert_eq!(
            code_of(
                &s,
                cmd(
                    "spotlight",
                    "level",
                    "set_level",
                    &[("level", Data::Number(101.0))]
                )
            ),
            1003
        );
        assert_eq!(
            code_of(
                &s,
                cmd(
                    "spotlight",
                    "level",
                    "set_level",
                    &[
                        ("level", Data::Number(5.0)),
                        ("transition", Data::Text("PT1S".into()))
                    ]
                )
            ),
            1003
        );
        assert_eq!(
            code_of(
                &s,
                cmd("siren", "siren", "start", &[("tone", Data::Text("chime".into()))])
            ),
            1003
        );
        assert_eq!(
            code_of(
                &s,
                cmd(
                    "siren",
                    "siren",
                    "start",
                    &[("duration", Data::Text("PT2H".into()))]
                )
            ),
            1003
        );
    }

    #[test]
    fn logins_are_checked() {
        let m = |v: Value| v.as_object().cloned().unwrap();
        assert!(login_from(&m(json!({"user": "admin", "password": "pw"}))).is_ok());
        assert!(login_from(&m(json!({"user": " ", "password": "pw"}))).is_err());
        assert!(login_from(&m(json!({"user": "a", "password": "x".repeat(129)}))).is_err());
        assert_eq!(reolink_tries(None, (443, 80)), [(true, 443), (false, 80)]);
        assert_eq!(
            reolink_tries(Some(8443), (443, 80)),
            [(true, 8443), (false, 8443)]
        );
        let t = Target {
            host: "cam".into(),
            port: None,
            device: None,
            title: String::new(),
        };
        assert_eq!(onvif_tries(&t).len(), 3);
    }

    #[test]
    fn the_address_form_shows_what_was_entered_but_no_secret() {
        let given = json!({"picture": "http://cam/snap.jpg", "user": "admin", "check_certificate": false});
        let s = serde_json::to_value(url_step(Some("Why".into()), given.as_object().unwrap())).unwrap();
        let f = &s["form"];
        assert_eq!(
            f["order"],
            json!([
                "picture",
                "stream",
                "user",
                "password",
                "check_certificate",
                "name"
            ])
        );
        assert_eq!(f["properties"]["picture"]["default"], "http://cam/snap.jpg");
        assert_eq!(f["properties"]["user"]["default"], "admin");
        assert_eq!(f["properties"]["check_certificate"]["default"], false);
        assert_eq!(f["properties"]["password"]["format"], "password");
        assert!(f["properties"]["password"].get("default").is_none());
        assert!(f.get("required").is_none(), "either address will do");
        let fresh = serde_json::to_value(url_step(None, &serde_json::Map::new())).unwrap();
        assert_eq!(fresh["form"]["properties"]["check_certificate"]["default"], true);
        assert_eq!(capital("the camera at cam"), "The camera at cam");
    }

    #[test]
    fn the_check_interval_is_an_option() {
        assert_eq!(Options::parse(&[]).check_every, CHECK_EVERY);
        assert_eq!(
            Options::parse(&["--check-ms".into(), "250".into()]).check_every,
            Duration::from_millis(250)
        );
        assert_eq!(
            Options::parse(&["--check-ms".into(), "0".into()]).check_every,
            CHECK_EVERY
        );
    }
}
