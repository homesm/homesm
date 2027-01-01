//! homesm-solar: solar inverters and home batteries on the home network
//! (id `solar`, `docs/modules/solar.md`), read from their makers' own local
//! interfaces, with no cloud service:
//!
//! - **SunSpec** over Modbus TCP (`sunspec.rs`): the inverters, meters and
//!   batteries of the makers that offer it;
//! - **Fronius** over its Solar API v1 (`fronius.rs`);
//! - a **Tesla Powerwall 2** or Powerwall+ through its Backup Gateway's local
//!   API (`tesla.rs`);
//! - **Huawei** SUN2000 over Modbus TCP (`huawei.rs`);
//! - **Sungrow** hybrid inverters over Modbus TCP (`sungrow.rs`).
//!
//! Each source gives its things (a grid meter, an inverter, a home battery)
//! as devices of their own (`device.rs`), in HomeSM's signs and units
//! (`model.rs`). Every source behind one address is read in turn by one
//! task, over one connection (`source.rs`, `modbus.rs`). Sources are kept in
//! `sources.json` (`store.rs`).

#[cfg(test)]
mod broken_tests;
mod device;
mod fronius;
mod huawei;
mod modbus;
mod model;
mod setup;
mod source;
mod store;
mod sungrow;
mod sunspec;
mod tesla;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::Duration;

use homesm_modkit::{Args, Notifier, Request};
use homesm_protocol::{
    Availability, Health, HealthState, ModuleInfo, RpcError, SetupFlow, code, connects, purpose,
};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::device::{Sender, describe, device_id};
use crate::modbus::Client;
use crate::source::{FromLink, Member, Timing};
use crate::store::{Entry, Store};

/// Messages from the tasks and the set-up conversations, at most.
const EVENTS: usize = 64;
/// The longest health detail sent.
const MAX_DETAIL: usize = 1000;

/// The names people look for when they add one.
pub const BRANDS: [&str; 8] = [
    "SunSpec",
    "Fronius",
    "Tesla Powerwall",
    "Huawei",
    "Sungrow",
    "SMA",
    "SolarEdge",
    "KOSTAL",
];

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("solar", "Solar and batteries", env!("CARGO_PKG_VERSION"))
        .offers(&["setup", "remove"])
        .setup(vec![
            SetupFlow::new("add", "Add a solar inverter or battery").purpose(purpose::ADD),
        ])
        .connects(&[connects::LAN])
        .brands(&BRANDS)
}

fn arg<T: std::str::FromStr>(args: &Args, name: &str) -> Option<T> {
    args.rest
        .iter()
        .position(|a| a == name)
        .and_then(|i| args.rest.get(i + 1))
        .and_then(|v| v.parse().ok())
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("solar");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let ms = |name: &str| arg::<u64>(&args, name).map(Duration::from_millis);
    let d = Timing::default();
    let timing = Timing {
        every: ms("--every-ms"),
        totals: ms("--totals-ms").unwrap_or(d.totals),
        silence: ms("--stale-ms").unwrap_or(d.silence),
        retry: ms("--retry-ms").unwrap_or(d.retry),
        settle: ms("--settle-ms"),
        refused: ms("--refused-ms").unwrap_or(d.refused),
    };
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let mut m = Module::new(dir, notifier, timing);
        m.start();
        m.run(requests).await;
    });
    let result = runner.run(&args).await;
    task.abort();
    let _ = task.await;
    result
}

/// A source being read.
struct Live {
    /// What the core was last told of its devices: `unknown` from the
    /// module's start until it is read or found that it cannot be.
    told: Availability,
    /// Why it cannot be read now.
    problem: Option<String>,
    sender: Sender,
}

pub(crate) struct Module {
    notifier: Notifier,
    dir: PathBuf,
    timing: Timing,
    store: Store,
    broken: Option<String>,
    /// Why `private/` cannot be read: its secrets are not used, and it is
    /// never written over.
    private_broken: Option<String>,
    /// Each address's task, by `host:port`.
    tasks: BTreeMap<String, JoinHandle<()>>,
    live: BTreeMap<String, Live>,
    link_tx: mpsc::Sender<FromLink>,
    link_rx: mpsc::Receiver<FromLink>,
    events_tx: mpsc::Sender<setup::Event>,
    events_rx: mpsc::Receiver<setup::Event>,
    flows: HashMap<String, setup::Flow>,
    sent_health: Option<(HealthState, Option<String>)>,
}

