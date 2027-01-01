//! Bringing a home in (docs/contracts/api.md, "Bringing a home in"): the
//! package is kept in the data folder; read a line at a time it gives the
//! check, and the run writes the home to `home.db` in one transaction (a
//! second reading of the file, on the writer thread), then its history in
//! batches (a third, on a thread of its own), then restarts the core.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{BufRead, BufReader, Read as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body as HttpBody;
use axum::extract::State;
use axum::http::StatusCode;
use futures_util::StreamExt;
use homesm_base::time::now_ms;
use homesm_protocol as proto;
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value as Json, json};

use super::{
    BATCH, FORMAT, Ids, MAX_DEVICES, MAX_DOCUMENTS, MAX_ITEMS, MAX_LINE, MAX_PACKAGE, MAX_PEOPLE, MAX_PLACES,
    MAX_SCREENS, MAX_VALUES, folder, free_id, id_ok, own_module, same_hardware, translate,
};
use crate::api::{ApiError, Auth, Body, Principal, R, St, accepted, created, no_content, ok};
use crate::building::Kind;
use crate::core::{Core, lock};
use crate::db::{ACTIVITY_BUCKET, SAMPLE_BUCKET};
use crate::events::Topic;
use crate::model::{DeviceRec, FIRST_HOME, MAX_NAME, PartOverride, Right};

/// The package that waits, and one being brought in.
fn file(data: &Path) -> PathBuf {
    folder(data).join("import.ndjson")
}
fn running(data: &Path) -> PathBuf {
    folder(data).join("import.running")
}

fn need(p: &Principal) -> Result<(), ApiError> {
    crate::api::need_session(p)?;
    p.need_installation(Right::Administer)
}

