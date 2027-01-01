//! The simulation: devices with their values and timers, commands and their
//! outcomes, events and faults on request, and what is kept on disk.
//!
//! One task owns everything. Timers are kept in one queue and the task
//! sleeps exactly until the next one is due; nothing polls.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use homesm_base::catalogue::{Catalogue, ValueType};
use homesm_base::tz::TimeZone;
use homesm_base::{Cause, CauseBy, Data};
use homesm_modkit::{Notifier, Reply, Request};
use homesm_protocol::{
    Availability, CommandParams, Device, Health, HealthState, OpState, Operation, OperationKind,
    OperationStartParams, Reading, RpcError, code,
};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::behave::{self, Rng};
use crate::clock;
use crate::commands;
use crate::home::{self, Answer, DeviceSpec, Generate, HomeFile, Place, ValueSpec};
use crate::living::{self, Every, Living, Role};
use crate::machines::{self, Effect, Machine, MediaCmd, Moving, Ramp, RampTime, Track, VacuumCmd};
use crate::plan::{self as days, Carrier, Ctx, Times};
use crate::setup::Flow;
use crate::types::{self, DeviceType, Special};

/// Devices at most: those listed in the file and the generated sensors.
pub const MAX_DEVICES: usize = home::MAX_LISTED + home::MAX_GENERATED as usize;
/// Commands and diagnostics in progress at most (the kit itself lets 64
/// commands through at a time).
pub(crate) const MAX_OPS: usize = 128;
/// How often changed state is written to disk.
const SAVE_EVERY: Duration = Duration::from_secs(300);
/// Timers handled in one go before requests get a turn.
const TIMERS_PER_TURN: usize = 1_000;
/// Readings a burst sends per step, and the pause between steps.
const BURST_STEP: u32 = 500;
const BURST_PAUSE: Duration = Duration::from_millis(10);
/// Readings sent at once to overflow the kit's queue (8,192 notes).
const GAP_FLOOD: usize = 8_400;
/// The longest a simulated device takes to answer, and the furthest
/// deadline kept for a command.
const MAX_DELAY_MS: u64 = 60_000;
const MAX_DEADLINE_MS: u64 = 3_600_000;
/// The longest burst.
pub const MAX_BURST: u32 = 100_000;

pub const HOME_FILE: &str = "home.yaml";
pub const STATE_FILE: &str = "state.json";
const STATE_FORMAT: u32 = 1;
/// How long a person's change stays where a household or a plan leads.
const HOLDS: Duration = Duration::from_secs(15 * 60);
/// Within how many seconds a household's power is told again when it stays
/// the same, each device by its own number.
const REPEATS_S: [f64; 2] = [30.0, 50.0];
/// How often the households are read, on whole tens of the clock's seconds.
const HOUSE_EVERY: i64 = 10_000;
/// How long a camera shows an occasion's picture that an event set.
const OCCASION: Duration = Duration::from_secs(5 * 60);
/// The sun's height, in degrees, below which a camera sees by its own light.
const DARK_BELOW: f64 = -3.0;
/// How long an entry waits at most until it looks at its plan again: its next
/// time may be further away, and the machine's clock may have been set since.
const LOOK_AGAIN: Duration = Duration::from_secs(10 * 60);
/// Metres from the middle of the home within which someone is at home.
const AT_HOME: f64 = 90.0;

/// How a value moves by itself.
#[derive(Debug, Clone)]
pub(crate) enum Behaviour {
    /// Changes only by commands, events and faults.
    Held,
    Step {
        values: Vec<Data>,
        every: Duration,
        next: usize,
    },
    Daily {
        min: f64,
        max: f64,
        peak: f64,
    },
    Walk {
        min: f64,
        max: f64,
        step: f64,
    },
    Motion {
        per_hour: f64,
        hold: [f64; 2],
    },
    Sun {
        max: f64,
    },
    Drain {
        per_day: f64,
    },
    Power {
        on_w: f64,
        standby_w: f64,
    },
    Energy,
    Low,
    Current,
    /// A room heated or cooled by its thermostat.
    Room {
        ambient: [f64; 2],
        rate: f64,
    },
    Action,
    Purify,
    Co2,
    Pm10,
    Quality,
    Charge,
    /// Worked out from the clock (`ahead.rs`).
    Ahead,
    /// What the household has (`living.rs`), counted from here.
    Fed {
        from: f64,
    },
    /// What the clock and the household's day say (`plan.rs`).
    Times {
        times: std::sync::Arc<Times>,
        /// What it is when nothing stands.
        base: Data,
    },
}

/// A device a household leads.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Led {
    pub role: Role,
    /// Until when it stays as a person left it, and since when it does.
    until: Option<Instant>,
    since: i64,
}

/// How a household is read: at a whole minute, between two, or right after
/// something changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Look {
    Minute(i64),
    Between,
    /// Every value, whatever its turn: the clock was set.
    All,
}

#[derive(Debug, Clone)]
pub(crate) struct SimValue {
    pub part: String,
    pub capability: &'static str,
    pub value: &'static str,
    pub kind: ValueType,
    pub decimals: Option<u32>,
    pub data: Data,
    /// The exact number behind `data`, for moving numbers.
    pub num: f64,
    pub behaviour: Behaviour,
    pub report: Option<Duration>,
    pub pinned_until: Option<Instant>,
    /// Until when what a person made of it stays over its plan.
    pub held_until: Option<Instant>,
    /// When a rule changed it, and the plan's next time then: until that it
    /// stays, however often the plan is looked at. By the clock.
    pub ruled: Option<(i64, Option<i64>)>,
    /// What it was before a command or an event changed it (`remember`).
    pub before: Option<Data>,
    pub last: Instant,
    pub persist: bool,
}

impl SimValue {
    pub(crate) fn set_num(&mut self, n: f64) {
        self.num = n;
        self.data = Data::Number(behave::round(n, self.decimals));
    }
    pub(crate) fn set(&mut self, d: Data) {
        if let Data::Number(n) = d {
            self.num = n;
        }
        self.data = d;
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SimDevice {
    pub id: String,
    pub spec: DeviceSpec,
    pub generated: bool,
    pub device: Device,
    pub values: Vec<SimValue>,
    pub online: bool,
    /// Back without a report: it answers no read until it reports by itself.
    pub quiet: bool,
    /// Why it does not come back by itself, when it does not.
    pub gone: Gone,
    clear_at: Option<Instant>,
    pub ramp: Option<Ramp>,
    pub machine: Machine,
    /// A presence radar's people.
    pub radar: Option<crate::radar::Radar>,
    /// The household it is in, by its place in the list, and its role there.
    home: Option<usize>,
    pub led: Option<Led>,
    /// Whether a sensor of people has someone near; none where no household
    /// says so.
    pub near: Option<bool>,
    /// The occasion a camera shows, and until when.
    occasion: Option<(String, Instant)>,
    /// Who has it with them, or what drives it.
    carrier: Option<Carrier>,
    /// Whether its household does not heat its rooms in this season, and
    /// whether its thermostat was switched off for that.
    pub rests: bool,
    pub rested: bool,
}

impl SimDevice {
    /// The value that detects motion: a sensor's presence, or a camera's motion.
    pub fn motion_idx(&self) -> Option<usize> {
        self.idx("occupancy", "occupied")
            .or_else(|| self.idx("camera", "motion"))
    }
    pub fn idx(&self, capability: &str, value: &str) -> Option<usize> {
        self.values
            .iter()
            .position(|v| v.capability == capability && v.value == value)
    }
    /// A value of a radar's part for one person: each such part has the same.
    pub fn target_idx(&self, part: &str, value: &str) -> Option<usize> {
        self.values
            .iter()
            .position(|v| v.part == part && v.capability == "target_position" && v.value == value)
    }
    pub fn label(&self) -> String {
        self.spec
            .label
            .clone()
            .unwrap_or_else(|| self.spec.ty.title().to_owned())
    }
    /// Whether it is on, or runs, as it says itself.
    fn runs(&self) -> bool {
        let is = |c: &str, v: &str, s: &str| {
            self.idx(c, v)
                .is_some_and(|i| self.values[i].data.as_str() == Some(s))
        };
        is("operational_state", "state", "running")
            || is("ev_charger", "state", "charging")
            || is("vehicle", "charging", "charging")
            || self
                .idx("onoff", "on")
                .is_some_and(|i| self.values[i].data == Data::Bool(true))
    }
    /// Someone's bag that is not at home: it has no distance.
    fn away(&self) -> bool {
        self.idx("presence", "present")
            .is_some_and(|i| self.values[i].data == Data::Bool(false))
    }
    fn button_parts(&self) -> Vec<String> {
        self.device
            .parts
            .iter()
            .filter(|p| p.capabilities.iter().any(|c| c.capability == "button"))
            .map(|p| p.part.clone())
            .collect()
    }
}

/// Why a device that cannot be reached does not come back by itself.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) enum Gone {
    /// It comes back when it is brought back, or reconnected.
    #[default]
    No,
    /// Out of reach: not even reconnecting brings it back, until it is
    /// brought back online.
    OutOfReach,
    /// Broken for good: a different device answers when it is reconnected,
    /// the one the fault brought for it while there is one.
    Broken { new: Option<String> },
}

/// How a device that is brought back online reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Report {
    /// Every value again, as a device that is back reports.
    All,
    /// Nothing, but it answers a read (`device.refresh`).
    Read,
    /// Nothing, and it answers no read until it reports by itself.
    None,
}

/// What a timer does when it is due. Devices are named by their key, which
/// is never reused, so a timer of a removed device does nothing.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Timer {
    Report {
        dev: u32,
        val: usize,
    },
    Step {
        dev: u32,
        val: usize,
    },
    Motion {
        dev: u32,
        again: bool,
    },
    Clear {
        dev: u32,
    },
    Tick {
        dev: u32,
        track: Track,
        round: u32,
    },
    Released {
        dev: u32,
        part: String,
    },
    Online {
        dev: u32,
    },
    Finish {
        op: String,
    },
    Deadline {
        op: String,
    },
    OpDone {
        op: String,
    },
    /// The next simulated device joins the pairing window.
    Join {
        op: String,
    },
    /// The pairing window closes.
    PairEnd {
        op: String,
    },
    /// A network being stopped or started is stopped, or runs.
    Network {
        op: String,
    },
    /// A firmware check's time is up.
    FirmwareChecked {
        op: String,
    },
    /// The next step of a firmware update.
    Firmware {
        op: String,
    },
    /// A moment of a reconnect conversation's wait.
    Reconnect {
        flow: String,
        round: u32,
        wake: crate::reconnect::Wake,
    },
    /// A presence radar moves its people on and reports where they are.
    Radar {
        dev: u32,
    },
    /// What a service says of the hours ahead moves on. This and the next
    /// ones follow the clock: `set` is how often it had been set when they
    /// were made, and those from before its last setting do nothing.
    Ahead {
        dev: u32,
        set: u32,
    },
    /// The households are read again.
    House {
        set: u32,
    },
    /// A value's plan says something new (`again`), or a person's change to
    /// it has stayed for its time.
    Times {
        dev: u32,
        val: usize,
        again: bool,
        set: u32,
    },
    /// Someone's place is told again.
    Where {
        dev: u32,
        set: u32,
    },
    Burst,
    Save,
    Exit {
        code: i32,
    },
}

/// The timer queue: at most a few timers per value and device, two per
/// operation in progress, and a handful for the module.
#[derive(Debug, Default)]
struct Timers {
    heap: BinaryHeap<Reverse<(Instant, u64, Timer)>>,
    seq: u64,
}

impl Timers {
    fn at(&mut self, at: Instant, timer: Timer) {
        self.seq += 1;
        self.heap.push(Reverse((at, self.seq, timer)));
    }
    fn next(&self) -> Option<Instant> {
        self.heap.peek().map(|Reverse((at, _, _))| *at)
    }
    fn pop_due(&mut self, now: Instant) -> Option<(Instant, Timer)> {
        match self.heap.peek() {
            Some(Reverse((at, _, _))) if *at <= now => self.heap.pop().map(|Reverse((at, _, t))| (at, t)),
            _ => None,
        }
    }
}

/// A change a command makes.
#[derive(Debug, Clone)]
pub(crate) enum Change {
    Set(usize, Data),
    Toggle(usize),
    /// A value moving to a target: a fading level, a covering, a valve.
    Ramp {
        val: usize,
        to: f64,
        time: RampTime,
        step_ms: u64,
        moving: Option<Moving>,
    },
    /// A covering stops where it is.
    Halt {
        val: usize,
    },
    Identify {
        ms: i64,
    },
    Arm(String),
    Disarm,
    Siren(Option<i64>),
    Lock(String),
    Vacuum(VacuumCmd),
    Media(MediaCmd),
    /// A text spoken as a clip of silence, served on this machine.
    Speak {
        text: String,
    },
    /// A camera's still picture, served on this machine.
    Snapshot,
    /// A web service's answer: its body, the command's result.
    Answer(String),
    /// A message shown; a simulated person presses its first button.
    Message {
        button: Option<String>,
        reference: String,
    },
}

#[derive(Debug)]
struct Pending {
    dev: u32,
    cause: Cause,
    changes: Vec<Change>,
    answer: Answer,
    offline: bool,
    timed_out: bool,
}

#[derive(Debug)]
struct Burst {
    left: u32,
    dev: Option<u32>,
    cursor: usize,
    op: Option<String>,
}

#[derive(Debug, Clone, Copy)]
struct Slow {
    ms: u64,
    left: u32,
}

/// An event or fault, from a diagnostics operation or a set-up flow.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Action {
    Offline {
        dev: Option<String>,
        seconds: Option<f64>,
        /// Out of reach: it does not come back when it is reconnected.
        stay: bool,
    },
    Online {
        dev: Option<String>,
        report: Report,
    },
    Burst {
        count: u32,
        dev: Option<String>,
    },
    Gap,
    Slow {
        ms: u64,
        count: u32,
    },
    Crash {
        code: i32,
    },
    Press {
        dev: String,
        part: Option<String>,
        event: String,
        count: u32,
    },
    Motion {
        dev: String,
    },
    Trigger {
        dev: String,
    },
    /// A camera shows one of its occasions' pictures for a while.
    Occasion {
        dev: String,
        name: String,
    },
    Set {
        dev: String,
        capability: String,
        value: String,
        data: Data,
        hold_s: Option<f64>,
    },
    /// The device breaks (it stops answering), and a new one of its type,
    /// or of `ty`, joins at once to replace it with.
    Replacement {
        dev: String,
        ty: Option<DeviceType>,
    },
    /// The device's firmware is too old for the simulation (`too_old`), as
    /// after a person put an older one on it, or new enough again.
    FirmwareTooOld {
        dev: String,
        too_old: bool,
    },
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StateFile {
    format: u32,
    #[serde(default)]
    devices: BTreeMap<String, BTreeMap<String, Data>>,
}

pub(crate) struct Sim {
    pub notifier: Notifier,
    pub dir: PathBuf,
    pub home: HomeFile,
    /// Why the home file could not be read; while it is set the file is
    /// left alone and nothing that changes it is offered.
    pub broken: Option<String>,
    place: Place,
    /// The home's time zone.
    zone: TimeZone,
    /// The households of the file. Taken out while they are read.
    living: Option<Living>,
    /// A person changed a device a household leads: it is read at once.
    changed_led: bool,
    /// How often the clock was set, and to what last, while it is.
    clock_set: u32,
    clock_at: Option<i64>,
    seed: u64,
    rng: Rng,
    /// At most [`MAX_DEVICES`].
    pub devices: BTreeMap<u32, SimDevice>,
    pub by_id: HashMap<String, u32>,
    next_key: u32,
    timers: Timers,
    /// Commands waiting for their outcome, and finished diagnostics waiting
    /// to be reported: together at most [`MAX_OPS`].
    ops: HashMap<String, Pending>,
    done: HashMap<String, (OpState, String)>,
    /// Open set-up conversations, at most [`crate::setup::MAX_FLOWS`].
    pub flows: HashMap<String, Flow>,
    slow: Option<Slow>,
    burst: Option<Burst>,
    dirty: bool,
    /// The open pairing window of the simulated Zigbee network.
    pub(crate) pairing: Option<crate::networks::Pairing>,
    /// The clips its voices spoke, served on this machine.
    clips: crate::speech::Clips,
    /// The still pictures its cameras took, served on this machine.
    stills: crate::stills::Stills,
    /// Pairing windows whose next device is due to join.
    joins: Vec<String>,
    /// Networks being stopped or started, one change per network at most.
    pub(crate) net_changes: Vec<crate::networks::NetChange>,
    /// Firmware checks in progress, with the devices asked for, and
    /// updates in progress: together at most [`MAX_OPS`].
    pub(crate) fw_checks: HashMap<String, Vec<u32>>,
    pub(crate) fw_runs: HashMap<String, crate::firmware::Run>,
    /// Reconnect conversations whose moment has come.
    pub(crate) reconnecting: Vec<(String, u32, crate::reconnect::Wake)>,
}

fn value_key(capability: &str, value: &str) -> String {
    format!("{capability}.{value}")
}

fn fits(kind: ValueType, d: &Data) -> bool {
    match kind {
        ValueType::Boolean => matches!(d, Data::Bool(_)),
        ValueType::Integer | ValueType::Number => matches!(d, Data::Number(n) if n.is_finite()),
        ValueType::Enum
        | ValueType::Text
        | ValueType::Instant
        | ValueType::Duration
        | ValueType::TimeOfDay => {
            matches!(d, Data::Text(_))
        }
        ValueType::Color => matches!(d, Data::Color(c) if c.is_valid()),
    }
}

impl Sim {
    /// Reads the data folder. A home file that cannot be read leaves the
    /// module running without devices, its health saying why.
    pub fn new(dir: &Path, notifier: Notifier) -> Sim {
        let (home, broken) = match home::load(&dir.join(HOME_FILE)) {
            Ok(Some(h)) => (h, None),
            Ok(None) => (HomeFile::default(), None),
            Err(e) => (
                HomeFile::default(),
                Some(format!("{HOME_FILE} cannot be read: {e}")),
            ),
        };
        let seed = home.seed.unwrap_or_else(Rng::seed);
        Sim {
            notifier,
            dir: dir.to_owned(),
            place: home.place.unwrap_or_default(),
            zone: home
                .time_zone
                .as_deref()
                .and_then(TimeZone::named)
                .unwrap_or_else(TimeZone::utc),
            living: None,
            changed_led: false,
            clock_set: 0,
            clock_at: None,
            home,
            broken,
            seed,
            rng: Rng::new(seed),
            devices: BTreeMap::new(),
            by_id: HashMap::new(),
            next_key: 1,
            timers: Timers::default(),
            ops: HashMap::new(),
            done: HashMap::new(),
            flows: HashMap::new(),
            slow: None,
            burst: None,
            dirty: false,
            pairing: None,
            clips: crate::speech::Clips::default(),
            stills: crate::stills::Stills::default(),
            joins: Vec::new(),
            net_changes: Vec::new(),
            fw_checks: HashMap::new(),
            fw_runs: HashMap::new(),
            reconnecting: Vec::new(),
        }
    }

    /// A timer of a firmware check (`check`) or update.
    pub(crate) fn firmware_timer(&mut self, at: Instant, op: String, check: bool) {
        let timer = if check {
            Timer::FirmwareChecked { op }
        } else {
            Timer::Firmware { op }
        };
        self.timers.at(at, timer);
    }

    pub(crate) fn health(&self) -> Health {
        match &self.broken {
            Some(why) => Health::new(HealthState::Degraded).detail(why.clone()),
            None => Health::ok().networks(self.networks()),
        }
    }

    /// Timers of a pairing window: the first device joins at `first`, the
    /// window closes at `end`.
    pub(crate) fn pair_timers(&mut self, op: &str, first: Instant, end: Instant) {
        self.join_later(op, first);
        self.timers.at(end, Timer::PairEnd { op: op.to_owned() });
    }

    pub(crate) fn join_later(&mut self, op: &str, at: Instant) {
        self.timers.at(at, Timer::Join { op: op.to_owned() });
    }

    /// The end of a network's stopping or starting, at `at`.
    pub(crate) fn network_at(&mut self, at: Instant, op: &str) {
        self.timers.at(at, Timer::Network { op: op.to_owned() });
    }

    /// Reports the operation `op` done with `text` just after it is accepted.
    pub(crate) fn done_soon(&mut self, op: &str, text: &str) -> Result<(), RpcError> {
        if self.ops.len() + self.done.len() >= MAX_OPS {
            return Err(RpcError::new(code::LIMIT, "too many operations in progress"));
        }
        self.done.insert(op.to_owned(), (OpState::Done, text.to_owned()));
        self.timers.at(
            Instant::now() + Duration::from_millis(50),
            Timer::OpDone { op: op.to_owned() },
        );
        Ok(())
    }

    /// The device leaves its network: it is offline, and says when it left.
    pub(crate) fn leave(&mut self, key: u32) {
        let Some(dev) = self.devices.get_mut(&key) else {
            return;
        };
        dev.online = false;
        dev.device.availability = Availability::Offline;
        dev.device.left_at = Some(clock::now_ms());
        self.notifier.device(dev.device.clone());
        // Its readings cannot be had now, as when a device goes offline.
        for v in &dev.values {
            self.notifier.reading(
                Reading::new(dev.id.clone(), v.part.clone(), v.capability, v.value, Data::Null)
                    .quality(homesm_base::Quality::Unavailable),
            );
        }
        tracing::info!("{} left its network", dev.id);
    }

