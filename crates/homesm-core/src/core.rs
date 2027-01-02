//! The core's shared state and what changes it: loading at start, what
//! modules report, and the periodic writes.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use homesm_base::catalogue::{Catalogue, ValueType};
use homesm_base::time::now_ms;
use homesm_base::tz::TimeZone;
use homesm_base::{Cause, CauseBy, Data, Quality};
use homesm_protocol as proto;
use rusqlite::params;
use serde_json::{Value as Json, json};
use tokio::sync::Notify;

use crate::access::{Attempts, Enrolling, Passwords};
use crate::db::{Db, Dbs};
use crate::events::{Bus, Topic};
use crate::history::{History, StatKind, TotalRule};
use crate::model::{
    DeviceRec, FIRST_HOME, Meta, Model, PartOverride, Person, Place, Rights, ValueKey, ValueNames, ValueState,
};
use crate::ops::Ops;
use crate::readings::{Changed, topics_of};

/// Notifications kept in memory per home (newest), and for 7 days on disk.
pub const MAX_NOTIFICATIONS: usize = 500;
/// How long a notification is answered by `GET /notifications` and kept.
pub const KEEP_NOTIFICATIONS_MS: i64 = 7 * homesm_base::time::DAY;

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Debug, Clone)]
pub struct Config {
    pub data_dir: PathBuf,
    pub runtime_dir: PathBuf,
    pub listen: String,
    /// Where the app's link is reached at home (`--link-listen`, app_link.rs):
    /// opened only while the home has a link key; none opens it nowhere (the
    /// link is then reached through Remote Link only).
    pub link_listen: Option<String>,
    pub ui_dir: Option<PathBuf>,
    /// This program, started again in module roles.
    pub exe: PathBuf,
    pub safe_mode: bool,
    /// Where the account service of Remote Link is (`--remote-link`,
    /// `--extra-roots`; remote_link.rs).
    pub remote_link: crate::remote_link::Options,
    /// The Zigbee module's program (zeesm), when installed.
    pub zeesm: Option<PathBuf>,
    /// The Z-Wave module's program (zwsm), when installed.
    pub zwsm: Option<PathBuf>,
    /// The Matter module's program (mtsm), when installed.
    pub mtsm: Option<PathBuf>,
    /// The Thread module's program (thsm), when installed.
    pub thsm: Option<PathBuf>,
    /// The program of the Tailscale and WireGuard modules (tssm), when installed.
    pub tssm: Option<PathBuf>,
    /// Modules the service manager starts with a right of their own
    /// (`--service-module`): the core connects to them and never starts them.
    pub service_modules: Vec<String>,
    /// Module programs of the administrator's own, named at the start
    /// (`--developer-module`, `--developer-user`; developer.rs): the core
    /// connects to them and never starts them.
    pub developer: crate::developer::Options,
    /// A web server that passes visitors on, and the machine's own page,
    /// when they were named at the start (`--behind-web-server`,
    /// `--own-page`; beside.rs).
    pub beside: crate::beside::Options,
}

#[derive(Debug, Clone)]
pub struct TokenRec {
    pub id: String,
    pub person: String,
    pub kind: String,
    pub name: String,
    pub hash: String,
    pub rights: Rights,
    pub read_all: bool,
    pub created: i64,
    pub last_used: Option<i64>,
    pub expires: Option<i64>,
    /// The weakest connection from outside (through the relay) it was used
    /// on: false from the first that agreed no post-quantum key exchange,
    /// true while every one did, none while never used from outside
    /// (`token.pq`, [`crate::api::weakest`]).
    pub pq: Option<bool>,
    /// The home it acts in, the one it was made in; none for a signed-in
    /// device, which follows the page.
    pub home: Option<String>,
}

impl TokenRec {
    pub fn json(&self) -> Json {
        let mut v = json!({
            "id": self.id, "name": self.name, "kind": self.kind,
            "created": homesm_base::time::format_rfc3339(self.created),
            "rights": self.rights, "read_all": self.read_all,
        });
        if let Some(h) = &self.home {
            v["home"] = json!(h);
        }
        if let Some(t) = self.last_used {
            v["last_used"] = json!(homesm_base::time::format_rfc3339(t));
        }
        if let Some(t) = self.expires {
            v["expires"] = json!(homesm_base::time::format_rfc3339(t));
        }
        v["post_quantum"] = json!(self.pq);
        v
    }
}

#[derive(Debug, Clone)]
pub struct NotificationRec {
    pub id: String,
    pub person: String,
    pub at: i64,
    pub body: Json,
    pub answered: Option<String>,
}

impl NotificationRec {
    pub fn json(&self) -> Json {
        let mut v = self.body.clone();
        // The engine's own id of it, and whether a run waits, are the
        // core's to keep.
        if let Some(o) = v.as_object_mut() {
            o.remove(crate::automation::ENGINE_NOTE);
            o.remove(crate::automation::RULE_WAITS);
        }
        v["id"] = json!(self.id);
        v["at"] = json!(homesm_base::time::format_rfc3339(self.at));
        if let Some(a) = &self.answered {
            v["answered"] = json!(a);
        }
        v
    }
}

/// How long after a module started a device it says is offline is held
/// before that counts: a module may say so while its network starts and
/// say it is online a moment later (the Zigbee module does at every start).
pub const START_HOLD_MS: i64 = 30_000;

/// The names (a part, its capability and its value) one device may ever have
/// reported readings under. Each is kept for good, in memory and in the
/// database, with its history under its number, so a module that makes up
/// names must come to an end. It is far above real devices: the most a
/// module of HomeSM's reads of one is an ESPHome device's 256 entities, a few
/// names each.
pub const MAX_VALUE_NAMES: usize = 2_000;

/// Devices in one event of the bus and one frame, at most: about 70 KB of
/// text.
const DEVICES_A_FRAME: usize = 100;

/// Whether what the check of a document may read of a device differs: all a
/// module says of it but whether it answers, when it joined and left, by
/// which conversation, and its versions and the updates found for it.
fn checked_otherwise(was: &proto::Device, now: &proto::Device) -> bool {
    let mut was = was.clone();
    was.availability = now.availability;
    was.joined_at = now.joined_at;
    was.left_at = now.left_at;
    was.flow.clone_from(&now.flow);
    was.versions.clone_from(&now.versions);
    was.firmware.clone_from(&now.firmware);
    was != *now
}

/// Whether a change of availability is news: `Some(false)` when the device
/// cannot be reached now and could before, `Some(true)` when it can again,
/// `None` otherwise. Unknown in between is neither: what was last known is
/// kept in `last` while it lasts, so offline, unknown, offline says nothing,
/// and offline, unknown, online says "can be reached again".
pub fn reach_change(
    last: &mut HashMap<String, bool>,
    id: &str,
    was: proto::Availability,
    now: proto::Availability,
) -> Option<bool> {
    use proto::Availability::{Offline, Online, Unknown};
    let known = |a: proto::Availability| match a {
        Online => Some(true),
        Offline => Some(false),
        Unknown => None,
    };
    let before = known(was).or_else(|| last.get(id).copied());
    let after = known(now);
    match after {
        None => {
            if let Some(b) = before {
                last.insert(id.to_owned(), b);
            }
            None
        }
        Some(a) => {
            last.remove(id);
            match before {
                Some(b) if b == a => None,
                Some(_) => Some(a),
                // Never known: only "cannot be reached" is news.
                None => (!a).then_some(false),
            }
        }
    }
}

/// Whether a value says where a part is on the map: a tracker's `location`
/// or a car's latitude and longitude (zones.rs).
fn is_place(k: &ValueKey) -> bool {
    match k.2.as_str() {
        "location" => true,
        "vehicle" => k.3 == "latitude" || k.3 == "longitude",
        _ => false,
    }
}

