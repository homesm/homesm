//! homesm-p1: the P1 smart meter reader (id `p1`, `docs/modules/p1.md`).
//! A smart meter's P1 port sends a telegram every second (DSMR 5,
//! Belgium's e-MUCS) or every ten (DSMR 2.2 to 4): its energy registers,
//! its power, its phases and the gas and water meters on its M-Bus. The
//! module reads it three ways:
//!
//! - a **USB cable** on this machine: the serial port at 115,200 baud 8N1
//!   (DSMR 4 and 5, e-MUCS) or 9,600 baud 7E1 (DSMR 2.2 and 3), through
//!   `homesm-serial`;
//! - a **network bridge** that passes the raw telegrams on over TCP
//!   (ser2net, an ESPHome stream server);
//! - **HomeWizard's P1 meter** over its local API v2 (HTTPS, a token got
//!   by pressing its button), or v1 where its firmware has no v2, asked
//!   every second (every ten for a meter older than DSMR 5).
//!
//! One device per meter, kind `grid_meter` with its `grid` part (a reader of M-Bus meters
//! alone that of their kind, or none), with the parts `meter.rs` describes. Each meter's connection is a task of its own (`link.rs`); the
//! telegrams are checked (`dsmr.rs`: a CRC that fails drops the telegram,
//! counted in the module's health) and turned into readings here. Meters
//! are kept in `meters.json`.

#[cfg(test)]
mod broken_tests;
mod dsmr;
mod homewizard;
mod link;
mod measure;
mod meter;
mod setup;
mod store;

#[cfg(test)]
mod load_tests;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::Duration;

use homesm_modkit::{Args, Notifier, Request};
use homesm_protocol::{
    Availability, Health, HealthState, ModuleInfo, RpcError, SetupFlow, code, connects, purpose,
};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::dsmr::Bad;
use crate::link::{FromLink, Timing};
use crate::measure::Measurement;
use crate::meter::Meter;
use crate::store::{Entry, Store};

/// Messages from the connections and the set-up conversations, at most.
const EVENTS: usize = 64;
/// How long an mDNS search for HomeWizard P1 meters listens (`--discovery-ms`).
const DISCOVERY: Duration = Duration::from_secs(3);
/// How long the set-up listens at one speed for a first telegram (`--listen-ms`):
/// more than the ten seconds between two telegrams of an older meter.
const LISTEN: Duration = Duration::from_secs(12);
/// A meter with no telegram for this long cannot be read (`--stale-ms`).
const STALE: Duration = Duration::from_secs(60);
/// How long the set-up waits for a HomeWizard P1 meter's button to be
/// pressed (`--button-ms`).
const BUTTON: Duration = Duration::from_secs(60);
/// The longest health detail sent.
const MAX_DETAIL: usize = 1000;

/// The names people look for when they add a meter.
pub const BRANDS: [&str; 9] = [
    "P1 smart meter",
    "HomeWizard",
    "DSMR",
    "Fluvius",
    "Iskra",
    "Kaifa",
    "Landis+Gyr",
    "Sagemcom",
    "Kamstrup",
];

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("p1", "P1 smart meters", env!("CARGO_PKG_VERSION"))
        .offers(&["setup", "remove"])
        .setup(vec![
            SetupFlow::new("add", "Add a smart meter (P1)").purpose(purpose::ADD),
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
    homesm_modkit::init_logging("p1");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let ms = |name: &str, default: Duration| arg(&args, name).map(Duration::from_millis).unwrap_or(default);
    let timing = Timing {
        silence: ms("--stale-ms", STALE),
        retry: ms("--retry-ms", Timing::default().retry),
    };
    let options = Options {
        timing,
        stale: ms("--stale-ms", STALE),
        listen: ms("--listen-ms", LISTEN),
        discovery: ms("--discovery-ms", DISCOVERY),
        button: ms("--button-ms", BUTTON),
        // Where serial ports are looked for (`--dev`, for tests).
        dev: arg::<String>(&args, "--dev").map_or_else(|| PathBuf::from("/dev"), PathBuf::from),
    };
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let mut m = Module::new(dir, notifier, options);
        m.start();
        m.run(requests).await;
    });
    let result = runner.run(&args).await;
    task.abort();
    let _ = task.await;
    result
}