    /// The device's firmware is too old for the simulation, or new enough
    /// again: reported with `firmware_required` and its readings
    /// unavailable, not used and its commands refused with 1006; once new
    /// enough, reported without it and read again. Answers whether it
    /// changed.
    pub(crate) fn set_too_old(&mut self, key: u32, too_old: bool) -> bool {
        let Some(dev) = self.devices.get_mut(&key) else {
            return false;
        };
        if dev.device.firmware_required.is_some() == too_old {
            return false;
        }
        dev.device.firmware_required = too_old.then(|| Box::new(crate::networks::too_old_firmware()));
        self.notifier.device(dev.device.clone());
        for (i, v) in dev.values.iter().enumerate() {
            if too_old {
                self.notifier.reading(
                    Reading::new(dev.id.clone(), v.part.clone(), v.capability, v.value, Data::Null)
                        .quality(homesm_base::Quality::Unavailable),
                );
            } else if dev.online {
                send(&self.notifier, dev, i, None);
            }
        }
        tracing::info!(
            "{}'s firmware is {}",
            dev.id,
            if too_old { "too old" } else { "new enough" }
        );
        true
    }

    /// The device joins its network again `after` from now, having left it
    /// now unless it had already; it says when it joined again.
    pub(crate) fn rejoin(&mut self, key: u32, after: Duration) {
        let left = self.devices.get(&key).is_some_and(|d| d.device.left_at.is_some());
        if !left {
            self.leave(key);
        }
        self.timers.at(Instant::now() + after, Timer::Online { dev: key });
    }

    /// Builds every device of the file, reports them and starts their
    /// timers.
    pub async fn start(&mut self) {
        if self.broken.is_none()
            && let Err(e) = self.settle_in()
        {
            self.broken = Some(format!("{HOME_FILE}: {e}"));
        }
        if self.broken.is_none() {
            let assigned = self.assign_ids();
            let saved = self.load_state();
            let specs: Vec<(DeviceSpec, bool)> = self
                .home
                .devices
                .iter()
                .cloned()
                .map(|s| (s, false))
                .chain(
                    generated(self.home.generate.as_ref())
                        .into_iter()
                        .map(|s| (s, true)),
                )
                .collect();
            let mut built = Vec::new();
            for (spec, generated) in specs {
                match self.build(&spec, generated, saved.get(&spec.id)) {
                    Ok(dev) => built.push(dev),
                    Err(e) => {
                        self.broken = Some(format!("{HOME_FILE}: {}: {e}", spec.id));
                        built.clear();
                        break;
                    }
                }
            }
            for dev in built {
                self.add(dev).await;
            }
            if assigned && self.broken.is_none() {
                self.save_home();
            }
        }
        if let Some(why) = &self.broken {
            tracing::warn!("{why}");
        }
        tracing::info!("{} simulated devices", self.devices.len());
        self.notifier.health(self.health());
        self.timers.at(Instant::now() + SAVE_EVERY, Timer::Save);
        if self.living.is_some() {
            self.house_later();
        }
    }

    /// Makes the households of the file, once: their first instant is kept
    /// in it.
    fn settle_in(&mut self) -> Result<(), String> {
        let Some(house) = &mut self.home.house else {
            return Ok(());
        };
        let made = house.made.as_deref().and_then(homesm_base::time::parse_rfc3339);
        let first = made.is_none();
        let made = made.unwrap_or_else(clock::now_ms);
        house.made = Some(homesm_base::time::format_rfc3339(made));
        let living = Living::new(house, made)?;
        if self.home.time_zone.is_none()
            && let Some(h) = living.homes.first()
        {
            self.zone = h.house.params().zone.clone();
        }
        self.living = Some(living);
        if first {
            self.save_home();
        }
        Ok(())
    }

    /// Reads the households again at the clock's next whole ten seconds.
    fn house_later(&mut self) {
        let now = clock::now_ms();
        let wait = HOUSE_EVERY - now.rem_euclid(HOUSE_EVERY);
        self.timers.at(
            Instant::now() + Duration::from_millis(wait.unsigned_abs()),
            Timer::House { set: self.clock_set },
        );
    }

    /// Reads every household at this instant and brings what its devices
    /// show up to date.
    fn read_houses(&mut self, look: Look) {
        // Taken out, for the devices are changed while it is read.
        let Some(living) = self.living.take() else {
            return;
        };
        let (t, now) = (clock::now_ms(), Instant::now());
        for (h, home) in living.homes.iter().enumerate() {
            let sight = home.sight(t);
            let mut swing = 0.0;
            let mut charger = None;
            // The car after what charges it, and what everything adds up on last.
            for round in 0..3 {
                for dev in self.devices.values_mut().filter(|d| d.home == Some(h)) {
                    if round == 0
                        && !matches!(look, Look::Between)
                        && let Some(s) = senses(dev)
                    {
                        dev.near = Some(days::someone(&home.house, s, t));
                    }
                    let Some(led) = dev.led else { continue };
                    let due = match led.role {
                        Role::Grid | Role::Home => 2,
                        Role::Car => 1,
                        _ => 0,
                    };
                    if due != round {
                        continue;
                    }
                    let ran = dev.runs();
                    let left = left(dev, led, t, now);
                    let limit = dev
                        .idx("ev_charger", "current_limit")
                        .map_or(16.0, |i| dev.values[i].num);
                    let (feeds, more) = home.feeds(&sight, led.role, left, limit, swing, charger);
                    let more = match led.role.on_top() {
                        Some(w) if dev.runs() => dev.spec.power_w.unwrap_or(w),
                        _ => more,
                    };
                    let changed = shown(dev, feeds, left.is_some(), look, now);
                    if left.is_none() {
                        dev.led = Some(Led { until: None, ..led });
                    }
                    if dev.online {
                        swing += more;
                        if led.role == Role::Charger {
                            charger = dev.idx("ev_charger", "power").map(|i| dev.values[i].num);
                        }
                    }
                    // Who set the clock tells what differs.
                    if !dev.online || dev.device.firmware_required.is_some() || matches!(look, Look::All) {
                        continue;
                    }
                    for i in changed {
                        tell(&self.notifier, dev, i);
                    }
                    // It ended by itself: whoever stops it has it stopped before.
                    if ran && !dev.runs() && dev.idx("operational_state", "state").is_some() {
                        happened(
                            &self.notifier,
                            &dev.id,
                            "main",
                            "operational_state",
                            "finished",
                            None,
                        );
                    }
                }
            }
        }
        self.living = Some(living);
    }

    /// What a value's plan says now.
    fn says(&self, dev: &SimDevice, times: &Times) -> days::Says {
        let house = dev
            .home
            .and_then(|h| self.living.as_ref()?.homes.get(h))
            .map(|h| &h.house);
        times.says(&self.ctx(house), clock::now_ms())
    }

    fn ctx<'a>(&'a self, house: Option<&'a homesm_house::House>) -> Ctx<'a> {
        Ctx {
            seed: self.seed,
            zone: &self.zone,
            place: house.map_or(self.place, |h| Place {
                latitude: h.params().latitude,
                longitude: h.params().longitude,
            }),
            house,
        }
    }

    /// A value's plan says something new, or is asked again after a
    /// person's change.
    fn on_times(&mut self, key: u32, val: usize, again: bool, now: Instant) {
        let Some(dev) = self.devices.get(&key) else {
            return;
        };
        let Some(Behaviour::Times { times, base }) = dev.values.get(val).map(|v| v.behaviour.clone()) else {
            return;
        };
        let says = self.says(dev, &times);
        let now_ms = clock::now_ms();
        if again {
            let wait = says.next.map_or(LOOK_AGAIN, |n| {
                Duration::from_millis((n - now_ms).max(1).unsigned_abs())
            });
            self.timers.at(
                now + wait.min(LOOK_AGAIN),
                Timer::Times {
                    dev: key,
                    val,
                    again: true,
                    set: self.clock_set,
                },
            );
        }
        let Some(dev) = self.devices.get_mut(&key) else {
            return;
        };
        let v = &mut dev.values[val];
        // What a person made of it stays for its time, whatever comes.
        if v.held_until.is_some_and(|h| h > now) || v.pinned_until.is_some_and(|p| p > now) {
            return;
        }
        v.held_until = None;
        // What a rule made of it stays until the plan says something new.
        if let Some((from, next)) = v.ruled
            && now_ms >= from
            && next.is_none_or(|n| now_ms < n)
        {
            return;
        }
        v.ruled = None;
        let to = says.to.unwrap_or(base);
        let mut changes = Vec::new();
        if (v.capability, v.value) == ("vacuum", "state") && to.as_str() == Some("cleaning") {
            // It goes out once: a round that is over is not begun again.
            let left = machines::round_s(dev) - (now_ms - says.since) as f64 / 1000.0;
            if left > 60.0 && dev.values[val].data.as_str() == Some("docked") {
                changes.push(Change::Vacuum(VacuumCmd::For(left as u64)));
            }
        } else if v.data != to {
            changes = machines::planned(dev, val, &to);
        }
        if changes.is_empty() {
            return;
        }
        let (changed, _, _) = apply(dev, key, &changes, now, None, &mut self.timers, &mut self.rng);
        self.dirty = true;
        if dev.online && dev.device.firmware_required.is_none() {
            for i in changed {
                tell(&self.notifier, dev, i);
            }
        }
    }

    /// Tells where someone, or the car, is now, and when to tell it again.
    fn on_where(&mut self, key: u32, now: Instant) {
        let Some(carrier) = self.devices.get(&key).and_then(|d| d.carrier) else {
            return;
        };
        let now_ms = clock::now_ms();
        let Some((at, home)) = self
            .living
            .as_ref()
            .and_then(|l| l.of_carrier(carrier))
            .map(|h| (days::whereabouts(h, carrier, now_ms), days::home_of(h)))
        else {
            return;
        };
        self.timers.at(
            now + Duration::from_millis((at.next - now_ms).max(1_000).unsigned_abs()),
            Timer::Where {
                dev: key,
                set: self.clock_set,
            },
        );
        let Some(dev) = self.devices.get_mut(&key) else {
            return;
        };
        let changed = place_at(dev, &at, home);
        if dev.online && dev.device.firmware_required.is_none() {
            for i in changed {
                tell(&self.notifier, dev, i);
            }
        }
    }

    /// Gives an id to every listed device that has none. Returns whether
    /// any was given.
    fn assign_ids(&mut self) -> bool {
        let mut taken: HashSet<String> = self.home.devices.iter().map(|d| d.id.clone()).collect();
        let mut any = false;
        for d in self.home.devices.iter_mut().filter(|d| d.id.is_empty()) {
            d.id = unique_id(d.label.as_deref().unwrap_or(d.ty.id()), &taken);
            taken.insert(d.id.clone());
            any = true;
        }
        any
    }

    pub fn taken_ids(&self) -> HashSet<String> {
        self.by_id.keys().cloned().collect()
    }

    fn load_state(&self) -> BTreeMap<String, BTreeMap<String, Data>> {
        let path = self.dir.join(STATE_FILE);
        let Ok(text) = std::fs::read_to_string(&path) else {
            return BTreeMap::new();
        };
        match serde_json::from_str::<StateFile>(&text) {
            Ok(s) if s.format == STATE_FORMAT => s.devices,
            Ok(s) => {
                tracing::warn!("{STATE_FILE} has format {}; starting from the defaults", s.format);
                BTreeMap::new()
            }
            Err(e) => {
                tracing::warn!("{STATE_FILE} cannot be read ({e}); starting from the defaults");
                BTreeMap::new()
            }
        }
    }

    /// Writes the values that last across restarts (lamp states, energy
    /// totals, batteries).
    pub fn save_state(&mut self) {
        let mut file = StateFile {
            format: STATE_FORMAT,
            devices: BTreeMap::new(),
        };
        for dev in self.devices.values() {
            let mut values = BTreeMap::new();
            for v in dev.values.iter().filter(|v| v.persist && !v.data.is_null()) {
                values.insert(value_key(v.capability, v.value), v.data.clone());
            }
            if !values.is_empty() {
                file.devices.insert(dev.id.clone(), values);
            }
        }
        let result = serde_json::to_vec(&file)
            .map_err(std::io::Error::other)
            .and_then(|b| home::write_whole(&self.dir.join(STATE_FILE), &b));
        match result {
            Ok(()) => self.dirty = false,
            Err(e) => tracing::warn!("writing {STATE_FILE} failed: {e}"),
        }
    }

