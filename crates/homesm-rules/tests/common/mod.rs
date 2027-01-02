//! A small in-memory home for the tests: lamps, a motion sensor, a
//! temperature sensor, a door, a leak sensor, a button, people and places;
//! and a harness that plays the core: it feeds the engine, carries out its
//! commands on the home like a module would, and moves time forward.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;

use homesm_base::time::parse_rfc3339;
use homesm_base::tz::TimeZone;
use homesm_base::{Cause, Data, Outcome, Quality};
use homesm_rules::{
    Answerer, ConversationInfo, Current, DeviceInfo, DocKind, Document, Engine, Heard, Home, HomeHears,
    HomeMode, Household, Limits, MessageIn, MessageKey, Output, PartCap, PartInfo, PeopleGroup, PersonInfo,
    PlaceInfo, Problem, QuietHours, Stat, Stored, Taken, Trace, ValueLimits,
};
use serde_json::Value;

pub fn ms(s: &str) -> i64 {
    parse_rfc3339(s).unwrap()
}

pub type VKey = (String, String, String, String);

fn vk(d: &str, p: &str, c: &str, v: &str) -> VKey {
    (d.into(), p.into(), c.into(), v.into())
}

#[derive(Clone)]
pub struct FakeHome {
    pub devices: BTreeMap<String, DeviceInfo>,
    pub places: BTreeMap<String, PlaceInfo>,
    pub values: BTreeMap<VKey, Current>,
    pub people: BTreeMap<String, PersonInfo>,
    pub history: BTreeMap<(VKey, String), f64>,
    pub tz: TimeZone,
    pub location: Option<(f64, f64)>,
    /// Devices whose values come from the internet.
    pub internet: Vec<String>,
    /// The home's quiet hours, while they are switched on.
    pub quiet: Option<QuietHours>,
    /// The home's mode, as the core sets it; the household's own when none.
    pub mode: Option<HomeMode>,
    /// The home is on holiday.
    pub holiday: bool,
    /// The home's zones for people, by id: their names.
    pub zones: BTreeMap<String, String>,
    /// Chat is on.
    pub chat: bool,
    /// The conversations the home is a member of, by `home` or `cv_` id.
    pub conversations: BTreeMap<String, ConversationInfo>,
    /// The groups of people, with their people.
    pub groups: BTreeMap<String, PeopleGroup>,
    /// Documents whose saver is not a member of a conversation: (id, conversation).
    pub saver_out: Vec<(String, String)>,
    /// The cause of each value's last change.
    pub causes: BTreeMap<VKey, Cause>,
    /// The home's calendars and their items (`tests/calendar.rs`).
    pub cal: FakeCalendars,
    /// The home's lists, by id (`list_items()`).
    pub lists: BTreeMap<String, FakeList>,
}

/// A list of the fake home: what `list_items()` says of it, and who sees
/// it (none: everyone).
#[derive(Clone, Default)]
pub struct FakeList {
    pub text: String,
    pub seen_by: Option<Vec<String>>,
}

/// Calendars of the fake home: each with who sees it at which level, and
/// every occurrence of the index whole; the home cuts them to a reader's
/// level as the core's level function does.
#[derive(Clone, Default)]
pub struct FakeCalendars {
    /// The calendars, in the order the home gives them.
    pub list: Vec<homesm_rules::CalInfo>,
    /// The level a person (none: a rule nobody saved) sees a calendar at;
    /// a calendar left out is seen at `full` by everyone.
    pub levels: BTreeMap<(Option<String>, String), Option<homesm_rules::calendar::Detail>>,
    /// Calendars a person may not change.
    pub read_only: Vec<(Option<String>, String)>,
    /// Every occurrence, whole.
    pub items: Vec<homesm_rules::CalItem>,
    /// Day types of the home (person none) or a person on a day, besides the weekday's.
    pub day_types: BTreeMap<(i64, Option<String>), Vec<homesm_rules::DayType>>,
}

impl FakeCalendars {
    fn level(&self, reader: &homesm_rules::Reader, calendar: &str) -> Option<homesm_rules::calendar::Detail> {
        use homesm_rules::calendar::Detail;
        let info = self.list.iter().find(|c| c.id == calendar)?;
        if reader.trusted_only && !info.trusted_enough() {
            return None;
        }
        if info.owner.is_some() && info.owner == reader.person {
            return Some(Detail::Full);
        }
        match self.levels.get(&(reader.person.clone(), calendar.to_owned())) {
            Some(l) => *l,
            None if reader.person.is_none() && info.owner.is_some() => None,
            None => Some(Detail::Full),
        }
    }

    fn cut(&self, reader: &homesm_rules::Reader, i: &homesm_rules::CalItem) -> Option<homesm_rules::CalItem> {
        use homesm_rules::calendar::Detail;
        let level = self.level(reader, &i.calendar)?;
        let mut i = i.clone();
        i.detail = level;
        if level < Detail::Full {
            i.people.clear();
            i.tags.clear();
        }
        if level < Detail::Titles {
            i.title = None;
            i.place = None;
        }
        Some(i)
    }
}

