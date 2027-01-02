//! Calendars in rules (docs/contracts/rules.md, "Calendars in rules" and
//! "Day types"): what a rule reads of the home's one stream of time items,
//! at the level of the person who saved it, and the moments a `calendar`
//! trigger fires at.
//!
//! The engine never reads a calendar itself. It asks the home
//! ([`crate::Home::calendar_items`], [`crate::Home::calendar_info`],
//! [`crate::Home::day_types`]) for occurrences already cut to a
//! [`Reader`]'s level, the core's level function doing the cutting, and
//! plans every moment of every calendar trigger as a timer from them. The
//! store's own changes (`added`, `changed`, `removed`) come in as a
//! [`StoreChange`], each with the item as every reader of the home's rules
//! sees it. Nothing here polls: a moment is a timer, planned again when a
//! calendar changes.

use homesm_base::Cause;
use homesm_base::time::{DAY, HOUR, MINUTE, weekday};
use homesm_base::tz::TimeZone;
use serde::{Deserialize, Serialize};

use crate::doc::{CalendarTrigger, Moment, WordsMatch};

/// Calendars one trigger, one function or one `{calendars}` node names.
pub const MAX_CALENDARS: usize = 20;
/// People and tags one trigger filters by.
pub const MAX_PEOPLE: usize = 10;
pub const MAX_TAGS: usize = 10;
/// Events an action is attached to at most, by UID, and a UID's length.
pub const MAX_EVENTS: usize = 20;
pub const MAX_UID: usize = 256;
/// Words of a trigger's `words` filter, and their length.
pub const MAX_WORDS: usize = 10;
pub const MAX_WORD_LEN: usize = 50;
/// The earliest an offset reaches: 30 days before the event.
pub const MAX_OFFSET_BEFORE_MS: i64 = 30 * DAY;
/// The latest: 24 hours after it, so that the index (a day back) covers it.
pub const MAX_OFFSET_AFTER_MS: i64 = 24 * HOUR;
/// A day before or after the event: from 30 days before to 1 day after.
pub const MIN_DAY: i32 = -30;
pub const MAX_DAY: i32 = 1;
/// Free time shorter than a gap counts as busy: at most 2 hours.
pub const MAX_GAP_MS: i64 = 2 * HOUR;
/// A moment that passed while the core was stopped runs late within this
/// long when the trigger does not say (`catch_up` left out, or `late`
/// without `within`).
pub const DEFAULT_CATCH_UP_MS: i64 = 15 * MINUTE;
/// The longest a trigger's catch-up may wait.
pub const MAX_CATCH_UP_MS: i64 = 120 * MINUTE;
/// Events one rule writes in an hour; a write past that fails as a step.
pub const WRITES_PER_HOUR: usize = 20;
/// The moments a home's calendar triggers fired are remembered this long…
pub const FIRED_KEPT_MS: i64 = 48 * HOUR;
/// … and at most this many in a home.
pub const MAX_FIRED: usize = 2000;
/// The preview of when a rule fires: at most 14 days and 200 moments.
pub const PREVIEW_DAYS: i64 = 14;
pub const PREVIEW_MOMENTS: usize = 200;
/// The range one calendar function reads: 92 days.
pub const FUNCTION_RANGE_MS: i64 = 92 * DAY;
/// What the core's index holds: from a day back to 37 days ahead.
pub const HORIZON_BACK_MS: i64 = DAY;
pub const HORIZON_AHEAD_MS: i64 = 37 * DAY;
/// Occurrences one plan of a trigger looks at, at most: the index's own cap
/// for a home (5,000), so that a fault cannot make it look at more.
pub const MAX_PLANNED_ITEMS: usize = 5000;
/// Events one `events()` writes into its text, at most.
pub const MAX_EVENTS_TEXT: usize = 20;
/// The text of `events()`, at most, in characters.
pub const MAX_EVENTS_TEXT_LEN: usize = 1000;
/// Days ahead a `day_type` moment is looked for, at most: the index's.
pub const DAY_TYPE_SEARCH_DAYS: i64 = 37;
/// The text that stands for calendar text a reader may not see.
pub const PRIVATE_EVENT: &str = "(private event)";

