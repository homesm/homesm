//! The module `calsync`: calendars of accounts and links, synced both
//! ways (docs/modules/calsync.md; module-protocol.md, "Calendars").
//!
//! Each calendar is a device with one part, `main`, with the capability
//! `calendar`. Its events stay in the module's own store
//! (`private/calsync.db`); the core keeps only an index of what happens
//! from a day back to 37 days ahead, which the module keeps with
//! `calendar.horizon`, and makes every value and the events `started`,
//! `ended`, `soon` and `reminder` itself. The module sends `added`,
//! `changed` and `removed` when its store takes a change from the account
//! (never for an occurrence entering or leaving the stretch, a full read,
//! or the echo of its own write), and `write_failed` when it gives a write
//! up. It knows no names, rooms, rights or levels.
//!
//! Writes are commands on the one command path: each is kept durably in
//! the store's outbox and ended `stored` for a core that reads it, then
//! written into the account by read-modify-write, retried from 1 minute to
//! 1 hour, and given up after 24 hours. A meeting is never written.
//!
//! Limits: [`MAX_CALENDARS`] calendars, [`MAX_OBJECTS`] objects each, the
//! window from [`BACK`] back to [`AHEAD`] ahead, the outbox's
//! ([`store::MAX_OUTBOX_CALENDAR`], [`store::MAX_OUTBOX`]), 500
//! occurrences of a calendar in the index.

#[cfg(test)]
mod broken_tests;
pub mod caldav;
pub mod fields;
pub mod google;
pub mod graph;
pub mod ics;
pub mod link;
mod setup;
pub mod store;
mod work;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use homesm_base::time::{DAY, HOUR, MINUTE, now_ms};
use homesm_base::tz::TimeZone;
use homesm_base::{Cause, CauseBy, Data};
use homesm_modkit::https::Client;
use homesm_modkit::{Args, Notifier, RangeAnswer, Request};
use homesm_oauth::oauth::Tokens;
use homesm_protocol::{
    AccountWrite, Adopted, Availability, CalendarAccountState, CalendarAdopted, CalendarDays,
    CalendarEntries, CalendarEntry, CalendarHorizon, CalendarOccurrence, CalendarPage, CalendarRangeParams,
    CalendarState, CommandParams, DayCount, Device, Event, EventWhole, Health, Identifier, ModuleInfo,
    OpState, Operation, OtherVersion, Part, PartCapability, RangeMode, RpcError, SetupFlow, SyncState, code,
    connects, offer, purpose,
};
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

use crate::fields::{Change, Fields, Occ, When};
use crate::store::{Account, Cal, Obj, Out, Store};
use crate::work::{Auth, Fail, ReadJob, Round, WriteJob, Wrote};

pub const MODULE: &str = "calsync";
const CAP: &str = "calendar";
const PART: &str = "main";
/// External calendars of the installation, every home's together: the
/// module is one process for a building's homes too.
pub const MAX_CALENDARS: usize = 200;
/// External calendars of one home: the core says how many more a home may
/// link (`setup.start`'s `room`) and counts them.
pub const HOME_CALENDARS: u32 = 20;
/// Objects kept of one calendar.
pub const MAX_OBJECTS: usize = 5_000;
/// The window read: 35 days back to 13 months ahead.
pub const BACK: i64 = 35 * DAY;
pub const AHEAD: i64 = 396 * DAY;
/// The stretch the core's index holds: a day back to 37 days ahead.
pub const HORIZON_BACK: i64 = DAY;
pub const HORIZON_AHEAD: i64 = 37 * DAY;
/// Occurrences of one calendar in the index, and in one message.
const INDEX_CAP: usize = homesm_protocol::MAX_CALENDAR_OCCURRENCES;
const MESSAGE: usize = homesm_protocol::MAX_HORIZON_ITEMS;
/// While a person looks: read every 2 minutes.
const WATCHED: i64 = 2 * MINUTE;
/// A write the account has not taken after this long is given up.
const GIVE_UP: i64 = 24 * HOUR;
/// Retries back off from a minute to an hour.
const RETRY_FIRST: i64 = MINUTE;
const RETRY_LAST: i64 = HOUR;
/// Results of tasks waiting for the loop.
const DONE_QUEUE: usize = 256;
/// Reads and writes in flight at once, all calendars together.
const IN_FLIGHT: usize = 4;
/// What is written of the time of the last read without a change, at most.
const KEEP_MARKERS: i64 = 6 * HOUR;
/// How far past the window an object that started before it is looked at
/// for an occurrence still to come: 10 years.
const LOOK_AHEAD: i64 = 3_660 * DAY;

/// Where an object lies against the window read, with its first start
/// there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lies {
    In(i64),
    Ahead(i64),
    Past,
}

impl Lies {
    /// Those in the window first, then those ahead, each nearest first.
    fn order(self) -> (u8, i64) {
        match self {
            Lies::In(s) => (0, s),
            Lies::Ahead(s) => (1, s),
            Lies::Past => (2, 0),
        }
    }
}

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new(MODULE, "Calendars", env!("CARGO_PKG_VERSION"))
        .offers(&[offer::SETUP, offer::REMOVE, offer::REFRESH, offer::CALENDAR])
        .setup(vec![
            SetupFlow::new(setup::LINK, "Link a calendar").purpose(purpose::ADD),
            SetupFlow::new(setup::WRITE, "Allow saving in this account").purpose(purpose::WRITE),
            SetupFlow::new(setup::AGAIN, "Sign in again").purpose(purpose::RECONNECT),
            SetupFlow::new(setup::OWN_APP, "Use your own Google or Microsoft app"),
        ])
        .connects(&[connects::SERVICE])
        .brands(&[
            "Google Calendar",
            "Outlook",
            "iCloud",
            "Nextcloud",
            "Fastmail",
            "CalDAV",
        ])
}

/// The providers' addresses, other ones given for tests:
/// `--google-auth-url`, `--google-oauth-url`, `--google-api-url`,
/// `--microsoft-login-url`, `--graph-url`.
#[derive(Debug, Clone, Default)]
pub struct Urls {
    pub google: google::Urls,
    pub graph: graph::Urls,
}

fn options(rest: &[String]) -> Urls {
    let arg = |name: &str| {
        rest.iter()
            .position(|a| a == name)
            .and_then(|i| rest.get(i + 1))
            .map(|s| s.trim_end_matches('/').to_owned())
    };
    let d = Urls::default();
    Urls {
        google: google::Urls {
            auth: arg("--google-auth-url").unwrap_or(d.google.auth),
            oauth: arg("--google-oauth-url").unwrap_or(d.google.oauth),
            api: arg("--google-api-url").unwrap_or(d.google.api),
        },
        graph: graph::Urls {
            login: arg("--microsoft-login-url").unwrap_or(d.graph.login),
            graph: arg("--graph-url").unwrap_or(d.graph.graph),
        },
    }
}

/// HomeSM's own apps at Google and Microsoft, set when HomeSM is built or
/// when it runs (`homesm_oauth::setting`): Google's web client
/// (`HOMESM_GOOGLE_CLIENT_ID`, `_SECRET`) for new sign-ins, its old device
/// client (`HOMESM_GOOGLE_DEVICE_CLIENT_ID`, `_SECRET`) for tokens issued to
/// it, and Microsoft's public client (`HOMESM_MICROSOFT_CLIENT_ID`).
#[derive(Debug, Clone, Default)]
pub struct Apps {
    pub google: Option<google::Client>,
    pub google_device: Option<google::Client>,
    pub microsoft: Option<String>,
}

impl Apps {
    /// The apps as built in or set when the module runs; `--google-client-id`,
    /// `--google-client-secret`, `--google-device-client-id`,
    /// `--google-device-client-secret` and `--microsoft-client-id` among
    /// the module's arguments take precedence (for tests).
    pub fn from_settings(rest: &[String]) -> Apps {
        use homesm_oauth::setting;
        let arg = |name: &str| {
            rest.iter()
                .position(|a| a == name)
                .and_then(|i| rest.get(i + 1))
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        };
        let google = |id: (&str, &str, Option<&'static str>), secret: (&str, &str, Option<&'static str>)| {
            arg(id.0).or_else(|| setting(id.1, id.2)).map(|i| google::Client {
                id: i,
                secret: arg(secret.0)
                    .or_else(|| setting(secret.1, secret.2))
                    .map(homesm_oauth::Secret::new),
            })
        };
        Apps {
            google: google(
                (
                    "--google-client-id",
                    "HOMESM_GOOGLE_CLIENT_ID",
                    option_env!("HOMESM_GOOGLE_CLIENT_ID"),
                ),
                (
                    "--google-client-secret",
                    "HOMESM_GOOGLE_CLIENT_SECRET",
                    option_env!("HOMESM_GOOGLE_CLIENT_SECRET"),
                ),
            ),
            google_device: google(
                (
                    "--google-device-client-id",
                    "HOMESM_GOOGLE_DEVICE_CLIENT_ID",
                    option_env!("HOMESM_GOOGLE_DEVICE_CLIENT_ID"),
                ),
                (
                    "--google-device-client-secret",
                    "HOMESM_GOOGLE_DEVICE_CLIENT_SECRET",
                    option_env!("HOMESM_GOOGLE_DEVICE_CLIENT_SECRET"),
                ),
            ),
            microsoft: arg("--microsoft-client-id").or_else(|| {
                setting(
                    "HOMESM_MICROSOFT_CLIENT_ID",
                    option_env!("HOMESM_MICROSOFT_CLIENT_ID"),
                )
            }),
        }
    }
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging(MODULE);
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let store = Store::open(&args.data_dir).map_err(std::io::Error::other)?;
    let urls = options(&args.rest);
    let rest = args.rest.clone();
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let subscribed = runner.core_subscribed();
    let reads = runner.core_reads();
    let data = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let (tx, rx) = mpsc::channel(DONE_QUEUE);
        let mut m = Module::new(notifier, store, urls, Apps::from_settings(&rest), tx, data);
        m.start();
        m.run(requests, rx, subscribed, reads).await;
    });
    let result = runner.run(&args).await;
    task.abort();
    let _ = task.await;
    result
}

/// What a task gives back to the loop.
pub(crate) enum Done {
    Read {
        device: String,
        result: Result<Round, Fail>,
        tokens: Option<Tokens>,
    },
    Wrote {
        op: String,
        result: Wrote,
        tokens: Option<Tokens>,
    },
    Flow(setup::FlowDone),
}

/// A calendar while the module runs.
#[derive(Debug, Default)]
struct Live {
    cal: Cal,
    /// The index's occurrences as last sent: a fingerprint of each, by
    /// occurrence id ([`fingerprint`]). What changed is told apart by it,
    /// and the occurrences themselves are made again from the store.
    horizon: BTreeMap<Box<str>, u64>,
    left_out: u32,
    objects: u32,
    next_read: i64,
    reading: bool,
    watch_until: i64,
    /// The next read sends no events (after a new sign-in, a hand-over).
    quiet: bool,
    failures: u32,
    unreachable: bool,
    /// The markers changed in memory and are not written yet.
    dirty: bool,
    written_at: i64,
    last_state: Option<CalendarState>,
    /// The local day whose midnight was last seen.
    day: i64,
    /// The set-up conversation that added it, while the module runs: named
    /// in its announcements, so that the core gives it to that
    /// conversation's home and starter.
    flow: Option<String>,
}

pub(crate) struct Module {
    n: Notifier,
    store: Store,
    http: Arc<Client>,
    urls: Urls,
    apps: Apps,
    accounts: BTreeMap<String, Account>,
    access: HashMap<String, Tokens>,
    cals: BTreeMap<String, Live>,
    flows: HashMap<String, setup::Flow>,
    /// How many more calendars each open `link_calendar` may add, as the
    /// core said (`room`).
    rooms: HashMap<String, u32>,
    done: mpsc::Sender<Done>,
    subscribed: bool,
    stored: bool,
    in_flight: HashSet<String>,
    /// Ops a core that does not read `stored` waits for, with their deadline.
    waiting: HashMap<String, i64>,
    zone: String,
    data: PathBuf,
    /// Started again: the writes waiting are tried at once.
    fresh: bool,
}

pub(crate) fn short(key: &str) -> String {
    use sha2::{Digest, Sha256};
    const ALPHA: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
    let d = Sha256::digest(key.as_bytes());
    let mut out = String::new();
    let mut acc: u32 = 0;
    let mut bits = 0;
    for b in d.iter().take(13) {
        acc = (acc << 8) | u32::from(*b);
        bits += 8;
        while bits >= 5 && out.len() < 20 {
            bits -= 5;
            out.push(ALPHA[((acc >> bits) & 31) as usize] as char);
        }
    }
    out
}

/// The UID of a new CalDAV object from its href (`…/<uid>.ics`).
pub(crate) fn uid_of_href(href: &str) -> String {
    let last = href.rsplit('/').next().unwrap_or(href);
    homesm_dav::href_path(last.trim_end_matches(".ics"))
}

/// A cause as text, for a provider's origin mark: `rule:<id>`.
pub(crate) fn origin_text(c: &Cause) -> String {
    format!("{}:{}", c.by.as_str(), c.id.clone().unwrap_or_default())
}

/// The zone this machine is in, for a calendar that names none.
fn machine_zone() -> String {
    std::env::var("TZ")
        .ok()
        .filter(|z| TimeZone::named(z).is_some())
        .or_else(|| {
            let link = std::fs::read_link("/etc/localtime").ok()?;
            let l = link.to_string_lossy();
            let (_, z) = l.split_once("zoneinfo/")?;
            TimeZone::named(z).map(|_| z.to_owned())
        })
        .unwrap_or_else(|| "UTC".into())
}

fn provider_name(p: &str) -> &'static str {
    match p {
        "google" => "Google",
        "microsoft" => "Outlook",
        "icloud" => "iCloud",
        "caldav" => "CalDAV",
        _ => "the link",
    }
}

fn refuse(code_: i32, msg: impl Into<String>) -> RpcError {
    RpcError::new(code_, msg)
}

/// A fingerprint of an occurrence as it is sent, every field of it: two
/// that differ in anything differ in it, but for a chance of one in 2^64.
fn fingerprint(o: &CalendarOccurrence) -> u64 {
    use std::hash::Hasher;
    /// Hashes what is written into it.
    struct Hashing<'a>(&'a mut std::collections::hash_map::DefaultHasher);
    impl std::io::Write for Hashing<'_> {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.write(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let _ = serde_json::to_writer(Hashing(&mut h), o);
    h.finish()
}

impl Module {
    fn new(
        n: Notifier,
        store: Store,
        urls: Urls,
        apps: Apps,
        done: mpsc::Sender<Done>,
        data: PathBuf,
    ) -> Module {
        let mut hosts: Vec<String> = Vec::new();
        for u in [
            &urls.google.api,
            &urls.google.oauth,
            &urls.graph.graph,
            &urls.graph.login,
        ] {
            if let Some(h) = u.split("://").nth(1).and_then(|r| r.split(['/', ':']).next()) {
                hosts.push(h.to_owned());
            }
        }
        Module {
            n,
            store,
            http: Arc::new(Client::new(hosts)),
            urls,
            apps,
            accounts: BTreeMap::new(),
            access: HashMap::new(),
            cals: BTreeMap::new(),
            flows: HashMap::new(),
            rooms: HashMap::new(),
            done,
            subscribed: false,
            stored: false,
            in_flight: HashSet::new(),
            waiting: HashMap::new(),
            zone: machine_zone(),
            data,
            fresh: true,
        }
    }

