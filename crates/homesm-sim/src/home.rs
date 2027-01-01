//! The simulated home as a file: `home.yaml` in the module's data folder
//! (format 1, described in `docs/development/simulated-module.md`), and the
//! demo home the `demo` flow writes.

use std::collections::BTreeMap;
use std::path::Path;

use homesm_base::Data;
use serde::{Deserialize, Serialize};

use crate::types::DeviceType;

/// The file's format number.
pub const FORMAT: u32 = 1;
/// Devices listed in the file, at most.
pub const MAX_LISTED: usize = 1_000;
/// Generated sensors, at most.
pub const MAX_GENERATED: u32 = 1_000;
/// The longest label and room name, in characters (the protocol's limits).
pub const MAX_LABEL: usize = 60;
pub const MAX_ROOM: usize = 100;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HomeFile {
    pub format: u32,
    /// Where the home is, for the sun and the time of day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<Place>,
    /// The home's time zone, for `times`: an IANA name. Left out, it is the
    /// house's, and UTC without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_zone: Option<String>,
    /// Makes the random behaviours repeat from run to run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    /// The households the devices are in, whose days, powers and weather
    /// they show (`homesm-house`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub house: Option<HouseSpec>,
    /// Seconds a change by a person or a scene stays where the household or
    /// a plan leads (default 900): then they lead again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_holds_s: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<DeviceSpec>,
    /// Sensors made by number, for measurements.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generate: Option<Generate>,
    /// The simulated Zigbee network, once it is set up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zigbee: Option<ZigbeeNet>,
    /// The second simulated Zigbee network, on another radio.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zigbee2: Option<ZigbeeNet>,
    /// What listens for simulated Bluetooth devices: `adapter`,
    /// `hub_proxy`, `proxy`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bluetooth: Vec<String>,
    /// The networks a person stopped (`zigbee`, `zigbee2`, `bluetooth`):
    /// they stay stopped until started.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stopped: Vec<String>,
}

impl Default for HomeFile {
    fn default() -> Self {
        HomeFile {
            format: FORMAT,
            place: None,
            time_zone: None,
            seed: None,
            house: None,
            command_holds_s: None,
            devices: Vec::new(),
            generate: None,
            zigbee: None,
            zigbee2: None,
            bluetooth: Vec::new(),
            stopped: Vec::new(),
        }
    }
}

/// A simulated Zigbee network: the radio it runs on (`smhub`, `usb` or
/// `ultima`) and its channel (11 to 26).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ZigbeeNet {
    pub radio: String,
    pub channel: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Place {
    pub latitude: f64,
    pub longitude: f64,
}

impl Default for Place {
    /// London.
    fn default() -> Self {
        Place {
            latitude: 51.51,
            longitude: -0.13,
        }
    }
}

/// The households of the file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HouseSpec {
    /// When the households were made, RFC 3339: their "yesterday" is counted
    /// from here. Left out, the module writes its first start here, so that
    /// every total goes on after a restart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub made: Option<String>,
    /// By kind: `family`, `flat`, `cabin`, `studio`.
    pub homes: BTreeMap<String, HouseHome>,
}

/// Which devices are in a household, and what those are whose type does not say it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HouseHome {
    /// What the ids of its devices begin with; without one, it has every
    /// device no other household has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    /// What a device measures or runs, by its id: a load of the household
    /// (`kettle`, `desk`, `freezer`) or `outdoor`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub roles: BTreeMap<String, String>,
}

/// What a value becomes at a time of the day.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimeSpec {
    /// `18:30`, `sunset`, a moment of the household's day (`wake`,
    /// `dinner`), each with an offset if wanted: `sunset-00:20`.
    pub at: String,
    pub to: Data,
    /// The days it is for: `mon` to `sun`, `school`, `no_school`, `work`,
    /// `free`; and how it is at that time: `up`, `empty`, `dark`. A comma is
    /// or, a plus is and. Every day when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
    /// How many minutes earlier or later at most, another number each day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jitter_min: Option<f64>,
    /// Seconds until the value goes back to what it was before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub for_s: Option<f64>,
}

/// When a sensor of motion, people or air in a household has someone near.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Senses {
    /// While someone is there and up: the default in a household.
    Up,
    /// While they sleep: a bedroom's.
    Asleep,
    /// While anyone is there, up or asleep.
    Home,
}

