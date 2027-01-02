//! One evcc: its task reads `/api/state`, keeps evcc's WebSocket open for
//! what changes, reports each loadpoint, vehicle and the site (one device:
//! its grid meter, solar meters, home batteries and the home's use each a
//! part of its own kind), and sends commands as evcc's loadpoint
//! requests, confirmed by the state evcc pushes after them. When evcc goes
//! away its devices are offline, and the task connects again after growing
//! pauses.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_base::{Cause, Data};
use homesm_modkit::local::{self, Call, Target};
use homesm_modkit::{Notifier, Reply};
use homesm_protocol::{
    Availability, CommandParams, Device, Identifier, Limits, NetworkState, OpState, Operation, Part,
    PartCapability, Reading, RpcError, Versions, code,
};
use serde_json::Value;
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::evcc::{self, State};
use crate::{checks, store};

/// `/api/state` and a WebSocket message, at most.
pub const MAX_STATE: usize = 512 * 1024;
/// Commands waiting for evcc's new state, at most.
const MAX_PENDING: usize = 16;
/// A ping when evcc sent nothing for this long (it sends every cycle), and
/// how long its pong may take.
const PING_AFTER: Duration = Duration::from_secs(120);
const PONG_WITHIN: Duration = Duration::from_secs(20);
/// Pauses before connecting again, growing with each failure.
const BACKOFF_S: [u64; 6] = [1, 2, 5, 10, 30, 60];
/// The longest deadline a command is held to.
const MAX_DEADLINE: Duration = Duration::from_secs(600);
/// An hour in ms: the core's statistics hours start at whole hours since
/// 1970, and a total's reading on the hour closes the hour before.
const HOUR_MS: i64 = 3_600_000;

type Ws = WebSocketStream<TcpStream>;
type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// The start of an evcc's device ids: `evcc_<site>_`.
pub const PREFIX: &str = "evcc_";

pub fn loadpoint_id(site: &str, index: usize) -> String {
    format!("{PREFIX}{site}_lp{}", index + 1)
}

/// The site's one device: its grid meter, solar meters, home batteries and
/// the home's use are its parts, by their keys (`grid`, `pv1`, `pv_roof`,
/// `battery1`, `home`).
pub fn site_id(site: &str) -> String {
    format!("{PREFIX}{site}_site")
}

/// The site's device's id, where the profile has any of its parts, those
/// evcc lists no more included.
pub fn site_ids(site: &str, p: &store::SiteProfile) -> Vec<String> {
    if p.is_empty() {
        Vec::new()
    } else {
        vec![site_id(site)]
    }
}

/// Solar meters and batteries kept of one evcc, each, listed or not.
pub const MAX_SITE_KEPT: usize = 2 * evcc::MAX_SITE_METERS;

/// What a part of the site is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SiteKind {
    Grid,
    Pv,
    Battery,
    Home,
}

impl SiteKind {
    /// The catalogue's kind of its part.
    pub fn kind(self) -> &'static str {
        match self {
            SiteKind::Grid => "grid_meter",
            SiteKind::Pv => "solar_inverter",
            SiteKind::Battery => "home_battery",
            SiteKind::Home => "home_meter",
        }
    }

    /// Its part's label where evcc gives it no title.
    fn label(self) -> &'static str {
        match self {
            SiteKind::Grid => "Grid",
            SiteKind::Pv => "Solar",
            SiteKind::Battery => "Battery",
            SiteKind::Home => "Home",
        }
    }
}

/// A key from evcc's own name for a meter (its configuration's reference,
/// `pv1`, `roof`): the name itself where it starts with the word of its
/// kind, else that word, `_` and the name; for an older list without names,
/// the word and its place from 1. What the protocol allows of it, at most
/// 40 characters.
pub fn meter_key(word: &str, name: &str, index: usize) -> String {
    let slug: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-') {
                c
            } else {
                '_'
            }
        })
        .take(40)
        .collect();
    if slug.is_empty() {
        format!("{word}{}", index + 1)
    } else if slug.starts_with(word) {
        slug
    } else {
        format!("{word}_{slug}")
    }
}

/// The site's meters, batteries and home evcc lists now, each with its key.
pub fn site_list(v: &evcc::SiteValues) -> Vec<(String, SiteKind, &evcc::Meter)> {
    let mut out: Vec<(String, SiteKind, &evcc::Meter)> = Vec::new();
    if let Some(g) = &v.grid {
        out.push(("grid".into(), SiteKind::Grid, g));
    }
    for (word, kind, list) in [
        ("pv", SiteKind::Pv, &v.pv),
        ("battery", SiteKind::Battery, &v.battery),
    ] {
        for (i, m) in list.iter().enumerate() {
            let mut key = meter_key(word, &m.name, i);
            // Two of one name: the second is told apart by its place.
            if out.iter().any(|(k, _, _)| *k == key) {
                key = format!("{key}_{}", i + 1);
            }
            out.push((key, kind, m));
        }
    }
    if let Some(h) = &v.home {
        out.push(("home".into(), SiteKind::Home, h));
    }
    out
}

/// What evcc lists that the profile keeps: a meter left out by the cap is
/// not reported.
pub fn reported<'a>(
    v: &'a evcc::SiteValues,
    p: &store::SiteProfile,
) -> Vec<(String, SiteKind, &'a evcc::Meter)> {
    let keys: Vec<&str> = p
        .grid
        .iter()
        .chain(&p.pv)
        .chain(&p.battery)
        .chain(&p.home)
        .map(|x| x.key.as_str())
        .collect();
    site_list(v)
        .into_iter()
        .filter(|(k, _, _)| keys.contains(&k.as_str()))
        .collect()
}