    /// Takes up what the store holds. Its markers are trusted: a calendar
    /// read less than its interval ago is read when that interval is over,
    /// not again at once, and the index is worked out once, as the full set
    /// the core's `subscribe` asks for.
    fn start(&mut self) {
        match self.store.accounts() {
            Ok(a) => self.accounts = a.into_iter().map(|a| (a.id.clone(), a)).collect(),
            Err(e) => tracing::warn!("calsync: the accounts cannot be read: {e}"),
        }
        let now = now_ms();
        match self.store.cals() {
            Ok(cs) => {
                for mut c in cs {
                    if self.store.drop_bodiless(&c.device).unwrap_or(0) > 0 {
                        // Objects kept by their ETag alone are read again.
                        c.token = None;
                        c.etag = None;
                        c.modified = None;
                        c.synced_at = None;
                        let _ = self.store.put_cal(&c);
                    }
                    let objects = self.store.count_objects(&c.device).unwrap_or(0);
                    let tz = Self::index_tz(&c);
                    // Those due one after the other, 2 s apart; the others
                    // when their interval since the last read is over.
                    let every = i64::from(c.every) * MINUTE;
                    let soonest = now + (self.cals.len() as i64) * 2_000;
                    let due = c.synced_at.map_or(soonest, |at| at + every);
                    let live = Live {
                        objects,
                        next_read: due.clamp(soonest, (now + every).max(soonest)),
                        day: tz.local_day(now),
                        written_at: now,
                        cal: c,
                        ..Live::default()
                    };
                    self.cals.insert(live.cal.device.clone(), live);
                }
            }
            Err(e) => tracing::warn!("calsync: the calendars cannot be read: {e}"),
        }
        for d in self.cals.keys().cloned().collect::<Vec<_>>() {
            self.announce(&d);
        }
        self.n.health(Health::ok());
    }

    fn tz(&self, c: &Cal) -> TimeZone {
        TimeZone::named(&c.zone).unwrap_or_else(TimeZone::utc)
    }

    /// The zone whose midnights the index follows: the calendar's home's
    /// (`calendar.configure`'s `zone`), the calendar's own until the core
    /// said it.
    fn index_tz(c: &Cal) -> TimeZone {
        c.home_zone
            .as_deref()
            .and_then(TimeZone::named)
            .or_else(|| TimeZone::named(&c.zone))
            .unwrap_or_else(TimeZone::utc)
    }

    async fn run(
        &mut self,
        mut requests: mpsc::Receiver<Request>,
        mut done: mpsc::Receiver<Done>,
        mut subscribed: watch::Receiver<bool>,
        mut reads: watch::Receiver<Vec<String>>,
    ) {
        loop {
            let wake = self.next_wake();
            tokio::select! {
                r = requests.recv() => match r {
                    Some(Request::Shutdown { .. }) | None => {
                        self.flush_markers(true);
                        return;
                    }
                    Some(r) => self.request(r),
                },
                Some(d) = done.recv() => self.finished(d),
                Ok(()) = subscribed.changed() => {
                    let on = *subscribed.borrow();
                    self.subscribed = on;
                    if on {
                        self.stored = reads.borrow().iter().any(|r| r == homesm_protocol::reads::STORED);
                        for d in self.cals.keys().cloned().collect::<Vec<_>>() {
                            self.rebuild_horizon(&d, true);
                            if let Some(l) = self.cals.get_mut(&d) {
                                l.last_state = None;
                            }
                            self.send_state(&d);
                        }
                    }
                }
                Ok(()) = reads.changed() => {
                    self.stored = reads.borrow().iter().any(|r| r == homesm_protocol::reads::STORED);
                }
                _ = tokio::time::sleep(std::time::Duration::from_millis(wake.saturating_sub(now_ms()).clamp(0, 60_000) as u64)) => {
                    self.due();
                }
            }
        }
    }

    // ------------------------------------------------------------ timers

    /// When the loop wakes next: the first read or write due that can
    /// start. While every slot is taken a task's end wakes it (`done`); a
    /// write behind an earlier one of its event, or of an account signed
    /// out, does not wake it.
    fn next_wake(&self) -> i64 {
        let now = now_ms();
        let mut at = now + 60_000;
        if self.in_flight.len() >= IN_FLIGHT {
            return at;
        }
        for l in self.cals.values() {
            if !l.reading {
                at = at.min(l.next_read);
            }
        }
        if let Ok(out) = self.store.outbox() {
            for (i, o) in out.iter().enumerate() {
                if self.in_flight.contains(&o.op) || Self::behind(&out[..i], o) || !self.may_send(o) {
                    continue;
                }
                // Started again: the writes waiting go at once.
                at = at.min(if self.fresh { now } else { o.next_at });
            }
        }
        at.max(now)
    }

    /// A write waits while an earlier one of the same event (`earlier`:
    /// the outbox before it, in the order taken) waits or is in flight:
    /// writes of one event go one at a time, each merged over what the one
    /// before it left.
    fn behind(earlier: &[Out], o: &Out) -> bool {
        earlier.iter().any(|e| e.cal == o.cal && e.event == o.event)
    }

    /// Whether a write's account can take it now: signed in, with a way to
    /// sign in.
    fn may_send(&self, o: &Out) -> bool {
        self.cals
            .get(&o.cal)
            .and_then(|l| self.accounts.get(&l.cal.account))
            .is_some_and(|a| a.signed_in)
    }

    fn due(&mut self) {
        let now = now_ms();
        // Midnight: the day that comes into the stretch.
        for d in self.cals.keys().cloned().collect::<Vec<_>>() {
            let day = self.cals.get(&d).map(|l| Self::index_tz(&l.cal).local_day(now));
            if let (Some(day), Some(l)) = (day, self.cals.get_mut(&d))
                && l.day != day
            {
                l.day = day;
                self.prune_aged(&d);
                self.rebuild_horizon(&d, false);
            }
        }
        // Reads due.
        let due: Vec<String> = self
            .cals
            .iter()
            .filter(|(_, l)| !l.reading && l.next_read <= now)
            .map(|(d, _)| d.clone())
            .collect();
        for d in due {
            if self.in_flight.len() >= IN_FLIGHT {
                break;
            }
            self.read(&d);
        }
        // Writes due, and those to give up.
        if let Ok(out) = self.store.outbox() {
            for (i, o) in out.iter().enumerate() {
                if self.in_flight.contains(&o.op) || (o.next_at > now && !self.fresh) {
                    continue;
                }
                if now - o.made > GIVE_UP {
                    self.give_up(
                        o,
                        "unreachable",
                        "the account did not take the change for 24 hours",
                    );
                    continue;
                }
                if Self::behind(&out[..i], o) {
                    continue;
                }
                if self.in_flight.len() >= IN_FLIGHT {
                    break;
                }
                self.deliver(o);
            }
        }
        self.fresh = false;
        // A core that does not read `stored`: its commands end at their deadline.
        let late: Vec<String> = self
            .waiting
            .iter()
            .filter(|(_, d)| **d <= now)
            .map(|(o, _)| o.clone())
            .collect();
        for op in late {
            self.waiting.remove(&op);
            self.n.operation(
                Operation::new(&op, OpState::Unknown)
                    .evidence("not yet saved in the account; it will be when it can"),
            );
        }
        let _ = self.store.expire_others(now);
        for d in self.cals.keys().cloned().collect::<Vec<_>>() {
            self.send_state(&d);
        }
        self.flush_markers(false);
    }

    /// Writes the time of the last read and the sync markers kept in
    /// memory: at most every few hours, or at shutdown.
    fn flush_markers(&mut self, all: bool) {
        let now = now_ms();
        for l in self.cals.values_mut() {
            if l.dirty && (all || now - l.written_at > KEEP_MARKERS) {
                let _ = self.store.apply_round(&l.cal, &[], &[], None);
                l.dirty = false;
                l.written_at = now;
            }
        }
    }

    // ------------------------------------------------------------ requests

    fn request(&mut self, r: Request) {
        match r {
            Request::Command { params, reply } => {
                let _ = reply.send(self.command(params));
            }
            Request::SetupStart { params, reply } => {
                let _ = reply.send(self.setup_start(params));
            }
            Request::SetupStep { params, reply } => {
                let _ = reply.send(self.setup_step(params));
            }
            Request::RemoveDevice { device, reply } => {
                let _ = reply.send(self.remove(&device));
            }
            Request::RefreshDevice { device, reply } => {
                let ok = match self.cals.get_mut(&device) {
                    None => Err(refuse(code::UNKNOWN_DEVICE, format!("no calendar {device}"))),
                    Some(l) => {
                        l.next_read = now_ms();
                        Ok(())
                    }
                };
                let _ = reply.send(ok);
                self.due();
            }
            Request::CalendarRange { params, reply } => {
                let _ = reply.send(self.range(params));
            }
            Request::CalendarWatch { params, reply } => {
                let until = params.until.min(now_ms() + homesm_protocol::MAX_WATCH_MS);
                for c in &params.calendars {
                    if let Some(l) = self.cals.get_mut(c) {
                        l.watch_until = l.watch_until.max(until);
                        l.next_read = l.next_read.min(now_ms() + WATCHED);
                    }
                }
                let _ = reply.send(Ok(()));
            }
            Request::CalendarConfigure { params, reply } => {
                let ok = match self.cals.get_mut(&params.calendar) {
                    None => Err(refuse(
                        code::UNKNOWN_DEVICE,
                        format!("no calendar {}", params.calendar),
                    )),
                    Some(l) => {
                        let every = params
                            .every
                            .clamp(homesm_protocol::MIN_EVERY, homesm_protocol::MAX_EVERY);
                        // A zone the module does not know keeps the one it has.
                        let zone = params
                            .zone
                            .filter(|z| TimeZone::named(z).is_some())
                            .or_else(|| l.cal.home_zone.clone());
                        let moved = zone != l.cal.home_zone;
                        if l.cal.every != every || l.cal.edit != params.edit || moved {
                            l.cal.every = every;
                            l.cal.edit = params.edit;
                            l.cal.home_zone = zone;
                            let _ = self.store.put_cal(&l.cal);
                        }
                        if moved {
                            // The index's stretch starts at the home's midnight.
                            l.day = Self::index_tz(&l.cal).local_day(now_ms());
                        }
                        Ok(moved)
                    }
                };
                let moved = matches!(ok, Ok(true));
                let _ = reply.send(ok.map(drop));
                if moved {
                    self.rebuild_horizon(&params.calendar, false);
                }
                self.send_state(&params.calendar);
            }
            Request::CalendarAdopt { params, reply } => {
                let _ = reply.send(self.adopt(params.entries));
            }
            Request::CalendarHandover { reply, .. } => {
                // calsync hands nothing over: it is where calendars go.
                let _ = reply.send(Ok(CalendarEntries::new(Vec::new())));
            }
            Request::Backup { folder, reply } => {
                // Nothing of this module is in a backup: the store and its
                // secrets are in private/.
                let _ = reply.send(
                    homesm_modkit::copy_for_backup(&self.data.join("not-in-backups"), &folder)
                        .map_err(|e| refuse(code::INTERNAL, e.to_string())),
                );
            }
            other => other.refuse(),
        }
    }

    // ------------------------------------------------------------ inventory and state

    fn device(&self, l: &Live) -> Device {
        let provider = self
            .accounts
            .get(&l.cal.account)
            .map(|a| a.provider.as_str())
            .unwrap_or("link");
        let features: &[&str] = match provider {
            "link" => &["track"],
            _ => &["write", "change", "track"],
        };
        let cap = PartCapability::new(CAP).with_features(features);
        Device::new(
            l.cal.device.clone(),
            vec![Identifier::new("vendor", format!("calsync:{}", l.cal.device))],
            Availability::Online,
            vec![Part::new(PART, vec![cap])],
        )
        .maker(provider_name(provider).to_owned())
        .model(format!("{} calendar", provider_name(provider)))
        .flow(l.flow.clone())
        .kind("calendar".to_owned())
        .service(true)
        .suggested_name(l.cal.name.clone())
        .description(format!(
            "A calendar of {}, read every {} minutes{}.",
            provider_name(provider),
            l.cal.every,
            if provider == "link" { "; read only" } else { "" }
        ))
    }

    fn announce(&self, device: &str) {
        if let Some(l) = self.cals.get(device) {
            self.n.device(self.device(l));
        }
    }

    fn state_of(&self, l: &Live) -> CalendarState {
        let now = now_ms();
        let acc = self.accounts.get(&l.cal.account);
        let provider = acc.map(|a| a.provider.clone()).unwrap_or_else(|| "link".into());
        let signed_in = acc.is_none_or(|a| a.signed_in);
        let stale = l
            .cal
            .synced_at
            .is_none_or(|s| now - s > 3 * i64::from(l.cal.every) * MINUTE);
        let state = if !signed_in {
            SyncState::SignInAgain
        } else if l.unreachable {
            SyncState::Unreachable
        } else if stale && l.cal.synced_at.is_some() {
            SyncState::Stale
        } else if l.left_out > 0 {
            SyncState::TooLarge
        } else {
            SyncState::Ok
        };
        let write = match (provider.as_str(), acc.map(|a| a.write)) {
            (_, _) if !l.cal.writable => AccountWrite::None,
            ("caldav" | "icloud", _) => AccountWrite::Password,
            ("link", _) => AccountWrite::None,
            (_, Some(w)) => w,
            (_, None) => AccountWrite::None,
        };
        let account = CalendarAccountState::new(l.cal.account.clone(), &provider, write)
            .app(acc.and_then(|a| a.app.clone()))
            .own(l.cal.own);
        CalendarState::new(l.cal.device.clone(), state, account)
            .synced_at(l.cal.synced_at)
            .objects(Some(l.objects))
            .left_out((l.left_out > 0).then_some(l.left_out))
    }

    fn send_state(&mut self, device: &str) {
        let Some(l) = self.cals.get(device) else { return };
        let st = self.state_of(l);
        if l.last_state.as_ref() == Some(&st) {
            return;
        }
        if let Some(l) = self.cals.get_mut(device) {
            l.last_state = Some(st.clone());
        }
        if self.subscribed {
            self.n.calendar_state(st);
        }
    }

    // ------------------------------------------------------------ the index

    fn provider_of(&self, c: &Cal) -> String {
        self.accounts
            .get(&c.account)
            .map(|a| a.provider.clone())
            .unwrap_or_else(|| "link".into())
    }