impl Module {
    fn new(dir: PathBuf, notifier: Notifier, timing: Timing) -> Module {
        let (mut store, broken) = match store::load(&dir) {
            Ok(s) => (s, None),
            Err(e) => (Store::default(), Some(e)),
        };
        let private_broken = store::load_private(&dir, &mut store).err();
        let (link_tx, link_rx) = mpsc::channel(EVENTS);
        let (events_tx, events_rx) = mpsc::channel(EVENTS);
        Module {
            notifier,
            dir,
            timing,
            store,
            broken,
            private_broken,
            tasks: BTreeMap::new(),
            live: BTreeMap::new(),
            link_tx,
            link_rx,
            events_tx,
            events_rx,
            flows: HashMap::new(),
            sent_health: None,
        }
    }

    fn start(&mut self) {
        let mut addresses: Vec<String> = Vec::new();
        for e in self.store.sources.clone() {
            self.begin_source(&e);
            if !addresses.contains(&e.address()) {
                addresses.push(e.address());
            }
        }
        for a in addresses {
            self.start_address(&a);
        }
        // A Powerwall whose password is not kept here (restored from a
        // backup, which holds none) is not signed in with none.
        let bare: Vec<String> = self
            .store
            .sources
            .iter()
            .filter(|e| needs_password(e))
            .map(|e| e.id.clone())
            .collect();
        for id in bare {
            self.cannot_read(&id, NO_PASSWORD);
        }
        if let Some(why) = self.broken.as_ref().or(self.private_broken.as_ref()) {
            tracing::warn!("{why}");
        }
        tracing::info!("{} sources", self.store.sources.len());
        self.report_health();
    }

    /// Describes a source's devices as they were last seen.
    fn begin_source(&mut self, e: &Entry) {
        for (key, seen) in &e.seen {
            if e.removed.contains(key) {
                continue;
            }
            // A device a hybrid took in is only ever offline: described so,
            // that it can be removed.
            let a = if e.absorbed.contains(key) {
                Availability::Offline
            } else {
                Availability::Unknown
            };
            self.notifier.device(describe(&e.id, key, seen, a));
        }
        self.live.insert(
            e.id.clone(),
            Live {
                told: Availability::Unknown,
                problem: None,
                sender: Sender::default(),
            },
        );
    }

    /// Stops an address's task while a set-up reads one of its sources.
    fn pause_address(&mut self, address: &str) {
        if let Some(t) = self.tasks.remove(address) {
            t.abort();
        }
    }

    /// Starts an address's task anew with every source it has now.
    fn start_address(&mut self, address: &str) {
        self.pause_address(address);
        let entries: Vec<&Entry> = self
            .store
            .sources
            .iter()
            .filter(|e| e.address() == address)
            .collect();
        let Some(first) = entries.first() else {
            return;
        };
        let client = first.maker.modbus().then(|| {
            Client::new(
                first.host.clone(),
                first.port,
                self.timing.pace(first.maker.pace(first.way)),
            )
        });
        let members = entries
            .iter()
            .filter(|e| !needs_password(e))
            .map(|e| Member {
                id: e.id.clone(),
                reader: e.reader(),
                every: e.maker.every(e.way),
            })
            .collect();
        let task = source::spawn(client, members, self.link_tx.clone(), self.timing);
        self.tasks.insert(address.to_owned(), task);
    }

    fn save(&self) {
        if self.broken.is_some() {
            return;
        }
        if let Err(e) = store::save(&self.dir, &self.store) {
            tracing::warn!("writing {} failed: {e}", store::FILE);
        }
        if self.private_broken.is_none()
            && let Err(e) = store::save_private(&self.dir, &self.store)
        {
            tracing::warn!("writing {} failed: {e}", store::PRIVATE_FILE);
        }
    }