// ------------------------------------------------------------------ lines

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Head {
    pub format: u64,
    pub made: String,
    #[serde(default)]
    pub homesm: String,
    #[serde(default)]
    pub installation: String,
    pub home: HeadHome,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct HeadHome {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub kind: Option<String>,
    /// Its own time zone and location: left out when it used its
    /// installation's.
    #[serde(default)]
    pub time_zone: Option<String>,
    #[serde(default)]
    pub location: Option<Location>,
    /// Energy was on in it (energy/switch.rs): on in the home it comes into.
    /// A package made before the switch says nothing, and the home is
    /// decided by the upgrade's rule at the load after it comes in.
    #[serde(default)]
    pub energy_on: Option<bool>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub(crate) struct Location {
    pub latitude: f64,
    pub longitude: f64,
}

impl HeadHome {
    /// Its own time zone, when this machine knows it, and its location,
    /// when it is one: as `home_time` keeps them.
    fn own_time(&self) -> (Option<String>, Option<String>) {
        let zone = self.time_zone.clone().filter(|z| {
            let known = homesm_base::tz::TimeZone::named(z).is_some();
            if !known {
                tracing::warn!(
                    "{}: the time zone {z} is unknown here; the installation's is used",
                    self.id
                );
            }
            known
        });
        let place = self
            .location
            .filter(|l| (-90.0..=90.0).contains(&l.latitude) && (-180.0..=180.0).contains(&l.longitude))
            .map(|l| format!("{},{}", l.latitude, l.longitude));
        (zone, place)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct PlaceLine {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub order: i64,
    #[serde(default)]
    pub icon: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct DeviceLine {
    pub id: String,
    pub module: String,
    pub module_device: String,
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub kind_declared_by: Option<String>,
    #[serde(default)]
    pub place: Option<String>,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub added: i64,
    #[serde(default)]
    pub icon: Option<String>,
    pub info: proto::Device,
    #[serde(default)]
    pub parts: BTreeMap<String, PartOverride>,
    #[serde(default)]
    pub part_map: BTreeMap<String, String>,
    #[serde(default)]
    pub fixture: bool,
}

#[derive(Debug, Deserialize)]
pub(crate) struct HelperLine {
    device: String,
    settings: Json,
}

/// An event of a calendar kept in HomeSM, with its calendar's `soon`.
#[derive(Debug, Deserialize)]
pub(crate) struct CalendarEventLine {
    calendar: String,
    id: String,
    title: String,
    starts: String,
    ends: String,
    #[serde(default)]
    repeat: Option<String>,
    #[serde(default)]
    except: Option<String>,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    added: i64,
    #[serde(default)]
    soon: Option<i64>,
    #[serde(default)]
    zone: Option<String>,
    #[serde(default)]
    place: Option<String>,
    #[serde(default)]
    place_zone: Option<String>,
    #[serde(default)]
    people: Option<Json>,
    #[serde(default)]
    tags: Option<Json>,
    #[serde(default)]
    colour: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    busy: Option<bool>,
    #[serde(default)]
    private: Option<bool>,
    #[serde(default)]
    reminders: Option<Json>,
    #[serde(default)]
    repeat_skip: Option<String>,
    #[serde(default)]
    overrides: Option<Vec<Json>>,
    #[serde(default)]
    attendees: Option<Json>,
    #[serde(default)]
    created: Option<i64>,
    #[serde(default)]
    changed: Option<i64>,
    #[serde(default)]
    created_by: Option<String>,
    #[serde(default)]
    sequence: Option<i64>,
    #[serde(default)]
    origin: Option<Json>,
    #[serde(default)]
    place_point: Option<String>,
    #[serde(default)]
    end_zone: Option<String>,
    icon: Option<String>,
    #[serde(default)]
    star: Option<bool>,
    #[serde(default)]
    lists: Option<Json>,
}

/// A calendar's settings (format 2): its owner, levels and grants, never
/// `trusted`, which the installation that reads it decides.
#[derive(Debug, Deserialize)]
pub(crate) struct CalendarLine {
    device: String,
    #[serde(default)]
    soon: Option<i64>,
    #[serde(default)]
    owner: Option<String>,
    #[serde(default)]
    people: Option<Json>,
    #[serde(default)]
    colour: Option<String>,
    #[serde(default)]
    levels: Option<Json>,
    #[serde(default)]
    grants: Option<Json>,
    #[serde(default)]
    mark: Option<String>,
    #[serde(default)]
    edit: Option<bool>,
    #[serde(default)]
    every: Option<i64>,
    #[serde(default)]
    ai: Option<bool>,
    #[serde(default)]
    speakers: Option<bool>,
    #[serde(default)]
    package: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ItemLine {
    list: String,
    id: String,
    text: String,
    #[serde(default)]
    done: bool,
    #[serde(default)]
    due: Option<String>,
    #[serde(default)]
    added: i64,
    #[serde(default)]
    done_at: Option<i64>,
    #[serde(default)]
    added_by: Option<String>,
    #[serde(default)]
    done_by: Option<String>,
    #[serde(default)]
    position: i64,
    #[serde(default)]
    changed: i64,
    #[serde(default)]
    more: Option<Json>,
}

/// A list's kind, and whether it was chosen as its kind's default.
#[derive(Debug, Deserialize)]
pub(crate) struct ListLine {
    device: String,
    kind: String,
    #[serde(default)]
    default: bool,
    /// Its own sections.
    #[serde(default)]
    more: Option<Json>,
}

/// A text a list remembers.
#[derive(Debug, Deserialize)]
pub(crate) struct RememberedLine {
    list: String,
    text: String,
    #[serde(default)]
    uses: i64,
    #[serde(default)]
    last: i64,
    #[serde(default)]
    section: Option<String>,
    #[serde(default)]
    quantity: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct DocLine {
    #[serde(rename = "type")]
    kind: String,
    id: String,
    document: Json,
    #[serde(default)]
    changed: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ScreenLine {
    owner: String,
    document: Json,
}

/// A group a screen or a choice names: what it is, never its rights or
/// people.
#[derive(Debug, Deserialize)]
pub(crate) struct GroupLine {
    id: String,
    #[serde(default)]
    preset: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

/// A wall panel: its name, start screen and clock; never a PIN.
#[derive(Debug, Deserialize)]
pub(crate) struct PanelLine {
    id: String,
    document: Json,
}

/// The group whose screen a person follows, by an administrator's choice.
#[derive(Debug, Deserialize)]
pub(crate) struct ScreenGroupLine {
    person: String,
    group: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct PersonLine {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub colour: Option<String>,
    #[serde(default)]
    pub region: Option<Json>,
    /// The language alone, in a package of a home whose `home.db` had format 12 or lower.
    #[serde(default)]
    pub language: Option<String>,
    /// What the children call them (`Person.kids_name`).
    #[serde(default)]
    pub kids_name: Option<String>,
    /// A child's four wishes (`/people/{id}/wishes`).
    #[serde(default)]
    pub wishes: Option<Vec<WishLine>>,
    #[serde(default)]
    pub presence: Option<PresenceLine>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct WishLine {
    icon: String,
    text: String,
}

/// How HomeSM shows things to a person, as a package names it: each choice
/// kept when it is one the API would take, else left out.
pub(super) fn region_of(p: &PersonLine) -> Option<String> {
    let region = match (&p.region, &p.language) {
        (Some(v), _) => crate::region::Region::from_json(v),
        (None, Some(language)) => crate::region::Region::from_json(&json!({ "language": language })),
        (None, None) => return None,
    };
    region.doc()
}

/// What the children call a person, as a package names it: kept when it
/// is one the API would take, else left out.
fn kids_name_of(p: &PersonLine) -> Option<String> {
    p.kids_name
        .as_deref()
        .map(|k| k.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|k| !k.is_empty() && k.chars().count() <= crate::api::MAX_KIDS_NAME)
}

/// A child's four wishes, as a package names them: kept when they are
/// four the API would take, else left out (the usual four).
fn wishes_of(p: &PersonLine) -> Vec<(String, String)> {
    let Some(list) = &p.wishes else {
        return Vec::new();
    };
    let ok: Vec<(String, String)> = list
        .iter()
        .filter_map(|w| {
            let icon = crate::calendars::edit::icon_of(&w.icon).ok()?;
            let text = w.text.split_whitespace().collect::<Vec<_>>().join(" ");
            let n = text.chars().count();
            (n > 0 && n <= crate::calendars::kids::MAX_CHILD_WISH).then_some((icon, text))
        })
        .collect();
    if ok.len() == crate::calendars::kids::CHILD_WISHES && list.len() == ok.len() {
        ok
    } else {
        Vec::new()
    }
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct PresenceLine {
    role: String,
    #[serde(default)]
    tracking: bool,
    share: String,
    #[serde(default)]
    leave_delay_ms: i64,
    #[serde(default)]
    sources: Json,
    #[serde(default)]
    own_location: bool,
    #[serde(default = "yes")]
    on_map: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Deserialize)]
pub(crate) struct HouseholdLine {
    #[serde(default)]
    activity: Option<Json>,
    #[serde(default)]
    holiday: Option<Json>,
    /// What changes the home's mode by itself, a document with its format.
    #[serde(default)]
    home_mode: Option<Json>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct QuietLine {
    document: Json,
}

/// What was brought into a meter value before the package was made
/// (energy/brought.rs): HomeSM's own first hour of it, and the imports'
/// record.
#[derive(Debug, Deserialize)]
pub(crate) struct ImportedLine {
    value: i64,
    own_first: i64,
    document: Json,
}

/// A home's energy budget and goal, with the people of the package who
/// turned its alert on.
#[derive(Debug, Deserialize)]
pub(crate) struct BudgetLine {
    document: Json,
    #[serde(default)]
    alert: Vec<String>,
}

/// Whether a package's budget is one `PUT /energy/budget` takes.
fn budget_ok(b: &BudgetLine) -> bool {
    b.document.is_object()
        && crate::energy::budget::Settings::of(&b.document.to_string())
            .check()
            .is_ok()
}

#[derive(Debug, Deserialize)]
pub(crate) struct ActivityLine {
    t: i64,
    what: String,
    #[serde(default)]
    device: Option<String>,
    #[serde(default)]
    part: Option<String>,
    #[serde(default)]
    capability: Option<String>,
    #[serde(default)]
    value: Option<String>,
    #[serde(default)]
    data: Option<String>,
    #[serde(default)]
    outcome: Option<String>,
    #[serde(default)]
    cause_by: Option<String>,
    #[serde(default)]
    cause_id: Option<String>,
    #[serde(default)]
    parent: Option<String>,
    #[serde(default)]
    text: Option<String>,
}

#[derive(Debug, Deserialize)]
struct EndLine {
    lines: usize,
}

/// A summary line: `[hour or 5min, value number, start, mean, min, max,
/// sum, last]`, and the row's flags as a ninth when it has any.
#[derive(Debug)]
pub(crate) struct Stat {
    period: String,
    n: i64,
    start: i64,
    figures: [Option<f64>; 5],
    flags: u32,
}

impl<'de> Deserialize<'de> for Stat {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Stat, D::Error> {
        struct Seq;
        impl<'de> serde::de::Visitor<'de> for Seq {
            type Value = Stat;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("[period, value, start, mean, min, max, sum, last] and its flags")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut s: A) -> Result<Stat, A::Error> {
                use serde::de::Error;
                let short = |i: usize| A::Error::invalid_length(i, &"8 or 9 items");
                let period: String = s.next_element()?.ok_or_else(|| short(0))?;
                let n: i64 = s.next_element()?.ok_or_else(|| short(1))?;
                let start: i64 = s.next_element()?.ok_or_else(|| short(2))?;
                let mut figures = [None; 5];
                for (i, f) in figures.iter_mut().enumerate() {
                    *f = s.next_element::<Option<f64>>()?.ok_or_else(|| short(3 + i))?;
                }
                let flags = s.next_element::<u32>()?.unwrap_or(0);
                if s.next_element::<serde::de::IgnoredAny>()?.is_some() {
                    return Err(short(10));
                }
                Ok(Stat {
                    period,
                    n,
                    start,
                    figures,
                    flags,
                })
            }
        }
        d.deserialize_seq(Seq)
    }
}

/// One line as serde reads it: every member it knows, none of the others.
#[derive(Deserialize, Default)]
struct RawLine {
    package: Option<Head>,
    place: Option<PlaceLine>,
    device: Option<Box<DeviceLine>>,
    helper: Option<HelperLine>,
    list: Option<ListLine>,
    list_item: Option<ItemLine>,
    list_remembered: Option<RememberedLine>,
    calendar: Option<CalendarLine>,
    calendar_event: Option<Box<CalendarEventLine>>,
    document: Option<DocLine>,
    screen: Option<ScreenLine>,
    group: Option<GroupLine>,
    panel: Option<PanelLine>,
    screen_group: Option<ScreenGroupLine>,
    person: Option<PersonLine>,
    household: Option<HouseholdLine>,
    quiet_hours: Option<QuietLine>,
    zones: Option<QuietLine>,
    tariffs: Option<QuietLine>,
    energy_settings: Option<Json>,
    energy_budget: Option<BudgetLine>,
    energy_bill: Option<QuietLine>,
    energy_fix: Option<QuietLine>,
    energy_import: Option<ImportedLine>,
    energy_session: Option<Json>,
    value: Option<(i64, String, String, String, String)>,
    sample: Option<(i64, i64, Option<f64>)>,
    state: Option<(i64, i64, i64)>,
    stat: Option<Stat>,
    activity: Option<Box<ActivityLine>>,
    end: Option<EndLine>,
}

pub(crate) enum Line {
    Package(Head),
    Place(PlaceLine),
    Device(Box<DeviceLine>),
    Helper(HelperLine),
    List(ListLine),
    Item(ItemLine),
    Remembered(RememberedLine),
    Calendar(CalendarLine),
    CalendarEvent(Box<CalendarEventLine>),
    Document(DocLine),
    Screen(ScreenLine),
    Group(GroupLine),
    Panel(PanelLine),
    ScreenGroup(ScreenGroupLine),
    Person(PersonLine),
    Household(HouseholdLine),
    Quiet(QuietLine),
    /// A home's zones for people, as stored.
    Zones(QuietLine),
    /// A home's own tariffs, as stored.
    Tariffs(QuietLine),
    /// The home's energy settings (`phases_apart`, its main fuse).
    EnergySettings(Json),
    EnergyBudget(BudgetLine),
    /// One of the home's bills, as stored.
    EnergyBill(QuietLine),
    /// One of the home's hour fixes, as stored.
    EnergyFix(QuietLine),
    /// What was brought into a meter value.
    EnergyImport(ImportedLine),
    /// A charging session that ended (energy/sessions.rs).
    EnergySession(Json),
    Value(i64, String, String, String, String),
    Sample(i64, i64, Option<f64>),
    State(i64, i64, i64),
    Stat(Stat),
    Activity(Box<ActivityLine>),
    End(usize),
    /// A line this program does not know: skipped.
    Unknown,
}

fn parse(bytes: &[u8]) -> Result<Line, String> {
    let r: RawLine = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    Ok(if let Some(x) = r.package {
        Line::Package(x)
    } else if let Some(x) = r.place {
        Line::Place(x)
    } else if let Some(x) = r.device {
        Line::Device(x)
    } else if let Some(x) = r.helper {
        Line::Helper(x)
    } else if let Some(x) = r.list {
        Line::List(x)
    } else if let Some(x) = r.list_item {
        Line::Item(x)
    } else if let Some(x) = r.list_remembered {
        Line::Remembered(x)
    } else if let Some(x) = r.calendar {
        Line::Calendar(x)
    } else if let Some(x) = r.calendar_event {
        Line::CalendarEvent(x)
    } else if let Some(x) = r.document {
        Line::Document(x)
    } else if let Some(x) = r.screen {
        Line::Screen(x)
    } else if let Some(x) = r.group {
        Line::Group(x)
    } else if let Some(x) = r.panel {
        Line::Panel(x)
    } else if let Some(x) = r.screen_group {
        Line::ScreenGroup(x)
    } else if let Some(x) = r.person {
        Line::Person(x)
    } else if let Some(x) = r.household {
        Line::Household(x)
    } else if let Some(x) = r.quiet_hours {
        Line::Quiet(x)
    } else if let Some(x) = r.zones {
        Line::Zones(x)
    } else if let Some(x) = r.tariffs {
        Line::Tariffs(x)
    } else if let Some(x) = r.energy_settings {
        Line::EnergySettings(x)
    } else if let Some(x) = r.energy_budget {
        Line::EnergyBudget(x)
    } else if let Some(x) = r.energy_bill {
        Line::EnergyBill(x)
    } else if let Some(x) = r.energy_fix {
        Line::EnergyFix(x)
    } else if let Some(x) = r.energy_import {
        Line::EnergyImport(x)
    } else if let Some(x) = r.energy_session {
        Line::EnergySession(x)
    } else if let Some((n, d, p, c, v)) = r.value {
        Line::Value(n, d, p, c, v)
    } else if let Some((n, t, v)) = r.sample {
        Line::Sample(n, t, v)
    } else if let Some((n, t, s)) = r.state {
        Line::State(n, t, s)
    } else if let Some(x) = r.stat {
        Line::Stat(x)
    } else if let Some(x) = r.activity {
        Line::Activity(x)
    } else if let Some(x) = r.end {
        Line::End(x.lines)
    } else {
        Line::Unknown
    })
}

/// A package's lines, one at a time, each at most [`MAX_LINE`] bytes.
pub(crate) struct Lines<R: BufRead> {
    r: R,
    buf: Vec<u8>,
    pub n: usize,
    pub bytes: u64,
}

impl<R: BufRead> Lines<R> {
    pub fn new(r: R) -> Self {
        Lines {
            r,
            buf: Vec::with_capacity(4096),
            n: 0,
            bytes: 0,
        }
    }
}

impl<R: BufRead> Iterator for Lines<R> {
    type Item = Result<Line, String>;
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            self.buf.clear();
            let got = (&mut self.r)
                .take(MAX_LINE as u64 + 1)
                .read_until(b'\n', &mut self.buf);
            match got {
                Ok(0) => return None,
                Ok(k) => self.bytes += k as u64,
                Err(e) => return Some(Err(e.to_string())),
            }
            self.n += 1;
            if self.buf.len() > MAX_LINE {
                return Some(Err(format!("line {}: longer than 1 MiB", self.n)));
            }
            let text = self.buf.trim_ascii();
            if text.is_empty() {
                continue;
            }
            return Some(parse(text).map_err(|e| format!("line {}: {e}", self.n)));
        }
    }
}

fn open_lines(path: &Path) -> Result<Lines<BufReader<std::fs::File>>, String> {
    let f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    Ok(Lines::new(BufReader::with_capacity(64 * 1024, f)))
}

// ------------------------------------------------------------------ reading a package

/// The charger devices whose sessions a package's check counts at most.
const MAX_SESSION_DEVICES: usize = 1000;

/// What the check keeps of a package: its places, devices and people,
/// and how many of everything else; the documents and screens are read
/// again when it is brought in.
pub(crate) struct Read {
    pub head: Head,
    pub places: Vec<PlaceLine>,
    pub devices: Vec<DeviceLine>,
    pub people: Vec<PersonLine>,
    pub helpers: usize,
    pub items: usize,
    pub documents: usize,
    pub screens: usize,
    /// The groups its screens name, and its wall panels.
    pub groups: usize,
    pub panels: usize,
    pub values: usize,
    pub readings: usize,
    pub statistics: usize,
    pub activity: usize,
    /// The charging sessions of each charger device, by its id in the
    /// package.
    pub sessions: HashMap<String, usize>,
    pub skipped: usize,
    pub bytes: u64,
}

fn bad(msg: impl Into<String>) -> ApiError {
    ApiError::invalid("", msg)
}

fn name_ok(n: &str) -> bool {
    !n.trim().is_empty() && n.chars().count() <= MAX_NAME
}

/// Reads a package through and checks it: its first line, ids, references,
/// counts within the limits, and its last line.
pub(crate) fn read(path: &Path) -> Result<Read, ApiError> {
    let mut lines = open_lines(path).map_err(ApiError::internal)?;
    let head = match lines.next() {
        Some(Ok(Line::Package(h))) => h,
        Some(Err(e)) => return Err(bad(e)),
        _ => {
            return Err(bad(
                "this is not a home's package: its first line is not `package`",
            ));
        }
    };
    if head.format > FORMAT {
        return Err(bad(format!(
            "the package has format {}, newer than this program's {FORMAT}: install a newer HomeSM",
            head.format
        )));
    }
    if !id_ok(&head.home.id, "p_") || !name_ok(&head.home.name) {
        return Err(bad("line 1: the home's id or name"));
    }
    let mut r = Read {
        head,
        places: Vec::new(),
        devices: Vec::new(),
        people: Vec::new(),
        helpers: 0,
        items: 0,
        documents: 0,
        screens: 0,
        groups: 0,
        panels: 0,
        values: 0,
        readings: 0,
        statistics: 0,
        activity: 0,
        sessions: HashMap::new(),
        skipped: 0,
        bytes: 0,
    };
    let mut places: HashSet<String> = HashSet::new();
    let mut devices: HashSet<String> = HashSet::new();
    let mut end = None;
    while let Some(l) = lines.next() {
        let n = lines.n;
        let l = l.map_err(bad)?;
        if end.is_some() {
            return Err(bad(format!("line {n}: after the last line")));
        }
        let at = |what: &str| bad(format!("line {n}: {what}"));
        match l {
            Line::Package(_) => return Err(at("a second `package`")),
            Line::Place(p) => {
                let home = p.id == r.head.home.id;
                if !id_ok(&p.id, "p_") || !name_ok(&p.name) || places.contains(&p.id) {
                    return Err(at("a place's id or name"));
                }
                if home != (p.kind == "home") || (home && p.parent.is_some()) {
                    return Err(at("the home is the one place of type home, at the top"));
                }
                if !home && !p.parent.as_ref().is_some_and(|x| places.contains(x)) {
                    return Err(at("a place's parent comes before it, in the home"));
                }
                if !["home", "floor", "room", "zone"].contains(&p.kind.as_str()) {
                    return Err(at("a place's type"));
                }
                places.insert(p.id.clone());
                r.places.push(p);
            }
            Line::Device(d) => {
                if !id_ok(&d.id, "d_") || !name_ok(&d.name) || devices.contains(&d.id) || d.module.is_empty()
                {
                    return Err(at("a device's id, module or name"));
                }
                if d.place.as_ref().is_some_and(|p| !places.contains(p)) {
                    return Err(at("a device's place is not one of the home's"));
                }
                devices.insert(d.id.clone());
                r.devices.push(*d);
            }
            Line::Helper(h) => {
                if !devices.contains(&h.device) {
                    return Err(at("a helper of no device of the home"));
                }
                r.helpers += 1;
            }
            Line::List(x) => {
                if !devices.contains(&x.device) || crate::lists::Kind::parse(&x.kind).is_none() {
                    return Err(at("a list's kind"));
                }
                if x.more.as_ref().is_some_and(|m| !crate::lists::shop::stored_ok(m)) {
                    return Err(at("a list's sections"));
                }
            }
            Line::Item(i) => {
                if !devices.contains(&i.list)
                    || i.text.chars().count() > crate::lists::MAX_TEXT
                    || !i.id.starts_with("i_")
                    || [&i.added_by, &i.done_by]
                        .iter()
                        .any(|b| b.as_deref().is_some_and(|b| !crate::lists::is_by(b)))
                {
                    return Err(at("a list's item"));
                }
                r.items += 1;
            }
            Line::Remembered(x) => {
                if !devices.contains(&x.list)
                    || x.text.is_empty()
                    || x.text.chars().count() > crate::lists::MAX_TEXT
                {
                    return Err(at("a text a list remembers"));
                }
            }
            Line::Calendar(x) => {
                if !devices.contains(&x.device)
                    || x.levels
                        .as_ref()
                        .is_some_and(|l| crate::calendar::Levels::from_json(l).is_none())
                    || x.grants
                        .as_ref()
                        .is_some_and(|g| crate::calendar::Grants::from_json(g).is_none())
                {
                    return Err(at("a calendar"));
                }
            }
            Line::CalendarEvent(x) => {
                if !devices.contains(&x.calendar)
                    || x.title.chars().count() > crate::calendars::MAX_TITLE
                    || x.notes
                        .as_ref()
                        .is_some_and(|n| n.chars().count() > crate::calendars::MAX_NOTES)
                    || x.id.is_empty()
                    || x.id.len() > 300
                {
                    return Err(at("a calendar's event"));
                }
                r.items += 1;
            }
            Line::Document(d) => {
                if crate::automation::doc_kind(&d.kind).is_none()
                    || d.document.get("id").and_then(Json::as_str) != Some(d.id.as_str())
                    || d.document.get("type").and_then(Json::as_str) != Some(d.kind.as_str())
                {
                    return Err(at("a document's type or id"));
                }
                r.documents += 1;
            }
            Line::Screen(s) => {
                // Kept as the core stores it: `home`, `person:<id>`,
                // `group:<id>`, `panel:<id>`.
                if crate::screen::Owner::parse(&s.owner).is_none() {
                    return Err(at("a screen's owner"));
                }
                r.screens += 1;
            }
            Line::Group(g) => {
                if !id_ok(&g.id, "g_") || g.name.as_deref().is_some_and(|n| !name_ok(n)) {
                    return Err(at("a group's id or name"));
                }
                r.groups += 1;
            }
            Line::Panel(x) => {
                if !id_ok(&x.id, "pn_") || !x.document.get("name").and_then(Json::as_str).is_some_and(name_ok)
                {
                    return Err(at("a wall panel's id or name"));
                }
                r.panels += 1;
            }
            Line::ScreenGroup(x) => {
                if !id_ok(&x.person, "u_") || !(x.group == crate::screens::NO_GROUP || id_ok(&x.group, "g_"))
                {
                    return Err(at("the group a person follows"));
                }
            }
            Line::Person(p) => {
                if !id_ok(&p.id, "u_") || !name_ok(&p.name) || r.people.iter().any(|x| x.id == p.id) {
                    return Err(at("a person's id or name"));
                }
                r.people.push(p);
            }
            Line::Household(_) => {}
            Line::Quiet(q) => {
                if serde_json::from_value::<crate::quiet::Settings>(q.document.clone()).is_err() {
                    return Err(at("quiet hours"));
                }
            }
            Line::Zones(z) => {
                if !z.document.is_object() {
                    return Err(at("zones"));
                }
            }
            // Tariffs that read as tariffs. A device price naming a device
            // the package does not bring prices at its fallback here.
            Line::Tariffs(t) => {
                if crate::energy::tariffs::parse(&t.document, true).is_err() {
                    return Err(at("tariffs"));
                }
            }
            // Settings that read as settings.
            Line::EnergySettings(v) => {
                let fuse_ok = match v.get("main_fuse") {
                    None | Some(Json::Null) => true,
                    Some(f) => crate::energy::phases::MainFuse::parse(f).is_ok(),
                };
                if !v.is_object() || !fuse_ok || v.get("phases_apart").is_some_and(|a| !a.is_boolean()) {
                    return Err(at("the energy settings"));
                }
            }
            // A budget the API would refuse is skipped and counted.
            Line::EnergyBudget(b) => {
                if !budget_ok(&b) {
                    r.skipped += 1;
                }
            }
            // A bill this program does not read, or one `POST` would refuse
            // (gas, more than 400 days), is skipped and counted.
            Line::EnergyBill(b) => {
                if !crate::energy::bills::Bill::of(&b.document).is_some_and(|x| bill_fits(&x)) {
                    r.skipped += 1;
                }
            }
            // So is a fix.
            Line::EnergyFix(f) => {
                if crate::energy::fixes::Fix::of(&f.document).is_none() {
                    r.skipped += 1;
                }
            }
            Line::Value(_, d, ..) => {
                if !devices.contains(&d) {
                    return Err(at("a value of no device of the home"));
                }
                r.values += 1;
            }
            Line::Sample(..) | Line::State(..) => r.readings += 1,
            Line::Stat(..) => r.statistics += 1,
            Line::EnergyImport(..) => {}
            Line::EnergySession(x) => {
                if let Some(d) = x["device"].as_str()
                    && r.sessions.len() < MAX_SESSION_DEVICES
                {
                    *r.sessions.entry(d.to_owned()).or_default() += 1;
                }
            }
            Line::Activity(..) => r.activity += 1,
            Line::End(count) => end = Some((count, n)),
            Line::Unknown => r.skipped += 1,
        }
    }
    let Some((count, n)) = end else {
        return Err(bad("the package was cut off: its last line is missing"));
    };
    if count + 1 != n {
        return Err(bad(format!(
            "the package says it has {count} lines before its last, and has {}",
            n - 1
        )));
    }
    if !places.contains(&r.head.home.id) {
        return Err(bad("the package holds no place for its home"));
    }
    let over = |what: &str, have: usize, max: usize| -> Result<(), ApiError> {
        if have > max {
            Err(bad(format!(
                "a package holds at most {max} {what}; this one {have}"
            )))
        } else {
            Ok(())
        }
    };
    over("places", r.places.len(), MAX_PLACES)?;
    over("devices", r.devices.len(), MAX_DEVICES)?;
    over("documents", r.documents, MAX_DOCUMENTS)?;
    over("screens", r.screens, MAX_SCREENS)?;
    over("groups", r.groups, crate::groups::MAX_GROUPS)?;
    over("wall panels", r.panels, crate::panels::MAX_PANELS)?;
    over("people", r.people.len(), MAX_PEOPLE)?;
    over("list items", r.items, MAX_ITEMS)?;
    over("values", r.values, MAX_VALUES)?;
    r.bytes = lines.bytes;
    Ok(r)
}

/// Whether `POST /energy/bills` would take a bill brought in, but for the
/// day it ends on: electricity alone (the only medium checked), at most 400
/// days, its amounts and note within their bounds, since `GET
/// /energy/bills` checks each against a period's answer.
fn bill_fits(b: &crate::energy::bills::Bill) -> bool {
    use crate::energy::bills::{MAX_AMOUNT, MAX_DAYS, MAX_NOTE};
    let amount = |x: f64, lo: f64| x.is_finite() && (lo..=MAX_AMOUNT).contains(&x);
    b.medium == crate::energy::tariffs::ELECTRICITY
        && b.from <= b.to
        && b.to - b.from < MAX_DAYS
        && amount(b.amount, -MAX_AMOUNT)
        && b.energy_kwh.is_none_or(|x| amount(x, 0.0))
        && b.fixed.is_none_or(|x| amount(x, 0.0))
        && b.note.as_ref().is_none_or(|n| n.chars().count() <= MAX_NOTE)
}

// ------------------------------------------------------------------ the plan

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Where {
    New,
    First,
}

/// What a device of the package becomes here.
#[derive(Debug, Clone)]
pub(crate) enum Fate {
    /// A helper or a list, as it is.
    Brought,
    /// A device here with the same hardware becomes it: the device as it
    /// will be, and the id here whose place it takes.
    Matched(Box<DeviceRec>, String),
    /// This machine, into the first home, or the home's Energy device: the
    /// device here that is it.
    Machine(String),
    /// It waits for its hardware: why, and the device here with the same
    /// hardware that something uses.
    Waiting(&'static str, Option<String>),
    /// Not brought in.
    LeftOut,
}

/// How a package comes in here.
pub(crate) struct Plan {
    pub home: String,
    pub into: Where,
    pub name: String,
    pub name_taken: bool,
    pub kind: Option<Kind>,
    pub building: bool,
    pub ids: Ids,
    pub fates: HashMap<String, Fate>,
    /// Package person to the person here (matched) or to be (new); none
    /// in a building, where they are left out.
    pub people: HashMap<String, (String, bool)>,
    pub first_empty: bool,
}

impl Plan {
    fn id(&self, old: &str) -> String {
        self.ids.get(old).cloned().unwrap_or_else(|| old.to_owned())
    }
}

/// Whether the first home is empty: no place in it, no device but this
/// machine, no document, no screen, no chat file (a package
/// never comes in over a home's messages).
async fn first_empty(core: &Arc<Core>) -> Result<bool, ApiError> {
    let documents = crate::automation::count(core, Some(FIRST_HOME));
    {
        let m = lock(&core.model);
        if documents > 0
            || m.places
                .values()
                .any(|p| p.home == FIRST_HOME && p.id != FIRST_HOME)
            || m.devices.values().any(|d| {
                d.home == FIRST_HOME
                    && d.module != crate::machine::MODULE
                    && d.module != crate::energy::device::MODULE
            })
        {
            return Ok(false);
        }
    }
    let (screens, chat): (i64, bool) = core
        .db
        .call(|dbs| {
            let screens = dbs
                .home
                .query_row(
                    "SELECT count(*) FROM screen WHERE home = ?1",
                    params![FIRST_HOME],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())?;
            Ok((screens, dbs.chat_exists(FIRST_HOME)))
        })
        .await?;
    Ok(screens == 0 && !chat)
}

/// A device's parts with the devices their energy settings name (the part
/// above, `parent`, the part replaced, `replaces`, and a heat part's
/// electricity, `made_by`) by their ids here,
/// as the tariffs' device price is translated.
pub(crate) fn parts_here(
    parts: &BTreeMap<String, PartOverride>,
    ids: &Ids,
) -> BTreeMap<String, PartOverride> {
    let tr = |x: &mut String| {
        if let Some(n) = ids.get(x.as_str()) {
            *x = n.clone();
        }
    };
    let mut out = parts.clone();
    for e in out.values_mut().filter_map(|o| o.energy.as_mut()) {
        if let Some(p) = e.parent.as_mut() {
            tr(&mut p.device);
        }
        if let Some(r) = e.replaces.as_mut() {
            tr(&mut r.device);
        }
        if let Some(b) = e.made_by.as_mut() {
            tr(&mut b.device);
        }
    }
    out
}

/// A device of the package as a device record here, its id and place
/// translated.
fn rec_of(d: &DeviceLine, plan_ids: &Ids, home: &str) -> DeviceRec {
    let tr = |x: &str| plan_ids.get(x).cloned().unwrap_or_else(|| x.to_owned());
    DeviceRec {
        id: tr(&d.id),
        home: home.to_owned(),
        module: d.module.clone(),
        module_device: d.module_device.clone(),
        name: d.name.clone(),
        kind: d.kind.clone(),
        kind_declared_by: d.kind_declared_by.clone(),
        place: d.place.as_deref().map(tr),
        hidden: d.hidden,
        added: d.added,
        info: d.info.clone(),
        parts: parts_here(&d.parts, plan_ids),
        last_events: BTreeMap::new(),
        helper: None,
        icon: d.icon.clone(),
        part_map: d.part_map.clone(),
        replacements: Vec::new(),
        firmware_run: None,
        person: None,
        waiting: None,
        part_of: None,
    }
}

pub(crate) async fn plan(
    core: &Arc<Core>,
    r: &Read,
    into: Where,
    name: Option<&str>,
    kind: Option<&str>,
) -> Result<Plan, ApiError> {
    let first_empty = first_empty(core).await?;
    if into == Where::First && !first_empty {
        return Err(ApiError::conflict(
            "the first home is not empty: bring the home in as a new one",
        ));
    }
    let name = crate::api::check_name("/name", name.unwrap_or(&r.head.home.name))?;
    let now = now_ms();
    let mut plan = {
        let m = lock(&core.model);
        let building = m.building.on;
        let kind = match (kind, building) {
            (Some(_), false) => {
                return Err(ApiError::invalid("/kind", "a home has a kind only in a building"));
            }
            (Some(k), true) => {
                Some(Kind::parse(k).ok_or_else(|| ApiError::invalid("/kind", "residence or common"))?)
            }
            (None, true) => Some(
                r.head
                    .home
                    .kind
                    .as_deref()
                    .and_then(Kind::parse)
                    .unwrap_or(Kind::Residence),
            ),
            (None, false) => None,
        };
        if into == Where::New && m.homes().len() >= crate::installation::MAX_HOMES {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "limit_reached",
                format!(
                    "at most {} homes in an installation",
                    crate::installation::MAX_HOMES
                ),
            ));
        }
        let lower = name.to_lowercase();
        let name_taken = m.homes().iter().any(|h| {
            !(into == Where::First && h.id == FIRST_HOME) && m.home_name(&h.id).to_lowercase() == lower
        });
        // The home: its own id where it is free (never the first home's,
        // which every installation has), else one from its name.
        let home = match into {
            Where::First => FIRST_HOME.to_owned(),
            Where::New => {
                let own = &r.head.home.id;
                if *own != FIRST_HOME && !m.places.contains_key(own) {
                    own.clone()
                } else {
                    let base = format!("p_{}", homesm_base::ids::slug(&name, 40));
                    let base = if base == "p_" { "p_home".to_owned() } else { base };
                    free_id(&base, |x| m.places.contains_key(x), "p_", true)
                }
            }
        };
        let mut ids: Ids = HashMap::new();
        if home != r.head.home.id {
            ids.insert(r.head.home.id.clone(), home.clone());
        }
        let mut used: HashSet<String> = HashSet::new();
        used.insert(home.clone());
        for p in r.places.iter().filter(|p| p.id != r.head.home.id) {
            let id = free_id(
                &p.id,
                |x| m.places.contains_key(x) || used.contains(x),
                "p_",
                true,
            );
            used.insert(id.clone());
            if id != p.id {
                ids.insert(p.id.clone(), id);
            }
        }
        Plan {
            home,
            into,
            name,
            name_taken,
            kind,
            building,
            ids,
            fates: HashMap::new(),
            people: HashMap::new(),
            first_empty,
        }
    };
    // Devices: the hardware matched with what is here and free.
    let mut candidates: Vec<(String, DeviceRec)> = Vec::new();
    {
        let m = lock(&core.model);
        let machine = m
            .devices
            .values()
            .find(|d| d.module == crate::machine::MODULE && d.home == FIRST_HOME)
            .map(|d| d.id.clone());
        // The home's Energy device here, which the package's becomes.
        let energy = crate::energy::device::of_home(&m, &plan.home);
        let mut taken: HashSet<String> = HashSet::new();
        for d in &r.devices {
            let fate = if d.module == crate::machine::MODULE {
                match (&machine, into) {
                    (Some(id), Where::First) => Fate::Machine(id.clone()),
                    _ => Fate::LeftOut,
                }
            } else if d.module == crate::energy::device::MODULE {
                // The home's own here, or, in a new home, the package's
                // becomes the new home's own (energy/device.rs, `of_home`).
                match (&energy, into) {
                    (Some(id), _) => Fate::Machine(id.clone()),
                    (None, Where::New) => Fate::Brought,
                    (None, Where::First) => Fate::LeftOut,
                }
            } else if own_module(&d.module) || d.module == crate::helpers::MODULE {
                Fate::Brought
            } else {
                let found = m.devices.values().find(|x| {
                    x.waiting.is_none()
                        && x.in_no_room()
                        && !own_module(&x.module)
                        && !taken.contains(&x.id)
                        && !(m.building.on && m.building.occupied(&x.home))
                        && same_hardware(x, &d.module, &d.info)
                });
                match found {
                    Some(x) => {
                        taken.insert(x.id.clone());
                        candidates.push((d.id.clone(), x.clone()));
                        // Decided below, once its uses are known.
                        Fate::Waiting("in_use", Some(x.id.clone()))
                    }
                    None if !lock(&core.host.mods).contains_key(&d.module) => {
                        Fate::Waiting("no_module", None)
                    }
                    None => Fate::Waiting("no_match", None),
                }
            };
            plan.fates.insert(d.id.clone(), fate);
        }
    }
    let mut free: HashMap<String, DeviceRec> = HashMap::new();
    for (pkg, x) in candidates {
        if !crate::replace::in_use(core, &x).await? {
            free.insert(pkg, x);
        }
    }
    // Device ids: the package's where they are free.
    {
        let m = lock(&core.model);
        let mut used: HashSet<String> = HashSet::new();
        for d in &r.devices {
            if let Some(Fate::Machine(id)) = plan.fates.get(&d.id) {
                if *id != d.id {
                    plan.ids.insert(d.id.clone(), id.clone());
                }
                continue;
            }
            let replaces = free.get(&d.id).map(|x| x.id.clone());
            let id = free_id(
                &d.id,
                |x| (m.devices.contains_key(x) && Some(x) != replaces.as_deref()) || used.contains(x),
                "d_",
                false,
            );
            used.insert(id.clone());
            if id != d.id {
                plan.ids.insert(d.id.clone(), id);
            }
        }
    }
    for d in &r.devices {
        if let Some(x) = free.remove(&d.id) {
            let old = rec_of(d, &plan.ids, &plan.home);
            let map = crate::replace::propose(&old, &x);
            let mut rec = crate::replace::replaced(&old, &x, &map, now);
            // A match is the same hardware, not a replacement.
            rec.replacements.clear();
            plan.fates
                .insert(d.id.clone(), Fate::Matched(Box::new(rec), x.id.clone()));
        }
    }
    // People: matched by user name; in a building they move in by
    // invitation instead.
    if !plan.building {
        let m = lock(&core.model);
        let mut used: HashSet<String> = HashSet::new();
        for p in &r.people {
            let here = p.user.as_deref().and_then(|u| {
                m.people
                    .values()
                    .find(|x| x.user.as_deref().is_some_and(|y| y.eq_ignore_ascii_case(u)))
            });
            let (id, matched) = match here {
                Some(x) => (x.id.clone(), true),
                None => (
                    free_id(
                        &p.id,
                        |x| m.people.contains_key(x) || used.contains(x),
                        "u_",
                        true,
                    ),
                    false,
                ),
            };
            used.insert(id.clone());
            if id != p.id {
                plan.ids.insert(p.id.clone(), id.clone());
            }
            plan.people.insert(p.id.clone(), (id, matched));
        }
    }
    // What the installation holds together stays within its limits.
    let docs = crate::automation::count(core, None);
    if docs + r.documents > crate::automation::MAX_DOCUMENTS {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "limit_reached",
            format!(
                "the homes may hold {} rules, routines, scenes and recipes together; with this one they would hold {}",
                crate::automation::MAX_DOCUMENTS,
                docs + r.documents
            ),
        ));
    }
    {
        let m = lock(&core.model);
        let count = |module: &str| m.devices.values().filter(|d| d.module == module).count();
        let bring = |module: &str| r.devices.iter().filter(|d| d.module == module).count();
        for (module, max, what) in [
            (crate::helpers::MODULE, crate::helpers::MAX_HELPERS, "helpers"),
            (crate::lists::MODULE, crate::lists::MAX_LISTS, "lists"),
        ] {
            if count(module) + bring(module) > max {
                return Err(ApiError::new(
                    StatusCode::TOO_MANY_REQUESTS,
                    "limit_reached",
                    format!("an installation holds at most {max} {what}"),
                ));
            }
        }
    }
    Ok(plan)
}

/// The check's answer (`HomeImport`).
pub(crate) fn check_json(core: &Core, r: &Read, plan: &Plan) -> Json {
    let m = lock(&core.model);
    let devices: Vec<Json> = r
        .devices
        .iter()
        .map(|d| {
            let mut v = json!({ "id": plan.id(&d.id), "name": d.name, "kind": d.kind, "module": d.module });
            if let Some(x) = &d.info.model {
                v["model"] = json!(x);
            }
            let with = |id: &str| {
                m.devices
                    .get(id)
                    .map(|x| json!({ "id": x.id, "name": x.name, "home": x.home }))
            };
            match plan.fates.get(&d.id) {
                Some(Fate::Brought) => v["fate"] = json!("brought"),
                Some(Fate::Matched(_, x)) | Some(Fate::Machine(x)) => {
                    v["fate"] = json!("matched");
                    if let Some(w) = with(x) {
                        v["with"] = w;
                    }
                }
                Some(Fate::Waiting(why, x)) => {
                    v["fate"] = json!("waiting");
                    v["why"] = json!(why);
                    if let Some(w) = x.as_deref().and_then(with) {
                        v["with"] = w;
                    }
                }
                Some(Fate::LeftOut) | None => {
                    v["fate"] = json!("left_out");
                    v["why"] = json!("machine");
                }
            }
            v
        })
        .collect();
    let people: Vec<Json> = r
        .people
        .iter()
        .map(|p| match plan.people.get(&p.id) {
            Some((id, true)) => {
                let name = m.people.get(id).map(|x| x.name.clone()).unwrap_or_default();
                json!({ "id": p.id, "name": p.name, "fate": "matched", "as": { "id": id, "name": name } })
            }
            Some((_, false)) => json!({ "id": p.id, "name": p.name, "fate": "new" }),
            None => json!({ "id": p.id, "name": p.name, "fate": "left_out" }),
        })
        .collect();
    let lists = r
        .devices
        .iter()
        .filter(|d| d.module == crate::lists::MODULE)
        .count();
    let installation = core.homes.lock().home_id.clone();
    let mut into = vec!["new"];
    if plan.first_empty {
        into.push("first");
    }
    let mut home_json = json!({ "id": r.head.home.id, "name": r.head.home.name });
    if let (Some(z), _) = r.head.home.own_time() {
        home_json["time_zone"] = json!(z);
    }
    json!({
        "home": home_json, "made": r.head.made,
        "from": { "installation": r.head.installation, "homesm": r.head.homesm, "here": r.head.installation == installation },
        "bytes": r.bytes, "into": into, "name_taken": plan.name_taken,
        "places": r.places.len(), "documents": r.documents, "screens": r.screens, "lists": lists,
        "items": r.items, "helpers": r.helpers, "devices": devices, "people": people,
        "history": {
            "readings": r.readings, "statistics": r.statistics, "activity": r.activity,
            // The sessions whose charger is brought in or matched.
            "sessions": r.sessions.iter()
                .filter(|(d, _)| matches!(plan.fates.get(*d), Some(Fate::Brought | Fate::Matched(..) | Fate::Machine(_))))
                .map(|(_, n)| n)
                .sum::<usize>(),
        },
        "skipped": r.skipped,
    })
}

// ------------------------------------------------------------------ the API

async fn read_waiting(core: &Arc<Core>) -> Result<Read, ApiError> {
    let path = file(&core.cfg.data_dir);
    if !path.is_file() {
        return Err(ApiError::not_found("package"));
    }
    tokio::task::spawn_blocking(move || read(&path))
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
}

pub async fn check(State(core): St, Auth(p): Auth) -> R {
    need(&p)?;
    let r = read_waiting(&core).await?;
    let plan = plan(&core, &r, Where::New, None, None).await?;
    ok(check_json(&core, &r, &plan))
}

pub async fn upload(State(core): St, Auth(p): Auth, body: HttpBody) -> R {
    need(&p)?;
    let dir = folder(&core.cfg.data_dir);
    std::fs::create_dir_all(&dir).map_err(|e| ApiError::internal(e.to_string()))?;
    let part = dir.join(format!(".upload-{}", homesm_base::ids::random(8)));
    let mut f = tokio::fs::File::create(&part)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    let mut stream = body.into_data_stream();
    let mut total: u64 = 0;
    while let Some(chunk) = stream.next().await {
        let chunk = match chunk {
            Ok(c) => c,
            Err(e) => {
                drop(f);
                let _ = std::fs::remove_file(&part);
                return Err(ApiError::body(&e, e.to_string()));
            }
        };
        total += chunk.len() as u64;
        if total > MAX_PACKAGE {
            drop(f);
            let _ = std::fs::remove_file(&part);
            return Err(ApiError::bad_request("a package is at most 2 GiB"));
        }
        if let Err(e) = tokio::io::AsyncWriteExt::write_all(&mut f, &chunk).await {
            drop(f);
            let _ = std::fs::remove_file(&part);
            return Err(ApiError::internal(e.to_string()));
        }
    }
    let _ = tokio::io::AsyncWriteExt::flush(&mut f).await;
    drop(f);
    let p2 = part.clone();
    let r = tokio::task::spawn_blocking(move || read(&p2))
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    let r = match r {
        Ok(r) => r,
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            return Err(e);
        }
    };
    // The next replaces the one that waited.
    std::fs::rename(&part, file(&core.cfg.data_dir)).map_err(|e| ApiError::internal(e.to_string()))?;
    let plan = plan(&core, &r, Where::New, None, None).await?;
    created(check_json(&core, &r, &plan))
}

pub async fn withdraw(State(core): St, Auth(p): Auth) -> R {
    need(&p)?;
    std::fs::remove_file(file(&core.cfg.data_dir)).map_err(|_| ApiError::not_found("package"))?;
    no_content()
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct RunBody {
    into: Option<String>,
    name: Option<String>,
    kind: Option<String>,
}

pub async fn run(State(core): St, Auth(p): Auth, Body(b): Body<RunBody>) -> R {
    need(&p)?;
    let into = match b.into.as_deref() {
        None | Some("new") => Where::New,
        Some("first") => Where::First,
        Some(_) => return Err(ApiError::invalid("/into", "new or first")),
    };
    let r = read_waiting(&core).await?;
    let plan = plan(&core, &r, into, b.name.as_deref(), b.kind.as_deref()).await?;
    if plan.name_taken {
        return Err(ApiError::invalid("/name", "another home here has this name"));
    }
    // One at a time: the file that waits is the one being brought in.
    let data = core.cfg.data_dir.clone();
    std::fs::rename(file(&data), running(&data)).map_err(|_| ApiError::not_found("package"))?;
    let mut op = crate::ops::Op::new("home_import", p.cause(), Some(p.person.clone()));
    op.progress = Some(0.0);
    let id = op.id.clone();
    let j = op.json();
    lock(&core.ops).insert(op);
    let (core2, by) = (core.clone(), p.person.clone());
    tokio::spawn(async move {
        let path = running(&core2.cfg.data_dir);
        let res = bring_in(&core2, &r, &plan, &path, &id, &by).await;
        let _ = std::fs::remove_file(&path);
        match res {
            Ok((done, left)) => {
                let error = (!left.is_empty()).then(|| left.join(" "));
                crate::commands::finish(&core2, &id, "done", Some(done), error);
                core2.request_restart();
            }
            Err(e) => crate::commands::finish(&core2, &id, "failed", None, Some(e.message)),
        }
    });
    accepted(j)
}

fn progress(core: &Arc<Core>, op: &str, p: f64) {
    let j = {
        let mut ops = lock(&core.ops);
        ops.get_mut(op).map(|o| {
            o.progress = Some(p.clamp(0.0, 99.0));
            (o.json(), o.person.clone())
        })
    };
    if let Some((j, person)) = j {
        core.bus.send(Topic::Operations { person }, j);
    }
}

/// The run: the home in one transaction, its history in batches. Answers
/// what it did, and what it could not do (a week's file at another format,
/// which takes none of the package's rows).
async fn bring_in(
    core: &Arc<Core>,
    r: &Read,
    plan: &Plan,
    path: &Path,
    op: &str,
    by: &str,
) -> Result<(String, Vec<String>), ApiError> {
    // Value numbers here for the package's values, kept from the model's.
    let base = {
        let mut m = lock(&core.model);
        let base = m.next_value_id;
        m.next_value_id += r.values as i64;
        base
    };
    let shared = Arc::new(Shared {
        home: plan.home.clone(),
        into: plan.into,
        name: plan.name.clone(),
        kind: plan.kind,
        building: plan.building,
        ids: plan.ids.clone(),
        fates: plan.fates.clone(),
        people: plan.people.clone(),
        package_home: r.head.home.id.clone(),
        devices: r.devices.len(),
        values: r.values,
        time: r.head.home.own_time(),
        energy: r.head.home.energy_on,
    });
    let (s2, p2, by2) = (shared.clone(), path.to_owned(), by.to_owned());
    let values = core
        .db
        .call(move |dbs| write_home(dbs, &s2, &p2, base, &by2))
        .await?;
    // What the model holds of the devices whose hardware the package's
    // took is written no more; this machine has its new name and room.
    {
        let mut m = lock(&core.model);
        for f in plan.fates.values() {
            if let Fate::Matched(_, x) = f
                && let Some(d) = m.devices.remove(x)
            {
                m.by_module.remove(&(d.module, d.module_device));
            }
        }
        for d in &r.devices {
            if let Some(Fate::Machine(id)) = plan.fates.get(&d.id)
                && let Some(x) = m.devices.get_mut(id)
            {
                x.name = d.name.clone();
                x.place = d.place.as_deref().map(|p| plan.id(p));
                x.hidden = d.hidden;
                x.parts = parts_here(&d.parts, &plan.ids);
            }
        }
    }
    let (rows, left) = if r.readings + r.statistics + r.activity > 0 {
        history(core, &shared, path, values, op, r.bytes).await?
    } else {
        (0, Vec::new())
    };
    // Its energy day documents are made from the rows brought in, every
    // day: the package carries none (energy/days.rs).
    crate::energy::days::redo(core, &shared.home, i64::MIN).await;
    let waiting = plan
        .fates
        .values()
        .filter(|f| matches!(f, Fate::Waiting(..)))
        .count();
    let matched = plan
        .fates
        .values()
        .filter(|f| matches!(f, Fate::Matched(..) | Fate::Machine(_)))
        .count();
    let done = format!(
        "{} came in: {} devices, {matched} of them matched here and {waiting} waiting for their hardware; {} documents; {rows} rows of history. HomeSM restarts to load it.",
        plan.name,
        r.devices.len(),
        r.documents
    );
    Ok((done, left))
}

/// What the writer thread needs of the plan.
struct Shared {
    home: String,
    into: Where,
    name: String,
    kind: Option<Kind>,
    building: bool,
    ids: Ids,
    fates: HashMap<String, Fate>,
    people: HashMap<String, (String, bool)>,
    package_home: String,
    devices: usize,
    values: usize,
    /// The home's own time zone and location, as `home_time` keeps them.
    time: (Option<String>, Option<String>),
    /// Whether energy was on in the package's home; none from a package
    /// made before the switch.
    energy: Option<bool>,
}

impl Shared {
    fn id(&self, old: &str) -> String {
        self.ids.get(old).cloned().unwrap_or_else(|| old.to_owned())
    }
    fn brought(&self, device: &str) -> bool {
        !matches!(self.fates.get(device), None | Some(Fate::LeftOut))
    }
}

fn info_text(info: &proto::Device) -> String {
    serde_json::to_string(info).unwrap_or_default()
}

/// The home, in one transaction: the second reading of the package.
/// Answers the package's value numbers with their numbers here.
fn write_home(
    dbs: &mut crate::db::Dbs,
    s: &Shared,
    path: &Path,
    base: i64,
    by: &str,
) -> Result<HashMap<i64, i64>, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let now = now_ms();
    let tx = dbs.home.unchecked_transaction().map_err(e)?;
    // Children may come before the rows they name are written.
    tx.execute_batch("PRAGMA defer_foreign_keys = ON").map_err(e)?;
    let mut values: HashMap<i64, i64> = HashMap::new();
    let mut next = base;
    let none = serde_json::to_string(&crate::model::Rights::default()).map_err(|x| x.to_string())?;
    // The package's groups and wall panels by their ids here: a group is
    // the one of the same kind here, a ready-made one by its kind and one
    // of one's own by its name; a panel gets an id free here.
    let mut groups: HashMap<String, String> = HashMap::new();
    let mut panels: HashMap<String, String> = HashMap::new();
    let scope = if s.building { s.home.as_str() } else { FIRST_HOME };
    for l in open_lines(path)? {
        match l? {
            Line::Place(p) if p.id == s.package_home => match s.into {
                Where::First => {
                    tx.execute(
                        "UPDATE place SET name = ?1, icon = ?2 WHERE id = ?3",
                        params![s.name, p.icon, s.home],
                    )
                    .map_err(e)?;
                    tx.execute(
                        "INSERT OR REPLACE INTO meta (key, value) VALUES ('name', ?1)",
                        params![s.name],
                    )
                    .map_err(e)?;
                }
                Where::New => {
                    let ord: i64 = tx
                            .query_row(
                                "SELECT coalesce(max(ord), 0) + 1 FROM place WHERE type = 'home' AND parent IS NULL",
                                [],
                                |r| r.get(0),
                            )
                            .map_err(e)?;
                    tx.execute(
                            "INSERT INTO place (id, name, type, parent, ord, icon) VALUES (?1, ?2, 'home', NULL, ?3, ?4)",
                            params![s.home, s.name, ord, p.icon],
                        )
                        .map_err(e)?;
                    if let Some(k) = s.kind {
                        tx.execute(
                            "INSERT OR REPLACE INTO home (id, kind) VALUES (?1, ?2)",
                            params![s.home, k.as_str()],
                        )
                        .map_err(e)?;
                    }
                    // Its own time zone and location, as another home here;
                    // one that used its installation's uses this one's.
                    let (zone, place) = &s.time;
                    if zone.is_some() || place.is_some() {
                        tx.execute(
                            "INSERT OR REPLACE INTO home_time (home, time_zone, location) VALUES (?1, ?2, ?3)",
                            params![s.home, zone, place],
                        )
                        .map_err(e)?;
                    }
                }
            },
            Line::Place(p) => {
                tx.execute(
                    "INSERT INTO place (id, name, type, parent, ord, icon) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        s.id(&p.id),
                        p.name,
                        p.kind,
                        p.parent.as_deref().map(|x| s.id(x)),
                        p.order,
                        p.icon
                    ],
                )
                .map_err(e)?;
            }
            Line::Device(d) => {
                let id = s.id(&d.id);
                let place = d.place.as_deref().map(|x| s.id(x));
                let parts =
                    serde_json::to_string(&parts_here(&d.parts, &s.ids)).unwrap_or_else(|_| "{}".into());
                match s.fates.get(&d.id) {
                    None | Some(Fate::LeftOut) => continue,
                    Some(Fate::Machine(mid)) => {
                        tx.execute(
                            "UPDATE device SET name = ?1, place = ?2, hidden = ?3, parts = ?4 WHERE id = ?5",
                            params![d.name, place, d.hidden as i64, parts, mid],
                        )
                        .map_err(e)?;
                    }
                    Some(Fate::Matched(rec, here)) => {
                        tx.execute("DELETE FROM value WHERE device = ?1", params![here])
                            .map_err(e)?;
                        tx.execute("DELETE FROM device WHERE id = ?1", params![here])
                            .map_err(e)?;
                        insert_device(&tx, rec, &s.home)?;
                        if !rec.part_map.is_empty() {
                            tx.execute(
                                "INSERT OR REPLACE INTO device_part_map (device, parts) VALUES (?1, ?2)",
                                params![rec.id, serde_json::to_string(&rec.part_map).unwrap_or_default()],
                            )
                            .map_err(e)?;
                        }
                    }
                    Some(Fate::Brought) => {
                        // Its id within the core's own module, where it is free.
                        let mut info = d.info.clone();
                        let taken = |mdev: &str| -> Result<bool, String> {
                            Ok(tx
                                .query_row(
                                    "SELECT 1 FROM device WHERE module = ?1 AND module_device = ?2",
                                    params![d.module, mdev],
                                    |_| Ok(()),
                                )
                                .optional()
                                .map_err(e)?
                                .is_some())
                        };
                        let mut mdev = d.module_device.clone();
                        // A home's Energy device is known by its home's id.
                        if d.module == crate::energy::device::MODULE {
                            for i in &mut info.identifiers {
                                i.value = i.value.replace(&d.module_device, &s.home);
                            }
                            mdev = s.home.clone();
                            info.device = mdev.clone();
                        } else if taken(&mdev)? {
                            let prefix = if d.module == crate::lists::MODULE {
                                "l"
                            } else {
                                "h"
                            };
                            mdev = format!("{prefix}{}", homesm_base::ids::random(8));
                            for i in &mut info.identifiers {
                                i.value = i.value.replace(&d.module_device, &mdev);
                            }
                            info.device = mdev.clone();
                        }
                        let mut rec = rec_of(&d, &s.ids, &s.home);
                        rec.module_device = mdev;
                        rec.info = info;
                        insert_device(&tx, &rec, &s.home)?;
                    }
                    Some(Fate::Waiting(..)) => {
                        let mut rec = rec_of(&d, &s.ids, &s.home);
                        rec.module_device = DeviceRec::placeholder(&rec.id);
                        rec.info.availability = proto::Availability::Offline;
                        insert_device(&tx, &rec, &s.home)?;
                        tx.execute(
                            "INSERT OR REPLACE INTO device_waiting (device, since, why) VALUES (?1, ?2, 'brought_in')",
                            params![id, now],
                        )
                        .map_err(e)?;
                        if !d.part_map.is_empty() {
                            tx.execute(
                                "INSERT OR REPLACE INTO device_part_map (device, parts) VALUES (?1, ?2)",
                                params![id, serde_json::to_string(&d.part_map).unwrap_or_default()],
                            )
                            .map_err(e)?;
                        }
                    }
                }
                if let Some(icon) = &d.icon {
                    tx.execute(
                        "INSERT OR REPLACE INTO device_icon (device, icon) VALUES (?1, ?2)",
                        params![id, icon],
                    )
                    .map_err(e)?;
                }
                if d.fixture && s.building {
                    tx.execute(
                        "INSERT OR IGNORE INTO device_fixture (device, since) VALUES (?1, ?2)",
                        params![id, now],
                    )
                    .map_err(e)?;
                }
            }
            Line::Helper(h) if s.brought(&h.device) => {
                let mut settings = h.settings;
                translate(&mut settings, &s.ids);
                tx.execute(
                    "INSERT OR REPLACE INTO helper (device, settings, state) VALUES (?1, ?2, NULL)",
                    params![s.id(&h.device), settings.to_string()],
                )
                .map_err(e)?;
            }
            Line::List(x) if s.brought(&x.device) => {
                // The people its stars and saved views name, under their new ids.
                let more = x
                    .more
                    .as_ref()
                    .filter(|m| m.is_object())
                    .map(|m| crate::lists::more::moved_list(m, |old| s.id(old)).to_string());
                tx.execute(
                    "INSERT OR REPLACE INTO list (device, kind, is_default, more) VALUES (?1, ?2, ?3, ?4)",
                    params![s.id(&x.device), x.kind, x.default as i64, more],
                )
                .map_err(e)?;
            }
            Line::Item(i) if s.brought(&i.list) => {
                let list = s.id(&i.list);
                let by =
                    |b: &Option<String>| b.as_deref().map(|b| crate::lists::by_moved(b, |old| s.id(old)));
                let (added_by, done_by) = (by(&i.added_by), by(&i.done_by));
                let more = i
                    .more
                    .as_ref()
                    .filter(|m| m.is_object())
                    .map(|m| crate::lists::todo::moved(m, |old| s.id(old)))
                    .map(|m| crate::lists::more::moved_item(&m, |old| s.id(old)).to_string());
                let changed = if i.changed > 0 {
                    i.changed
                } else {
                    i.done_at.unwrap_or(i.added)
                };
                let insert = |id: &str| {
                    tx.execute(
                        "INSERT INTO list_item (id, list, text, done, due, added, done_at, added_by, done_by, position, changed, more)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12) ON CONFLICT(id) DO NOTHING",
                        params![
                            id, list, i.text, i.done as i64, i.due, i.added, i.done_at,
                            added_by, done_by, i.position, changed, more
                        ],
                    )
                };
                if insert(&i.id).map_err(e)? == 0 {
                    insert(&homesm_base::ids::new("i_")).map_err(e)?;
                }
            }
            Line::Remembered(x) if s.brought(&x.list) => {
                tx.execute(
                    "INSERT OR REPLACE INTO list_remembered (list, key, text, section, quantity, uses, last)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        s.id(&x.list),
                        x.text.trim().to_lowercase(),
                        x.text,
                        x.section,
                        x.quantity,
                        x.uses.max(1),
                        x.last
                    ],
                )
                .map_err(e)?;
            }
            Line::Calendar(x) if s.brought(&x.device) => {
                let cal = s.id(&x.device);
                let tr = |v: &Option<Json>| {
                    v.clone().map(|mut j| {
                        translate(&mut j, &s.ids);
                        j.to_string()
                    })
                };
                let owner = x.owner.filter(|o| o != "home").map(|o| s.id(&o));
                let shares = json!({
                    "ai": x.ai.unwrap_or(false), "speakers": x.speakers.unwrap_or(false),
                    "package": x.package.unwrap_or(false),
                })
                .to_string();
                tx.execute(
                    "INSERT INTO calendar (device, soon, owner, people, colour, levels, grants, mark, edit, every, shares)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                     ON CONFLICT(device) DO UPDATE SET soon = ?2, owner = ?3, people = ?4, colour = ?5, levels = ?6,
                       grants = ?7, mark = ?8, edit = ?9, every = ?10, shares = ?11",
                    params![
                        cal,
                        x.soon.unwrap_or(30).clamp(0, 1440),
                        owner,
                        tr(&x.people),
                        x.colour,
                        tr(&x.levels),
                        tr(&x.grants),
                        x.mark.filter(|m| m != "none"),
                        x.edit.unwrap_or(false) as i64,
                        x.every.map(|v| v.clamp(5, 60)),
                        shares
                    ],
                )
                .map_err(e)?;
            }
            Line::CalendarEvent(x) if s.brought(&x.calendar) => {
                let cal = s.id(&x.calendar);
                let tr = |v: &Option<Json>| {
                    v.clone().map(|mut j| {
                        translate(&mut j, &s.ids);
                        j.to_string()
                    })
                };
                // Overrides as stored: by their original start.
                let overrides = x.overrides.as_ref().map(|list| {
                    Json::Array(
                        list.iter()
                            .map(|o| {
                                let mut o = o.clone();
                                if let Some(occ) =
                                    o.get("occurrence").and_then(Json::as_str).map(str::to_owned)
                                {
                                    let of = occ.rsplit_once('~').map(|(_, r)| r.to_owned()).unwrap_or(occ);
                                    o["of"] = json!(of);
                                    if let Some(m) = o.as_object_mut() {
                                        m.remove("occurrence");
                                    }
                                }
                                o
                            })
                            .collect(),
                    )
                    .to_string()
                });
                let created_by = x.created_by.as_ref().map(|p| s.id(p));
                tx.execute(
                    "INSERT OR IGNORE INTO calendar_event (id, calendar, title, starts, ends, repeat, skipped, notes, added,
                       zone, place, place_zone, people, tags, colour, status, busy, private, reminders, repeat_skip, overrides,
                       attendees, created, changed, created_by, sequence, origin, icon, star, lists, place_point, end_zone)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21,
                       ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31, ?32)",
                    params![
                        x.id,
                        cal,
                        x.title,
                        x.starts,
                        x.ends,
                        x.repeat,
                        x.except,
                        x.notes,
                        x.added,
                        x.zone,
                        x.place,
                        x.place_zone,
                        tr(&x.people),
                        x.tags.as_ref().map(|t| t.to_string()),
                        x.colour,
                        x.status.filter(|s| matches!(s.as_str(), "tentative" | "cancelled")),
                        x.busy.unwrap_or(true) as i64,
                        x.private.unwrap_or(false) as i64,
                        x.reminders.as_ref().map(|t| t.to_string()),
                        x.repeat_skip,
                        overrides,
                        x.attendees.as_ref().map(|t| t.to_string()),
                        x.created.unwrap_or(x.added),
                        x.changed.unwrap_or(x.added),
                        created_by,
                        x.sequence.unwrap_or(0).max(0),
                        x.origin.as_ref().map(|t| t.to_string()),
                        x.icon.as_ref().filter(|i| (1..=16).contains(&i.chars().count())),
                        x.star.unwrap_or(false) as i64,
                        tr(&x.lists),
                        x.place_point.as_deref().and_then(homesm_ical::kept::Point::parse).map(|p| p.to_string()),
                        x.end_zone.filter(|z| homesm_base::tz::TimeZone::named(z).is_some())
                    ],
                )
                .map_err(e)?;
                // The home's places used before are its events' places.
                if let Some(place) = x.place.as_deref().filter(|_| !x.private.unwrap_or(false)) {
                    let point = x
                        .place_point
                        .as_deref()
                        .and_then(homesm_ical::kept::Point::parse)
                        .map(|p| p.to_string());
                    crate::calendars::places::remember_text(
                        &tx,
                        &cal,
                        place,
                        point.as_deref(),
                        x.place_zone.as_deref(),
                        x.changed.unwrap_or(x.added),
                    )?;
                }
                if let Some(soon) = x.soon {
                    tx.execute(
                        "INSERT OR REPLACE INTO calendar (device, soon) VALUES (?1, ?2)",
                        params![cal, soon.clamp(0, 1440)],
                    )
                    .map_err(e)?;
                }
            }
            Line::Document(d) => {
                let mut doc = d.document;
                translate(&mut doc, &s.ids);
                tx.execute(
                    "INSERT OR REPLACE INTO automation (home, type, id, document, changed, changed_by) VALUES (?1, ?2, ?3, ?4, ?5, NULL)",
                    params![s.home, d.kind, d.id, doc.to_string(), d.changed.unwrap_or(now)],
                )
                .map_err(e)?;
            }
            Line::Group(g) => {
                let here: Option<String> = tx
                    .query_row(
                        "SELECT id FROM person_group WHERE home = ?1
                           AND ((?2 IS NOT NULL AND preset = ?2) OR (?2 IS NULL AND preset IS NULL AND name = ?3))
                         ORDER BY made, id LIMIT 1",
                        params![scope, g.preset, g.name],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(e)?;
                if let Some(h) = here {
                    groups.insert(g.id, h);
                }
            }
            Line::Panel(x) => {
                let taken = |id: &str| {
                    tx.query_row("SELECT 1 FROM panel WHERE id = ?1", [id], |_| Ok(()))
                        .optional()
                        .ok()
                        .flatten()
                        .is_some()
                };
                let id = free_id(&x.id, taken, "pn_", true);
                let panel = crate::panels::Panel::from_doc(&id, &s.home, &x.document, now);
                crate::panels::write(&tx, &panel)?;
                panels.insert(x.id, id);
            }
            Line::ScreenGroup(x) => {
                let Some((person, _)) = s.people.get(&x.person) else {
                    continue;
                };
                let grp = if x.group == crate::screens::NO_GROUP {
                    x.group.clone()
                } else {
                    match groups.get(&x.group) {
                        Some(g) => g.clone(),
                        None => continue,
                    }
                };
                tx.execute(
                    "INSERT OR REPLACE INTO screen_group (home, person, grp) VALUES (?1, ?2, ?3)",
                    params![s.home, person, grp],
                )
                .map_err(e)?;
            }
            Line::Screen(sc) => {
                use crate::screen::Owner;
                let owner = match Owner::parse(&sc.owner) {
                    Some(Owner::Home) => "home".to_owned(),
                    Some(Owner::Person(p)) => match s.people.get(&p) {
                        Some((id, _)) => format!("person:{id}"),
                        None => continue,
                    },
                    Some(Owner::Group(g)) => match groups.get(&g) {
                        Some(id) => format!("group:{id}"),
                        None => continue,
                    },
                    Some(Owner::Panel(x)) => match panels.get(&x) {
                        Some(id) => format!("panel:{id}"),
                        None => continue,
                    },
                    None => continue,
                };
                let mut doc = sc.document;
                translate(&mut doc, &s.ids);
                tx.execute(
                    "INSERT OR REPLACE INTO screen (home, owner, document, changed) VALUES (?1, ?2, ?3, ?4)",
                    params![s.home, owner, doc.to_string(), now],
                )
                .map_err(e)?;
            }
            Line::Person(p) => {
                let Some((id, matched)) = s.people.get(&p.id) else {
                    continue;
                };
                if !matched {
                    tx.execute(
                        "INSERT INTO person (id, name, user, password_hash, rights, created, region, colour, kids_name)
                         VALUES (?1, ?2, NULL, NULL, ?3, ?4, ?5, ?6, ?7)",
                        params![id, p.name, none, now, region_of(&p), p.colour, kids_name_of(&p)],
                    )
                    .map_err(e)?;
                    for (slot, (icon, text)) in wishes_of(&p).iter().enumerate() {
                        tx.execute(
                            "INSERT INTO person_wish (person, slot, icon, text) VALUES (?1, ?2, ?3, ?4)",
                            params![id, slot as i64, icon, text],
                        )
                        .map_err(e)?;
                    }
                }
                if let Some(pr) = p.presence {
                    let mut sources = pr.sources;
                    translate(&mut sources, &s.ids);
                    let role = if pr.role == "visitor" {
                        "visitor"
                    } else {
                        "resident"
                    };
                    let position = (pr.own_location || !pr.on_map)
                        .then(|| json!({ "own": pr.own_location, "map": pr.on_map }).to_string());
                    tx.execute(
                        "INSERT OR REPLACE INTO person_presence (home, person, role, tracking, tracking_off_by, share, leave_delay_ms, sources, position)
                         VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?6, ?7, ?8)",
                        params![
                            s.home,
                            id,
                            role,
                            pr.tracking as i64,
                            pr.share,
                            pr.leave_delay_ms.clamp(0, crate::presence::MAX_LEAVE_DELAY),
                            if sources.is_array() { sources.to_string() } else { "[]".to_owned() },
                            position
                        ],
                    )
                    .map_err(e)?;
                }
            }
            Line::Household(h) => {
                let mut activity = h.activity.unwrap_or_else(|| json!({}));
                translate(&mut activity, &s.ids);
                tx.execute(
                    "INSERT OR REPLACE INTO household (home, activity, holiday) VALUES (?1, ?2, ?3)",
                    params![s.home, activity.to_string(), h.holiday.map(|x| x.to_string())],
                )
                .map_err(e)?;
                if let Some(m) = h.home_mode.filter(Json::is_object) {
                    tx.execute(
                        "INSERT OR REPLACE INTO home_mode (home, doc) VALUES (?1, ?2)",
                        params![s.home, m.to_string()],
                    )
                    .map_err(e)?;
                }
            }
            Line::Zones(z) => {
                // Read and written again, so that what is kept is what this
                // program reads: the zones' ids are the home's own.
                let doc = crate::zones::Settings::of(&z.document.to_string()).version();
                tx.execute(
                    "INSERT OR REPLACE INTO zones (home, doc) VALUES (?1, ?2)",
                    params![s.home, doc.to_string()],
                )
                .map_err(e)?;
            }
            Line::EnergyBill(b) => {
                // Read and written again, its person by their id here where
                // they came, dropped where they did not.
                let Some(mut bill) = crate::energy::bills::Bill::of(&b.document).filter(bill_fits) else {
                    continue;
                };
                bill.by = bill.by.and_then(|p| s.people.get(&p).map(|x| x.0.clone()));
                crate::energy::bills::write(&tx, &s.home, &bill)?;
            }
            Line::EnergyFix(f) => {
                // As a bill, its device by its id here; a fix of a device
                // not brought is left out (its hours did not come).
                let Some(mut fix) = crate::energy::fixes::Fix::of(&f.document) else {
                    continue;
                };
                if !s.brought(&fix.device) {
                    continue;
                }
                fix.device = s.id(&fix.device);
                fix.by = fix.by.and_then(|p| s.people.get(&p).map(|x| x.0.clone()));
                crate::energy::fixes::write(&tx, &s.home, &fix)?;
            }
            Line::EnergyBudget(b) => {
                // Read and written again, so that what is kept is what this
                // program reads; its alert for the people brought.
                if !budget_ok(&b) {
                    continue;
                }
                let set = crate::energy::budget::Settings::of(&b.document.to_string());
                tx.execute(
                    "INSERT OR REPLACE INTO energy_budget (home, doc) VALUES (?1, ?2)",
                    params![s.home, set.version().to_string()],
                )
                .map_err(e)?;
                for p in b.alert.iter().filter_map(|p| s.people.get(p)) {
                    tx.execute(
                        "INSERT OR IGNORE INTO energy_budget_alert (home, person) VALUES (?1, ?2)",
                        params![s.home, p.0],
                    )
                    .map_err(e)?;
                }
            }
            Line::Quiet(q) => {
                // Its places by their ids here.
                let mut doc = q.document;
                translate(&mut doc, &s.ids);
                tx.execute(
                    "INSERT OR REPLACE INTO quiet_hours (home, doc) VALUES (?1, ?2)",
                    params![s.home, doc.to_string()],
                )
                .map_err(e)?;
            }
            Line::EnergySettings(v) => {
                // Read again by the core when it starts after the import.
                if v["phases_apart"].as_bool() == Some(true) {
                    tx.execute(
                        "INSERT INTO meta (key, value) VALUES (?1, '1') ON CONFLICT(key) DO UPDATE SET value = '1'",
                        [format!("energy_phases_apart:{}", s.home)],
                    )
                    .map_err(e)?;
                }
                if let Some(f) = v
                    .get("main_fuse")
                    .and_then(|f| crate::energy::phases::MainFuse::parse(f).ok())
                {
                    crate::energy::phases::write(&tx, &s.home, Some(&f))?;
                }
            }
            Line::Tariffs(t) => {
                // Its devices by their ids here; read and written again, so
                // that what is kept is what this program reads. A device
                // price whose device is not brought prices at its fallback,
                // recorded as a change the core made.
                let mut doc = t.document;
                translate(&mut doc, &s.ids);
                let t = crate::energy::tariffs::parse(&doc, true).map_err(|x| x.message)?;
                let brought: HashSet<String> =
                    s.fates.keys().filter(|d| s.brought(d)).map(|d| s.id(d)).collect();
                match crate::energy::tariffs::without_devices(&t, |d| brought.contains(d)) {
                    None => crate::energy::tariffs::write(&tx, &s.home, Some(&t))?,
                    Some(fixed) => {
                        crate::energy::tariffs::write(&tx, &s.home, Some(&t))?;
                        crate::changes::as_core_in(&s.home, || {
                            crate::energy::tariffs::write_recorded(&tx, &s.home, None, Some(&fixed))
                        })?;
                    }
                }
            }
            Line::Value(n, d, part, cap, v) => {
                if !s.brought(&d) {
                    continue;
                }
                let dev = s.id(&d);
                next += 1;
                tx.execute(
                    "INSERT OR IGNORE INTO value (id, device, part, capability, value) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![next, dev, part, cap, v],
                )
                .map_err(e)?;
                let id: i64 = tx
                    .query_row(
                        "SELECT id FROM value WHERE device = ?1 AND part = ?2 AND capability = ?3 AND value = ?4",
                        params![dev, part, cap, v],
                        |r| r.get(0),
                    )
                    .map_err(e)?;
                values.insert(n, id);
            }
            _ => {}
        }
    }
    // In a building a flat's limits fit what it brings.
    if s.building && s.into == Where::New && s.kind == Some(Kind::Residence) {
        let (dl, vl) = (crate::building::FLAT_DEVICES, crate::building::FLAT_VALUES);
        if s.devices > dl || s.values > vl {
            tx.execute(
                "INSERT OR REPLACE INTO home_limit (home, devices, value_count) VALUES (?1, ?2, ?3)",
                params![
                    s.home,
                    s.devices.clamp(dl, crate::building::MAX_DEVICES) as i64,
                    s.values.clamp(vl, crate::building::MAX_VALUES) as i64
                ],
            )
            .map_err(e)?;
        }
    }
    // Energy on where it was on (energy/switch.rs); the restart after the
    // run loads it.
    match s.energy {
        Some(true) => crate::energy::switch::write(&tx, &s.home, true, now)?,
        Some(false) => {}
        None => crate::energy::switch::decide_later(&tx, &s.home)?,
    }
    crate::db::record_change(&tx, Some(by), "home.imported", Some(&s.home), None, Some(&s.name))?;
    tx.commit().map_err(e)?;
    Ok(values)
}

fn insert_device(tx: &rusqlite::Connection, d: &DeviceRec, home: &str) -> Result<(), String> {
    tx.execute(
        "INSERT INTO device (id, module, module_device, name, kind, kind_declared_by, place, hidden, added, info, parts, home)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            d.id,
            d.module,
            d.module_device,
            d.name,
            d.kind,
            d.kind_declared_by,
            d.place,
            d.hidden as i64,
            d.added,
            info_text(&d.info),
            serde_json::to_string(&d.parts).unwrap_or_else(|_| "{}".into()),
            home
        ],
    )
    .map(|_| ())
    .map_err(|e| format!("device {}: {e}", d.id))
}