    /// The module's own accounts among an event's attendees, by their
    /// `calendar.state` id, at most [`homesm_protocol::MAX_ATTENDEES`]:
    /// the core fills the event's people with their owners.
    fn accounts_among(&self, addresses: &[String]) -> Vec<String> {
        if addresses.is_empty() {
            return Vec::new();
        }
        let mut out: Vec<String> = self
            .accounts
            .values()
            .filter(|a| {
                // Its own addresses, and a Google account's calendars by
                // their ids, the first of which is its address.
                a.own
                    .iter()
                    .map(String::as_str)
                    .chain(
                        self.cals
                            .values()
                            .filter(|l| l.cal.account == a.id && l.cal.remote.contains('@'))
                            .map(|l| l.cal.remote.as_str()),
                    )
                    .any(|o| addresses.contains(&crate::fields::address(o)))
            })
            .map(|a| a.id.clone())
            .collect();
        out.sort();
        out.truncate(homesm_protocol::MAX_ATTENDEES);
        out
    }

    fn own_of(&self, c: &Cal) -> Vec<String> {
        self.accounts
            .get(&c.account)
            .map(|a| a.own.clone())
            .unwrap_or_default()
    }

    /// The occurrences of one event's objects, as HomeSM shows them (with
    /// the writes waiting applied).
    fn event_occurrences(&self, c: &Cal, objs: &[Obj], from: i64, to: i64) -> Vec<Occ> {
        let provider = self.provider_of(c);
        let tz = self.tz(c);
        let own = self.own_of(c);
        let shown = |o: &Obj| {
            o.pending
                .clone()
                .or_else(|| o.body.clone())
                .filter(|b| !b.is_empty())
        };
        match provider.as_str() {
            "google" => {
                let items: Vec<Value> = objs
                    .iter()
                    .filter_map(&shown)
                    .filter_map(|b| serde_json::from_str(&b).ok())
                    .collect();
                let refs: Vec<&Value> = items.iter().collect();
                google::occurrences(&refs, &tz, &c.remote, from, to)
            }
            "microsoft" => objs
                .iter()
                .filter_map(&shown)
                .filter_map(|b| serde_json::from_str::<Value>(&b).ok())
                .filter(|v| v.get("type").and_then(Value::as_str) != Some("seriesMaster"))
                .filter_map(|v| graph::occurrence(&v, &own, &tz, from, to))
                .collect(),
            _ => objs
                .iter()
                .filter_map(&shown)
                .filter_map(|b| ics::parse(&b).ok())
                .flat_map(|cal| ics::occurrences(&cal, &tz, &own, from, to))
                .collect(),
        }
    }

    /// What HomeSM maps of an event from its objects' `which` version.
    fn event_fields(&self, c: &Cal, objs: &[Obj], pending: bool) -> Option<Fields> {
        let provider = self.provider_of(c);
        let tz = self.tz(c);
        let own = self.own_of(c);
        let body = |o: &Obj| {
            if pending {
                o.pending.clone().or_else(|| o.body.clone())
            } else {
                o.body.clone()
            }
            .filter(|b| !b.is_empty())
        };
        match provider.as_str() {
            "google" => {
                let master = objs.iter().find(|o| o.rid == o.event).or_else(|| objs.first())?;
                let v: Value = serde_json::from_str(&body(master)?).ok()?;
                Some(google::fields(&v, &tz, &c.remote))
            }
            "microsoft" => {
                // A series' own fields: its master's where the store keeps
                // it, else those of an occurrence not changed on its own.
                let items: Vec<Value> = objs
                    .iter()
                    .filter_map(&body)
                    .filter_map(|b| serde_json::from_str(&b).ok())
                    .collect();
                let kind = |v: &Value, k: &str| v.get("type").and_then(Value::as_str) == Some(k);
                let v = items
                    .iter()
                    .find(|v| kind(v, "seriesMaster"))
                    .or_else(|| items.iter().find(|v| !kind(v, "exception")))
                    .or_else(|| items.first())?;
                Some(graph::fields(v, &own))
            }
            _ => {
                let cal = ics::parse(&body(objs.first()?)?).ok()?;
                let (m, _) = ics::split(&cal);
                m.map(|m| ics::fields_of(m, &tz, &own))
            }
        }
    }

    /// Where an object lies against the window read, 35 days back to 13
    /// months ahead: with an occurrence in it, ahead of it (first started
    /// after its start, or with an occurrence in the [`LOOK_AHEAD`] after
    /// it), or ended before it.
    fn lies(&self, c: &Cal, o: &Obj, now: i64) -> Lies {
        let one = std::slice::from_ref(o);
        if let Some(s) = self
            .event_occurrences(c, one, now - BACK, now + AHEAD)
            .iter()
            .map(|x| x.starts)
            .min()
        {
            return Lies::In(s);
        }
        let tz = self.tz(c);
        let first = self
            .event_fields(c, one, true)
            .and_then(|f| f.starts)
            .map(|w| w.instant(&tz));
        let master = if self.provider_of(c) == "microsoft" {
            o.pending
                .as_ref()
                .or(o.body.as_ref())
                .and_then(|b| serde_json::from_str::<Value>(b).ok())
                .filter(graph::is_master)
        } else {
            None
        };
        match (first, &master) {
            // A Graph series' master holds no occurrence of its own: it lies
            // where its series' range does.
            (_, Some(m)) => match graph::series_days(m) {
                Some((_, Some(last)))
                    if graph::recurrence_zone(m, &tz).at_day_time(last + 1, 0) <= now - BACK =>
                {
                    Lies::Past
                }
                _ => Lies::In(first.unwrap_or(now)),
            },
            (Some(s), None) if s >= now - BACK => Lies::Ahead(s),
            _ => self
                .event_occurrences(c, one, now + AHEAD, now + AHEAD + LOOK_AHEAD)
                .iter()
                .map(|x| x.starts)
                .min()
                .map_or(Lies::Past, Lies::Ahead),
        }
    }

    /// Objects whose occurrences all ended before the window, dropped at
    /// the day's change: an event leaving the window fires nothing.
    fn prune_aged(&mut self, device: &str) {
        let Some(c) = self.cals.get(device).map(|l| l.cal.clone()) else {
            return;
        };
        let now = now_ms();
        let waiting: HashSet<String> = self
            .store
            .outbox()
            .unwrap_or_default()
            .into_iter()
            .filter(|w| w.cal == device)
            .map(|w| w.rid)
            .collect();
        let aged: Vec<String> = self
            .store
            .objects(device)
            .unwrap_or_default()
            .into_iter()
            .filter(|o| o.pending.is_none() && o.body.is_some() && !waiting.contains(&o.rid))
            .filter(|o| self.lies(&c, o, now) == Lies::Past)
            .map(|o| o.rid)
            .collect();
        if aged.is_empty() {
            return;
        }
        if let Err(e) = self.store.drop_objects(device, &aged) {
            tracing::warn!("calsync: {device}: what left the window could not be dropped: {e}");
            return;
        }
        let objects = self.store.count_objects(device).unwrap_or(0);
        if let Some(l) = self.cals.get_mut(device) {
            l.objects = objects;
        }
    }

    fn uid_of(&self, c: &Cal, objs: &[Obj]) -> Option<String> {
        let provider = self.provider_of(c);
        let o = objs.first()?;
        let b = o.pending.clone().or_else(|| o.body.clone())?;
        match provider.as_str() {
            "google" => serde_json::from_str::<Value>(&b)
                .ok()?
                .get("iCalUID")?
                .as_str()
                .map(str::to_owned),
            "microsoft" => serde_json::from_str::<Value>(&b)
                .ok()?
                .get("iCalUId")?
                .as_str()
                .map(str::to_owned),
            _ => ics::parse(&b).ok().and_then(|c| ics::uid(&c)),
        }
    }

    fn to_occurrence(
        &self,
        c: &Cal,
        event: &str,
        uid: Option<&str>,
        o: &Occ,
        first: &Obj,
    ) -> CalendarOccurrence {
        let id = match &o.key {
            Some(k) => format!("{event}~{k}"),
            None => event.to_owned(),
        };
        let f = &o.fields;
        CalendarOccurrence::new(id, event, o.starts, o.ends)
            .uid(uid.map(str::to_owned))
            .all_day(o.all_day)
            .zone(
                f.zone
                    .clone()
                    .filter(|z| TimeZone::named(z).is_some())
                    .or_else(|| Some(c.zone.clone())),
            )
            .title(f.title.clone())
            .place(f.place.clone())
            .tags(f.tags.clone())
            .status(f.status.clone().filter(|s| s != "confirmed"))
            .busy((!f.busy).then_some(false))
            .private(f.private)
            .meeting(f.meeting)
            .declined(f.declined)
            .attendees(self.accounts_among(&f.addresses))
            .repeats(o.key.is_some())
            .changed(o.changed)
            .reminders(f.reminders.clone())
            .copy_of(first.copy_of.clone())
            .origin(first.origin.clone())
    }

    /// Every event of a calendar with its objects.
    fn by_event(&self, device: &str) -> BTreeMap<String, Vec<Obj>> {
        Self::grouped(self.store.objects(device).unwrap_or_default())
    }

    /// Objects by their event.
    fn grouped(objs: Vec<Obj>) -> BTreeMap<String, Vec<Obj>> {
        let mut out: BTreeMap<String, Vec<Obj>> = BTreeMap::new();
        for o in objs {
            out.entry(o.event.clone()).or_default().push(o);
        }
        out
    }

    /// The stretch of the core's index, as the core works it out: from the
    /// start of the day before the home's today to 37 days after today's
    /// start (calendars.rs, `window`).
    fn horizon_window(c: &Cal) -> (i64, i64) {
        let tz = Self::index_tz(c);
        let today = tz.at_day_time(tz.local_day(now_ms()), 0);
        (today - HORIZON_BACK, today + HORIZON_AHEAD)
    }

    fn occurrences_now(
        &self,
        c: &Cal,
        event: &str,
        objs: &[Obj],
        from: i64,
        to: i64,
    ) -> Vec<CalendarOccurrence> {
        let Some(first) = objs.first() else {
            return Vec::new();
        };
        let uid = self.uid_of(c, objs);
        self.event_occurrences(c, objs, from, to)
            .iter()
            .map(|o| self.to_occurrence(c, event, uid.as_deref(), o, first))
            .collect()
    }

    /// Works out a calendar's index again; with `full` sends it as a full
    /// set, else what differs from what was sent.
    fn rebuild_horizon(&mut self, device: &str, full: bool) {
        let Some(c) = self.cals.get(device).map(|l| l.cal.clone()) else {
            return;
        };
        let (from, to) = Self::horizon_window(&c);
        let mut all: Vec<CalendarOccurrence> = Vec::new();
        for (event, objs) in Self::grouped(self.store.shown_objects(device).unwrap_or_default()) {
            all.extend(self.occurrences_now(&c, &event, &objs, from, to));
        }
        all.sort_by(|a, b| (a.starts, a.ends, &a.occurrence).cmp(&(b.starts, b.ends, &b.occurrence)));
        let left_out = all.len().saturating_sub(INDEX_CAP) as u32;
        all.truncate(INDEX_CAP);
        let prints: Vec<u64> = all.iter().map(fingerprint).collect();
        let new: BTreeMap<Box<str>, u64> = all
            .iter()
            .zip(&prints)
            .map(|(o, f)| (Box::from(o.occurrence.as_str()), *f))
            .collect();
        let Some(l) = self.cals.get_mut(device) else {
            return;
        };
        if full {
            l.horizon = new;
            l.cal.version = 0;
            if !self.subscribed {
                return;
            }
            let n = all.len().div_ceil(MESSAGE).max(1);
            let mut items = all.into_iter();
            for i in 0..n {
                l.cal.version += 1;
                let chunk: Vec<CalendarOccurrence> = items.by_ref().take(MESSAGE).collect();
                let mut h = CalendarHorizon::new(device, l.cal.version, from, to)
                    .full(i == 0)
                    .more(i + 1 < n)
                    .upsert(chunk);
                if i == 0 {
                    h = h.left_out((left_out > 0).then_some(left_out));
                }
                self.n.calendar_horizon(h);
            }
            return;
        }
        let upsert: Vec<CalendarOccurrence> = all
            .into_iter()
            .zip(prints)
            .filter(|(o, f)| l.horizon.get(o.occurrence.as_str()) != Some(f))
            .map(|(o, _)| o)
            .collect();
        let remove: Vec<String> = l
            .horizon
            .keys()
            .filter(|k| !new.contains_key(*k))
            .map(|k| k.to_string())
            .collect();
        l.horizon = new;
        if (upsert.is_empty() && remove.is_empty()) || !self.subscribed {
            return;
        }
        for chunk in upsert.chunks(MESSAGE) {
            l.cal.version += 1;
            let h = CalendarHorizon::new(device, l.cal.version, from, to).upsert(chunk.to_vec());
            self.n.calendar_horizon(h);
        }
        for chunk in remove.chunks(MESSAGE) {
            l.cal.version += 1;
            self.n.calendar_horizon(
                CalendarHorizon::new(device, l.cal.version, from, to).remove(chunk.to_vec()),
            );
        }
    }

    // ------------------------------------------------------------ events

    fn event_data(
        &self,
        c: &Cal,
        event: &str,
        f: &Fields,
        objs: &[Obj],
        changed: Option<&str>,
    ) -> BTreeMap<String, Data> {
        let (from, to) = Self::horizon_window(c);
        let tz = self.tz(c);
        let first = self.event_occurrences(c, objs, from, to).into_iter().next();
        let (starts, ends, occurrence) = match &first {
            Some(o) => (
                o.starts,
                o.ends,
                o.key
                    .as_ref()
                    .map_or_else(|| event.to_owned(), |k| format!("{event}~{k}")),
            ),
            None => (
                f.starts.map_or(0, |w| w.instant(&tz)),
                f.ends.map_or(0, |w| w.instant(&tz)),
                event.to_owned(),
            ),
        };
        let mut d = BTreeMap::new();
        d.insert("text".into(), f.title.clone().map_or(Data::Null, Data::Text));
        d.insert("event".into(), Data::Text(event.to_owned()));
        d.insert("occurrence".into(), Data::Text(occurrence));
        d.insert("starts".into(), Data::Number(starts as f64));
        d.insert("ends".into(), Data::Number(ends as f64));
        d.insert("all_day".into(), Data::Bool(f.starts.is_some_and(When::is_day)));
        if let Some(p) = &f.place {
            d.insert("place".into(), Data::Text(p.clone()));
        }
        if !f.tags.is_empty() {
            d.insert("tags".into(), Data::Text(f.tags.join(",")));
        }
        d.insert("busy".into(), Data::Bool(f.busy));
        d.insert("private".into(), Data::Bool(f.private));
        d.insert("kind".into(), Data::Text("event".into()));
        if let Some(o) = objs.first().and_then(|o| o.origin.as_ref()) {
            d.insert("origin".into(), Data::Text(origin_text(o)));
        }
        if let Some(ch) = changed {
            d.insert("changed".into(), Data::Text(ch.to_owned()));
        }
        d
    }

    #[allow(clippy::too_many_arguments)]
    fn send_event(
        &self,
        c: &Cal,
        kind: &str,
        event: &str,
        f: &Fields,
        objs: &[Obj],
        changed: Option<&str>,
        cause: Option<Cause>,
    ) {
        if objs.iter().any(|o| o.copy_of.is_some()) {
            // A copy is never an event of its own: the core applies a
            // change found in it to the original.
            return;
        }
        let data = self.event_data(c, event, f, objs, changed);
        self.n
            .send_event(Event::new(&c.device, PART, CAP, kind).data(data).cause(cause));
    }