/// What kind of day it is, the most specific first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DayType {
    Vacation,
    DayOff,
    PublicHoliday,
    HalfDay,
    SchoolHoliday,
    Weekend,
    Workday,
}

impl DayType {
    /// The seven, the most specific first.
    pub const ALL: [DayType; 7] = [
        DayType::Vacation,
        DayType::DayOff,
        DayType::PublicHoliday,
        DayType::HalfDay,
        DayType::SchoolHoliday,
        DayType::Weekend,
        DayType::Workday,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            DayType::Vacation => "vacation",
            DayType::DayOff => "day_off",
            DayType::PublicHoliday => "public_holiday",
            DayType::HalfDay => "half_day",
            DayType::SchoolHoliday => "school_holiday",
            DayType::Weekend => "weekend",
            DayType::Workday => "workday",
        }
    }

    pub fn parse(s: &str) -> Option<DayType> {
        DayType::ALL.into_iter().find(|d| d.as_str() == s)
    }
}

/// The type of a day from every type that holds on it: the most specific;
/// a day with none is a workday.
pub fn day_type_of(holding: &[DayType]) -> DayType {
    holding.iter().copied().min().unwrap_or(DayType::Workday)
}

/// The types a day has from its weekday alone: a weekend or a workday. The
/// home adds its holidays, own days and vacation ([`crate::Home::day_types`]).
pub fn plain_day_types(day: i64) -> Vec<DayType> {
    match weekday(day) {
        0 | 6 => vec![DayType::Weekend],
        _ => vec![DayType::Workday],
    }
}

/// How much of an item a reader sees.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Detail {
    /// Its time alone.
    #[default]
    Busy,
    /// Its title, time and place.
    Titles,
    /// Everything.
    Full,
}

/// Who a rule reads calendars as: the person who saved it (none for a rule
/// nobody saved, which reads home calendars at the level they give
/// everyone and personal ones not at all), and whether it is a protected
/// rule, which reads only trusted calendars and the home's holiday layers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Reader {
    pub person: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub trusted_only: bool,
}

impl Reader {
    pub fn person(p: impl Into<String>) -> Reader {
        Reader {
            person: Some(p.into()),
            trusted_only: false,
        }
    }

    /// The lower of two readers, for the preview and Try with this event:
    /// what both of them see.
    pub fn and(&self, other: &Reader) -> Readers {
        Readers(vec![self.clone(), other.clone()])
    }
}

/// Several readers at once: an item reaches them at the lowest of their
/// levels, and not at all when one of them does not see it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Readers(pub Vec<Reader>);

/// An item's status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    #[default]
    Confirmed,
    Tentative,
    Cancelled,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Confirmed => "confirmed",
            Status::Tentative => "tentative",
            Status::Cancelled => "cancelled",
        }
    }
}

/// An item of the stream: an event's occurrence, or a day of a holiday layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    #[default]
    Event,
    Holiday,
}

impl ItemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ItemKind::Event => "event",
            ItemKind::Holiday => "holiday",
        }
    }
}

