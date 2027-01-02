//! A demo's story as its folder holds it (docs/running.md, "A story of your
//! own"): `story.json` and the files it names, read once when the demo's
//! home is made and let go of after. Here is what is read and checked before
//! anything is made: the moments in their order, the names each keeps and
//! uses, and the limits. Doing it is maker.rs's.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use homesm_base::tz::TimeZone;
use homesm_rules::DocKind;
use serde::Deserialize;
use serde_json::{Map, Value as Json};

use super::when::{self, At, Day};

/// The file a story folder is known by.
pub const FILE: &str = "story.json";
/// The name the first run's home is kept under.
pub const HOME: &str = "home";
/// Requests of a story, a line of a chat counted as one.
pub const MAX_REQUESTS: usize = 4_000;
/// The story's JSON files together, in bytes.
pub const MAX_JSON: u64 = 2 * 1024 * 1024;
/// The pictures and other files its requests send, together, in bytes.
pub const MAX_FILES: u64 = 8 * 1024 * 1024;
/// People a visitor may look as.
pub const MAX_VISITORS: usize = 12;
/// School holidays a story names.
const MAX_NO_SCHOOL: usize = 20;
/// Files `include` names.
const MAX_INCLUDE: usize = 50;
/// How long after the last thing visitors tried a home is put back, unless
/// the story says otherwise.
pub const REST_AFTER_S: u32 = 180;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    format: u32,
    first_run: Json,
    #[serde(default)]
    visitors: Vec<Visitor>,
    simulation: Option<String>,
    #[serde(default)]
    include: Vec<String>,
    past: Option<String>,
    catalogue: Option<String>,
    rest: Option<Map<String, Json>>,
    #[serde(default)]
    no_school: Vec<NoSchool>,
    #[serde(default, rename = "note")]
    _note: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Visitor {
    person: String,
}

/// School holidays, the same every year: a month and a day each, both days
/// counted, over New Year when `to` comes before `from`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoSchool {
    pub name: String,
    pub from: String,
    pub to: String,
}

/// The scene that puts a home back after visitors tried things.
#[derive(Debug, Clone)]
pub struct Rest {
    /// By home (a kept name or an id) the scene (its document's id).
    pub scenes: Vec<(String, String)>,
    pub after_s: u32,
}

pub struct Story {
    /// The folder, for the files its requests send.
    pub folder: PathBuf,
    /// The first run's request, without the password.
    pub first_run: Json,
    /// The name the first run's person is kept under.
    pub first_person: String,
    pub time_zone: TimeZone,
    /// Who a visitor may look as, by their kept names; the first when they
    /// choose nobody.
    pub visitors: Vec<String>,
    /// The simulated module's home file.
    pub simulation: Option<PathBuf>,
    pub rest: Option<Rest>,
    pub no_school: Vec<NoSchool>,
    /// What the Marketplace lists: a catalogue's own file.
    pub catalogue: Option<Vec<u8>>,
    /// The past, for past.rs.
    pub past: Option<Json>,
    /// The moments in their order.
    pub moments: Vec<Moment>,
}

/// Which kind of day a moment is for, judged on its own day (days.rs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum On {
    School,
    NoSchool,
    Work,
    Free,
    /// Days of the week, 0 Sunday.
    Weekdays(Vec<u32>),
    /// A stretch of the year, both ends counted: months and days.
    Days((u32, u32), (u32, u32)),
}

pub struct Moment {
    /// Where it is written: `people.json, moment 3 ("-12d 14:10")`.
    pub place: String,
    pub at: At,
    /// The day it is moved to when its time of today has not come.
    pub or: Option<Day>,
    /// All of it holds.
    pub on: Vec<On>,
    pub months: Option<(u32, u32)>,
    /// The simulated devices stand as they did at the moment: a moment with
    /// a run, or one that says so.
    pub world: bool,
    /// The kept name of who asks; the first person when left out.
    pub who: Option<String>,
    /// The home its requests are for: a kept name or an id.
    pub home: Option<String>,
    pub entries: Vec<Entry>,
}

/// One entry of a moment's `do`.
pub struct Entry {
    /// Who asks and for which home, over the moment's.
    pub who: Option<String>,
    pub home: Option<String>,
    /// A refusal is logged and passed over.
    pub optional: bool,
    /// Its moment is one with the devices as they stood then.
    pub world: bool,
    pub what: What,
}

pub enum What {
    Request(Request),
    Chat(Chat),
    Move(Move),
    Run(Run),
    Read(Read),
}

/// Someone reads their notifications.
pub struct Read {
    /// Those that stay open: every field one of these names is equal.
    pub but: Vec<Map<String, Json>>,
}

#[derive(Debug, Default)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub body: Option<Json>,
    /// The name its answer is kept under.
    pub keep: Option<String>,
    /// Of an answered list, the first element with these fields.
    pub pick: Option<Map<String, Json>>,
    /// A file whose bytes are the body.
    pub file: Option<String>,
    /// A multipart body: each field a file.
    pub form: Option<BTreeMap<String, String>>,
}

pub struct Chat {
    pub conversation: String,
    pub lines: Vec<Line>,
}

/// One line of a chat, in the order it happened.
pub enum Line {
    Say(Box<Say>),
    /// The home answers: its next message is waited for.
    Home {
        after: Option<f64>,
        keep: Option<String>,
        more: Under,
    },
    /// Someone presses a button of the home's newest message.
    Answer {
        who: String,
        button: String,
        after: Option<f64>,
    },
    /// These people read all there is.
    Read {
        who: Vec<String>,
        after: Option<f64>,
    },
}