    // ------------------------------------------------------------ reading

    fn auth_for(&self, a: &Account) -> Option<Auth> {
        match a.provider.as_str() {
            "google" => {
                let client = self.google_client_for(a)?;
                let app = google::app(&self.urls.google, &client, &[]);
                Some(work::oauth_auth(app, a, self.access.get(&a.id).cloned()))
            }
            "microsoft" => {
                let id = a.client_id.clone().or_else(|| self.microsoft_app())?;
                let app = graph::app(&self.urls.graph, &id, &[]);
                Some(work::oauth_auth(app, a, self.access.get(&a.id).cloned()))
            }
            "caldav" | "icloud" => Some(Auth::Password(caldav::Auth {
                user: a.user.clone().unwrap_or_default(),
                password: a.secrets.password.clone()?,
            })),
            _ => Some(Auth::Link(a.secrets.url.clone()?)),
        }
    }

    /// The Google app an account's tokens refresh with: the one they were
    /// issued to.
    pub(crate) fn google_client_for(&self, a: &Account) -> Option<google::Client> {
        let id = a.client_id.clone()?;
        let own = self.own_google();
        for c in [self.apps.google.clone(), self.apps.google_device.clone(), own]
            .into_iter()
            .flatten()
        {
            if c.id == id {
                return Some(c);
            }
        }
        Some(google::Client {
            id,
            secret: a.secrets.client_secret.clone(),
        })
    }

    pub(crate) fn own_google(&self) -> Option<google::Client> {
        let id = self.store.meta("own_google_id").ok().flatten()?;
        Some(google::Client {
            id,
            secret: self
                .store
                .meta("own_google_secret")
                .ok()
                .flatten()
                .map(homesm_oauth::Secret::new),
        })
    }

    pub(crate) fn microsoft_app(&self) -> Option<String> {
        self.store
            .meta("own_microsoft_id")
            .ok()
            .flatten()
            .or_else(|| self.apps.microsoft.clone())
    }

    fn read(&mut self, device: &str) {
        let Some(l) = self.cals.get(device) else { return };
        let Some(acc) = self.accounts.get(&l.cal.account).cloned() else {
            return;
        };
        if !acc.signed_in {
            if let Some(l) = self.cals.get_mut(device) {
                l.next_read = now_ms() + HOUR;
            }
            return;
        }
        let Some(auth) = self.auth_for(&acc) else {
            if let Some(l) = self.cals.get_mut(device) {
                l.next_read = now_ms() + HOUR;
            }
            return;
        };
        let known = self.store.etags(device).unwrap_or_default();
        let now = now_ms();
        let job = ReadJob {
            provider: acc.provider.clone(),
            auth,
            cal: l.cal.clone(),
            known,
            window: (now - BACK, now + AHEAD),
            google: self.urls.google.clone(),
            graph: self.urls.graph.clone(),
            zone: self.tz(&l.cal),
        };
        if let Some(l) = self.cals.get_mut(device) {
            l.reading = true;
        }
        self.in_flight.insert(format!("read:{device}"));
        let (http, tx, device) = (self.http.clone(), self.done.clone(), device.to_owned());
        tokio::spawn(async move {
            let (result, tokens) = work::read(http, job).await;
            let _ = tx
                .send(Done::Read {
                    device,
                    result,
                    tokens,
                })
                .await;
        });
    }

    fn finished(&mut self, d: Done) {
        match d {
            Done::Read {
                device,
                result,
                tokens,
            } => {
                self.in_flight.remove(&format!("read:{device}"));
                if let Some(acc) = self.cals.get(&device).map(|l| l.cal.account.clone()) {
                    self.took_tokens(&acc, tokens);
                }
                self.read_done(&device, result);
            }
            Done::Wrote { op, result, tokens } => {
                self.in_flight.remove(&op);
                if let Some(o) = self
                    .store
                    .outbox()
                    .ok()
                    .and_then(|v| v.into_iter().find(|o| o.op == op))
                    && let Some(acc) = self.cals.get(&o.cal).map(|l| l.cal.account.clone())
                {
                    self.took_tokens(&acc, tokens);
                    self.wrote(&o, result);
                }
            }
            Done::Flow(f) => self.flow_done(f),
        }
    }

    /// Keeps new tokens: the access token in memory, a new refresh token
    /// (Microsoft's rotate on each use) written at once.
    fn took_tokens(&mut self, account: &str, tokens: Option<Tokens>) {
        let Some(t) = tokens else { return };
        if let Some(a) = self.accounts.get_mut(account)
            && t.refresh.is_some()
            && t.refresh != a.secrets.refresh
        {
            a.secrets.refresh = t.refresh.clone();
            let _ = self.store.put_account(a);
        }
        self.access.insert(account.to_owned(), t);
    }

    fn signed_out(&mut self, account: &str) {
        let devices: Vec<String> = self
            .cals
            .values()
            .filter(|l| l.cal.account == account)
            .map(|l| l.cal.device.clone())
            .collect();
        if let Some(a) = self.accounts.get_mut(account)
            && a.signed_in
        {
            a.signed_in = false;
            let _ = self.store.put_account(a);
        }
        self.access.remove(account);
        for d in devices {
            self.send_state(&d);
        }
    }

    fn read_done(&mut self, device: &str, result: Result<Round, Fail>) {
        let now = now_ms();
        let Some(l) = self.cals.get_mut(device) else {
            return;
        };
        l.reading = false;
        let every = if l.watch_until > now {
            WATCHED
        } else {
            i64::from(l.cal.every) * MINUTE
        };
        let round = match result {
            Ok(r) => r,
            Err(Fail::SignIn(why)) => {
                tracing::info!("calsync: {device}: the account refused its sign-in: {why}");
                l.next_read = now + HOUR;
                let acc = l.cal.account.clone();
                self.signed_out(&acc);
                return;
            }
            Err(Fail::Gone) => {
                l.unreachable = true;
                l.failures += 1;
                l.next_read = now + HOUR;
                self.send_state(device);
                return;
            }
            Err(Fail::Unreachable(why)) => {
                tracing::debug!("calsync: {device}: {why}");
                l.unreachable = true;
                l.failures = (l.failures + 1).min(6);
                l.next_read = now + (every.min(5 * MINUTE) << l.failures.min(4)).min(HOUR);
                self.send_state(device);
                return;
            }
        };
        l.unreachable = false;
        l.failures = 0;
        l.next_read = now + every;
        // The first read of a calendar is no change of it: no events.
        let first = l.cal.synced_at.is_none();
        l.cal.synced_at = Some(now);
        let quiet = std::mem::take(&mut l.quiet) || first;
        if round.unchanged {
            if round.token.is_some() && round.token != l.cal.token {
                l.cal.token = round.token;
            }
            l.dirty = true;
            self.send_state(device);
            return;
        }
        self.take_round(device, round, quiet);
    }

    /// The event id for a key: that of the object it names, else a new one.
    fn event_for(&self, device: &str, provider: &str, key: &str) -> String {
        if let Ok(Some(o)) = self.store.object(device, key) {
            return o.event;
        }
        match provider {
            "google" => key.to_owned(),
            _ => format!("e{}", short(&format!("{device}\n{key}"))),
        }
    }

    /// Takes a read's round into the store; the events told, by kind and
    /// event.
    fn take_round(&mut self, device: &str, round: Round, quiet: bool) -> Vec<(&'static str, String)> {
        let mut told = Vec::new();
        let Some(c) = self.cals.get(device).map(|l| l.cal.clone()) else {
            return told;
        };
        let provider = self.provider_of(&c);
        let before = self.by_event(device);
        let now = now_ms();
        let mut upsert = Vec::new();
        let mut touched: BTreeSet<String> = BTreeSet::new();
        let outbox = self.store.outbox().unwrap_or_default();
        let waits = |rid: &str| outbox.iter().any(|w| w.cal == device && w.rid == rid);
        // The store as the read found it: an object it holds otherwise now
        // was written while the read was out. The read leaves it as the
        // write left it, and its markers are not kept, so that the next read
        // lists it again (it may have changed in the account since).
        let held: HashMap<&str, Option<&str>> = before
            .values()
            .flatten()
            .map(|o| (o.rid.as_str(), o.etag.as_deref()))
            .collect();
        let seen: Option<HashMap<&str, Option<&str>>> = round
            .seen
            .as_ref()
            .map(|v| v.iter().map(|(r, e)| (r.as_str(), e.as_deref())).collect());
        let since = |rid: &str| -> bool {
            let Some(seen) = &seen else { return false };
            match (seen.get(rid), held.get(rid)) {
                (None, None) => false,
                (Some(a), Some(b)) => a != b,
                _ => true,
            }
        };
        let mut stale = false;
        // Graph series' masters the store keeps with no write waiting: a
        // read lists a series' occurrences, never its master, which goes
        // with its series.
        let masters: HashMap<String, String> = if provider == "microsoft" {
            before
                .values()
                .flatten()
                .filter(|o| o.pending.is_none() && !waits(&o.rid))
                .filter(|o| {
                    o.body
                        .as_deref()
                        .and_then(|b| serde_json::from_str::<Value>(b).ok())
                        .is_some_and(|v| graph::is_master(&v))
                })
                .map(|o| (o.rid.clone(), o.event.clone()))
                .collect()
        } else {
            HashMap::new()
        };
        // Where each object read lies against the window: one that ended
        // before it is not kept; those in it come first, then those ahead,
        // each the nearest first, so that a calendar over its cap leaves out
        // the farthest.
        let mut read: Vec<(Lies, Obj, Option<Obj>)> = Vec::new();
        let mut removed = Vec::new();
        for g in &round.got {
            let Some(body) = &g.body else { continue };
            if since(&g.rid) {
                stale = true;
                continue;
            }
            let existing = self.store.object(device, &g.rid).ok().flatten();
            let event = existing
                .as_ref()
                .map(|o| o.event.clone())
                .unwrap_or_else(|| self.event_for(device, &provider, &g.key));
            let probe = Obj {
                cal: device.to_owned(),
                rid: g.rid.clone(),
                event,
                etag: g.etag.clone(),
                body: Some(body.clone()),
                base: None,
                pending: None,
                copy_of: None,
                origin: None,
            };
            let lies = self.lies(&c, &probe, now);
            if lies == Lies::Past {
                // Moved in the account to before the window: it goes.
                if let Some(e) = existing
                    && !waits(&e.rid)
                {
                    touched.insert(e.event.clone());
                    removed.push(e.rid);
                }
                continue;
            }
            read.push((lies, probe, existing));
        }
        read.sort_by_key(|(l, ..)| l.order());
        let mut aged = Vec::new();
        for r in &round.removed {
            if since(r) {
                stale = true;
                continue;
            }
            if masters.contains_key(r) && round.window.is_some() {
                // Not listed, as a master never is.
                continue;
            }
            if let Ok(Some(o)) = self.store.object(device, r) {
                if o.pending.is_some() && waits(r) {
                    // A write waits for it: the write's merge decides.
                    continue;
                }
                if let Some((from, to)) = round.window
                    && self
                        .event_occurrences(&c, std::slice::from_ref(&o), from, to)
                        .is_empty()
                {
                    // Not listed because it left the window the read
                    // listed: dropped, and that fires nothing.
                    aged.push(r.clone());
                    continue;
                }
                touched.insert(o.event.clone());
                removed.push(r.clone());
            }
        }
        // A Graph series whose occurrences all went: its master goes with
        // it, as removed while its series still reaches into the window,
        // else with no event (it ended before the window).
        for (m, e) in &masters {
            let gone = |r: &str| removed.iter().chain(aged.iter()).any(|x| x == r);
            let objs = before.get(e).map(Vec::as_slice).unwrap_or_default();
            let had = objs.iter().any(|o| o.rid != *m);
            let left = objs.iter().any(|o| o.rid != *m && !gone(&o.rid))
                || read.iter().any(|(_, p, _)| p.event == *e && p.rid != *m);
            if !had || left {
                continue;
            }
            let Some(mo) = objs.iter().find(|o| o.rid == *m) else {
                continue;
            };
            if self.lies(&c, mo, now) == Lies::Past {
                aged.push(m.clone());
            } else {
                touched.insert(e.clone());
                removed.push(m.clone());
            }
        }
        // The cap: objects kept with their bodies. A full read that
        // replaces what was kept counts every object it keeps, and keeps
        // what was written while it was out and the masters of the series
        // it brought.
        let wipe = round.full && !round.diff;
        let keep: Vec<String> = if wipe {
            held.keys()
                .filter(|r| since(r))
                .map(|r| (*r).to_owned())
                .chain(
                    masters
                        .iter()
                        .filter(|(m, e)| read.iter().any(|(_, p, _)| p.event == **e && p.rid != **m))
                        .map(|(m, _)| m.clone()),
                )
                .collect()
        } else {
            Vec::new()
        };
        let mut count = if wipe {
            keep.len()
        } else {
            (self.store.count_objects(device).unwrap_or(0) as usize)
                .saturating_sub(removed.len() + aged.len())
        };
        let mut left_out = 0u32;
        for (_, probe, existing) in read {
            if existing.is_none() || wipe {
                if count >= MAX_OBJECTS {
                    left_out += 1;
                    continue;
                }
                count += 1;
            }
            let base = self
                .event_fields(&c, std::slice::from_ref(&probe), false)
                .map(|f| serde_json::to_string(&f).unwrap_or_default());
            touched.insert(probe.event.clone());
            if let Some(e) = &existing {
                touched.insert(e.event.clone());
            }
            upsert.push(Obj {
                base,
                pending: existing.as_ref().and_then(|e| e.pending.clone()),
                copy_of: existing.as_ref().and_then(|e| e.copy_of.clone()),
                origin: existing.as_ref().and_then(|e| e.origin.clone()),
                ..probe
            });
        }
        if round.full {
            for (e, objs) in &before {
                if objs.iter().all(|o| o.pending.is_none()) {
                    touched.insert(e.clone());
                }
            }
        }
        let mut c2 = c.clone();
        c2.token = round.token.clone().or(c.token.clone());
        if round.full {
            c2.token = round.token.clone();
        }
        c2.ctag = round.ctag.clone().or(c.ctag.clone());
        c2.etag = round.etag.clone().or(c.etag.clone());
        c2.modified = round.modified.clone().or(c.modified.clone());
        c2.window_from = round.window_from.or(c.window_from);
        c2.synced_at = Some(now);
        if stale {
            // What was written while the read was out is listed again.
            c2.token = c.token.clone();
            c2.ctag = c.ctag.clone();
            c2.etag = c.etag.clone();
            c2.modified = c.modified.clone();
            c2.window_from = c.window_from;
        }
        if left_out > 0 {
            // What was left out is listed again at the next read, and comes
            // in once there is room: the markers that would skip it go.
            c2.token = None;
            c2.etag = None;
            c2.modified = None;
        }
        removed.extend(aged);
        if let Err(e) = self
            .store
            .apply_round(&c2, &upsert, &removed, wipe.then_some(keep.as_slice()))
        {
            tracing::warn!("calsync: {device}: a read could not be kept: {e}");
            return told;
        }
        // Waiting writes are shown over what the account now holds.
        for o in &upsert {
            if o.pending.is_some() {
                self.reshow(device, &o.rid);
            }
        }
        let after = self.by_event(device);
        if let Some(l) = self.cals.get_mut(device) {
            l.cal = c2.clone();
            l.dirty = false;
            l.written_at = now;
            l.objects = self.store.count_objects(device).unwrap_or(0);
            l.left_out = left_out;
        }
        if !round.full && !quiet {
            for e in &touched {
                let old = before.get(e).and_then(|o| self.event_fields(&c2, o, false));
                let new = after.get(e).and_then(|o| self.event_fields(&c2, o, false));
                match (old, new) {
                    (None, Some(f)) => {
                        self.send_event(&c2, "added", e, &f, &after[e], None, None);
                        told.push(("added", e.clone()));
                    }
                    (Some(f), None) => {
                        self.send_event(&c2, "removed", e, &f, &before[e], None, None);
                        told.push(("removed", e.clone()));
                    }
                    (Some(a), Some(b)) => {
                        let diff: Vec<&str> = fields::MERGED
                            .iter()
                            .filter(|n| a.get(n) != b.get(n))
                            .copied()
                            .collect();
                        if !diff.is_empty() {
                            self.send_event(&c2, "changed", e, &b, &after[e], Some(&diff.join(",")), None);
                            told.push(("changed", e.clone()));
                        }
                    }
                    (None, None) => {}
                }
            }
        }
        self.rebuild_horizon(device, round.full || quiet);
        self.send_state(device);
        told
    }