    /// Writes the home file. Never while it is broken: the person's file is
    /// left as it is.
    pub fn save_home(&mut self) -> bool {
        if self.broken.is_some() {
            return false;
        }
        self.home.format = home::FORMAT;
        match home::save(&self.dir.join(HOME_FILE), &self.home) {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!("writing {HOME_FILE} failed: {e}");
                false
            }
        }
    }

    /// A device from its description in the file.
    pub fn build(
        &mut self,
        spec: &DeviceSpec,
        generated: bool,
        saved: Option<&BTreeMap<String, Data>>,
    ) -> Result<SimDevice, String> {
        let cat = Catalogue::get();
        let now = Instant::now();
        let now_ms = clock::now_ms();
        let home = self.living.as_ref().and_then(|l| l.home_of(&spec.id));
        let spec = &DeviceSpec {
            led: home.is_some(),
            ..spec.clone()
        };
        // What its household has it show.
        let role = self.living.as_ref().and_then(|l| l.role(spec));
        let feeds = match (role, home.and_then(|h| self.living.as_ref()?.homes.get(h))) {
            (Some(r), Some(h)) => h.feeds(&h.sight(now_ms), r, None, 16.0, 0.0, None).0,
            _ => Vec::new(),
        };
        let slots = types::slots(spec, &spec.id);
        for key in spec.values.keys() {
            if !slots.iter().any(|s| &value_key(s.capability, s.value) == key) {
                return Err(format!("a {} has no value {key}", spec.ty.id()));
            }
        }
        let mut values = Vec::new();
        for slot in slots {
            let key = value_key(slot.capability, slot.value);
            let def = cat
                .capability(slot.capability)
                .and_then(|c| c.value(slot.value))
                .ok_or_else(|| format!("{key} is not in the catalogue"))?;
            let user = spec.values.get(&key);
            let own = user.is_some_and(|u| u.behaviours() > 0);
            let src: &ValueSpec = match user {
                Some(u) if own => u,
                _ => &slot.default,
            };
            for d in [&src.constant, &user.and_then(|u| u.start.clone())]
                .into_iter()
                .flatten()
            {
                if !fits(def.kind, d) {
                    return Err(format!("{key}: {d:?} is not a {:?}", def.kind));
                }
            }
            let numeric = def.kind.is_numeric();
            // What the file says of a value goes before the household.
            let fed = feeds.iter().find(|f| {
                !own && slot.part == "main" && f.capability == slot.capability && f.value == slot.value
            });
            let times = if src.times.is_empty() {
                None
            } else {
                let times = Times::parse(&src.times).map_err(|e| format!("{key}: {e}"))?;
                if let Some(d) = times.values().find(|d| !fits(def.kind, d)) {
                    return Err(format!("{key}: {d:?} is not a {:?}", def.kind));
                }
                let house = home
                    .and_then(|h| self.living.as_ref()?.homes.get(h))
                    .map(|h| &h.house);
                let says = times.says(&self.ctx(house), now_ms);
                Some((std::sync::Arc::new(times), says))
            };
            let behaviour = if let Some(f) = fed {
                let stood = user
                    .and_then(|u| u.start.as_ref())
                    .or(slot.default.start.as_ref())
                    .and_then(Data::as_f64);
                Behaviour::Fed {
                    from: match f.every {
                        Every::Total => stood.unwrap_or(0.0),
                        _ => 0.0,
                    },
                }
            } else if let Some((times, _)) = &times {
                Behaviour::Times {
                    times: times.clone(),
                    base: user
                        .and_then(|u| u.start.clone())
                        .or_else(|| slot.default.start.clone())
                        .unwrap_or(Data::Null),
                }
            } else if src.constant.is_some() {
                Behaviour::Held
            } else if let Some(s) = &src.step {
                if let Some(d) = s.values.iter().find(|d| !fits(def.kind, d)) {
                    return Err(format!("{key}: step value {d:?} is not a {:?}", def.kind));
                }
                Behaviour::Step {
                    values: s.values.clone(),
                    every: behave::secs(s.every_s.max(0.1)),
                    next: 1 % s.values.len().max(1),
                }
            } else if let Some(d) = &src.daily {
                Behaviour::Daily {
                    min: d.min,
                    max: d.max,
                    peak: d.peak_hour.unwrap_or(15.0),
                }
            } else if let Some(w) = &src.walk {
                Behaviour::Walk {
                    min: w.min,
                    max: w.max,
                    step: w.step,
                }
            } else if let Some(m) = &src.motion {
                if def.kind != ValueType::Boolean {
                    return Err(format!("{key}: motion is for a true-or-false value"));
                }
                Behaviour::Motion {
                    per_hour: m.per_hour,
                    hold: m.hold_s.unwrap_or([60.0, 120.0]),
                }
            } else if let Some(s) = &src.sun {
                Behaviour::Sun { max: s.max }
            } else if let Some(d) = &src.drain {
                Behaviour::Drain { per_day: d.per_day }
            } else {
                match slot.special {
                    Special::Power => Behaviour::Power {
                        on_w: spec.power_w.unwrap_or(60.0),
                        standby_w: spec.standby_w.unwrap_or(0.3),
                    },
                    Special::Energy => Behaviour::Energy,
                    Special::Low => Behaviour::Low,
                    Special::Current => Behaviour::Current,
                    Special::Room => {
                        let c = spec.ty.climate();
                        Behaviour::Room {
                            ambient: c.map(|c| c.ambient).unwrap_or([18.0, 21.0]),
                            rate: c.map(|c| c.rate).unwrap_or(2.0),
                        }
                    }
                    Special::Action => Behaviour::Action,
                    Special::Purify => Behaviour::Purify,
                    Special::Co2 => Behaviour::Co2,
                    Special::Pm10 => Behaviour::Pm10,
                    Special::Quality => Behaviour::Quality,
                    Special::Charge => Behaviour::Charge,
                    Special::Ahead => Behaviour::Ahead,
                    Special::None => Behaviour::Held,
                }
            };
            let moving_number = matches!(
                behaviour,
                Behaviour::Daily { .. }
                    | Behaviour::Walk { .. }
                    | Behaviour::Sun { .. }
                    | Behaviour::Drain { .. }
                    | Behaviour::Power { .. }
                    | Behaviour::Energy
                    | Behaviour::Current
                    | Behaviour::Room { .. }
                    | Behaviour::Purify
                    | Behaviour::Co2
                    | Behaviour::Pm10
                    | Behaviour::Charge
            ) || numeric && matches!(behaviour, Behaviour::Fed { .. });
            if moving_number && !numeric {
                return Err(format!("{key}: this behaviour is for a number"));
            }
            // A position is never kept, here as in the core.
            let live = homesm_base::catalogue::is_live(slot.capability, slot.value);
            if live && user.is_some() && slot.capability == "target_position" {
                return Err(format!("{key}: the people a radar follows walk by themselves"));
            }
            let persist = !live
                && (matches!(
                    behaviour,
                    Behaviour::Energy | Behaviour::Drain { .. } | Behaviour::Room { .. } | Behaviour::Charge
                ) || (matches!(behaviour, Behaviour::Held) && src.constant.is_none()));
            let start = user
                .and_then(|u| u.start.clone())
                .or_else(|| src.constant.clone())
                .or_else(|| slot.default.start.clone());
            let start = match (&behaviour, start) {
                (Behaviour::Fed { from }, _) => match fed.map(|f| f.data.clone()) {
                    Some(Data::Number(n)) => Data::Number(from + n),
                    d => d.unwrap_or(Data::Null),
                },
                // A robot that is out comes out of its dock once it is there.
                (Behaviour::Times { base, .. }, _) if slot.capability == "vacuum" => base.clone(),
                (Behaviour::Times { base, .. }, _) => times
                    .as_ref()
                    .and_then(|(_, s)| s.to.clone())
                    .unwrap_or_else(|| base.clone()),
                (_, Some(d)) => d,
                (Behaviour::Step { values, .. }, None) => values.first().cloned().unwrap_or(Data::Null),
                (Behaviour::Daily { min, max, peak }, None) => {
                    Data::Number(behave::daily(*min, *max, *peak, now_ms, self.place.longitude))
                }
                (Behaviour::Walk { min, max, .. }, None) => Data::Number((min + max) / 2.0),
                (Behaviour::Sun { max }, None) => {
                    Data::Number(sky(&self.place, self.living.as_ref(), home).lux(*max, now_ms))
                }
                (Behaviour::Drain { .. }, None) => Data::Number(100.0),
                (Behaviour::Motion { .. } | Behaviour::Low, None) => Data::Bool(false),
                (
                    Behaviour::Power { .. }
                    | Behaviour::Energy
                    | Behaviour::Current
                    | Behaviour::Room { .. }
                    | Behaviour::Purify
                    | Behaviour::Co2
                    | Behaviour::Pm10
                    | Behaviour::Charge,
                    None,
                ) => Data::Number(0.0),
                (Behaviour::Action, None) => Data::Text("idle".into()),
                (Behaviour::Quality, None) => Data::Text("good".into()),
                (Behaviour::Held | Behaviour::Ahead, None) => Data::Null,
            };
            let start = match saved.and_then(|s| s.get(&key)) {
                Some(d) if persist && fits(def.kind, d) => d.clone(),
                _ => start,
            };
            let report = user
                .and_then(|u| u.report_s)
                .or(slot.default.report_s)
                .filter(|s| *s > 0.0 && fed.is_none())
                .map(|s| behave::secs(s.max(0.1)));
            let report = if home.is_some() && repeats(slot.capability, slot.value) {
                let [least, most] = REPEATS_S;
                let own = behave::secs(least + (most - least) * types::spread(&spec.id));
                Some(report.map_or(own, |r| r.min(own)))
            } else {
                report
            };
            let mut v = SimValue {
                part: slot.part.clone(),
                capability: slot.capability,
                value: slot.value,
                kind: def.kind,
                decimals: def.decimals,
                data: Data::Null,
                num: 0.0,
                behaviour,
                report,
                pinned_until: None,
                held_until: None,
                ruled: None,
                before: None,
                last: now,
                persist,
            };
            match start {
                Data::Number(n) if moving_number => v.set_num(n),
                d => v.set(d),
            }
            values.push(v);
        }
        // A device that can be updated reports the firmware it runs.
        let (versions, firmware) = match &spec.firmware {
            Some(f) => {
                let (v, fw) = crate::firmware::reported(&f.version);
                (v, Some(fw))
            }
            None => (types::versions(), None),
        };
        let mut dev = SimDevice {
            id: spec.id.clone(),
            spec: spec.clone(),
            generated,
            device: Device::new(
                spec.id.clone(),
                types::identifiers(spec, &spec.id),
                Availability::Online,
                types::parts(spec),
            )
            .maker("homesm")
            .model(spec.ty.model())
            .model_id(format!("sim.{}", spec.ty.id()))
            .versions(versions)
            .firmware(firmware)
            .kind(spec.ty.kind())
            .suggested_room(spec.room.clone())
            .suggested_name(types::own_name(spec))
            .network(spec.network.clone().filter(|n| n != crate::networks::SERVICE))
            .service(spec.network.as_deref() == Some(crate::networks::SERVICE)),
            values,
            online: true,
            quiet: false,
            gone: Gone::No,
            clear_at: None,
            ramp: None,
            machine: Machine::default(),
            radar: None,
            home,
            led: role.map(|role| Led {
                role,
                until: None,
                since: now_ms,
            }),
            near: None,
            occasion: None,
            carrier: match (&spec.who, home) {
                (Some(w), Some(_)) => Carrier::named(w),
                (None, Some(_)) if spec.ty == DeviceType::Car => Some(Carrier::Car),
                _ => None,
            },
            rests: false,
            rested: false,
        };
        let house = home
            .and_then(|h| self.living.as_ref()?.homes.get(h))
            .map(|h| &h.house);
        if let (Some(h), Some(s)) = (house, senses(&dev)) {
            dev.near = Some(days::someone(h, s, now_ms));
        }
        if let Some(c) = dev.carrier
            && let Some(h) = self.living.as_ref().and_then(|l| l.of_carrier(c))
        {
            place_at(&mut dev, &days::whereabouts(h, c, now_ms), days::home_of(h));
        }
        // A device on a stopped network is offline until the network starts.
        if self.network_down(&dev) {
            dev.online = false;
            dev.device.availability = Availability::Offline;
        }
        machines::settle(&mut dev);
        machines::begin(&mut dev);
        look_ahead(&mut dev, self.seed, now_ms, house);
        follow(&mut dev, now, &mut self.rng);
        Ok(dev)
    }

    /// Announces a device with its readings and starts its timers.
    pub async fn add(&mut self, mut dev: SimDevice) {
        let key = self.next_key;
        self.next_key += 1;
        let now = Instant::now();
        for (i, v) in dev.values.iter().enumerate() {
            if let Some(every) = v.report {
                let first = every.mul_f64(self.rng.range(0.05, 1.0));
                self.timers.at(now + first, Timer::Report { dev: key, val: i });
            }
            match &v.behaviour {
                Behaviour::Step { every, values, .. } if values.len() > 1 => {
                    self.timers.at(now + *every, Timer::Step { dev: key, val: i });
                }
                Behaviour::Motion { per_hour, .. } => {
                    if let Some(w) = self.rng.wait(*per_hour) {
                        self.timers.at(
                            now + w,
                            Timer::Motion {
                                dev: key,
                                again: true,
                            },
                        );
                    }
                }
                _ => {}
            }
        }
        if dev.spec.ty == DeviceType::PresenceRadar {
            let radar = crate::radar::Radar::new(now, &mut self.rng);
            self.timers.at(radar.next(), Timer::Radar { dev: key });
            dev.radar = Some(radar);
        }
        if machines::plays_tracks(&dev) {
            let round = dev.machine.next(Track::Media);
            self.timers.at(
                now + machines::TRACK_TIME,
                Timer::Tick {
                    dev: key,
                    track: Track::Media,
                    round,
                },
            );
        }
        self.follow_clock(key, &dev, now);
        // Many devices at once wait for room in the kit's queue rather than
        // lose notes.
        self.notifier.room().await;
        self.notifier.device(dev.device.clone());
        for i in 0..dev.values.len() {
            self.notifier.room().await;
            if dev.online {
                send(&self.notifier, &dev, i, None);
            } else if let Some(v) = dev.values.get(i) {
                // Its values cannot be had while it is offline.
                self.notifier.reading(
                    Reading::new(dev.id.clone(), v.part.clone(), v.capability, v.value, Data::Null)
                        .quality(homesm_base::Quality::Unavailable),
                );
            }
        }
        self.by_id.insert(dev.id.clone(), key);
        self.devices.insert(key, dev);
    }

    /// Sets the timers of what in a device follows the clock.
    fn follow_clock(&mut self, key: u32, dev: &SimDevice, now: Instant) {
        let set = self.clock_set;
        for (val, v) in dev.values.iter().enumerate() {
            // The value is what its plan says; this finds when it says
            // something else.
            if matches!(v.behaviour, Behaviour::Times { .. }) {
                self.timers.at(
                    now,
                    Timer::Times {
                        dev: key,
                        val,
                        again: true,
                        set,
                    },
                );
            }
        }
        if dev.values.iter().any(|v| matches!(v.behaviour, Behaviour::Ahead)) {
            self.timers.at(now + until_next(), Timer::Ahead { dev: key, set });
        }
        if dev.carrier.is_some() {
            let first = Duration::from_millis(days::ON_THE_WAY_MS.unsigned_abs());
            self.timers.at(now + first, Timer::Where { dev: key, set });
        }
    }

    /// Sets the module's clock to `to`, or gives it back (`None`), and has
    /// everything that follows it stand as it does at that moment. Every
    /// value that differs is reported with that time. Returns how many did.
    ///
    /// Once set, the clock is only set forward. What a command or an event
    /// made of a value gives way, and nothing is left on its way: a blind
    /// is where it was going.
    ///
    /// The values of `keep` stay as someone or something of the home made
    /// them, for the time given, but not past their plan's next time.
    pub(crate) async fn set_clock(&mut self, to: Option<i64>, keep: &[Keep]) -> Result<usize, String> {
        if let (Some(to), Some(last)) = (to, self.clock_at)
            && to < last
        {
            return Err("The clock only goes forward: this is before the time it was set to last.".into());
        }
        // Commands under way are answered first.
        let mut waiting: Vec<String> = self
            .ops
            .iter()
            .filter(|(_, p)| p.answer != Answer::None)
            .map(|(op, _)| op.clone())
            .collect();
        waiting.sort_unstable();
        for op in waiting {
            self.finish(&op);
        }
        self.changed_led = false;
        let before: Vec<(u32, Vec<Data>)> = self
            .devices
            .iter()
            .map(|(k, d)| (*k, d.values.iter().map(|v| v.data.clone()).collect()))
            .collect();
        clock::set(to);
        self.clock_at = to;
        // Timers made for the clock as it was do nothing any more.
        self.clock_set = self.clock_set.wrapping_add(1);
        let (now, now_ms) = (Instant::now(), clock::now_ms());
        for dev in self.devices.values_mut() {
            machines::arrive(dev);
            if let Some(led) = &mut dev.led {
                led.until = None;
            }
            dev.occasion = None;
            for v in &mut dev.values {
                v.held_until = None;
                v.ruled = None;
                v.pinned_until = None;
                if let Some(d) = v.before.take() {
                    v.set(d);
                }
            }
        }
        self.read_houses(Look::All);
        for (key, _) in &before {
            self.stand(*key, now, now_ms);
        }
        for k in keep {
            if !self.keep_as_made(k, now, now_ms) {
                tracing::warn!("{} has no {}.{} to keep", k.device, k.capability, k.value);
            }
        }
        self.dirty = true;
        let mut differ = 0;
        for (key, was) in &before {
            let Some(dev) = self.devices.get(key) else {
                continue;
            };
            if !dev.online || dev.device.firmware_required.is_some() {
                continue;
            }
            for (i, d) in was.iter().enumerate() {
                if dev.values.get(i).is_some_and(|v| v.data != *d) {
                    self.notifier.room().await;
                    tell(&self.notifier, dev, i);
                    differ += 1;
                }
            }
        }
        if self.living.is_some() {
            self.house_later();
        }
        Ok(differ)
    }

    /// Whether a story is told, whose days pass in moments.
    pub(crate) fn clock_is_set(&self) -> bool {
        self.clock_at.is_some()
    }

    /// Has a value stand as the home made it a while before the clock's
    /// moment, instead of as its plan says. Answers whether there is one.
    fn keep_as_made(&mut self, k: &Keep, now: Instant, now_ms: i64) -> bool {
        let Some((key, mut dev)) = self
            .key_of(&k.device)
            .ok()
            .and_then(|key| Some((key, self.devices.remove(&key)?)))
        else {
            return false;
        };
        let i = dev.idx(&k.capability, &k.value).filter(|i| {
            std::mem::discriminant(&dev.values[*i].data) == std::mem::discriminant(&k.to)
                && !matches!(dev.values[*i].behaviour, Behaviour::Ahead)
        });
        if let Some(i) = i {
            let timers = &mut self.timers;
            machines::stand(&mut dev, i, k.to.clone(), 0, now, &mut |at, track, round| {
                timers.at(
                    at,
                    Timer::Tick {
                        dev: key,
                        track,
                        round,
                    },
                );
            });
            let mut hold = Duration::from_millis(k.for_ms.max(1).unsigned_abs());
            match &dev.values[i].behaviour {
                Behaviour::Times { times, .. } => {
                    if let Some(next) = self.says(&dev, &times.clone()).next {
                        hold = hold.min(Duration::from_millis((next - now_ms).max(1).unsigned_abs()));
                    }
                    dev.values[i].held_until = Some(now + hold);
                    dev.values[i].ruled = None;
                    self.timers.at(
                        now + hold,
                        Timer::Times {
                            dev: key,
                            val: i,
                            again: false,
                            set: self.clock_set,
                        },
                    );
                }
                Behaviour::Fed { .. } => {
                    if let Some(led) = &mut dev.led {
                        led.until = Some(now + hold);
                        led.since = now_ms;
                        self.changed_led = true;
                    }
                }
                _ => {}
            }
            follow(&mut dev, now, &mut self.rng);
        }
        self.devices.insert(key, dev);
        i.is_some()
    }

    /// Has one device show what it does at this moment of the clock.
    fn stand(&mut self, key: u32, now: Instant, now_ms: i64) {
        let Some(mut dev) = self.devices.remove(&key) else {
            return;
        };
        for i in 0..dev.values.len() {
            match &dev.values[i].behaviour {
                Behaviour::Times { times, base } => {
                    let (times, base) = (times.clone(), base.clone());
                    let says = self.says(&dev, &times);
                    let to = says.to.unwrap_or(base);
                    let timers = &mut self.timers;
                    machines::stand(
                        &mut dev,
                        i,
                        to,
                        now_ms - says.since,
                        now,
                        &mut |at, track, round| {
                            timers.at(
                                at,
                                Timer::Tick {
                                    dev: key,
                                    track,
                                    round,
                                },
                            );
                        },
                    );
                }
                Behaviour::Daily { .. } | Behaviour::Sun { .. } => {
                    let sky = sky(&self.place, self.living.as_ref(), dev.home);
                    update(&mut dev, i, now, sky, &mut self.rng);
                }
                Behaviour::Room { .. } if dev.home.is_some() => {
                    let unheated = sky(&self.place, self.living.as_ref(), dev.home).unheated(now_ms);
                    machines::stand_room(&mut dev, i, unheated);
                }
                Behaviour::Co2 => {
                    if let Some(near) = dev.near {
                        dev.values[i].set_num(machines::co2_with(near));
                    }
                }
                // Whoever was seen before is not there at another time.
                Behaviour::Motion { .. } => {
                    dev.clear_at = None;
                    dev.values[i].set(Data::Bool(false));
                }
                _ => {}
            }
        }
        if dev.near == Some(false)
            && let Some(mut radar) = dev.radar.take()
        {
            radar.clear(&mut dev, now);
            dev.radar = Some(radar);
        }
        if let Some(c) = dev.carrier
            && let Some(h) = self.living.as_ref().and_then(|l| l.of_carrier(c))
        {
            place_at(&mut dev, &days::whereabouts(h, c, now_ms), days::home_of(h));
        }
        let house = dev
            .home
            .and_then(|h| self.living.as_ref()?.homes.get(h))
            .map(|h| &h.house);
        look_ahead(&mut dev, self.seed, now_ms, house);
        follow(&mut dev, now, &mut self.rng);
        self.follow_clock(key, &dev, now);
        self.devices.insert(key, dev);
    }

    /// What a camera sees now: its picture for an occasion that is on, else
    /// the one for the light and the season; the grey one without a file.
    fn still(&self, key: u32) -> Vec<u8> {
        let grey = || crate::stills::STILL.to_vec();
        let Some(dev) = self.devices.get(&key) else {
            return grey();
        };
        let Some(path) = self.view(dev) else { return grey() };
        crate::stills::read(&self.dir, path).unwrap_or_else(|e| {
            tracing::warn!("{}: {e}", dev.id);
            grey()
        })
    }

    /// The file of what a camera sees now.
    pub(crate) fn view<'a>(&self, dev: &'a SimDevice) -> Option<&'a str> {
        let t = clock::now_ms();
        let house = dev
            .home
            .and_then(|h| self.living.as_ref()?.homes.get(h))
            .map(|h| &h.house);
        let at = self.ctx(house).place;
        let dark = homesm_base::sun::elevation(t, at.latitude, at.longitude) < DARK_BELOW;
        let winter =
            matches!(self.zone.civil(t).month, 11 | 12 | 1..=3) || house.is_some_and(|h| days::snowy(h, t));
        let shown = dev
            .occasion
            .as_ref()
            .filter(|(_, until)| *until > Instant::now())
            .and_then(|(name, _)| dev.spec.occasions.get(name));
        let comes = || {
            dev.spec.occasions.values().find(|p| {
                let who = p.visit.as_deref().and_then(homesm_house::Who::named);
                who.zip(house).is_some_and(|(w, h)| days::at_the_door(h, w, t))
            })
        };
        shown
            .or_else(comes)
            .or(dev.spec.pictures.as_ref())?
            .pick(dark, winter)
    }

    /// Takes a device out of the simulation and of the file.
    pub fn remove(&mut self, id: &str) -> Result<(), RpcError> {
        let key = self
            .by_id
            .remove(id)
            .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no device {id}")))?;
        if let Some(dev) = self.devices.remove(&key) {
            if dev.generated {
                if let Some(g) = &mut self.home.generate
                    && !g.removed.contains(&dev.id)
                {
                    g.removed.push(dev.id.clone());
                }
            } else {
                self.home.devices.retain(|d| d.id != dev.id);
                for h in self.home.house.iter_mut().flat_map(|h| h.homes.values_mut()) {
                    h.roles.remove(&dev.id);
                }
            }
        }
        self.notifier.removed(id);
        self.save_home();
        self.dirty = true;
        self.report_health();
        tracing::info!("removed {id}");
        Ok(())
    }

    /// A device of the simulation took another's place in the home: the
    /// new one carries over the old one's own name and room in the file,
    /// as a Zigbee module carries over groups and bindings.
    pub fn replaced(&mut self, old: &str, new: &str) -> Result<(), RpcError> {
        let (o, n) = (self.key_of(old)?, self.key_of(new)?);
        let (label, room) = match self.devices.get(&o) {
            Some(d) => (d.spec.label.clone(), d.spec.room.clone()),
            None => return Err(RpcError::new(code::UNKNOWN_DEVICE, format!("no device {old}"))),
        };
        if let Some(d) = self.devices.get_mut(&n) {
            d.spec.label = d.spec.label.take().or(label.clone());
            d.spec.room = d.spec.room.take().or(room.clone());
        }
        if let Some(spec) = self.home.devices.iter_mut().find(|d| d.id == new) {
            spec.label = spec.label.take().or(label);
            spec.room = spec.room.take().or(room);
        }
        self.hand_over(old, new);
        self.save_home();
        tracing::info!("{new} takes the place of {old}");
        Ok(())
    }

    /// What a household's device is there goes over to the one that takes
    /// its place: the kettle's plug stays the kettle's.
    fn hand_over(&mut self, old: &str, new: &str) {
        for h in self.home.house.iter_mut().flat_map(|h| h.homes.values_mut()) {
            if let Some(r) = h.roles.get(old).cloned() {
                h.roles.insert(new.to_owned(), r);
            }
        }
        for h in self.living.iter_mut().flat_map(|l| l.homes.iter_mut()) {
            if let Some(r) = h.roles.get(old).copied() {
                h.roles.insert(new.to_owned(), r);
            }
        }
    }

    /// Adds devices described in the file format: to the file and to the
    /// simulation.
    pub async fn add_listed(&mut self, specs: Vec<DeviceSpec>) -> Result<usize, String> {
        if let Some(why) = &self.broken {
            return Err(why.clone());
        }
        if self.devices.len() + specs.len() > MAX_DEVICES
            || self.home.devices.len() + specs.len() > home::MAX_LISTED
        {
            return Err(format!(
                "the simulation holds at most {} listed devices",
                home::MAX_LISTED
            ));
        }
        let mut built = Vec::new();
        for spec in specs {
            built.push(self.build(&spec, false, None)?);
        }
        let n = built.len();
        for dev in built {
            self.home.devices.push(dev.spec.clone());
            self.add(dev).await;
        }
        self.save_home();
        Ok(n)
    }

    /// Sets the generated sensors to `g`: adds and removes to match.
    pub async fn set_generated(&mut self, g: Option<Generate>) -> Result<(usize, usize), String> {
        if let Some(why) = &self.broken {
            return Err(why.clone());
        }
        let want: Vec<DeviceSpec> = generated(g.as_ref());
        let want_ids: HashSet<&str> = want.iter().map(|s| s.id.as_str()).collect();
        let gone: Vec<String> = self
            .devices
            .values()
            .filter(|d| d.generated && !want_ids.contains(d.id.as_str()))
            .map(|d| d.id.clone())
            .collect();
        let report_changed = g.as_ref().and_then(|g| g.report_s)
            != self.home.generate.as_ref().and_then(|g| g.report_s)
            || g.as_ref().and_then(|g| g.rooms) != self.home.generate.as_ref().and_then(|g| g.rooms);
        let mut removed = 0;
        for id in &gone {
            if let Some(key) = self.by_id.remove(id) {
                self.devices.remove(&key);
                self.notifier.removed(id);
                removed += 1;
            }
        }
        let mut added = 0;
        for spec in want {
            if let Some(key) = self.by_id.get(&spec.id).copied() {
                if !report_changed {
                    continue;
                }
                // Same sensor, new settings: built again with its values.
                self.by_id.remove(&spec.id);
                self.devices.remove(&key);
            } else {
                added += 1;
            }
            let dev = self.build(&spec, true, None)?;
            self.add(dev).await;
        }
        self.home.generate = g;
        self.save_home();
        Ok((added, removed))
    }

    /// Serves the core's requests and the timers until shutdown.
    pub async fn run(mut self, mut requests: mpsc::Receiver<Request>) {
        loop {
            let next = self.timers.next();
            tokio::select! {
                req = requests.recv() => match req {
                    Some(r) => {
                        if self.handle(r).await {
                            break;
                        }
                    }
                    None => break,
                },
                _ = sleep_until(next) => {
                    self.fire();
                    while let Some(op) = self.joins.pop() {
                        self.join(&op).await;
                    }
                    while let Some((flow, round, wake)) = self.reconnecting.pop() {
                        self.reconnect_wake(&flow, round, wake).await;
                    }
                }
            }
        }
        self.save_state();
        tracing::info!("stopped");
    }

    /// Answers one request. Returns true on shutdown.
    pub(crate) async fn handle(&mut self, req: Request) -> bool {
        match req {
            Request::Command { params, reply } => {
                let r = self.command(params);
                self.answer(reply, r);
            }
            Request::OperationStart { params, reply } => {
                let r = self.operation(params).await;
                self.answer(reply, r);
            }
            Request::OperationCancel { op, reply } => {
                if let Some(r) = self.firmware_cancel(&op) {
                    let _ = reply.send(r);
                    return false;
                }
                if self
                    .burst
                    .as_ref()
                    .is_some_and(|b| b.op.as_deref() == Some(op.as_str()))
                {
                    self.burst = None;
                    self.notifier.operation(
                        Operation::new(&op, OpState::Cancelled).evidence("The burst was stopped."),
                    );
                }
                if self.is_pairing(&op) {
                    self.end_pairing(OpState::Cancelled, "The pairing window was closed.");
                }
                let _ = reply.send(Ok(()));
            }
            Request::SetupStart { params, reply } => {
                let r = self.setup_start(params).await;
                self.answer(reply, r);
            }
            Request::SetupStep { params, reply } => {
                let r = self.setup_step(params).await;
                self.answer(reply, r);
            }
            Request::RemoveDevice { device, reply } => {
                let _ = reply.send(self.remove(&device));
            }
            Request::RefreshDevice { device, reply } => {
                let r = self.refresh(&device);
                self.answer(reply, r);
            }
            Request::DeviceReplaced { params, reply } => {
                let _ = reply.send(self.replaced(&params.old, &params.new));
            }
            Request::FirmwareCheck { params, reply } => {
                let r = self.firmware_check(params);
                self.answer(reply, r);
            }
            Request::LibraryBrowse { params, reply } => {
                let r = self.library(params);
                self.answer(reply, r);
            }
            Request::WeatherForecast { params, reply } => {
                let homes = self.living.as_ref().map_or(&[][..], |l| &l.homes);
                let r = crate::weather::at(&params, homes);
                self.answer(reply, r);
            }
            Request::Backup { folder, reply } => {
                self.save_state();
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

    /// Sends an answer, late when slow answers were asked for.
    fn answer<T: Send + 'static>(&mut self, reply: Reply<T>, r: Result<T, RpcError>) {
        match self.slow.take() {
            Some(mut slow) if slow.left > 0 => {
                slow.left -= 1;
                let ms = slow.ms;
                if slow.left > 0 {
                    self.slow = Some(slow);
                }
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                    let _ = reply.send(r);
                });
            }
            _ => {
                let _ = reply.send(r);
            }
        }
    }

    fn slow_extra(&self) -> Duration {
        self.slow
            .filter(|s| s.left > 0)
            .map(|s| Duration::from_millis(s.ms))
            .unwrap_or_default()
    }

    // ------------------------------------------------------------ commands

    pub(crate) fn command(&mut self, p: CommandParams) -> Result<(), RpcError> {
        let key = *self
            .by_id
            .get(&p.device)
            .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no device {}", p.device)))?;
        if p.deadline_ms == 0 {
            return Err(RpcError::new(code::DEADLINE_PASSED, "the deadline has passed"));
        }
        if self.ops.len() + self.done.len() >= MAX_OPS || self.ops.contains_key(&p.op) {
            return Err(RpcError::new(code::LIMIT, "too many operations in progress"));
        }
        let dev = self
            .devices
            .get(&key)
            .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no device {}", p.device)))?;
        if self.network_down(dev) {
            return Err(RpcError::new(
                code::NOT_READY,
                "its simulated network is stopped; start it first",
            ));
        }
        if dev.device.firmware_required.is_some() {
            return Err(RpcError::new(
                code::NOT_READY,
                format!("{}: its firmware is too old for the simulation", p.device),
            ));
        }
        commands::check(&dev.device.parts, &p)?;
        let mut changes = plan(dev, &p)?;
        if (p.capability.as_str(), p.command.as_str()) == ("language_model", "ask") {
            self.reply(key, &p, &mut changes);
        }
        let dev = self
            .devices
            .get(&key)
            .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no device {}", p.device)))?;
        let now = Instant::now();
        // While a story is told, its days pass in moments: a device does
        // not take its time to answer.
        let takes = if self.clock_is_set() {
            0
        } else {
            dev.spec
                .delay_ms
                .unwrap_or(dev.spec.ty.delay_ms())
                .min(MAX_DELAY_MS)
        };
        let delay = Duration::from_millis(takes) + self.slow_extra();
        let finish = now + delay;
        let deadline = now + Duration::from_millis(p.deadline_ms.min(MAX_DEADLINE_MS));
        let offline = !dev.online;
        let answer = if offline { Answer::Failed } else { dev.spec.answer };
        tracing::debug!("{} {}.{} {:?}", p.device, p.capability, p.command, p.args);
        self.ops.insert(
            p.op.clone(),
            Pending {
                dev: key,
                cause: p.cause,
                changes,
                answer,
                offline,
                timed_out: false,
            },
        );
        if answer != Answer::None {
            self.timers.at(finish, Timer::Finish { op: p.op.clone() });
        }
        if answer == Answer::None || finish > deadline {
            self.timers.at(deadline, Timer::Deadline { op: p.op });
        }
        Ok(())
    }

    /// Puts the text prepared for a question in the place of the made-up
    /// answer, when the home file has one for it.
    fn reply(&mut self, key: u32, p: &CommandParams, changes: &mut [Change]) {
        let now = clock::now_ms();
        let day = self.zone.local_day(now);
        let Some(dev) = self.devices.get_mut(&key) else {
            return;
        };
        let question = p.args.get("prompt").and_then(Data::as_str).unwrap_or_default();
        let Some((n, group)) = crate::replies::group(&dev.spec.replies, question) else {
            return;
        };
        let turn = dev.machine.turn(n, group.say.len(), day);
        let Some(text) = group.say.get(turn) else { return };
        // The weather its household has, or the first one's.
        let homes = self.living.as_ref().map_or(&[][..], |l| &l.homes);
        let text = match dev.home.and_then(|h| homes.get(h)).or(homes.first()) {
            Some(h) => crate::replies::fill(text, &crate::ahead::today(&h.house, now)),
            None => text.clone(),
        };
        let answer = dev.idx("language_model", "answer");
        for c in changes {
            if let Change::Set(i, data) = c
                && Some(*i) == answer
            {
                *data = Data::Text(text.clone());
            }
        }
    }

    /// The device answers: the changes are made and reported, then the
    /// outcome.
    fn finish(&mut self, op: &str) {
        let Some(p) = self.ops.remove(op) else {
            return;
        };
        let Some(dev) = self.devices.get_mut(&p.dev) else {
            if !p.timed_out {
                self.notifier.operation(
                    Operation::new(op, OpState::Failed).error("The device was removed before it answered."),
                );
            }
            return;
        };
        let dev_id = dev.id.clone();
        let mut ruled: Vec<usize> = Vec::new();
        let (state, text) = match p.answer {
            Answer::Failed if p.offline => (
                OpState::Failed,
                "The simulated device is offline and did not answer.".to_owned(),
            ),
            Answer::Failed => (
                OpState::Failed,
                "The simulated device refused the command.".to_owned(),
            ),
            Answer::None => return,
            Answer::Confirmed | Answer::Sent => {
                let report = p.answer == Answer::Confirmed;
                remember(dev);
                let cause = Some(p.cause.clone());
                let now = Instant::now();
                let (changed, notes, failure) = apply(
                    dev,
                    p.dev,
                    &p.changes,
                    now,
                    cause.clone(),
                    &mut self.timers,
                    &mut self.rng,
                );
                self.dirty = true;
                // Where a household or a plan leads, a person's change stays
                // for a while; a rule's until the plan's next time.
                let hold = self.home.command_holds_s.map_or(HOLDS, behave::secs);
                let person = matches!(p.cause.by, CauseBy::Person | CauseBy::Scene);
                // A load of its own: the grid's meter has it at once.
                self.changed_led |= dev.led.is_some_and(|l| l.role.on_top().is_some());
                for i in &changed {
                    let v = &mut dev.values[*i];
                    match v.behaviour {
                        Behaviour::Fed { .. } => {
                            if let Some(led) = &mut dev.led {
                                led.until = Some(now + hold);
                                led.since = clock::now_ms();
                                self.changed_led = true;
                            }
                        }
                        Behaviour::Times { .. } => {
                            v.held_until = person.then_some(now + hold);
                            v.ruled = None;
                            if !person {
                                ruled.push(*i);
                            }
                            // A robot on its round goes home by itself.
                            if person && v.capability != "vacuum" {
                                self.timers.at(
                                    now + hold,
                                    Timer::Times {
                                        dev: p.dev,
                                        val: *i,
                                        again: false,
                                        set: self.clock_set,
                                    },
                                );
                            }
                        }
                        _ => {}
                    }
                }
                if report {
                    for i in &changed {
                        send(&self.notifier, dev, *i, cause.clone());
                    }
                    // A player that stopped names nothing, and nobody knows
                    // who made what plays from an address.
                    for i in changed.iter().filter(|i| {
                        let v = &dev.values[**i];
                        v.capability == "media_playback" && v.data.is_null()
                    }) {
                        tell(&self.notifier, dev, *i);
                    }
                }
                if let Some(why) = failure {
                    (OpState::Failed, why)
                } else if p.answer == Answer::Sent {
                    (
                        OpState::Sent,
                        "The command went out; this simulated device does not confirm.".to_owned(),
                    )
                } else {
                    let mut words: Vec<String> = changed
                        .iter()
                        .map(|i| {
                            let v = &dev.values[*i];
                            behave::describe(v.capability, v.value, &v.data)
                        })
                        .collect();
                    let text = match (words.is_empty(), notes.is_empty()) {
                        (true, true) => "The simulated device acknowledged the command.".to_owned(),
                        (true, false) => format!("The simulated device {}.", notes.join(", ")),
                        (false, _) => {
                            words.extend(notes);
                            format!("The simulated device reported {}.", words.join(", "))
                        }
                    };
                    (OpState::Confirmed, text)
                }
            }
        };
        for i in ruled {
            let next = self
                .devices
                .get(&p.dev)
                .and_then(|dev| match &dev.values[i].behaviour {
                    Behaviour::Times { times, .. } => self.says(dev, times).next,
                    _ => None,
                });
            if let Some(dev) = self.devices.get_mut(&p.dev) {
                dev.values[i].ruled = Some((clock::now_ms(), next));
            }
        }
        if p.timed_out {
            return;
        }
        // A voice's clip: its address on this machine is the command's result.
        let spoken = p.changes.iter().find_map(|c| match c {
            Change::Speak { text } => Some(text.clone()),
            _ => None,
        });
        let (state, text, clip) = match spoken {
            Some(said) if state == OpState::Confirmed => match self.clips.keep(&said) {
                Ok(c) => (state, text, Some(c)),
                Err(e) => (OpState::Failed, e, None),
            },
            _ => (state, text, None),
        };
        // A camera's still: its address on this machine is the command's result.
        let snapped = p.changes.iter().any(|c| matches!(c, Change::Snapshot));
        let (state, text, picture) = if snapped && state == OpState::Confirmed {
            match self.stills.keep(self.still(p.dev)) {
                Ok(a) => (state, text, Some(a)),
                Err(e) => (OpState::Failed, e, None),
            }
        } else {
            (state, text, None)
        };
        let update = Operation::new(op, state);
        let mut update = if state == OpState::Failed {
            update.error(text)
        } else {
            update.evidence(text)
        };
        // An AI model's answer is the command's result, for the rule that asked.
        if state == OpState::Confirmed
            && let Some(dev) = self.devices.get(&p.dev)
            && let Some(answer) = p.changes.iter().find_map(|c| match c {
                Change::Set(i, Data::Text(t))
                    if dev
                        .values
                        .get(*i)
                        .is_some_and(|v| v.capability == "language_model" && v.value == "answer") =>
                {
                    Some(t.clone())
                }
                _ => None,
            })
        {
            update = update.result("answer", Data::Text(answer));
        }
        // A command's exit code and output are its result, for the rule that ran it.
        if state == OpState::Confirmed
            && let Some(dev) = self.devices.get(&p.dev)
            && let Some(output) = p.changes.iter().find_map(|c| match c {
                Change::Set(i, Data::Text(t))
                    if dev
                        .values
                        .get(*i)
                        .is_some_and(|v| v.capability == "command_line" && v.value == "output") =>
                {
                    Some(t.clone())
                }
                _ => None,
            })
        {
            update = update
                .result("exit_code", Data::Number(0.0))
                .result("output", Data::Text(output));
        }
        if let Some(address) = picture {
            update = update.result("picture", Data::Text(address));
        }
        if let Some((address, duration)) = clip {
            update = update
                .result("clip", Data::Text(address))
                .result("duration", Data::Number(duration));
        }
        // A web service's answer is the command's result, for the rule that asked.
        if state == OpState::Confirmed
            && let Some(body) = p.changes.iter().find_map(|c| match c {
                Change::Answer(b) => Some(b.clone()),
                _ => None,
            })
        {
            update = update
                .result("status", Data::Number(200.0))
                .result("body", Data::Text(body));
        }
        self.notifier.operation(update);
        if state == OpState::Confirmed {
            for c in &p.changes {
                if let Change::Message {
                    button: Some(label),
                    reference,
                } = c
                {
                    let data = [
                        ("button".to_owned(), Data::Number(1.0)),
                        ("text".to_owned(), Data::Text(label.clone())),
                        ("by".to_owned(), Data::Text("Simulated person".into())),
                        ("reference".to_owned(), Data::Text(reference.clone())),
                    ];
                    happened(
                        &self.notifier,
                        &dev_id,
                        "main",
                        "messaging",
                        "answered",
                        Some(data.into_iter().collect()),
                    );
                }
            }
        }
    }

    fn deadline(&mut self, op: &str) {
        let Some(p) = self.ops.get_mut(op) else {
            return;
        };
        if p.timed_out {
            return;
        }
        p.timed_out = true;
        let answer = p.answer;
        self.notifier.operation(
            Operation::new(op, OpState::Unknown)
                .evidence("The simulated device did not answer before the deadline."),
        );
        if answer == Answer::None {
            self.ops.remove(op);
        }
    }

    // ------------------------------------------------------------ timers

    pub(crate) fn fire(&mut self) {
        let now = Instant::now();
        for _ in 0..TIMERS_PER_TURN {
            let Some((at, timer)) = self.timers.pop_due(now) else {
                break;
            };
            self.on_timer(at, now, timer);
        }
    }

    fn on_timer(&mut self, at: Instant, now: Instant, timer: Timer) {
        match timer {
            Timer::Report { dev: key, val } => {
                let Some(dev) = self.devices.get_mut(&key) else {
                    return;
                };
                let Some(every) = dev.values.get(val).and_then(|v| v.report) else {
                    return;
                };
                // What a household feeds is told as it changes, and again
                // only when it was not told for so long.
                let v = &dev.values[val];
                if matches!(v.behaviour, Behaviour::Fed { .. }) && v.last + every > now {
                    self.timers.at(v.last + every, Timer::Report { dev: key, val });
                    return;
                }
                // Out of reach of the home it says nothing of its distance.
                let gone = dev.values[val].value == "distance" && dev.away();
                let derived = if gone {
                    Vec::new()
                } else {
                    let sky = sky(&self.place, self.living.as_ref(), dev.home);
                    update(dev, val, now, sky, &mut self.rng)
                };
                if dev.online && !gone {
                    dev.quiet = false;
                    send(&self.notifier, dev, val, None);
                    for i in derived {
                        send(&self.notifier, dev, i, None);
                    }
                }
                if dev.values[val].persist {
                    self.dirty = true;
                }
                let mut next = at + every;
                if next <= now {
                    next = now + every;
                }
                self.timers.at(next, Timer::Report { dev: key, val });
            }
            Timer::Step { dev: key, val } => {
                let Some(dev) = self.devices.get_mut(&key) else {
                    return;
                };
                let Some(v) = dev.values.get_mut(val) else {
                    return;
                };
                let Behaviour::Step { values, every, next } = &mut v.behaviour else {
                    return;
                };
                let every = *every;
                let d = values.get(*next).cloned().unwrap_or(Data::Null);
                *next = (*next + 1) % values.len().max(1);
                if v.pinned_until.is_none_or(|p| p <= now) {
                    v.set(d);
                    let derived = follow(dev, now, &mut self.rng);
                    if dev.online {
                        send(&self.notifier, dev, val, None);
                        for i in derived {
                            send(&self.notifier, dev, i, None);
                        }
                    }
                }
                let mut next = at + every;
                if next <= now {
                    next = now + every;
                }
                self.timers.at(next, Timer::Step { dev: key, val });
            }
            Timer::Motion { dev: key, again } => {
                let Some(dev) = self.devices.get_mut(&key) else {
                    return;
                };
                let Some(i) = dev.motion_idx() else {
                    return;
                };
                let Behaviour::Motion { per_hour, hold } = dev.values[i].behaviour.clone() else {
                    return;
                };
                if dev.online
                    && dev.near != Some(false)
                    && dev.values[i].pinned_until.is_none_or(|p| p <= now)
                {
                    let sky = sky(&self.place, self.living.as_ref(), dev.home);
                    motion(
                        dev,
                        i,
                        hold,
                        now,
                        &self.notifier,
                        sky,
                        &mut self.rng,
                        &mut self.timers,
                        key,
                    );
                }
                if again && let Some(w) = self.rng.wait(per_hour) {
                    self.timers.at(
                        now + w,
                        Timer::Motion {
                            dev: key,
                            again: true,
                        },
                    );
                }
            }
            Timer::Clear { dev: key } => {
                let Some(dev) = self.devices.get_mut(&key) else {
                    return;
                };
                if dev.clear_at.is_none_or(|c| c > now) {
                    return;
                }
                dev.clear_at = None;
                if let Some(i) = dev.motion_idx() {
                    dev.values[i].set(Data::Bool(false));
                    if dev.online {
                        send(&self.notifier, dev, i, None);
                    }
                }
            }
            Timer::Tick {
                dev: key,
                track,
                round,
            } => {
                let Some(dev) = self.devices.get_mut(&key) else {
                    return;
                };
                if !dev.machine.is(track, round) {
                    return;
                }
                let (mut changed, cause, next) = machines::tick(dev, track, now);
                changed.extend(follow(dev, now, &mut self.rng));
                if dev.online {
                    for i in changed {
                        send(&self.notifier, dev, i, cause.clone());
                    }
                }
                self.dirty = true;
                if let Some(at) = next {
                    self.timers.at(
                        at,
                        Timer::Tick {
                            dev: key,
                            track,
                            round,
                        },
                    );
                }
            }
            Timer::Released { dev: key, part } => {
                if let Some(dev) = self.devices.get(&key) {
                    happened(&self.notifier, &dev.id, &part, "button", "released", None);
                }
            }
            Timer::Online { dev: key } => self.set_online(key, true),
            Timer::Finish { op } => {
                self.finish(&op);
                if std::mem::take(&mut self.changed_led) {
                    self.read_houses(Look::Between);
                }
            }
            // Made for the clock as it was before it was set.
            Timer::Ahead { set, .. }
            | Timer::House { set }
            | Timer::Times { set, .. }
            | Timer::Where { set, .. }
                if set != self.clock_set => {}
            Timer::House { .. } => {
                let t = clock::now_ms();
                // A minute's figures are whole at its first seconds.
                self.read_houses(if t.rem_euclid(60_000) < HOUSE_EVERY {
                    Look::Minute(t.div_euclid(60_000))
                } else {
                    Look::Between
                });
                self.house_later();
            }
            Timer::Times {
                dev: key, val, again, ..
            } => self.on_times(key, val, again, now),
            Timer::Where { dev: key, .. } => self.on_where(key, now),
            Timer::Deadline { op } => self.deadline(&op),
            Timer::OpDone { op } => {
                if let Some((state, text)) = self.done.remove(&op) {
                    let update = Operation::new(&op, state);
                    let update = if state == OpState::Failed {
                        update.error(text)
                    } else {
                        update.evidence(text)
                    };
                    self.notifier.operation(update);
                }
            }
            Timer::Join { op } => {
                if self.is_pairing(&op) {
                    self.joins.push(op);
                }
            }
            Timer::PairEnd { op } => {
                if self.is_pairing(&op) {
                    self.end_pairing(OpState::Done, "The pairing window closed.");
                }
            }
            Timer::Network { op } => self.network_done(&op),
            Timer::FirmwareChecked { op } => self.firmware_checked(&op),
            Timer::Firmware { op } => self.firmware_step(&op),
            Timer::Reconnect { flow, round, wake } => self.reconnecting.push((flow, round, wake)),
            Timer::Radar { dev: key } => {
                let Some(dev) = self.devices.get_mut(&key) else {
                    return;
                };
                let Some(mut radar) = dev.radar.take() else {
                    return;
                };
                let changed = radar.step(dev, now, &mut self.rng);
                if dev.online && dev.device.firmware_required.is_none() {
                    // Someone left: their position is none.
                    for i in changed {
                        tell(&self.notifier, dev, i);
                    }
                }
                self.timers.at(radar.next(), Timer::Radar { dev: key });
                dev.radar = Some(radar);
            }
            Timer::Ahead { dev: key, set } => {
                let Some(dev) = self.devices.get_mut(&key) else {
                    return;
                };
                let house = dev
                    .home
                    .and_then(|h| self.living.as_ref()?.homes.get(h))
                    .map(|h| &h.house);
                let changed = look_ahead(dev, self.seed, clock::now_ms(), house);
                if dev.online && dev.device.firmware_required.is_none() {
                    for i in changed {
                        tell(&self.notifier, dev, i);
                    }
                }
                self.timers.at(now + until_next(), Timer::Ahead { dev: key, set });
            }
            Timer::Burst => self.burst_step(now),
            Timer::Save => {
                if self.dirty {
                    self.save_state();
                }
                self.timers.at(now + SAVE_EVERY, Timer::Save);
            }
            Timer::Exit { code } => {
                tracing::error!("exiting with code {code}, as asked (a simulated crash)");
                std::process::exit(code);
            }
        }
    }

    /// Wakes a reconnect conversation at `at`.
    pub(crate) fn reconnect_at(&mut self, at: Instant, flow: &str, round: u32, wake: crate::reconnect::Wake) {
        self.timers.at(
            at,
            Timer::Reconnect {
                flow: flow.to_owned(),
                round,
                wake,
            },
        );
    }

    pub(crate) fn set_online(&mut self, key: u32, online: bool) {
        // Nothing on a network that is stopped or starting answers.
        if online && self.devices.get(&key).is_some_and(|d| self.network_down(d)) {
            return;
        }
        let Some(dev) = self.devices.get_mut(&key) else {
            return;
        };
        if dev.online == online {
            return;
        }
        dev.online = online;
        dev.device.availability = if online {
            Availability::Online
        } else {
            Availability::Offline
        };
        if online && dev.device.left_at.is_some() {
            // Back on the network it left: it joined again.
            dev.device.left_at = None;
            dev.device.joined_at = Some(clock::now_ms());
            self.notifier.device(dev.device.clone());
            for i in 0..dev.values.len() {
                send(&self.notifier, dev, i, None);
            }
        } else if online {
            self.notifier.availability(&dev.id, Availability::Online);
            for i in 0..dev.values.len() {
                send(&self.notifier, dev, i, None);
            }
        } else {
            self.notifier.availability(&dev.id, Availability::Offline);
        }
        tracing::info!("{} is {}", dev.id, if online { "online" } else { "offline" });
    }

    // ------------------------------------------------------------ events and faults

    async fn operation(&mut self, p: OperationStartParams) -> Result<(), RpcError> {
        if p.kind == OperationKind::PairingWindow {
            return self.pair(&p);
        }
        if p.kind == OperationKind::FirmwareUpdate {
            return self.firmware_start(&p);
        }
        if matches!(
            p.kind,
            OperationKind::NetworkStop | OperationKind::NetworkStart | OperationKind::NetworkRestart
        ) {
            return self.network_op(&p);
        }
        if p.kind == OperationKind::NetworkMap {
            return self.network_map(&p);
        }
        if p.kind != OperationKind::Diagnostics {
            return Err(RpcError::new(
                code::UNSUPPORTED_COMMAND,
                "the simulation offers only diagnostics operations, pairing windows, firmware updates and stopping and starting its networks",
            ));
        }
        if self.ops.len() + self.done.len() >= MAX_OPS {
            return Err(RpcError::new(code::LIMIT, "too many operations in progress"));
        }
        let action = parse_action(p.options.as_ref(), p.device.as_deref())?;
        let text = self.act(action, Some(p.op.clone())).await?;
        if let Some(text) = text {
            self.done.insert(p.op.clone(), (OpState::Done, text));
            self.timers.at(
                Instant::now() + Duration::from_millis(50),
                Timer::OpDone { op: p.op },
            );
        }
        Ok(())
    }

    pub(crate) fn key_of(&self, id: &str) -> Result<u32, RpcError> {
        self.by_id
            .get(id)
            .copied()
            .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no device {id}")))
    }

    /// Does an event or a fault. Returns the evidence for the operation, or
    /// `None` when the operation reports its own end (a burst).
    pub async fn act(&mut self, action: Action, op: Option<String>) -> Result<Option<String>, RpcError> {
        let now = Instant::now();
        match action {
            Action::Replacement { dev, ty } => {
                let key = self.key_of(&dev)?;
                let Some((spec, label, generated)) = self
                    .devices
                    .get(&key)
                    .map(|d| (d.spec.clone(), d.label(), d.generated))
                else {
                    return Err(RpcError::new(code::UNKNOWN_DEVICE, format!("no device {dev}")));
                };
                if generated {
                    return Err(RpcError::new(
                        code::INVALID_ARGUMENTS,
                        "a generated sensor is not replaced",
                    ));
                }
                self.set_online(key, false);
                let id = unique_id(&format!("{} new", spec.id), &self.taken_ids());
                if let Some(d) = self.devices.get_mut(&key) {
                    d.gone = Gone::Broken {
                        new: Some(id.clone()),
                    };
                }
                let mut new = match ty {
                    Some(t) if t != spec.ty => DeviceSpec::new(t, &id, "", None),
                    _ => spec.clone(),
                };
                new.id = id.clone();
                new.label = None;
                new.room = None;
                new.network = spec.network.clone();
                let ty = new.ty;
                // One of its kind does at once what the old one did.
                if ty == spec.ty {
                    self.hand_over(&spec.id, &id);
                }
                self.add_listed(vec![new])
                    .await
                    .map_err(|e| RpcError::new(code::INTERNAL, e))?;
                self.report_health();
                Ok(Some(format!(
                    "{label} stopped answering; a new {} joined as {id}, to replace it with.",
                    ty.title().to_lowercase()
                )))
            }
            Action::FirmwareTooOld { dev, too_old } => {
                let key = self.key_of(&dev)?;
                let changed = self.set_too_old(key, too_old);
                Ok(Some(match (changed, too_old) {
                    (true, true) => format!("{dev}'s firmware is too old now."),
                    (true, false) => format!("{dev}'s firmware is new enough again."),
                    (false, true) => format!("{dev}'s firmware was too old already."),
                    (false, false) => format!("{dev}'s firmware was new enough already."),
                }))
            }
            Action::Offline { dev, seconds, stay } => {
                let keys = self.keys(dev.as_deref())?;
                for k in &keys {
                    self.set_online(*k, false);
                    if stay && let Some(d) = self.devices.get_mut(k) {
                        d.gone = Gone::OutOfReach;
                    }
                    if let Some(s) = seconds.filter(|s| *s > 0.0) {
                        self.timers.at(now + behave::secs(s), Timer::Online { dev: *k });
                    }
                }
                let back = match seconds {
                    Some(s) if s > 0.0 => format!(" for {s} s"),
                    _ => String::new(),
                };
                Ok(Some(format!("{} device(s) went offline{back}.", keys.len())))
            }
            Action::Online { dev, report } => {
                let keys = self.keys(dev.as_deref())?;
                for k in &keys {
                    self.back(*k, report);
                    if let Some(d) = self.devices.get_mut(k) {
                        d.gone = Gone::No;
                    }
                }
                Ok(Some(match report {
                    Report::All => format!("{} device(s) are online.", keys.len()),
                    _ => format!("{} device(s) are online and reported nothing.", keys.len()),
                }))
            }
            Action::Burst { count, dev } => {
                let dev = match dev {
                    Some(id) => Some(self.key_of(&id)?),
                    None => None,
                };
                let any = self
                    .devices
                    .iter()
                    .filter(|(k, _)| dev.is_none_or(|d| d == **k))
                    .any(|(_, d)| d.values.iter().any(burstable));
                if !any {
                    return Err(RpcError::new(
                        code::INVALID_ARGUMENTS,
                        "no sensor value to change: add sensors first",
                    ));
                }
                self.burst = Some(Burst {
                    left: count.clamp(1, MAX_BURST),
                    dev,
                    cursor: 0,
                    op: op.clone(),
                });
                self.timers.at(now, Timer::Burst);
                if op.is_some() {
                    Ok(None)
                } else {
                    Ok(Some(format!("Sending {count} changes.")))
                }
            }
            Action::Gap => {
                // Fill the kit's queue faster than it can drain: the kit
                // reports the lost changes to the core as a gap.
                for _ in 0..GAP_FLOOD {
                    self.notifier
                        .value("gap", "main", "battery", "level", Data::Number(0.0));
                }
                Ok(Some("Changes were dropped; the kit reported a gap.".into()))
            }
            Action::Slow { ms, count } => {
                self.slow = Some(Slow {
                    ms: ms.min(60_000),
                    left: count.max(1),
                });
                Ok(Some(format!("The next {count} answers come {ms} ms late.")))
            }
            Action::Crash { code } => {
                self.save_state();
                self.timers
                    .at(now + Duration::from_millis(200), Timer::Exit { code });
                Ok(Some(format!("The module exits with code {code}.")))
            }
            Action::Press {
                dev,
                part,
                event,
                count,
            } => {
                let key = self.key_of(&dev)?;
                let Some(d) = self.devices.get(&key) else {
                    return Err(RpcError::new(code::UNKNOWN_DEVICE, format!("no device {dev}")));
                };
                let buttons = d.button_parts();
                let part = match part {
                    Some(p) if buttons.contains(&p) => p,
                    Some(p) => {
                        return Err(RpcError::new(
                            code::INVALID_ARGUMENTS,
                            format!("{dev} has no button {p}"),
                        ));
                    }
                    None => buttons.first().cloned().ok_or_else(|| {
                        RpcError::new(code::INVALID_ARGUMENTS, format!("{dev} has no buttons"))
                    })?,
                };
                if !d.online {
                    return Err(RpcError::new(code::NOT_READY, format!("{dev} is offline")));
                }
                let data = match event.as_str() {
                    "pressed" | "long_pressed" => None,
                    "multi_pressed" => Some(BTreeMap::from([(
                        "count".to_owned(),
                        Data::Number(count.clamp(2, 10) as f64),
                    )])),
                    other => {
                        return Err(RpcError::new(
                            code::INVALID_ARGUMENTS,
                            format!("no button event {other}: pressed, multi_pressed or long_pressed"),
                        ));
                    }
                };
                happened(&self.notifier, &d.id, &part, "button", &event, data);
                if event == "long_pressed" {
                    self.timers.at(
                        now + Duration::from_millis(1500),
                        Timer::Released {
                            dev: key,
                            part: part.clone(),
                        },
                    );
                }
                Ok(Some(format!("{} {part}: {event}.", d.id)))
            }
            Action::Motion { dev } => {
                let key = self.key_of(&dev)?;
                let Some(d) = self.devices.get_mut(&key) else {
                    return Err(RpcError::new(code::UNKNOWN_DEVICE, format!("no device {dev}")));
                };
                let Some(i) = d.motion_idx() else {
                    return Err(RpcError::new(
                        code::INVALID_ARGUMENTS,
                        format!("{dev} does not sense motion"),
                    ));
                };
                let hold = match &d.values[i].behaviour {
                    Behaviour::Motion { hold, .. } => *hold,
                    _ => [60.0, 120.0],
                };
                // Motion asked for is a new detection, also while a random
                // one still holds: what waits for motion to start sees it.
                if d.values[i].data == Data::Bool(true) {
                    d.values[i].set(Data::Bool(false));
                    send(&self.notifier, d, i, None);
                }
                let sky = sky(&self.place, self.living.as_ref(), d.home);
                motion(
                    d,
                    i,
                    hold,
                    now,
                    &self.notifier,
                    sky,
                    &mut self.rng,
                    &mut self.timers,
                    key,
                );
                Ok(Some(format!("{dev} detected motion.")))
            }
            Action::Occasion { dev, name } => {
                let key = self.key_of(&dev)?;
                let Some(d) = self
                    .devices
                    .get_mut(&key)
                    .filter(|d| d.spec.occasions.contains_key(&name))
                else {
                    return Err(RpcError::new(
                        code::INVALID_ARGUMENTS,
                        format!("{dev} has no occasion {name}"),
                    ));
                };
                d.occasion = Some((name.clone(), now + OCCASION));
                Ok(Some(format!(
                    "{dev} shows {name} for {} minutes.",
                    OCCASION.as_secs() / 60
                )))
            }
            Action::Trigger { dev } => {
                let key = self.key_of(&dev)?;
                let Some(d) = self.devices.get_mut(&key) else {
                    return Err(RpcError::new(code::UNKNOWN_DEVICE, format!("no device {dev}")));
                };
                let Some(i) = d.idx("alarm_panel", "state") else {
                    return Err(RpcError::new(
                        code::INVALID_ARGUMENTS,
                        format!("{dev} is not an alarm panel"),
                    ));
                };
                remember(d);
                d.machine.next(Track::Alarm);
                d.values[i].set(Data::Text("triggered".into()));
                send(&self.notifier, d, i, None);
                happened(&self.notifier, &d.id, "main", "alarm_panel", "triggered", None);
                self.dirty = true;
                Ok(Some(format!("{dev} went off.")))
            }
            Action::Set {
                dev,
                capability,
                value,
                data,
                hold_s,
            } => {
                let key = self.key_of(&dev)?;
                let Some(d) = self.devices.get_mut(&key) else {
                    return Err(RpcError::new(code::UNKNOWN_DEVICE, format!("no device {dev}")));
                };
                let Some(i) = d.idx(&capability, &value) else {
                    return Err(RpcError::new(
                        code::INVALID_ARGUMENTS,
                        format!("{dev} has no value {capability}.{value}"),
                    ));
                };
                if !fits(d.values[i].kind, &data) {
                    return Err(RpcError::new(
                        code::INVALID_ARGUMENTS,
                        format!("{capability}.{value} is a {:?}", d.values[i].kind),
                    ));
                }
                remember(d);
                let changes = [Change::Set(i, data)];
                let (changed, _, _) = apply(d, key, &changes, now, None, &mut self.timers, &mut self.rng);
                let hold = behave::secs(hold_s.unwrap_or(600.0).min(86_400.0));
                d.values[i].pinned_until = Some(now + hold);
                if d.online {
                    for i in &changed {
                        send(&self.notifier, d, *i, None);
                    }
                }
                self.dirty = true;
                let v = &d.values[i];
                Ok(Some(format!(
                    "{dev} reported {}.",
                    behave::describe(v.capability, v.value, &v.data)
                )))
            }
        }
    }

    fn keys(&self, dev: Option<&str>) -> Result<Vec<u32>, RpcError> {
        match dev {
            Some(id) => Ok(vec![self.key_of(id)?]),
            None => Ok(self.devices.keys().copied().collect()),
        }
    }

    fn burst_step(&mut self, now: Instant) {
        let Some(b) = &mut self.burst else {
            return;
        };
        let targets: Vec<(u32, usize)> = self
            .devices
            .iter()
            .filter(|(k, _)| b.dev.is_none_or(|d| d == **k))
            .flat_map(|(k, d)| {
                d.values
                    .iter()
                    .enumerate()
                    .filter(|(_, v)| burstable(v))
                    .map(move |(i, _)| (*k, i))
            })
            .collect();
        if targets.is_empty() {
            let op = b.op.take();
            self.burst = None;
            if let Some(op) = op {
                self.notifier
                    .operation(Operation::new(&op, OpState::Failed).error("The devices went away."));
            }
            return;
        }
        let n = b.left.min(BURST_STEP);
        for _ in 0..n {
            let (k, i) = targets[b.cursor % targets.len()];
            b.cursor += 1;
            if let Some(dev) = self.devices.get_mut(&k) {
                let v = &mut dev.values[i];
                let unit = 10f64.powi(-(v.decimals.unwrap_or(1).min(3) as i32));
                let nudge = if self.rng.unit() < 0.5 { -unit } else { unit };
                let def = Catalogue::get()
                    .capability(v.capability)
                    .and_then(|c| c.value(v.value));
                let lo = def.and_then(|d| d.min).unwrap_or(f64::MIN);
                let hi = def.and_then(|d| d.max).unwrap_or(f64::MAX);
                v.set_num((v.num + nudge).clamp(lo, hi));
                if dev.online {
                    send(&self.notifier, dev, i, None);
                }
            }
        }
        b.left -= n;
        if b.left == 0 {
            let op = b.op.take();
            self.burst = None;
            if let Some(op) = op {
                self.done
                    .insert(op.clone(), (OpState::Done, "The burst was sent.".into()));
                self.timers.at(now + BURST_PAUSE, Timer::OpDone { op });
            }
        } else {
            self.timers.at(now + BURST_PAUSE, Timer::Burst);
        }
    }
}