pub fn cap(id: &str, values: &[&str]) -> PartCap {
    PartCap {
        capability: id.into(),
        values: values.iter().map(|s| (*s).to_owned()).collect(),
        features: Vec::new(),
        limits: BTreeMap::new(),
    }
}

pub fn with_feature(mut c: PartCap, f: &str) -> PartCap {
    c.features.push(f.into());
    c
}

pub fn with_limits(
    mut c: PartCap,
    key: &str,
    min: Option<f64>,
    max: Option<f64>,
    options: &[&str],
) -> PartCap {
    c.limits.insert(
        key.into(),
        ValueLimits {
            min,
            max,
            options: options.iter().map(|s| (*s).to_owned()).collect(),
        },
    );
    c
}

fn lamp_caps() -> Vec<PartCap> {
    vec![
        cap("onoff", &["on"]),
        with_feature(cap("level", &["level"]), "transition"),
        with_limits(
            cap("color_temperature", &["kelvin"]),
            "kelvin",
            Some(2200.0),
            Some(4000.0),
            &[],
        ),
    ]
}

impl FakeHome {
    pub fn new() -> FakeHome {
        let mut h = FakeHome {
            devices: BTreeMap::new(),
            places: BTreeMap::new(),
            values: BTreeMap::new(),
            people: BTreeMap::new(),
            history: BTreeMap::new(),
            tz: TimeZone::named("Europe/London").unwrap(),
            location: Some((51.51, -0.13)),
            internet: Vec::new(),
            quiet: None,
            mode: None,
            holiday: false,
            zones: BTreeMap::new(),
            chat: false,
            conversations: BTreeMap::new(),
            groups: BTreeMap::new(),
            saver_out: Vec::new(),
            causes: BTreeMap::new(),
            cal: FakeCalendars::default(),
            lists: BTreeMap::new(),
        };
        for (id, name, kind, parent) in [
            ("p_home", "Home", "home", None),
            ("p_ground", "Ground floor", "floor", Some("p_home")),
            ("p_hall", "Hall", "room", Some("p_ground")),
            ("p_kitchen", "Kitchen", "room", Some("p_ground")),
            ("p_living", "Living room", "room", Some("p_ground")),
            ("p_bedroom", "Bedroom", "room", Some("p_home")),
            ("p_garden", "Garden", "zone", Some("p_home")),
        ] {
            h.places.insert(
                id.into(),
                PlaceInfo {
                    id: id.into(),
                    name: name.into(),
                    kind: kind.into(),
                    parent: parent.map(str::to_owned),
                },
            );
        }
        h.add(
            "d_hall_motion",
            "Hall motion",
            "motion_sensor",
            "p_hall",
            vec![
                cap("occupancy", &["occupied"]),
                cap("illuminance_measurement", &["illuminance"]),
                cap("battery", &["level"]),
            ],
        );
        h.add("d_hall_light", "Hall light", "light", "p_hall", lamp_caps());
        h.add("d_hall_light_2", "Hall light 2", "light", "p_hall", lamp_caps());
        h.add(
            "d_hall_lamp",
            "Hall lamp",
            "light",
            "p_hall",
            vec![cap("onoff", &["on"])],
        );
        h.add(
            "d_front_door",
            "Front door",
            "contact_sensor",
            "p_hall",
            vec![cap("contact", &["open"])],
        );
        h.add(
            "d_kitchen_leak",
            "Sink leak",
            "leak_sensor",
            "p_kitchen",
            vec![cap("water_leak", &["leak"])],
        );
        h.add(
            "d_kitchen_light",
            "Kitchen light",
            "light",
            "p_kitchen",
            lamp_caps(),
        );
        h.add(
            "d_bedside_button",
            "Bedside button",
            "remote",
            "p_bedroom",
            vec![with_feature(cap("button", &[]), "multi_press")],
        );
        h.add(
            "d_bedside_lamp",
            "Bedside lamp",
            "light",
            "p_bedroom",
            lamp_caps(),
        );
        let mut ceiling = lamp_caps();
        ceiling.push(cap("color", &["color"]));
        h.add("d_living_ceiling", "Ceiling", "light", "p_living", ceiling);
        h.add(
            "d_tv_strip",
            "TV strip",
            "light",
            "p_living",
            vec![
                cap("onoff", &["on"]),
                with_limits(
                    cap("light_effect", &["effect"]),
                    "effect",
                    None,
                    None,
                    &["candle", "rainbow"],
                ),
            ],
        );
        h.add(
            "d_living_climate",
            "Living climate",
            "climate_sensor",
            "p_living",
            vec![
                cap("temperature_measurement", &["temperature"]),
                cap("humidity_measurement", &["humidity"]),
            ],
        );
        // A thermostat that only heats; a fan with two modes of its own.
        h.add(
            "d_living_thermostat",
            "Living thermostat",
            "thermostat",
            "p_living",
            vec![with_limits(
                cap("thermostat", &["setpoint", "mode"]),
                "mode",
                None,
                None,
                &["off", "heat"],
            )],
        );
        h.add(
            "d_fan",
            "Bedroom fan",
            "fan",
            "p_bedroom",
            vec![
                cap("onoff", &["on"]),
                with_limits(
                    cap("fan", &["speed", "mode"]),
                    "mode",
                    None,
                    None,
                    &["low", "high"],
                ),
            ],
        );
        h.add(
            "d_living_blind",
            "Living blind",
            "blind",
            "p_living",
            vec![cap("window_covering", &["position", "tilt"])],
        );
        h.add(
            "d_garage",
            "Garage door",
            "garage_door",
            "p_home",
            vec![cap("window_covering", &["position"])],
        );
        h.add(
            "d_front_lock",
            "Front lock",
            "lock",
            "p_hall",
            vec![cap("lock", &["state"])],
        );
        h.add(
            "d_speaker",
            "Speaker",
            "speaker",
            "p_living",
            vec![
                cap("volume", &["volume", "muted"]),
                cap("media_playback", &["state"]),
            ],
        );
        h.add(
            "d_garden_valve",
            "Garden valve",
            "valve",
            "p_garden",
            vec![cap("valve", &["state", "level"])],
        );
        h.add(
            "d_weather",
            "Weather station",
            "air_quality_sensor",
            "p_garden",
            vec![
                cap("pressure_measurement", &["pressure"]),
                cap("co2_measurement", &["co2"]),
            ],
        );
        // The core's helpers.
        h.add(
            "d_tea_timer",
            "Tea timer",
            "helper",
            "p_home",
            vec![cap("timer", &["state", "ends_at", "remaining"])],
        );
        h.add(
            "d_frost",
            "Frost tonight",
            "helper",
            "p_home",
            vec![cap("flag", &["on"])],
        );
        h.add(
            "d_guests",
            "Guests",
            "helper",
            "p_home",
            vec![cap("number", &["value"])],
        );
        h.add(
            "d_alarm_time",
            "Alarm time",
            "helper",
            "p_home",
            vec![cap("date_time", &["time"])],
        );
        h.add(
            "d_holiday_starts",
            "Holiday starts",
            "helper",
            "p_home",
            vec![cap("date_time", &["at"])],
        );
        h.add(
            "d_note",
            "Note",
            "helper",
            "p_home",
            vec![with_limits(cap("text", &["text"]), "text", None, Some(20.0), &[])],
        );
        h.add(
            "d_doorbell_button",
            "Doorbell on the screen",
            "helper",
            "p_home",
            vec![cap("push_button", &["last_pressed"])],
        );
        h.add(
            "d_coffees",
            "Coffees",
            "helper",
            "p_home",
            vec![cap("counter", &["count"])],
        );
        for (id, name, home) in [("u_amy", "Amy", Some(true)), ("u_ben", "Ben", Some(false))] {
            h.people.insert(
                id.into(),
                PersonInfo {
                    id: id.into(),
                    name: name.into(),
                    home,
                    asleep: false,
                    role: homesm_rules::Role::Resident,
                    tracked: true,
                    signs_in: true,
                    zone: None,
                },
            );
        }
        h.zones.insert("z_work".into(), "Work".into());
        h.zones.insert("z_school".into(), "School".into());
        h
    }