/// A part of the site's capabilities: a total only where evcc gave one.
fn site_caps(which: SiteKind, part: &store::SitePart) -> Vec<PartCapability> {
    let power = PartCapability::new("power_measurement");
    match which {
        SiteKind::Grid => {
            let mut caps = vec![power];
            if part.energy || part.returned {
                let values: &[&str] = if part.returned { &["exported"] } else { &[] };
                caps.push(PartCapability::new("energy_meter").with_values(values));
            }
            caps
        }
        SiteKind::Pv => {
            let mut caps = vec![power];
            if part.energy {
                caps.push(PartCapability::new("energy_meter").with_values(&["exported"]));
            }
            caps
        }
        SiteKind::Battery => {
            let mut values = Vec::new();
            if part.capacity {
                values.push("capacity");
            }
            if part.mode {
                values.push("mode");
            }
            let mut caps = vec![PartCapability::new("energy_storage").with_values(&values), power];
            if part.energy {
                caps.push(PartCapability::new("energy_meter").with_values(&["exported"]));
            }
            caps
        }
        SiteKind::Home => vec![power],
    }
}

/// The values a part of the site has, as described: each one's capability
/// and value.
fn site_values_of(which: SiteKind, part: &store::SitePart) -> Vec<(&'static str, &'static str)> {
    let mut out = vec![("power_measurement", "power")];
    let has = |v: &[String], x: &str| v.iter().any(|y| y == x);
    for c in site_caps(which, part) {
        match c.capability.as_str() {
            "energy_meter" => {
                out.push(("energy_meter", "imported"));
                if has(&c.values, "exported") {
                    out.push(("energy_meter", "exported"));
                }
            }
            "energy_storage" => {
                out.push(("energy_storage", "level"));
                out.push(("energy_storage", "state"));
                for v in ["capacity", "mode"] {
                    if has(&c.values, v) {
                        out.push(("energy_storage", v));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// The site's parts a profile has, in their order: the grid meter, the solar
/// meters, the home batteries, the home's use.
pub fn site_parts(p: &store::SiteProfile) -> Vec<(SiteKind, &store::SitePart)> {
    p.grid
        .iter()
        .map(|g| (SiteKind::Grid, g))
        .chain(p.pv.iter().map(|x| (SiteKind::Pv, x)))
        .chain(p.battery.iter().map(|x| (SiteKind::Battery, x)))
        .chain(p.home.iter().map(|h| (SiteKind::Home, h)))
        .collect()
}

/// The site's one device ("evcc site"), of kind `power_meter`: a part each
/// for its grid meter (`grid_meter`), solar meters (`solar_inverter`), home
/// batteries (`home_battery`) and the home's use (`home_meter`), each of its
/// own kind, labelled with evcc's title for it.
pub fn describe_site(site: &str, p: &store::SiteProfile, version: &str, a: Availability) -> Device {
    let parts = site_parts(p)
        .into_iter()
        .map(|(which, part)| {
            let label = if part.title.is_empty() {
                which.label().to_owned()
            } else {
                part.title.clone()
            };
            Part::new(part.key.clone(), site_caps(which, part))
                .kind(which.kind().to_owned())
                .label(label)
        })
        .collect();
    Device::new(
        site_id(site),
        vec![Identifier::new(
            "vendor",
            evcc_cut(&format!("evcc:{site}:site"), 128),
        )],
        a,
        parts,
    )
    .maker("evcc")
    .model("evcc site")
    .versions(versions(version))
    .kind("power_meter")
}

/// The parts of a site: every one seen before, by its key, whether evcc
/// lists it now or not (while evcc starts it lists none, and a meter it
/// cannot read for a while is left out), with what is seen of each now
/// added (a total once given stays described), and the new ones after them.
pub fn site_profile(v: &evcc::SiteValues, before: &store::SiteProfile) -> store::SiteProfile {
    let mode = v.battery_mode.is_some();
    let mut p = before.clone();
    for (key, kind, m) in site_list(v) {
        let battery = kind == SiteKind::Battery;
        let energy = if battery {
            m.energy.is_some() && m.return_energy.is_some()
        } else {
            m.energy.is_some()
        };
        let list: &mut Vec<store::SitePart> = match kind {
            SiteKind::Grid => {
                let g = p.grid.get_or_insert_with(|| store::SitePart {
                    key: key.clone(),
                    ..Default::default()
                });
                g.title.clone_from(&m.title);
                g.energy |= energy;
                g.returned |= m.return_energy.is_some();
                continue;
            }
            SiteKind::Home => {
                p.home.get_or_insert_with(|| store::SitePart {
                    key: key.clone(),
                    ..Default::default()
                });
                continue;
            }
            SiteKind::Pv => &mut p.pv,
            SiteKind::Battery => &mut p.battery,
        };
        let i = match list.iter().position(|x| x.key == key) {
            Some(i) => i,
            // As many kept as twice what one message lists, as vehicles:
            // a new one beyond that is left out.
            None if list.len() >= MAX_SITE_KEPT => continue,
            None => {
                list.push(store::SitePart {
                    key: key.clone(),
                    ..Default::default()
                });
                list.len() - 1
            }
        };
        let part = &mut list[i];
        part.title.clone_from(&m.title);
        part.energy |= energy;
        part.returned |= !battery && m.return_energy.is_some();
        part.capacity |= battery && m.capacity.is_some();
        part.mode |= battery && mode;
    }
    p
}

/// The site of a device id.
pub fn site_of(device: &str) -> Option<&str> {
    device.strip_prefix(PREFIX)?.split_once('_').map(|(s, _)| s)
}

pub fn describe_loadpoint(
    site: &str,
    index: usize,
    lp: &store::Loadpoint,
    version: &str,
    a: Availability,
) -> Device {
    let cap = PartCapability::new("ev_charger")
        .with_features(&["current_limit", "modes"])
        .with_values(&[
            "plugged",
            "power",
            "session_energy",
            "energy",
            "current_limit",
            "mode",
        ])
        .with_limit(
            "mode",
            Limits::new().options(evcc::MODES.iter().map(|m| (*m).to_owned()).collect::<Vec<_>>()),
        );
    let title = (!lp.title.is_empty()).then(|| lp.title.clone());
    Device::new(
        loadpoint_id(site, index),
        vec![Identifier::new(
            "vendor",
            format!("evcc:{site}:loadpoint:{}", index + 1),
        )],
        a,
        vec![Part::new("main", vec![cap]).label(title)],
    )
    .maker("evcc")
    .model("evcc loadpoint")
    .versions(versions(version))
    .kind("ev_charger")
}

pub fn describe_vehicle(site: &str, v: &store::Vehicle, a: Availability) -> Device {
    let cap =
        PartCapability::new("vehicle").with_values(&["charge_level", "range", "charge_limit", "charging"]);
    let title = (!v.title.is_empty()).then(|| v.title.clone());
    Device::new(
        v.id.clone(),
        vec![Identifier::new(
            "vendor",
            evcc_cut(&format!("evcc:{site}:vehicle:{}", v.name), 128),
        )],
        a,
        vec![Part::new("main", vec![cap]).label(title)],
    )
    .model("Car in evcc")
    .kind("car")
}

fn evcc_cut(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// What the module asks of an evcc's task.
#[derive(Debug)]
pub enum ToSite {
    Command {
        params: CommandParams,
        reply: Reply<()>,
    },
    /// A device removed from HomeSM: not reported again.
    Forget(String),
    Stop,
}

/// What an evcc's task tells the module.
#[derive(Debug)]
pub enum FromSite {
    /// Its title, version, loadpoints or vehicles changed: keep them.
    Profile { site: String, profile: Box<store::Evcc> },
    Health {
        site: String,
        state: NetworkState,
        detail: Option<String>,
    },
}

/// What a request to evcc came to.
#[derive(Debug)]
struct Posted {
    op: String,
    result: Result<(), String>,
}

#[derive(Debug)]
struct Pending {
    op: String,
    cause: Cause,
    loadpoint: usize,
    key: &'static str,
    want: Value,
    deadline: Instant,
    posted: bool,
}

/// Reads evcc's state, then opens its WebSocket.
async fn connect(target: Target) -> io::Result<(State, Ws)> {
    let state = read_state(&target).await?;
    let stream = tokio::time::timeout(local::CONNECT, TcpStream::connect(target.authority()))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "evcc did not answer"))??;
    let _ = stream.set_nodelay(true);
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_STATE))
        .max_frame_size(Some(MAX_STATE));
    let url = format!("ws://{}/ws", target.authority());
    let (ws, _) = tokio::time::timeout(
        local::TIMEOUT,
        tokio_tungstenite::client_async_with_config(url, stream, Some(config)),
    )
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "evcc's WebSocket did not open"))?
    .map_err(io::Error::other)?;
    Ok((state, ws))
}

/// `/api/state`, read as evcc's.
pub async fn read_state(target: &Target) -> io::Result<State> {
    let a = local::send(target, &Call::get("/api/state", MAX_STATE)).await?;
    if a.status != 200 {
        return Err(io::Error::other(format!("/api/state answered HTTP {}", a.status)));
    }
    a.json()
        .as_ref()
        .and_then(State::from_api)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "the answer is not evcc's"))
}