pub struct Core {
    /// Devices a module said were offline just after it started, held for
    /// [`START_HOLD_MS`] before it counts: by device, when it said so.
    pub held_offline: Mutex<HashMap<String, i64>>,
    /// The last map read of each network, by module and network: one per
    /// network a module reports, at most [`homesm_protocol::MAX_NETWORKS`]
    /// a module, in memory only (networks.rs, "A network's map").
    pub network_maps: Mutex<HashMap<(String, String), homesm_protocol::NetworkMap>>,
    /// Whether a device could be reached when it was last said, kept while
    /// its availability is unknown in between (its module starting, or no
    /// longer listing it), so that unknown is neither "can be reached
    /// again" nor a second "cannot be reached": one entry per device at
    /// most, removed once it is known again.
    pub last_reach: Mutex<HashMap<String, bool>>,
    pub cfg: Config,
    pub db: Db,
    pub model: Mutex<Model>,
    /// Changes to the menus go one at a time, from reading the model to
    /// writing it back (menus.rs): each starts from what the one before
    /// left, so that two partial choices of one person both stay, and
    /// memory follows home.db in their order. Held across the write to
    /// home.db; the requests waiting for it are bounded by the connections.
    pub menu_writes: tokio::sync::Mutex<()>,
    /// Changes of a person's language and region go one at a time, as those
    /// of the menus do (region.rs).
    pub region_writes: tokio::sync::Mutex<()>,
    pub bus: Bus,
    pub ops: Mutex<Ops>,
    /// What is collected and not written yet. Shared with the database
    /// thread, which reads it beside the files and puts back what a write
    /// did not keep, so a read there has a batch being written once.
    pub history: Arc<Mutex<History>>,
    /// One write of the history at a time ([`Core::flush`]): held from the
    /// take until the database thread has written the batch or put it
    /// back, by the write's job once it is asked for, so that a caller that
    /// goes away meanwhile (a request cancelled) leaves it held until then.
    /// Whether the last write failed.
    flushing: Arc<tokio::sync::Mutex<bool>>,
    pub host: crate::host::Host,
    pub auto: Mutex<crate::automation::Automation>,
    pub tokens: Mutex<HashMap<String, TokenRec>>,
    pub attempts: Mutex<Attempts>,
    pub passwords: Passwords,
    /// Wrong PINs in a row per wall panel, and when the last came
    /// (panels.rs): one entry per panel at most.
    pub panel_tries: Mutex<HashMap<String, (u32, i64)>>,
    /// Second steps being set up, by person, waiting for their first code.
    pub enrolling: Mutex<HashMap<String, Enrolling>>,
    /// Counts changes to who may use the home (rights, sessions, people);
    /// open event connections look again when it moves.
    pub access: tokio::sync::watch::Sender<u64>,
    pub notifications: Mutex<VecDeque<NotificationRec>>,
    /// The values whose last known reading `state.db` does not have yet.
    /// Shared with the database thread, which gives back those of a write
    /// that failed or never ran ([`Core::flush`]).
    pub dirty: Arc<Mutex<HashSet<i64>>>,
    safe: std::sync::atomic::AtomicBool,
    pub started: i64,
    /// Woken when a timer may have moved earlier (automation, deadlines).
    pub wake: Notify,
    pub stop: Notify,
    pub helpers: Mutex<crate::helpers::Helpers>,
    /// The workday helpers' own days off and days on, by home: read when
    /// helpers change, so that day types never take the helpers' lock while
    /// the model is held.
    pub own_days: Mutex<BTreeMap<String, crate::automation::calendar::OwnDays>>,
    /// Wakes the helpers' task: a timer started, a helper changed.
    pub helpers_wake: Notify,
    /// Asks the core to stop, and with `restart` to be started again.
    pub quit: Notify,
    pub restart: std::sync::atomic::AtomicBool,
    pub lists: Mutex<crate::lists::Lists>,
    /// Wakes the lists' task: an item's due date or time changed.
    pub lists_wake: Notify,
    pub calendars: Mutex<crate::calendars::Calendars>,
    /// Wakes the calendars' task: an event changed.
    pub calendars_wake: Notify,
    /// What the calendars' task is woken for ([`crate::calendars::Touched`]).
    pub calendars_touched: Mutex<crate::calendars::Touched>,
    /// The MCP server's sessions, confirmations and counts.
    pub mcp: crate::mcp::Mcp,
    /// The channels outside HomeSM each person's notifications also go to.
    pub channels: Mutex<crate::messaging::Channels>,
    /// Sayings on the home's speakers: the clips' addresses, each player's turn
    /// (speech.rs).
    pub speech: Mutex<crate::speech::Speech>,
    /// The last still of each camera someone looks at, in memory only
    /// (stills.rs).
    pub stills: crate::stills::Stills,
    /// Several homes: who has Multihome on, the links this home holds,
    /// codes being redeemed (docs/contracts/api.md, "Several homes").
    pub homes: crate::homes::Store,
    /// Firmware updates: the checks in progress (docs/contracts/api.md,
    /// "Firmware updates").
    pub firmware: Mutex<crate::firmware::Firmware>,
    /// When the core last looked for a new version of itself, for the
    /// marketplace's catalogue and for new firmware (looks.rs).
    pub looks: crate::looks::Looks,
    /// The home each new device goes to: pairing windows and set-up
    /// conversations held by a home (docs/contracts/api.md, "Homes of this
    /// installation").
    pub adding: Mutex<crate::installation::Adding>,
    /// Wakes the presence task: a timer of presence may have moved.
    pub presence_wake: Notify,
    /// Wakes the hunches' task: a change of the settings or the time zone,
    /// a home's hunches worked out. The core's own: one core's never wakes
    /// another's in a process that holds several (the tests).
    pub hunches_wake: Notify,
    /// In a building: each network's fair turn (turns.rs).
    pub turns: Mutex<crate::turns::Turns>,
    /// Set-up conversations that set a network up in a home, whose new
    /// networks serve that home (networks.rs).
    pub new_networks: Mutex<crate::networks::Claims>,
    /// Live values held for screens: a radar's positions (live.rs).
    pub live: Mutex<crate::live::Live>,
    /// Calibrations by switching, in memory only (energy/calibrate.rs).
    pub calibrations: Mutex<crate::energy::calibrate::Calibrations>,
    /// The homes whose map waits to be sent again (zones.rs): at most once
    /// a second each.
    pub map_due: Mutex<std::collections::BTreeSet<String>>,
    /// Each home's power now, the topic `energy` (energy/live.rs).
    pub energy_live: crate::energy::live::Live,
    /// The morning's solar forecast of each home's day (energy/forecast.rs).
    pub energy_forecast: crate::energy::forecast::Forecasts,
    /// Map tiles and address searches (docs/maps.md).
    pub maps: crate::maps::Maps,
    pub radar: crate::radar::Radar,
    /// Each home's Energy device: what its figures keep, its ready-made
    /// alerts (energy/device.rs, energy/alerts.rs).
    pub energy_device: crate::energy::device::State,
    /// The marketplace: where its catalogue comes from and when it was read (marketplace.rs).
    pub market: crate::marketplace::Market,
    /// Holidays: the data of the countries in use, each home's areas and a
    /// person's own (holidays.rs).
    pub holidays: crate::holidays::Holidays,
    /// Demo mode (`homesm --demo`, demo.rs): none in a home people live in.
    pub demo: Option<crate::demo::Demo>,
    /// HomeSM's own update: what the channel offers, an install in progress
    /// (docs/contracts/api.md, "Updates of HomeSM itself").
    pub update: crate::update::Updates,
    /// Remote Link (remote_link.rs), once it is started; never in a demo.
    pub remote_link: std::sync::OnceLock<homesm_remote_link::Link>,
    /// Remote Link's switch "From outside: post-quantum connections only"
    /// (remote_link.rs, `post_quantum_only`): read at start, changed by an
    /// administrator; the visitors' connections that are not post-quantum
    /// watch it.
    pub post_quantum_only: tokio::sync::watch::Sender<bool>,
    /// Remote Link's switch "Through Remote Link: paired apps only"
    /// (remote_link.rs, `paired_apps_only`): a browser through the relay
    /// gets one plain page; the browsers' connections through the relay,
    /// their event connections too, watch it.
    pub paired_apps_only: tokio::sync::watch::Sender<bool>,
    /// The app's link: the link key, the phones, pairing (app_link.rs).
    pub app_link: crate::app_link::AppLink,
    /// The readers of chat files off the writer, at most
    /// [`crate::chat::read::READERS`] at once (chat/read.rs).
    pub chat_readers: crate::chat::read::Readers,
    /// The event connections of people's sessions as chat reaches them
    /// beside the bus: alerts, writing marks, read marks and a person's
    /// overview (chat/live.rs).
    pub chat_live: crate::chat::live::Registry,
    /// The event connections open on this core, each person's and
    /// everyone's together (ws.rs).
    pub events_open: Arc<crate::ws::Open>,
    /// Where the tunnel door is (tunnel_door.rs), once it is open: told to
    /// the tunnel modules as `--core-tunnel`.
    pub tunnel_door: std::sync::OnceLock<std::net::SocketAddr>,
    /// The energy's weekly line and monthly letter: the last period sent
    /// for each home, as `state.db` keeps it (energy/digest.rs).
    pub energy_digest: Mutex<crate::energy::digest::Timer>,
}

impl Core {
    pub async fn open(cfg: Config) -> Result<Arc<Core>, String> {
        Core::open_as(cfg, None, None).await
    }

    /// Opens a core in demo mode (demo.rs): it reaches no service but the one
    /// its map's tiles come from, where `map` names one
    /// ([`crate::maps::demo_map`]), and [`crate::demo::start`] makes its home
    /// and lets visitors in, past `door` when it has one.
    pub async fn open_demo(
        cfg: Config,
        door: Option<crate::demo::door::Door>,
        map: Option<&str>,
    ) -> Result<Arc<Core>, String> {
        Core::open_as(cfg, Some(door), map).await
    }

    /// `demo`: a demo, with its door, and `map`, where its map comes from.
    async fn open_as(
        cfg: Config,
        demo: Option<Option<crate::demo::door::Door>>,
        map: Option<&str>,
    ) -> Result<Arc<Core>, String> {
        // A backup's folder an earlier run left behind goes (backup.rs).
        crate::backup::clean_work(&cfg.data_dir);
        let db = Db::open(&cfg.data_dir)?;
        let loaded = db.call(load).await?;
        let homes = db.call(crate::homes::load).await?;
        let holiday_settings = db.call(|dbs| crate::holidays::load(&dbs.home)).await?;
        // What a demo's home keeps of the story it was made from: whether it
        // has chat is asked before the documents are read.
        let is_demo = demo.is_some();
        let story = if is_demo {
            db.call(|dbs| Ok(crate::demo::kept(dbs))).await?
        } else {
            None
        };
        let mut model = loaded.model;
        // At start every last known value is stale until its module
        // reports; helpers have no module and keep theirs. A device last
        // known to be online had its values back: those still marked
        // unavailable are its last known state too, unless it was too old
        // for its module.
        let helpers: HashSet<String> = model
            .devices
            .values()
            .filter(|d| d.module == crate::helpers::MODULE)
            .map(|d| d.id.clone())
            .collect();
        let online: HashSet<String> = model
            .devices
            .values()
            .filter(|d| d.info.availability == proto::Availability::Online && !crate::firmware::too_old(d))
            .map(|d| d.id.clone())
            .collect();
        for (k, v) in model.values.iter_mut() {
            if helpers.contains(&k.0) {
                v.quality = Quality::Fresh;
            } else if v.quality == Quality::Fresh
                || (v.quality == Quality::Unavailable && !v.data.is_null() && online.contains(&k.0))
            {
                v.quality = Quality::Stale;
            }
        }
        // A helper always has a value: one without (lost with an unwritten
        // minute) starts again off, or at its first option.
        let mut missing: Vec<(ValueNames, Data)> = Vec::new();
        for id in &helpers {
            let Some(d) = model.devices.get(id) else { continue };
            for p in &d.info.parts {
                for c in &p.capabilities {
                    let (value, start) = match c.capability.as_str() {
                        "onoff" => ("on", Some(Data::Bool(false))),
                        "choice" => (
                            "option",
                            c.limits
                                .get("option")
                                .and_then(|l| l.options.as_ref())
                                .and_then(|o| o.first())
                                .map(|o| Data::Text(o.clone())),
                        ),
                        _ => continue,
                    };
                    let names: ValueNames =
                        (id.clone(), p.part.clone(), c.capability.clone(), value.to_owned());
                    if let Some(start) = start
                        && !model.values.contains_key(&names)
                    {
                        missing.push((names, start));
                    }
                }
            }
        }
        let now = now_ms();
        let mut new_ids = Vec::new();
        for (names, data) in missing {
            let key = match model.known_value(&names) {
                Some((key, _)) => key,
                None => {
                    let (key, vid) = model.new_value(names);
                    new_ids.push((vid, key.clone()));
                    key
                }
            };
            model.values.insert(
                key,
                ValueState {
                    data,
                    quality: Quality::Fresh,
                    at: now,
                    since: now,
                },
            );
        }
        db.save_found(Vec::new(), new_ids);
        crate::presence::install(&mut model, loaded.presence);
        crate::groups::apply(&mut model);
        // Arrangements of the home screen of format 1 become layers of
        // format 2, over the screen this model generates (screen.rs).
        let stored = db.call(|dbs| crate::screen::stored_v1(&dbs.home)).await?;
        if !stored.is_empty() {
            let done = crate::screen::upgrade(&stored, &model);
            let n = done.len();
            db.call(move |dbs| crate::screen::write_upgraded(&dbs.home, &done))
                .await?;
            tracing::info!("home screen: {n} arrangements of format 1 kept as layers of format 2");
        }
        db.call(|dbs| {
            crate::screen_pictures::tidy(&dbs.home);
            Ok(())
        })
        .await?;
        // Each total goes on from its newest stored rows (architecture.md,
        // "Totals").
        let mut history = History::default();
        let totals = totals_of(&model);
        if !totals.is_empty() {
            history.seed(
                db.call(move |dbs| crate::history::read_seeds(dbs, &totals))
                    .await?,
            );
        }
        let safe_mode = cfg.safe_mode || loaded.safe_mode;
        let host = crate::host::Host::new(&cfg, loaded.modules);
        let core = Arc::new(Core {
            db,
            model: Mutex::new(model),
            menu_writes: tokio::sync::Mutex::new(()),
            region_writes: tokio::sync::Mutex::new(()),
            held_offline: Mutex::new(HashMap::new()),
            network_maps: Mutex::new(HashMap::new()),
            last_reach: Mutex::new(HashMap::new()),
            bus: Bus::new(),
            ops: Mutex::new(Ops::default()),
            history: Arc::new(Mutex::new(history)),
            flushing: Arc::new(tokio::sync::Mutex::new(false)),
            host,
            auto: Mutex::new(crate::automation::Automation::new()),
            tokens: Mutex::new(loaded.tokens.into_iter().map(|t| (t.hash.clone(), t)).collect()),
            attempts: Mutex::new(Attempts::default()),
            passwords: Passwords::default(),
            panel_tries: Mutex::new(HashMap::new()),
            enrolling: Mutex::new(HashMap::new()),
            access: tokio::sync::watch::Sender::new(0),
            notifications: Mutex::new(loaded.notifications.into()),
            dirty: Arc::new(Mutex::new(HashSet::new())),
            safe: std::sync::atomic::AtomicBool::new(safe_mode),
            started: homesm_base::time::machine_ms(),
            wake: Notify::new(),
            stop: Notify::new(),
            quit: Notify::new(),
            helpers: Mutex::new(crate::helpers::Helpers::default()),
            own_days: Mutex::new(BTreeMap::new()),
            helpers_wake: Notify::new(),
            restart: std::sync::atomic::AtomicBool::new(false),
            lists: Mutex::new(crate::lists::Lists::default()),
            lists_wake: Notify::new(),
            calendars: Mutex::new(crate::calendars::Calendars::default()),
            calendars_wake: Notify::new(),
            calendars_touched: Mutex::new(crate::calendars::Touched::default()),
            mcp: crate::mcp::Mcp::default(),
            channels: Mutex::new(crate::messaging::Channels::default()),
            speech: Mutex::new(crate::speech::Speech::default()),
            stills: crate::stills::Stills::default(),
            homes: crate::homes::Store::new(homes),
            firmware: Mutex::new(crate::firmware::Firmware::default()),
            looks: loaded.looks,
            adding: Mutex::new(crate::installation::Adding::default()),
            presence_wake: Notify::new(),
            hunches_wake: Notify::new(),
            turns: Mutex::new(crate::turns::Turns::default()),
            new_networks: Mutex::new(crate::networks::Claims::default()),
            live: Mutex::new(crate::live::Live::default()),
            calibrations: Mutex::new(Default::default()),
            map_due: Mutex::new(std::collections::BTreeSet::new()),
            energy_live: Default::default(),
            energy_forecast: Default::default(),
            maps: if is_demo {
                crate::maps::Maps::of_demo(&cfg.data_dir, map)
            } else {
                crate::maps::Maps::new(&cfg.data_dir)
            },
            radar: if is_demo {
                crate::radar::Radar::closed(&cfg.data_dir)
            } else {
                crate::radar::Radar::new(&cfg.data_dir)
            },
            energy_device: crate::energy::device::State::default(),
            market: crate::marketplace::Market::new(&cfg.data_dir, is_demo),
            holidays: crate::holidays::Holidays::new(holiday_settings, &cfg.data_dir),
            demo: demo.map(|door| crate::demo::Demo::of(story, door)),
            update: crate::update::Updates::new(&cfg.data_dir),
            remote_link: std::sync::OnceLock::new(),
            post_quantum_only: tokio::sync::watch::channel(false).0,
            paired_apps_only: tokio::sync::watch::channel(false).0,
            app_link: crate::app_link::AppLink::default(),
            chat_readers: crate::chat::read::Readers::default(),
            chat_live: crate::chat::live::Registry::default(),
            events_open: Arc::default(),
            tunnel_door: std::sync::OnceLock::new(),
            energy_digest: Mutex::new(crate::energy::digest::Timer::default()),
            cfg,
        });
        // The installed apps, among the modules before any starts.
        crate::marketplace::load_apps(&core).await;
        crate::helpers::start(&core, loaded.helpers);
        crate::lists::start(&core).await;
        crate::calendars::start(&core).await;
        crate::presence::start(&core);
        crate::calendar_rules::start(&core).await;
        crate::hunches::start(&core);
        // With energy on in a home: the energy alerts' groups and quiet
        // moments, before any answer comes, and the live state's and the
        // forecast's tasks (energy/switch.rs).
        crate::energy::switch::start(&core).await;
        crate::messaging::start(&core).await;
        // What a person stood behind comes back before the `for`s count again.
        crate::automation::restore_causes(&core, &loaded.automation_saved);
        // What the rules know of chat's conversations, before the documents
        // are checked against it.
        crate::chat::rules::read_at_start(&core).await;
        crate::automation::load_documents(&core, loaded.automation);
        crate::drafts::start(&core).await;
        crate::chat::rules::documents_at_start(&core);
        crate::mcp::oauth::start(&core).await;
        crate::automation::restore(&core, loaded.automation_saved);
        Ok(core)
    }