/// One occurrence of the home's index as one reader sees it: the core's
/// level function has cut it already, so what is beyond the reader's
/// level is left out (no title or place at `busy`; no people, tags or
/// origin below `full`). Times are milliseconds since 1970 (UTC).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CalItem {
    pub kind: ItemKind,
    /// A device (`d_…`), or a holiday layer (`holidays:<area>`).
    pub calendar: String,
    pub event: String,
    /// The event's id, `~` and the occurrence's original start.
    pub occurrence: String,
    /// Its iCalendar UID: an event two calendars hold of their own fires once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<String>,
    pub starts: i64,
    pub ends: i64,
    pub all_day: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub people: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    pub status: Status,
    pub busy: bool,
    /// Its own reminders, in minutes before it starts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reminders: Vec<u32>,
    /// The rule that wrote it, as the store recorded it: the loop guard
    /// (`skip`) reads it at every level; the fact `event_origin` only at `full`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// A copy of a HomeSM event in a synced calendar: its original has the
    /// moments.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub copy: bool,
    /// The people whose time the calendar holds when an event names nobody:
    /// a personal calendar's owner, a child's calendar's people.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calendar_people: Vec<String>,
    /// The home's lists it links that the reader may see, from `titles` up.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lists: Vec<String>,
    /// The level the reader sees it at.
    pub detail: Detail,
}

impl CalItem {
    /// Whether the item holds a person's time: they are among its people, or
    /// it names nobody and its calendar is theirs.
    pub fn is_for(&self, person: &str) -> bool {
        if self.people.iter().any(|p| p == person) {
            return true;
        }
        self.people.is_empty() && self.calendar_people.iter().any(|p| p == person)
    }

    /// A text field of it, as a reader sees it: `None` when it has none or
    /// it is beyond the level.
    pub fn text(&self, field: TextField) -> Option<String> {
        match field {
            TextField::Title => self.title.clone(),
            TextField::Place => self.place.clone(),
        }
    }
}

/// The fields of an item that hold calendar text, which traces keep only as
/// references.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextField {
    Title,
    Place,
}

/// What a rule needs to know of a calendar, as one reader sees it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CalInfo {
    pub id: String,
    pub name: String,
    /// A holiday layer of the home (`holidays:<area>`): read-only, trusted
    /// as it is.
    pub layer: bool,
    /// The person whose calendar it is; none for a home calendar.
    pub owner: Option<String>,
    /// The capability's features its part declares: `write`, `change`, `track`.
    pub features: Vec<String>,
    /// Marked by an administrator; only calendars kept in HomeSM may be.
    pub trusted: bool,
    /// Its events live in an account (Google, Microsoft, CalDAV) or a link.
    pub synced: bool,
    /// A synced calendar whose account has given the permission to write.
    pub account_writes: bool,
    /// Its owner lets speakers say its events (a personal calendar).
    pub speakers: bool,
    /// The level the reader sees it at; none: the reader does not see it.
    pub level: Option<Detail>,
    /// The reader may add, change and remove its events.
    pub writable: bool,
    /// Its place in `GET /calendars`' order for the reader: an event two
    /// calendars hold fires once, for the first.
    pub order: u32,
    /// A limit cut it (`too_large`).
    pub too_large: bool,
}

impl CalInfo {
    /// The reader may read this calendar with `trusted_only`.
    pub fn trusted_enough(&self) -> bool {
        self.layer || self.trusted
    }
}

/// A change the calendar's store took: in HomeSM, in the account a synced
/// calendar lives in, or from a phone. The core gives the item as each
/// reader of the home's rules sees it ([`crate::Engine::calendar_readers`]):
/// none for a reader who does not see it.
#[derive(Debug, Clone, PartialEq)]
pub struct StoreChange {
    pub moment: StoreMoment,
    pub calendar: String,
    pub occurrence: String,
    /// The item as each reader sees it.
    pub seen: Vec<(Reader, Option<CalItem>)>,
    /// `changed`: which fields changed (`title`, `starts`, …).
    pub fields: Vec<String>,
    /// What made the change: a rule's command, a person (none), a phone or
    /// the account (none). A copy's echo of calsync's own write never comes.
    pub cause: Option<Cause>,
}

/// A change of a store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StoreMoment {
    Added,
    Changed,
    Removed,
}

impl StoreMoment {
    pub fn as_moment(self) -> Moment {
        match self {
            StoreMoment::Added => Moment::Added,
            StoreMoment::Changed => Moment::Changed,
            StoreMoment::Removed => Moment::Removed,
        }
    }
}