/// A line of history, its numbers translated.
enum Hist {
    Sample(i64, i64, Option<f64>),
    State(i64, i64, i64),
    Stat(bool, i64, i64, [Option<f64>; 5], u32),
    /// What was brought into a meter value: HomeSM's own first hour of it
    /// and the imports' record.
    Imported(i64, i64, Json),
    /// A charging session that ended, as the package gives it.
    Session(Json),
    Activity(Box<ActivityLine>, i64),
}

impl Hist {
    fn t(&self) -> i64 {
        match self {
            Hist::Sample(_, t, _) | Hist::State(_, t, _) => *t,
            Hist::Activity(a, _) => a.t,
            Hist::Stat(_, _, s, ..) => *s,
            Hist::Imported(_, own, _) => *own,
            Hist::Session(x) => x["start"].as_i64().unwrap_or(0),
        }
    }
}

/// The history: a thread reads the package a third time and hands over
/// batches of [`BATCH`] lines, which the writer writes one by one, week by
/// week; rows older than history is kept are left out. Answers the rows
/// written, and a sentence for each week whose file is at another format,
/// whose rows were not brought in.
async fn history(
    core: &Arc<Core>,
    s: &Arc<Shared>,
    path: &Path,
    values: HashMap<i64, i64>,
    op: &str,
    total: u64,
) -> Result<(usize, Vec<String>), ApiError> {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<(Vec<Hist>, u64), String>>(1);
    let p2 = path.to_owned();
    let values = Arc::new(values);
    let v2 = values.clone();
    let oldest = now_ms() - crate::KEEP_HISTORY_MS;
    tokio::task::spawn_blocking(move || {
        let mut lines = match open_lines(&p2) {
            Ok(l) => l,
            Err(e) => {
                let _ = tx.blocking_send(Err(e));
                return;
            }
        };
        let mut batch = Vec::with_capacity(BATCH);
        let mut seq: i64 = 0;
        while let Some(l) = lines.next() {
            let h = match l {
                Ok(Line::Sample(n, t, v)) if t >= oldest => v2.get(&n).map(|id| Hist::Sample(*id, t, v)),
                Ok(Line::State(n, t, st)) if t >= oldest => v2.get(&n).map(|id| Hist::State(*id, t, st)),
                // 5-minute rows are kept as long as history; hourly ones for ever.
                Ok(Line::Stat(Stat {
                    period,
                    n,
                    start,
                    figures,
                    flags,
                })) if period == "hour" || start >= oldest => v2
                    .get(&n)
                    .map(|id| Hist::Stat(period == "hour", *id, start, figures, flags)),
                Ok(Line::EnergyImport(x)) => v2
                    .get(&x.value)
                    .map(|id| Hist::Imported(*id, x.own_first, x.document)),
                Ok(Line::EnergySession(x)) => Some(Hist::Session(x)),
                Ok(Line::Activity(a)) if a.t >= oldest => {
                    seq += 1;
                    Some(Hist::Activity(a, seq))
                }
                Ok(_) => None,
                Err(e) => {
                    let _ = tx.blocking_send(Err(e));
                    return;
                }
            };
            if let Some(h) = h {
                batch.push(h);
            }
            if batch.len() >= BATCH {
                let b = std::mem::replace(&mut batch, Vec::with_capacity(BATCH));
                if tx.blocking_send(Ok((b, lines.bytes))).is_err() {
                    return;
                }
            }
        }
        if !batch.is_empty() {
            let _ = tx.blocking_send(Ok((batch, lines.bytes)));
        }
    });
    let mut rows = 0;
    let mut last = 0.0;
    let mut left: BTreeSet<String> = BTreeSet::new();
    while let Some(b) = rx.recv().await {
        let (batch, read) = b.map_err(ApiError::internal)?;
        let s2 = s.clone();
        let (n, weeks) = core.db.call(move |dbs| write_history(dbs, &s2, batch)).await?;
        rows += n;
        left.extend(weeks);
        let p = read as f64 * 100.0 / total.max(1) as f64;
        if p - last >= 2.0 {
            last = p;
            progress(core, op, p);
        }
    }
    let left = left
        .into_iter()
        .map(|w| {
            format!(
                "The home's history: history/{w}.db is at a format this version of HomeSM does not write (its upgrade at start failed, or a newer version made it), so the package's rows of that week were not brought in."
            )
        })
        .collect();
    Ok((rows, left))
}