/// One view by day, by night, and both in winter; one that is missing falls
/// back to the nearest there is.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pictures {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub night: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub winter_day: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub winter_night: Option<String>,
    /// For an occasion: whose coming it shows by itself, someone who visits
    /// the household (`vera`), from just before they are at the door.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visit: Option<String>,
}

impl Pictures {
    /// The file for the light and the season: the same light first, then
    /// the same season.
    pub fn pick(&self, dark: bool, winter: bool) -> Option<&str> {
        let [same, light, season, other] = match (dark, winter) {
            (false, false) => [&self.day, &self.winter_day, &self.night, &self.winter_night],
            (false, true) => [&self.winter_day, &self.day, &self.winter_night, &self.night],
            (true, false) => [&self.night, &self.winter_night, &self.day, &self.winter_day],
            (true, true) => [&self.winter_night, &self.night, &self.winter_day, &self.day],
        };
        same.as_deref()
            .or(light.as_deref())
            .or(season.as_deref())
            .or(other.as_deref())
    }

    /// Every file it names.
    pub fn files(&self) -> impl Iterator<Item = &String> {
        [&self.day, &self.night, &self.winter_day, &self.winter_night]
            .into_iter()
            .flatten()
    }
}

/// What a language model says to the questions that have all of the words
/// `asked`, the next of `say` each time.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplySpec {
    /// One word or two; left out in the last group, for every other question.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asked: Vec<String>,
    /// The texts; `{high}`, `{low}` and `{weather}` are the household's today.
    pub say: Vec<String>,
}

/// A track a player plays, with who made it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Song {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Generate {
    /// How many temperature and humidity sensors (4 values each).
    pub climate_sensors: u32,
    /// Their report interval, seconds (default 60).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_s: Option<f64>,
    /// Spread them over this many suggested rooms, "Room 1" to "Room N".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rooms: Option<u32>,
    /// Generated sensors that were removed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
}

/// How the simulated device answers commands.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    /// Reports the new state after the delay, then the outcome `confirmed`.
    #[default]
    Confirmed,
    /// Applies the command without reporting it: outcome `sent`.
    Sent,
    /// Refuses: outcome `failed`.
    Failed,
    /// Never answers: outcome `unknown` at the deadline.
    None,
}

/// A simulated device's firmware, for trying updates: the version it runs
/// and, when a check is to find one, the version it is offered.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FirmwareSpec {
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<String>,
    /// Whether installing it works or fails half way.
    #[serde(default, skip_serializing_if = "is_default")]
    pub outcome: FirmwareOutcome,
}

/// How a simulated firmware update ends.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FirmwareOutcome {
    /// The device restarts with the new version.
    #[default]
    Works,
    /// The device refuses the image at 40 % and keeps its version.
    Fails,
}

/// The longest firmware version, in characters (the protocol's limit).
pub const MAX_VERSION: usize = 64;

fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceSpec {
    /// The device's id within the module; given by the module when left out.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    #[serde(rename = "type")]
    pub ty: DeviceType,
    /// The device's own name, as a real device may carry one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The room the module suggests to the core.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<String>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub answer: Answer,
    /// How long the device takes to answer a command (default 150 ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay_ms: Option<u64>,
    /// A remote's buttons, 1 to 4 (default 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buttons: Option<u8>,
    /// A lamp's white range in kelvin, `[warmest, coolest]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kelvin: Option<[f64; 2]>,
    /// An LED strip's effects, the first being "no effect".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effects: Option<Vec<String>>,
    /// An LED strip's stored scenes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scenes: Option<Vec<String>>,
    /// A plug's power when on, and when off, in watts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power_w: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standby_w: Option<f64>,
    /// Seconds a covering or a valve takes from closed to open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub travel_s: Option<f64>,
    /// Seconds an alarm panel takes from arming to armed (default 30).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_delay_s: Option<f64>,
    /// Minutes a robot vacuum cleans before it returns (default 4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clean_min: Option<f64>,
    /// How often a lock jams when it moves, 0 to 1 (default 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jam_chance: Option<f64>,
    /// A media device's tracks, or a TV's channels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub titles: Option<Vec<String>>,
    /// A media device's tracks with their artists and albums, in place of
    /// `titles`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub songs: Option<Vec<Song>>,
    /// What a language model answers, by what a question has in it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replies: Vec<ReplySpec>,
    /// The rooms a robot vacuum's map has: it then cleans rooms by name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rooms: Option<Vec<String>>,
    /// Who has it with them, or drives it: `eva`, `mark`, `mia`, `leo`,
    /// `vera`. It then tells where they are, as their household's day has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub who: Option<String>,
    /// When it has someone near, in a household.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub senses: Option<Senses>,
    /// A camera's stills: JPEG files under the module's data folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pictures: Option<Pictures>,
    /// Stills it takes for a while when something happens, by name: a parcel
    /// at the door.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub occasions: BTreeMap<String, Pictures>,
    /// Whether it is in a household of the file. Never written: the module
    /// sets it when it builds the device.
    #[serde(skip)]
    pub led: bool,
    /// How each value behaves, by `capability.value`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub values: BTreeMap<String, ValueSpec>,
    /// The simulated network it is on: `zigbee`, `zigbee2`, `bluetooth`,
    /// `zwave`, `thread`, `matter` or `lan`; or `service`, an online service's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
    /// Its firmware, when it can be updated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firmware: Option<FirmwareSpec>,
}