/// The fields a reader at `detail` sees change: at `busy` only times and
/// status, at `titles` also the title and place.
pub fn visible_field(field: &str, detail: Detail) -> bool {
    let busy = matches!(field, "starts" | "ends" | "all_day" | "status" | "busy");
    let titles = busy || matches!(field, "title" | "place");
    match detail {
        Detail::Busy => busy,
        Detail::Titles => titles,
        Detail::Full => true,
    }
}

/// Whether an item passes a trigger's filters, as its reader sees it: an
/// item at `busy` never matches `words` (with `none` too), `place` or
/// `tags`; `people` matches only an item at `full`; `events` matches the
/// item's UID at any level.
pub fn passes(t: &CalendarTrigger, item: &CalItem, rule: &str) -> bool {
    if let Some(cals) = &t.calendars
        && !cals.is_empty()
        && !cals.contains(&item.calendar)
    {
        return false;
    }
    // An action attached to events: their UID alone, never their text.
    if let Some(uids) = &t.events
        && !item.uid.as_ref().is_some_and(|u| uids.contains(u))
    {
        return false;
    }
    if let Some(people) = &t.people
        && (item.detail < Detail::Full || !people.iter().any(|p| item.is_for(p)))
    {
        return false;
    }
    if let Some(tags) = &t.tags {
        let lower: Vec<String> = item.tags.iter().map(|x| x.to_lowercase()).collect();
        if item.detail < Detail::Full || !tags.iter().any(|g| lower.contains(&g.to_lowercase())) {
            return false;
        }
    }
    if let Some(place) = &t.place {
        let p = place.to_lowercase();
        if item.detail < Detail::Titles
            || !item
                .place
                .as_deref()
                .is_some_and(|x| x.to_lowercase().contains(&p))
        {
            return false;
        }
    }
    if let Some(all_day) = t.all_day
        && item.all_day != all_day
    {
        return false;
    }
    if let Some(busy) = t.busy
        && item.busy != busy
    {
        return false;
    }
    let status_ok = match &t.status {
        Some(list) => list.contains(&item.status),
        None => item.status != Status::Cancelled,
    };
    if !status_ok {
        return false;
    }
    if let Some(w) = &t.words {
        let Some(title) = item.title.as_deref().filter(|_| item.detail >= Detail::Titles) else {
            return false;
        };
        let title = title.to_lowercase();
        let has = |x: &String| title.contains(&x.to_lowercase());
        let ok = match w.matching {
            WordsMatch::Any => w.words.iter().any(has),
            WordsMatch::All => w.words.iter().all(has),
            WordsMatch::None => !w.words.iter().any(has),
        };
        if !ok {
            return false;
        }
    }
    match t.skip.unwrap_or_default() {
        crate::doc::Skip::ThisRule => item.origin.as_deref() != Some(rule),
        crate::doc::Skip::AnyRule => item.origin.is_none(),
        crate::doc::Skip::None => true,
    }
}

/// What an evaluation read of a calendar, for the check against sending it
/// where someone may not see it: the calendar, the level its information
/// needs (`titles` for a title or place, `busy` for a time or whether there
/// is an event), and the text, when it is one a message can hold.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct CalRead {
    pub calendar: String,
    pub need: Detail,
    pub text: Option<String>,
}

/// Reads kept by an evaluation, and by a run, at most.
pub(crate) const MAX_READS: usize = 64;

/// What `list_items()` gives: the text, and the lists it read (of those it
/// was given, the lists the reader sees).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ListText {
    pub text: String,
    pub lists: Vec<String>,
}

/// What an evaluation read of lists with `list_items()`: the list and the
/// text it gave, for the check against sending it to someone who may not
/// see that list.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ListRead {
    pub list: String,
    pub text: String,
}