    /// Stops the core shortly, to be started again.
    pub fn request_restart(self: &Arc<Self>) {
        self.restart.store(true, std::sync::atomic::Ordering::Relaxed);
        let core = self.clone();
        tokio::spawn(async move {
            // Let the answer to the request that asked for it go out first.
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            core.quit.notify_one();
        });
    }

    pub fn is_safe_mode(&self) -> bool {
        self.safe.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Sets the safe mode's flag alone, without stopping a module: the
    /// moment between a start that read the flag and the stop of every
    /// module, which the tests of the host play.
    #[cfg(test)]
    pub(crate) fn set_safe_flag(&self, on: bool) {
        self.safe.store(on, std::sync::atomic::Ordering::Relaxed);
    }

    /// Whether this core runs a demo (demo.rs).
    pub fn is_demo(&self) -> bool {
        self.demo.is_some()
    }

    /// Whether this core runs a demo that has no chat: one whose home was
    /// not made from a story.
    pub fn demo_without_chat(&self) -> bool {
        self.demo.as_ref().is_some_and(|d| !d.has_chat())
    }

    /// Whether the past of a demo's home is being made (demo/maker.rs): no
    /// rule starts by itself, nothing is looked for by night, and the devices'
    /// own readings go into no history, which the maker writes.
    pub fn makes_past(&self) -> bool {
        self.demo.as_ref().is_some_and(crate::demo::Demo::making)
    }

    /// Turns the safe mode on (every module and rule off) or off.
    pub async fn set_safe_mode(self: &Arc<Self>, on: bool) -> Result<(), String> {
        self.db
            .call(move |dbs| {
                if on {
                    dbs.home.execute(
                        "INSERT OR REPLACE INTO meta (key, value) VALUES ('safe_mode', '1')",
                        [],
                    )
                } else {
                    dbs.home.execute("DELETE FROM meta WHERE key = 'safe_mode'", [])
                }
                .map(|_| ())
                .map_err(|e| e.to_string())
            })
            .await?;
        self.safe.store(on, std::sync::atomic::Ordering::Relaxed);
        if on {
            // A calibration puts its part back while the modules still run.
            crate::energy::calibrate::stopping(self).await;
            crate::host::Host::stop_all(self).await;
        } else {
            crate::host::Host::start_enabled(self);
        }
        crate::automation::safe_mode_changed(self);
        Ok(())
    }

    /// Who may use the home changed: open event connections look again.
    pub fn access_changed(&self) {
        self.access.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// The time zone of a home's own times: its own, else the installation's.
    pub fn home_time_zone(&self, home: &str) -> TimeZone {
        lock(&self.model).tz_of(home).clone()
    }

    /// The time zone of a device's home: for a helper's or a list's times.
    pub fn device_time_zone(&self, device: &str) -> TimeZone {
        lock(&self.model).device_tz(device).clone()
    }

    /// The time zone or location of `homes` changed: each one's engine works
    /// its times out again, and the timers of helpers, lists, presence and
    /// people's hours are set again; the pages that show a home's times
    /// read it again (docs/contracts/api.md, "A home's time zone and
    /// location").
    pub fn time_changed(self: &Arc<Self>, homes: &[String]) {
        crate::automation::time_changed(self, homes);
        // The homes' days and hours (energy/device.rs).
        crate::energy::device::touch_all(self);
        // So do Adaptive Lighting's next step and each room's next moment.
        {
            let mut m = lock(&self.model);
            m.adaptive.rearm();
            m.room_lighting.rearm();
        }
        // The deadlines' task sets the moments quiet hours begin again.
        self.wake.notify_one();
        crate::helpers::alarm::homes_changed(self, homes);
        self.helpers_wake.notify_one();
        self.lists_wake.notify_one();
        lock(&self.calendars_touched).all = true;
        self.calendars_wake.notify_one();
        self.presence_wake.notify_one();
        crate::hunches::time_changed(self);
        // A home's place moved its own circle: who is home by a place, and
        // in which zone, is worked out again.
        for h in homes {
            crate::zones::rework_home(self, h);
        }
        // Synced calendars follow their home's midnights.
        crate::calendars::synced::zone_changed(self, homes);
        self.access_changed();
        self.bus.send(crate::events::Topic::System, Json::Null);
    }

    // ------------------------------------------------------------ modules

    /// A module's inventory: a full snapshot (`full`) or changed devices.
    pub fn module_devices(self: &Arc<Self>, module: &str, mut devices: Vec<proto::Device>, full: bool) {
        let now = now_ms();
        // Just started: a device said to be offline is held a moment.
        let starting = lock(&self.host.mods)
            .get(module)
            .and_then(|m| m.started)
            .is_some_and(|s| now - s < START_HOLD_MS);
        let mut held: Vec<String> = Vec::new();
        for d in &mut devices {
            crate::firmware::bound(d);
        }
        let mut changed = Vec::new();
        // Each changed device's installed firmware, before and after.
        let mut firmware = Vec::new();
        let mut persist = Vec::new();
        let mut availability: Vec<Reached> = Vec::new();
        let mut back: Vec<(String, String)> = Vec::new();
        // New devices whose hardware a waiting device waits for (moving.rs).
        let mut linked: Vec<(String, String)> = Vec::new();
        // Devices whose firmware is now too old for the module.
        let mut too_old: Vec<String> = Vec::new();
        // Devices whose availability moved to offline or unknown (their
        // module no longer lists them): a silence of their totals has a
        // cause (history.rs, `History::unreachable`), until they are back
        // online, or listed online by their module connected again
        // (`History::back`).
        let mut away: HashSet<String> = HashSet::new();
        let mut returned: HashSet<String> = HashSet::new();
        // Whether something a document's check reads changed.
        let mut recheck = false;
        {
            let mut m = lock(&self.model);
            // The roles set in each home, and the names taken, once for the
            // batch.
            let mut homes_roles = crate::energy::roles::HomesRoles::default();
            let mut names = crate::model::Names::default();
            let seen: HashSet<String> = devices.iter().map(|d| d.device.clone()).collect();
            for info in devices {
                let key = (module.to_owned(), info.device.clone());
                if let Some(id) = m.by_module.get(&key).cloned() {
                    let Some(d) = m.devices.get(&id) else { continue };
                    let info = d.with_core_parts(info);
                    if d.info == info {
                        continue;
                    }
                    // The parts a new serial asks `replaced` for, worked out
                    // only when the serial changed (energy/roles.rs).
                    let serial_parts = if crate::energy::roles::serial_changed(&d.info, &info) {
                        crate::energy::roles::serial_parts(&m, &mut homes_roles, &id)
                    } else {
                        Vec::new()
                    };
                    let Some(d) = m.devices.get_mut(&id) else { continue };
                    let was = d.info.availability;
                    if info.availability != was && info.availability != proto::Availability::Online {
                        away.insert(id.clone());
                    }
                    if was != proto::Availability::Online && info.availability == proto::Availability::Online
                    {
                        returned.insert(id.clone());
                    }
                    // One too old for the module is not used, back or not.
                    if was != proto::Availability::Online
                        && info.availability == proto::Availability::Online
                        && info.firmware_required.is_none()
                    {
                        back.push((id.clone(), info.device.clone()));
                    }
                    let mut reach = reach_change(&mut lock(&self.last_reach), &id, was, info.availability);
                    // Offline just after its module started: not counted
                    // yet, and nothing at all if it answers within the hold.
                    if reach == Some(false) && starting {
                        held.push(id.clone());
                        reach = None;
                    } else if reach == Some(true) && lock(&self.held_offline).remove(&id).is_some() {
                        reach = None;
                    }
                    let network = match (d.info.left_at, info.left_at, d.info.joined_at, info.joined_at) {
                        (before, Some(left), _, _) if before != Some(left) => Some(("left", left)),
                        (Some(_), None, _, joined) => Some(("joined", joined.unwrap_or(now))),
                        (None, None, Some(a), Some(b)) if b > a => Some(("joined", b)),
                        _ => None,
                    };
                    if reach.is_some() || network.is_some() {
                        availability.push((id.clone(), reach, network));
                    }
                    if d.kind_declared_by.as_deref() != Some("person")
                        && let Some(k) = &info.kind
                    {
                        recheck |= d.kind != *k;
                        d.kind = k.clone();
                        d.kind_declared_by = Some("device".into());
                    }
                    if d.info.firmware_required.is_none() && info.firmware_required.is_some() {
                        too_old.push(id.clone());
                    }
                    let before = crate::firmware::installed(&d.info).map(str::to_owned);
                    // A role part whose meter says a new serial asks whether
                    // it was replaced (energy/roles.rs).
                    crate::energy::roles::new_serial(d, &info, now, &serial_parts);
                    recheck |= checked_otherwise(&d.info, &info);
                    d.info = info;
                    let after = crate::firmware::installed(&d.info).map(str::to_owned);
                    firmware.push((id.clone(), before, after));
                    persist.push(d.clone());
                    changed.push(id);
                } else {
                    // Hardware a replacement took out of the home comes back
                    // as a device of its own only when it joins again.
                    if let Some(at) = m.replaced_away.get(&key).copied() {
                        if info.joined_at.is_none_or(|j| j <= at) {
                            continue;
                        }
                        m.replaced_away.remove(&key);
                    }
                    let kind = info.kind.clone().unwrap_or_else(|| "other".into());
                    let declared = info.kind.as_ref().map(|_| {
                        if info.description.is_some() {
                            "description"
                        } else {
                            "device"
                        }
                    });
                    // The home of the conversation that names it, else of
                    // the window or conversation it joined in.
                    let home = {
                        let mut a = lock(&self.adding);
                        info.flow
                            .as_deref()
                            .and_then(|f| a.flow_home(f))
                            .or_else(|| a.home_for(module, &info.device, info.network.as_deref(), now))
                    }
                    .filter(|h| m.is_home(h))
                    .unwrap_or_else(|| FIRST_HOME.to_owned());
                    let name = m.default_name(&home, module, &info, &kind, &mut names);
                    // A device shown from another home is in that home: it
                    // has no room here.
                    let place = if module == crate::homes::MODULE {
                        None
                    } else {
                        m.first_place(&home, &info)
                    };
                    let id = homesm_base::ids::new("d_");
                    let rec = DeviceRec {
                        id: id.clone(),
                        home,
                        module: module.into(),
                        module_device: info.device.clone(),
                        name,
                        kind,
                        kind_declared_by: declared.map(Into::into),
                        place,
                        hidden: false,
                        added: now,
                        info,
                        parts: BTreeMap::new(),
                        last_events: BTreeMap::new(),
                        helper: None,
                        icon: None,
                        part_map: BTreeMap::new(),
                        replacements: Vec::new(),
                        firmware_run: None,
                        person: None,
                        waiting: None,
                        part_of: None,
                    };
                    if let Some(w) = crate::moving::waits_for(&m, &rec) {
                        linked.push((w, id.clone()));
                    }
                    m.by_module.insert(key, id.clone());
                    persist.push(rec.clone());
                    m.devices.insert(id.clone(), rec);
                    changed.push(id);
                    recheck = true;
                }
            }
            if full {
                // Devices the module no longer lists keep their names and
                // rooms; they are shown as unknown until it lists them again.
                let missing: Vec<String> = m
                    .devices
                    .values()
                    .filter(|d| d.module == module && !seen.contains(&d.module_device))
                    .map(|d| d.id.clone())
                    .collect();
                for id in missing {
                    if let Some(d) = m.devices.get_mut(&id)
                        && d.info.availability != proto::Availability::Unknown
                    {
                        reach_change(
                            &mut lock(&self.last_reach),
                            &id,
                            d.info.availability,
                            proto::Availability::Unknown,
                        );
                        d.info.availability = proto::Availability::Unknown;
                        away.insert(id.clone());
                        changed.push(id);
                    }
                }
            }
            if full {
                // The module's inventory as it connects: its devices listed
                // online are back with its connection.
                returned.extend(
                    m.devices
                        .values()
                        .filter(|d| {
                            d.module == module
                                && seen.contains(&d.module_device)
                                && d.info.availability == proto::Availability::Online
                        })
                        .map(|d| d.id.clone()),
                );
            }
            if !away.is_empty() || !returned.is_empty() {
                let mut h = lock(&self.history);
                for (k, v) in &m.value_ids {
                    if away.contains(&k.0) {
                        h.unreachable(*v);
                    } else if returned.contains(&k.0) {
                        h.back(*v, now);
                    }
                }
            }
            // A device built into another is in its home and place.
            for id in m.parts_follow() {
                if let Some(d) = m.devices.get(&id) {
                    persist.push(d.clone());
                }
                if !changed.contains(&id) {
                    changed.push(id);
                }
                recheck = true;
            }
        }
        self.db.save_found(persist, Vec::new());
        self.devices_changed(&changed);
        if !held.is_empty() {
            {
                let mut h = lock(&self.held_offline);
                for id in &held {
                    h.insert(id.clone(), now);
                }
            }
            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                let core = Arc::clone(self);
                let module = module.to_owned();
                rt.spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(START_HOLD_MS as u64)).await;
                    core.held_offline_due(&module, &held, now);
                });
            }
        }
        if !too_old.is_empty() {
            self.values_unavailable(&too_old);
        }
        if !back.is_empty() {
            self.devices_back(module, back);
        }
        let cause = Cause {
            by: CauseBy::Module,
            id: Some(module.to_owned()),
            parent: None,
        };
        for (id, reach, network) in availability {
            let reached = reach.map(|online| if online { "online" } else { "offline" });
            match network {
                // One entry for leaving or joining again, with the change of
                // availability it brought, at the time the module says.
                Some((what, at)) => self.network_activity(
                    &id,
                    what,
                    homesm_base::time::by_ours(at).min(now),
                    reached,
                    &cause,
                ),
                None => {
                    if let Some(online) = reach {
                        self.availability_activity(&id, online, &cause);
                    }
                }
            }
            if let Some(online) = reach {
                self.availability_event(&id, online);
            }
            if matches!(network, Some(("left", _))) {
                crate::automation::system(self, "device_left", Some(&id));
            }
        }
        crate::firmware::inventory(self, module, full, firmware);
        // A device that answers again or no longer does breaks no document
        // and mends none: a network of hundreds that goes away, told a
        // device at a time, checks none.
        if recheck {
            self.recheck_automation();
        }
        if !linked.is_empty() {
            crate::moving::link(self, linked);
        }
    }

    /// Devices whose firmware became too old for their module: every value
    /// they have is unavailable from now on, what they last said kept for
    /// when they are used again (docs/contracts/api.md, "Firmware too old").
    fn values_unavailable(&self, ids: &[String]) {
        let (changed, topics) = {
            let mut m = lock(&self.model);
            let mut changed = Changed::new(&self.bus, &m);
            let mut dirty = lock(&self.dirty);
            let ids: HashSet<&str> = ids.iter().map(String::as_str).collect();
            let keys: Vec<ValueKey> = m
                .values
                .iter()
                .filter(|(k, v)| ids.contains(k.0.as_str()) && v.quality != Quality::Unavailable)
                .map(|(k, _)| k.clone())
                .collect();
            for k in keys {
                let Some(v) = m.values.get_mut(&k) else { continue };
                v.quality = Quality::Unavailable;
                let st = v.clone();
                if let Some(vid) = m.value_ids.get(&k) {
                    dirty.insert(*vid);
                }
                changed.add(&k, &st, false);
            }
            let topics = changed.topics(&m);
            (changed, topics)
        };
        changed.send(&self.bus, topics);
    }

    /// Devices that are back after they could not be reached (core id, id
    /// within the module): what they said before they went away is their
    /// last known state until they report again, and a module that offers
    /// `refresh` is asked to read them (module protocol, "A device that is
    /// back").
    fn devices_back(self: &Arc<Self>, module: &str, back: Vec<(String, String)>) {
        let (changed, topics) = {
            let mut m = lock(&self.model);
            let mut changed = Changed::new(&self.bus, &m);
            let mut dirty = lock(&self.dirty);
            let ids: HashSet<&str> = back.iter().map(|(id, _)| id.as_str()).collect();
            let keys: Vec<ValueKey> = m
                .values
                .iter()
                .filter(|(k, v)| {
                    ids.contains(k.0.as_str()) && v.quality == Quality::Unavailable && !v.data.is_null()
                })
                .map(|(k, _)| k.clone())
                .collect();
            for k in keys {
                let Some(v) = m.values.get_mut(&k) else { continue };
                v.quality = Quality::Stale;
                let st = v.clone();
                if let Some(vid) = m.value_ids.get(&k) {
                    dirty.insert(*vid);
                }
                changed.add(&k, &st, false);
            }
            let topics = changed.topics(&m);
            (changed, topics)
        };
        changed.send(&self.bus, topics);
        if !self.host.offers(module, proto::offer::REFRESH) {
            return;
        }
        let now = now_ms();
        let due: Vec<String> = back
            .into_iter()
            .filter(|(_, mdev)| self.host.may_refresh(module, mdev, now))
            .map(|(_, mdev)| mdev)
            .collect();
        if due.is_empty() {
            return;
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let core = self.clone();
        let module = module.to_owned();
        // One after another: a module that comes back with many devices is
        // not sent them all at once.
        rt.spawn(async move {
            for device in due {
                let r = core
                    .host
                    .call(
                        &module,
                        proto::method::DEVICE_REFRESH,
                        json!({ "device": device }),
                        proto::REQUEST_TIMEOUT_MS,
                    )
                    .await;
                if let Err(e) = r {
                    tracing::debug!("module {module}: device.refresh {device}: {}", e.message);
                }
            }
        });
    }

    /// Devices a module says it no longer has: removed from the home.
    pub fn module_removed(self: &Arc<Self>, module: &str, ids: Vec<String>) {
        for mid in ids {
            let id = {
                let mut m = lock(&self.model);
                m.replaced_away.remove(&(module.to_owned(), mid.clone()));
                m.device_id_for(module, &mid).cloned()
            };
            if let Some(id) = id {
                self.forget_device(&id);
            }
        }
        self.recheck_automation();
    }

    pub fn forget_device(self: &Arc<Self>, id: &str) {
        let list = lock(&self.model)
            .devices
            .get(id)
            .is_some_and(|d| d.module == crate::lists::MODULE);
        crate::helpers::forget(self, id);
        crate::lists::forget(self, id);
        if list {
            crate::calendars::list_gone(self, id);
        }
        crate::calendars::forget(self, id);
        let (removed, energy) = {
            let mut m = lock(&self.model);
            // Its home's energy days from its first hourly row are made
            // again without it (energy/days.rs).
            let energy = m.devices.get(id).map(|d| {
                (
                    d.home.clone(),
                    m.tz_of(&d.home).clone(),
                    crate::energy::days::energy_values(&m, id),
                )
            });
            // A constant estimate's or a load helper's from the day it
            // was added (energy/constant.rs).
            let constant = m
                .devices
                .get(id)
                .map(|d| crate::energy::constant::redo_days(&m, Some(d), None))
                .unwrap_or_default();
            let Some(d) = m.devices.remove(id) else { return };
            m.by_module.remove(&(d.module.clone(), d.module_device.clone()));
            m.values.retain(|k, _| k.0 != id);
            m.runs.forget(id);
            let on: Vec<i64> = m
                .value_ids
                .iter()
                .filter(|(k, _)| k.0 == id && k.2 == "onoff")
                .map(|(_, v)| *v)
                .collect();
            lock(&self.history).forget_on_times(&on);
            (d, (energy, constant))
        };
        let (energy, constant) = energy;
        let did = id.to_owned();
        let name = removed.name.clone();
        self.db.post(move |dbs| {
            if let Some((home, tz, values)) = energy.filter(|e| !e.2.is_empty())
                && let Ok(Some(day)) = crate::energy::days::first_day(&dbs.stats, &tz, &values)
                && let Err(e) = crate::energy::days::redo_from(dbs, &home, day)
            {
                tracing::warn!("energy: the days of {home} were not marked to be made again: {e}");
            }
            for (home, day) in &constant {
                if let Err(e) = crate::energy::days::redo_from(dbs, home, *day) {
                    tracing::warn!("energy: the days of {home} were not marked to be made again: {e}");
                }
            }
            let _ = dbs.home.execute("DELETE FROM device WHERE id = ?1", params![did]);
            let _ =
                crate::db::record_change(&dbs.home, None, "device.removed", Some(&did), Some(&name), None);
        });
        self.device_removed(id);
        crate::calendars::gone(self, &removed.module);
        // A tariff that priced by it prices at its fallback.
        crate::energy::tariffs::device_gone(self, id);
    }

    /// Devices built into another follow it after it moved to another
    /// place or home ([`crate::model::Model::parts_follow`]).
    pub fn parts_follow(&self) {
        let (moved, left): (Vec<DeviceRec>, Vec<String>) = {
            let mut m = lock(&self.model);
            let homes: HashMap<String, String> = m
                .devices
                .values()
                .filter(|d| d.info.part_of.is_some())
                .map(|d| (d.id.clone(), d.home.clone()))
                .collect();
            let moved: Vec<DeviceRec> = m
                .parts_follow()
                .into_iter()
                .filter_map(|id| m.devices.get(&id).cloned())
                .collect();
            let left = moved
                .iter()
                .filter(|d| homes.get(&d.id).is_some_and(|h| *h != d.home))
                .map(|d| d.id.clone())
                .collect();
            (moved, left)
        };
        let ids: Vec<String> = moved.iter().map(|d| d.id.clone()).collect();
        self.db.save_found(moved, Vec::new());
        for id in left {
            // Screens of the home it left drop it.
            self.device_removed(&id);
        }
        self.devices_changed(&ids);
    }

    /// Tells screens that a device is gone from where they show it.
    pub fn device_removed(&self, id: &str) {
        self.bus.send(
            Topic::Devices {
                devices: vec![id.to_owned()],
            },
            json!([{ "id": id, "removed": true }]),
        );
    }

    /// The activity entry of a device that cannot be reached, or can again.
    fn availability_activity(&self, id: &str, online: bool, cause: &Cause) {
        self.activity(
            "availability",
            Some(id),
            None,
            None,
            None,
            Some(&json!(if online { "online" } else { "offline" })),
            None,
            Some(cause),
            Some(if online {
                "can be reached again".into()
            } else {
                "cannot be reached".into()
            }),
        );
    }

    /// Rules hear that a device cannot be reached, or can again.
    fn availability_event(self: &Arc<Self>, id: &str, online: bool) {
        crate::automation::system(
            self,
            if online {
                "device_available"
            } else {
                "device_unavailable"
            },
            Some(id),
        );
    }

    /// Devices whose module said they were offline just after it started
    /// (`at`): those it did not say were online again since, and that are
    /// still offline, now count as not reached, as they would have then.
    pub fn held_offline_due(self: &Arc<Self>, module: &str, ids: &[String], at: i64) {
        let due: Vec<String> = {
            let mut h = lock(&self.held_offline);
            let due: Vec<String> = ids.iter().filter(|id| h.get(*id) == Some(&at)).cloned().collect();
            for id in &due {
                h.remove(id);
            }
            due
        };
        let still: Vec<String> = {
            let m = lock(&self.model);
            due.into_iter()
                .filter(|id| {
                    m.devices.get(id).is_some_and(|d| {
                        d.module == module && d.info.availability == proto::Availability::Offline
                    })
                })
                .collect()
        };
        let cause = Cause {
            by: CauseBy::Module,
            id: Some(module.to_owned()),
            parent: None,
        };
        for id in still {
            self.availability_activity(&id, false, &cause);
            self.availability_event(&id, false);
        }
    }

    /// Sends a device's new state to screens.
    pub fn device_changed(&self, id: &str) {
        self.devices_changed(&[id]);
    }

    /// Sends the new state of devices to screens, at most
    /// [`DEVICES_A_FRAME`] together: a module that connects with its whole
    /// network takes a few places on the bus, not one for each device. With
    /// no screen open the event names the devices alone.
    pub fn devices_changed(&self, ids: &[impl AsRef<str>]) {
        for ids in ids.chunks(DEVICES_A_FRAME) {
            let (devices, data) = {
                let m = lock(&self.model);
                let found: Vec<&DeviceRec> = ids.iter().filter_map(|id| m.devices.get(id.as_ref())).collect();
                let data = if self.bus.shown() {
                    found.iter().map(|d| d.json()).collect()
                } else {
                    Json::Null
                };
                (found.iter().map(|d| d.id.clone()).collect::<Vec<_>>(), data)
            };
            if !devices.is_empty() {
                self.bus.send(Topic::Devices { devices }, data);
            }
        }
    }

    /// Readings from a module.
    pub fn module_readings(self: &Arc<Self>, module: &str, readings: Vec<proto::Reading>) {
        // Live values (positions) go to screens at their own pace (live.rs):
        // by device, the topics that carry them and the latest of each.
        let mut live_by_device: BTreeMap<String, (Vec<String>, BTreeMap<ValueKey, ValueState>)> =
            BTreeMap::new();
        // Parts whose place on the map came or changed (zones.rs).
        let mut placed: Vec<(String, String)> = Vec::new();
        let mut triggers = Vec::new();
        let mut activities = Vec::new();
        let mut new_ids = Vec::new();
        // How many names each device has, counted when a batch first brings a
        // new one; and the device whose new names were left out, with how many.
        let mut names: Option<HashMap<String, usize>> = None;
        let mut left_out: Option<(String, usize)> = None;
        let mut seen: Vec<ValueKey> = Vec::new();
        // A reading stamped after the core's clock (a device's clock that
        // runs ahead) is taken as read now: no value, history or statistics
        // period of the future comes of it (architecture.md, "Totals").
        let now = now_ms();
        // While a demo's past is made, only what someone changed is kept, and
        // the numbers a rule may ask back for: what the devices report by
        // themselves, the maker writes in their place (demo/past.rs).
        let past = self.makes_past() && module == crate::demo::MODULE;
        let (shown, topics) = {
            let mut m = lock(&self.model);
            let mut h = lock(&self.history);
            let ops = lock(&self.ops);
            let mut dirty = lock(&self.dirty);
            let mut shown = Changed::new(&self.bus, &m);
            // A net register's part counts each way as a meter does, split
            // from it (energy/net.rs).
            let readings = crate::energy::net::split(&m, module, readings);
            // The roles set in each home, once for the batch, not per reading.
            let mut homes_roles = crate::energy::roles::HomesRoles::default();
            for mut r in readings {
                let Some(did) = m.device_id_for(module, &r.device).cloned() else {
                    continue;
                };
                r.at = homesm_base::time::by_ours(r.at).min(now);
                // A replaced device's parts have the ids of the parts they replaced.
                if let Some(d) = m.devices.get(&did)
                    && !d.part_map.is_empty()
                {
                    match d.core_part(&r.part) {
                        Some(p) => r.part = p.to_owned(),
                        None => continue,
                    }
                }
                // A device too old for its module is not used: its values are
                // unavailable until its firmware is updated, whatever is sent.
                if m.devices.get(&did).is_some_and(crate::firmware::too_old) {
                    r.data = Data::Null;
                    r.quality = Quality::Unavailable;
                    r.cause = None;
                }
                let named: ValueNames = (did, r.part, r.capability, r.value);
                let known = m.known_value(&named);
                if known.is_none() {
                    let names = names.get_or_insert_with(|| {
                        let mut n: HashMap<String, usize> = HashMap::new();
                        for k in m.value_ids.keys() {
                            match n.get_mut(&k.0) {
                                Some(n) => *n += 1,
                                None => {
                                    n.insert(k.0.clone(), 1);
                                }
                            }
                        }
                        n
                    });
                    let n = names.entry(named.0.clone()).or_insert(0);
                    if *n >= MAX_VALUE_NAMES {
                        left_out.get_or_insert((named.0, 0)).1 += 1;
                        continue;
                    }
                    *n += 1;
                }
                let (key, vid) = known.unwrap_or_else(|| {
                    let new = m.new_value(named);
                    new_ids.push((new.1, new.0.clone()));
                    new
                });
                // A live value is kept in memory only: no stored last value,
                // no history, no activity, no rule hears it.
                let live = homesm_base::catalogue::is_live(&key.2, &key.3);
                if !live {
                    seen.push(key.clone());
                }
                let old = m.values.get(&key).cloned();
                let changed = old.as_ref().is_none_or(|o| o.data != r.data);
                let since = match (&old, changed) {
                    (Some(o), false) => o.since,
                    _ => r.at,
                };
                // A value that cannot be had now keeps what the device last
                // said, and when, for when it is back; a position does not.
                let kept = old.as_ref().filter(|o| {
                    !live && r.quality == Quality::Unavailable && r.data.is_null() && !o.data.is_null()
                });
                // A change with no cause from the module is put down to the
                // command that was just sent for this part, if any.
                let cause = r.cause.clone().or_else(|| {
                    if changed {
                        ops.recent_cause(&key.0, &key.1, &key.2)
                    } else {
                        None
                    }
                });
                let state = match kept {
                    Some(o) => ValueState {
                        quality: Quality::Unavailable,
                        ..o.clone()
                    },
                    None => ValueState {
                        data: r.data.clone(),
                        quality: r.quality,
                        at: r.at,
                        since,
                    },
                };
                if !live {
                    m.keep_ahead(vid, old.as_ref(), r.at, &state);
                }
                m.values.insert(key.clone(), state);
                // A gas or water meter's moment of flow (energy/running.rs).
                m.runs.heard(&key, old.as_ref(), &r.data, r.at);
                if live && is_place(&key) {
                    let part = (key.0.clone(), key.1.clone());
                    if !placed.contains(&part) {
                        placed.push(part);
                    }
                }
                if live {
                    // A screen opened later reads them from the model.
                    if let Some(st) = m.values.get(&key).filter(|_| shown.shown()) {
                        live_by_device
                            .entry(key.0.clone())
                            .or_insert_with_key(|d| (topics_of(&m, d), BTreeMap::new()))
                            .1
                            .insert(key, st.clone());
                    }
                    continue;
                }
                dirty.insert(vid);
                // A value that cannot be had: a silence of a total has a
                // cause until a reading of this moment or after.
                if r.quality == Quality::Unavailable {
                    h.unavailable(vid, r.at);
                }
                // What history stores of it, and where, is decided here
                // alone; the exports seek every value of a home in every
                // table (`history::Exported`), as its move-out deletes them.
                if let Some(def) = crate::history::kept(&key.2, &key.3).filter(|d| {
                    !past
                        || match d.statistics.as_deref() {
                            None => cause.is_some(),
                            Some(s) => s == "measurement",
                        }
                }) {
                    // A state that changes is something that happened; one
                    // reported at intervals (a forecast's weather) is only kept.
                    let happened = def.changes != "periodic";
                    match (&r.data, def.kind) {
                        (Data::Number(n), _) => {
                            let stat = match def.statistics.as_deref() {
                                Some("measurement") => Some(StatKind::Measurement),
                                // Until the machine's clock is set, a meter's
                                // level is kept but not counted (clock.rs).
                                Some("total" | "net") if crate::clock::meters_wait() => None,
                                Some(s @ ("total" | "net")) => {
                                    // The part's limit: a smart plug's, a
                                    // grid or home part's, or any other.
                                    let d = m.devices.get(&key.0);
                                    let plug =
                                        d.is_some_and(|d| d.kind == "plug" || d.part_kind(&key.1) == "plug");
                                    let mains = crate::energy::phases::mains_limit(
                                        &m,
                                        &mut homes_roles,
                                        &key.0,
                                        &key.1,
                                    );
                                    let rule = TotalRule::of(def.unit.as_deref(), plug, mains.is_some())
                                        .on_the_mains(mains);
                                    Some(if s == "net" {
                                        StatKind::Net(rule)
                                    } else {
                                        StatKind::Total(rule)
                                    })
                                }
                                _ => None,
                            };
                            // A value with statistics, or that changes
                            // periodically, is stored thinned
                            // (history/thin.rs), by its smallest step.
                            if stat.is_some() || def.changes == "periodic" {
                                let step = def.decimals.map_or(0.0, |d| 10f64.powi(-(d.min(9) as i32)));
                                h.number_thinned(vid, r.at, *n, stat, step);
                            } else {
                                h.number(vid, r.at, Some(*n), None);
                            }
                        }
                        (Data::Null, k) if k.is_numeric() => h.number_unavailable(vid, r.at),
                        (Data::Bool(b), _) if changed => {
                            h.state(vid, r.at, *b as i64, None);
                            if happened {
                                activities.push((key.clone(), json!(b), cause.clone()));
                            }
                        }
                        (Data::Text(s), ValueType::Enum) if changed => {
                            let options = m
                                .devices
                                .get(&key.0)
                                .and_then(|d| d.part_capability(&key.1, &key.2))
                                .and_then(|pc| pc.limits.get(&key.3))
                                .and_then(|l| l.options.clone())
                                .unwrap_or_else(|| def.options.clone());
                            let idx = options
                                .iter()
                                .position(|o| o == s)
                                .map(|i| i as i64)
                                .unwrap_or(-1);
                            h.state(vid, r.at, idx, None);
                            if happened {
                                activities.push((key.clone(), json!(s), cause.clone()));
                            }
                        }
                        _ => {}
                    }
                }
                // The time on of a part with no meter, for estimated energy.
                if !past && let Some((vid, input)) = crate::energy::on_time_input(&m, &key, &r.data) {
                    h.on_time(vid, r.at, input);
                }
                if let Some(st) = m.values.get(&key) {
                    shown.add(&key, st, cause.is_some());
                }
                if changed && !r.data.is_null() {
                    triggers.push((key.clone(), old.map(|o| o.data), r.data.clone(), cause));
                }
            }
            let topics = shown.topics(&m);
            (shown, topics)
        };
        if let Some((did, n)) = left_out
            && self.host.may_warn(module)
        {
            tracing::warn!(
                "module {module}: the device {did} has readings under {MAX_VALUE_NAMES} names, the most one \
                 may have: {n} under new names were left out"
            );
        }
        self.db.save_found(Vec::new(), new_ids);
        for (key, data, cause) in activities {
            let home = self.home_of_device(&key.0);
            let row = lock(&self.history).activity(
                now_ms(),
                "change",
                (Some(&key.0), Some(&key.1), Some(&key.2), Some(&key.3)),
                Some(&data),
                None,
                cause.as_ref(),
                None,
                &home,
            );
            self.bus.send(
                Topic::Activity {
                    device: Some(key.0.clone()),
                    home,
                },
                row.json(),
            );
        }
        for (device, (topics, list)) in live_by_device {
            crate::live::pass_on(self, &device, topics, list);
        }
        shown.send(&self.bus, topics);
        let moved: Vec<(ValueKey, Option<Data>, Data)> = triggers
            .iter()
            .map(|(k, old, new, _)| (k.clone(), old.clone(), new.clone()))
            .collect();
        // Lights that follow the sun's colour, rooms run by their sensors,
        // and what they show.
        let lighting: Vec<_> = triggers
            .iter()
            .filter(|(k, ..)| {
                matches!(
                    k.2.as_str(),
                    "onoff" | "level" | "color_temperature" | "color" | "occupancy"
                )
            })
            .cloned()
            .collect();
        if !lighting.is_empty() {
            crate::adaptive::on_readings(self, &lighting);
            crate::room_lighting::on_readings(self, &lighting);
        }
        if !triggers.is_empty() {
            crate::automation::values_changed(self, triggers);
        }
        crate::helpers::on_values(self, &seen);
        crate::presence::on_readings(self, &seen, &moved);
        crate::zones::on_places(self, &placed);
        crate::hunches::values_changed(self, &moved);
        crate::building::on_values(self, &moved);
        crate::energy::live::on_readings(self, &seen);
        crate::energy::device::on_readings(self, &seen);
    }

    pub fn module_events(self: &Arc<Self>, module: &str, events: Vec<proto::Event>) {
        for mut e in events {
            e.at = homesm_base::time::by_ours(e.at);
            let did = {
                let m = lock(&self.model);
                let Some(did) = m.device_id_for(module, &e.device).cloned() else {
                    continue;
                };
                if let Some(d) = m.devices.get(&did)
                    && !d.part_map.is_empty()
                {
                    match d.core_part(&e.part) {
                        Some(p) => e.part = p.to_owned(),
                        None => continue,
                    }
                }
                did
            };
            let data = e.data.clone().unwrap_or_default();
            // What the log, the topics and the device's last events may carry
            // of a calendar's event: its text only when it is full for the
            // whole household and not private (calendar.rs).
            let logged = if e.capability == crate::calendars::CAP {
                crate::calendars::log_data(&lock(&self.model), &did, &data)
            } else {
                data.clone()
            };
            let home = self.home_of_device(&did);
            // A change in a calendar's store (added, changed, removed) is
            // the event's own: the person or the rule that made it; any
            // other event, a calendar's moments too, the device's.
            let cause = match &e.cause {
                Some(c)
                    if e.capability == crate::calendars::CAP
                        && matches!(e.event.as_str(), "added" | "changed" | "removed") =>
                {
                    c.clone()
                }
                _ => Cause {
                    by: CauseBy::Device,
                    id: Some(did.clone()),
                    parent: None,
                },
            };
            let row = lock(&self.history).activity(
                e.at,
                "event",
                (Some(&did), Some(&e.part), Some(&e.capability), Some(&e.event)),
                if logged.is_empty() {
                    None
                } else {
                    serde_json::to_value(&logged).ok()
                }
                .as_ref(),
                None,
                Some(&cause),
                None,
                &home,
            );
            self.bus.send(
                Topic::Activity {
                    device: Some(did.clone()),
                    home,
                },
                row.json(),
            );
            let (shown, topics) = {
                let m = lock(&self.model);
                let mut shown = Changed::new(&self.bus, &m);
                shown.add_item(
                    &did,
                    &e.part,
                    &json!({ "device": did, "part": e.part, "capability": e.capability, "event": e.event, "data": logged,
                             "at": homesm_base::time::format_rfc3339(e.at), "quality": "fresh", "value": "" }),
                    true,
                );
                let topics = shown.topics(&m);
                (shown, topics)
            };
            shown.send(&self.bus, topics);
            {
                let mut m = lock(&self.model);
                if let Some(d) = m.devices.get_mut(&did) {
                    let mut ev = json!({ "capability": e.capability, "event": e.event, "at": homesm_base::time::format_rfc3339(e.at) });
                    if !logged.is_empty() {
                        ev["data"] = serde_json::to_value(&logged).unwrap_or(Json::Null);
                    }
                    d.last_events.insert(e.part.clone(), ev);
                }
            }
            self.device_changed(&did);
            if module == crate::calendars::SYNC_MODULE {
                crate::calendars::synced::on_event(self, &did, &e.event);
            }
            crate::automation::event(self, &did, &e.part, &e.capability, &e.event, &data);
            if e.capability == crate::calendars::CAP && module == crate::calendars::SYNC_MODULE {
                // A synced calendar's store took a change: the rules' added,
                // changed and removed, with the change's own cause.
                crate::automation::calendar::module_store_change(
                    self,
                    &did,
                    &e.event,
                    &data,
                    e.cause.clone(),
                );
            }
            crate::messaging::on_event(self, &did, &e.part, &e.capability, &e.event, &logged);
            crate::bot_commands::on_event(self, &did, &e.part, &e.capability, &e.event, &logged);
        }
    }

    /// The module's connection was lost: its values are stale.
    pub fn module_disconnected(self: &Arc<Self>, module: &str) {
        let mut stale: Vec<ValueKey> = Vec::new();
        let mut placed: Vec<(String, String)> = Vec::new();
        let (changed, topics) = {
            let mut m = lock(&self.model);
            let mut changed = Changed::new(&self.bus, &m);
            let ids: HashSet<String> = m
                .devices
                .values()
                .filter(|d| d.module == module)
                .map(|d| d.id.clone())
                .collect();
            let keys: Vec<ValueKey> = m.values.keys().filter(|k| ids.contains(&k.0)).cloned().collect();
            // Nothing is heard from the module's devices until it is back:
            // a silence of their totals has a cause (history.rs,
            // `History::unreachable`) until its inventory lists them online
            // with its connection again (`module_devices`).
            {
                let mut h = lock(&self.history);
                for (k, v) in &m.value_ids {
                    if ids.contains(&k.0) {
                        h.unreachable(*v);
                    }
                }
            }
            for k in &keys {
                if k.2 == "presence" {
                    stale.push(k.clone());
                }
                if is_place(k) {
                    let part = (k.0.clone(), k.1.clone());
                    if !placed.contains(&part) {
                        placed.push(part);
                    }
                }
            }
            for k in keys {
                if let Some(v) = m.values.get_mut(&k)
                    && v.quality == Quality::Fresh
                {
                    v.quality = Quality::Stale;
                    changed.add(&k, v, false);
                }
            }
            let topics = changed.topics(&m);
            (changed, topics)
        };
        changed.send(&self.bus, topics);
        // Sources that know nothing now: their people's presence freezes.
        if !stale.is_empty() {
            crate::presence::on_stale(self, &stale);
        }
        // Places that are not fresh any more decide nothing.
        crate::zones::on_places(self, &placed);
    }

    // ------------------------------------------------------------ periodic writes

    /// Writes changed last values and collected history: every
    /// [`crate::history::FLUSH_EVERY`], at shutdown, before a backup, a
    /// package or an export, and in a demo's past. One at a time: a call
    /// waits for the write in progress, then takes what is collected by
    /// then. The write is its job's once asked for: a caller dropped while
    /// it waits on the database thread leaves it to run, and the next call
    /// waits for it. Returns whether everything was written; what was not
    /// is written by the next one.
    pub async fn flush(&self, all: bool) -> bool {
        let held = self.flushing.clone().lock_owned().await;
        self.write_collected(all, held).await
    }

    /// The clock ran `back` ahead and is right again (clock.rs): the
    /// statistics stored after now go, every total goes on from its newest
    /// row before, and no value is of a time after now. False when the files
    /// could not be written.
    pub async fn clock_put_right(&self, back: i64) -> bool {
        // What is not written yet is written first, so that all there is
        // after now is in the files; then no write runs until it is done.
        if !self.flush(false).await {
            return false;
        }
        let _held = self.flushing.clone().lock_owned().await;
        let totals = totals_of(&lock(&self.model));
        let now = now_ms();
        let seeds = self
            .db
            .call(move |dbs| crate::history::ahead::take_back(dbs, &totals, now))
            .await;
        let seeds = match seeds {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("history: the statistics after now were not removed: {e}");
                return false;
            }
        };
        let mut m = lock(&self.model);
        lock(&self.history).put_right(seeds, now, back);
        let late: Vec<(ValueKey, ValueState)> = m
            .values
            .iter()
            .filter(|(_, v)| v.at > now || v.since > now)
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let mut dirty = lock(&self.dirty);
        for (key, old) in late {
            let Some(&id) = m.value_ids.get(&key) else {
                continue;
            };
            let new = ValueState {
                at: old.at.min(now),
                since: old.since.min(now),
                ..old.clone()
            };
            m.keep_ahead(id, Some(&old), now, &new);
            m.values.insert(key, new);
            dirty.insert(id);
        }
        true
    }

    /// A write at once because the history's buffer fills
    /// ([`History::early_write`]): none while another write runs, none
    /// after a failed one until a write not early has run, and none when
    /// the buffer no longer fills (a write since took it). Whether it ran,
    /// and then whether everything was written.
    pub async fn flush_early(&self) -> Option<bool> {
        let held = self.flushing.clone().try_lock_owned().ok()?;
        if *held || !lock(&self.history).fills() {
            return None;
        }
        Some(self.write_collected(false, held).await)
    }

    /// [`Core::flush`]'s write, under its lock (`held`), which its job
    /// lets go of ([`Unrun`]).
    async fn write_collected(&self, all: bool, held: tokio::sync::OwnedMutexGuard<bool>) -> bool {
        let rows: Vec<LastRow> = {
            let m = lock(&self.model);
            let mut dirty = lock(&self.dirty);
            dirty
                .drain()
                .filter_map(|id| {
                    let key = m.value_keys.get(&id)?;
                    // A live value (a position) is never written.
                    if homesm_base::catalogue::is_live(&key.2, &key.3) {
                        return None;
                    }
                    let v = m.values.get(key)?;
                    let data = if v.data.is_null() {
                        None
                    } else {
                        serde_json::to_string(&v.data).ok()
                    };
                    Some((
                        id,
                        data,
                        v.quality.as_str(),
                        v.at,
                        v.since,
                        m.ahead.get(&id).copied(),
                    ))
                })
                .collect()
        };
        let ids: Vec<i64> = rows.iter().map(|r| r.0).collect();
        // The batch taken stays what is not written yet, shared with the
        // write, until the database thread has written it or put it back.
        let (batch, pending) = {
            let mut h = lock(&self.history);
            let now = now_ms();
            let pending = h.take(all, now);
            h.hold(pending, now)
        };
        // The job holds the lock of writes until it has run: a caller
        // dropped while it waits on the writer leaves no second write to
        // start meanwhile. Until it has run, it gives the batch and the last
        // values back when it is dropped: a caller dropped before its job
        // reached the writer (a request cancelled while the writer's queue
        // was full), or a writer that stopped.
        let unrun = Unrun {
            history: self.history.clone(),
            dirty: self.dirty.clone(),
            batch,
            pending: Some(pending),
            ids,
            ran: false,
            held: Some(held),
        };
        let (shared, dirty) = (self.history.clone(), self.dirty.clone());
        let r = self
            .db
            .call(move |dbs: &mut Dbs| {
                let mut unrun = unrun;
                let pending = unrun.pending.take().unwrap_or_default();
                // The last values: on a failure, their ids are given back
                // here, so that a caller gone by then loses none, and
                // written by the next flush with what they hold then.
                let last = if rows.is_empty() {
                    Ok(())
                } else {
                    let ids: Vec<i64> = rows.iter().map(|r| r.0).collect();
                    write_last(dbs, rows).inspect_err(|_| lock(&dirty).extend(ids))
                };
                let history = if pending.is_empty() {
                    Ok(())
                } else {
                    // Without what was forgotten since it was taken (a
                    // flat moved out of).
                    let kept = lock(&shared).kept(batch, &pending);
                    let mut w = History::write(kept.as_ref().unwrap_or(&*pending), dbs, now_ms());
                    drop(kept);
                    // A failed write gives back the batch itself, not a
                    // copy; one written is let go of outside the lock.
                    let written = w.give_back(pending);
                    // Right after the commit, before the next work on this
                    // thread: what was not written is put back and written
                    // next time, never lost (an activity entry included),
                    // and what was is not held any more, so a read here has
                    // each row once.
                    let r = lock(&shared).done(batch, w);
                    drop(written);
                    r
                };
                unrun.ran = true;
                unrun.release(last.is_ok() && history.is_ok());
                Ok((last, history))
            })
            .await;
        match r {
            Ok((last, history)) => {
                let mut ok = true;
                if let Err(e) = last {
                    tracing::warn!("writing state: {e}");
                    ok = false;
                }
                if let Err(e) = history {
                    tracing::warn!("writing history: {e}; it is written again at the next flush");
                    ok = false;
                }
                ok
            }
            Err(e) => {
                // The write never ran: its job, dropped, gave the batch and
                // the last values back, as a failed write's go back.
                tracing::warn!("writing state and history: {e}; they are written again at the next flush");
                false
            }
        }
    }

    pub fn recheck_automation(self: &Arc<Self>) {
        crate::automation::recheck(self);
    }

    /// Records that a device left its network or joined it again (`what`:
    /// `left`, `joined`) at `at`, with the availability it moved to then.
    fn network_activity(&self, device: &str, what: &str, at: i64, reached: Option<&str>, cause: &Cause) {
        let text = if what == "left" {
            "left the network"
        } else {
            "joined the network again"
        };
        let home = self.home_of_device(device);
        let row = lock(&self.history).activity(
            at,
            "network",
            (Some(device), None, None, reached),
            Some(&json!(what)),
            None,
            Some(cause),
            Some(text.into()),
            &home,
        );
        self.bus.send(
            Topic::Activity {
                device: Some(device.into()),
                home,
            },
            row.json(),
        );
    }

    /// The home a device is in; the first home for one that is gone.
    pub fn home_of_device(&self, device: &str) -> String {
        lock(&self.model)
            .device_home(device)
            .unwrap_or(FIRST_HOME)
            .to_owned()
    }

    /// Adds an activity entry and shows it.
    #[allow(clippy::too_many_arguments)]
    pub fn activity(
        &self,
        what: &str,
        device: Option<&str>,
        part: Option<&str>,
        capability: Option<&str>,
        value: Option<&str>,
        data: Option<&Json>,
        outcome: Option<&str>,
        cause: Option<&Cause>,
        text: Option<String>,
    ) -> String {
        // An entry of a device is its home's; any other the first home's.
        let home = device.map_or_else(|| FIRST_HOME.to_owned(), |d| self.home_of_device(d));
        self.activity_in(
            &home, what, device, part, capability, value, data, outcome, cause, text,
        )
    }

    /// An entry of the activity log of one home.
    #[allow(clippy::too_many_arguments)]
    pub fn activity_in(
        &self,
        home: &str,
        what: &str,
        device: Option<&str>,
        part: Option<&str>,
        capability: Option<&str>,
        value: Option<&str>,
        data: Option<&Json>,
        outcome: Option<&str>,
        cause: Option<&Cause>,
        text: Option<String>,
    ) -> String {
        let row = lock(&self.history).activity(
            now_ms(),
            what,
            (device, part, capability, value),
            data,
            outcome,
            cause,
            text,
            home,
        );
        let id = format!("a_{}", row.id);
        self.bus.send(
            Topic::Activity {
                device: device.map(Into::into),
                home: home.to_owned(),
            },
            row.json(),
        );
        id
    }
}