fn burstable(v: &SimValue) -> bool {
    v.kind.is_numeric()
        && matches!(
            v.behaviour,
            Behaviour::Daily { .. }
                | Behaviour::Walk { .. }
                | Behaviour::Sun { .. }
                | Behaviour::Power { .. }
                | Behaviour::Room { .. }
                | Behaviour::Co2
                | Behaviour::Purify
        )
}

fn fade_step(total: Duration) -> Duration {
    (total / 10).max(Duration::from_millis(250))
}

#[allow(clippy::too_many_arguments)]
fn motion(
    dev: &mut SimDevice,
    i: usize,
    hold: [f64; 2],
    now: Instant,
    notifier: &Notifier,
    sky: Sky,
    rng: &mut Rng,
    timers: &mut Timers,
    key: u32,
) {
    dev.values[i].set(Data::Bool(true));
    send(notifier, dev, i, None);
    // Like real sensors, the light level comes with each detection.
    if let Some(l) = dev.idx("illuminance_measurement", "illuminance") {
        update(dev, l, now, sky, rng);
        send(notifier, dev, l, None);
    }
    let [lo, hi] = hold;
    let clear = now + behave::secs(rng.range(lo.min(hi), hi.max(lo)).max(1.0));
    if dev.clear_at.is_none_or(|c| c < clear) {
        dev.clear_at = Some(clear);
        timers.at(clear, Timer::Clear { dev: key });
    }
}