/// Keeps a list read, at most [`MAX_READS`], each once.
pub(crate) fn keep_list_read(kept: &mut Vec<ListRead>, r: ListRead) {
    if kept.len() < MAX_READS && !kept.contains(&r) {
        kept.push(r);
    }
}

/// Keeps a read, at most [`MAX_READS`], each once.
pub(crate) fn keep_read(kept: &mut Vec<CalRead>, r: CalRead) {
    if kept.len() < MAX_READS && !kept.contains(&r) {
        kept.push(r);
    }
}

/// When an event moment of a trigger falls for an item: `starts` and `ends`
/// moved by the offset (an absolute stretch of time); `day` at a time of day
/// on a day counted from the event's start or end, in the home's time zone,
/// which stays right across summer time; `reminder` at each of the event's
/// own reminders.
pub fn event_moments(t: &CalendarTrigger, item: &CalItem, tz: &TimeZone) -> Vec<i64> {
    match t.moment {
        Moment::Starts | Moment::Ends => {
            let base = if t.moment == Moment::Starts {
                item.starts
            } else {
                item.ends
            };
            let off = t.offset.as_deref().and_then(crate::doc::offset_ms).unwrap_or(0);
            vec![base + off]
        }
        Moment::Day => {
            let base = match t.of.unwrap_or_default() {
                crate::doc::Edge::Starts => item.starts,
                // An event that ends at midnight ends on the day before.
                crate::doc::Edge::Ends => (item.ends - 1).max(item.starts),
            };
            let secs =
                t.at.as_deref()
                    .and_then(homesm_base::time::parse_time_of_day)
                    .unwrap_or(0);
            let day = tz.local_day(base) + i64::from(t.day.unwrap_or(0));
            vec![tz.at_day_time(day, secs)]
        }
        Moment::Reminder => {
            let mut v: Vec<i64> = item
                .reminders
                .iter()
                .map(|m| reminder_at(item.starts, item.all_day, *m, tz))
                .collect();
            v.sort_unstable();
            v.dedup();
            v
        }
        _ => Vec::new(),
    }
}

/// When an event's reminder of `minutes` before its start is due. Before a
/// timed event, that stretch of time. Before an event of whole days, which
/// starts at its first day's midnight, a time of a day before it, read on
/// the home's clock: 1,740 minutes is "2 days before at 19:00", and stays at
/// 19:00 across a summer-time change (whole days before, and the minutes
/// left to that midnight as the time of day).
pub fn reminder_at(starts: i64, all_day: bool, minutes: u32, tz: &TimeZone) -> i64 {
    if !all_day || minutes == 0 {
        return starts - i64::from(minutes) * MINUTE;
    }
    let m = i64::from(minutes);
    let days = (m + 1439) / 1440;
    let secs = u32::try_from((days * 1440 - m) * 60).unwrap_or(0);
    tz.at_day_time(tz.local_day(starts) - days, secs)
}

/// A person's busy stretches from the items that hold their time and count
/// as busy (not cancelled), merged where the free time between them is
/// shorter than `gap`: (from, to), in order.
pub fn busy_stretches(items: &[CalItem], person: &str, gap: i64) -> Vec<(i64, i64)> {
    let mut spans: Vec<(i64, i64)> = items
        .iter()
        .filter(|i| i.kind == ItemKind::Event && i.busy && i.status != Status::Cancelled && i.is_for(person))
        .map(|i| (i.starts, i.ends.max(i.starts)))
        .collect();
    spans.sort_unstable();
    let mut out: Vec<(i64, i64)> = Vec::new();
    for (s, e) in spans {
        match out.last_mut() {
            Some(last) if s < last.1 + gap || s <= last.1 => last.1 = last.1.max(e),
            _ => out.push((s, e)),
        }
    }
    out
}