pub struct Say {
    pub who: String,
    pub text: String,
    /// Minutes after the line before: 1 when it does not say, and none for
    /// the first line.
    pub after: Option<f64>,
    pub picture: Option<String>,
    pub small: Option<String>,
    /// The home's own things it links, in their order.
    pub links: Vec<Link>,
    /// What it answers: a message kept, or so many lines back.
    pub reply: Option<Reply>,
    pub keep: Option<String>,
    pub more: Under,
}

/// One of the home's own things a message links.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    /// A list, by the name its answer was kept under (`{shopping}`).
    List(String),
    /// A device, named as in a path (`sim:kettle`), or one part of it.
    Device { device: String, part: Option<String> },
    /// An event by its title, in the calendar kept under a name: the one on
    /// a day (`@day:+0`), else the next one from today on.
    Event {
        event: String,
        calendar: String,
        day: Option<String>,
    },
    /// A room, by the name its answer was kept under (`{living_room}`).
    Place(String),
    /// A routine, a scene or a rule, as an entry runs it: `scenes/film_night`.
    Document(String),
}

impl Link {
    /// The texts in it that may name something.
    fn texts(&self) -> Vec<&str> {
        match self {
            Link::List(l) | Link::Place(l) => vec![l],
            Link::Device { device, .. } => vec![device],
            Link::Event { calendar, .. } => vec![calendar],
            Link::Document(_) => Vec::new(),
        }
    }
}

/// What is put under a message once it is there.
#[derive(Debug, Default)]
pub struct Under {
    /// (who, emoji)
    pub react: Vec<(String, String)>,
    /// Pinned by whoever wrote it, or the first person: until someone takes
    /// it down, or `tonight`, or a date.
    pub pin: Option<Json>,
    pub read: Vec<String>,
}

pub enum Reply {
    Kept(String),
    Back(usize),
}

pub struct Move {
    pub home: String,
    /// By room (its name; empty: the home itself) the simulated devices.
    pub rooms: BTreeMap<String, Vec<String>>,
}

pub struct Run {
    /// `scenes/film_night`.
    pub document: String,
    pub args: Option<Json>,
    /// The trigger of a rule that starts it, with its facts; without one the
    /// person of the moment runs it by hand.
    pub trigger: Option<(String, Map<String, Json>)>,
    /// The rule's condition is meant to leave this start out.
    pub ends_at_condition: bool,
}

// ------------------------------------------------------------------ reading

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMoment {
    at: String,
    or: Option<String>,
    on: Option<OneOrMore>,
    months: Option<String>,
    #[serde(default)]
    world: bool,
    #[serde(rename = "as")]
    who: Option<String>,
    home: Option<String>,
    #[serde(rename = "do")]
    entries: Vec<Json>,
    #[serde(default, rename = "note")]
    _note: Option<String>,
}