impl DeviceSpec {
    pub fn new(ty: DeviceType, id: &str, label: &str, room: Option<&str>) -> Self {
        DeviceSpec {
            id: id.into(),
            ty,
            label: Some(label.into()),
            room: room.map(str::to_owned),
            answer: Answer::Confirmed,
            delay_ms: None,
            buttons: None,
            kelvin: None,
            effects: None,
            scenes: None,
            power_w: None,
            standby_w: None,
            travel_s: None,
            exit_delay_s: None,
            clean_min: None,
            jam_chance: None,
            titles: None,
            songs: None,
            replies: Vec::new(),
            rooms: None,
            who: None,
            senses: None,
            pictures: None,
            occasions: BTreeMap::new(),
            led: false,
            values: BTreeMap::new(),
            network: None,
            firmware: None,
        }
    }

    fn with_firmware(mut self, version: &str, update: Option<&str>, outcome: FirmwareOutcome) -> Self {
        self.firmware = Some(FirmwareSpec {
            version: version.into(),
            update: update.map(Into::into),
            outcome,
        });
        self
    }

    fn with_value(mut self, key: &str, spec: ValueSpec) -> Self {
        self.values.insert(key.into(), spec);
        self
    }
}

/// How one value behaves: at most one behaviour, a start value and a
/// report interval. What is left out takes the type's default.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValueSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub constant: Option<Data>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<StepSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily: Option<DailySpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub walk: Option<WalkSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motion: Option<MotionSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sun: Option<SunSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drain: Option<DrainSpec>,
    /// What it becomes at times of the day.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub times: Vec<TimeSpec>,
    /// The value at the first start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<Data>,
    /// Seconds between reports of the same value; 0 reports changes only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_s: Option<f64>,
}

impl ValueSpec {
    pub fn behaviours(&self) -> usize {
        self.constant.is_some() as usize
            + self.step.is_some() as usize
            + self.daily.is_some() as usize
            + self.walk.is_some() as usize
            + self.motion.is_some() as usize
            + self.sun.is_some() as usize
            + self.drain.is_some() as usize
            + !self.times.is_empty() as usize
    }
}

/// Moves to the next of `values` every `every_s` seconds, round and round.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepSpec {
    pub values: Vec<Data>,
    pub every_s: f64,
}

/// Follows the time of day: lowest before dawn, highest at `peak_hour`
/// (solar time at the home's place, default 15).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DailySpec {
    pub min: f64,
    pub max: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_hour: Option<f64>,
}

/// A random walk: each report moves by at most `step`, inside the bounds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WalkSpec {
    pub min: f64,
    pub max: f64,
    pub step: f64,
}

/// Motion at random, `per_hour` times an hour on average; it clears after a
/// time between `hold_s[0]` and `hold_s[1]` seconds without motion.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MotionSpec {
    pub per_hour: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold_s: Option<[f64; 2]>,
}

/// Light that follows the sun: `max` lux at a high sun, dark at night.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SunSpec {
    pub max: f64,
}

/// A battery that loses `per_day` percent a day.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrainSpec {
    pub per_day: f64,
}

/// Reads the home file. `Ok(None)` when there is none.
pub fn load(path: &Path) -> Result<Option<HomeFile>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let home = parse(&text)?;
    Ok(Some(home))
}