    fn report_health(&mut self) {
        let mut problems = Vec::new();
        for why in [&self.broken, &self.private_broken].into_iter().flatten() {
            problems.push(format!("{why}; fix or remove the file, then restart the module"));
        }
        for e in &self.store.sources {
            let mut at = e.shown();
            if let Some(c) = at.get_mut(0..1) {
                c.make_ascii_uppercase();
            }
            if let Some(p) = self.live.get(&e.id).and_then(|l| l.problem.as_ref()) {
                problems.push(format!("{at}: {p}"));
            }
            if let Some(w) = absorbed_words(e) {
                problems.push(format!("{at}: {w}"));
            }
        }
        let state = if problems.is_empty() {
            HealthState::Ok
        } else {
            HealthState::Degraded
        };
        let detail: Option<String> = (!problems.is_empty()).then(|| {
            let mut d = problems.join("; ");
            if d.len() > MAX_DETAIL {
                let mut cut = MAX_DETAIL;
                while !d.is_char_boundary(cut) {
                    cut -= 1;
                }
                d.truncate(cut);
            }
            d
        });
        let now = (state, detail);
        if self.sent_health.as_ref() == Some(&now) {
            return;
        }
        self.sent_health = Some(now.clone());
        self.notifier.health(Health::new(now.0).detail(now.1));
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
                Some(e) = self.link_rx.recv() => self.on_link(e),
                Some(e) = self.events_rx.recv() => self.event(e),
            }
        }
        for (_, t) in std::mem::take(&mut self.tasks) {
            t.abort();
        }
        tracing::info!("stopped");
    }

    /// Answers a request. Returns true on shutdown.
    fn handle(&mut self, req: Request) -> bool {
        match req {
            Request::Command { reply, .. } => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "these inverters and batteries are read, not controlled",
                )));
            }
            Request::OperationStart { reply, .. } => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "the solar module has no long operations",
                )));
            }
            Request::OperationCancel { reply, .. } => {
                let _ = reply.send(Ok(()));
            }
            Request::SetupStart { params, reply } => {
                let _ = reply.send(self.setup_start(params));
            }
            Request::SetupStep { params, reply } => {
                let _ = reply.send(Ok(self.setup_step(params)));
            }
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

    /// Removes one device; its source goes too once none of its devices is
    /// left.
    fn remove(&mut self, device: &str) -> Result<(), RpcError> {
        let unknown = || RpcError::new(code::UNKNOWN_DEVICE, format!("no device {device}"));
        let (i, key) = self
            .store
            .sources
            .iter()
            .enumerate()
            .find_map(|(i, e)| {
                e.seen
                    .keys()
                    .find(|k| !e.removed.contains(k) && device_id(&e.id, k) == device)
                    .map(|k| (i, k.clone()))
            })
            .ok_or_else(unknown)?;
        let e = &mut self.store.sources[i];
        e.absorbed.retain(|k| *k != key);
        e.removed.push(key);
        let gone = e.devices().is_empty();
        let (id, address) = (e.id.clone(), e.address());
        self.notifier.removed(device);
        if gone {
            self.store.sources.remove(i);
            self.live.remove(&id);
            self.start_address(&address);
            tracing::info!("removed {id}: none of its devices is left");
        }
        self.save();
        self.report_health();
        Ok(())
    }

    pub(crate) fn on_link(&mut self, e: FromLink) {
        match e {
            FromLink::Read { id, things, totals } => self.on_read(&id, things, totals),
            FromLink::Down { id, why } => self.cannot_read(&id, why.words()),
        }
    }

    /// A source's read: its devices described anew where they gave more,
    /// online, and their readings.
    fn on_read(&mut self, id: &str, things: Vec<model::Thing>, totals: bool) {
        let Some(i) = self.store.sources.iter().position(|e| e.id == id) else {
            return;
        };
        let Some(live) = self.live.get_mut(id) else {
            return;
        };
        let was = std::mem::replace(&mut live.told, Availability::Online);
        let cleared = live.problem.take().is_some();
        let e = &mut self.store.sources[i];
        let mut changed = false;
        let mut described = Vec::new();
        for t in &things {
            if e.removed.contains(&t.key) {
                continue;
            }
            let new = !e.seen.contains_key(&t.key);
            // A device a hybrid took in that is a device of its own again.
            let back = e.absorbed.contains(&t.key);
            e.absorbed.retain(|k| *k != t.key);
            let seen = e
                .seen
                .entry(t.key.clone())
                .or_insert_with(|| device::Seen::new(t.kind));
            if seen.take(t) || new || back {
                changed = true;
                described.push(t.key.clone());
                self.notifier
                    .device(describe(id, &t.key, seen, Availability::Online));
            }
        }
        // A meter or battery device a hybrid of this read took in as its
        // part: offline, never announced again, until it is removed.
        let taken = absorbed_by(e, &things);
        for key in &taken {
            let d = device_id(id, key);
            self.notifier.availability(&d, Availability::Offline);
            live.sender.forget(&d);
            e.absorbed.push(key.clone());
            changed = true;
            tracing::info!("{d}: a part of its hybrid inverter; the device can be removed");
        }
        if was != Availability::Online {
            for key in e
                .seen
                .keys()
                .filter(|k| !e.removed.contains(k) && !e.absorbed.contains(k) && !described.contains(k))
            {
                self.notifier
                    .availability(&device_id(id, key), Availability::Online);
            }
        }
        let now = homesm_base::time::now_ms();
        for t in &things {
            if e.removed.contains(&t.key) {
                continue;
            }
            for r in live.sender.readings(&device_id(id, &t.key), t, totals, now) {
                self.notifier.reading(r);
            }
        }
        if changed {
            self.save();
        }
        if cleared {
            tracing::info!("{id}: read again");
        }
        if cleared || !taken.is_empty() {
            self.report_health();
        }
    }

    /// A source cannot be read: its devices offline, whether it was read
    /// since the start or not.
    fn cannot_read(&mut self, id: &str, why: &str) {
        let Some(e) = self.store.sources.iter().find(|e| e.id == id) else {
            return;
        };
        let Some(live) = self.live.get_mut(id) else {
            return;
        };
        if live.told != Availability::Offline {
            live.told = Availability::Offline;
            for d in e.live_devices() {
                self.notifier.availability(&d, Availability::Offline);
                live.sender.forget(&d);
            }
        }
        if live.problem.as_deref() != Some(why) {
            tracing::warn!("{id}: {why}");
            live.problem = Some(why.to_owned());
            self.report_health();
        }
    }
}