    // ------------------------------------------------------------ writes

    fn write_refusal(reason: &str) -> RpcError {
        refuse(
            code::NOT_PERMITTED,
            match reason {
                "meeting" => "a meeting is changed in the account it belongs to, never here",
                _ => "the account has not given HomeSM the permission to write",
            },
        )
        .with_data(json!({ "reason": reason }))
    }

    fn command(&mut self, p: CommandParams) -> Result<(), RpcError> {
        let Some(c) = self.cals.get(&p.device).map(|l| l.cal.clone()) else {
            return Err(refuse(code::UNKNOWN_DEVICE, format!("no calendar {}", p.device)));
        };
        if p.part != PART || p.capability != CAP {
            return Err(refuse(
                code::UNSUPPORTED_COMMAND,
                "a calendar has one part, main, with calendar",
            ));
        }
        let kind = match p.command.as_str() {
            "add_event" => "add",
            "change_event" => "change",
            "remove_event" => "remove",
            other => return Err(refuse(code::UNSUPPORTED_COMMAND, format!("no command {other}"))),
        };
        let acc = self
            .accounts
            .get(&c.account)
            .cloned()
            .ok_or_else(|| refuse(code::NOT_READY, "the calendar's account is gone"))?;
        if acc.provider == "link" {
            return Err(refuse(
                code::UNSUPPORTED_COMMAND,
                "a calendar read from a link is read only",
            ));
        }
        if self.store.knows_op(&p.op).unwrap_or(false) {
            // The same command again: written once.
            self.end_taken(&p.op, &acc.provider, p.deadline_ms, None);
            return Ok(());
        }
        let may = match acc.provider.as_str() {
            "caldav" | "icloud" => c.edit && c.writable,
            _ => acc.write == AccountWrite::Granted && c.writable,
        };
        if !may {
            return Err(Self::write_refusal("account_write_needed"));
        }
        if !acc.signed_in {
            return Err(refuse(code::NOT_READY, "the account needs a new sign-in"));
        }
        let outbox = self.store.outbox().map_err(|e| refuse(code::NOT_READY, e))?;
        if outbox.len() >= store::MAX_OUTBOX
            || outbox.iter().filter(|o| o.cal == c.device).count() >= store::MAX_OUTBOX_CALENDAR
        {
            return Err(refuse(code::LIMIT, "too many changes wait to be saved"));
        }
        let tz = self.tz(&c);
        let events = self.by_event(&c.device);
        let text = |k: &str| p.args.get(k).and_then(Data::as_str).map(str::to_owned);
        // The event a change or a removal is of.
        let target: Option<String> = match kind {
            "add" => None,
            _ => match (text("event"), text("copy_of")) {
                (Some(e), _) => Some(e),
                // The copy this module made of a HomeSM event, from its own
                // record: the core keeps no copy's id.
                (None, Some(orig)) => {
                    let found = events
                        .iter()
                        .find(|(_, objs)| objs.iter().any(|o| o.copy_of.as_deref() == Some(orig.as_str())))
                        .map(|(e, _)| e.clone());
                    if found.is_none() {
                        return Err(refuse(
                            code::INVALID_ARGUMENTS,
                            "no copy of that event in the calendar",
                        ));
                    }
                    found
                }
                (None, None) => {
                    let title = text("find").or_else(|| text("title")).unwrap_or_default();
                    let at = fields::instant_arg(&p.args, if kind == "change" { "at" } else { "starts" })
                        .map_err(|e| refuse(code::INVALID_ARGUMENTS, e))?;
                    events
                        .iter()
                        .find(|(_, objs)| {
                            self.event_fields(&c, objs, true).is_some_and(|f| {
                                f.title
                                    .as_deref()
                                    .is_some_and(|t| t.eq_ignore_ascii_case(title.trim()))
                                    && at.is_none_or(|a| f.starts.is_some_and(|s| s.instant(&tz) == a))
                            })
                        })
                        .map(|(e, _)| e.clone())
                }
            },
        };
        if kind != "add" && target.as_ref().is_none_or(|t| !events.contains_key(t)) {
            return Err(refuse(code::INVALID_ARGUMENTS, "no such event in the calendar"));
        }
        let objs = target
            .as_ref()
            .and_then(|t| events.get(t))
            .cloned()
            .unwrap_or_default();
        let current = self.event_fields(&c, &objs, true);
        if current.as_ref().is_some_and(|f| f.meeting) {
            return Err(Self::write_refusal("meeting"));
        }
        let change = if kind == "remove" {
            Change::default()
        } else {
            fields::change_of(&p.args, &tz, current.as_ref())
                .map_err(|e| refuse(code::INVALID_ARGUMENTS, e))?
        };
        let scope = text("scope").unwrap_or_else(|| "all".into());
        if !["this", "following", "all"].contains(&scope.as_str()) {
            return Err(refuse(code::INVALID_ARGUMENTS, "scope is this, following or all"));
        }
        let named = text("occurrence");
        // Only an occurrence of this event, its key in the module's one form,
        // reaches a write: never a byte of it sliced unchecked, never a line
        // of it into an object.
        let named_key = match (&named, &target) {
            (Some(o), Some(t)) => fields::occurrence_key(t, o)
                .map_err(|e| refuse(code::INVALID_ARGUMENTS, e))?
                .map(str::to_owned),
            _ => None,
        };
        let mut occurrence = named.clone().filter(|_| scope != "all" && named_key.is_some());
        // "This and following" from the series' first occurrence is the
        // whole series: ending it before its own start would leave that
        // occurrence, which DTSTART always is (RFC 5545). A Graph series'
        // first one is known only from its master, which the write reads.
        let first = current
            .as_ref()
            .and_then(|f| f.starts)
            .map(|w| format!("{}~{}", target.clone().unwrap_or_default(), fields::start_key(w)));
        if acc.provider != "microsoft" && scope == "following" && occurrence.is_some() && occurrence == first
        {
            occurrence = None;
        }
        // One occurrence moved with "all": the whole series moves by as
        // much, worked out against the series when the write goes out.
        let mut change = change;
        if scope == "all"
            && (change.starts.is_some() || change.ends.is_some())
            && let Some(k) = &named_key
        {
            let tz = self.tz(&c);
            let was = self
                .event_occurrences(&c, &objs, now_ms() - BACK - DAY, now_ms() + AHEAD + DAY)
                .into_iter()
                .find(|o| o.key.as_deref() == Some(k.as_str()))
                .map(|o| (o.starts, o.ends))
                .or_else(|| {
                    let s = fields::key_when(k)?.instant(&tz);
                    let len = current
                        .as_ref()
                        .and_then(|f| Some(f.ends?.instant(&tz) - f.starts?.instant(&tz)))?;
                    Some((s, s + len))
                });
            change.moved = was;
        }
        let kind = match (kind, scope.as_str(), &occurrence) {
            ("change", "following", Some(_)) | ("remove", "following", Some(_)) => "split",
            (k, _, _) => k,
        };
        if kind == "add" {
            if change.title.is_none() || change.starts.is_none() {
                return Err(refuse(
                    code::INVALID_ARGUMENTS,
                    "an event needs a title and a start",
                ));
            }
            if p.args.get("unique").and_then(Data::as_bool) == Some(true)
                && events.values().any(|objs| {
                    self.event_fields(&c, objs, true).is_some_and(|f| {
                        f.title.as_deref().map(str::to_lowercase)
                            == change.title.as_deref().map(str::to_lowercase)
                            && f.starts.map(|s| s.instant(&tz)) == change.starts.map(|s| s.instant(&tz))
                    })
                })
            {
                // Found, not added: nothing to write.
                self.n.operation(
                    Operation::new(&p.op, OpState::Confirmed).evidence("the calendar has the event already"),
                );
                return Ok(());
            }
        }
        if acc.provider == "microsoft"
            && let Some(Some(rule)) = &change.repeat
            && graph::recurrence(rule, 0, &c.zone).is_none()
        {
            return Err(refuse(
                code::INVALID_ARGUMENTS,
                "Outlook cannot say this repeat: choose a daily, weekly, monthly or yearly one",
            ));
        }
        let copy_of = if kind == "add" { text("copy_of") } else { None };
        // The object the write is of: a new one's address chosen now, the
        // same for every retry.
        let rid = match (kind, acc.provider.as_str()) {
            ("add", "google") => google::id_for(&p.op),
            ("add", "microsoft") => format!("new:{}", p.op),
            ("add", _) => caldav::new_href(&c.remote, &format!("{}@homesm", short(&p.op))),
            (_, "microsoft") => {
                let key = occurrence
                    .as_deref()
                    .and_then(|o| o.split_once('~'))
                    .map(|(_, k)| k.to_owned());
                let (from, to) = (now_ms() - BACK, now_ms() + AHEAD);
                objs.iter()
                    .find(|o| {
                        key.as_ref().is_none_or(|k| {
                            self.event_occurrences(&c, std::slice::from_ref(*o), from, to)
                                .iter()
                                .any(|x| x.key.as_ref() == Some(k))
                        })
                    })
                    .map(|o| o.rid.clone())
                    .unwrap_or_default()
            }
            (_, "google") => target.clone().unwrap_or_default(),
            _ => objs.first().map(|o| o.rid.clone()).unwrap_or_default(),
        };
        let event = match kind {
            "add" => match acc.provider.as_str() {
                "google" => rid.clone(),
                _ => format!("e{}", short(&format!("{}\n{rid}", c.device))),
            },
            _ => target.clone().unwrap_or_default(),
        };
        let now = now_ms();
        let out = Out {
            op: p.op.clone(),
            cal: c.device.clone(),
            kind: kind.to_owned(),
            rid: rid.clone(),
            event: event.clone(),
            occurrence: occurrence.clone(),
            change: serde_json::to_string(&change).unwrap_or_default(),
            cause: Some(p.cause.clone()),
            made: now,
            tries: 0,
            next_at: now,
            copy_of: copy_of.clone(),
        };
        // The event as HomeSM shows it until the account has it.
        let existing = self.store.object(&c.device, &rid).ok().flatten();
        let shown_body = self.preview(&c, &acc.provider, existing.as_ref(), &out, &objs);
        let shown = Obj {
            cal: c.device.clone(),
            rid: rid.clone(),
            event: event.clone(),
            etag: existing.as_ref().and_then(|o| o.etag.clone()),
            body: existing.as_ref().and_then(|o| o.body.clone()),
            base: existing.as_ref().and_then(|o| o.base.clone()),
            pending: Some(shown_body.unwrap_or_default()),
            copy_of: existing
                .as_ref()
                .and_then(|o| o.copy_of.clone())
                .or(copy_of.clone()),
            origin: existing
                .as_ref()
                .and_then(|o| o.origin.clone())
                .or_else(|| (kind == "add" && p.cause.by == CauseBy::Rule).then(|| p.cause.clone())),
        };
        self.store
            .take_write(&out, Some(&shown))
            .map_err(|e| refuse(code::NOT_READY, format!("the change cannot be kept: {e}")))?;
        // The store took it: its events now, with the command's cause.
        let after = self.by_event(&c.device);
        let objs_after = after.get(&event).cloned().unwrap_or_default();
        match kind {
            "add" => {
                if let Some(f) = self.event_fields(&c, &objs_after, true) {
                    self.send_event(&c, "added", &event, &f, &objs_after, None, Some(p.cause.clone()));
                }
            }
            "remove" if occurrence.is_none() => {
                if let Some(f) = current.clone() {
                    self.send_event(&c, "removed", &event, &f, &objs, None, Some(p.cause.clone()));
                }
            }
            _ => {
                if let Some(f) = self.event_fields(&c, &objs_after, true) {
                    let names = change.names().join(",");
                    self.send_event(
                        &c,
                        "changed",
                        &event,
                        &f,
                        &objs_after,
                        Some(&names),
                        Some(p.cause.clone()),
                    );
                }
            }
        }
        self.rebuild_horizon(&c.device, false);
        self.end_taken(
            &p.op,
            &acc.provider,
            p.deadline_ms,
            (kind == "add").then_some(event.as_str()),
        );
        self.deliver(&out);
        Ok(())
    }

    /// A write taken: `stored` for a core that reads it, with the new
    /// event's id for an `add_event` (its result `event`); for one that
    /// does not, the outcome waits for the account, at most until the
    /// deadline.
    fn end_taken(&mut self, op: &str, provider: &str, deadline_ms: u64, added: Option<&str>) {
        if self.stored {
            let mut o = Operation::new(op, OpState::Stored).evidence(format!(
                "kept to be saved in the {} calendar",
                provider_name(provider)
            ));
            if let Some(e) = added {
                o = o.result("event", Data::Text(e.to_owned()));
            }
            self.n.operation(o);
        } else {
            self.waiting.insert(op.to_owned(), now_ms() + deadline_ms as i64);
        }
    }