    /// Chat on, with Family, which the home is in.
    pub fn chat_on(&mut self) {
        self.chat = true;
        self.conversation("home", "Family", false);
    }

    /// A conversation the home is a member of.
    pub fn conversation(&mut self, id: &str, name: &str, pass_on: bool) {
        self.conversations.insert(
            id.into(),
            ConversationInfo {
                id: id.into(),
                name: name.into(),
                hears: HomeHears::Mentions,
                pass_on,
                members: self.people.keys().cloned().collect(),
            },
        );
    }

    /// A conversation's members, the home left out.
    pub fn members(&mut self, id: &str, people: &[&str]) {
        if let Some(c) = self.conversations.get_mut(id) {
            c.members = people.iter().map(|p| (*p).to_owned()).collect();
        }
    }

    /// The person who last saved the document is not a member of the conversation.
    pub fn saver_left(&mut self, doc: &str, conversation: &str) {
        self.saver_out.push((doc.into(), conversation.into()));
    }

    /// A group of people.
    pub fn group(&mut self, id: &str, name: &str, people: &[&str]) {
        self.groups.insert(
            id.into(),
            PeopleGroup {
                id: id.into(),
                name: name.into(),
                people: people.iter().map(|p| (*p).to_owned()).collect(),
            },
        );
    }