/// The ids of the generated sensors and their descriptions.
pub fn generated(g: Option<&Generate>) -> Vec<DeviceSpec> {
    let Some(g) = g else {
        return Vec::new();
    };
    let report = g.report_s.unwrap_or(60.0);
    let rooms = g.rooms.unwrap_or(0);
    (1..=g.climate_sensors.min(home::MAX_GENERATED))
        .map(|i| {
            let id = format!("gen_{i:04}");
            let room = (rooms > 0).then(|| format!("Room {}", (i - 1) % rooms + 1));
            let mut s = DeviceSpec::new(
                DeviceType::ClimateSensor,
                &id,
                &format!("Sensor {i}"),
                room.as_deref(),
            );
            let low = 18.0 + 3.0 * types::spread(&id);
            s.values.insert(
                "temperature_measurement.temperature".into(),
                ValueSpec {
                    daily: Some(home::DailySpec {
                        min: (low * 10.0).round() / 10.0,
                        max: ((low + 2.5) * 10.0).round() / 10.0,
                        peak_hour: None,
                    }),
                    report_s: Some(report),
                    ..Default::default()
                },
            );
            s.values.insert(
                "humidity_measurement.humidity".into(),
                ValueSpec {
                    report_s: Some(report),
                    ..Default::default()
                },
            );
            s
        })
        .filter(|s| !g.removed.contains(&s.id))
        .collect()
}

/// A free id from a name: `Desk lamp` gives `desk_lamp`, then `desk_lamp_2`.
pub fn unique_id(name: &str, taken: &HashSet<String>) -> String {
    let mut base = homesm_base::ids::slug(name, 32);
    if base.starts_with("gen_") || !home::valid_id(&base) {
        base = format!("d_{base}");
        base.truncate(32);
    }
    if !taken.contains(&base) {
        return base;
    }
    (2..)
        .map(|n| format!("{base}_{n}"))
        .find(|id| !taken.contains(id))
        .unwrap_or(base)
}

#[cfg(test)]
thread_local! {
    /// Readings sent by device, capability and value, for the tests of how many it is.
    pub(crate) static TOLD: std::cell::RefCell<HashMap<(String, &'static str, &'static str), u32>> =
        Default::default();
}

/// Sends the current reading of one value. A value with nothing to say yet
/// (no scene recalled) is left out: the core sees it as not reported.
pub(crate) fn send(notifier: &Notifier, dev: &SimDevice, i: usize, cause: Option<Cause>) {
    let Some(v) = dev.values.get(i) else {
        return;
    };
    // A device too old for the simulation is not read.
    if v.data.is_null() || dev.device.firmware_required.is_some() {
        return;
    }
    #[cfg(test)]
    TOLD.with_borrow_mut(|t| *t.entry((dev.id.clone(), v.capability, v.value)).or_default() += 1);
    notifier.reading(
        Reading::new(
            dev.id.clone(),
            v.part.clone(),
            v.capability,
            v.value,
            v.data.clone(),
        )
        .at(clock::now_ms())
        .cause(cause),
    );
}

/// Something that happened, at the clock's time.
fn happened(
    notifier: &Notifier,
    device: &str,
    part: &str,
    capability: &str,
    event: &str,
    data: Option<BTreeMap<String, Data>>,
) {
    notifier.send_event(
        homesm_protocol::Event::new(device, part, capability, event)
            .data(data)
            .at(clock::now_ms()),
    );
}

/// Keeps what a device's values are before a command or an event changes
/// them, for when the clock is set. What the clock leads needs none, and a
/// total never goes back.
fn remember(dev: &mut SimDevice) {
    for v in &mut dev.values {
        let led = matches!(
            v.behaviour,
            Behaviour::Fed { .. } | Behaviour::Times { .. } | Behaviour::Ahead | Behaviour::Energy
        );
        if !led && v.before.is_none() {
            v.before = Some(v.data.clone());
        }
    }
}

/// When a sensor has someone near, in a household.
fn senses(dev: &SimDevice) -> Option<home::Senses> {
    dev.spec.senses.or(match dev.spec.ty {
        DeviceType::MotionSensor | DeviceType::PresenceRadar | DeviceType::AirQualitySensor => {
            Some(home::Senses::Up)
        }
        _ => None,
    })
}

/// What the energy page reads as the power or the flow of this moment: a
/// household's meters repeat it, as real ones do, for a page takes what it
/// did not hear for a minute as no longer known.
fn repeats(capability: &str, value: &str) -> bool {
    matches!(
        (capability, value),
        ("power_measurement" | "ev_charger", "power") | ("water_meter", "flow")
    )
}

/// How a person left a device its household leads, while that stays.
fn left(dev: &SimDevice, led: Led, t: i64, now: Instant) -> Option<living::Left> {
    led.until.filter(|u| *u > now)?;
    let left = living::Left {
        on: dev.runs(),
        since: led.since,
    };
    // What a person started ends by itself.
    let over = left.on && led.role.ends_after().is_some_and(|e| t - left.since >= e);
    (!over).then_some(left)
}

/// Writes what a household has a device show into its values. Returns
/// those to report: what changed, and at times what did not.
fn shown(dev: &mut SimDevice, feeds: Vec<living::Feed>, held: bool, look: Look, now: Instant) -> Vec<usize> {
    let every = |minutes: i64| match look {
        Look::Minute(m) => m % minutes == 0,
        Look::Between => false,
        Look::All => true,
    };
    let mut out = Vec::new();
    for f in feeds {
        let Some(i) = dev.idx(f.capability, f.value) else {
            continue;
        };
        let v = &mut dev.values[i];
        let Behaviour::Fed { from } = v.behaviour else {
            continue;
        };
        let due = match f.every {
            Every::State => !held,
            Every::Live => true,
            Every::Total => every(5),
        };
        if !due || v.pinned_until.is_some_and(|p| p > now) {
            continue;
        }
        let before = v.data.clone();
        match f.data {
            Data::Number(n) => v.set_num(from + n),
            d => v.set(d),
        }
        let again = f.every == Every::Live && v.report.is_none() && every(10) && !v.data.is_null();
        if v.data != before || again {
            v.last = now;
            out.push(i);
        }
    }
    out
}