async fn post(target: Target, op: String, path: String) -> Posted {
    let result = match local::send(&target, &Call::post(path, 16 * 1024)).await {
        Ok(a) if (200..300).contains(&a.status) => Ok(()),
        Ok(a) => {
            let text = a.text();
            let why = text.trim().chars().take(200).collect::<String>();
            Err(format!(
                "evcc answered HTTP {}{}",
                a.status,
                if why.is_empty() {
                    String::new()
                } else {
                    format!(": {why}")
                }
            ))
        }
        Err(e) => Err(e.to_string()),
    };
    Posted { op, result }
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

async fn next_ws(ws: &mut Option<Ws>) -> Option<Result<Message, tokio_tungstenite::tungstenite::Error>> {
    match ws {
        Some(ws) => ws.next().await,
        None => std::future::pending().await,
    }
}

pub struct Site {
    profile: store::Evcc,
    target: Target,
    notifier: Notifier,
    events: mpsc::Sender<FromSite>,
    state: Option<State>,
    pending: Vec<Pending>,
    posted_tx: mpsc::Sender<Posted>,
    posted_rx: mpsc::Receiver<Posted>,
    availability: Availability,
    failures: u32,
    /// The vehicles' readings last sent, to send a car's only as they
    /// change.
    sent: HashMap<(String, &'static str), Data>,
    /// The site's readings last sent, by part, with the clock hour a total
    /// was sent in: each goes out as it changes, a total also again in each
    /// hour.
    site_sent: HashMap<(String, &'static str), (Data, i64)>,
    /// The site's parts evcc lists now, by key.
    listed: HashSet<String>,
}

impl Site {
    pub fn new(profile: store::Evcc, notifier: Notifier, events: mpsc::Sender<FromSite>) -> Site {
        let target = Target::plain(profile.host.clone(), profile.port);
        let (posted_tx, posted_rx) = mpsc::channel(MAX_PENDING);
        Site {
            profile,
            target,
            notifier,
            events,
            state: None,
            pending: Vec::new(),
            posted_tx,
            posted_rx,
            availability: Availability::Unknown,
            failures: 0,
            sent: HashMap::new(),
            site_sent: HashMap::new(),
            listed: HashSet::new(),
        }
    }

    fn removed(&self, device: &str) -> bool {
        self.profile.removed.iter().any(|r| r == device)
    }

    /// The site's device, where the profile has one and it was not removed.
    fn site_device(&self) -> Option<String> {
        let id = site_ids(&self.profile.id, &self.profile.site).pop()?;
        (!self.removed(&id)).then_some(id)
    }

    /// The site device's availability: offline while evcc lists none of its
    /// parts (as while evcc starts).
    fn site_availability(&self) -> Availability {
        // Unknown while evcc's own is, as at the module's start.
        if self.availability == Availability::Unknown || !self.listed.is_empty() {
            self.availability
        } else {
            Availability::Offline
        }
    }

    /// Takes in which of the site's parts evcc lists now: a part it left out
    /// has its values unavailable, one back has its values sent again; the
    /// device is offline while evcc lists none of them.
    fn relist(&mut self) {
        let Some(st) = &self.state else { return };
        let now: HashSet<String> = site_list(&st.site_values())
            .into_iter()
            .map(|(k, _, _)| k)
            .collect();
        let before = std::mem::replace(&mut self.listed, now);
        let Some(id) = self.site_device() else { return };
        let online = self.availability == Availability::Online;
        for (_, part) in site_parts(&self.profile.site) {
            if self.listed.contains(&part.key) && !before.contains(&part.key) {
                self.site_sent.retain(|(p, _), _| *p != part.key);
            }
        }
        if online && before.is_empty() != self.listed.is_empty() {
            self.notifier.availability(&id, self.site_availability());
        }
        self.unlisted();
    }

    /// While evcc lists any of the site's parts, every part of the profile
    /// it does not list has its values unavailable (sent with no data, once
    /// until it is listed again): after a reconnect and a module's start as
    /// well as when evcc leaves one out.
    fn unlisted(&mut self) {
        if self.availability != Availability::Online || self.listed.is_empty() {
            return;
        }
        let Some(id) = self.site_device() else { return };
        let now = homesm_base::time::now_ms();
        let mut out = Vec::new();
        for (which, part) in site_parts(&self.profile.site) {
            if self.listed.contains(&part.key) {
                continue;
            }
            for (cap, value) in site_values_of(which, part) {
                let key = (part.key.clone(), value);
                if self.site_sent.get(&key) == Some(&(Data::Null, 0)) {
                    continue;
                }
                self.site_sent.insert(key, (Data::Null, 0));
                out.push(Reading::new(id.clone(), part.key.clone(), cap, value, Data::Null).at(now));
            }
        }
        for r in out {
            self.notifier.reading(r);
        }
    }

    /// Every device as the profile has it.
    fn announce(&self) {
        let s = &self.profile.id;
        if self.site_device().is_some() {
            self.notifier.device(describe_site(
                s,
                &self.profile.site,
                &self.profile.version,
                self.site_availability(),
            ));
        }
        for (i, lp) in self.profile.loadpoints.iter().enumerate() {
            let id = loadpoint_id(s, i);
            if !self.removed(&id) {
                self.notifier.device(describe_loadpoint(
                    s,
                    i,
                    lp,
                    &self.profile.version,
                    self.availability,
                ));
            }
        }
        for v in &self.profile.vehicles {
            if !self.removed(&v.id) {
                let listed = self
                    .state
                    .as_ref()
                    .is_none_or(|st| st.vehicles.iter().any(|x| x.name == v.name));
                let a = if listed {
                    self.availability
                } else {
                    Availability::Offline
                };
                self.notifier.device(describe_vehicle(s, v, a));
            }
        }
    }

    pub async fn run(mut self, mut rx: mpsc::Receiver<ToSite>) {
        self.announce();
        self.health(NetworkState::Starting, None);
        let mut ws: Option<Ws> = None;
        let mut connecting: Option<BoxFuture<io::Result<(State, Ws)>>> =
            Some(Box::pin(connect(self.target.clone())));
        let mut retry_at: Option<Instant> = None;
        let mut ping_at: Option<Instant> = None;
        let mut pong_by: Option<Instant> = None;
        loop {
            let expire_at = self.pending.iter().map(|p| p.deadline).min();
            tokio::select! {
                r = opt(&mut connecting) => {
                    connecting = None;
                    match r {
                        Ok((state, w)) => {
                            tracing::info!("evcc {} connected at {}", self.profile.id, self.target.authority());
                            self.connected(state);
                            ws = Some(w);
                            ping_at = Some(Instant::now() + PING_AFTER);
                        }
                        Err(e) => retry_at = Some(self.failed(&e.to_string())),
                    }
                }
                _ = sleep_opt(retry_at), if connecting.is_none() && ws.is_none() => {
                    retry_at = None;
                    connecting = Some(Box::pin(connect(self.target.clone())));
                }
                msg = next_ws(&mut ws) => {
                    ping_at = Some(Instant::now() + PING_AFTER);
                    pong_by = None;
                    match msg {
                        Some(Ok(Message::Text(t))) => self.message(t.as_str()),
                        Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                            ws = None;
                            ping_at = None;
                            retry_at = Some(self.failed("its WebSocket closed"));
                        }
                        Some(Ok(_)) => {}
                    }
                }
                _ = sleep_opt(ping_at), if ws.is_some() => {
                    ping_at = None;
                    pong_by = Some(Instant::now() + PONG_WITHIN);
                    if let Some(w) = ws.as_mut()
                        && w.send(Message::Ping(Default::default())).await.is_err()
                    {
                        ws = None;
                        pong_by = None;
                        retry_at = Some(self.failed("its WebSocket broke"));
                    }
                }
                _ = sleep_opt(pong_by), if ws.is_some() => {
                    pong_by = None;
                    ws = None;
                    retry_at = Some(self.failed("no answer to a ping"));
                }
                _ = sleep_opt(expire_at) => self.expire(),
                Some(p) = self.posted_rx.recv() => self.posted(p),
                m = rx.recv() => match m {
                    Some(ToSite::Command { params, reply }) => self.command(params, reply, ws.is_some()),
                    Some(ToSite::Forget(id)) => {
                        if !self.removed(&id) {
                            self.profile.removed.push(id);
                        }
                    }
                    Some(ToSite::Stop) | None => {
                        if let Some(mut w) = ws.take() {
                            let _ = w.close(None).await;
                        }
                        return;
                    }
                },
            }
        }
    }

    fn health(&self, state: NetworkState, detail: Option<String>) {
        let _ = self.events.try_send(FromSite::Health {
            site: self.profile.id.clone(),
            state,
            detail,
        });
    }

    fn set_availability(&mut self, a: Availability) {
        if self.availability == a {
            return;
        }
        self.availability = a;
        let s = self.profile.id.clone();
        if let Some(id) = self.site_device() {
            self.notifier.availability(&id, self.site_availability());
        }
        for i in 0..self.profile.loadpoints.len() {
            let id = loadpoint_id(&s, i);
            if !self.removed(&id) {
                self.notifier.availability(&id, a);
            }
        }
        let listed: HashSet<&str> = self
            .state
            .as_ref()
            .map(|st| st.vehicles.iter().map(|v| v.name.as_str()).collect())
            .unwrap_or_default();
        for v in &self.profile.vehicles {
            if !self.removed(&v.id) {
                let a = if a == Availability::Online && !listed.contains(v.name.as_str()) {
                    Availability::Offline
                } else {
                    a
                };
                self.notifier.availability(&v.id, a);
            }
        }
    }

    /// Reports evcc unreachable; returns when to try again.
    fn failed(&mut self, why: &str) -> Instant {
        self.failures += 1;
        if self.failures == 1 {
            tracing::warn!("evcc {} at {}: {why}", self.profile.id, self.target.authority());
        }
        self.set_availability(Availability::Offline);
        // What goes out only as it changes goes out again once evcc is back.
        self.site_sent.clear();
        for p in self.pending.drain(..) {
            self.notifier.operation(
                Operation::new(&p.op, OpState::Unknown)
                    .evidence(format!("evcc went away before it answered ({why}).")),
            );
        }
        self.health(
            NetworkState::Failed,
            Some(format!(
                "evcc at {} cannot be reached: {why}.",
                self.target.authority()
            )),
        );
        let i = (self.failures as usize)
            .saturating_sub(1)
            .min(BACKOFF_S.len() - 1);
        Instant::now() + Duration::from_secs(BACKOFF_S[i])
    }

    fn connected(&mut self, state: State) {
        self.failures = 0;
        self.state = Some(state);
        self.listed = self
            .state
            .as_ref()
            .map(|st| {
                site_list(&st.site_values())
                    .into_iter()
                    .map(|(k, _, _)| k)
                    .collect()
            })
            .unwrap_or_default();
        self.sync_profile();
        self.set_availability(Availability::Online);
        let n = self.state.as_ref().map(|s| s.loadpoints.len()).unwrap_or(0);
        self.report((0..n).collect(), true, None);
        self.report_site();
        self.unlisted();
        let detail = self.state.as_ref().map(|s| {
            format!(
                "evcc {} at {}: {} loadpoints, {} vehicles.",
                s.version,
                self.target.authority(),
                s.loadpoints.len(),
                s.vehicles.len()
            )
        });
        self.health(NetworkState::Running, detail);
    }

    /// Brings the profile in line with what evcc has: loadpoints and their
    /// titles, vehicles with ids of their own.
    fn sync_profile(&mut self) {
        let Some(st) = &self.state else { return };
        let site = self.profile.id.clone();
        let mut p = self.profile.clone();
        p.title = st.title.clone();
        p.version = st.version.clone();
        p.site = site_profile(&st.site_values(), &self.profile.site);
        p.loadpoints = st
            .loadpoints
            .iter()
            .map(|lp| store::Loadpoint {
                title: lp["title"].as_str().unwrap_or_default().to_owned(),
            })
            .collect();
        for v in &st.vehicles {
            if let Some(x) = p.vehicles.iter_mut().find(|x| x.name == v.name) {
                x.title = v.title.clone();
                continue;
            }
            // Vehicles evcc no longer has stay, offline: twice as many as
            // evcc has at most.
            if p.vehicles.len() >= evcc::MAX_VEHICLES * 2 {
                continue;
            }
            let slug = evcc::vehicle_slug(&v.name);
            let base = format!("{PREFIX}{site}_{slug}");
            let mut id = base.clone();
            let mut k = 2;
            while p.vehicles.iter().any(|x| x.id == id) {
                id = format!("{base}_{k}");
                k += 1;
            }
            p.vehicles.push(store::Vehicle {
                name: v.name.clone(),
                id,
                title: v.title.clone(),
            });
        }
        if p == self.profile {
            return;
        }
        let old = std::mem::replace(&mut self.profile, p);
        // Loadpoints evcc no longer has are gone; vehicles stay, offline,
        // and the site's parts, unavailable, until the person removes them.
        for i in self.profile.loadpoints.len()..old.loadpoints.len() {
            self.notifier.removed(&loadpoint_id(&site, i));
        }
        self.announce();
        let _ = self.events.try_send(FromSite::Profile {
            site,
            profile: Box::new(self.profile.clone()),
        });
    }

    fn message(&mut self, text: &str) {
        let Ok(Value::Object(msg)) = serde_json::from_str::<Value>(text) else {
            return;
        };
        let Some(st) = self.state.as_mut() else { return };
        let changed = st.apply(&msg);
        // What evcc lists first, so that a meter new to the profile is
        // described as it is, online.
        if changed.site {
            self.relist();
        }
        if changed.profile || changed.site {
            self.sync_profile();
        }
        // The home's use counts what the loadpoints charge: a loadpoint's
        // change may change it.
        if changed.site || !changed.loadpoints.is_empty() {
            self.report_site();
        }
        // Commands whose new state is here: their readings carry their cause.
        let mut done = Vec::new();
        if let Some(st) = &self.state {
            let (shown, waiting): (Vec<Pending>, Vec<Pending>) = self.pending.drain(..).partition(|p| {
                p.posted
                    && st
                        .loadpoints
                        .get(p.loadpoint)
                        .is_some_and(|lp| evcc::shows(lp, p.key, &p.want))
            });
            self.pending = waiting;
            done = shown;
        }
        let cause = done.first().map(|p| (p.loadpoint, p.cause.clone()));
        self.report(changed.loadpoints.into_iter().collect(), changed.vehicles, cause);
        for p in done {
            self.notifier.operation(
                Operation::new(&p.op, OpState::Confirmed)
                    .evidence(format!("evcc reported {} {}.", p.key, p.want)),
            );
        }
    }

    /// Sends the readings of the loadpoints given, and of the vehicles
    /// that changed.
    fn report(&mut self, loadpoints: Vec<usize>, vehicles: bool, cause: Option<(usize, Cause)>) {
        let Some(st) = &self.state else { return };
        let site = &self.profile.id;
        for i in loadpoints {
            let id = loadpoint_id(site, i);
            let Some(lp) = st.loadpoints.get(i) else { continue };
            if self.removed(&id) {
                continue;
            }
            let c = cause.as_ref().filter(|(l, _)| *l == i).map(|(_, c)| c.clone());
            for (value, data) in evcc::charger_readings(lp) {
                self.notifier
                    .reading(Reading::new(id.clone(), "main", "ev_charger", value, data).cause(c.clone()));
            }
        }
        if !vehicles {
            return;
        }
        let mut out = Vec::new();
        for v in &st.vehicles {
            let Some(id) = self
                .profile
                .vehicles
                .iter()
                .find(|x| x.name == v.name)
                .map(|x| x.id.clone())
            else {
                continue;
            };
            if self.removed(&id) {
                continue;
            }
            for (value, data) in st.vehicle_readings(v) {
                let key = (id.clone(), value);
                if self.sent.get(&key) != Some(&data) {
                    self.sent.insert(key, data.clone());
                    out.push(Reading::new(id.clone(), "main", "vehicle", value, data));
                }
            }
        }
        for r in out {
            self.notifier.reading(r);
        }
    }

    /// Sends the site's readings that changed, a total also with the first
    /// message of each clock hour, so that the core's statistics hear it in
    /// every hour evcc is read.
    fn report_site(&mut self) {
        let Some(st) = &self.state else { return };
        let Some(id) = self.site_device() else { return };
        let v = st.site_values();
        let all: Vec<(String, Vec<evcc::SiteReading>)> = reported(&v, &self.profile.site)
            .into_iter()
            .map(|(key, kind, m)| {
                let r = match kind {
                    SiteKind::Grid => evcc::grid_readings(m),
                    SiteKind::Pv => evcc::pv_readings(m),
                    SiteKind::Battery => evcc::battery_readings(m, v.battery_mode.as_deref()),
                    SiteKind::Home => evcc::home_readings(m),
                };
                (key, r)
            })
            .collect();
        let now = homesm_base::time::now_ms();
        let hour = (now - 1) - (now - 1).rem_euclid(HOUR_MS);
        let mut out = Vec::new();
        for (part, readings) in all {
            for (cap, value, data) in readings {
                let at = if cap == "energy_meter" { hour } else { 0 };
                let key = (part.clone(), value);
                if self.site_sent.get(&key) == Some(&(data.clone(), at)) {
                    continue;
                }
                self.site_sent.insert(key, (data.clone(), at));
                out.push(Reading::new(id.clone(), part.clone(), cap, value, data).at(now));
            }
        }
        for r in out {
            self.notifier.reading(r);
        }
    }

    fn expire(&mut self) {
        let now = Instant::now();
        let (late, keep): (Vec<Pending>, Vec<Pending>) =
            self.pending.drain(..).partition(|p| p.deadline <= now);
        self.pending = keep;
        for p in late {
            let op = if p.posted {
                Operation::new(&p.op, OpState::Sent)
                    .evidence("evcc took it; its new state did not come before the deadline.")
            } else {
                Operation::new(&p.op, OpState::Unknown).evidence("evcc did not answer before the deadline.")
            };
            self.notifier.operation(op);
        }
    }

    fn posted(&mut self, p: Posted) {
        let Some(i) = self.pending.iter().position(|x| x.op == p.op) else {
            return;
        };
        if let Err(e) = p.result {
            let x = self.pending.remove(i);
            self.notifier
                .operation(Operation::new(&x.op, OpState::Failed).error(format!("evcc refused it ({e}).")));
            return;
        }
        let shown = {
            let x = &self.pending[i];
            self.state
                .as_ref()
                .and_then(|st| st.loadpoints.get(x.loadpoint))
                .is_some_and(|lp| evcc::shows(lp, x.key, &x.want))
        };
        if shown {
            let x = self.pending.remove(i);
            self.notifier.operation(
                Operation::new(&x.op, OpState::Confirmed)
                    .evidence(format!("evcc took it; it showed {} {} already.", x.key, x.want)),
            );
        } else {
            self.pending[i].posted = true;
        }
    }

    fn command(&mut self, p: CommandParams, reply: Reply<()>, connected: bool) {
        let site = self.profile.id.clone();
        let index = (0..self.profile.loadpoints.len()).find(|i| loadpoint_id(&site, *i) == p.device);
        let parts = match (index, self.profile.vehicles.iter().find(|v| v.id == p.device)) {
            (Some(i), _) => {
                describe_loadpoint(
                    &site,
                    i,
                    &self.profile.loadpoints[i],
                    &self.profile.version,
                    self.availability,
                )
                .parts
            }
            (None, Some(v)) => describe_vehicle(&site, v, self.availability).parts,
            (None, None) if site_ids(&site, &self.profile.site).contains(&p.device) => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "evcc's site, its meters and batteries take no commands",
                )));
                return;
            }
            (None, None) => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNKNOWN_DEVICE,
                    format!("no device {}", p.device),
                )));
                return;
            }
        };
        if let Err(e) = checks::check(&parts, &p) {
            let _ = reply.send(Err(e));
            return;
        }
        let Some(i) = index else {
            let _ = reply.send(Err(RpcError::new(
                code::UNSUPPORTED_COMMAND,
                "a car in evcc takes no commands",
            )));
            return;
        };
        if p.deadline_ms == 0 {
            let _ = reply.send(Err(RpcError::new(
                code::DEADLINE_PASSED,
                "the deadline has passed",
            )));
            return;
        }
        if self.pending.len() >= MAX_PENDING {
            let _ = reply.send(Err(RpcError::new(
                code::BUSY,
                "evcc has too many commands waiting",
            )));
            return;
        }
        let empty = Value::Null;
        let lp = self
            .state
            .as_ref()
            .and_then(|s| s.loadpoints.get(i))
            .unwrap_or(&empty);
        let arg = p.args.get("mode").or_else(|| p.args.get("current_limit"));
        let (path, key, want) = match evcc::request(i, lp, &p.command, arg) {
            Ok(r) => r,
            Err(e) => {
                let _ = reply.send(Err(e));
                return;
            }
        };
        let _ = reply.send(Ok(()));
        if !connected {
            self.notifier.operation(
                Operation::new(&p.op, OpState::Failed)
                    .error(format!("evcc at {} cannot be reached.", self.target.authority())),
            );
            return;
        }
        tracing::debug!("evcc {} <- POST {path}", self.profile.id);
        self.pending.push(Pending {
            op: p.op.clone(),
            cause: p.cause,
            loadpoint: i,
            key,
            want,
            deadline: Instant::now() + Duration::from_millis(p.deadline_ms).min(MAX_DEADLINE),
            posted: false,
        });
        let (target, tx, op) = (self.target.clone(), self.posted_tx.clone(), p.op);
        tokio::spawn(async move {
            let _ = tx.send(post(target, op, path).await).await;
        });
    }
}