/// Reads and checks the text of a home file.
pub fn parse(text: &str) -> Result<HomeFile, String> {
    if text.trim().is_empty() {
        return Ok(HomeFile::default());
    }
    let home: HomeFile = serde_saphyr::from_str(text).map_err(|e| e.to_string())?;
    check(&home)?;
    Ok(home)
}

fn check(home: &HomeFile) -> Result<(), String> {
    if home.format != FORMAT {
        return Err(format!(
            "format {} is not known; this module reads format {FORMAT}",
            home.format
        ));
    }
    if home.devices.len() > MAX_LISTED {
        return Err(format!("more than {MAX_LISTED} devices"));
    }
    if let Some(g) = &home.generate
        && g.climate_sensors > MAX_GENERATED
    {
        return Err(format!("more than {MAX_GENERATED} generated sensors"));
    }
    if let Some(p) = &home.place
        && !(p.latitude.abs() <= 90.0 && p.longitude.abs() <= 180.0)
    {
        return Err("place: latitude is within ±90 and longitude within ±180".into());
    }
    if let Some(z) = &home.time_zone
        && homesm_base::tz::TimeZone::named(z).is_none()
    {
        return Err(format!("time_zone: {z:?} is not a time zone's name"));
    }
    if home
        .command_holds_s
        .is_some_and(|s| !(1.0..=86_400.0).contains(&s))
    {
        return Err("command_holds_s is from 1 to 86400".into());
    }
    if let Some(h) = &home.house {
        check_house(h)?;
    }
    if let Some(g) = &home.generate
        && !g.report_s.is_none_or(|r| r.is_finite() && r > 0.0)
    {
        return Err("generate: report_s is a number above 0".into());
    }
    for (name, z) in [("zigbee", &home.zigbee), ("zigbee2", &home.zigbee2)] {
        if let Some(z) = z
            && (!(11..=26).contains(&z.channel) || !crate::networks::is_radio(&z.radio))
        {
            return Err(format!(
                "{name}: a radio of smhub, usb or ultima, and a channel from 11 to 26"
            ));
        }
    }
    if let (Some(a), Some(b)) = (&home.zigbee, &home.zigbee2)
        && a.radio == b.radio
    {
        return Err("zigbee2: another radio than zigbee's".into());
    }
    if let Some(l) = home.bluetooth.iter().find(|l| !crate::networks::is_listener(l)) {
        return Err(format!("bluetooth: {l} is not adapter, hub_proxy or proxy"));
    }
    for (i, n) in home.stopped.iter().enumerate() {
        if !crate::networks::is_network(n) || home.stopped[..i].contains(n) {
            return Err(format!(
                "stopped: {n} is not zigbee, zigbee2 or bluetooth, or is named twice"
            ));
        }
    }
    let mut seen = std::collections::HashSet::new();
    for d in &home.devices {
        if let Some(n) = &d.network
            && !crate::networks::is_way(n)
        {
            return Err(format!(
                "{}: network {n} is not zigbee, zigbee2, bluetooth, zwave, thread, matter, lan or service",
                d.id
            ));
        }
        let name = if d.id.is_empty() { d.ty.id() } else { d.id.as_str() };
        let numbers = [
            d.power_w,
            d.standby_w,
            d.travel_s,
            d.exit_delay_s,
            d.clean_min,
            d.jam_chance,
        ]
        .into_iter()
        .flatten()
        .chain(d.kelvin.into_iter().flatten())
        .chain(d.values.values().flat_map(numbers));
        for n in numbers {
            if !n.is_finite() {
                return Err(format!("{name}: {n} is not a number this module can use"));
            }
        }
        if !d.id.is_empty() {
            if !valid_id(&d.id) {
                return Err(format!(
                    "device id {:?}: lower-case letters, digits and _, starting with a letter, at most 40",
                    d.id
                ));
            }
            if d.id.starts_with("gen_") {
                return Err(format!(
                    "device id {:?}: gen_ is kept for generated sensors",
                    d.id
                ));
            }
            if !seen.insert(d.id.clone()) {
                return Err(format!("device id {:?} is used twice", d.id));
            }
        }
        if d.label.as_ref().is_some_and(|l| l.chars().count() > MAX_LABEL) {
            return Err(format!("{name}: a label has at most {MAX_LABEL} characters"));
        }
        if d.room.as_ref().is_some_and(|l| l.chars().count() > MAX_ROOM) {
            return Err(format!("{name}: a room has at most {MAX_ROOM} characters"));
        }
        if let Some(f) = &d.firmware
            && [Some(&f.version), f.update.as_ref()]
                .into_iter()
                .flatten()
                .any(|v| v.trim().is_empty() || v.chars().count() > MAX_VERSION)
        {
            return Err(format!(
                "{name}: a firmware version has 1 to {MAX_VERSION} characters"
            ));
        }
        if let Some(b) = d.buttons
            && !(1..=4).contains(&b)
        {
            return Err(format!("{name}: a remote has 1 to 4 buttons"));
        }
        if let Some([lo, hi]) = d.kelvin
            && !(1000.0 <= lo && lo < hi && hi <= 10000.0)
        {
            return Err(format!("{name}: kelvin is [warmest, coolest] within 1000-10000"));
        }
        for list in [&d.effects, &d.scenes, &d.titles].into_iter().flatten() {
            if list.is_empty() || list.len() > 100 || list.iter().any(|n| n.chars().count() > 100) {
                return Err(format!(
                    "{name}: a list of effects, scenes or titles has 1 to 100 names of at most 100 characters"
                ));
            }
        }
        check_life(d, name)?;
        if !d.replies.is_empty() && d.ty != DeviceType::AiModel {
            return Err(format!("{name}: only an ai_model has replies"));
        }
        crate::replies::check(d, home.house.is_some()).map_err(|e| format!("{name}: {e}"))?;
        if d.jam_chance.is_some_and(|j| !(0.0..=1.0).contains(&j)) {
            return Err(format!("{name}: jam_chance is from 0 to 1"));
        }
        if [d.travel_s, d.exit_delay_s, d.clean_min]
            .into_iter()
            .flatten()
            .any(|t| t < 0.0)
        {
            return Err(format!("{name}: a time is 0 or more"));
        }
        for (key, spec) in &d.values {
            if spec.behaviours() > 1 {
                return Err(format!("{name}: {key} has more than one behaviour"));
            }
            crate::plan::Times::parse(&spec.times).map_err(|e| format!("{name}: {key}: {e}"))?;
            if let Some(s) = &spec.step
                && (s.values.is_empty() || s.every_s <= 0.0)
            {
                return Err(format!("{name}: {key}: a step needs values and every_s above 0"));
            }
            if let Some(w) = &spec.walk
                && !(w.min < w.max && w.step > 0.0)
            {
                return Err(format!(
                    "{name}: {key}: a walk needs min below max and a step above 0"
                ));
            }
            if let Some(dl) = &spec.daily
                && dl.min > dl.max
            {
                return Err(format!("{name}: {key}: a daily curve needs min at most max"));
            }
            if let Some(m) = &spec.motion
                && m.per_hour < 0.0
            {
                return Err(format!("{name}: {key}: motion per_hour is 0 or more"));
            }
            if spec.report_s.is_some_and(|r| r < 0.0) {
                return Err(format!("{name}: {key}: report_s is 0 or more"));
            }
        }
    }
    Ok(())
}