/// A moment a trigger plans: which item, which kind and when.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Planned {
    pub at: i64,
    /// The occurrence; for `busy` and `free` the person and the stretch's
    /// start (`u_amy~<ms>`); for `day_type` the person or `home` and the day.
    pub occurrence: String,
    pub calendar: String,
    pub moment: Moment,
}

/// The mark of a moment a calendar trigger fired: written durably before
/// the run's first step, kept 48 hours, so that a moment fires once, and an
/// event that moves fires once at its new time.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct FiredMark {
    pub rule: String,
    pub trigger: String,
    pub occurrence: String,
    pub moment: Moment,
    /// The instant it was planned for, in ms.
    pub planned: i64,
}

/// Where the core keeps fired marks: a small table written at once.
pub trait Marks: Send {
    /// Writes a mark durably; an error leaves the run to go on, logged.
    fn write(&mut self, mark: &FiredMark) -> Result<(), String>;
}

/// The planned instant is the day type moment's day at midnight.
pub fn midnight(tz: &TimeZone, day: i64) -> i64 {
    tz.at_day_time(day, 0)
}

/// Day moments of a busy or free trigger from a person's stretches: the
/// starts (busy) or the ends (free) after `after`.
pub fn stretch_moments(stretches: &[(i64, i64)], busy: bool) -> impl Iterator<Item = i64> + '_ {
    stretches.iter().map(move |(s, e)| if busy { *s } else { *e })
}

/// One line of `events()`: "08:00 school run", or the title alone for an
/// all-day event; an item seen at `busy` reads "busy".
pub fn event_line(item: &CalItem, tz: &TimeZone) -> String {
    let title = match (&item.title, item.detail) {
        (Some(t), d) if d >= Detail::Titles => t.clone(),
        _ => "busy".to_owned(),
    };
    if item.all_day {
        return title;
    }
    let c = tz.civil(item.starts);
    format!("{:02}:{:02} {title}", c.hour, c.minute)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn item(starts: i64, ends: i64) -> CalItem {
        CalItem {
            calendar: "d_family".into(),
            event: "e1".into(),
            occurrence: "e1".into(),
            starts,
            ends,
            busy: true,
            people: vec!["u_amy".into()],
            detail: Detail::Full,
            ..CalItem::default()
        }
    }

    #[test]
    fn day_types_in_their_order() {
        assert_eq!(
            day_type_of(&[DayType::Weekend, DayType::PublicHoliday]),
            DayType::PublicHoliday
        );
        assert_eq!(day_type_of(&[]), DayType::Workday);
        // 2026-11-28 is a Saturday.
        let sat = homesm_base::time::days_from_civil(2026, 11, 28);
        assert_eq!(plain_day_types(sat), vec![DayType::Weekend]);
        assert_eq!(plain_day_types(sat + 2), vec![DayType::Workday]);
    }

    #[test]
    fn stretches_merge_within_the_gap() {
        let a = item(0, 60 * MINUTE);
        let b = item(70 * MINUTE, 120 * MINUTE);
        let c = item(200 * MINUTE, 210 * MINUTE);
        let items = vec![c.clone(), a, b];
        assert_eq!(
            busy_stretches(&items, "u_amy", 0),
            vec![
                (0, 60 * MINUTE),
                (70 * MINUTE, 120 * MINUTE),
                (200 * MINUTE, 210 * MINUTE)
            ]
        );
        assert_eq!(
            busy_stretches(&items, "u_amy", 15 * MINUTE),
            vec![(0, 120 * MINUTE), (200 * MINUTE, 210 * MINUTE)]
        );
        assert!(busy_stretches(&items, "u_ben", 0).is_empty());
    }

    #[test]
    fn fields_by_level() {
        assert!(visible_field("starts", Detail::Busy));
        assert!(!visible_field("title", Detail::Busy));
        assert!(visible_field("place", Detail::Titles));
        assert!(!visible_field("people", Detail::Titles));
        assert!(visible_field("notes", Detail::Full));
    }
}