/// What health says of a Powerwall with no password kept here.
const NO_PASSWORD: &str = "it has no password kept here, as a backup holds none: it is read again once it is added once more with \"Add a solar inverter or battery\" and its customer password";

/// A Powerwall whose password is not kept here: it is not read.
fn needs_password(e: &Entry) -> bool {
    e.maker == source::Maker::Tesla && e.password.is_empty()
}

/// The keys of the devices a read's hybrid took in: a meter or a battery
/// device of one stream, of the kind of one of the hybrid's parts, that the
/// read gives no more.
fn absorbed_by(e: &Entry, things: &[model::Thing]) -> Vec<String> {
    let kinds: Vec<model::Kind> = things
        .iter()
        .filter(|t| !t.streams.is_empty())
        .flat_map(|t| t.streams.iter().map(|s| s.kind))
        .filter(|k| matches!(k, model::Kind::Grid | model::Kind::Battery))
        .collect();
    e.seen
        .iter()
        .filter(|(k, s)| {
            !s.streams()
                && kinds.contains(&s.kind)
                && !e.removed.contains(k)
                && !e.absorbed.contains(k)
                && things.iter().all(|t| t.key != **k)
        })
        .map(|(k, _)| k.clone())
        .collect()
}

/// What health says of a source's devices its hybrid took in.
fn absorbed_words(e: &Entry) -> Option<String> {
    if e.absorbed.is_empty() {
        return None;
    }
    let hybrid = e
        .seen
        .iter()
        .find(|(_, s)| s.streams())
        .map(|(k, _)| device_id(&e.id, k))
        .unwrap_or_default();
    let ids: Vec<String> = e.absorbed.iter().map(|k| device_id(&e.id, k)).collect();
    let one = ids.len() == 1;
    Some(format!(
        "{} {} {} a part of its hybrid inverter {hybrid}: {} can be removed, and {} role moved to the hybrid's part with POST /energy/roles/replace (the Energy page's replace)",
        if one { "the device" } else { "the devices" },
        ids.join(" and "),
        if one { "is" } else { "are" },
        if one { "it" } else { "they" },
        if one { "its" } else { "their" },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_offers_one_conversation_on_the_home_network() {
        let i = info();
        assert_eq!(i.id, "solar");
        assert_eq!(i.name, "Solar and batteries");
        assert_eq!(i.setup.len(), 1);
        assert_eq!(i.setup[0].id, "add");
        assert_eq!(i.setup[0].title, "Add a solar inverter or battery");
        assert_eq!(i.connects, ["lan"]);
    }
}