/// A device that became reachable or not (`Some(online)`), or left its
/// network or joined it again (`left`, `joined`, and when), or both.
type Reached = (String, Option<bool>, Option<(&'static str, i64)>);

struct Loaded {
    safe_mode: bool,
    presence: crate::presence::Loaded,
    model: Model,
    tokens: Vec<TokenRec>,
    modules: Vec<crate::host::ModuleConf>,
    automation: Vec<crate::automation::Stored>,
    automation_saved: crate::automation::Saved,
    helpers: Vec<(String, String, Option<String>)>,
    notifications: Vec<NotificationRec>,
    looks: crate::looks::Looks,
}

/// The values whose statistics are a total's.
fn totals_of(m: &Model) -> Vec<i64> {
    let cat = Catalogue::get();
    m.value_keys
        .iter()
        .filter(|(_, k)| {
            cat.capability(&k.2)
                .and_then(|c| c.value(&k.3))
                .is_some_and(|d| matches!(d.statistics.as_deref(), Some("total" | "net")))
        })
        .map(|(id, _)| *id)
        .collect()
}

/// A flush's batch and its last values' ids, given back when the job that
/// writes them is dropped before it runs ([`Core::flush`]): never written,
/// they would stay held, read but never stored. With the lock of writes,
/// let go of once the job has run or is dropped, its batch put back. It
/// holds the job's handle on the batch, which the job takes when it runs:
/// a job dropped lets go of it first, so that the batch put back is the
/// batch itself, not a copy.
struct Unrun {
    history: Arc<Mutex<History>>,
    dirty: Arc<Mutex<HashSet<i64>>>,
    batch: u64,
    pending: Option<Arc<crate::history::Pending>>,
    ids: Vec<i64>,
    ran: bool,
    held: Option<tokio::sync::OwnedMutexGuard<bool>>,
}

impl Unrun {
    /// Lets go of the lock of writes, noting whether this write failed.
    /// After one that succeeded, the buffer may have reached its mark while
    /// the lock was held: the write early it told could not start then, and
    /// is told again now that the lock is free, so that the buffer does not
    /// fill to its limit before the next regular write.
    fn release(&mut self, ok: bool) {
        if let Some(mut held) = self.held.take() {
            *held = !ok;
            drop(held);
            if ok {
                lock(&self.history).tell_if_full();
            }
        }
    }
}

impl Drop for Unrun {
    fn drop(&mut self) {
        if !self.ran {
            drop(self.pending.take());
            lock(&self.history).lost(self.batch);
            lock(&self.dirty).extend(self.ids.drain(..));
        }
        // A job that never ran counts as a failed write.
        self.release(false);
    }
}

/// A value's last known reading as `state.db` keeps it: its id, its data
/// as JSON, its quality, when it was reported and since when it holds that
/// data, and the newest of those two it has had when a reading that came
/// late took it back ([`crate::model::Model::ahead`]).
pub(crate) type LastRow = (i64, Option<String>, &'static str, i64, i64, Option<(i64, i64)>);

/// Stores a value's last reading ([`write_last`]).
const LAST_SQL: &str =
    "INSERT OR REPLACE INTO last (value_id, data, quality, at, since) VALUES (?1, ?2, ?3, ?4, ?5)";

/// Writes changed last values in one transaction, with the newest times of
/// those a reading that came late took back. Such a row stays when the
/// value catches up, and the next start drops it: a time it once had only
/// starts a walk later than it needs to.
pub(crate) fn write_last(dbs: &mut Dbs, rows: Vec<LastRow>) -> Result<(), String> {
    let e = |e: rusqlite::Error| e.to_string();
    let tx = dbs.state.unchecked_transaction().map_err(e)?;
    {
        let mut last = tx.prepare_cached(LAST_SQL).map_err(e)?;
        let mut newest = tx
            .prepare_cached("INSERT OR REPLACE INTO ahead (value_id, at, since) VALUES (?1, ?2, ?3)")
            .map_err(e)?;
        for (id, data, q, at, since, ahead) in rows {
            last.execute(params![id, data, q, at, since]).map_err(e)?;
            if let Some((at, since)) = ahead {
                newest.execute(params![id, at, since]).map_err(e)?;
            }
        }
    }
    tx.commit().map_err(e)
}

fn load(dbs: &mut Dbs) -> Result<Loaded, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let mut m = Model::default();
    let meta: HashMap<String, String> = {
        let mut st = dbs.home.prepare("SELECT key, value FROM meta").map_err(e)?;
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(e)?
            .flatten()
            .collect()
    };
    let tz_name = meta.get("time_zone").cloned().unwrap_or_else(|| "UTC".into());
    m.meta = Meta {
        name: meta.get("name").cloned().unwrap_or_default(),
        tz: TimeZone::named(&tz_name).unwrap_or_else(TimeZone::utc),
        time_zone: tz_name,
        location: meta.get("location").and_then(|l| {
            let (a, b) = l.split_once(',')?;
            Some((a.parse().ok()?, b.parse().ok()?))
        }),
        temperature_unit: meta.get("temperature_unit").cloned(),
        setup_done: meta.get("setup_done").is_some_and(|v| v == "1"),
        language: meta.get("language").cloned(),
        map_source: meta.get("map_source").cloned(),
        map_search: meta.get("map_search").map(|v| v != "0"),
        map_radar: meta.get("map_radar").cloned(),
        behind_web_server: meta.get("behind_web_server").is_some_and(|v| v == "1"),
        own_page: meta.get("own_page").and_then(|v| crate::beside::OwnPage::kept(v)),
    };
    {
        let mut st = dbs
            .home
            .prepare("SELECT id, name, type, parent, ord, icon FROM place")
            .map_err(e)?;
        for p in st
            .query_map([], |r| {
                Ok(Place {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    kind: r.get(2)?,
                    parent: r.get(3)?,
                    order: r.get(4)?,
                    icon: r.get(5)?,
                    home: String::new(),
                })
            })
            .map_err(e)?
            .flatten()
        {
            m.places.insert(p.id.clone(), p);
        }
        // Each place's home is the home at the top of its chain.
        let homes: Vec<(String, String)> = m
            .places
            .keys()
            .map(|id| {
                (
                    id.clone(),
                    m.home_above(id).unwrap_or_else(|| FIRST_HOME.to_owned()),
                )
            })
            .collect();
        for (id, h) in homes {
            if let Some(p) = m.places.get_mut(&id) {
                p.home = h;
            }
        }
    }
    {
        let mut st = dbs
            .home
            .prepare("SELECT id, name, user, rights, region, colour, kids_name FROM person")
            .map_err(e)?;
        for p in st
            .query_map([], |r| {
                let rights: String = r.get(3)?;
                let own: Rights = serde_json::from_str(&rights).unwrap_or_default();
                Ok(Person {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    user: r.get::<_, Option<String>>(2)?.filter(|u| !u.is_empty()),
                    rights: own.clone(),
                    own,
                    region: r
                        .get::<_, Option<String>>(4)?
                        .map(|d| crate::region::Region::from_doc(&d))
                        .unwrap_or_default(),
                    second_step: false,
                    colour: r.get(5)?,
                    kids_name: r.get(6)?,
                })
            })
            .map_err(e)?
            .flatten()
        {
            m.people.insert(p.id.clone(), p);
        }
    }
    m.building = crate::building::load(dbs, &meta)?;
    m.groups = crate::groups::load(&dbs.home)?;
    crate::groups::load_presets(&dbs.home, &mut m)?;
    m.menus = crate::menus::load(&dbs.home)?;
    m.home_time = crate::installation::load_time(&dbs.home, &m)?;
    m.quiet = crate::quiet::load(&dbs.home)?;
    m.tariffs = crate::energy::tariffs::load(&dbs.home)?;
    m.main_fuses = crate::energy::phases::load(&dbs.home)?;
    // What a restore or a stop left of chat beside home.db, put right
    // before its settings are read.
    crate::chat::settings::at_start(dbs)?;
    m.chat = crate::chat::settings::load(&dbs.home)?;
    m.whereabouts.homes = crate::zones::load(&dbs.home)?;
    m.hunches = crate::hunches::load(dbs)?;
    {
        // Second steps: home.db says whose is set; secrets.db keeps them.
        // A secret whose person has none set any more (a restored home) goes.
        let set: Vec<(String, i64)> = {
            let mut st = dbs
                .home
                .prepare("SELECT person, set_at FROM second_step")
                .map_err(e)?;
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(e)?
                .flatten()
                .collect()
        };
        for (person, _) in &set {
            if let Some(p) = m.people.get_mut(person) {
                p.second_step = true;
            }
        }
        let kept: Vec<(String, i64)> = {
            let mut st = dbs
                .secrets
                .prepare("SELECT person, set_at FROM second_step")
                .map_err(e)?;
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(e)?
                .flatten()
                .collect()
        };
        for (person, at) in &set {
            if !kept.contains(&(person.clone(), *at)) {
                tracing::warn!(
                    "{person} signs in with a second step whose secret is not in secrets.db: an administrator turns it off"
                );
            }
        }
        for (person, at) in kept {
            if !set.contains(&(person.clone(), at)) {
                dbs.secrets
                    .execute("DELETE FROM second_step WHERE person = ?1", params![person])
                    .map_err(e)?;
            }
        }
    }
    {
        let mut st = dbs
            .home
            .prepare("SELECT id, module, module_device, name, kind, kind_declared_by, place, hidden, added, info, parts, home FROM device")
            .map_err(e)?;
        let rows = st
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, i64>(7)?,
                    r.get::<_, i64>(8)?,
                    r.get::<_, String>(9)?,
                    r.get::<_, String>(10)?,
                    r.get::<_, String>(11)?,
                ))
            })
            .map_err(e)?;
        for (id, module, module_device, name, kind, kdb, place, hidden, added, info, parts, home) in
            rows.flatten()
        {
            let Ok(info) = serde_json::from_str::<proto::Device>(&info) else {
                tracing::warn!("device {id}: its stored description cannot be read; skipped");
                continue;
            };
            let parts: BTreeMap<String, PartOverride> = serde_json::from_str(&parts).unwrap_or_default();
            m.by_module
                .insert((module.clone(), module_device.clone()), id.clone());
            m.devices.insert(
                id.clone(),
                DeviceRec {
                    id,
                    home,
                    module,
                    module_device,
                    name,
                    kind,
                    kind_declared_by: kdb,
                    place,
                    hidden: hidden != 0,
                    added,
                    info,
                    parts,
                    last_events: BTreeMap::new(),
                    helper: None,
                    icon: None,
                    part_map: BTreeMap::new(),
                    replacements: Vec::new(),
                    firmware_run: None,
                    person: None,
                    waiting: None,
                    part_of: None,
                },
            );
        }
    }
    crate::replace::load(&dbs.home, &mut m).map_err(e)?;
    crate::pictures::load(&dbs.home, &mut m).map_err(e)?;
    crate::panels::load(&dbs.home, &mut m).map_err(e)?;
    {
        let mut st = dbs
            .home
            .prepare("SELECT device, icon FROM device_icon")
            .map_err(e)?;
        let rows = st
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(e)?;
        for (device, icon) in rows.flatten() {
            if let Some(d) = m.devices.get_mut(&device) {
                d.icon = Some(icon);
            }
        }
    }
    crate::moving::load_waiting(&dbs.home, &mut m).map_err(e)?;
    m.parts_follow();
    {
        let mut st = dbs
            .home
            .prepare("SELECT module, network, radio, place FROM radio_place")
            .map_err(e)?;
        let rows = st
            .query_map([], |r| {
                Ok((
                    (
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ),
                    r.get::<_, String>(3)?,
                ))
            })
            .map_err(e)?;
        m.radio_places.extend(rows.flatten());
    }
    {
        let mut st = dbs
            .home
            .prepare("SELECT module, network, home FROM network_home")
            .map_err(e)?;
        let rows = st
            .query_map([], |r| {
                Ok((
                    (r.get::<_, String>(0)?, r.get::<_, String>(1)?),
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(e)?;
        for (k, home) in rows.flatten() {
            m.network_homes.entry(k).or_default().insert(home);
        }
    }
    {
        let mut st = dbs
            .home
            .prepare("SELECT id, device, part, capability, value FROM value")
            .map_err(e)?;
        for (id, d, p, c, v) in st
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })
            .map_err(e)?
            .flatten()
        {
            let key = ValueKey::from((d, p, c, v));
            m.value_ids.insert(key.clone(), id);
            m.value_keys.insert(id, key);
            m.next_value_id = m.next_value_id.max(id);
        }
    }
    {
        let mut st = dbs
            .state
            .prepare("SELECT value_id, data, quality, at, since FROM last")
            .map_err(e)?;
        for (id, data, q, at, since) in st
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            })
            .map_err(e)?
            .flatten()
        {
            let Some(key) = m.value_keys.get(&id).cloned() else {
                continue;
            };
            if !m.devices.contains_key(&key.0) {
                continue;
            }
            let data = data
                .and_then(|d| serde_json::from_str(&d).ok())
                .unwrap_or(Data::Null);
            let quality = match q.as_str() {
                "fresh" => Quality::Fresh,
                "stale" => Quality::Stale,
                "unavailable" => Quality::Unavailable,
                _ => Quality::Unknown,
            };
            m.values.insert(
                key,
                ValueState {
                    data,
                    quality,
                    at,
                    since,
                },
            );
        }
    }
    {
        // The newest times of values a reading that came late took back,
        // those still newer than what each holds; the others go.
        let mut st = dbs
            .state
            .prepare("SELECT value_id, at, since FROM ahead")
            .map_err(e)?;
        let rows: Vec<(i64, i64, i64)> = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .map_err(e)?
            .flatten()
            .collect();
        drop(st);
        let mut gone = Vec::new();
        for (id, at, since) in rows {
            match m.value_keys.get(&id).and_then(|k| m.values.get(k)) {
                Some(v) if at > v.at || since > v.since => {
                    m.ahead.insert(id, (at.max(v.at), since.max(v.since)));
                }
                _ => gone.push(id),
            }
        }
        if !gone.is_empty() {
            dbs.state
                .execute(
                    "DELETE FROM ahead WHERE value_id IN (SELECT value FROM json_each(?1))",
                    [json!(gone).to_string()],
                )
                .map_err(e)?;
        }
    }
    m.adaptive = crate::adaptive::load(&dbs.home, &dbs.state, &m)?;
    m.hunt = crate::energy::hunt::load(&dbs.home)?;
    m.room_lighting = crate::room_lighting::load(&dbs.home, &dbs.state)?;
    m.power_down = crate::energy::power_down::load(&dbs.home)?;
    let tokens = {
        let mut st = dbs
            .home
            .prepare("SELECT id, person, kind, name, hash, rights, read_all, created, last_used, expires, home, pq FROM token")
            .map_err(e)?;
        st.query_map([], |r| {
            let rights: String = r.get(5)?;
            Ok(TokenRec {
                id: r.get(0)?,
                person: r.get(1)?,
                kind: r.get(2)?,
                name: r.get(3)?,
                hash: r.get(4)?,
                rights: serde_json::from_str(&rights).unwrap_or_default(),
                read_all: r.get::<_, i64>(6)? != 0,
                created: r.get(7)?,
                last_used: r.get(8)?,
                expires: r.get(9)?,
                home: r.get(10)?,
                pq: r.get::<_, Option<i64>>(11)?.map(|v| v != 0),
            })
        })
        .map_err(e)?
        .flatten()
        .collect()
    };
    let modules = {
        let mut st = dbs
            .home
            .prepare("SELECT id, enabled, program, memory_mib FROM module")
            .map_err(e)?;
        st.query_map([], |r| {
            Ok(crate::host::ModuleConf {
                id: r.get(0)?,
                enabled: r.get::<_, i64>(1)? != 0,
                program: r.get::<_, Option<String>>(2)?.map(PathBuf::from),
                memory_mib: r.get::<_, Option<i64>>(3)?.map(|x| x.max(1) as u64),
            })
        })
        .map_err(e)?
        .flatten()
        .collect()
    };
    let automation = {
        let mut st = dbs
            .home
            .prepare("SELECT home, type, id, document, changed, changed_by FROM automation")
            .map_err(e)?;
        st.query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
        })
        .map_err(e)?
        .flatten()
        .collect()
    };
    let week_ago = now_ms() - KEEP_NOTIFICATIONS_MS;
    let _ = dbs
        .home
        .execute("DELETE FROM notification WHERE at < ?1", params![week_ago]);
    let notifications = {
        let mut st = dbs
            .home
            .prepare("SELECT id, person, at, body, answered FROM notification ORDER BY at DESC LIMIT ?1")
            .map_err(e)?;
        let mut v: Vec<NotificationRec> = st
            .query_map(params![MAX_NOTIFICATIONS as i64], |r| {
                let body: String = r.get(3)?;
                Ok(NotificationRec {
                    id: r.get(0)?,
                    person: r.get(1)?,
                    at: r.get(2)?,
                    body: serde_json::from_str(&body).unwrap_or(Json::Null),
                    answered: r.get(4)?,
                })
            })
            .map_err(e)?
            .flatten()
            .collect();
        v.reverse();
        v
    };
    // Each home's energy switch, decided once after the upgrade that made it.
    m.energy = crate::energy::switch::load(dbs, &m)?;
    let safe_mode = meta.get("safe_mode").is_some_and(|v| v == "1");
    let presence = crate::presence::load(dbs)?;
    let automation_saved = crate::automation::read_saved(&dbs.state);
    let helpers = {
        let mut st = dbs
            .home
            .prepare("SELECT device, settings, state FROM helper")
            .map_err(e)?;
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .map_err(e)?
            .flatten()
            .collect()
    };
    Ok(Loaded {
        safe_mode,
        presence,
        automation_saved,
        helpers,
        model: m,
        tokens,
        modules,
        automation,
        notifications,
        looks: crate::looks::Looks::read(|key| meta.get(key).cloned()),
    })
}

impl Ops {
    /// The cause of a command for this part and capability that is in
    /// progress or ended in the last five seconds.
    pub fn recent_cause(&self, device: &str, part: &str, capability: &str) -> Option<Cause> {
        let now = now_ms();
        self.of_device(device)
            .filter(|o| {
                o.part.as_deref() == Some(part)
                    && o.capability.as_deref() == Some(capability)
                    && o.ended.is_none_or(|e| now - e < 5_000)
            })
            .max_by_key(|o| o.started)
            .map(|o| o.cause.clone())
    }

    /// Whether a command to this part, of any capability, is in progress
    /// or ended within `window` of `now`.
    pub fn recent_on_part(&self, device: &str, part: &str, now: i64, window: i64) -> bool {
        self.of_device(device).any(|o| {
            o.part.as_deref() == Some(part)
                && (now - o.started <= window || o.ended.is_none_or(|e| now - e <= window))
        })
    }
}

#[cfg(test)]
mod check_tests;

#[cfg(test)]
mod devices_tests;

#[cfg(test)]
mod held_tests;

#[cfg(test)]
mod last_tests;

#[cfg(test)]
mod saving_tests;