/// Writes a batch of the package's history: answers the rows written and
/// the weeks whose file is at another format, whose rows it leaves out.
fn write_history(
    dbs: &mut crate::db::Dbs,
    s: &Shared,
    batch: Vec<Hist>,
) -> Result<(usize, Vec<String>), String> {
    let e = |e: rusqlite::Error| e.to_string();
    let mut by_week: BTreeMap<String, Vec<Hist>> = BTreeMap::new();
    let mut stats: Vec<Hist> = Vec::new();
    for h in batch {
        if matches!(h, Hist::Stat(..) | Hist::Imported(..) | Hist::Session(..)) {
            stats.push(h);
        } else {
            by_week.entry(crate::db::week_name(h.t())).or_default().push(h);
        }
    }
    let mut n = 0;
    let mut left = Vec::new();
    for (week, rows) in by_week {
        let c = match dbs.history_named(&week) {
            // A week left at another format is neither read nor written:
            // its rows are not brought in, and the operation says so.
            Err(e) if crate::db::is_not_current(&e) => {
                tracing::warn!("history: {e}; its rows of the package are not brought in");
                left.push(week);
                continue;
            }
            c => c?,
        };
        c.execute_batch("BEGIN").map_err(e)?;
        let r = (|| -> Result<usize, String> {
            let mut n = 0;
            for h in rows {
                n += match h {
                    Hist::Sample(v, t, x) => c
                        .prepare_cached(&format!(
                            "INSERT OR IGNORE INTO sample (b, value_id, t, v) VALUES (?2 / {SAMPLE_BUCKET}, ?1, ?2, ?3)"
                        ))
                        .and_then(|mut st| st.execute(params![v, t, x]))
                        .map_err(e)?,
                    Hist::State(v, t, x) => c
                        .prepare_cached(&format!(
                            "INSERT OR IGNORE INTO state_change (b, value_id, t, state, activity)
                             VALUES (?2 / {SAMPLE_BUCKET}, ?1, ?2, ?3, NULL)"
                        ))
                        .and_then(|mut st| st.execute(params![v, t, x]))
                        .map_err(e)?,
                    Hist::Activity(a, seq) => {
                        let device = a.device.as_deref().map(|d| s.id(d));
                        let cause_id = match a.cause_by.as_deref() {
                            Some("person") => a.cause_id.as_deref().map(|p| s.id(p)),
                            _ => a.cause_id.clone(),
                        };
                        c.prepare_cached(&format!(
                            "INSERT OR IGNORE INTO activity (id, t, what, device, part, capability, value, data, outcome, cause_by, cause_id, parent, text, home, h)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?2 / {ACTIVITY_BUCKET})",
                        ))
                        .and_then(|mut st| {
                            st.execute(params![
                                a.t * 1000 + seq % 1000,
                                a.t,
                                a.what,
                                device,
                                a.part,
                                a.capability,
                                a.value,
                                a.data,
                                a.outcome,
                                a.cause_by,
                                cause_id,
                                a.parent,
                                a.text,
                                s.home
                            ])
                        })
                        .map_err(e)?
                    }
                    Hist::Stat(..) | Hist::Imported(..) | Hist::Session(..) => 0,
                };
            }
            Ok(n)
        })();
        match r {
            Ok(k) => {
                c.execute_batch("COMMIT").map_err(e)?;
                n += k;
            }
            Err(x) => {
                let _ = c.execute_batch("ROLLBACK");
                return Err(x);
            }
        }
    }
    if !stats.is_empty() {
        let now = now_ms();
        let tx = dbs.stats.unchecked_transaction().map_err(e)?;
        for h in stats {
            // A meter's record of what was brought in, unless it has one here.
            // A charging session whose charger is brought in or matched,
            // under its id here, unless the home has it.
            if let Hist::Session(x) = &h
                && let Some(d) = x["device"].as_str()
                && matches!(
                    s.fates.get(d),
                    Some(Fate::Brought | Fate::Matched(..) | Fate::Machine(_))
                )
            {
                let mut x = x.clone();
                x["device"] = serde_json::json!(s.id(d));
                crate::energy::sessions::put_imported(&tx, &s.home, &x)?;
            }
            if let Hist::Imported(v, own_first, doc) = &h {
                tx.prepare_cached(
                    "INSERT OR IGNORE INTO energy_import (value_id, own_first, doc) VALUES (?1, ?2, ?3)",
                )
                .and_then(|mut st| st.execute(params![v, own_first, doc.to_string()]))
                .map_err(e)?;
            }
            if let Hist::Stat(hour, v, start, [mean, min, max, sum, last], flags) = h {
                let table = if hour { "stat_hour" } else { "stat_5min" };
                let (col, len) = crate::history::stat_bucket(table);
                let put = tx
                    .prepare_cached(&format!(
                        "INSERT OR IGNORE INTO {table} ({col}, value_id, start, mean, min, max, sum, last, flags)
                         VALUES (?2 / {len}, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)"
                    ))
                    .and_then(|mut st| st.execute(params![v, start, mean, min, max, sum, last, flags]))
                    .map_err(e)?;
                // A total's row it wrote is where its newest rows are, and
                // its oldest hour can be, by the rule the core's own writes
                // keep, with no run.
                if put > 0 && mean.is_none() && last.is_some() {
                    crate::history::set_pointer(&tx, hour, v, start, now).map_err(e)?;
                }
                // A brought-in hour has no level: its value's oldest hour
                // can be there, and no other pointer moves (the seeds a
                // start goes on from stay), as at `POST /energy/import`.
                if put > 0 && hour && last.is_none() && flags & crate::history::flag::BROUGHT_IN != 0 {
                    crate::history::lower_first(&tx, v, start).map_err(e)?;
                }
                n += put;
            }
        }
        tx.commit().map_err(e)?;
    }
    Ok((n, left))
}