struct Options {
    timing: Timing,
    stale: Duration,
    listen: Duration,
    discovery: Duration,
    button: Duration,
    dev: PathBuf,
}

/// A meter being read.
struct Live {
    meter: Meter,
    task: JoinHandle<()>,
    /// What the core was last told of it: `unknown` from its start until it
    /// is read or found that it cannot be.
    told: Availability,
    last: Option<Instant>,
    /// Why it cannot be read now.
    problem: Option<String>,
    checksum: u32,
    damaged: u32,
}

pub(crate) struct Module {
    notifier: Notifier,
    dir: PathBuf,
    dev: PathBuf,
    timing: Timing,
    stale: Duration,
    listen: Duration,
    discovery: Duration,
    /// How long the set-up waits for a HomeWizard P1 meter's button.
    pub(crate) button: Duration,
    store: Store,
    /// What is kept in `private/`: HomeWizard's API v2 tokens.
    pub(crate) private: store::Private,
    /// Why `private/` cannot be read: it is not written over until it is
    /// read again.
    pub(crate) private_unread: Option<String>,
    /// Why a token could not be kept, for the health.
    pub(crate) private_unsaved: Option<String>,
    broken: Option<String>,
    live: BTreeMap<String, Live>,
    link_tx: mpsc::Sender<FromLink>,
    link_rx: mpsc::Receiver<FromLink>,
    events_tx: mpsc::Sender<setup::Event>,
    events_rx: mpsc::Receiver<setup::Event>,
    flows: HashMap<String, setup::Flow>,
    /// The counts of dropped telegrams changed since health was last sent.
    counted: bool,
    sent_health: Option<(HealthState, Option<String>)>,
}

impl Module {
    fn new(dir: PathBuf, notifier: Notifier, o: Options) -> Module {
        let (store, broken) = match store::load(&dir) {
            Ok(s) => (s, None),
            Err(e) => (Store::default(), Some(e)),
        };
        let (private, private_unread) = match store::load_private(&dir) {
            Ok(p) => (p, None),
            Err(e) => (store::Private::default(), Some(e)),
        };
        let (link_tx, link_rx) = mpsc::channel(EVENTS);
        let (events_tx, events_rx) = mpsc::channel(EVENTS);
        Module {
            notifier,
            dir,
            dev: o.dev,
            timing: o.timing,
            stale: o.stale,
            listen: o.listen,
            discovery: o.discovery,
            button: o.button,
            store,
            private,
            private_unread,
            private_unsaved: None,
            broken,
            live: BTreeMap::new(),
            link_tx,
            link_rx,
            events_tx,
            events_rx,
            flows: HashMap::new(),
            counted: false,
            sent_health: None,
        }
    }

    fn start(&mut self) {
        for e in self.store.meters.clone() {
            self.start_meter(&e);
        }
        if let Some(why) = &self.broken {
            tracing::warn!("{why}");
        }
        tracing::info!("{} meters", self.live.len());
        self.report_health();
    }

    /// Describes a meter as it was last seen and starts its connection.
    fn start_meter(&mut self, e: &Entry) {
        let meter = Meter::new(e.id.clone(), e.seen.clone(), e.link.reached());
        self.notifier.device(meter.describe(Availability::Unknown));
        let token = self.private.token_for(&e.id, &e.link);
        let task = link::spawn(
            e.id.clone(),
            e.link.clone(),
            token,
            self.link_tx.clone(),
            self.timing,
        );
        self.live.insert(
            e.id.clone(),
            Live {
                meter,
                task,
                told: Availability::Unknown,
                last: None,
                problem: None,
                checksum: 0,
                damaged: 0,
            },
        );
    }

