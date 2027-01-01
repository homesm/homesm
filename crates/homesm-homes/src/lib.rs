//! homesm-homes: devices of other homes (id `homes`, `docs/modules/homes.md`).
//!
//! A person with Multihome links other homes to this one; this module shows
//! chosen devices of those homes here, as its own devices with the same
//! parts and capabilities, live, their commands passed on. It speaks to the
//! other home's core through its API and event connection, with the link's
//! token, as that home's person may: it holds no rights of its own.
//!
//! The core tells it the links there are (the set-up conversation `links`,
//! each time the module starts and whenever they change) and the devices to
//! show (`show`); both are the core's own conversations, never offered to
//! people. Each link with devices shown has a task with one event
//! connection; a link without any has none. The module keeps only what each
//! shown device is (its parts and capabilities, in `shown.json`), so that
//! it can say so before its home answers; never names, rooms or tokens.

mod link;
mod net;
mod remote;

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};

use homesm_modkit::{Args, Notifier, Request};
use homesm_protocol::{
    Availability, Health, HealthState, ModuleInfo, Network, NetworkState, RpcError, SetupFlow, SetupStep,
    Step, code, connects,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::link::{FromLink, ToLink};
use crate::remote::Shown;

pub const ID: &str = "homes";
/// Links the module serves, as the core allows (20).
const MAX_LINKS: usize = 20;
/// Devices shown from one home: as many topics as one event connection may hold.
const MAX_DEVICES: usize = 200;
/// Set-up conversations open at once.
const MAX_FLOWS: usize = 8;
/// What the links' tasks have for the module.
const FROM_LINKS: usize = 256;
/// The time the other home has to describe a device being shown.
const SHOW_WAIT: std::time::Duration = std::time::Duration::from_secs(4);
const FILE: &str = "shown.json";

/// What the module tells the core in `hello`. Its conversations are the
/// core's own; they have no purpose, so no page offers them to people.
pub fn info() -> ModuleInfo {
    ModuleInfo::new(ID, "Other homes", env!("CARGO_PKG_VERSION"))
        .offers(&["setup", "remove"])
        .setup(vec![
            SetupFlow::new("links", "The links to other homes"),
            SetupFlow::new("show", "Show a device of another home"),
        ])
        .connects(&[connects::HOME])
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging(ID);
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let mut m = Module::open(dir, notifier);
        m.run(requests).await;
        m.stop_all();
    });
    let result = runner.run(&args).await;
    task.abort();
    let _ = task.await;
    result
}

/// What `shown.json` holds.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Kept {
    format: u32,
    devices: Vec<Shown>,
}

/// A link the core told the module of.
struct LinkRt {
    address: String,
    token: String,
    name: String,
    state: NetworkState,
    detail: Option<String>,
    task: Option<(mpsc::Sender<ToLink>, JoinHandle<()>)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Flow {
    Links,
    Show,
}

struct Module {
    dir: PathBuf,
    notifier: Notifier,
    devices: BTreeMap<String, Shown>,
    links: BTreeMap<String, LinkRt>,
    flows: VecDeque<(String, Flow)>,
    back_tx: mpsc::Sender<FromLink>,
    back_rx: Option<mpsc::Receiver<FromLink>>,
}

fn load(dir: &Path) -> Vec<Shown> {
    std::fs::read(dir.join(FILE))
        .ok()
        .and_then(|b| serde_json::from_slice::<Kept>(&b).ok())
        .map(|k| k.devices)
        .unwrap_or_default()
}

fn rpc(code: i32, msg: impl Into<String>) -> RpcError {
    RpcError::new(code, msg)
}

impl Module {
    fn open(dir: PathBuf, notifier: Notifier) -> Module {
        let (back_tx, back_rx) = mpsc::channel(FROM_LINKS);
        let mut m = Module {
            notifier,
            devices: BTreeMap::new(),
            links: BTreeMap::new(),
            flows: VecDeque::new(),
            back_tx,
            back_rx: Some(back_rx),
            dir,
        };
        // Until the core names the links, each device kept is said to be there, not answering.
        for s in load(&m.dir) {
            m.notifier.device(remote::device(&s, Availability::Offline, None));
            m.devices.insert(remote::device_id(&s.link, &s.remote), s);
        }
        m.health();
        m
    }