    pub fn add(&mut self, id: &str, name: &str, kind: &str, place: &str, caps: Vec<PartCap>) {
        self.devices.insert(
            id.into(),
            DeviceInfo {
                id: id.into(),
                name: name.into(),
                kind: kind.into(),
                place: Some(place.into()),
                parts: vec![PartInfo {
                    id: "main".into(),
                    kind: None,
                    capabilities: caps,
                }],
                online: true,
                firmware_too_old: false,
            },
        );
    }

    pub fn set(&mut self, d: &str, p: &str, c: &str, v: &str, data: Data, now: i64) -> Option<Data> {
        let k = vk(d, p, c, v);
        let old = self.values.get(&k).map(|x| x.data.clone());
        let since = match self.values.get(&k) {
            Some(x) if x.data == data => x.since,
            _ => now,
        };
        self.values.insert(
            k,
            Current {
                data,
                quality: Quality::Fresh,
                at: now,
                since,
            },
        );
        old
    }

    pub fn quality(&mut self, d: &str, p: &str, c: &str, v: &str, q: Quality) {
        if let Some(x) = self.values.get_mut(&vk(d, p, c, v)) {
            x.quality = q;
        }
    }

    pub fn get(&self, d: &str, p: &str, c: &str, v: &str) -> Option<Data> {
        self.values.get(&vk(d, p, c, v)).map(|x| x.data.clone())
    }

    pub fn person_home(&mut self, id: &str, home: bool) {
        if let Some(p) = self.people.get_mut(id) {
            p.home = Some(home);
            if !home {
                p.asleep = false;
            }
        }
    }

    pub fn person_asleep(&mut self, id: &str, asleep: bool) {
        if let Some(p) = self.people.get_mut(id) {
            p.asleep = asleep;
            if asleep {
                p.home = Some(true);
            }
        }
    }
}

impl Default for FakeHome {
    fn default() -> Self {
        FakeHome::new()
    }
}