    /// Starts a meter's connection again with what is kept of it now.
    fn restart(&mut self, id: &str) {
        if let Some(l) = self.live.remove(id) {
            l.task.abort();
        }
        if let Some(e) = self.store.meters.iter().find(|e| e.id == id).cloned() {
            self.start_meter(&e);
        }
        self.report_health();
    }

    fn save(&self) {
        if self.broken.is_some() {
            return;
        }
        if let Err(e) = store::save(&self.dir, &self.store) {
            tracing::warn!("writing {} failed: {e}", store::FILE);
        }
    }

    /// Writes what is kept in `private/`, never over a file that could not
    /// be read; why it could not, said in the health too.
    pub(crate) fn save_private(&mut self) -> Result<(), String> {
        let result = match &self.private_unread {
            Some(why) => Err(why.clone()),
            None => store::save_private(&self.dir, &self.private).map_err(|e| {
                format!(
                    "{}/{} could not be written: {e}",
                    homesm_protocol::PRIVATE_DIR,
                    store::PRIVATE_FILE
                )
            }),
        };
        let unsaved = result.as_ref().err().map(|why| {
            format!("HomeSM could not keep a HomeWizard P1 meter's key ({why}): it is refused after a restart until it is added again")
        });
        if self.private_unsaved != unsaved {
            if let Some(u) = &unsaved {
                tracing::warn!("{u}");
            }
            self.private_unsaved = unsaved;
            self.report_health();
        }
        result
    }

    fn shown(&self, id: &str) -> String {
        self.store
            .meters
            .iter()
            .find(|e| e.id == id)
            .map_or_else(|| id.to_owned(), |e| e.link.shown())
    }

    fn report_health(&mut self) {
        let mut problems = Vec::new();
        let mut notes = Vec::new();
        if let Some(why) = &self.broken {
            problems.push(format!("{why}; fix or remove the file, then restart the module"));
        }
        if let Some(why) = &self.private_unread {
            problems.push(format!(
                "{why}: HomeSM keeps no key of a HomeWizard P1 meter until it is fixed or removed"
            ));
        }
        if let Some(why) = &self.private_unsaved {
            problems.push(why.clone());
        }
        for (id, l) in &self.live {
            let at = self.shown(id);
            if let Some(p) = &l.problem {
                problems.push(format!("The smart meter on {at}: {p}"));
            }
            let count = |n: u32, one: &str, many: &str| {
                if n == 1 {
                    format!("1 telegram from {at} {one}")
                } else {
                    format!("{n} telegrams from {at} {many}")
                }
            };
            if l.checksum > 0 {
                notes.push(count(
                    l.checksum,
                    "failed its checksum and was dropped",
                    "failed their checksum and were dropped",
                ));
            }
            if l.damaged > 0 {
                notes.push(count(
                    l.damaged,
                    "came damaged or cut off and was dropped",
                    "came damaged or cut off and were dropped",
                ));
            }
        }
        let state = if problems.is_empty() {
            HealthState::Ok
        } else {
            HealthState::Degraded
        };
        problems.extend(notes);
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
        self.counted = false;
        if self.sent_health.as_ref() == Some(&now) {
            return;
        }
        self.sent_health = Some(now.clone());
        self.notifier.health(Health::new(now.0).detail(now.1));
    }