/// `"school"`, or `["school", "tue,thu"]`.
#[derive(Deserialize)]
#[serde(untagged)]
enum OneOrMore {
    One(String),
    More(Vec<String>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRequest {
    method: String,
    path: String,
    body: Option<Json>,
    keep: Option<String>,
    pick: Option<Map<String, Json>>,
    file: Option<String>,
    form: Option<BTreeMap<String, String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawChat {
    chat: String,
    say: Vec<Json>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMove {
    #[serde(rename = "move")]
    what: RawMoveTo,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMoveTo {
    home: String,
    rooms: BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRead {
    read: String,
    #[serde(default)]
    but: Vec<RawStays>,
}

/// The fields of a notification one that stays open is told by.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawStays {
    title: Option<String>,
    message: Option<String>,
    importance: Option<String>,
    home: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRun {
    run: String,
    args: Option<Json>,
    trigger: Option<String>,
    facts: Option<Map<String, Json>>,
    ends: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLine {
    #[serde(rename = "as")]
    who: Option<String>,
    text: Option<String>,
    after: Option<f64>,
    picture: Option<String>,
    small: Option<String>,
    link: Option<Links>,
    reply: Option<Json>,
    keep: Option<String>,
    #[serde(default)]
    react: Vec<(String, String)>,
    pin: Option<Json>,
    #[serde(default)]
    read: Vec<String>,
    answer: Option<(String, String)>,
    /// `home`: the home's next message is waited for.
    wait: Option<String>,
}

/// What a line links: one thing of the home, or a few.
#[derive(Deserialize)]
#[serde(untagged)]
enum Links {
    One(RawLink),
    Many(Vec<RawLink>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLink {
    list: Option<String>,
    device: Option<String>,
    part: Option<String>,
    event: Option<String>,
    calendar: Option<String>,
    day: Option<String>,
    place: Option<String>,
    document: Option<String>,
}

impl TryFrom<RawLink> for Link {
    type Error = String;

    fn try_from(l: RawLink) -> Result<Link, String> {
        let of_event = (l.event, l.calendar, l.day);
        match (l.list, (l.device, l.part), of_event, l.place, l.document) {
            (Some(l), (None, None), (None, None, None), None, None) => Ok(Link::List(l)),
            (None, (Some(device), part), (None, None, None), None, None) if device_name(&device) => {
                Ok(Link::Device { device, part })
            }
            (None, (None, None), (Some(event), Some(calendar), day), None, None)
                if day.as_deref().is_none_or(|d| d.starts_with("@day:")) =>
            {
                Ok(Link::Event { event, calendar, day })
            }
            (None, (None, None), (None, None, None), Some(p), None) => Ok(Link::Place(p)),
            (None, (None, None), (None, None, None), None, Some(d)) if document(&d).is_some() => {
                Ok(Link::Document(d))
            }
            _ => Err(
                "link is a list ({\"list\": \"{films}\"}), a device ({\"device\": \"sim:kettle\"}, a part of it \
                 with part), an event ({\"event\": \"Party\", \"calendar\": \"{family}\"}, the one on a day with \
                 \"day\": \"@day:+0\"), a room ({\"place\": \"{hall}\"}) or a routine, a scene or a rule \
                 ({\"document\": \"scenes/evening\"})"
                    .into(),
            ),
        }
    }
}

/// A document's kind and its id: `scenes/film_night`.
pub fn document(s: &str) -> Option<(DocKind, &str)> {
    let (kind, id) = s.split_once('/')?;
    let kind = DocKind::parse(kind).filter(|k| *k != DocKind::Recipe && k.plural() == kind)?;
    (!id.is_empty() && !id.contains('/')).then_some((kind, id))
}

/// The most a line may come after the one before: a day.
const MAX_AFTER: f64 = 1_440.0;

/// Whether `s` can be a name an answer is kept under.
fn name_ok(s: &str) -> bool {
    (1..=48).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        && !s.bytes().all(|b| b.is_ascii_digit())
}

/// A file of the story by the name written in it: inside the folder, with
/// `/` between its parts.
pub fn inside(folder: &Path, name: &str) -> Result<PathBuf, String> {
    let ok = !name.is_empty()
        && name
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != ".." && !p.contains(['\\', ':', '\0']));
    if !ok {
        return Err(format!(
            "{name:?} is no file of the story: a name inside its folder, with / between its parts"
        ));
    }
    Ok(folder.join(name))
}

/// Reads JSON files of a story within [`MAX_JSON`] together.
struct Reader<'a> {
    folder: &'a Path,
    left: u64,
}

impl Reader<'_> {
    fn read<T: serde::de::DeserializeOwned>(&mut self, name: &str) -> Result<T, String> {
        let path = inside(self.folder, name)?;
        let size = std::fs::metadata(&path)
            .map_err(|e| format!("{name} cannot be read: {e}"))?
            .len();
        self.left = self
            .left
            .checked_sub(size)
            .ok_or_else(|| format!("{name}: the story's JSON files are over {MAX_JSON} bytes together"))?;
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{name} cannot be read: {e}"))?;
        serde_json::from_str(&text).map_err(|e| format!("{name}: {e}"))
    }
}

/// Faults of a story that are said at once.
const MAX_FAULTS: usize = 20;

/// Reads and checks the story in `folder` for a demo that starts at `now` of
/// the home's time zone. An error names the file and the place in it, for
/// each fault found, a line each.
pub fn read(folder: &Path, now: impl FnOnce(&TimeZone) -> i64) -> Result<Story, String> {
    let mut faults = Vec::new();
    match look(folder, now, &mut faults) {
        Ok(story) if faults.is_empty() => Ok(story),
        Ok(_) => {
            let more = faults.len().saturating_sub(MAX_FAULTS);
            faults.truncate(MAX_FAULTS);
            if more > 0 {
                faults.push(format!("and {more} more"));
            }
            Err(faults.join("\n"))
        }
        Err(e) => Err(e),
    }
}

/// What [`read`] does: an error is what nothing can be read without, and
/// `faults` takes the others.
fn look(
    folder: &Path,
    now: impl FnOnce(&TimeZone) -> i64,
    faults: &mut Vec<String>,
) -> Result<Story, String> {
    let mut reader = Reader {
        folder,
        left: MAX_JSON,
    };
    let f: File = reader.read(FILE)?;
    if f.format != 2 {
        return Err(format!("{FILE}: its format is {}, not 2", f.format));
    }
    let first_person = f.first_run["person"]["user"]
        .as_str()
        .filter(|u| name_ok(u))
        .ok_or_else(|| {
            format!("{FILE}: first_run.person.user is the name its person is kept under: a-z, 0-9 and _")
        })?
        .to_owned();
    if f.first_run["person"].get("password").is_some() {
        return Err(format!(
            "{FILE}: first_run.person.password is made up when the home is made, and written nowhere"
        ));
    }
    let time_zone = f.first_run["time_zone"]
        .as_str()
        .and_then(TimeZone::named)
        .ok_or_else(|| {
            format!("{FILE}: first_run.time_zone is a time zone's name, such as \"Europe/London\"")
        })?;
    if f.visitors.is_empty() || f.visitors.len() > MAX_VISITORS {
        return Err(format!("{FILE}: visitors names 1 to {MAX_VISITORS} people"));
    }
    if f.include.len() > MAX_INCLUDE || f.no_school.len() > MAX_NO_SCHOOL {
        return Err(format!(
            "{FILE}: include names at most {MAX_INCLUDE} files, no_school at most {MAX_NO_SCHOOL} holidays"
        ));
    }
    for n in &f.no_school {
        if when::month_day(&n.from).is_none() || when::month_day(&n.to).is_none() || n.name.trim().is_empty()
        {
            faults.push(format!(
                "{FILE}: no_school: {:?} needs a name, and from and to as a month and a day (\"06-25\")",
                n.name
            ));
        }
    }
    let rest = f
        .rest
        .map(rest_of)
        .transpose()
        .map_err(|e| format!("{FILE}: rest: {e}"))?;
    let simulation = f.simulation.map(|s| inside(folder, &s)).transpose()?;
    if let Some(s) = &simulation
        && !s.is_file()
    {
        faults.push(format!("{FILE}: simulation: there is no file {}", s.display()));
    }
    let catalogue = f
        .catalogue
        .map(|c| {
            let doc = reader.read::<Json>(&c)?;
            let bytes = doc.to_string().into_bytes();
            crate::marketplace::shown(&bytes).map_err(|e| format!("{c}: it is no catalogue: {e}"))?;
            Ok::<_, String>(bytes)
        })
        .and_then(|c| c.map_err(|e| faults.push(e)).ok());
    let mut moments = Vec::new();
    for name in &f.include {
        let raw: Vec<RawMoment> = reader.read(name).unwrap_or_else(|e| {
            faults.push(e);
            Vec::new()
        });
        for (i, m) in raw.into_iter().enumerate() {
            let place = format!("{name}, moment {} ({:?})", i + 1, m.at);
            match moment(m, place) {
                Ok(m) => moments.push(m),
                Err(e) => faults.push(e),
            }
        }
    }
    let past = f.past.and_then(|p| {
        let doc = reader.read::<Json>(&p).and_then(|doc| {
            super::past::check(&doc).map_err(|e| format!("{p}: {e}"))?;
            Ok(doc)
        });
        doc.map_err(|e| faults.push(e)).ok()
    });
    let now = now(&time_zone);
    // In the order they happen; equal times as the files name them. One
    // left out for now sorts where it would be.
    moments.sort_by_key(|m| (m.at != At::First, m.instant(&time_zone, now)));
    let story = Story {
        folder: folder.to_owned(),
        first_run: f.first_run,
        first_person,
        time_zone,
        visitors: f.visitors.into_iter().map(|v| v.person).collect(),
        simulation,
        rest,
        no_school: f.no_school,
        catalogue,
        past,
        moments,
    };
    // What a file that cannot be read keeps would be missed everywhere.
    if faults.is_empty() {
        story.check(faults);
    }
    Ok(story)
}

fn rest_of(m: Map<String, Json>) -> Result<Rest, String> {
    let mut rest = Rest {
        scenes: Vec::new(),
        after_s: REST_AFTER_S,
    };
    for (k, v) in m {
        if k == "after_s" {
            rest.after_s = v
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| (10..=3_600).contains(n))
                .ok_or("after_s is 10 to 3600 seconds")?;
        } else {
            let scene = v
                .as_str()
                .ok_or_else(|| format!("{k:?} names a home, and its value the scene that puts it back"))?;
            rest.scenes.push((k, scene.to_owned()));
        }
    }
    Ok(rest)
}

fn moment(m: RawMoment, place: String) -> Result<Moment, String> {
    let err = |e: String| format!("{place}: {e}");
    let at = when::at(&m.at).map_err(err)?;
    let or =
        m.or.as_deref()
            .map(|s| {
                when::day_of(s)
                    .filter(|d| !At::On(*d, 0).may_be_left_out())
                    .ok_or_else(|| format!("or: {s:?} is no day before today: \"-1d\", \"last sat\""))
            })
            .transpose()
            .map_err(err)?;
    if or.is_some() && !at.may_be_left_out() {
        return Err(err(
            "or moves a time that may not have come yet: \"-0d 16:00\"".into()
        ));
    }
    let on = match m.on {
        None => Vec::new(),
        Some(OneOrMore::One(s)) => vec![s],
        Some(OneOrMore::More(all)) => all,
    };
    let on: Vec<On> = on
        .iter()
        .map(|s| on_of(s))
        .collect::<Result<_, _>>()
        .map_err(err)?;
    let months = m.months.as_deref().map(when::months).transpose().map_err(err)?;
    if at == At::First && (!on.is_empty() || months.is_some()) {
        return Err(err("on and months are not for \"first\"".into()));
    }
    let mut entries = Vec::new();
    for (i, e) in m.entries.into_iter().enumerate() {
        entries.push(entry(e).map_err(|e| format!("{place}, entry {}: {e}", i + 1))?);
    }
    let world = m.world
        || entries
            .iter()
            .any(|e: &Entry| e.world || matches!(e.what, What::Run(_)));
    if at == At::First && world {
        return Err(err(
            "there are no simulated devices at \"first\" yet: \"setup\" is after them".into(),
        ));
    }
    Ok(Moment {
        at,
        or,
        on,
        months,
        world,
        who: m.who,
        home: m.home,
        entries,
        place,
    })
}

fn on_of(s: &str) -> Result<On, String> {
    Ok(match s {
        "school" => On::School,
        "no_school" => On::NoSchool,
        "work" => On::Work,
        "free" => On::Free,
        days if days.starts_with(|c: char| c.is_ascii_digit()) => {
            let (from, to) = days.split_once("..").unwrap_or((days, days));
            when::month_day(from)
                .zip(when::month_day(to))
                .map(|(from, to)| On::Days(from, to))
                .ok_or_else(|| {
                    format!("on: {s:?} is no day of the year: \"01-01\", or \"12-24..12-26\", both counted")
                })?
        }
        days => On::Weekdays(
            days.split(',')
                .map(|d| {
                    crate::hours::day_index(d).ok_or_else(|| {
                        format!(
                            "on: {s:?} is school, no_school, work, free, days of the week (\"mon,tue\") or of the year (\"12-24..12-26\")"
                        )
                    })
                })
                .collect::<Result<_, _>>()?,
        ),
    })
}

/// Takes a text field that every kind of entry may have.
fn take_text(o: &mut Map<String, Json>, key: &str) -> Result<Option<String>, String> {
    match o.remove(key) {
        None => Ok(None),
        Some(Json::String(s)) => Ok(Some(s)),
        Some(_) => Err(format!("{key} is a text")),
    }
}

fn entry(v: Json) -> Result<Entry, String> {
    let Json::Object(mut o) = v else {
        return Err("an entry is an object: a request, a chat, a move, a run or a read".into());
    };
    let who = take_text(&mut o, "as")?;
    let home = take_text(&mut o, "home")?;
    take_text(&mut o, "note")?;
    let mut flag = |key: &str| match o.remove(key) {
        None => Ok(false),
        Some(Json::Bool(b)) => Ok(b),
        Some(_) => Err(format!("{key} is true or false")),
    };
    let optional = flag("optional")?;
    let world = flag("world")?;
    let kinds: Vec<&str> = ["method", "chat", "move", "run", "read"]
        .into_iter()
        .filter(|k| o.contains_key(*k))
        .collect();
    let [kind] = kinds.as_slice() else {
        return Err("an entry has one of method (a request), chat, move, run and read".into());
    };
    let kind = *kind;
    let v = Json::Object(o);
    fn of<T: serde::de::DeserializeOwned>(v: Json) -> Result<T, String> {
        serde_json::from_value(v).map_err(|e| e.to_string())
    }
    let what = match kind {
        "method" => What::Request(request(of(v)?)?),
        "chat" => {
            let c: RawChat = of(v)?;
            let mut lines = Vec::new();
            for (i, l) in c.say.into_iter().enumerate() {
                lines.push(line(l).map_err(|e| format!("line {}: {e}", i + 1))?);
            }
            What::Chat(Chat {
                conversation: c.chat,
                lines,
            })
        }
        "move" => {
            let m: RawMove = of(v)?;
            What::Move(Move {
                home: m.what.home,
                rooms: m.what.rooms,
            })
        }
        "read" => {
            let r: RawRead = of(v)?;
            if r.read != "notifications" {
                return Err(format!("read: {:?} is \"notifications\"", r.read));
            }
            let stays = |b: RawStays| -> Result<Map<String, Json>, String> {
                let fields = [
                    ("title", b.title),
                    ("message", b.message),
                    ("importance", b.importance),
                    ("home", b.home),
                ];
                let named: Map<String, Json> = fields
                    .into_iter()
                    .filter_map(|(k, v)| Some((k.to_owned(), Json::String(v?))))
                    .collect();
                if named.is_empty() {
                    return Err(
                        "but: {} is every notification: name its title, message, importance or home".into(),
                    );
                }
                Ok(named)
            };
            What::Read(Read {
                but: r.but.into_iter().map(stays).collect::<Result<_, _>>()?,
            })
        }
        _ => {
            let r: RawRun = of(v)?;
            if document(&r.run).is_none() {
                return Err(format!(
                    "run: {:?} is no document to run: \"rules/<id>\", \"routines/<id>\" or \"scenes/<id>\"",
                    r.run
                ));
            }
            if r.args.is_some() && r.run.starts_with("rules/") {
                return Err("run: a rule takes no args: its trigger's facts are \"facts\"".into());
            }
            let ends_at_condition = match r.ends.as_deref() {
                None => false,
                Some("condition") if r.trigger.is_some() => true,
                Some("condition") => {
                    return Err("ends: only a run with a \"trigger\" ends at its condition".into());
                }
                Some(e) => return Err(format!("ends: {e:?} is \"condition\", or left out")),
            };
            let trigger = match (r.trigger, r.facts) {
                (Some(_), _) if !r.run.starts_with("rules/") => {
                    return Err(format!("run: {} has no triggers: only a rule has", r.run));
                }
                (Some(t), f) => Some((t, f.unwrap_or_default())),
                (None, Some(_)) => return Err("run: \"facts\" are those of a \"trigger\": which?".into()),
                (None, None) => None,
            };
            What::Run(Run {
                document: r.run,
                args: r.args,
                trigger,
                ends_at_condition,
            })
        }
    };
    Ok(Entry {
        who,
        home,
        optional,
        world,
        what,
    })
}

fn request(r: RawRequest) -> Result<Request, String> {
    if !matches!(r.method.as_str(), "GET" | "POST" | "PUT" | "PATCH" | "DELETE") {
        return Err(format!(
            "method: {:?} is GET, POST, PUT, PATCH or DELETE",
            r.method
        ));
    }
    if !r.path.starts_with('/') || r.path.starts_with("/api/") {
        return Err(format!(
            "path: {:?} begins with / and is what follows /api/v1 (\"/lists\")",
            r.path
        ));
    }
    if [r.body.is_some(), r.file.is_some(), r.form.is_some()]
        .iter()
        .filter(|x| **x)
        .count()
        > 1
    {
        return Err("a request has one of body, file and form".into());
    }
    if r.pick.is_some() && r.keep.is_none() {
        return Err("pick chooses what keep keeps: it needs keep".into());
    }
    if let Some(k) = &r.keep
        && !name_ok(k)
    {
        return Err(format!("keep: {k:?} is no name: a-z, 0-9 and _, at most 48"));
    }
    Ok(Request {
        method: r.method,
        path: r.path,
        body: r.body,
        keep: r.keep,
        pick: r.pick,
        file: r.file,
        form: r.form,
    })
}

const LINE: &str = "a line is [\"eva\", \"the words\", 2] (who, what, minutes after the line before), or an object with as and text, answer, wait or read";

fn line(v: Json) -> Result<Line, String> {
    let l: RawLine = match v {
        Json::Array(a) => {
            let (who, text, after) = match a.as_slice() {
                [Json::String(w), Json::String(t)] => (w, t, None),
                [Json::String(w), Json::String(t), Json::Number(n)] => (w, t, n.as_f64()),
                _ => return Err(LINE.into()),
            };
            RawLine {
                who: Some(who.clone()),
                text: Some(text.clone()),
                after,
                picture: None,
                small: None,
                link: None,
                reply: None,
                keep: None,
                react: Vec::new(),
                pin: None,
                read: Vec::new(),
                answer: None,
                wait: None,
            }
        }
        v => serde_json::from_value(v).map_err(|e| e.to_string())?,
    };
    let after = l.after;
    if after.is_some_and(|a| !(0.0..=MAX_AFTER).contains(&a)) {
        return Err(format!("minutes after the line before are 0 to {MAX_AFTER}"));
    }
    if let Some(k) = &l.keep
        && !name_ok(k)
    {
        return Err(format!("keep: {k:?} is no name: a-z, 0-9 and _, at most 48"));
    }
    let more = Under {
        react: l.react,
        pin: match l.pin {
            Some(Json::Bool(false)) => None,
            other => other,
        },
        read: l.read,
    };
    if let Some(p) = &more.pin
        && !matches!(p, Json::Bool(_) | Json::String(_))
    {
        return Err("pin is true, \"tonight\" or a date (\"@day:+3\")".into());
    }
    let links: Vec<Link> = match l.link {
        None => Vec::new(),
        Some(Links::One(l)) => vec![l.try_into()?],
        Some(Links::Many(l)) => l.into_iter().map(Link::try_from).collect::<Result<_, _>>()?,
    };
    let words = l.text.is_some() || l.picture.is_some() || !links.is_empty();
    match (words, l.answer, l.wait) {
        (true, None, None) => Ok(Line::Say(Box::new(Say {
            who: l.who.ok_or("as names who says it")?,
            text: l.text.unwrap_or_default(),
            after,
            picture: l.picture,
            small: l.small,
            links,
            reply: match l.reply {
                None => None,
                Some(Json::String(s)) => Some(Reply::Kept(s)),
                Some(Json::Number(n)) => Some(Reply::Back(
                    n.as_u64()
                        .and_then(|n| usize::try_from(n).ok())
                        .filter(|n| *n >= 1)
                        .ok_or("reply: 1 is the message before")?,
                )),
                Some(_) => {
                    return Err("reply is a kept message (\"{cake}\") or how many messages back (1)".into());
                }
            },
            keep: l.keep,
            more,
        }))),
        (false, Some((who, button)), None) => Ok(Line::Answer { who, button, after }),
        (false, None, Some(w)) if w == "home" => Ok(Line::Home {
            after,
            keep: l.keep,
            more,
        }),
        (false, None, None) if !more.read.is_empty() => Ok(Line::Read {
            who: more.read,
            after,
        }),
        _ => Err(LINE.into()),
    }
}

// ------------------------------------------------------------------ the names kept and used

/// The names between braces in a text, without what follows a dot; `{{` and
/// `}}` stand for a brace.
pub fn names_in(s: &str) -> Vec<&str> {
    pieces(s)
        .into_iter()
        .filter_map(|p| match p {
            Piece::Name(n) if device_name(n) => None,
            Piece::Name(n) => Some(n.split('.').next().unwrap_or(n)),
            Piece::Text(_) => None,
        })
        .collect()
}

#[derive(Debug, PartialEq, Eq)]
pub enum Piece<'a> {
    Text(&'a str),
    /// What stands between braces: `shop`, `shop.id`, `chats.conversations.0.id`,
    /// `sim:hall_light`.
    Name(&'a str),
}

/// A text cut at its references. A brace that opens no reference is a text.
pub fn pieces(s: &str) -> Vec<Piece<'_>> {
    let mut out = Vec::new();
    let mut from = 0;
    let mut i = 0;
    let b = s.as_bytes();
    let text = |out: &mut Vec<_>, a: usize, z: usize| {
        if let Some(t) = s.get(a..z)
            && !t.is_empty()
        {
            out.push(Piece::Text(t));
        }
    };
    while i < b.len() {
        match b[i] {
            c @ (b'{' | b'}') if b.get(i + 1) == Some(&c) => {
                // The first of the two is the brace itself.
                text(&mut out, from, i + 1);
                i += 2;
                from = i;
            }
            b'{' => {
                let name = s
                    .get(i + 1..)
                    .and_then(|r| r.split_once('}'))
                    .map(|(n, _)| n)
                    .filter(|n| reference_ok(n));
                match name {
                    Some(n) => {
                        text(&mut out, from, i);
                        out.push(Piece::Name(n));
                        i += n.len() + 2;
                        from = i;
                    }
                    None => i += 1,
                }
            }
            _ => i += 1,
        }
    }
    text(&mut out, from, b.len());
    out
}

fn reference_ok(n: &str) -> bool {
    if device_name(n) {
        return true;
    }
    let mut parts = n.split('.');
    parts.next().is_some_and(name_ok)
        && parts.all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
}

/// The name a key of an object stands for, when the key is a reference as a
/// whole: `{mark}`, `sim:front_door_lock`. Any other key is itself.
pub fn key_name(k: &str) -> Option<&str> {
    match pieces(k).as_slice() {
        [Piece::Name(n)] => Some(n),
        [Piece::Text(t)] if device_name(t) => Some(k),
        _ => None,
    }
}

/// Whether a text names a device by its module: `sim:<id>`, `machine:this`.
pub fn device_name(s: &str) -> bool {
    s.split_once(':').is_some_and(|(m, id)| {
        (m == super::MODULE || m == crate::machine::MODULE)
            && !id.is_empty()
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    })
}

/// Every text of a JSON value that may hold a reference, and the keys that
/// are one.
fn texts<'a>(v: &'a Json, out: &mut Vec<&'a str>) {
    match v {
        Json::String(s) => out.push(s),
        Json::Array(a) => a.iter().for_each(|x| texts(x, out)),
        Json::Object(o) => o.iter().for_each(|(k, x)| {
            if key_name(k).is_some() {
                out.push(k);
            }
            texts(x, out);
        }),
        _ => {}
    }
}

impl Entry {
    /// The names it uses, and those it keeps.
    pub fn names(&self) -> (BTreeSet<&str>, Vec<&str>) {
        let mut used = BTreeSet::new();
        let mut kept = Vec::new();
        let mut all: Vec<&str> = Vec::new();
        used.extend(self.who.as_deref());
        home_name(self.home.as_deref(), &mut used);
        match &self.what {
            What::Request(r) => {
                all.push(&r.path);
                if let Some(b) = &r.body {
                    texts(b, &mut all);
                }
                for (k, v) in r.pick.iter().flatten() {
                    all.push(k);
                    texts(v, &mut all);
                }
                kept.extend(r.keep.as_deref());
            }
            What::Chat(c) => {
                all.push(&c.conversation);
                for l in &c.lines {
                    let more = match l {
                        Line::Say(s) => {
                            used.insert(&s.who);
                            all.push(&s.text);
                            if let Some(Reply::Kept(k)) = &s.reply {
                                all.push(k);
                            }
                            all.extend(s.links.iter().flat_map(Link::texts));
                            kept.extend(s.keep.as_deref());
                            Some(&s.more)
                        }
                        Line::Home { keep, more, .. } => {
                            kept.extend(keep.as_deref());
                            Some(more)
                        }
                        Line::Answer { who, .. } => {
                            used.insert(who);
                            None
                        }
                        Line::Read { who, .. } => {
                            used.extend(who.iter().map(String::as_str));
                            None
                        }
                    };
                    if let Some(m) = more {
                        used.extend(m.react.iter().map(|(w, _)| w.as_str()));
                        used.extend(m.read.iter().map(String::as_str));
                    }
                }
            }
            What::Move(m) => home_name(Some(&m.home), &mut used),
            What::Run(r) => all.extend(r.texts()),
            What::Read(r) => all.extend(r.texts()),
        }
        used.extend(all.into_iter().flat_map(names_in));
        (used, kept)
    }

    /// The devices it names in what it sends: `sim:<id>`, `machine:this`.
    pub fn devices(&self) -> Vec<String> {
        let mut all: Vec<&str> = Vec::new();
        match &self.what {
            What::Request(r) => {
                all.extend(r.path.split('/'));
                for b in r.body.iter() {
                    texts(b, &mut all);
                }
                for v in r.pick.iter().flat_map(Map::values) {
                    texts(v, &mut all);
                }
            }
            What::Run(r) => all.extend(r.texts()),
            What::Chat(c) => {
                for l in &c.lines {
                    if let Line::Say(s) = l {
                        all.push(&s.text);
                        all.extend(s.links.iter().flat_map(Link::texts));
                    }
                }
            }
            What::Read(r) => all.extend(r.texts()),
            What::Move(_) => {}
        }
        all.into_iter()
            .flat_map(|s| {
                if device_name(s) {
                    return vec![s.to_owned()];
                }
                pieces(s)
                    .into_iter()
                    .filter_map(|p| match p {
                        Piece::Name(n) if device_name(n) => Some(n.to_owned()),
                        _ => None,
                    })
                    .collect()
            })
            .collect()
    }

    fn requests(&self) -> usize {
        match &self.what {
            What::Chat(c) => c.lines.len(),
            What::Move(m) => m.rooms.values().map(Vec::len).sum(),
            // The list and an answer; how many there are is seen as it is told.
            What::Read(_) => 2,
            _ => 1,
        }
    }

    /// The files it sends, by their names in the folder.
    fn files(&self) -> Vec<String> {
        match &self.what {
            What::Request(r) => r
                .file
                .iter()
                .chain(r.form.iter().flat_map(BTreeMap::values))
                .cloned()
                .collect(),
            What::Chat(c) => c
                .lines
                .iter()
                .filter_map(|l| match l {
                    Line::Say(s) => s
                        .picture
                        .as_ref()
                        .map(|p| [p.clone(), s.small.clone().unwrap_or_else(|| small_of(p))]),
                    _ => None,
                })
                .flatten()
                .collect(),
            _ => Vec::new(),
        }
    }
}

/// A home as `home` names it: an id, a kept name, or either in braces.
fn home_name<'a>(home: Option<&'a str>, used: &mut BTreeSet<&'a str>) {
    match home {
        Some(h) if h.contains('{') => used.extend(names_in(h)),
        Some(h) if !h.starts_with("p_") => {
            used.insert(h);
        }
        _ => {}
    }
}

/// The small form of a chat's picture when the line names none:
/// `cake.small.webp` beside `cake.webp`.
pub fn small_of(picture: &str) -> String {
    match picture.rsplit_once('.') {
        Some((stem, ext)) => format!("{stem}.small.{ext}"),
        None => format!("{picture}.small"),
    }
}

impl Read {
    fn texts(&self) -> Vec<&str> {
        self.but
            .iter()
            .flat_map(Map::values)
            .filter_map(Json::as_str)
            .collect()
    }
}

impl Run {
    /// The texts it is given.
    fn texts(&self) -> Vec<&str> {
        let mut all = Vec::new();
        if let Some(a) = &self.args {
            texts(a, &mut all);
        }
        for v in self.trigger.iter().flat_map(|(_, f)| f.values()) {
            texts(v, &mut all);
        }
        all
    }
}

impl Moment {
    /// When it is for a demo that starts at `now`: moved to its other day
    /// when its time has not come.
    pub fn instant(&self, tz: &TimeZone, now: i64) -> i64 {
        let t = self.at.instant(tz, now);
        match (self.at, self.or) {
            (At::On(_, minute), Some(day)) if t > now => At::On(day, minute).instant(tz, now),
            _ => t,
        }
    }

    /// Whether it may be left out: its time may not have come, or its day
    /// may be another kind of day.
    fn may_be_left_out(&self) -> bool {
        (self.at.may_be_left_out() && self.or.is_none()) || !self.on.is_empty() || self.months.is_some()
    }
}

/// Where a name is kept: the moment, and whether its entry is optional.
#[derive(Clone, Copy)]
struct Keeper<'a> {
    moment: &'a Moment,
    order: usize,
    optional: bool,
}

impl Story {
    /// What can be said before anything is made: every name kept once, before
    /// it is used, and in a moment that is there whenever the one that uses
    /// it is, so that a story that starts at noon starts at night too.
    fn check(&self, faults: &mut Vec<String>) {
        let count: usize = self
            .moments
            .iter()
            .flat_map(|m| &m.entries)
            .map(Entry::requests)
            .sum();
        if count > MAX_REQUESTS {
            faults.push(format!("the story has {count} requests; {MAX_REQUESTS} at most"));
        }
        let mut files = BTreeSet::new();
        let mut keepers: HashMap<&str, Keeper<'_>> = HashMap::new();
        for (order, m) in self.moments.iter().enumerate() {
            let mut who: BTreeSet<&str> = m.who.as_deref().into_iter().collect();
            home_name(m.home.as_deref(), &mut who);
            for (i, e) in m.entries.iter().enumerate() {
                let at = |e: String| format!("{}, entry {}: {e}", m.place, i + 1);
                let (used, kept) = e.names();
                for f in e.files() {
                    files.insert((f, at(String::new())));
                }
                for n in used.iter().chain(&who) {
                    // Within a chat a line may use what a line before it kept.
                    if *n == self.first_person || *n == HOME || kept.contains(n) {
                        continue;
                    }
                    let Some(k) = keepers.get(n) else {
                        faults.push(at(unknown(n, &self.moments)));
                        continue;
                    };
                    if k.optional && !e.optional {
                        faults.push(at(format!(
                            "{{{n}}} is kept by an optional entry ({}): what uses it is optional too",
                            k.moment.place
                        )));
                    } else if k.order != order
                        && k.moment.may_be_left_out()
                        && !follows(k.moment, m)
                        && !e.optional
                    {
                        faults.push(at(format!(
                            "{{{n}}} is kept in {}, which is left out on some days or before its time: what uses it is on the same kind of day, or optional",
                            k.moment.place
                        )));
                    }
                }
                for n in kept {
                    let new = Keeper {
                        moment: m,
                        order,
                        optional: e.optional,
                    };
                    if *n == self.first_person || n == HOME || keepers.insert(n, new).is_some() {
                        faults.push(at(format!("{n:?} is kept twice: each name once")));
                    }
                }
            }
        }
        for n in &self.visitors {
            let always = *n == self.first_person
                || keepers
                    .get(n.as_str())
                    .is_some_and(|k| !k.optional && !k.moment.may_be_left_out());
            if !always {
                faults.push(format!("{FILE}: visitors: nobody is always kept as {n:?}"));
            }
        }
        let mut size = 0;
        let mut seen = BTreeSet::new();
        for (f, at) in files {
            let there = inside(&self.folder, &f).and_then(|path| {
                let size = std::fs::metadata(&path)
                    .map_err(|e| format!("{f} cannot be read: {e}"))?
                    .len();
                Ok((path, size))
            });
            match there {
                Ok((path, bytes)) => size += if seen.insert(path) { bytes } else { 0 },
                Err(e) => faults.push(format!("{at}{e}")),
            }
        }
        if size > MAX_FILES {
            faults.push(format!(
                "the story's requests send files of {size} bytes; {MAX_FILES} at most"
            ));
        }
    }
}

/// Whether `user` is there only when `keeper` is: the same kind of day and
/// months on the same day, no earlier.
fn follows(keeper: &Moment, user: &Moment) -> bool {
    let (At::On(kd, km), At::On(ud, um)) = (keeper.at, user.at) else {
        return false;
    };
    let same = kd == ud && keeper.on == user.on && keeper.months == user.months;
    // Of two times of today that are moved to another day when they have not
    // come, the later may be moved alone: it is then before the other.
    same && um >= km && keeper.or.is_none() == user.or.is_none() && (keeper.or.is_none() || um == km)
}

fn unknown(name: &str, moments: &[Moment]) -> String {
    let later = moments
        .iter()
        .find(|m| m.entries.iter().any(|e| e.names().1.contains(&name)));
    match later {
        Some(m) => format!("{{{name}}} is kept only later, in {}", m.place),
        None => format!("nothing is kept as {{{name}}}; write {{{{ for a brace"),
    }
}