/// The households: their names, their making and the roles.
fn check_house(h: &HouseSpec) -> Result<(), String> {
    if let Some(m) = &h.made
        && homesm_base::time::parse_rfc3339(m).is_none()
    {
        return Err(format!(
            "house: made: {m:?} is not a time like 2026-12-30T10:00:00Z"
        ));
    }
    if h.homes.is_empty() {
        return Err("house: it has no homes".into());
    }
    for (kind, home) in &h.homes {
        if homesm_house::Kind::named(kind).is_none() {
            return Err(format!("house: {kind} is not family, flat, cabin or studio"));
        }
        if let Some((id, role)) = home
            .roles
            .iter()
            .find(|(_, r)| crate::living::Role::named(r).is_none())
        {
            return Err(format!(
                "house: {kind}: {id}: {role} is no role a device can have"
            ));
        }
    }
    if h.homes.values().filter(|x| x.prefix.is_none()).count() > 1 {
        return Err("house: only one home can be without a prefix".into());
    }
    Ok(())
}

/// What a device plays, cleans, shows and who has it with them.
fn check_life(d: &DeviceSpec, name: &str) -> Result<(), String> {
    let long = |s: &str| s.trim().is_empty() || s.chars().count() > 100;
    if let Some(songs) = &d.songs
        && (songs.is_empty()
            || songs.len() > 100
            || songs
                .iter()
                .any(|s| long(&s.title) || [&s.artist, &s.album].into_iter().flatten().any(|x| long(x))))
    {
        return Err(format!(
            "{name}: songs are 1 to 100, each word of at most 100 characters"
        ));
    }
    if let Some(rooms) = &d.rooms
        && (rooms.is_empty() || rooms.len() > 40 || rooms.iter().any(|r| long(r) || r.contains(',')))
    {
        return Err(format!(
            "{name}: rooms are 1 to 40 names of at most 100 characters without a comma"
        ));
    }
    if let Some(who) = &d.who
        && crate::plan::Carrier::named(who).is_none()
    {
        return Err(format!(
            "{name}: who: {who} is not eva, mark, mia, leo, vera, tom or car"
        ));
    }
    if d.occasions.len() > 20 {
        return Err(format!("{name}: more than 20 occasions"));
    }
    if let Some(who) = d
        .occasions
        .values()
        .filter_map(|p| p.visit.as_ref())
        .find(|w| homesm_house::Who::named(w).is_none())
    {
        return Err(format!("{name}: visit: {who} is nobody the households know"));
    }
    for file in d
        .pictures
        .iter()
        .chain(d.occasions.values())
        .flat_map(Pictures::files)
    {
        crate::stills::check_path(file).map_err(|e| format!("{name}: {e}"))?;
    }
    Ok(())
}