impl Home for FakeHome {
    fn device(&self, id: &str) -> Option<DeviceInfo> {
        self.devices.get(id).cloned()
    }
    fn device_ids(&self) -> Vec<String> {
        self.devices.keys().cloned().collect()
    }
    fn place(&self, id: &str) -> Option<PlaceInfo> {
        self.places.get(id).cloned()
    }
    fn place_contains(&self, outer: &str, inner: &str) -> bool {
        let mut at = Some(inner.to_owned());
        let mut guard = 0;
        while let Some(p) = at {
            if p == outer {
                return true;
            }
            guard += 1;
            if guard > 32 {
                return false;
            }
            at = self.places.get(&p).and_then(|x| x.parent.clone());
        }
        false
    }
    fn value(&self, device: &str, part: &str, capability: &str, value: &str) -> Option<Current> {
        self.values.get(&vk(device, part, capability, value)).cloned()
    }
    fn value_cause(&self, device: &str, part: &str, capability: &str, value: &str) -> Option<Cause> {
        self.causes.get(&vk(device, part, capability, value)).cloned()
    }
    fn history(
        &self,
        device: &str,
        part: &str,
        capability: &str,
        value: &str,
        stat: Stat,
        _from: i64,
        _to: i64,
    ) -> Option<f64> {
        let s = serde_json::to_value(stat).unwrap().as_str().unwrap().to_owned();
        self.history
            .get(&(vk(device, part, capability, value), s))
            .copied()
    }
    fn person(&self, id: &str) -> Option<PersonInfo> {
        self.people.get(id).cloned()
    }
    fn person_ids(&self) -> Vec<String> {
        self.people.keys().cloned().collect()
    }
    fn zone(&self, id: &str) -> Option<String> {
        self.zones.get(id).cloned()
    }
    fn time_zone(&self) -> TimeZone {
        self.tz.clone()
    }
    fn location(&self) -> Option<(f64, f64)> {
        self.location
    }
    fn needs_internet(&self, device: &str) -> bool {
        self.internet.iter().any(|d| d == device)
    }
    fn quiet_hours(&self) -> Option<QuietHours> {
        self.quiet
    }
    fn chat_on(&self) -> bool {
        self.chat
    }
    fn conversation(&self, id: &str) -> Option<ConversationInfo> {
        self.chat.then(|| self.conversations.get(id).cloned()).flatten()
    }
    fn people_group(&self, id: &str) -> Option<PeopleGroup> {
        self.groups.get(id).cloned()
    }
    fn saver_may(&self, _kind: DocKind, id: &str, conversation: &str) -> bool {
        !self.saver_out.iter().any(|(d, c)| d == id && c == conversation)
    }
    fn household(&self) -> Household {
        let mut h = homesm_rules::household_of(self);
        h.on_holiday = self.holiday;
        h.home_mode = self.mode.unwrap_or_else(|| h.own_mode());
        h
    }
    fn calendar_items(
        &self,
        reader: &homesm_rules::Reader,
        calendars: &[String],
        from: i64,
        to: i64,
    ) -> Vec<homesm_rules::CalItem> {
        let mut out: Vec<homesm_rules::CalItem> = self
            .cal
            .items
            .iter()
            .filter(|i| calendars.is_empty() || calendars.contains(&i.calendar))
            .filter(|i| i.starts < to && i.ends.max(i.starts + 1) > from)
            .filter_map(|i| self.cal.cut(reader, i))
            .collect();
        out.sort_by_key(|i| i.starts);
        out
    }
    fn calendar_item(
        &self,
        reader: &homesm_rules::Reader,
        calendar: &str,
        occurrence: &str,
    ) -> Option<homesm_rules::CalItem> {
        let i = self
            .cal
            .items
            .iter()
            .find(|i| i.calendar == calendar && i.occurrence == occurrence)?;
        self.cal.cut(reader, i)
    }
    fn calendar_info(&self, reader: &homesm_rules::Reader, calendar: &str) -> Option<homesm_rules::CalInfo> {
        let mut c = self.cal.list.iter().find(|c| c.id == calendar)?.clone();
        c.level = self.cal.level(reader, calendar);
        c.level?;
        c.writable = !c.layer
            && !self
                .cal
                .read_only
                .contains(&(reader.person.clone(), calendar.to_owned()));
        Some(c)
    }
    fn list_items(
        &self,
        reader: Option<&homesm_rules::Reader>,
        lists: &[String],
    ) -> Option<homesm_rules::ListText> {
        let reader = reader?;
        let read: Vec<String> = lists
            .iter()
            .filter(|l| {
                self.lists
                    .get(*l)
                    .is_some_and(|x| match (&reader.person, &x.seen_by) {
                        (Some(p), Some(by)) => by.contains(p),
                        _ => true,
                    })
            })
            .cloned()
            .collect();
        if read.is_empty() {
            return None;
        }
        let text = read
            .iter()
            .filter_map(|l| self.lists.get(l).map(|x| x.text.clone()))
            .collect::<Vec<_>>()
            .join("; ");
        Some(homesm_rules::ListText { text, lists: read })
    }
    fn list_seen(&self, person: Option<&str>, list: &str) -> Option<bool> {
        let l = self.lists.get(list)?;
        Some(match (&l.seen_by, person) {
            (None, _) => true,
            (Some(by), Some(p)) => by.iter().any(|x| x == p),
            (Some(by), None) => self.people.keys().all(|p| by.contains(p)),
        })
    }
    fn calendars(&self, reader: &homesm_rules::Reader) -> Vec<homesm_rules::CalInfo> {
        self.cal
            .list
            .iter()
            .filter_map(|c| self.calendar_info(reader, &c.id))
            .collect()
    }
    fn day_types(
        &self,
        _reader: &homesm_rules::Reader,
        day: i64,
        person: Option<&str>,
    ) -> Vec<homesm_rules::DayType> {
        let mut t = homesm_rules::calendar::plain_day_types(day);
        if let Some(more) = self.cal.day_types.get(&(day, None)) {
            t.extend(more.iter().copied());
        }
        if person.is_some()
            && let Some(more) = self.cal.day_types.get(&(day, person.map(str::to_owned)))
        {
            t.extend(more.iter().copied());
        }
        if self.holiday {
            t.push(homesm_rules::DayType::Vacation);
        }
        t
    }
}

/// A command the engine sent.
#[derive(Debug, Clone, PartialEq)]
pub struct Sent {
    pub op: String,
    pub device: String,
    pub part: String,
    pub capability: String,
    pub command: String,
    pub args: BTreeMap<String, Data>,
    pub cause: Cause,
    /// Who must confirm it first (an unlock after an arrival).
    pub confirm: Option<String>,
    /// The home's quiet hours leave it as it is.
    pub ignores_quiet_hours: bool,
    /// A person ran it by hand.
    pub by_hand: bool,
    /// The person behind the run.
    pub person: Option<homesm_rules::RunPerson>,
    /// The arguments that hold a person's words.
    pub words: Vec<String>,
}

/// The engine, a home, and the time.
pub struct World {
    pub home: FakeHome,
    pub engine: Engine,
    pub now: i64,
    /// Every output that was not a command, in order.
    pub log: Vec<Output>,
    /// Commands not yet answered.
    pub pending: Vec<Sent>,
    /// The copy of the runs the core keeps when the engine asks for one
    /// (`Output::SaveRuns`), taken then: all there is after a power cut.
    pub copy: Value,
}