    fn save(&self) {
        let kept = Kept {
            format: 1,
            devices: self.devices.values().cloned().collect(),
        };
        if let Err(e) = homesm_modkit::files::save_json(&self.dir, FILE, &kept, false) {
            tracing::warn!("the shown devices could not be saved: {e}");
        }
    }

    async fn run(&mut self, mut requests: mpsc::Receiver<Request>) {
        let Some(mut back) = self.back_rx.take() else {
            return;
        };
        loop {
            tokio::select! {
                r = requests.recv() => {
                    let Some(r) = r else { return };
                    if !self.request(r) {
                        return;
                    }
                }
                Some(b) = back.recv() => self.heard(b),
            }
        }
    }

    /// Answers one request; false when the module is to end.
    fn request(&mut self, r: Request) -> bool {
        match r {
            Request::Command { params, reply } => {
                let Some(s) = self.devices.get(&params.device) else {
                    let _ = reply.send(Err(rpc(code::UNKNOWN_DEVICE, "no such device")));
                    return true;
                };
                let remote = s.remote.clone();
                match self.links.get(&s.link).and_then(|l| l.task.as_ref()) {
                    Some((tx, _)) => {
                        if let Err(e) = tx.try_send(ToLink::Command {
                            params: Box::new(params),
                            remote,
                            reply,
                        }) {
                            let (msg, reply) = match e {
                                mpsc::error::TrySendError::Full(ToLink::Command { reply, .. })
                                | mpsc::error::TrySendError::Closed(ToLink::Command { reply, .. }) => {
                                    ("too many commands at once", reply)
                                }
                                _ => return true,
                            };
                            let _ = reply.send(Err(rpc(code::BUSY, msg)));
                        }
                    }
                    None => {
                        let _ = reply.send(Err(rpc(code::NOT_READY, "the other home is not linked now")));
                    }
                }
            }
            Request::SetupStart { params, reply } => {
                let flow = match params.flow.as_str() {
                    "links" => Flow::Links,
                    "show" => Flow::Show,
                    other => {
                        let _ = reply.send(Err(rpc(
                            code::INVALID_PARAMS,
                            format!("no set-up flow {other}: links or show"),
                        )));
                        return true;
                    }
                };
                let id = format!("f_{}", homesm_base::ids::random(10));
                if self.flows.len() >= MAX_FLOWS {
                    self.flows.pop_front();
                }
                self.flows.push_back((id.clone(), flow));
                let form = json!({ "type": "object" });
                let _ = reply.send(Ok(SetupStep::new(
                    id,
                    Step::form("The core answers this", None, form),
                )));
            }
            Request::SetupStep { params, reply } => {
                let at = self.flows.iter().position(|(f, _)| *f == params.flow_id);
                let Some((id, flow)) = at.and_then(|i| self.flows.remove(i)) else {
                    let _ = reply.send(Err(rpc(code::INVALID_PARAMS, "no such conversation")));
                    return true;
                };
                match flow {
                    Flow::Links => {
                        self.set_links(&params.input);
                        let _ = reply.send(Ok(SetupStep::new(id, Step::done("Links set", None))));
                    }
                    Flow::Show => {
                        // Showing reads the device from the other home: off the module's own task.
                        self.show(id, params.input, reply);
                    }
                }
            }
            Request::RemoveDevice { device, reply } => {
                if let Some(s) = self.devices.remove(&device) {
                    self.save();
                    self.watch(&s.link);
                    self.notifier.removed(&device);
                }
                let _ = reply.send(Ok(()));
                self.health();
            }
            Request::Backup { folder, reply } => {
                self.save();
                let r = homesm_modkit::copy_for_backup(&self.dir, &folder)
                    .map_err(|e| rpc(code::INTERNAL, format!("backup failed: {e}")));
                let _ = reply.send(r);
            }
            Request::Shutdown { reason } => {
                tracing::info!("shutting down ({reason:?})");
                self.save();
                return false;
            }
            other => other.refuse(),
        }
        true
    }