/// Every number a value's behaviour holds.
fn numbers(v: &ValueSpec) -> Vec<f64> {
    let mut out = Vec::new();
    for d in v.constant.iter().chain(v.start.iter()) {
        if let Data::Number(n) = d {
            out.push(*n);
        }
    }
    if let Some(s) = &v.step {
        out.push(s.every_s);
        out.extend(s.values.iter().filter_map(Data::as_f64));
    }
    if let Some(d) = &v.daily {
        out.extend([d.min, d.max]);
        out.extend(d.peak_hour);
    }
    if let Some(w) = &v.walk {
        out.extend([w.min, w.max, w.step]);
    }
    if let Some(m) = &v.motion {
        out.push(m.per_hour);
        out.extend(m.hold_s.into_iter().flatten());
    }
    if let Some(s) = &v.sun {
        out.push(s.max);
    }
    if let Some(d) = &v.drain {
        out.push(d.per_day);
    }
    out.extend(v.report_s);
    out
}

/// A device id this module accepts in its file.
pub fn valid_id(id: &str) -> bool {
    let mut chars = id.chars();
    id.len() <= 40
        && chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// Writes the home file whole: to a new file first, then in its place.
pub fn save(path: &Path, home: &HomeFile) -> std::io::Result<()> {
    let body = serde_saphyr::to_string(home).map_err(std::io::Error::other)?;
    let text = format!(
        "# The simulated home of HomeSM's sim module (docs/development/simulated-module.md).\n\
         # The module rewrites this file when a set-up flow or a removal changes it.\n{body}"
    );
    write_whole(path, text.as_bytes())
}

/// Writes a file through a temporary file and a rename, so that a reader
/// never sees half of it.
pub fn write_whole(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else {
        return Err(std::io::ErrorKind::InvalidInput.into());
    };
    homesm_modkit::files::write(dir, name, bytes)
}

/// The demo home: a small flat of five rooms and 29 devices, with a phone
/// and a tag that come and go, for people's presence. The flow that
/// adds it adds what is missing, so a home made from an earlier, smaller
/// demo gets the rest.
pub fn demo() -> Vec<DeviceSpec> {
    use DeviceType::*;
    let climate = |min: f64, max: f64, hmin: f64, hmax: f64| {
        (
            ValueSpec {
                daily: Some(DailySpec {
                    min,
                    max,
                    peak_hour: Some(16.0),
                }),
                ..Default::default()
            },
            ValueSpec {
                walk: Some(WalkSpec {
                    min: hmin,
                    max: hmax,
                    step: 0.4,
                }),
                ..Default::default()
            },
        )
    };
    let (living_t, living_h) = climate(20.5, 22.5, 38.0, 52.0);
    let (bath_t, bath_h) = climate(21.0, 24.0, 50.0, 78.0);
    // Firmware updates can be tried on four of them: a lamp's works, a
    // motion sensor's waits for it to wake up, the kettle's fails, and the
    // bedroom lamp is up to date.
    let mut kettle = DeviceSpec::new(Plug, "kitchen_kettle", "Kettle", Some("Kitchen")).with_firmware(
        "1.0.4",
        Some("1.1.0"),
        FirmwareOutcome::Fails,
    );
    kettle.power_w = Some(2000.0);
    kettle.standby_w = Some(0.3);
    let mut remote = DeviceSpec::new(Remote, "bedside_remote", "Bedside remote", Some("Bedroom"));
    remote.buttons = Some(2);
    vec![
        DeviceSpec::new(WhiteLamp, "hall_lamp", "Hall lamp", Some("Hall")).with_firmware(
            "1.2.3",
            Some("1.3.0"),
            FirmwareOutcome::Works,
        ),
        DeviceSpec::new(MotionSensor, "hall_motion", "Hall motion sensor", Some("Hall")).with_firmware(
            "2.0.1",
            Some("2.1.0"),
            FirmwareOutcome::Works,
        ),
        DeviceSpec::new(
            WhiteLamp,
            "living_ceiling",
            "Living room ceiling lamp",
            Some("Living room"),
        ),
        DeviceSpec::new(LedStrip, "living_strip", "TV LED strip", Some("Living room")),
        DeviceSpec::new(
            ClimateSensor,
            "living_climate",
            "Living room climate",
            Some("Living room"),
        )
        .with_value("temperature_measurement.temperature", living_t)
        .with_value("humidity_measurement.humidity", living_h),
        DeviceSpec::new(ContactSensor, "balcony_door", "Balcony door", Some("Living room")),
        DeviceSpec::new(DimmableLamp, "kitchen_lamp", "Kitchen lamp", Some("Kitchen")),
        kettle,
        DeviceSpec::new(
            LeakSensor,
            "kitchen_leak",
            "Leak sensor under the sink",
            Some("Kitchen"),
        ),
        DeviceSpec::new(ColorLamp, "bedroom_lamp", "Bedroom lamp", Some("Bedroom")).with_firmware(
            "1.3.0",
            None,
            FirmwareOutcome::Works,
        ),
        remote,
        DeviceSpec::new(
            ClimateSensor,
            "bathroom_climate",
            "Bathroom climate",
            Some("Bathroom"),
        )
        .with_value("temperature_measurement.temperature", bath_t)
        .with_value("humidity_measurement.humidity", bath_h),
        DeviceSpec::new(Blind, "living_blind", "Living room blind", Some("Living room")),
        DeviceSpec::new(
            AirPurifier,
            "living_purifier",
            "Air purifier",
            Some("Living room"),
        ),
        DeviceSpec::new(
            Speaker,
            "living_speaker",
            "Living room speaker",
            Some("Living room"),
        ),
        DeviceSpec::new(Tv, "living_tv", "TV", Some("Living room")),
        DeviceSpec::new(
            PresenceRadar,
            "living_radar",
            "Living room presence radar",
            Some("Living room"),
        ),
        DeviceSpec::new(
            RadiatorValve,
            "bedroom_radiator",
            "Bedroom radiator",
            Some("Bedroom"),
        ),
        DeviceSpec::new(
            AirQualitySensor,
            "bedroom_air",
            "Bedroom air quality",
            Some("Bedroom"),
        ),
        DeviceSpec::new(Blind, "bedroom_blind", "Bedroom blind", Some("Bedroom")),
        DeviceSpec::new(DoorLock, "front_door_lock", "Front door lock", Some("Hall")),
        DeviceSpec::new(SmokeAlarm, "hall_smoke", "Hall smoke alarm", Some("Hall")),
        DeviceSpec::new(Siren, "hall_siren", "Siren", Some("Hall")),
        DeviceSpec::new(AlarmPanel, "alarm_panel", "Alarm", Some("Hall")),
        DeviceSpec::new(RobotVacuum, "robot_vacuum", "Robot vacuum", Some("Hall")),
        DeviceSpec::new(
            WaterValve,
            "kitchen_water_valve",
            "Main water valve",
            Some("Kitchen"),
        ),
        // Carried, so in no room: a phone on the home's Wi-Fi, and a tag on
        // a school bag that is away during the day's school hours here.
        DeviceSpec::new(Phone, "phone", "Phone", None),
        DeviceSpec::new(MediaServer, "nas_media", "NAS media", None),
        DeviceSpec::new(Tag, "school_bag_tag", "School bag tag", None).with_value(
            "presence.present",
            ValueSpec {
                start: Some(Data::Bool(true)),
                step: Some(StepSpec {
                    values: vec![Data::Bool(true), Data::Bool(false)],
                    every_s: 1200.0,
                }),
                report_s: Some(0.0),
                ..Default::default()
            },
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_view_falls_back_to_the_same_light_then_the_season() {
        let some = |x: &str| Some(x.to_owned());
        let mut p = Pictures {
            day: some("day"),
            winter_day: some("winter day"),
            ..Default::default()
        };
        assert_eq!(p.pick(true, true), Some("winter day"));
        assert_eq!(p.pick(true, false), Some("day"));
        p.night = some("night");
        assert_eq!(p.pick(true, true), Some("night"));
        p.winter_night = some("winter night");
        assert_eq!(p.pick(true, true), Some("winter night"));
        assert_eq!(p.pick(false, true), Some("winter day"));
        assert_eq!(Pictures::default().pick(true, true), None);
    }

    #[test]
    fn the_demo_home_round_trips_through_yaml() {
        let home = HomeFile {
            devices: demo(),
            place: Some(Place::default()),
            ..Default::default()
        };
        check(&home).unwrap();
        let text = serde_saphyr::to_string(&home).unwrap();
        let back = parse(&text).unwrap();
        assert_eq!(back, home);
        assert_eq!(home.devices.len(), 29);
    }

    #[test]
    fn a_hand_written_file_reads() {
        let text = r#"
format: 1
seed: 7
devices:
  - id: desk_lamp
    type: color_lamp
    label: Desk lamp
    room: Office
    answer: sent
    delay_ms: 400
    kelvin: [2700, 5000]
  - type: climate_sensor
    values:
      temperature_measurement.temperature:
        step: {values: [20, 25.5], every_s: 600}
        report_s: 30
      battery.level: {constant: 55}
  - type: contact_sensor
    values:
      contact.open: {constant: true}
generate: {climate_sensors: 100, report_s: 60}
"#;
        let home = parse(text).unwrap();
        assert_eq!(home.devices.len(), 3);
        assert_eq!(home.devices[0].answer, Answer::Sent);
        assert_eq!(home.devices[0].kelvin, Some([2700.0, 5000.0]));
        let t = &home.devices[1].values["temperature_measurement.temperature"];
        assert_eq!(
            t.step.as_ref().unwrap().values,
            vec![Data::Number(20.0), Data::Number(25.5)]
        );
        assert_eq!(
            home.devices[1].values["battery.level"].constant,
            Some(Data::Number(55.0))
        );
        assert_eq!(
            home.devices[2].values["contact.open"].constant,
            Some(Data::Bool(true))
        );
        assert_eq!(home.generate.unwrap().climate_sensors, 100);
    }

    #[test]
    fn mistakes_are_named() {
        assert!(parse("format: 2\n").unwrap_err().contains("format 2"));
        assert!(parse("format: 1\ndevices:\n  - type: toaster\n").is_err());
        assert!(parse("format: 1\ndevices:\n  - type: plug\n    colour: red\n").is_err()); // text-spaces: meant
        let twice = "format: 1\ndevices:\n  - {id: a, type: plug}\n  - {id: a, type: plug}\n";
        assert!(parse(twice).unwrap_err().contains("twice"));
        let two = "format: 1\ndevices:\n  - type: climate_sensor\n    values:\n      battery.level: {constant: 5, drain: {per_day: 1}}\n"; // text-spaces: meant
        assert!(parse(two).unwrap_err().contains("more than one"));
        assert!(parse("format: 1\ndevices:\n  - {id: Bad, type: plug}\n").is_err());
        assert_eq!(parse("").unwrap(), HomeFile::default());
        let nan = "format: 1\ndevices:\n  - type: plug\n    values:\n      power_measurement.power: {constant: .nan}\n"; // text-spaces: meant
        assert!(parse(nan).is_err());
        // text-spaces: meant
        let inf = "format: 1
devices:
  - type: climate_sensor
    values:
      humidity_measurement.humidity: {walk: {min: 0, max: .inf, step: 1}}
";
        assert!(parse(inf).unwrap_err().contains("not a number"));
        let huge = "format: 1\ndevices:\n  - type: plug\n    delay_ms: 99999999999\n    values:\n      onoff.on: {report_s: 1e300}\n"; // text-spaces: meant
        assert!(
            parse(huge).is_ok(),
            "large numbers are cut to the longest timer when used"
        );
    }
}