    /// The object with a write applied, as HomeSM shows it: iCalendar or
    /// the provider's JSON, or empty for an object removed.
    fn preview(
        &self,
        c: &Cal,
        provider: &str,
        existing: Option<&Obj>,
        out: &Out,
        objs: &[Obj],
    ) -> Option<String> {
        let change: Change = serde_json::from_str(&out.change).unwrap_or_default();
        let tz = self.tz(c);
        let body = existing.and_then(|o| o.pending.clone().or_else(|| o.body.clone()));
        match (provider, out.kind.as_str()) {
            (_, "remove") if out.occurrence.is_none() => Some(String::new()),
            ("google", "add") => {
                let mut v = google::change_json(&change, &Fields::default(), &c.zone);
                if let Some(o) = v.as_object_mut() {
                    o.insert("id".into(), json!(out.rid));
                    o.insert("status".into(), json!("confirmed"));
                }
                Some(v.to_string())
            }
            ("microsoft", "add") => {
                let mut v = graph::change_json(&change, &Fields::default(), &c.zone).ok()?;
                if let Some(o) = v.as_object_mut() {
                    o.insert("id".into(), json!(out.rid));
                    o.insert("type".into(), json!("singleInstance"));
                    if change.repeat.as_ref().is_some_and(Option::is_some) {
                        o.insert("type".into(), json!("seriesMaster"));
                    }
                }
                Some(v.to_string())
            }
            ("google" | "microsoft", _) => {
                let mut v: Value = serde_json::from_str(&body?).ok()?;
                let current = if provider == "google" {
                    google::fields(&v, &tz, &c.remote)
                } else {
                    graph::fields(&v, &self.own_of(c))
                };
                let change = change.resolved(&current, &tz);
                let patch = if provider == "google" {
                    google::change_json(&change, &current, &c.zone)
                } else {
                    graph::change_json(&change, &current, &c.zone).ok()?
                };
                if let (Some(o), Some(p)) = (v.as_object_mut(), patch.as_object()) {
                    for (k, x) in p {
                        o.insert(k.clone(), x.clone());
                    }
                }
                Some(v.to_string())
            }
            (_, "add") => {
                let uid = uid_of_href(&out.rid);
                let origin = out
                    .cause
                    .as_ref()
                    .filter(|c| c.by == CauseBy::Rule)
                    .map(origin_text);
                Some(ics::new_object(&uid, &change, out.copy_of.as_deref(), origin.as_deref()).write())
            }
            (_, kind) => {
                let mut cal =
                    ics::parse(&body.or_else(|| objs.first().and_then(|o| o.body.clone()))?).ok()?;
                let (m, _) = ics::split(&cal);
                let theirs = m.map(|m| ics::fields_of(m, &tz, &[]))?;
                let change = change.resolved(&theirs, &tz);
                work::edit_object(&mut cal, kind, out.occurrence.as_deref(), &change, &theirs, &tz).ok()?;
                Some(cal.write())
            }
        }
    }

    /// Shows an object again with the writes still waiting applied, over
    /// what the account holds.
    fn reshow(&mut self, device: &str, rid: &str) {
        let Some(c) = self.cals.get(device).map(|l| l.cal.clone()) else {
            return;
        };
        let provider = self.provider_of(&c);
        let Ok(Some(mut obj)) = self.store.object(device, rid) else {
            return;
        };
        let waiting: Vec<Out> = self
            .store
            .outbox()
            .unwrap_or_default()
            .into_iter()
            .filter(|o| o.cal == device && o.rid == rid)
            .collect();
        obj.pending = None;
        for w in &waiting {
            let shown = self.preview(&c, &provider, Some(&obj), w, std::slice::from_ref(&obj));
            obj.pending = shown;
        }
        let _ = self.store.put_object(&obj);
    }

    fn deliver(&mut self, out: &Out) {
        if self.in_flight.contains(&out.op) || self.in_flight.len() >= IN_FLIGHT {
            return;
        }
        let earlier: Vec<Out> = self
            .store
            .outbox()
            .unwrap_or_default()
            .into_iter()
            .take_while(|o| o.op != out.op)
            .collect();
        if Self::behind(&earlier, out) {
            // It goes once the write before it of its event is done.
            return;
        }
        let Some(c) = self.cals.get(&out.cal).map(|l| l.cal.clone()) else {
            return;
        };
        let Some(acc) = self.accounts.get(&c.account).cloned() else {
            return;
        };
        let auth = if acc.signed_in { self.auth_for(&acc) } else { None };
        let Some(auth) = auth else {
            // Signed out, or no app to sign in with: tried again in an hour,
            // or at once after a new sign-in.
            let _ = self.store.retry_later(&out.op, out.tries, now_ms() + HOUR);
            return;
        };
        let current: Vec<Obj> = self
            .store
            .event_objects(&c.device, &out.event)
            .unwrap_or_default();
        let base: Fields = current
            .iter()
            .find(|o| o.rid == out.rid)
            .or_else(|| current.first())
            .and_then(|o| o.base.clone())
            .and_then(|b| serde_json::from_str(&b).ok())
            .unwrap_or_default();
        let job = WriteJob {
            provider: acc.provider.clone(),
            auth,
            cal: c.clone(),
            out: out.clone(),
            base,
            objects: current,
            zone: self.tz(&c),
            own: acc.own.clone(),
            google: self.urls.google.clone(),
            graph: self.urls.graph.clone(),
        };
        self.in_flight.insert(out.op.clone());
        let (http, tx, op) = (self.http.clone(), self.done.clone(), out.op.clone());
        tokio::spawn(async move {
            let (result, tokens) = work::write(http, job).await;
            let _ = tx.send(Done::Wrote { op, result, tokens }).await;
        });
    }

    fn wrote(&mut self, out: &Out, result: Wrote) {
        let now = now_ms();
        match result {
            Wrote::Done { objects, gone, other } => {
                let Some(c) = self.cals.get(&out.cal).map(|l| l.cal.clone()) else {
                    return;
                };
                let mut kept = Vec::new();
                for g in &objects {
                    let existing = self.store.object(&c.device, &g.rid).ok().flatten();
                    let placeholder = self.store.object(&c.device, &out.rid).ok().flatten();
                    // The rest of a series split off is an event of its own.
                    let event = if out.kind == "split" && g.rid != out.rid && existing.is_none() {
                        self.event_for(&c.device, &self.provider_of(&c), &g.key)
                    } else {
                        out.event.clone()
                    };
                    let base_obj = Obj {
                        cal: c.device.clone(),
                        rid: g.rid.clone(),
                        event,
                        etag: g.etag.clone(),
                        body: g.body.clone(),
                        base: None,
                        pending: None,
                        copy_of: existing
                            .as_ref()
                            .and_then(|o| o.copy_of.clone())
                            .or_else(|| placeholder.as_ref().and_then(|o| o.copy_of.clone()))
                            .or(out.copy_of.clone()),
                        origin: existing
                            .as_ref()
                            .and_then(|o| o.origin.clone())
                            .or_else(|| placeholder.as_ref().and_then(|o| o.origin.clone())),
                    };
                    let base = self
                        .event_fields(&c, std::slice::from_ref(&base_obj), false)
                        .map(|f| serde_json::to_string(&f).unwrap_or_default());
                    // Each object the write left: a split's ended series and
                    // the rest, both kept in the one transaction.
                    kept.push(Obj { base, ..base_obj });
                }
                let mut gone = gone;
                if out.kind == "add" && kept.first().is_some_and(|k| k.rid != out.rid) {
                    // Graph gave the new event its own id: the placeholder goes.
                    gone.push(out.rid.clone());
                }
                if let Err(e) = self.store.finish_write(&out.op, now, &kept, (&c.device, &gone)) {
                    tracing::warn!("calsync: {}: a write done could not be kept: {e}", out.cal);
                    return;
                }
                for k in &kept {
                    self.reshow(&c.device, &k.rid);
                }
                if !other.is_empty() {
                    let v = OtherVersion::new(now + store::OTHER_KEPT_MS);
                    let mut fields = serde_json::to_value(&v).unwrap_or_default();
                    for (k, x) in other {
                        fields[k] = x;
                    }
                    let _ = self.store.put_other(
                        &c.device,
                        &out.event,
                        now + store::OTHER_KEPT_MS,
                        &fields.to_string(),
                    );
                }
                if self.waiting.remove(&out.op).is_some() {
                    let mut o = Operation::new(&out.op, OpState::Confirmed).evidence("saved in the account");
                    if out.kind == "add" {
                        o = o.result("event", Data::Text(out.event.clone()));
                    }
                    self.n.operation(o);
                }
                self.rebuild_horizon(&c.device, false);
            }
            Wrote::Retry(why) => {
                tracing::debug!("calsync: {}: a write waits: {why}", out.cal);
                if now - out.made > GIVE_UP {
                    self.give_up(out, "unreachable", &why);
                    return;
                }
                let tries = out.tries + 1;
                let wait = (RETRY_FIRST << tries.min(6)).min(RETRY_LAST);
                let _ = self.store.retry_later(&out.op, tries, now + wait);
            }
            Wrote::Refused(reason, why) => {
                if reason == "sign_in_again" {
                    if let Some(acc) = self.cals.get(&out.cal).map(|l| l.cal.account.clone()) {
                        self.signed_out(&acc);
                    }
                    // Kept: it goes out after the new sign-in, within 24 hours.
                    let _ = self.store.retry_later(&out.op, out.tries + 1, now + HOUR);
                    return;
                }
                self.give_up(out, reason, &why);
            }
        }
    }

    /// A write given up: the event goes back to the account's version,
    /// HomeSM's is kept as the other version, and `write_failed` tells the
    /// core, which tells the calendar's owner.
    fn give_up(&mut self, out: &Out, reason: &str, why: &str) {
        let now = now_ms();
        tracing::info!("calsync: {}: a write was given up ({reason}): {why}", out.cal);
        let change: Change = serde_json::from_str(&out.change).unwrap_or_default();
        let mut v = serde_json::to_value(OtherVersion::new(now + store::OTHER_KEPT_MS)).unwrap_or_default();
        let ours = Change::apply(&change, &Fields::default());
        for n in change.names() {
            v[n] = ours.get(n);
        }
        let _ = self
            .store
            .put_other(&out.cal, &out.event, now + store::OTHER_KEPT_MS, &v.to_string());
        let placeholder = self.store.object(&out.cal, &out.rid).ok().flatten();
        let gone: Vec<String> = placeholder
            .filter(|o| o.body.is_none())
            .map(|o| o.rid)
            .into_iter()
            .collect();
        let _ = self.store.finish_write(&out.op, now, &[], (&out.cal, &gone));
        self.reshow(&out.cal, &out.rid);
        let mut data = BTreeMap::new();
        data.insert("event".into(), Data::Text(out.event.clone()));
        data.insert("op".into(), Data::Text(out.op.clone()));
        data.insert("reason".into(), Data::Text(reason.to_owned()));
        if let Some(o) = &out.occurrence {
            data.insert("occurrence".into(), Data::Text(o.clone()));
        }
        self.n
            .send_event(Event::new(&out.cal, PART, CAP, "write_failed").data(data));
        if self.waiting.remove(&out.op).is_some() {
            self.n
                .operation(Operation::new(&out.op, OpState::Failed).error(why.to_owned()));
        }
        self.rebuild_horizon(&out.cal, false);
    }

    // ------------------------------------------------------------ ranges

    fn range(&self, p: CalendarRangeParams) -> Result<RangeAnswer, RpcError> {
        let Some(l) = self.cals.get(&p.calendar) else {
            return Err(refuse(
                code::UNKNOWN_DEVICE,
                format!("no calendar {}", p.calendar),
            ));
        };
        let now = now_ms();
        // A range past the window is answered for the part inside it, and
        // says so: what lies outside was left out, not found empty. A day
        // of slack on each side, for a core whose clock reads a little
        // apart.
        let (lo, hi) = (now - BACK - DAY, now + AHEAD + DAY);
        let asked = (p.from, p.to);
        let (from, to) = (p.from.max(lo), p.to.min(hi));
        if p.to <= p.from || to <= from {
            return Err(refuse(
                code::INVALID_ARGUMENTS,
                "a range outside the calendar's window",
            ));
        }
        let covered = ((from, to) != asked).then_some(homesm_protocol::Covered { from, to });
        let mut p = p;
        (p.from, p.to) = (from, to);
        let c = &l.cal;
        let events = self.by_event(&c.device);
        match p.mode {
            RangeMode::Days => {
                let tz = p
                    .zone
                    .as_deref()
                    .and_then(TimeZone::named)
                    .unwrap_or_else(|| self.tz(c));
                let mut days: BTreeMap<i64, u32> = BTreeMap::new();
                for objs in events.values() {
                    for o in self.event_occurrences(c, objs, p.from, p.to) {
                        let (d0, d1) = (
                            tz.local_day(o.starts.max(p.from)),
                            tz.local_day((o.ends - 1).min(p.to - 1)),
                        );
                        for d in d0..=d1.max(d0) {
                            *days.entry(d).or_default() += 1;
                        }
                    }
                }
                let list = days
                    .into_iter()
                    .take(homesm_protocol::MAX_RANGE_DAYS as usize)
                    .map(|(d, n)| {
                        let (y, m, dd) = homesm_base::time::civil_from_days(d);
                        DayCount::new(format!("{y:04}-{m:02}-{dd:02}"), n)
                    })
                    .collect();
                Ok(RangeAnswer::Days(
                    CalendarDays::new(&c.device, list).covered(covered),
                ))
            }
            RangeMode::Items => {
                let mut all: Vec<CalendarOccurrence> = Vec::new();
                let mut whole = None;
                for (event, objs) in &events {
                    if p.event.as_ref().is_some_and(|e| e != event) {
                        continue;
                    }
                    all.extend(self.occurrences_now(c, event, objs, p.from, p.to));
                    if p.event.is_some() {
                        let f = self.event_fields(c, objs, true).unwrap_or_default();
                        let other = self
                            .store
                            .other(&c.device, event, now)
                            .ok()
                            .flatten()
                            .and_then(|(_, f)| serde_json::from_str::<OtherVersion>(&f).ok());
                        whole = Some(
                            EventWhole::new(event.clone())
                                .notes(f.notes.clone())
                                .repeat(f.repeat.clone())
                                .except(f.except.clone())
                                .other(other),
                        );
                    }
                }
                if p.event.is_some() && whole.is_none() {
                    return Err(refuse(code::INVALID_ARGUMENTS, "no such event in the calendar"));
                }
                all.sort_by_key(|o| (o.starts, o.ends));
                let total = all.len() as u32;
                let page: Vec<CalendarOccurrence> = all
                    .into_iter()
                    .skip(p.start as usize)
                    .take(p.count() as usize)
                    .collect();
                let mut answer = CalendarPage::new(&c.device, total, p.start, page)
                    .whole(whole)
                    .covered(covered);
                if p.event.is_none() {
                    answer = answer.version(Some(l.cal.version));
                }
                Ok(RangeAnswer::Page(Box::new(answer)))
            }
        }
    }

    // ------------------------------------------------------------ calendars in and out

    /// Adds a calendar of an account (kept already) and reads it soon.
    pub(crate) fn add_calendar(
        &mut self,
        cal: Cal,
        quiet: bool,
        flow: Option<String>,
    ) -> Result<String, String> {
        if self.cals.len() >= MAX_CALENDARS {
            return Err(format!(
                "This installation links at most {MAX_CALENDARS} calendars."
            ));
        }
        self.store.put_cal(&cal)?;
        let device = cal.device.clone();
        let tz = Self::index_tz(&cal);
        self.cals.insert(
            device.clone(),
            Live {
                day: tz.local_day(now_ms()),
                next_read: now_ms(),
                quiet,
                written_at: now_ms(),
                cal,
                flow,
                ..Live::default()
            },
        );
        self.announce(&device);
        self.rebuild_horizon(&device, true);
        self.send_state(&device);
        Ok(device)
    }