    /// The links there are: new ones known, changed ones started again,
    /// the others forgotten with their devices.
    fn set_links(&mut self, input: &Map<String, Value>) {
        let mut given: BTreeMap<String, (String, String, String)> = BTreeMap::new();
        for l in input
            .get("links")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(MAX_LINKS)
        {
            let s = |k: &str| l.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
            if net::authority(&s("address")).is_some() && !s("id").is_empty() && !s("token").is_empty() {
                given.insert(s("id"), (s("address"), s("token"), s("name")));
            }
        }
        let gone: Vec<String> = self
            .links
            .keys()
            .filter(|k| !given.contains_key(*k))
            .cloned()
            .collect();
        for id in gone {
            if let Some(l) = self.links.remove(&id) {
                stop(l);
            }
        }
        let orphans: Vec<String> = self
            .devices
            .iter()
            .filter(|(_, s)| !given.contains_key(&s.link))
            .map(|(id, _)| id.clone())
            .collect();
        for id in &orphans {
            self.devices.remove(id);
            self.notifier.removed(id);
        }
        if !orphans.is_empty() {
            self.save();
        }
        for (id, (address, token, name)) in given {
            let restart = match self.links.get_mut(&id) {
                Some(l) => {
                    l.name = name.clone();
                    let changed = l.address != address || l.token != token;
                    l.address = address.clone();
                    l.token = token.clone();
                    changed
                }
                None => {
                    self.links.insert(
                        id.clone(),
                        LinkRt {
                            address,
                            token,
                            name,
                            state: NetworkState::Starting,
                            detail: None,
                            task: None,
                        },
                    );
                    true
                }
            };
            if restart
                && let Some(l) = self.links.get_mut(&id)
                && let Some((_, h)) = l.task.take()
            {
                h.abort();
            }
            self.watch(&id);
        }
        self.health();
    }

    /// The remote devices shown of a link, for its task: started when the
    /// first is shown, ended with the last.
    fn watch(&mut self, link: &str) {
        let remotes: Vec<String> = self
            .devices
            .values()
            .filter(|s| s.link == link)
            .map(|s| s.remote.clone())
            .collect();
        let Some(l) = self.links.get_mut(link) else { return };
        if remotes.is_empty() {
            if let Some((_, h)) = l.task.take() {
                h.abort();
            }
            return;
        }
        match &l.task {
            Some((tx, h)) if !h.is_finished() => {
                let _ = tx.try_send(ToLink::Watch(remotes));
            }
            _ => {
                let (tx, rx) = mpsc::channel(link::QUEUE);
                let h = tokio::spawn(link::run(
                    link::Conf {
                        link: link.to_owned(),
                        address: l.address.clone(),
                        token: l.token.clone(),
                        name: l.name.clone(),
                    },
                    remotes,
                    rx,
                    self.back_tx.clone(),
                    self.notifier.clone(),
                ));
                l.task = Some((tx, h));
            }
        }
    }