/// Writes where someone is into the values of what they have with them.
/// Returns those to report: a place is told again also when it is the same.
fn place_at(dev: &mut SimDevice, at: &days::Whereabouts, home: (f64, f64)) -> Vec<usize> {
    let mut out = Vec::new();
    for capability in ["location", "vehicle"] {
        for (value, n) in [
            ("latitude", at.latitude),
            ("longitude", at.longitude),
            ("accuracy", if at.on_the_way { 22.0 } else { 9.0 }),
        ] {
            if let Some(i) = dev.idx(capability, value) {
                dev.values[i].set_num(n);
                out.push(i);
            }
        }
    }
    let present = days::metres((at.latitude, at.longitude), home) < AT_HOME;
    if let Some(i) = dev.idx("presence", "present")
        && dev.values[i].data != Data::Bool(present)
    {
        dev.values[i].set(Data::Bool(present));
        out.push(i);
        if let Some(d) = dev.idx("presence", "distance") {
            if present {
                dev.values[d].set_num(2.0);
            } else {
                dev.values[d].set(Data::Null);
            }
            out.push(d);
        }
    }
    out
}

/// Sends a value that changed, also to none: what is no longer known.
fn tell(notifier: &Notifier, dev: &SimDevice, i: usize) {
    match dev.values.get(i) {
        Some(v) if v.data.is_null() => notifier.reading(
            Reading::new(dev.id.clone(), v.part.clone(), v.capability, v.value, Data::Null)
                .at(clock::now_ms()),
        ),
        _ => send(notifier, dev, i, None),
    }
}

/// How long until what a service says of the hours ahead moves on.
fn until_next() -> Duration {
    let ms = crate::ahead::next_ms(clock::now_ms());
    Duration::from_millis(ms.unsigned_abs())
}

/// Works out what a service says of the hours ahead as of `now_ms`. Returns
/// the values that changed.
fn look_ahead(
    dev: &mut SimDevice,
    seed: u64,
    now_ms: i64,
    house: Option<&homesm_house::House>,
) -> Vec<usize> {
    if !dev.values.iter().any(|v| matches!(v.behaviour, Behaviour::Ahead)) {
        return Vec::new();
    }
    let mut changed = Vec::new();
    for (part, value, data) in crate::ahead::values(dev.spec.ty, seed, now_ms, house) {
        if let Some(i) = dev.values.iter().position(|v| v.part == part && v.value == value)
            && matches!(dev.values[i].behaviour, Behaviour::Ahead)
            && dev.values[i].data != data
        {
            dev.values[i].set(data);
            changed.push(i);
        }
    }
    changed
}

/// A value that stays as someone or something of the home made it when the
/// clock is set ([`Sim::set_clock`]).
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Keep {
    pub device: String,
    pub capability: String,
    pub value: String,
    pub to: Data,
    pub for_ms: i64,
}

/// The sky over a device: where the sun stands and, in a household, the
/// weather it has.
#[derive(Clone, Copy)]
struct Sky<'a> {
    place: &'a Place,
    house: Option<&'a homesm_house::House>,
}

fn sky<'a>(place: &'a Place, living: Option<&'a Living>, home: Option<usize>) -> Sky<'a> {
    Sky {
        place,
        house: home.and_then(|h| living?.homes.get(h)).map(|h| &h.house),
    }
}

impl Sky<'_> {
    /// The light a sensor has from outside. In a household it goes by the
    /// sun of its weather, behind clouds or not.
    fn lux(&self, max: f64, now_ms: i64) -> f64 {
        match self.house {
            Some(house) => behave::weather_lux(max, house.weather(now_ms).sun),
            None => behave::sun_lux(max, now_ms, self.place.latitude, self.place.longitude),
        }
    }

    /// How warm the household's rooms are while nobody heats them; none in
    /// the season they are heated in, and without a household.
    fn unheated(&self, now_ms: i64) -> Option<f64> {
        let house = self.house?;
        (!house.heats(now_ms)).then(|| house.unheated(now_ms))
    }
}

/// The warmest a room is by the home file's day: what is warmer is a
/// machine's own temperature.
const ROOM_WARMEST: f64 = 26.0;
/// The room a household lives in, which the others are cooler or warmer than.
const LIVED_IN: f64 = 21.0;

/// What is added to a room's heated day in the season without heating: the
/// rooms come nearer to each other then.
fn without_heating(unheated: f64, min: f64, max: f64) -> f64 {
    let usual = (min + max) / 2.0;
    unheated + 0.35 * (usual - LIVED_IN) - usual
}

/// Moves a value by its behaviour, as of now. Returns the values that
/// changed with it (a battery's low flag).
fn update(dev: &mut SimDevice, i: usize, now: Instant, sky: Sky, rng: &mut Rng) -> Vec<usize> {
    let place = sky.place;
    let now_ms = clock::now_ms();
    if matches!(
        dev.values[i].behaviour,
        Behaviour::Energy | Behaviour::Power { .. }
    ) {
        integrate(dev, now);
    }
    let of_a_room =
        (dev.values[i].capability, dev.values[i].value) == ("temperature_measurement", "temperature");
    let unheated = of_a_room.then(|| sky.unheated(now_ms)).flatten();
    let turned = of_a_room
        .then(|| machines::season(dev, unheated.is_some()))
        .flatten();
    if machines::moves(dev, i, now, place, unheated, rng) {
        let mut out = follow(dev, now, rng);
        out.extend(turned);
        return out;
    }
    let on = dev
        .idx("onoff", "on")
        .and_then(|o| dev.values[o].data.as_bool())
        .unwrap_or(false);
    let v = &mut dev.values[i];
    if v.pinned_until.is_some_and(|p| p > now) {
        return Vec::new();
    }
    let dt = now.saturating_duration_since(v.last).as_secs_f64();
    match v.behaviour.clone() {
        Behaviour::Daily { min, max, peak } => {
            let noise = rng.range(-0.01, 0.01) * (max - min).max(0.5);
            let warmer = unheated
                .filter(|_| max < ROOM_WARMEST)
                .map_or(0.0, |u| without_heating(u, min, max));
            v.set_num(behave::daily(min, max, peak, now_ms, place.longitude) + warmer + noise);
        }
        Behaviour::Walk { min, max, step } => {
            let n = behave::walk(v.num, min, max, step, rng);
            v.set_num(n);
        }
        Behaviour::Sun { max } => {
            let lux = sky.lux(max, now_ms);
            v.set_num((lux * rng.range(0.97, 1.03)).max(0.0));
        }
        Behaviour::Drain { per_day } => {
            v.set_num((v.num - per_day * dt / 86_400.0).clamp(0.0, 100.0));
        }
        Behaviour::Power { on_w, standby_w } => {
            let w = if on {
                on_w * rng.range(0.995, 1.005)
            } else {
                standby_w
            };
            v.set_num(w);
        }
        Behaviour::Held
        | Behaviour::Step { .. }
        | Behaviour::Motion { .. }
        | Behaviour::Energy
        | Behaviour::Low
        | Behaviour::Current
        | Behaviour::Room { .. }
        | Behaviour::Action
        | Behaviour::Purify
        | Behaviour::Co2
        | Behaviour::Pm10
        | Behaviour::Quality
        | Behaviour::Charge
        | Behaviour::Ahead
        | Behaviour::Fed { .. }
        | Behaviour::Times { .. } => {}
    }
    v.last = now;
    follow(dev, now, rng)
}

/// The totals that grow from a rate of their device, with what one unit of
/// the rate adds in an hour: energy from power into the part (`imported`)
/// and out of it (`exported`, from a power below zero), a meter's volume
/// from its flow in L/min, heat from the heat power.
const TOTALS: [(&str, &str, &str, &str, f64); 6] = [
    ("energy_meter", "imported", "power_measurement", "power", 1.0),
    ("energy_meter", "exported", "power_measurement", "power", -1.0),
    ("gas_meter", "volume", "gas_meter", "flow", 60.0),
    ("water_meter", "volume", "water_meter", "flow", 60.0),
    ("heat_meter", "energy", "heat_meter", "power", 1.0),
    ("heat_meter", "volume", "heat_meter", "flow", 60.0),
];

/// Adds to each growing total what its rate gave since the last time: a
/// plug's energy from its power, a gas meter's volume from its flow.
fn integrate(dev: &mut SimDevice, now: Instant) {
    for (capability, total, rate_capability, rate, per_hour) in TOTALS {
        let Some(e) = dev.idx(capability, total) else {
            continue;
        };
        if !matches!(dev.values[e].behaviour, Behaviour::Energy) {
            continue;
        }
        let r = dev
            .idx(rate_capability, rate)
            .map(|p| dev.values[p].num)
            .unwrap_or(0.0);
        let v = &mut dev.values[e];
        let hours = now.saturating_duration_since(v.last).as_secs_f64() / 3600.0;
        let n = v.num + (r * per_hour).max(0.0) * hours;
        v.set_num(n);
        v.last = now;
    }
}

/// Brings the values that follow others up to date (a plug's power, a
/// battery's low flag). Returns those that changed.
fn follow(dev: &mut SimDevice, now: Instant, rng: &mut Rng) -> Vec<usize> {
    let mut changed = Vec::new();
    if let (Some(p), Some(o)) = (dev.idx("power_measurement", "power"), dev.idx("onoff", "on"))
        && let Behaviour::Power { on_w, standby_w } = dev.values[p].behaviour
        && dev.values[p].pinned_until.is_none_or(|t| t <= now)
    {
        let on = dev.values[o].data.as_bool().unwrap_or(false);
        let num = dev.values[p].num;
        let right = if on {
            (num - on_w).abs() <= on_w.abs() * 0.01 + 1e-6
        } else {
            (num - standby_w).abs() < 1e-6
        };
        if !right || dev.values[p].data.is_null() {
            integrate(dev, now);
            let w = if on {
                on_w * rng.range(0.995, 1.005)
            } else {
                standby_w
            };
            dev.values[p].set_num(w);
            changed.push(p);
        }
    }
    if let (Some(c), Some(p), Some(v)) = (
        dev.idx("power_measurement", "current"),
        dev.idx("power_measurement", "power"),
        dev.idx("power_measurement", "voltage"),
    ) && matches!(dev.values[c].behaviour, Behaviour::Current)
    {
        let volts = dev.values[v].num;
        let amps = if volts > 1.0 {
            dev.values[p].num.max(0.0) / volts
        } else {
            0.0
        };
        let before = dev.values[c].data.clone();
        dev.values[c].set_num(amps);
        if dev.values[c].data != before {
            changed.push(c);
        }
    }
    if let (Some(l), Some(b)) = (dev.idx("battery", "low"), dev.idx("battery", "level"))
        && matches!(dev.values[l].behaviour, Behaviour::Low)
    {
        let low = dev.values[b].num < 15.0;
        if dev.values[l].data.as_bool() != Some(low) {
            dev.values[l].set(Data::Bool(low));
            changed.push(l);
        }
    }
    changed.extend(machines::derived(dev));
    changed
}

/// Makes a command's changes. Returns the values that changed (to report),
/// words about changes that are not values (an identify blink), and why
/// the command failed when the device failed it (a lock that jammed).
fn apply(
    dev: &mut SimDevice,
    key: u32,
    changes: &[Change],
    now: Instant,
    cause: Option<Cause>,
    timers: &mut Timers,
    rng: &mut Rng,
) -> (Vec<usize>, Vec<String>, Option<String>) {
    let mut out = Effect::default();
    for c in changes {
        match c {
            Change::Set(i, d) => {
                if dev.ramp.as_ref().is_some_and(|r| r.val == *i) {
                    dev.ramp = None;
                    dev.machine.next(Track::Ramp);
                }
                dev.values[*i].set(d.clone());
                out.changed.push(*i);
            }
            Change::Toggle(i) => {
                let on = dev.values[*i].data.as_bool().unwrap_or(false);
                dev.values[*i].set(Data::Bool(!on));
                out.changed.push(*i);
            }
            Change::Identify { ms } => {
                let s = (*ms).max(3000) / 1000;
                tracing::info!("{}: identify, blinking for {s} s", dev.id);
                out.notes.push(format!("blinked for {s} s"));
            }
            Change::Speak { .. } => {
                out.notes.push("spoke the text".into());
            }
            Change::Snapshot => {
                out.notes.push(format!(
                    "took a picture, kept for {} minutes",
                    crate::stills::KEPT_FOR.as_secs() / 60
                ));
            }
            Change::Answer(_) => {
                out.notes.push("answered 200".into());
            }
            Change::Message { .. } => {
                out.notes.push("showed the message".into());
            }
            other => {
                machines::apply(dev, other, now, &cause, rng, &mut out);
            }
        }
    }
    for (at, track, round) in out.ticks.drain(..) {
        timers.at(
            at,
            Timer::Tick {
                dev: key,
                track,
                round,
            },
        );
    }
    out.changed.extend(follow(dev, now, rng));
    let mut seen = HashSet::new();
    out.changed.retain(|i| seen.insert(*i));
    (out.changed, out.notes, out.failure)
}

/// The changes a command asks for.
fn plan(dev: &SimDevice, p: &CommandParams) -> Result<Vec<Change>, RpcError> {
    if let Some(r) = machines::plan(dev, p) {
        return r;
    }
    let idx = |cap: &str, val: &str| {
        dev.idx(cap, val).ok_or_else(|| {
            RpcError::new(
                code::UNSUPPORTED_COMMAND,
                format!("{} has no {cap}.{val}", dev.id),
            )
        })
    };
    let arg = |id: &str| p.args.get(id).cloned().unwrap_or(Data::Null);
    let on = || idx("onoff", "on").map(|i| Change::Set(i, Data::Bool(true)));
    let changes = match (p.capability.as_str(), p.command.as_str()) {
        ("onoff", "turn_on") => vec![on()?],
        ("onoff", "turn_off") => vec![Change::Set(idx("onoff", "on")?, Data::Bool(false))],
        ("onoff", "toggle") => vec![Change::Toggle(idx("onoff", "on")?)],
        ("level", "set_level") => {
            let level = arg("level").as_f64().unwrap_or(0.0);
            let ms = commands::duration_ms(&p.args, "transition");
            let i = idx("level", "level")?;
            let mut out = Vec::new();
            if let Ok(c) = on() {
                out.push(c);
            }
            if ms > 0 {
                let step = fade_step(Duration::from_millis(ms as u64));
                out.push(Change::Ramp {
                    val: i,
                    to: level,
                    time: RampTime::Total(ms),
                    step_ms: step.as_millis() as u64,
                    moving: None,
                });
            } else {
                out.push(Change::Set(i, Data::Number(level)));
            }
            out
        }
        ("color", "set_color") => vec![Change::Set(idx("color", "color")?, arg("color"))],
        ("color_temperature", "set_color_temperature") => {
            vec![Change::Set(idx("color_temperature", "kelvin")?, arg("kelvin"))]
        }
        ("light_effect", "set_effect") => {
            let mut out = vec![Change::Set(idx("light_effect", "effect")?, arg("effect"))];
            if let Some(s) = p.args.get("speed") {
                out.push(Change::Set(idx("light_effect", "speed")?, s.clone()));
            }
            out
        }
        ("light_effect", "stop_effect") => {
            let first = types::effects(&dev.spec)
                .into_iter()
                .next()
                .unwrap_or_else(|| "Solid".into());
            vec![Change::Set(idx("light_effect", "effect")?, Data::Text(first))]
        }
        ("stored_scenes", "recall") => {
            let mut out = vec![Change::Set(idx("stored_scenes", "current")?, arg("scene"))];
            if let Ok(c) = on() {
                out.push(c);
            }
            out
        }
        ("identify", "identify") => vec![Change::Identify {
            ms: commands::duration_ms(&p.args, "duration"),
        }],
        ("camera", "snapshot") => {
            idx("camera", "stream")?;
            vec![Change::Snapshot]
        }
        ("speech", "speak") => vec![Change::Speak {
            text: arg("text").as_str().unwrap_or_default().to_owned(),
        }],
        ("messaging", "send") => vec![Change::Message {
            button: arg("button_1").as_str().map(str::to_owned),
            reference: arg("reference").as_str().unwrap_or_default().to_owned(),
        }],
        // What is published comes back as the topic's message.
        ("message_topic", "publish") => vec![Change::Set(idx("message_topic", "text")?, arg("text"))],
        (cap, cmd) => {
            return Err(RpcError::new(
                code::UNSUPPORTED_COMMAND,
                format!("the simulation does not do {cap}.{cmd}"),
            ));
        }
    };
    Ok(changes)
}

/// Reads a diagnostics operation's options into an action.
pub(crate) fn parse_action(
    options: Option<&serde_json::Map<String, serde_json::Value>>,
    device: Option<&str>,
) -> Result<Action, RpcError> {
    let empty = serde_json::Map::new();
    let o = options.unwrap_or(&empty);
    let text = |k: &str| o.get(k).and_then(|v| v.as_str()).map(str::to_owned);
    let num = |k: &str| o.get(k).and_then(|v| v.as_f64());
    let dev = text("device").or_else(|| device.map(str::to_owned));
    let need_dev = || {
        dev.clone()
            .ok_or_else(|| RpcError::new(code::INVALID_ARGUMENTS, "this action needs a device"))
    };
    let action = text("action").unwrap_or_default();
    Ok(match action.as_str() {
        "offline" => Action::Offline {
            dev,
            seconds: num("seconds"),
            stay: o.get("stay").and_then(|v| v.as_bool()).unwrap_or(false),
        },
        "online" => Action::Online {
            dev,
            report: match text("report").as_deref() {
                None | Some("all") => Report::All,
                Some("read") => Report::Read,
                Some("none") => Report::None,
                Some(other) => {
                    return Err(RpcError::new(
                        code::INVALID_ARGUMENTS,
                        format!("no report {other:?}: all, read or none"),
                    ));
                }
            },
        },
        "burst" => Action::Burst {
            count: num("count").unwrap_or(10_000.0).clamp(1.0, MAX_BURST as f64) as u32,
            dev,
        },
        "gap" => Action::Gap,
        "slow" => Action::Slow {
            ms: num("ms").unwrap_or(3000.0).clamp(0.0, 60_000.0) as u64,
            count: num("count").unwrap_or(5.0).clamp(1.0, 1000.0) as u32,
        },
        "crash" => Action::Crash {
            code: num("code").unwrap_or(1.0).clamp(1.0, 255.0) as i32,
        },
        "press" => Action::Press {
            dev: need_dev()?,
            part: text("part"),
            event: text("event").unwrap_or_else(|| "pressed".into()),
            count: num("count").unwrap_or(2.0).clamp(2.0, 10.0) as u32,
        },
        "motion" => Action::Motion { dev: need_dev()? },
        "too_old" => Action::FirmwareTooOld {
            dev: need_dev()?,
            too_old: true,
        },
        "new_enough" => Action::FirmwareTooOld {
            dev: need_dev()?,
            too_old: false,
        },
        "trigger" => Action::Trigger { dev: need_dev()? },
        "replacement" => {
            Action::Replacement {
                dev: need_dev()?,
                ty: match text("type") {
                    Some(t) => Some(DeviceType::parse(&t).ok_or_else(|| {
                        RpcError::new(code::INVALID_ARGUMENTS, format!("no device type {t}"))
                    })?),
                    None => None,
                },
            }
        }
        "set" => {
            let data = o
                .get("data")
                .cloned()
                .map(serde_json::from_value::<Data>)
                .transpose()
                .ok()
                .flatten()
                .ok_or_else(|| RpcError::new(code::INVALID_ARGUMENTS, "set needs data"))?;
            Action::Set {
                dev: need_dev()?,
                capability: text("capability")
                    .ok_or_else(|| RpcError::new(code::INVALID_ARGUMENTS, "set needs a capability"))?,
                value: text("value")
                    .ok_or_else(|| RpcError::new(code::INVALID_ARGUMENTS, "set needs a value"))?,
                data,
                hold_s: num("hold_s"),
            }
        }
        other => {
            return Err(RpcError::new(
                code::INVALID_ARGUMENTS,
                format!(
                    "no action {other:?}: offline, online, burst, gap, slow, crash, press, motion, trigger, set or replacement"
                ),
            ));
        }
    })
}