    pub(crate) fn new_device(&self, provider: &str) -> String {
        let p = match provider {
            "microsoft" => "outlook",
            "icloud" => "icloud",
            "caldav" => "caldav",
            "google" => "google",
            _ => "link",
        };
        format!("{p}_{}", homesm_base::ids::random(8).to_ascii_lowercase())
    }

    fn remove(&mut self, device: &str) -> Result<(), RpcError> {
        let Some(l) = self.cals.remove(device) else {
            return Err(refuse(code::UNKNOWN_DEVICE, format!("no calendar {device}")));
        };
        self.store
            .drop_cal(device)
            .map_err(|e| refuse(code::INTERNAL, e))?;
        self.n.removed(device);
        let account = l.cal.account;
        if !self.cals.values().any(|x| x.cal.account == account)
            && let Some(a) = self.accounts.remove(&account)
        {
            let _ = self.store.drop_account(&account);
            self.access.remove(&account);
            if a.provider == "google"
                && let Some(t) = a.secrets.refresh
            {
                // The token given back where the provider allows.
                let (http, req) = (self.http.clone(), google::revoke_request(&self.urls.google, &t));
                tokio::spawn(async move {
                    let _ = http.send(&req).await;
                });
            }
        }
        Ok(())
    }

    /// Takes the calendars another module handed over (`calendar.adopt`):
    /// each answered with its device here, the same one when taken before.
    fn adopt(&mut self, entries: Vec<CalendarEntry>) -> Result<CalendarAdopted, RpcError> {
        let mut out = Vec::new();
        for e in entries {
            if let Ok(Some(d)) = self.store.adopted(&e.id) {
                out.push(Adopted::new(e.id.clone(), d));
                continue;
            }
            let provider = match e.kind.as_str() {
                "link" => "link",
                "google" => "google",
                other => {
                    return Err(refuse(
                        code::INVALID_ARGUMENTS,
                        format!("an entry of kind {other}"),
                    ));
                }
            };
            let account = Account {
                id: format!("acc_{}", homesm_base::ids::random(10).to_ascii_lowercase()),
                provider: provider.into(),
                app: (provider == "google").then(|| {
                    let built_in = [self.apps.google.as_ref(), self.apps.google_device.as_ref()]
                        .into_iter()
                        .flatten()
                        .any(|c| Some(&c.id) == e.client_id.as_ref());
                    if built_in || e.client_id.is_none() {
                        "built_in"
                    } else {
                        "own"
                    }
                    .to_owned()
                }),
                client_id: e
                    .client_id
                    .clone()
                    .or_else(|| self.apps.google_device.as_ref().map(|c| c.id.clone())),
                user: None,
                base: None,
                write: match (provider, e.write) {
                    ("google", Some(true)) => AccountWrite::Granted,
                    ("google", _) => AccountWrite::NotGranted,
                    _ => AccountWrite::None,
                },
                signed_in: true,
                own: Vec::new(),
                secrets: store::Secrets {
                    refresh: e.refresh_token.clone().map(homesm_oauth::Secret::new),
                    url: e
                        .url
                        .clone()
                        .map(|u| homesm_oauth::Secret::new(u.replacen("webcal://", "https://", 1))),
                    ..store::Secrets::default()
                },
            };
            let device = self.new_device(provider);
            let cal = Cal {
                device: device.clone(),
                account: account.id.clone(),
                remote: e.calendar.clone().unwrap_or_else(|| "link".into()),
                name: String::new(),
                zone: if TimeZone::named(&e.time_zone).is_some() {
                    e.time_zone.clone()
                } else {
                    self.zone.clone()
                },
                every: e
                    .every
                    .clamp(homesm_protocol::MIN_EVERY, homesm_protocol::MAX_EVERY),
                edit: false,
                own: true,
                writable: provider == "google" && e.write == Some(true),
                adopted: Some(e.id.clone()),
                ..Cal::default()
            };
            self.store
                .put_account(&account)
                .map_err(|x| refuse(code::INTERNAL, x))?;
            self.accounts.insert(account.id.clone(), account);
            self.add_calendar(cal, true, None)
                .map_err(|x| refuse(code::LIMIT, x))?;
            self.store
                .put_adopted(&e.id, &device)
                .map_err(|x| refuse(code::INTERNAL, x))?;
            out.push(Adopted::new(e.id.clone(), device));
        }
        Ok(CalendarAdopted::new(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A module with no core and no provider, its store in a folder of its
    /// own, and one calendar of `provider`.
    fn module(provider: &str) -> (Module, String) {
        let dir = std::env::temp_dir().join(format!("calsync-unit-{}", homesm_base::ids::random(8)));
        let store = Store::open(&dir).unwrap();
        let (n, _requests, _runner) = homesm_modkit::start(info());
        let (tx, _rx) = mpsc::channel(DONE_QUEUE);
        let mut m = Module::new(n, store, Urls::default(), Apps::default(), tx, dir);
        let acc = Account {
            id: "acc_1".into(),
            provider: provider.into(),
            app: None,
            client_id: None,
            user: None,
            base: None,
            write: AccountWrite::None,
            signed_in: true,
            own: Vec::new(),
            secrets: store::Secrets::default(),
        };
        m.store.put_account(&acc).unwrap();
        m.accounts.insert(acc.id.clone(), acc);
        let cal = Cal {
            device: "cal_1".into(),
            account: "acc_1".into(),
            remote: "https://h/cal/".into(),
            zone: "Europe/London".into(),
            every: 15,
            token: Some("t1".into()),
            etag: Some("\"f1\"".into()),
            synced_at: Some(1),
            ..Cal::default()
        };
        m.store.put_cal(&cal).unwrap();
        m.cals.insert(
            cal.device.clone(),
            Live {
                cal,
                ..Live::default()
            },
        );
        (m, "cal_1".into())
    }

    fn object(uid: &str, starts: i64, rule: Option<&str>) -> String {
        let rule = rule.map(|r| format!("RRULE:{r}\r\n")).unwrap_or_default();
        format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nDTSTAMP:20261101T010000Z\r\nDTSTART:{}\r\nDTEND:{}\r\n{rule}SUMMARY:{uid}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
            homesm_dav::client::utc(starts),
            homesm_dav::client::utc(starts + HOUR)
        )
    }

    fn got(uid: &str, starts: i64, rule: Option<&str>) -> work::Got {
        work::Got {
            rid: uid.into(),
            key: uid.into(),
            etag: Some(format!("\"{uid}\"")),
            body: Some(object(uid, starts, rule)),
        }
    }

    /// Started again, the module trusts its store: a calendar read a
    /// minute ago is read when its interval is over, one read long ago at
    /// once; the index is not worked out until the core subscribes, and a
    /// change is then told by the index's fingerprints alone.
    #[tokio::test]
    async fn a_start_trusts_the_store_and_reads_only_what_is_due() {
        let (mut m, d) = module("caldav");
        let now = now_ms();
        let mut old = m.cals[&d].cal.clone();
        old.device = "cal_2".into();
        old.synced_at = Some(now - 3 * HOUR);
        m.store.put_cal(&old).unwrap();
        let mut fresh = m.cals[&d].cal.clone();
        fresh.synced_at = Some(now - MINUTE);
        m.store.put_cal(&fresh).unwrap();
        m.store
            .put_object(&Obj {
                cal: d.clone(),
                rid: "x".into(),
                event: "ex".into(),
                etag: Some("\"x\"".into()),
                body: Some(object("x", now + DAY, None)),
                base: None,
                pending: None,
                copy_of: None,
                origin: None,
            })
            .unwrap();
        m.cals.clear();
        m.start();
        let read_at = |m: &Module, d: &str| m.cals[d].next_read - now;
        assert!(read_at(&m, &d) >= 14 * MINUTE - 2_000, "{}", read_at(&m, &d));
        assert!(read_at(&m, "cal_2") <= 5_000, "{}", read_at(&m, "cal_2"));
        assert!(
            m.cals[&d].horizon.is_empty(),
            "not worked out before the core asks"
        );
        m.subscribed = true;
        m.rebuild_horizon(&d, true);
        assert_eq!(m.cals[&d].horizon.len(), 1);
        let print = *m.cals[&d].horizon.values().next().unwrap();
        // Worked out again with nothing changed: the same fingerprint.
        m.rebuild_horizon(&d, false);
        assert_eq!(m.cals[&d].horizon.values().copied().collect::<Vec<_>>(), [print]);
        // Its title changed: another.
        let mut o = m.store.object(&d, "x").unwrap().unwrap();
        o.body = o.body.map(|b| b.replace("SUMMARY:x", "SUMMARY:y"));
        m.store.put_object(&o).unwrap();
        m.rebuild_horizon(&d, false);
        assert_ne!(m.cals[&d].horizon.values().copied().collect::<Vec<_>>(), [print]);
        assert_eq!(
            m.store.etags(&d).unwrap(),
            [("x".to_owned(), Some("\"x\"".to_owned()))]
        );
    }

    /// An event 14 months ahead is kept with its body, so that it shows
    /// once the window reaches it (sync-collection and a link never list
    /// it again unchanged); one that ended before the window is not kept.
    #[tokio::test]
    async fn what_lies_ahead_is_kept_and_what_ended_is_not() {
        let (mut m, d) = module("link");
        let now = now_ms();
        let round = Round {
            got: vec![
                got("soon", now + 3 * DAY, None),
                got("ahead", now + 425 * DAY, None),
                got("gone", now - 400 * DAY, None),
                got("weekly", now - 900 * DAY, Some("FREQ=WEEKLY")),
                got("ended", now - 900 * DAY, Some("FREQ=WEEKLY;COUNT=3")),
            ],
            ..Round::default()
        };
        m.take_round(&d, round, true);
        let kept: Vec<String> = m.store.objects(&d).unwrap().into_iter().map(|o| o.rid).collect();
        assert_eq!(kept, ["ahead", "soon", "weekly"]);
        assert!(m.store.objects(&d).unwrap().iter().all(|o| o.body.is_some()));
        let ahead = m.store.object(&d, "ahead").unwrap().unwrap();
        let c = m.cals[&d].cal.clone();
        assert!(matches!(m.lies(&c, &ahead, now), Lies::Ahead(_)));
        // Two months on it is in the window.
        assert!(matches!(m.lies(&c, &ahead, now + 60 * DAY), Lies::In(_)));
        assert_eq!(m.lies(&c, &ahead, now + 500 * DAY), Lies::Past);
    }

    /// The cap counts the objects kept, never those that ended; a calendar
    /// over it leaves out the farthest, and its markers go so that what was
    /// left out is read again.
    #[tokio::test]
    async fn the_cap_leaves_out_the_farthest_and_reads_them_again() {
        let (mut m, d) = module("link");
        let now = now_ms();
        let mut got_: Vec<work::Got> = (0..MAX_OBJECTS)
            .map(|i| got(&format!("e{i:05}"), now + (i as i64 % 300) * DAY + HOUR, None))
            .collect();
        got_.push(got("far", now + 700 * DAY, None));
        for i in 0..20 {
            got_.insert(0, got(&format!("old{i}"), now - (100 + i) * DAY, None));
        }
        let round = Round {
            got: got_,
            ..Round::default()
        };
        m.take_round(&d, round, true);
        assert_eq!(m.store.count_objects(&d).unwrap() as usize, MAX_OBJECTS);
        assert!(
            m.store.object(&d, "far").unwrap().is_none(),
            "the farthest is left out"
        );
        assert!(m.store.object(&d, "old0").unwrap().is_none());
        assert_eq!(m.cals[&d].left_out, 1);
        let c = m.store.cals().unwrap().remove(0);
        assert_eq!((c.etag, c.modified, c.token), (None, None, None));
    }

    /// A window listed (Graph's view, CalDAV's query) that no longer lists
    /// an object which left it: dropped with no event; one still in it
    /// that is not listed was removed, and says so.
    #[tokio::test]
    async fn what_left_a_listed_window_goes_quietly() {
        let (mut m, d) = module("caldav");
        let now = now_ms();
        m.take_round(
            &d,
            Round {
                got: vec![got("a", now + DAY, None), got("b", now + 2 * DAY, None)],
                ..Round::default()
            },
            true,
        );
        // "a" moves out of the listed stretch as the time goes on.
        let mut a = m.store.object(&d, "a").unwrap().unwrap();
        a.body = Some(object("a", now - 40 * DAY, None));
        m.store.put_object(&a).unwrap();
        let told = m.take_round(
            &d,
            Round {
                removed: vec!["a".into(), "b".into()],
                window: Some((now - BACK, now + AHEAD)),
                ..Round::default()
            },
            false,
        );
        assert!(m.store.objects(&d).unwrap().is_empty());
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0].0, "removed");
        assert_ne!(told[0].1, m.event_for(&d, "caldav", "a"));
    }

    /// At the day's change what ended before the window is dropped, with
    /// no event; what still repeats stays.
    #[tokio::test]
    async fn what_ended_goes_at_the_days_change() {
        let (mut m, d) = module("caldav");
        let now = now_ms();
        m.take_round(
            &d,
            Round {
                got: vec![
                    got("x", now + DAY, None),
                    got("y", now - 30 * DAY, Some("FREQ=DAILY")),
                ],
                ..Round::default()
            },
            true,
        );
        let mut x = m.store.object(&d, "x").unwrap().unwrap();
        x.body = Some(object("x", now - 60 * DAY, None));
        m.store.put_object(&x).unwrap();
        m.prune_aged(&d);
        let kept: Vec<String> = m.store.objects(&d).unwrap().into_iter().map(|o| o.rid).collect();
        assert_eq!(kept, ["y"]);
    }

    /// Writes of one event go in turn; the loop does not wake for a write
    /// that cannot start (an account signed out, every slot taken).
    #[tokio::test]
    async fn writes_wait_their_turn_and_wake_nothing_they_cannot_start() {
        let (mut m, d) = module("caldav");
        let now = now_ms();
        let out = |op: &str, event: &str, made: i64| Out {
            op: op.into(),
            cal: d.clone(),
            kind: "change".into(),
            rid: format!("/c/{event}.ics"),
            event: event.into(),
            occurrence: None,
            change: "{}".into(),
            cause: None,
            made,
            tries: 0,
            next_at: now - MINUTE,
            copy_of: None,
        };
        let (a, b, c) = (out("op_a", "e1", 1), out("op_b", "e1", 2), out("op_c", "e2", 3));
        assert!(!Module::behind(&[], &a));
        assert!(Module::behind(std::slice::from_ref(&a), &b));
        assert!(!Module::behind(std::slice::from_ref(&a), &c));
        for o in [&a, &b, &c] {
            m.store.take_write(o, None).unwrap();
        }
        // Signed out: nothing to wake for, and a write is not tried.
        m.accounts.get_mut("acc_1").unwrap().signed_in = false;
        m.cals.get_mut(&d).unwrap().next_read = now + HOUR;
        assert!(m.next_wake() > now + 30_000);
        m.deliver(&a);
        assert!(m.in_flight.is_empty());
        let a2 = m
            .store
            .outbox()
            .unwrap()
            .into_iter()
            .find(|o| o.op == "op_a")
            .unwrap();
        assert!(a2.next_at > now + 30 * MINUTE, "tried again in an hour");
        // Every slot taken: the end of a task wakes the loop, not a timer.
        m.accounts.get_mut("acc_1").unwrap().signed_in = true;
        for i in 0..IN_FLIGHT {
            m.in_flight.insert(format!("read:{i}"));
        }
        m.cals.get_mut(&d).unwrap().next_read = now - MINUTE;
        assert!(m.next_wake() > now + 30_000);
    }