    /// `show`: reads the device from the other home, then shows it here.
    fn show(&mut self, flow_id: String, input: Map<String, Value>, reply: homesm_modkit::Reply<SetupStep>) {
        let s = |k: &str| {
            input
                .get(k)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let (link, address, token, name, device) =
            (s("link"), s("address"), s("token"), s("name"), s("device"));
        if net::authority(&address).is_none() || link.is_empty() || device.is_empty() || token.is_empty() {
            let _ = reply.send(Ok(SetupStep::new(
                flow_id,
                Step::error("Not a link and a device", None),
            )));
            return;
        }
        let count = self.devices.values().filter(|d| d.link == link).count();
        if count >= MAX_DEVICES {
            let _ = reply.send(Err(rpc(
                code::LIMIT,
                format!("at most {MAX_DEVICES} devices of one home"),
            )));
            return;
        }
        if !self.links.contains_key(&link) && self.links.len() >= MAX_LINKS {
            let _ = reply.send(Err(rpc(code::LIMIT, format!("at most {MAX_LINKS} homes"))));
            return;
        }
        self.links.entry(link.clone()).or_insert_with(|| LinkRt {
            address: address.clone(),
            token: token.clone(),
            name: name.clone(),
            state: NetworkState::Starting,
            detail: None,
            task: None,
        });
        let back = self.back_tx.clone();
        tokio::spawn(async move {
            let path = format!("/api/v1/devices/{device}");
            let a = net::request(&address, &token, hyper::Method::GET, &path, None, SHOW_WAIT).await;
            let step = match a {
                Ok(a) if a.status == 200 => match remote::shown_of(&link, &a.json) {
                    Some(shown) => {
                        let named = a.json.get("name").and_then(Value::as_str).map(str::to_owned);
                        let available = remote::available(&a.json);
                        let _ = back
                            .send(FromLink::Shown {
                                shown,
                                available,
                                name: named,
                            })
                            .await;
                        Step::done("Shown", None)
                    }
                    None => Step::error("That device has nothing to show", None),
                },
                Ok(_) => Step::error(
                    format!("{name} has no such device, or does not let this link see it"),
                    None,
                ),
                Err(net::Fault::Refused) => Step::error(format!("{name} withdrew the link"), None),
                Err(net::Fault::Unreachable(_)) => Step::error(format!("{name} is not reachable"), None),
            };
            let _ = reply.send(Ok(SetupStep::new(flow_id, step)));
        });
    }

    fn heard(&mut self, b: FromLink) {
        match b {
            FromLink::State { link, state, detail } => {
                let Some(l) = self.links.get_mut(&link) else {
                    return;
                };
                l.state = state;
                l.detail = detail;
                if state != NetworkState::Running {
                    for s in self.devices.values().filter(|s| s.link == link) {
                        self.notifier
                            .availability(&remote::device_id(&s.link, &s.remote), Availability::Offline);
                    }
                }
                self.health();
            }
            FromLink::Seen { shown, available } => {
                let id = remote::device_id(&shown.link, &shown.remote);
                // A device withdrawn here meanwhile stays withdrawn.
                let Some(old) = self.devices.get(&id) else { return };
                if *old != shown {
                    self.devices.insert(id.clone(), shown.clone());
                    self.save();
                }
                self.notifier.device(remote::device(&shown, available, None));
            }
            FromLink::Gone { link, remote } => {
                self.notifier
                    .availability(&remote::device_id(&link, &remote), Availability::Offline);
            }
            FromLink::Shown {
                shown,
                available,
                name,
            } => {
                let id = remote::device_id(&shown.link, &shown.remote);
                let link = shown.link.clone();
                self.notifier
                    .device(remote::device(&shown, available, name.as_deref()));
                self.devices.insert(id, shown);
                self.save();
                self.watch(&link);
                self.health();
            }
        }
    }

    /// Each linked home with devices shown is a network of this module's
    /// own: whether its core answers.
    fn health(&self) {
        let mut networks = Vec::new();
        let mut failing = false;
        for (id, l) in &self.links {
            let n = self.devices.values().filter(|s| &s.link == id).count();
            if n == 0 {
                continue;
            }
            failing |= l.state == NetworkState::Failed;
            networks.push(
                Network::new(id.clone(), l.state)
                    .title(l.name.clone())
                    .detail(l.detail.clone())
                    .devices(u32::try_from(n).unwrap_or(u32::MAX)),
            );
        }
        let state = if failing {
            HealthState::Degraded
        } else {
            HealthState::Ok
        };
        self.notifier.health(Health::new(state).networks(networks));
    }

    fn stop_all(&mut self) {
        for (_, l) in std::mem::take(&mut self.links) {
            stop(l);
        }
    }
}

fn stop(l: LinkRt) {
    if let Some((_, h)) = l.task {
        h.abort();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn info_offers_no_conversation_to_people() {
        let i = super::info();
        assert_eq!(i.id, "homes");
        assert!(i.setup.iter().all(|f| f.purpose.is_none()));
        assert_eq!(i.connects, ["home"]);
    }
}