pub fn example(name: &str) -> Value {
    let path = format!(
        "{}/../../contracts/examples/rules/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

pub fn example_files() -> Vec<(String, Value)> {
    let dir = format!("{}/../../contracts/examples/rules", env!("CARGO_MANIFEST_DIR"));
    let mut out: Vec<(String, Value)> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".json"))
        .map(|n| {
            let v = example(&n);
            (n, v)
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

impl World {
    pub fn new(at: &str) -> World {
        World::with(at, Limits::default())
    }

    pub fn with(at: &str, limits: Limits) -> World {
        World {
            home: FakeHome::new(),
            engine: Engine::new(limits),
            now: ms(at),
            log: Vec::new(),
            pending: Vec::new(),
            copy: Value::Null,
        }
    }

    pub fn put(&mut self, v: Value) -> Document {
        match self.engine.put(v, &self.home, self.now) {
            Ok(d) => d,
            Err(p) => panic!("refused: {p:#?}"),
        }
    }

    pub fn refused(&mut self, v: Value) -> Vec<Problem> {
        match self.engine.put(v, &self.home, self.now) {
            Ok(_) => panic!("expected problems"),
            Err(p) => p,
        }
    }

    /// The examples a rule needs: the routine and the scene.
    pub fn with_examples(mut self) -> World {
        self.put(example("good-night.routine.json"));
        self.put(example("evening.scene.json"));
        self
    }

    /// Sets a value in the home and tells the engine, as the core would.
    pub fn change(&mut self, d: &str, p: &str, c: &str, v: &str, data: Data) {
        self.change_by(d, p, c, v, data, None);
    }

    pub fn change_by(&mut self, d: &str, p: &str, c: &str, v: &str, data: Data, cause: Option<Cause>) {
        let old = self.home.set(d, p, c, v, data.clone(), self.now);
        match &cause {
            Some(c0) => {
                self.home.causes.insert(vk(d, p, c, v), c0.clone());
            }
            None => {
                self.home.causes.remove(&vk(d, p, c, v));
            }
        }
        self.engine.on_value(
            &self.home,
            self.now,
            d,
            p,
            c,
            v,
            old.as_ref(),
            &data,
            cause.as_ref(),
        );
        self.collect();
    }

    /// Sets a value without telling the engine (the state before a test).
    pub fn preset(&mut self, d: &str, p: &str, c: &str, v: &str, data: Data) {
        self.home.set(d, p, c, v, data, self.now);
    }

    pub fn event(&mut self, d: &str, p: &str, c: &str, e: &str, data: &[(&str, Data)]) {
        let data: BTreeMap<String, Data> = data.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect();
        self.engine.on_event(&self.home, self.now, d, p, c, e, &data);
        self.collect();
    }

    /// A person arrives or leaves, as the core says it: the person's change,
    /// then the household's when it changed with it.
    pub fn presence(&mut self, person: &str, home: bool) {
        let change = if home {
            homesm_rules::PresenceChange::Arrives
        } else {
            homesm_rules::PresenceChange::Leaves
        };
        self.change_presence(person, change, |h| h.person_home(person, home));
    }

    /// A person away from home moves from one zone to another (or none), as
    /// the core says it: leaving the one, then arriving at the other.
    pub fn zone(&mut self, person: &str, to: Option<&str>) {
        let from = self.home.people.get(person).and_then(|p| p.zone.clone());
        if let Some(p) = self.home.people.get_mut(person) {
            p.home = Some(false);
            p.zone = to.map(str::to_owned);
        }
        for (change, zone) in [
            (homesm_rules::PresenceChange::Leaves, from),
            (homesm_rules::PresenceChange::Arrives, to.map(str::to_owned)),
        ] {
            let Some(zone) = zone else { continue };
            let input = homesm_rules::PresenceInput::Person {
                person: person.into(),
                change,
                zone: Some(zone),
                cause: None,
            };
            self.engine.on_presence(&self.home, self.now, &input);
        }
        self.collect();
    }

    /// A person falls asleep or wakes up.
    pub fn sleep(&mut self, person: &str, asleep: bool) {
        let change = if asleep {
            homesm_rules::PresenceChange::FallsAsleep
        } else {
            homesm_rules::PresenceChange::WakesUp
        };
        self.change_presence(person, change, |h| h.person_asleep(person, asleep));
    }

    fn change_presence(
        &mut self,
        person: &str,
        change: homesm_rules::PresenceChange,
        f: impl FnOnce(&mut FakeHome),
    ) {
        let before = homesm_rules::household_of(&self.home).occupancy;
        f(&mut self.home);
        let input = homesm_rules::PresenceInput::Person {
            person: person.into(),
            change,
            zone: None,
            cause: None,
        };
        self.engine.on_presence(&self.home, self.now, &input);
        let after = homesm_rules::household_of(&self.home).occupancy;
        if before != after {
            let input = homesm_rules::PresenceInput::Household {
                from: before,
                to: after,
                person: Some(person.into()),
                change,
                cause: None,
            };
            self.engine.on_presence(&self.home, self.now, &input);
        }
        self.collect();
    }

    /// The home's mode changes, as the core says it.
    pub fn set_mode(&mut self, to: HomeMode, cause: Option<Cause>) {
        let from = self.home.household().home_mode;
        self.home.mode = Some(to);
        let input = homesm_rules::PresenceInput::HomeMode { from, to, cause };
        self.engine.on_presence(&self.home, self.now, &input);
        self.collect();
    }

    /// Moves time forward, waking the engine at every moment it asked for.
    pub fn advance(&mut self, by: i64) {
        let until = self.now + by;
        let mut guard = 0;
        while let Some(w) = self.engine.next_wake() {
            if w > until {
                break;
            }
            guard += 1;
            assert!(guard < 100_000, "the engine keeps waking");
            self.now = self.now.max(w);
            self.engine.tick(&self.home, self.now);
            self.collect();
        }
        self.now = until;
    }

    pub fn advance_to(&mut self, at: &str) {
        let t = ms(at);
        self.advance(t - self.now);
    }

    pub fn collect(&mut self) {
        let outputs = self.engine.take_outputs();
        // The core takes the copy once the outputs are carried out.
        if outputs.iter().any(|o| matches!(o, Output::SaveRuns)) {
            self.copy = self.engine.save_kept_runs();
        }
        for o in outputs {
            match o {
                Output::Command {
                    op,
                    device,
                    part,
                    capability,
                    command,
                    args,
                    cause,
                    confirm,
                    ignores_quiet_hours,
                    by_hand,
                    person,
                    words,
                    ..
                } => self.pending.push(Sent {
                    op,
                    device,
                    part,
                    capability,
                    command,
                    args,
                    cause,
                    confirm,
                    ignores_quiet_hours,
                    by_hand,
                    person,
                    words,
                }),
                other => self.log.push(other),
            }
        }
    }

    /// Takes the commands sent so far, without answering them.
    pub fn sent(&mut self) -> Vec<Sent> {
        self.collect();
        std::mem::take(&mut self.pending)
    }

    /// Answers one command, without changing the home.
    pub fn outcome(&mut self, op: &str, o: Outcome) {
        self.engine
            .on_command_outcome(&self.home, self.now, op, o, Some("the test said so"));
        self.collect();
    }

    /// Carries out every command sent so far, like a module that confirms:
    /// the home changes (with the command's cause), then the outcome comes.
    pub fn confirm_all(&mut self) -> Vec<Sent> {
        let mut all = Vec::new();
        for _ in 0..20 {
            let sent = self.sent();
            if sent.is_empty() {
                break;
            }
            for s in &sent {
                self.carry_out(s);
                self.engine.on_command_outcome(
                    &self.home,
                    self.now,
                    &s.op,
                    Outcome::Confirmed,
                    Some("the device reported it"),
                );
                self.collect();
            }
            all.extend(sent);
        }
        all
    }

    fn carry_out(&mut self, s: &Sent) {
        let (value, data) = match (s.capability.as_str(), s.command.as_str()) {
            ("onoff", "turn_on") => ("on", Data::Bool(true)),
            ("onoff", "turn_off") => ("on", Data::Bool(false)),
            ("onoff", "toggle") => {
                let on = self.home.get(&s.device, &s.part, "onoff", "on") == Some(Data::Bool(true));
                ("on", Data::Bool(!on))
            }
            ("level", "set_level") => ("level", s.args.get("level").cloned().unwrap_or(Data::Null)),
            ("color_temperature", _) => ("kelvin", s.args.get("kelvin").cloned().unwrap_or(Data::Null)),
            ("color", _) => ("color", s.args.get("color").cloned().unwrap_or(Data::Null)),
            ("light_effect", "set_effect") => ("effect", s.args.get("effect").cloned().unwrap_or(Data::Null)),
            _ => return,
        };
        self.change_by(
            &s.device,
            &s.part,
            &s.capability,
            value,
            data,
            Some(s.cause.clone()),
        );
    }

    pub fn traces(&self, kind: DocKind, id: &str) -> Vec<Trace> {
        self.engine.traces(kind, id)
    }

    pub fn last_trace(&self, id: &str) -> Trace {
        self.engine
            .traces(DocKind::Rule, id)
            .into_iter()
            .next()
            .expect("a trace")
    }

    pub fn ended(&self) -> Vec<(String, String)> {
        self.log
            .iter()
            .filter_map(|o| match o {
                Output::RunEnded { id, result, .. } => Some((id.clone(), result.clone())),
                _ => None,
            })
            .collect()
    }

    pub fn notifications(&self) -> Vec<Output> {
        self.log
            .iter()
            .filter(|o| matches!(o, Output::Notify { .. }))
            .cloned()
            .collect()
    }
}

/// A command as `device.capability.command`, for short assertions.
pub fn short(s: &Sent) -> String {
    format!("{}.{}.{}", s.device, s.capability, s.command)
}

/// Every number as a float, so that `30` and `30.0` compare equal.
pub fn normalise(v: &Value) -> Value {
    match v {
        Value::Number(n) => serde_json::json!(n.as_f64().unwrap()),
        Value::Array(a) => Value::Array(a.iter().map(normalise).collect()),
        Value::Object(m) => Value::Object(m.iter().map(|(k, x)| (k.clone(), normalise(x))).collect()),
        other => other.clone(),
    }
}

/// The problems at a pointer, by code.
pub fn has(problems: &[Problem], at: &str, code: homesm_rules::ProblemCode) -> bool {
    problems.iter().any(|p| p.at == at && p.code == code)
}

/// The test home with chat on: Family, a conversation Trip that allows
/// passing on and Garden that does not, two groups of people, and what the
/// three chat examples name, with their routines.
pub fn chat_world_at(at: &str) -> World {
    chat_world_with(at, Limits::default())
}

/// [`chat_world_at`] with the engine's limits.
pub fn chat_world_with(at: &str, limits: Limits) -> World {
    let mut w = World::with(at, limits);
    FakeHome::chat_on(&mut w.home);
    FakeHome::conversation(&mut w.home, "cv_trip", "Trip", true);
    FakeHome::conversation(&mut w.home, "cv_garden", "Garden", false);
    w.home.group("g_kids", "Kids", &["u_ben"]);
    w.home.group("g_hosts", "Hosts", &["u_amy", "u_ben"]);
    w.home.add(
        "d_front_door",
        "Front door",
        "doorbell",
        "p_hall",
        vec![
            with_feature(cap("camera", &["person", "motion"]), "snapshot"),
            cap("lock", &["state"]),
        ],
    );
    w.home
        .devices
        .get_mut("d_front_door")
        .unwrap()
        .parts
        .push(PartInfo {
            id: "doorbell".into(),
            kind: Some("doorbell".into()),
            capabilities: vec![cap("button", &[])],
        });
    w.home.add(
        "d_old_camera",
        "Old camera",
        "camera",
        "p_garden",
        vec![cap("camera", &["motion"])],
    );
    w.home.add(
        "d_porch_light",
        "Porch light",
        "light",
        "p_garden",
        vec![cap("onoff", &["on"])],
    );
    w.home.add(
        "d_to_do",
        "To do",
        "list",
        "p_home",
        vec![cap("list", &["open", "due"])],
    );
    w.home.add(
        "d_washing_machine",
        "Washing machine",
        "plug",
        "p_kitchen",
        vec![cap("onoff", &["on"]), cap("power_measurement", &["power"])],
    );
    w.put(example("good-night.routine.json"));
    w.put(example("porch-light-10-min.routine.json"));
    w
}

/// A message said to the home in a conversation, written at home.
pub fn message(id: &str, conversation: &str, writer: &str, text: &str) -> MessageIn {
    MessageIn {
        id: id.into(),
        conversation: conversation.into(),
        writer: Some(writer.into()),
        at_home: true,
        text: text.into(),
        picture: false,
        said_to_home: true,
        at_panel: false,
        waited_ms: 0,
        reply_to: None,
    }
}

impl World {
    /// The core stored a message and tells the engine.
    pub fn hear(&mut self, m: &MessageIn) -> Heard {
        let h = self.engine.on_message(&self.home, self.now, m);
        self.collect();
        h
    }

    /// The core tells the engine what it did with a step's message.
    pub fn stored(&mut self, key: &MessageKey, s: Stored) {
        self.engine.on_message_stored(&self.home, self.now, key, s);
        self.collect();
    }

    /// Stores every message the engine asked for, in order, as chat would.
    pub fn store_all(&mut self) -> Vec<Output> {
        let out: Vec<Output> = self.messages();
        let keys: Vec<MessageKey> = out
            .iter()
            .filter_map(|o| match o {
                Output::Message { key, .. } => Some(key.clone()),
                _ => None,
            })
            .collect();
        self.log.retain(|o| !matches!(o, Output::Message { .. }));
        for (n, k) in keys.iter().enumerate() {
            self.stored(k, Stored::Stored(format!("m_home{n}")));
        }
        out
    }

    /// A person presses a button of a message.
    pub fn press(&mut self, key: &MessageKey, button: &str, person: &str) -> Taken {
        let by = Answerer {
            person: person.into(),
            at_home: true,
        };
        let t = self
            .engine
            .on_message_answer(&self.home, self.now, key, button, &by);
        self.collect();
        t
    }

    /// The messages the engine asked to write, not yet stored.
    pub fn messages(&self) -> Vec<Output> {
        self.log
            .iter()
            .filter(|o| matches!(o, Output::Message { .. }))
            .cloned()
            .collect()
    }

    /// The marks under messages the engine put out: (message, mark, rule).
    pub fn marks(&self) -> Vec<(String, &'static str, Option<String>)> {
        self.log
            .iter()
            .filter_map(|o| match o {
                Output::MessageMark {
                    message, mark, rule, ..
                } => Some((message.clone(), mark.as_str(), rule.clone())),
                _ => None,
            })
            .collect()
    }
}

/// The key of a message output.
pub fn key_of(o: &Output) -> MessageKey {
    match o {
        Output::Message { key, .. } => key.clone(),
        other => panic!("not a message: {other:?}"),
    }
}