    async fn run(&mut self, mut requests: mpsc::Receiver<Request>) {
        let mut tick =
            tokio::time::interval((self.stale / 6).clamp(Duration::from_millis(50), Duration::from_secs(5)));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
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
                _ = tick.tick() => self.on_tick(),
            }
        }
        for (_, l) in std::mem::take(&mut self.live) {
            l.task.abort();
        }
        tracing::info!("stopped");
    }

    /// Answers a request. Returns true on shutdown.
    fn handle(&mut self, req: Request) -> bool {
        match req {
            Request::Command { reply, .. } => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "a smart meter takes no commands",
                )));
            }
            Request::OperationStart { reply, .. } => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "the P1 module has no long operations",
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

    fn remove(&mut self, device: &str) -> Result<(), RpcError> {
        let Some(at) = self.store.meters.iter().position(|e| e.id == device) else {
            return Err(RpcError::new(code::UNKNOWN_DEVICE, format!("no device {device}")));
        };
        self.store.meters.remove(at);
        if let Some(l) = self.live.remove(device) {
            l.task.abort();
        }
        self.save();
        if self.private.tokens.remove(device).is_some() {
            let _ = self.save_private();
        }
        self.notifier.removed(device);
        self.report_health();
        tracing::info!("removed {device}");
        Ok(())
    }

    fn on_link(&mut self, e: FromLink) {
        match e {
            FromLink::Telegram { id, m } => self.on_telegram(&id, &m),
            FromLink::Dropped { id, bad, n } => {
                if let Some(l) = self.live.get_mut(&id) {
                    match bad {
                        Bad::Checksum => l.checksum = l.checksum.saturating_add(n),
                        Bad::Damaged => l.damaged = l.damaged.saturating_add(n),
                    }
                    tracing::debug!("{id}: {n} telegrams dropped ({bad:?})");
                    self.counted = true;
                }
            }
            FromLink::Down { id, why } => self.cannot_read(&id, why),
        }
    }

    /// A telegram, or HomeWizard's answer: its readings, and the device
    /// anew when it described more.
    pub(crate) fn on_telegram(&mut self, id: &str, m: &Measurement) {
        let Some(l) = self.live.get_mut(id) else {
            return;
        };
        let u = l.meter.update(m, homesm_base::time::now_ms());
        if let Some((before, now)) = &u.new_equipment {
            tracing::warn!(
                "{id}: the meter now says equipment id {now}, where it said {before}; the device stays the same"
            );
        }
        let was = std::mem::replace(&mut l.told, Availability::Online);
        l.last = Some(Instant::now());
        let cleared = l.problem.take().is_some();
        match u.described {
            Some(d) => self.notifier.device(d),
            None if was != Availability::Online => self.notifier.availability(id, Availability::Online),
            None => {}
        }
        for r in u.readings {
            self.notifier.reading(r);
        }
        if u.seen_changed {
            let seen = self.live.get(id).map(|l| l.meter.seen.clone());
            if let (Some(seen), Some(e)) = (seen, self.store.meters.iter_mut().find(|e| e.id == id)) {
                e.seen = seen;
            }
            self.save();
        }
        if cleared {
            tracing::info!("{id}: read again");
            self.report_health();
        }
    }

    /// A meter cannot be read: offline, whether it was read before or not
    /// since its start (the cable unplugged when the module starts, a
    /// bridge down, HomeWizard's API off, a new address that does not answer).
    fn cannot_read(&mut self, id: &str, why: String) {
        let Some(l) = self.live.get_mut(id) else {
            return;
        };
        if l.told != Availability::Offline {
            l.told = Availability::Offline;
            l.meter.offline();
            self.notifier.availability(id, Availability::Offline);
        }
        if l.problem.as_deref() != Some(why.as_str()) {
            tracing::warn!("{id}: {why}");
            l.problem = Some(why);
            self.report_health();
        }
    }

    fn on_tick(&mut self) {
        let stale = self.stale;
        let silent: Vec<String> = self
            .live
            .iter()
            .filter(|(_, l)| l.told == Availability::Online && l.last.is_some_and(|t| t.elapsed() > stale))
            .map(|(id, _)| id.clone())
            .collect();
        for id in silent {
            self.cannot_read(
                &id,
                format!("no telegram came for {} seconds", stale.as_secs().max(1)),
            );
        }
        if self.counted {
            self.report_health();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_offers_one_conversation_on_the_home_network() {
        let i = info();
        assert_eq!(i.id, "p1");
        assert_eq!(i.setup.len(), 1);
        assert_eq!(i.setup[0].id, "add");
        assert_eq!(i.setup[0].title, "Add a smart meter (P1)");
        assert_eq!(i.connects, ["lan"]);
    }
}