async fn sleep_until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::home::DeviceSpec;
    use homesm_base::CauseBy;
    use serde_json::json;

    fn sim() -> (Sim, mpsc::Receiver<Request>) {
        let (notifier, requests, _runner) = homesm_modkit::start(crate::info());
        let dir = std::env::temp_dir().join(format!("homesm-sim-unit-{}", homesm_base::ids::random(8)));
        let mut s = Sim::new(&dir, notifier);
        s.rng = Rng::new(5);
        (s, requests)
    }

    fn command(dev: &str, cap: &str, cmd: &str, args: serde_json::Value) -> CommandParams {
        CommandParams::new(
            format!("op_{}", homesm_base::ids::random(6)),
            dev,
            "main",
            cap,
            cmd,
        )
        .args(serde_json::from_value(args).unwrap())
        .cause(Cause::new(CauseBy::Person, "p_1"))
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn a_plug_uses_power_when_on_and_counts_energy() {
        let (mut s, _r) = sim();
        let mut spec = DeviceSpec::new(DeviceType::Plug, "kettle", "Kettle", None);
        spec.power_w = Some(2000.0);
        let dev = s.build(&spec, false, None).unwrap();
        s.add(dev).await;
        let key = s.by_id["kettle"];
        let power =
            |s: &Sim| s.devices[&key].values[s.devices[&key].idx("power_measurement", "power").unwrap()].num;
        let energy =
            |s: &Sim| s.devices[&key].values[s.devices[&key].idx("energy_meter", "imported").unwrap()].num;
        assert!((power(&s) - 0.3).abs() < 1e-9);
        s.command(command("kettle", "onoff", "turn_on", json!({})))
            .unwrap();
        tokio::time::advance(Duration::from_millis(200)).await;
        s.fire();
        assert!((power(&s) - 2000.0).abs() < 20.0, "{}", power(&s));
        let before = energy(&s);
        tokio::time::advance(Duration::from_secs(1800)).await;
        s.fire();
        let after = energy(&s);
        // Half an hour at 2 kW is about 1 kWh.
        assert!((after - before - 1000.0).abs() < 15.0, "{before} {after}");
    }

    /// Power below zero is power out of the part: an inverter's production
    /// counts as energy given out, never as energy used; a gas meter's volume
    /// grows from its flow.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn power_out_of_a_part_counts_as_energy_given_out() {
        let (mut s, _r) = sim();
        for (ty, id) in [(DeviceType::SolarInverter, "pv"), (DeviceType::GasMeter, "gas")] {
            let dev = s.build(&DeviceSpec::new(ty, id, id, None), false, None).unwrap();
            s.add(dev).await;
        }
        let num = |s: &Sim, id: &str, cap: &str, value: &str| {
            let d = &s.devices[&s.by_id[id]];
            d.values[d.idx(cap, value).unwrap()].num
        };
        let used = num(&s, "pv", "energy_meter", "imported");
        let given = num(&s, "pv", "energy_meter", "exported");
        let gas = num(&s, "gas", "gas_meter", "volume");
        for _ in 0..60 {
            tokio::time::advance(Duration::from_secs(60)).await;
            s.fire();
        }
        assert!(num(&s, "pv", "power_measurement", "power") < 0.0);
        assert_eq!(num(&s, "pv", "energy_meter", "imported"), used);
        let out = num(&s, "pv", "energy_meter", "exported") - given;
        assert!((100.0..=3500.0).contains(&out), "{out} Wh in an hour");
        // 20 L a minute for a quarter of each hour.
        let litres = num(&s, "gas", "gas_meter", "volume") - gas;
        assert!(litres > 0.0 && litres <= 1200.0, "{litres} L");
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn level_fades_and_toggle_flips() {
        let (mut s, _r) = sim();
        let dev = s
            .build(
                &DeviceSpec::new(DeviceType::DimmableLamp, "lamp", "Lamp", None),
                false,
                None,
            )
            .unwrap();
        s.add(dev).await;
        let key = s.by_id["lamp"];
        s.command(command(
            "lamp",
            "level",
            "set_level",
            json!({"level": 20, "transition": "PT2S"}),
        ))
        .unwrap();
        tokio::time::advance(Duration::from_millis(160)).await;
        s.fire();
        let d = &s.devices[&key];
        assert_eq!(d.values[d.idx("onoff", "on").unwrap()].data, Data::Bool(true));
        tokio::time::advance(Duration::from_millis(1000)).await;
        s.fire();
        let d = &s.devices[&key];
        let mid = d.values[d.idx("level", "level").unwrap()].num;
        assert!(mid < 80.0 && mid > 20.0, "{mid}");
        for _ in 0..10 {
            tokio::time::advance(Duration::from_millis(300)).await;
            s.fire();
        }
        let d = &s.devices[&key];
        assert_eq!(
            d.values[d.idx("level", "level").unwrap()].data,
            Data::Number(20.0)
        );
        s.command(command("lamp", "onoff", "toggle", json!({}))).unwrap();
        tokio::time::advance(Duration::from_millis(200)).await;
        s.fire();
        let d = &s.devices[&key];
        assert_eq!(d.values[d.idx("onoff", "on").unwrap()].data, Data::Bool(false));
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn motion_comes_and_clears() {
        let (mut s, _r) = sim();
        let dev = s
            .build(
                &DeviceSpec::new(DeviceType::MotionSensor, "pir", "PIR", None),
                false,
                None,
            )
            .unwrap();
        s.add(dev).await;
        let key = s.by_id["pir"];
        s.act(Action::Motion { dev: "pir".into() }, None).await.unwrap();
        let i = s.devices[&key].idx("occupancy", "occupied").unwrap();
        assert_eq!(s.devices[&key].values[i].data, Data::Bool(true));
        tokio::time::advance(Duration::from_secs(121)).await;
        s.fire();
        // A random motion may have come meanwhile; once it is quiet, it clears.
        tokio::time::advance(Duration::from_secs(121)).await;
        s.fire();
        let clear = s.devices[&key].clear_at;
        assert!(clear.is_none() || clear > Some(Instant::now() - Duration::from_secs(1)));
    }

    #[test]
    fn actions_read_from_options() {
        let o = |v: serde_json::Value| v.as_object().cloned().unwrap();
        assert_eq!(
            parse_action(Some(&o(json!({"action": "offline", "seconds": 30}))), Some("x")).unwrap(),
            Action::Offline {
                dev: Some("x".into()),
                seconds: Some(30.0),
                stay: false
            }
        );
        assert_eq!(
            parse_action(Some(&o(json!({"action": "online", "report": "read"}))), Some("x")).unwrap(),
            Action::Online {
                dev: Some("x".into()),
                report: Report::Read
            }
        );
        assert!(parse_action(Some(&o(json!({"action": "online", "report": "loud"}))), None).is_err());
        assert!(matches!(
            parse_action(Some(&o(json!({"action": "set", "device": "t", "capability": "temperature_measurement", "value": "temperature", "data": 25.5}))), None).unwrap(),
            Action::Set { data: Data::Number(n), .. } if n == 25.5
        ));
        assert!(parse_action(Some(&o(json!({"action": "press"}))), None).is_err());
        assert!(parse_action(Some(&o(json!({"action": "dance"}))), None).is_err());
        assert!(parse_action(None, None).is_err());
    }

    #[test]
    fn ids_are_made_unique() {
        let taken: HashSet<String> = ["desk_lamp".to_owned()].into();
        assert_eq!(unique_id("Desk lamp", &taken), "desk_lamp_2");
        assert_eq!(unique_id("Kuhinja", &taken), "kuhinja");
        assert_eq!(unique_id("gen 1", &taken), "d_gen_1");
    }

    #[test]
    fn generated_sensors_have_four_values() {
        let g = Generate {
            climate_sensors: 3,
            report_s: Some(10.0),
            rooms: Some(2),
            removed: vec!["gen_0002".into()],
        };
        let specs = generated(Some(&g));
        assert_eq!(
            specs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["gen_0001", "gen_0003"]
        );
        assert_eq!(specs[1].room.as_deref(), Some("Room 1"));
        assert_eq!(types::slots(&specs[0], &specs[0].id).len(), 4);
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn a_meter_reports_current_from_power_and_voltage() {
        let (mut s, _r) = sim();
        let dev = s
            .build(
                &DeviceSpec::new(DeviceType::PowerMeter, "meter", "Meter", None),
                false,
                None,
            )
            .unwrap();
        s.add(dev).await;
        for _ in 0..30 {
            tokio::time::advance(Duration::from_secs(10)).await;
            s.fire();
            let d = &s.devices[&s.by_id["meter"]];
            let num = |v: &str| d.values[d.idx("power_measurement", v).unwrap()].num;
            assert!((num("current") - num("power") / num("voltage")).abs() < 1e-9);
            assert!((120.0..=3500.0).contains(&num("power")));
        }
    }

    fn data(s: &Sim, id: &str, cap: &str, v: &str) -> Data {
        let d = &s.devices[&s.by_id[id]];
        d.values[d.idx(cap, v).unwrap()].data.clone()
    }

    fn text(s: &Sim, id: &str, cap: &str, v: &str) -> String {
        data(s, id, cap, v).as_str().unwrap_or_default().to_owned()
    }

    fn num(s: &Sim, id: &str, cap: &str, v: &str) -> f64 {
        let d = &s.devices[&s.by_id[id]];
        d.values[d.idx(cap, v).unwrap()].num
    }

    /// Moves the paused clock on in steps, handling what falls due.
    async fn pass(s: &mut Sim, secs: f64, step_s: f64) {
        let mut t = 0.0;
        while t < secs {
            tokio::time::advance(Duration::from_secs_f64(step_s)).await;
            s.fire();
            t += step_s;
        }
    }

    async fn with(s: &mut Sim, spec: DeviceSpec) {
        let dev = s.build(&spec, false, None).unwrap();
        s.add(dev).await;
    }

    fn input(v: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
        v.as_object().cloned().unwrap_or_default()
    }

    async fn flow(s: &mut Sim, flow: &str) -> homesm_protocol::SetupStep {
        s.setup_start(homesm_protocol::SetupStartParams::new(flow))
            .await
            .unwrap()
    }

    async fn flow_on(s: &mut Sim, flow: &str, network: &str) -> homesm_protocol::SetupStep {
        s.setup_start(homesm_protocol::SetupStartParams::new(flow).network(network))
            .await
            .unwrap()
    }

    /// Lets `secs` seconds pass, with the devices that join on the way.
    async fn pass_joining(s: &mut Sim, secs: u32) {
        for _ in 0..secs {
            tokio::time::advance(Duration::from_secs(1)).await;
            s.fire();
            while let Some(op) = s.joins.pop() {
                s.join(&op).await;
            }
        }
    }

    async fn answer(s: &mut Sim, flow_id: &str, v: serde_json::Value) -> homesm_protocol::Step {
        s.setup_step(homesm_protocol::SetupStepParams::new(flow_id, input(v)))
            .await
            .unwrap()
            .step
    }

    fn on_network(op: &str, kind: OperationKind, net: &str) -> OperationStartParams {
        let mut o = serde_json::Map::new();
        o.insert("network".into(), json!(net));
        OperationStartParams::new(op, kind).options(Some(o))
    }

    /// A Zigbee network stopped, still stopped when the module starts again,
    /// started and restarted: its devices offline and back, and while it is
    /// stopped commands, pairing windows and bringing a device back refused.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn a_network_is_stopped_stays_stopped_and_is_started_and_restarted() {
        use homesm_protocol::{Availability, NetworkState};
        let (mut s, _r) = sim();
        std::fs::create_dir_all(&s.dir).unwrap();
        let start = flow(&mut s, "zigbee").await;
        answer(&mut s, &start.flow_id, json!({"choice": "smhub"})).await;
        let mut spec = DeviceSpec::new(DeviceType::Plug, "zb_plug", "Plug", None);
        spec.network = Some("zigbee".into());
        s.add_listed(vec![spec]).await.unwrap();
        let key = s.by_id["zb_plug"];
        assert!(s.networks()[0].control);
        let err = s
            .operation(on_network("op_x", OperationKind::NetworkStop, "zigbee2"))
            .await
            .unwrap_err();
        assert_eq!(err.code, code::UNKNOWN_DEVICE, "a network it does not have");

        s.operation(on_network("op_stop", OperationKind::NetworkStop, "zigbee"))
            .await
            .unwrap();
        assert_eq!(s.home.stopped, ["zigbee"], "kept at once");
        assert_eq!(
            s.networks()[0].state,
            NetworkState::Running,
            "until it is stopped"
        );
        let err = s
            .operation(on_network("op_busy", OperationKind::NetworkStart, "zigbee"))
            .await
            .unwrap_err();
        assert_eq!(err.code, code::BUSY, "one change at a time");
        tokio::time::advance(Duration::from_millis(1100)).await;
        s.fire();
        let net = &s.networks()[0];
        assert_eq!(
            (net.state, net.radios[0].state),
            (NetworkState::Stopped, Some(NetworkState::Stopped))
        );
        assert_eq!(s.devices[&key].device.availability, Availability::Offline);
        let err = s
            .command(command("zb_plug", "onoff", "turn_on", json!({})))
            .unwrap_err();
        assert_eq!(err.code, code::NOT_READY);
        let pairing = OperationStartParams::new("op_pair", OperationKind::PairingWindow).duration_s(30);
        assert_eq!(s.operation(pairing).await.unwrap_err().code, code::NOT_READY);
        s.act(
            Action::Online {
                dev: Some("zb_plug".into()),
                report: Report::All,
            },
            None,
        )
        .await
        .unwrap();
        assert!(!s.devices[&key].online, "nothing answers on a stopped network");
        s.operation(on_network("op_again", OperationKind::NetworkStop, "zigbee"))
            .await
            .unwrap();
        assert!(s.done.contains_key("op_again"), "stopped already: done at once");

        // The module starts again: the network is still stopped, its plug offline.
        let (notifier, _r2, _runner) = homesm_modkit::start(crate::info());
        let mut again = Sim::new(&s.dir, notifier);
        again.start().await;
        assert_eq!(again.networks()[0].state, NetworkState::Stopped);
        let plug = &again.devices[&again.by_id["zb_plug"]];
        assert!(!plug.online && plug.device.availability == Availability::Offline);

        // Started: starting for a moment, then running with its plug back.
        s.operation(on_network("op_start", OperationKind::NetworkStart, "zigbee"))
            .await
            .unwrap();
        assert!(s.home.stopped.is_empty());
        assert_eq!(s.networks()[0].state, NetworkState::Starting);
        tokio::time::advance(Duration::from_millis(2100)).await;
        s.fire();
        assert_eq!(s.networks()[0].state, NetworkState::Running);
        assert!(s.devices[&key].online);
        s.operation(on_network("op_start2", OperationKind::NetworkStart, "zigbee"))
            .await
            .unwrap();
        assert!(s.done.contains_key("op_start2"), "running already: done at once");

        // Restarted: its devices are away while it starts again.
        s.operation(on_network("op_restart", OperationKind::NetworkRestart, "zigbee"))
            .await
            .unwrap();
        assert_eq!(s.networks()[0].state, NetworkState::Starting);
        assert!(!s.devices[&key].online);
        tokio::time::advance(Duration::from_millis(2100)).await;
        s.fire();
        assert_eq!(s.networks()[0].state, NetworkState::Running);
        assert!(s.devices[&key].online);
        assert!(s.home.stopped.is_empty());
        let _ = std::fs::remove_dir_all(&s.dir);
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn a_broken_device_gets_a_new_one_of_its_kind_that_takes_over_its_name_and_room() {
        let (mut s, _r) = sim();
        let mut spec = DeviceSpec::new(DeviceType::Plug, "hall_plug", "Hall plug", Some("Hall"));
        spec.network = Some("zigbee".into());
        s.add_listed(vec![spec]).await.unwrap();
        let text = s
            .act(
                Action::Replacement {
                    dev: "hall_plug".into(),
                    ty: None,
                },
                None,
            )
            .await
            .unwrap()
            .unwrap();
        assert!(text.contains("hall_plug_new"), "{text}");
        assert!(!s.devices[&s.by_id["hall_plug"]].online);
        let new = &s.devices[&s.by_id["hall_plug_new"]];
        assert_eq!(new.spec.ty, DeviceType::Plug);
        assert_eq!(new.spec.network.as_deref(), Some("zigbee"));
        assert_eq!(
            (new.spec.label.as_deref(), new.spec.room.as_deref()),
            (None, None)
        );
        // Another kind on request; generated sensors are not replaced.
        let other = parse_action(
            json!({"action": "replacement", "type": "white_lamp"}).as_object(),
            Some("hall_plug"),
        )
        .unwrap();
        assert!(matches!(
            other,
            Action::Replacement {
                ty: Some(DeviceType::WhiteLamp),
                ..
            }
        ));
        assert!(parse_action(json!({"action": "replacement"}).as_object(), None).is_err());
        // The core says the new one took its place: it carries over the name and room.
        s.replaced("hall_plug", "hall_plug_new").unwrap();
        let new = &s.devices[&s.by_id["hall_plug_new"]];
        assert_eq!(
            (new.spec.label.as_deref(), new.spec.room.as_deref()),
            (Some("Hall plug"), Some("Hall"))
        );
        let listed = s.home.devices.iter().find(|d| d.id == "hall_plug_new").unwrap();
        assert_eq!(listed.room.as_deref(), Some("Hall"));
        assert_eq!(
            s.replaced("nope", "hall_plug_new").unwrap_err().code,
            code::UNKNOWN_DEVICE
        );
        s.remove("hall_plug").unwrap();
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn a_households_networks_have_a_homes_own_names() {
        let (mut s, _r) = sim();
        let start = flow(&mut s, "zigbee").await;
        answer(&mut s, &start.flow_id, json!({"choice": "smhub"})).await;
        s.home.bluetooth = vec!["hub_proxy".into(), "proxy".into()];
        let names = |s: &Sim| -> Vec<String> {
            let nets = s.networks();
            nets.iter()
                .flat_map(|n| {
                    n.title
                        .iter()
                        .cloned()
                        .chain(n.radios.iter().map(|r| r.title.clone()))
                })
                .collect()
        };
        assert!(
            names(&s).iter().all(|n| n.to_lowercase().contains("simulated")),
            "{:?}",
            names(&s)
        );
        s.home.house = Some(serde_json::from_value(json!({"homes": {}})).unwrap());
        assert_eq!(
            names(&s),
            [
                "Zigbee network",
                "SMHUB radio 1 (TI CC2652P)",
                "Bluetooth",
                "The SMHUB's own Bluetooth proxy",
                "Hall proxy (ESPHome)"
            ]
        );
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn a_zigbee_network_is_set_up_and_devices_join_its_pairing_window() {
        use homesm_protocol::StepKind;
        let (mut s, _r) = sim();
        let pairing = OperationStartParams::new("op_pair", OperationKind::PairingWindow).duration_s(30);
        assert!(s.operation(pairing.clone()).await.is_err(), "no network yet");
        assert!(s.networks().is_empty());

        let start = flow(&mut s, "zigbee").await;
        assert_eq!(start.step.kind, StepKind::Choice);
        let done = answer(&mut s, &start.flow_id, json!({"choice": "smhub"})).await;
        assert_eq!(done.kind, StepKind::Done, "{done:?}");
        let nets = s.networks();
        assert_eq!(nets.len(), 1);
        assert_eq!(nets[0].kind.as_deref(), Some("zigbee"));
        assert_eq!(nets[0].channel, Some(20));
        assert!(nets[0].pairing);

        s.operation(pairing).await.unwrap();
        assert!(s.is_pairing("op_pair"));
        pass_joining(&mut s, 31).await;
        let joined: Vec<&str> = s
            .devices
            .values()
            .filter(|d| d.device.network.as_deref() == Some("zigbee"))
            .map(|d| d.id.as_str())
            .collect();
        assert_eq!(joined.len(), 3, "{joined:?}");
        assert!(s.pairing.is_none(), "the window closed after 30 s");
        assert_eq!(s.networks()[0].devices, Some(3));

        // The network's own conversation changes its channel, then removes it with its devices.
        let menu = flow_on(&mut s, "zigbee", "zigbee").await;
        assert_eq!(menu.step.kind, StepKind::Choice);
        let form = answer(&mut s, &menu.flow_id, json!({"choice": "channel"})).await;
        assert_eq!(form.kind, StepKind::Form);
        answer(&mut s, &menu.flow_id, json!({"channel": 25})).await;
        assert_eq!(s.networks()[0].channel, Some(25));
        // Its best channel, found and set at once, then found where it is.
        assert_eq!(s.networks()[0].setup, ["zigbee", "channel"]);
        let best = flow_on(&mut s, "channel", "zigbee").await;
        assert_eq!(best.step.kind, StepKind::Done, "{best:?}");
        assert_eq!(s.networks()[0].channel, Some(15));
        let again = flow_on(&mut s, "channel", "zigbee").await;
        assert!(again.step.title.contains("already"), "{again:?}");
        assert_eq!(
            flow_on(&mut s, "channel", "nowhere").await.step.kind,
            StepKind::Error
        );
        let menu = flow_on(&mut s, "zigbee", "zigbee").await;
        answer(&mut s, &menu.flow_id, json!({"choice": "remove"})).await;
        answer(&mut s, &menu.flow_id, json!({"sure": true})).await;
        assert!(s.networks().is_empty());
        assert!(s.devices.values().all(|d| d.device.network.is_none()));
    }

    /// A second Zigbee network on another radio: plugs of one model without
    /// names join it, a window needs the network named, and a device already
    /// on it joins again in the next window.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn two_zigbee_networks_each_with_its_own_devices() {
        use homesm_protocol::{Availability, StepKind};
        let (mut s, _r) = sim();
        let first = flow(&mut s, "zigbee").await;
        answer(&mut s, &first.flow_id, json!({"choice": "smhub"})).await;
        let second = flow(&mut s, "zigbee").await;
        let radios: Vec<String> = second
            .step
            .choices
            .clone()
            .unwrap()
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert!(!radios.contains(&"smhub".to_owned()), "{radios:?}");
        let done = answer(&mut s, &second.flow_id, json!({"choice": "ultima"})).await;
        assert_eq!(done.kind, StepKind::Done);
        let nets = s.networks();
        assert_eq!(
            nets.iter()
                .map(|n| (n.id.as_str(), n.radios[0].id.as_str()))
                .collect::<Vec<_>>(),
            [("zigbee", "smhub"), ("zigbee2", "ultima")]
        );
        assert_eq!(
            flow(&mut s, "zigbee").await.step.kind,
            StepKind::Done,
            "two at most"
        );
        assert_eq!(
            flow_on(&mut s, "zigbee", "zigbee2").await.step.kind,
            StepKind::Choice
        );

        let open = |op: &str, net: Option<&str>| {
            let mut o = serde_json::Map::new();
            if let Some(n) = net {
                o.insert("network".into(), json!(n));
            }
            OperationStartParams::new(op, OperationKind::PairingWindow)
                .duration_s(30)
                .options(Some(o).filter(|o| !o.is_empty()))
        };
        assert!(s.operation(open("op_a", None)).await.is_err(), "which network?");
        s.operation(open("op_b", Some("zigbee2"))).await.unwrap();
        pass_joining(&mut s, 31).await;
        let plugs: Vec<&SimDevice> = s
            .devices
            .values()
            .filter(|d| d.device.network.as_deref() == Some("zigbee2"))
            .collect();
        assert_eq!(plugs.len(), 3);
        for d in &plugs {
            assert_eq!(d.device.parts[0].label, None, "no name of its own");
            assert!(
                d.device.parts[0]
                    .capabilities
                    .iter()
                    .any(|c| c.capability == "identify")
            );
            assert!(d.device.identifiers.iter().any(|i| i.scheme == "zigbee_ieee"));
        }
        assert_eq!(s.networks()[1].devices, Some(3));
        assert_eq!(s.networks()[0].devices, Some(0));

        // The next window: one of them joins again first, offline for a moment.
        s.operation(open("op_c", Some("zigbee2"))).await.unwrap();
        let again = s.pairing.as_ref().unwrap().again.clone().unwrap();
        pass_joining(&mut s, 5).await;
        let key = s.by_id[&again];
        assert_eq!(s.devices[&key].device.availability, Availability::Offline);
        assert!(s.devices[&key].device.left_at.is_some(), "it says it left");
        pass_joining(&mut s, 3).await;
        assert_eq!(s.devices[&key].device.availability, Availability::Online);
        assert!(s.devices[&key].device.left_at.is_none());
        assert!(
            s.devices[&key].device.joined_at.is_some(),
            "it says it joined again"
        );
        pass_joining(&mut s, 23).await;
        let on = s
            .devices
            .values()
            .filter(|d| d.device.network.as_deref() == Some("zigbee2"))
            .count();
        assert_eq!(on, 5, "the one that joined again is not a new device");

        // One that left (a fault) joins again first in the next window.
        let gone = s.by_id[&again];
        s.leave(gone);
        assert!(s.devices[&gone].device.left_at.is_some());
        s.operation(open("op_d", Some("zigbee2"))).await.unwrap();
        pass_joining(&mut s, 5).await;
        assert_eq!(s.devices[&gone].device.availability, Availability::Online);
        assert!(s.devices[&gone].device.left_at.is_none());
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn bluetooth_is_heard_once_something_listens() {
        use homesm_protocol::StepKind;
        let (mut s, _r) = sim();
        assert_eq!(flow(&mut s, "bluetooth_add").await.step.kind, StepKind::Error);
        let listen = flow(&mut s, "bluetooth").await;
        let done = answer(&mut s, &listen.flow_id, json!({"choice": "hub_proxy"})).await;
        assert_eq!(done.kind, StepKind::Done);
        let net = &s.networks()[0];
        assert_eq!(net.kind.as_deref(), Some("bluetooth"));
        assert_eq!(net.radios.len(), 1);

        let add = flow(&mut s, "bluetooth_add").await;
        let first = add.step.choices.as_ref().unwrap()[0].id.clone();
        assert_eq!(
            answer(&mut s, &add.flow_id, json!({"choice": first})).await.kind,
            StepKind::Done
        );
        let dev = s.devices.values().find(|d| d.id == first).unwrap();
        assert_eq!(dev.device.network.as_deref(), Some("bluetooth"));
        assert_eq!(s.networks()[0].devices, Some(1));

        // Found on the home network, with an entry for an address.
        let lan = flow(&mut s, "lan").await;
        let choices = lan.step.choices.unwrap();
        assert_eq!(choices.last().unwrap().id, "address");
        assert_eq!(
            answer(&mut s, &lan.flow_id, json!({"choice": "wifi_plug"}))
                .await
                .kind,
            StepKind::Done
        );
        assert!(s.by_id.contains_key("wifi_plug"));
    }

    /// The home network's search lists a bulb too old for the simulation,
    /// which is refused with an error step that names it; a device made too
    /// old by the faults flow is reported so, not read and its commands
    /// refused, until it is new enough again.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn a_device_too_old_is_listed_refused_and_not_used() {
        use homesm_protocol::StepKind;
        let (mut s, _r) = sim();
        let lan = flow(&mut s, "lan").await;
        let choices = lan.step.choices.clone().unwrap();
        assert_eq!(choices.last().unwrap().id, "address");
        let old = choices.iter().find(|c| c.id == "wifi_old_bulb").unwrap();
        let need = old.firmware_required.as_deref().unwrap();
        assert_eq!(
            (need.version.as_str(), need.installed.as_deref()),
            ("v2.0.0", Some("v1.4.2"))
        );
        assert!(
            choices
                .iter()
                .filter(|c| c.id != "wifi_old_bulb")
                .all(|c| c.firmware_required.is_none())
        );
        let refused = answer(&mut s, &lan.flow_id, json!({"choice": "wifi_old_bulb"})).await;
        assert_eq!(refused.kind, StepKind::Error);
        let named = refused.firmware_required.as_deref().unwrap();
        assert_eq!(
            (named.name.as_deref(), named.model.as_deref()),
            (Some("Old Wi-Fi bulb"), Some("Simulated bulb B1"))
        );
        assert!(!s.by_id.contains_key("wifi_old_bulb"), "it is not added");

        with(&mut s, DeviceSpec::new(DeviceType::Plug, "plug", "Plug", None)).await;
        let faults = flow(&mut s, "faults").await;
        let pick = answer(&mut s, &faults.flow_id, json!({"choice": "too_old"})).await;
        assert!(pick.choices.unwrap().iter().any(|c| c.id == "plug"));
        let done = answer(&mut s, &faults.flow_id, json!({"choice": "plug"})).await;
        assert_eq!(done.kind, StepKind::Done);
        let key = s.by_id["plug"];
        assert!(s.devices[&key].device.firmware_required.is_some());
        let refused = s
            .command(command("plug", "onoff", "turn_on", json!({})))
            .unwrap_err();
        assert_eq!(refused.code, code::NOT_READY);
        let faults = flow(&mut s, "faults").await;
        answer(&mut s, &faults.flow_id, json!({"choice": "new_enough"})).await;
        let done = answer(&mut s, &faults.flow_id, json!({"choice": "plug"})).await;
        assert_eq!(done.kind, StepKind::Done);
        assert!(s.devices[&key].device.firmware_required.is_none());
        s.command(command("plug", "onoff", "turn_on", json!({}))).unwrap();
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn a_blind_travels_reports_as_it_goes_and_stops() {
        let (mut s, _r) = sim();
        with(&mut s, DeviceSpec::new(DeviceType::Blind, "blind", "Blind", None)).await;
        assert_eq!(num(&s, "blind", "window_covering", "position"), 100.0);
        s.command(command("blind", "window_covering", "close", json!({})))
            .unwrap();
        pass(&mut s, 0.2, 0.2).await;
        assert_eq!(text(&s, "blind", "window_covering", "moving"), "closing");
        pass(&mut s, 3.0, 1.0).await;
        let pos = num(&s, "blind", "window_covering", "position");
        assert!((65.0..=75.0).contains(&pos), "about 10 % a second: {pos}");
        pass(&mut s, 8.0, 1.0).await;
        assert_eq!(num(&s, "blind", "window_covering", "position"), 0.0);
        assert_eq!(text(&s, "blind", "window_covering", "moving"), "stopped");
        // Up towards 80 %, then stopped where it is.
        s.command(command(
            "blind",
            "window_covering",
            "set_position",
            json!({"position": 80}),
        ))
        .unwrap();
        pass(&mut s, 3.2, 1.0).await;
        assert_eq!(text(&s, "blind", "window_covering", "moving"), "opening");
        s.command(command("blind", "window_covering", "stop", json!({})))
            .unwrap();
        pass(&mut s, 0.2, 0.2).await;
        let pos = num(&s, "blind", "window_covering", "position");
        assert!((25.0..=40.0).contains(&pos), "{pos}");
        assert_eq!(text(&s, "blind", "window_covering", "moving"), "stopped");
        pass(&mut s, 10.0, 1.0).await;
        assert_eq!(num(&s, "blind", "window_covering", "position"), pos);
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn a_radiator_valve_heats_the_room_to_its_setpoint() {
        let (mut s, _r) = sim();
        with(
            &mut s,
            DeviceSpec::new(DeviceType::RadiatorValve, "rad", "Radiator", None),
        )
        .await;
        assert_eq!(text(&s, "rad", "thermostat", "mode"), "heat");
        assert_eq!(text(&s, "rad", "thermostat", "action"), "heating");
        let start = num(&s, "rad", "temperature_measurement", "temperature");
        pass(&mut s, 1800.0, 60.0).await;
        let warmer = num(&s, "rad", "temperature_measurement", "temperature");
        assert!(warmer > start + 1.0, "{start} -> {warmer}");
        pass(&mut s, 1800.0, 60.0).await;
        let t = num(&s, "rad", "temperature_measurement", "temperature");
        assert!((20.6..=21.3).contains(&t), "kept near 21: {t}");
        // Off stops the heating at once; a mode it does not have is refused.
        s.command(command("rad", "thermostat", "set_mode", json!({"mode": "off"})))
            .unwrap();
        pass(&mut s, 0.2, 0.2).await;
        assert_eq!(text(&s, "rad", "thermostat", "action"), "idle");
        let e = s
            .command(command("rad", "thermostat", "set_mode", json!({"mode": "cool"})))
            .unwrap_err();
        assert_eq!(e.code, code::INVALID_ARGUMENTS);
        let e = s
            .command(command(
                "rad",
                "thermostat",
                "set_setpoint",
                json!({"setpoint": 31}),
            ))
            .unwrap_err();
        assert_eq!(e.code, code::INVALID_ARGUMENTS);
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn an_air_conditioner_cools_with_its_fan() {
        let (mut s, _r) = sim();
        with(
            &mut s,
            DeviceSpec::new(DeviceType::AirConditioner, "ac", "AC", None),
        )
        .await;
        assert_eq!(
            text(&s, "ac", "thermostat", "action"),
            "idle",
            "off until turned on"
        );
        s.command(command("ac", "fan", "set_mode", json!({"mode": "high"})))
            .unwrap();
        pass(&mut s, 0.2, 0.2).await;
        assert_eq!(data(&s, "ac", "onoff", "on"), Data::Bool(true));
        assert_eq!(num(&s, "ac", "fan", "speed"), 100.0);
        assert_eq!(text(&s, "ac", "thermostat", "action"), "cooling");
        let start = num(&s, "ac", "temperature_measurement", "temperature");
        pass(&mut s, 1200.0, 60.0).await;
        assert!(num(&s, "ac", "temperature_measurement", "temperature") < start - 0.5);
        s.command(command(
            "ac",
            "thermostat",
            "set_mode",
            json!({"mode": "fan_only"}),
        ))
        .unwrap();
        pass(&mut s, 0.2, 0.2).await;
        assert_eq!(text(&s, "ac", "thermostat", "action"), "fan");
        s.command(command("ac", "fan", "set_speed", json!({"speed": 30})))
            .unwrap();
        pass(&mut s, 0.2, 0.2).await;
        assert_eq!(text(&s, "ac", "fan", "mode"), "low");
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn an_alarm_panel_arms_after_its_exit_delay_and_goes_off() {
        let (mut s, _r) = sim();
        let mut spec = DeviceSpec::new(DeviceType::AlarmPanel, "alarm", "Alarm", None);
        spec.exit_delay_s = Some(5.0);
        with(&mut s, spec).await;
        s.command(command(
            "alarm",
            "alarm_panel",
            "arm",
            json!({"mode": "armed_away"}),
        ))
        .unwrap();
        pass(&mut s, 0.2, 0.2).await;
        assert_eq!(text(&s, "alarm", "alarm_panel", "state"), "arming");
        pass(&mut s, 5.0, 1.0).await;
        assert_eq!(text(&s, "alarm", "alarm_panel", "state"), "armed_away");
        s.act(Action::Trigger { dev: "alarm".into() }, None)
            .await
            .unwrap();
        assert_eq!(text(&s, "alarm", "alarm_panel", "state"), "triggered");
        s.command(command("alarm", "alarm_panel", "disarm", json!({})))
            .unwrap();
        pass(&mut s, 0.2, 0.2).await;
        assert_eq!(text(&s, "alarm", "alarm_panel", "state"), "disarmed");
        // Disarming while it arms ends the arming.
        s.command(command(
            "alarm",
            "alarm_panel",
            "arm",
            json!({"mode": "armed_night"}),
        ))
        .unwrap();
        pass(&mut s, 1.0, 1.0).await;
        s.command(command("alarm", "alarm_panel", "disarm", json!({})))
            .unwrap();
        pass(&mut s, 10.0, 1.0).await;
        assert_eq!(text(&s, "alarm", "alarm_panel", "state"), "disarmed");
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn a_robot_vacuum_cleans_returns_and_charges() {
        let (mut s, _r) = sim();
        let mut spec = DeviceSpec::new(DeviceType::RobotVacuum, "vac", "Vacuum", None);
        spec.clean_min = Some(2.0);
        with(&mut s, spec).await;
        assert_eq!(text(&s, "vac", "vacuum", "state"), "docked");
        s.command(command("vac", "vacuum", "start", json!({}))).unwrap();
        pass(&mut s, 60.2, 1.0).await;
        assert_eq!(text(&s, "vac", "vacuum", "state"), "cleaning");
        pass(&mut s, 61.0, 1.0).await;
        assert_eq!(text(&s, "vac", "vacuum", "state"), "returning");
        let low = num(&s, "vac", "battery", "level");
        assert!(low < 97.0, "{low}");
        pass(&mut s, 31.0, 1.0).await;
        assert_eq!(text(&s, "vac", "vacuum", "state"), "docked");
        pass(&mut s, 180.0, 60.0).await;
        assert!(num(&s, "vac", "battery", "level") > low);
        // Paused part way, it resumes for the time that was left.
        s.command(command("vac", "vacuum", "start", json!({}))).unwrap();
        pass(&mut s, 30.0, 1.0).await;
        s.command(command("vac", "vacuum", "pause", json!({}))).unwrap();
        pass(&mut s, 0.2, 0.2).await;
        pass(&mut s, 600.0, 60.0).await;
        assert_eq!(text(&s, "vac", "vacuum", "state"), "paused");
        s.command(command("vac", "vacuum", "start", json!({}))).unwrap();
        pass(&mut s, 92.0, 1.0).await;
        assert_eq!(text(&s, "vac", "vacuum", "state"), "returning");
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn the_air_clears_while_the_purifier_runs() {
        let (mut s, _r) = sim();
        with(
            &mut s,
            DeviceSpec::new(DeviceType::AirPurifier, "pur", "Purifier", None),
        )
        .await;
        assert_eq!(text(&s, "pur", "air_quality", "level"), "fair");
        s.command(command("pur", "onoff", "turn_on", json!({}))).unwrap();
        pass(&mut s, 1800.0, 60.0).await;
        assert!(num(&s, "pur", "pm25_measurement", "pm25") < 8.0);
        assert_eq!(text(&s, "pur", "air_quality", "level"), "good");
        s.command(command("pur", "onoff", "turn_off", json!({}))).unwrap();
        pass(&mut s, 3600.0, 60.0).await;
        assert!(num(&s, "pur", "pm25_measurement", "pm25") > 10.0);
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn an_air_quality_sensor_keeps_its_values_together() {
        let (mut s, _r) = sim();
        with(
            &mut s,
            DeviceSpec::new(DeviceType::AirQualitySensor, "aq", "Air", None),
        )
        .await;
        pass(&mut s, 600.0, 60.0).await;
        let pm25 = num(&s, "aq", "pm25_measurement", "pm25");
        assert!((num(&s, "aq", "pm10_measurement", "pm10") - pm25 * 1.35).abs() < 1e-9);
        let co2 = num(&s, "aq", "co2_measurement", "co2");
        assert!((400.0..=1400.0).contains(&co2), "{co2}");
        let p = num(&s, "aq", "pressure_measurement", "pressure");
        assert!((1005.0..=1025.0).contains(&p));
        s.act(
            Action::Set {
                dev: "aq".into(),
                capability: "co2_measurement".into(),
                value: "co2".into(),
                data: Data::Number(2500.0),
                hold_s: None,
            },
            None,
        )
        .await
        .unwrap();
        assert_eq!(text(&s, "aq", "air_quality", "level"), "very_poor");
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn a_speaker_plays_an_address_and_stays_on_it() {
        let (mut s, _r) = sim();
        with(
            &mut s,
            DeviceSpec::new(DeviceType::Speaker, "spk", "Speaker", None),
        )
        .await;
        with(&mut s, DeviceSpec::new(DeviceType::Radio, "radio", "Radio", None)).await;
        s.command(command("spk", "media_playback", "play", json!({})))
            .unwrap();
        pass(&mut s, 100.0, 1.0).await;
        s.command(command("radio", "radio_station", "tune", json!({})))
            .unwrap();
        pass(&mut s, 0.2, 0.2).await;
        let url = text(&s, "radio", "radio_station", "url");
        assert_eq!(url, "http://radio.example.org/stream.mp3");
        s.command(command("spk", "media_playback", "play_url", json!({"url": url})))
            .unwrap();
        pass(&mut s, 0.2, 0.2).await;
        assert_eq!(text(&s, "spk", "media_playback", "state"), "playing");
        assert_eq!(text(&s, "spk", "media_playback", "title"), url);
        pass(&mut s, 400.0, 1.0).await;
        assert_eq!(
            text(&s, "spk", "media_playback", "title"),
            url,
            "a stream does not move on"
        );
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn a_speaker_plays_and_moves_on_and_a_tv_switches_channels() {
        let (mut s, _r) = sim();
        with(
            &mut s,
            DeviceSpec::new(DeviceType::Speaker, "spk", "Speaker", None),
        )
        .await;
        with(&mut s, DeviceSpec::new(DeviceType::Tv, "tv", "TV", None)).await;
        s.command(command("spk", "media_playback", "play", json!({})))
            .unwrap();
        s.command(command("tv", "onoff", "turn_on", json!({}))).unwrap();
        pass(&mut s, 0.2, 0.2).await;
        assert_eq!(text(&s, "spk", "media_playback", "state"), "playing");
        assert_eq!(text(&s, "spk", "media_playback", "title"), "Morning Light");
        assert_eq!(text(&s, "tv", "media_playback", "title"), "Channel 1: News");
        pass(&mut s, 211.0, 1.0).await;
        assert_eq!(text(&s, "spk", "media_playback", "title"), "Paper Boats");
        assert_eq!(text(&s, "tv", "media_playback", "title"), "Channel 1: News");
        s.command(command("tv", "media_playback", "next", json!({})))
            .unwrap();
        s.command(command("spk", "volume", "mute", json!({"muted": true})))
            .unwrap();
        pass(&mut s, 0.2, 0.2).await;
        assert_eq!(text(&s, "tv", "media_playback", "title"), "Channel 2: Weather");
        assert_eq!(data(&s, "spk", "volume", "muted"), Data::Bool(true));
        s.command(command("tv", "onoff", "turn_off", json!({}))).unwrap();
        s.command(command("spk", "media_playback", "pause", json!({})))
            .unwrap();
        pass(&mut s, 400.0, 10.0).await;
        assert_eq!(text(&s, "tv", "media_playback", "state"), "off");
        assert_eq!(text(&s, "spk", "media_playback", "title"), "Paper Boats");
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn sirens_valves_locks_and_smoke() {
        let (mut s, _r) = sim();
        with(&mut s, DeviceSpec::new(DeviceType::Siren, "siren", "Siren", None)).await;
        with(
            &mut s,
            DeviceSpec::new(DeviceType::WaterValve, "valve", "Valve", None),
        )
        .await;
        let mut lock = DeviceSpec::new(DeviceType::DoorLock, "lock", "Lock", None);
        lock.jam_chance = Some(1.0);
        with(&mut s, lock).await;
        with(
            &mut s,
            DeviceSpec::new(DeviceType::SmokeAlarm, "smoke", "Smoke", None),
        )
        .await;
        s.command(command("siren", "siren", "start", json!({"duration": "PT10S"})))
            .unwrap();
        s.command(command("valve", "valve", "close", json!({}))).unwrap();
        s.command(command("lock", "lock", "unlock", json!({}))).unwrap();
        pass(&mut s, 0.2, 0.2).await;
        assert_eq!(data(&s, "siren", "siren", "active"), Data::Bool(true));
        assert_eq!(text(&s, "valve", "valve", "state"), "closing");
        pass(&mut s, 1.2, 1.2).await;
        assert_eq!(text(&s, "lock", "lock", "state"), "jammed");
        pass(&mut s, 10.0, 1.0).await;
        assert_eq!(data(&s, "siren", "siren", "active"), Data::Bool(false));
        assert_eq!(text(&s, "valve", "valve", "state"), "closed");
        assert_eq!(num(&s, "valve", "valve", "level"), 0.0);
        assert_eq!(data(&s, "smoke", "smoke", "detected"), Data::Bool(false));
        s.act(
            Action::Set {
                dev: "smoke".into(),
                capability: "smoke".into(),
                value: "detected".into(),
                data: Data::Bool(true),
                hold_s: None,
            },
            None,
        )
        .await
        .unwrap();
        assert_eq!(data(&s, "smoke", "smoke", "detected"), Data::Bool(true));
    }

    #[test]
    fn a_restart_ends_work_that_was_under_way() {
        let (mut s, _r) = sim();
        let saved: BTreeMap<String, Data> = [
            ("window_covering.moving", "closing"),
            ("vacuum.state", "cleaning"),
            ("alarm_panel.state", "arming"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), Data::Text(v.into())))
        .collect();
        let check = |s: &mut Sim, ty: DeviceType, cap: &str, val: &str, want: &str| {
            let d = s
                .build(&DeviceSpec::new(ty, "d", "D", None), false, Some(&saved))
                .unwrap();
            assert_eq!(d.values[d.idx(cap, val).unwrap()].data, Data::Text(want.into()));
        };
        check(&mut s, DeviceType::Blind, "window_covering", "moving", "stopped");
        check(&mut s, DeviceType::RobotVacuum, "vacuum", "state", "docked");
        check(&mut s, DeviceType::AlarmPanel, "alarm_panel", "state", "disarmed");
    }
}