/// The software a version of evcc is, for its devices.
pub fn versions(version: &str) -> Option<Versions> {
    (!version.is_empty()).then(|| Versions::new().software(version.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_ids_name_their_site() {
        assert_eq!(loadpoint_id("ab12cd", 0), "evcc_ab12cd_lp1");
        assert_eq!(site_of("evcc_ab12cd_lp1"), Some("ab12cd"));
        assert_eq!(site_of("evcc_ab12cd_db_1"), Some("ab12cd"));
        assert_eq!(site_of("ocpp_x"), None);
        let lp = store::Loadpoint {
            title: "Garage".into(),
        };
        let d = describe_loadpoint("s", 0, &lp, "0.210.2", Availability::Online);
        assert_eq!(d.kind.as_deref(), Some("ev_charger"));
        assert_eq!(d.parts[0].label.as_deref(), Some("Garage"));
        assert_eq!(
            d.parts[0].capabilities[0].limits["mode"]
                .options
                .as_ref()
                .unwrap()
                .len(),
            4
        );
        let v = store::Vehicle {
            name: "db:1".into(),
            id: "evcc_s_db_1".into(),
            title: "ID.4".into(),
        };
        let d = describe_vehicle("s", &v, Availability::Online);
        assert_eq!(d.kind.as_deref(), Some("car"));
        assert!(d.parts[0].capabilities[0].features.is_empty());
    }

    fn caps(d: &Device, part: &str) -> Vec<(String, Vec<String>)> {
        d.parts
            .iter()
            .find(|p| p.part == part)
            .unwrap()
            .capabilities
            .iter()
            .map(|c| (c.capability.clone(), c.values.clone()))
            .collect()
    }

    /// The site is one device: its grid meter, solar meter, battery and the
    /// home's use each a part of its own kind, with a total only once evcc
    /// gave one, kept once given.
    #[test]
    fn the_site_is_one_device_with_its_home() {
        let state = State::from_api(
            &serde_json::from_str(include_str!("../tests/fixtures/evcc_state.json")).unwrap(),
        )
        .unwrap();
        let p = site_profile(&state.site_values(), &store::SiteProfile::default());
        assert_eq!(site_ids("s", &p), ["evcc_s_site"]);
        let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
        let d = describe_site("s", &p, "0.320.0", Availability::Online);
        assert_eq!(d.device, "evcc_s_site");
        assert_eq!(d.identifiers[0].value, "evcc:s:site");
        assert_eq!(d.model.as_deref(), Some("evcc site"));
        // Its own kind is none of its parts': each part has its own.
        assert_eq!(d.kind.as_deref(), Some("power_meter"));
        let parts: Vec<(&str, Option<&str>, Option<&str>)> = d
            .parts
            .iter()
            .map(|x| (x.part.as_str(), x.kind.as_deref(), x.label.as_deref()))
            .collect();
        assert_eq!(
            parts,
            [
                ("grid", Some("grid_meter"), Some("Grid")),
                ("pv1", Some("solar_inverter"), Some("Roof")),
                ("battery1", Some("home_battery"), Some("Garage battery")),
                ("home", Some("home_meter"), Some("Home"))
            ]
        );
        assert_eq!(
            caps(&d, "grid"),
            [
                ("power_measurement".to_owned(), vec![]),
                ("energy_meter".to_owned(), s(&["exported"]))
            ]
        );
        assert_eq!(
            caps(&d, "battery1"),
            [
                ("energy_storage".to_owned(), s(&["capacity", "mode"])),
                ("power_measurement".to_owned(), vec![]),
                ("energy_meter".to_owned(), s(&["exported"]))
            ]
        );
        // The home's use: power alone.
        assert_eq!(caps(&d, "home"), [("power_measurement".to_owned(), vec![])]);
        // A message without the totals keeps them described.
        let mut later = state.clone();
        later.apply(
            serde_json::json!({"grid": {"power": 5}, "pv": [{"power": 0}]})
                .as_object()
                .unwrap(),
        );
        let q = site_profile(&later.site_values(), &p);
        assert!(q.grid.as_ref().unwrap().energy && q.grid.as_ref().unwrap().returned);
        assert!(q.pv[0].energy);
        // A solar meter that never gave a total has power alone.
        let bare = site_profile(&later.site_values(), &store::SiteProfile::default());
        let d = describe_site("s", &bare, "", Availability::Online);
        assert_eq!(caps(&d, "pv1"), [("power_measurement".to_owned(), vec![])]);
        // A part's values, as its unavailable readings name them.
        let b = &p.battery[0];
        assert_eq!(
            site_values_of(SiteKind::Battery, b),
            [
                ("power_measurement", "power"),
                ("energy_storage", "level"),
                ("energy_storage", "state"),
                ("energy_storage", "capacity"),
                ("energy_storage", "mode"),
                ("energy_meter", "imported"),
                ("energy_meter", "exported")
            ]
        );
    }

    /// Solar meters and batteries keep their parts by evcc's name for them,
    /// in whatever order evcc lists them; an older list without names by its
    /// place.
    #[test]
    fn meters_keep_their_parts_by_name() {
        let state = |pv: serde_json::Value| {
            State::from_api(&serde_json::json!({"loadpoints": [], "pv": pv})).unwrap()
        };
        let keys = |p: &store::SiteProfile| p.pv.iter().map(|x| x.key.clone()).collect::<Vec<_>>();
        let a = state(serde_json::json!([{"name": "roof", "power": 1000}, {"name": "pv2", "power": 500}]));
        let p = site_profile(&a.site_values(), &store::SiteProfile::default());
        assert_eq!(keys(&p), ["pv_roof", "pv2"]);
        let b = state(serde_json::json!([{"name": "pv2", "power": 500}, {"name": "roof", "power": 1000}]));
        let q = site_profile(&b.site_values(), &p);
        assert_eq!(keys(&q), ["pv_roof", "pv2"]);
        let v = b.site_values();
        let listed: Vec<(String, Option<f64>)> =
            site_list(&v).into_iter().map(|(k, _, m)| (k, m.power)).collect();
        assert_eq!(
            listed,
            [
                ("pv2".to_owned(), Some(500.0)),
                ("pv_roof".to_owned(), Some(1000.0))
            ]
        );
        assert_eq!(meter_key("pv", "", 1), "pv2");
        assert_eq!(meter_key("battery", "db:1", 0), "battery_db_1");
    }

    /// While evcc starts it lists no meter (grid null, pv empty, battery
    /// null): the site's parts are kept, none dropped.
    #[test]
    fn a_site_evcc_lists_no_more_is_kept() {
        let day = State::from_api(
            &serde_json::from_str(include_str!("../tests/fixtures/evcc_state.json")).unwrap(),
        )
        .unwrap();
        let p = site_profile(&day.site_values(), &store::SiteProfile::default());
        let mut start = day.clone();
        start.apply(
            serde_json::json!({"grid": null, "pv": [], "battery": null})
                .as_object()
                .unwrap(),
        );
        assert!(site_list(&start.site_values()).is_empty());
        let q = site_profile(&start.site_values(), &p);
        assert_eq!(site_ids("s", &q), ["evcc_s_site"]);
        assert_eq!(q, p);
    }

    /// At most twice what one message lists is kept of the solar meters
    /// and batteries evcc lists no more: a new one beyond that is left out.
    #[test]
    fn site_parts_kept_are_capped() {
        let mut full = store::SiteProfile::default();
        for i in 0..MAX_SITE_KEPT {
            full.pv.push(store::SitePart {
                key: format!("pv_old{i}"),
                ..Default::default()
            });
        }
        let s =
            State::from_api(&serde_json::json!({"loadpoints": [], "pv": [{"name": "pv_new", "power": 10}]}))
                .unwrap();
        let p = site_profile(&s.site_values(), &full);
        assert_eq!(p.pv.len(), MAX_SITE_KEPT);
        assert!(p.pv.iter().all(|x| x.key != "pv_new"));
        // Nor are its readings sent.
        assert!(reported(&s.site_values(), &p).is_empty());
        let mut room = full.clone();
        room.pv.pop();
        assert!(
            site_profile(&s.site_values(), &room)
                .pv
                .iter()
                .any(|x| x.key == "pv_new")
        );
    }
}