    /// A CalDAV series moved as a whole keeps the dates it leaves out and
    /// its changed occurrences: they move with it, in its own zone.
    #[test]
    fn the_rest_of_a_series_a_count_ends_keeps_its_end() {
        // Six Mondays from 1 March 2027, the second left out (COUNT counts
        // it), split at the fourth: three are left, the summer-time change
        // of 28 March between them.
        let text = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:swim@x\r\nDTSTAMP:20261101T010000Z\r\nDTSTART;TZID=Europe/London:20270301T170000\r\nDTEND;TZID=Europe/London:20270301T180000\r\nRRULE:FREQ=WEEKLY;COUNT=6\r\nEXDATE:20270308T170000Z\r\nSUMMARY:Swim\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let tz = TimeZone::named("Europe/London").unwrap();
        let cal = ics::parse(text).unwrap();
        let (m, _) = ics::split(&cal);
        let theirs = ics::fields_of(m.unwrap(), &tz, &[]);
        let change = Change {
            title: Some("Swim, new pool".into()),
            ..Change::default()
        };
        let rest = fields::rest_of(&theirs, &change, "20270322T170000Z", &tz).unwrap();
        let rule = rest.repeat.clone().flatten().unwrap();
        assert!(rule.contains("COUNT=3") && rule.contains("FREQ=WEEKLY"), "{rule}");
        let obj = ics::new_object("rest@x", &rest, None, None);
        let occ = ics::occurrences(
            &obj,
            &tz,
            &[],
            homesm_base::time::parse_rfc3339("2027-03-01T01:00:00Z").unwrap(),
            homesm_base::time::parse_rfc3339("2027-06-01T01:00:00Z").unwrap(),
        );
        let starts: Vec<String> = occ
            .iter()
            .map(|o| homesm_base::time::format_rfc3339(o.starts))
            .collect();
        assert_eq!(
            starts,
            [
                "2027-03-22T17:00:00.000Z",
                "2027-03-29T16:00:00.000Z",
                "2027-04-05T16:00:00.000Z"
            ],
            "the rest ends where the series did, not without end"
        );
    }

    #[test]
    fn a_series_moved_takes_its_exdates_and_overrides_along() {
        let text = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:swim@x\r\nDTSTAMP:20261101T010000Z\r\nDTSTART;TZID=Europe/London:20270301T170000\r\nDTEND;TZID=Europe/London:20270301T180000\r\nRRULE:FREQ=WEEKLY;COUNT=6\r\nEXDATE:20270308T170000Z\r\nSUMMARY:Swim\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:swim@x\r\nRECURRENCE-ID:20270405T160000Z\r\nDTSTART;TZID=Europe/London:20270405T170000\r\nDTEND;TZID=Europe/London:20270405T180000\r\nSUMMARY:Swim gala\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let tz = TimeZone::named("Europe/London").unwrap();
        let mut cal = ics::parse(text).unwrap();
        let (m, _) = ics::split(&cal);
        let theirs = ics::fields_of(m.unwrap(), &tz, &[]);
        let at = |s: &str| fields::When::At(homesm_base::time::parse_rfc3339(s).unwrap());
        let change = Change {
            starts: Some(at("2027-03-01T17:30:00Z")),
            ends: Some(at("2027-03-01T18:30:00Z")),
            ..Change::default()
        };
        work::edit_object(&mut cal, "change", None, &change, &theirs, &tz).unwrap();
        let out = cal.write();
        // 17:00 to 17:30 local: in winter 16:30 UTC, after 28 March 15:30.
        assert!(out.contains("EXDATE:20270308T173000Z"), "{out}");
        assert!(out.contains("RECURRENCE-ID:20270405T163000Z"), "{out}");
        let occ = ics::occurrences(
            &cal,
            &tz,
            &[],
            homesm_base::time::parse_rfc3339("2027-02-01T01:00:00Z").unwrap(),
            homesm_base::time::parse_rfc3339("2027-05-01T01:00:00Z").unwrap(),
        );
        assert_eq!(occ.len(), 5, "one left out: {occ:#?}");
        let gala: Vec<&Occ> = occ
            .iter()
            .filter(|o| o.fields.title.as_deref() == Some("Swim gala"))
            .collect();
        assert_eq!(gala.len(), 1, "the changed one once, not twice: {occ:#?}");
        assert_eq!(
            gala[0].starts,
            homesm_base::time::parse_rfc3339("2027-04-05T16:30:00Z").unwrap()
        );
    }

    /// A read that went out before a write landed brings the object as it
    /// was: the store keeps what the write left, removes nothing the write
    /// made, a full read wipes none of it, and the read's markers stay as
    /// they were, so that the next read lists it again (bugs10).
    #[tokio::test]
    async fn a_read_out_while_a_write_lands_does_not_undo_it() {
        let (mut m, d) = module("caldav");
        let now = now_ms();
        m.take_round(
            &d,
            Round {
                got: vec![got("a", now + DAY, None), got("b", now + 2 * DAY, None)],
                ..Round::default()
            },
            true,
        );
        let snapshot: Vec<(String, Option<String>)> = m
            .store
            .objects(&d)
            .unwrap()
            .into_iter()
            .map(|o| (o.rid, o.etag))
            .collect();
        // The write lands while the read is out: "a" as the write left it,
        // and "n", a new one it made.
        let mut a = m.store.object(&d, "a").unwrap().unwrap();
        a.etag = Some("\"a-written\"".into());
        a.body = Some(object("a", now + DAY + HOUR, None));
        m.store.put_object(&a).unwrap();
        let mut n = a.clone();
        n.rid = "n".into();
        n.event = "en".into();
        m.store.put_object(&n).unwrap();
        let told = m.take_round(
            &d,
            Round {
                got: vec![got("a", now + DAY, None)],
                removed: vec!["n".into()],
                token: Some("t2".into()),
                seen: Some(snapshot.clone()),
                ..Round::default()
            },
            false,
        );
        assert!(told.is_empty(), "{told:?}");
        let kept = m.store.object(&d, "a").unwrap().unwrap();
        assert_eq!(kept.etag.as_deref(), Some("\"a-written\""));
        assert!(m.store.object(&d, "n").unwrap().is_some());
        assert_eq!(
            m.store.cals().unwrap()[0].token.as_deref(),
            Some("t1"),
            "the markers stay"
        );
        // A full read that replaces what was kept leaves them too.
        m.take_round(
            &d,
            Round {
                full: true,
                got: vec![got("b", now + 2 * DAY, None)],
                token: Some("t3".into()),
                seen: Some(snapshot),
                ..Round::default()
            },
            false,
        );
        let rids: Vec<String> = m.store.objects(&d).unwrap().into_iter().map(|o| o.rid).collect();
        assert_eq!(rids, ["a", "b", "n"]);
        // With no write between, a read is taken as it comes.
        let seen: Vec<(String, Option<String>)> = m
            .store
            .objects(&d)
            .unwrap()
            .into_iter()
            .map(|o| (o.rid, o.etag))
            .collect();
        m.take_round(
            &d,
            Round {
                got: vec![got("a", now + 3 * DAY, None)],
                token: Some("t4".into()),
                seen: Some(seen),
                ..Round::default()
            },
            true,
        );
        assert_eq!(
            m.store.object(&d, "a").unwrap().unwrap().etag.as_deref(),
            Some("\"a\"")
        );
        assert_eq!(m.store.cals().unwrap()[0].token.as_deref(), Some("t4"));
    }

    /// The index's stretch starts where the core's does, at the start of
    /// the day before the home's today, so that an event that ended
    /// yesterday before this time of day is in it (bugs15); the home's
    /// zone is kept with the calendar.
    #[tokio::test]
    async fn the_horizon_starts_at_the_homes_midnight() {
        let (mut m, d) = module("caldav");
        let now = now_ms();
        m.cals.get_mut(&d).unwrap().cal.home_zone = Some("UTC".into());
        let c = m.cals[&d].cal.clone();
        m.store.put_cal(&c).unwrap();
        assert_eq!(m.store.cals().unwrap()[0].home_zone.as_deref(), Some("UTC"));
        let today = now.div_euclid(DAY) * DAY;
        assert_eq!(Module::horizon_window(&c), (today - DAY, today + 37 * DAY));
        let early = work::Got {
            body: Some(format!(
                "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:early\r\nDTSTAMP:20261101T010000Z\r\nDTSTART:{}\r\nDTEND:{}\r\nSUMMARY:Early\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
                homesm_dav::client::utc(today - DAY + 5 * MINUTE),
                homesm_dav::client::utc(today - DAY + 10 * MINUTE)
            )),
            ..got("early", 0, None)
        };
        m.take_round(
            &d,
            Round {
                got: vec![early],
                ..Round::default()
            },
            true,
        );
        let ev = m.event_for(&d, "caldav", "early");
        assert!(
            m.cals[&d].horizon.keys().any(|k| k.starts_with(&ev)),
            "yesterday's early event is in the index: {:?}",
            m.cals[&d].horizon.keys().collect::<Vec<_>>()
        );
        // The calendar's own zone stands in until the core says the home's.
        let mut own = c.clone();
        own.home_zone = None;
        own.zone = "Pacific/Auckland".into();
        let tz = TimeZone::named("Pacific/Auckland").unwrap();
        let start = tz.at_day_time(tz.local_day(now_ms()), 0) - DAY;
        assert_eq!(Module::horizon_window(&own).0, start);
    }

    fn graph_time(ms: i64) -> Value {
        json!({"dateTime": homesm_base::time::format_rfc3339(ms).trim_end_matches('Z'), "timeZone": "UTC"})
    }

    /// A Graph series' master the store keeps is never removed for not
    /// being listed (no read lists a master); when its series' occurrences
    /// all go while it still reaches into the window, it goes too, as
    /// removed; one whose series ended before the window lies past it.
    #[tokio::test]
    async fn a_graph_master_goes_with_its_series() {
        let (mut m, d) = module("microsoft");
        let now = now_ms();
        let first = graph::date_text((now - 10 * DAY).div_euclid(DAY));
        let master = |end: Option<i64>| {
            let range = match end {
                Some(e) => {
                    json!({"type": "endDate", "startDate": first, "endDate": graph::date_text(e.div_euclid(DAY)), "recurrenceTimeZone": "UTC"})
                }
                None => json!({"type": "noEnd", "startDate": first, "recurrenceTimeZone": "UTC"}),
            };
            json!({"id": "M1", "type": "seriesMaster", "subject": "Choir",
                "start": graph_time(now - 10 * DAY), "end": graph_time(now - 10 * DAY + HOUR),
                "recurrence": {"pattern": {"type": "daily", "interval": 1}, "range": range}})
            .to_string()
        };
        let instance = |id: &str, at: i64| work::Got {
            rid: id.into(),
            key: "M1".into(),
            etag: Some(format!("\"{id}\"")),
            body: Some(
                json!({"id": id, "type": "occurrence", "seriesMasterId": "M1", "subject": "Choir",
                    "originalStart": homesm_base::time::format_rfc3339(at),
                    "start": graph_time(at), "end": graph_time(at + HOUR)})
                .to_string(),
            ),
        };
        let master_got = work::Got {
            rid: "M1".into(),
            key: "M1".into(),
            etag: Some("\"m\"".into()),
            body: Some(master(None)),
        };
        m.take_round(
            &d,
            Round {
                got: vec![
                    master_got,
                    instance("i1", now + DAY),
                    instance("i2", now + 2 * DAY),
                ],
                ..Round::default()
            },
            true,
        );
        let window = Some((now - BACK, now + AHEAD));
        // A view that lists the occurrences, never the master: it stays.
        let told = m.take_round(
            &d,
            Round {
                removed: vec!["M1".into()],
                window,
                ..Round::default()
            },
            false,
        );
        assert!(told.is_empty(), "{told:?}");
        assert!(m.store.object(&d, "M1").unwrap().is_some());
        // The series removed in Outlook: its occurrences no longer listed,
        // and the master with them, as removed.
        let told = m.take_round(
            &d,
            Round {
                removed: vec!["M1".into(), "i1".into(), "i2".into()],
                window,
                ..Round::default()
            },
            false,
        );
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0].0, "removed");
        assert!(m.store.objects(&d).unwrap().is_empty());
        // A master whose series ended before the window lies past it.
        let c = m.cals[&d].cal.clone();
        let ended = Obj {
            cal: d.clone(),
            rid: "M1".into(),
            event: "e1".into(),
            etag: None,
            body: Some(master(Some(now - 60 * DAY))),
            base: None,
            pending: None,
            copy_of: None,
            origin: None,
        };
        assert_eq!(m.lies(&c, &ended, now), Lies::Past);
        let open = Obj {
            body: Some(master(None)),
            ..ended
        };
        assert!(matches!(m.lies(&c, &open, now), Lies::In(_)));
    }

    /// An occurrence key with a character of more than one byte, or in
    /// another form, never reaches a byte slice or a written line (bugs16).
    #[test]
    fn an_occurrence_key_of_another_form_is_refused_without_a_panic() {
        for k in [
            "202é1234",
            "2026120é",
            "20261201T17000é",
            "2026-12-01",
            "20261301",
            "20261201\r\nX:1",
        ] {
            assert!(!fields::key_ok(k), "{k}");
            let mut ev = ics::parse(&object("s", 0, Some("FREQ=WEEKLY"))).unwrap();
            if fields::key_when(k).is_none() {
                assert!(ics::end_series(&mut ev.children[0], k).is_err(), "{k}");
            }
            let tz = TimeZone::utc();
            let theirs = ics::fields_of(&ev.children[0], &tz, &[]);
            for kind in ["change", "remove", "split"] {
                let r = work::edit_object(
                    &mut ev,
                    kind,
                    Some(&format!("e1~{k}")),
                    &Change {
                        title: Some("x".into()),
                        ..Change::default()
                    },
                    &theirs,
                    &tz,
                );
                assert!(r.is_err(), "{kind} {k}");
            }
        }
        assert!(fields::key_ok("20261201") && fields::key_ok("20261201T180000Z"));
        assert_eq!(fields::occurrence_key("e1", "e1"), Ok(None));
        assert!(fields::occurrence_key("e1", "e2~20261201").is_err());
    }

    #[test]
    fn ids_are_short_and_stable() {
        assert_eq!(short("a"), short("a"));
        assert_eq!(short("a").len(), 20);
        assert_ne!(short("a"), short("b"));
        assert_eq!(
            uid_of_href("https://h/c/k2f9w3q1%40homesm.ics"),
            "k2f9w3q1@homesm"
        );
    }
}
