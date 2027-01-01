//! What the core does itself from calendars, beside the rules: the chat
//! word `/today`, event reminders (rules.md, "Event reminders"), the
//! schedule helper that follows a calendar, and the home's Holiday
//! suggested or set from a calendar (api.md, "The holiday from a
//! calendar"). Each reads the calendars through the level function, on
//! its surface.

use std::sync::Arc;

use homesm_base::time::now_ms;
use homesm_rules::Reader;
use homesm_rules::calendar::{self as rcal, CalItem, Detail, Status};
use homesm_words::{key, text};

use crate::automation::calendar as cal;
use crate::calendar::{Item, Surface};
use crate::core::{Core, lock};

#[cfg(test)]
mod core_tests;
mod holiday;
mod words;

pub use holiday::{
    HolidayQuestions, MAX_HOLIDAY_DAYS, MAX_QUESTIONS, SUGGEST_AHEAD_DAYS, answer, holiday_event,
    holiday_event_json,
};

/// The chat word for today's events, beside the lists' `/buy` and `/list`.
pub const TODAY: &str = "today";
/// Events `/today` names at most.
pub const TODAY_ITEMS: usize = 20;

/// The text of `/today`: "Today: 08:00 school run, 15:30 dentist", each
/// event at the level the chat may see it ("busy" where it sees no title),
/// the whole-day ones first.
pub(crate) fn today_text(lang: &str, items: &[CalItem], tz: &homesm_base::tz::TimeZone) -> String {
    let mut items: Vec<&CalItem> = items.iter().filter(|i| i.status != Status::Cancelled).collect();
    if items.is_empty() {
        return text(lang, key!("calendar.today_none")).to_owned();
    }
    items.sort_by_key(|i| (!i.all_day, i.starts));
    let lines: Vec<String> = items
        .iter()
        .take(TODAY_ITEMS)
        .map(|i| {
            let title = match (&i.title, i.detail) {
                (Some(t), d) if d >= Detail::Titles => t.as_str(),
                _ => text(lang, key!("calendar.busy")),
            };
            if i.all_day {
                return title.to_owned();
            }
            let c = tz.civil(i.starts);
            format!("{} {title}", homesm_words::clock(lang, c.hour, c.minute))
        })
        .collect();
    text(lang, key!("calendar.today")).replace("{events}", &lines.join(", "))
}

/// [`today_text`], for the canary's chat paths.
#[cfg(test)]
pub(crate) fn today_text_for_tests(lang: &str, items: &[CalItem], tz: &homesm_base::tz::TimeZone) -> String {
    today_text(lang, items, tz)
}

/// Answers `/today` in a chat: today's events from now to the end of the
/// day, for the chat's one person at their level, or for a chat of several
/// people as a group chat sees them (nothing of a personal calendar).
/// Gives the person it is said for, when the chat is one person's.
pub async fn today_chat(core: &Arc<Core>, device: &str) -> (Option<String>, String) {
    let home = core.home_of_device(device);
    let people = crate::lists::out::chat_people(core, device, &home);
    let one = match people.as_slice() {
        [(id, _)] => Some(id.clone()),
        _ => None,
    };
    let lang = {
        let m = lock(&core.model);
        one.as_deref()
            .map_or_else(|| m.home_language(), |p| m.locale_of(p))
    };
    let now = now_ms();
    let m = lock(&core.model);
    let tz = m.tz_of(&home).clone();
    let end = tz.at_day_time(tz.local_day(now) + 1, 0);
    let items = match &one {
        Some(p) => cal::items_as(
            core,
            &m,
            &home,
            &Reader::person(p.clone()),
            Surface::App,
            &[],
            now,
            end,
        ),
        None if people.is_empty() => Vec::new(),
        None => cal::items_as(
            core,
            &m,
            &home,
            &Reader::default(),
            Surface::GroupChat,
            &[],
            now,
            end,
        ),
    };
    (one, today_text(&lang, &items, &tz))
}

/// The calendars of a home changed in the index: the schedules that follow
/// them, its people's wake-up alarms and the reminders are worked out
/// again, and the event the home's holiday follows is read again.
pub fn changed(core: &Arc<Core>, home: &str) {
    crate::helpers::calendar_schedules_changed(core, home);
    crate::helpers::alarm::homes_changed(core, &[home.to_owned()]);
    plan_reminders(core, home);
    holiday::refresh(core, home);
}

/// At start: the questions about the home's holiday kept in `home.db`.
pub async fn start(core: &Arc<Core>) {
    holiday::start(core).await;
}

// ------------------------------------------------------------------ a schedule from a calendar

/// Calendars, tags and words of one schedule helper, at most.
pub const SCHEDULE_CALENDARS: usize = 20;
pub const SCHEDULE_TAGS: usize = 10;
pub const SCHEDULE_WORDS: usize = 10;

/// A schedule's numbers in place of on and off: `on` while a matching event
/// runs, or the number of its first tag in `tags`; `off` while none does.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleValues {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    pub on: f64,
    pub off: f64,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub tags: std::collections::BTreeMap<String, f64>,
}

/// The check of a `calendar_schedule` helper's settings: where and why not.
pub fn check_schedule(core: &Core, home: &str, s: &crate::helpers::Settings) -> Result<(), (String, String)> {
    let cals = s.calendars.clone().unwrap_or_default();
    if cals.is_empty() || cals.len() > SCHEDULE_CALENDARS {
        return Err(("/calendars".into(), "1 to 20 calendars".into()));
    }
    let m = lock(&core.model);
    for (i, c) in cals.iter().enumerate() {
        let ok = m.device_home(c) == Some(home)
            && m.devices.get(c).is_some_and(|d| {
                d.info
                    .parts
                    .iter()
                    .any(|p| p.capabilities.iter().any(|x| x.capability == cal::CALENDAR))
            });
        if !ok {
            return Err((format!("/calendars/{i}"), format!("there is no calendar {c}")));
        }
    }
    let tags = s.tags.clone().unwrap_or_default();
    if tags.len() > SCHEDULE_TAGS || tags.iter().any(|t| !(1..=32).contains(&t.chars().count())) {
        return Err(("/tags".into(), "at most 10 tags of 1 to 32 characters".into()));
    }
    let words = s.words.clone().unwrap_or_default();
    if words.len() > SCHEDULE_WORDS || words.iter().any(|w| !(1..=50).contains(&w.chars().count())) {
        return Err(("/words".into(), "at most 10 words of 1 to 50 characters".into()));
    }
    if let Some(v) = &s.values
        && (v.tags.len() > SCHEDULE_TAGS || !v.on.is_finite() || !v.off.is_finite())
    {
        return Err((
            "/values".into(),
            "numbers for on and off, and at most 10 tags".into(),
        ));
    }
    Ok(())
}

/// What a schedule from a calendar holds at `now`, and the next instant it
/// may change: an event that matches runs (it began and has not ended),
/// whatever happened while the core was stopped; a tag needs the event at
/// `full`, a word its title at `titles`.
pub(crate) fn schedule_value(
    items: &[CalItem],
    tags: &[String],
    words: &[String],
    values: Option<&ScheduleValues>,
    now: i64,
) -> (homesm_base::Data, Option<i64>) {
    let matches = |i: &CalItem| {
        let tag_ok = tags.is_empty()
            || (i.detail >= Detail::Full
                && i.tags
                    .iter()
                    .any(|t| tags.iter().any(|w| w.eq_ignore_ascii_case(t))));
        let word_ok = words.is_empty()
            || (i.detail >= Detail::Titles
                && i.title.as_deref().is_some_and(|t| {
                    let t = t.to_lowercase();
                    words.iter().any(|w| t.contains(&w.to_lowercase()))
                }));
        i.status != Status::Cancelled && tag_ok && word_ok
    };
    let mut running: Vec<&CalItem> = items
        .iter()
        .filter(|i| matches(i) && i.starts <= now && now < i.ends)
        .collect();
    running.sort_by_key(|i| i.starts);
    let next = items
        .iter()
        .filter(|i| matches(i))
        .flat_map(|i| [i.starts, i.ends])
        .filter(|t| *t > now)
        .min();
    let value = match (values, running.first()) {
        (None, r) => homesm_base::Data::Bool(r.is_some()),
        (Some(v), None) => homesm_base::Data::Number(v.off),
        (Some(v), Some(i)) => {
            let by_tag = i.tags.iter().find_map(|t| {
                v.tags
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(t))
                    .map(|(_, n)| *n)
            });
            homesm_base::Data::Number(by_tag.unwrap_or(v.on))
        }
    };
    (value, next)
}

/// A schedule helper's value now, from its calendars as the index holds
/// them, read at the level of the person who saved it (as a rule nobody
/// saved reads them, when nobody did or they left the home).
pub fn schedule_now(
    core: &Core,
    id: &str,
    s: &crate::helpers::Settings,
    now: i64,
) -> (homesm_base::Data, Option<i64>) {
    let m = lock(&core.model);
    let home = m.device_home(id).unwrap_or(crate::model::FIRST_HOME).to_owned();
    let reader = match s.saved_by.as_deref() {
        Some(p) if crate::presence::info(&m, &home, p).is_some() => Reader::person(p.to_owned()),
        _ => Reader::default(),
    };
    let items = cal::items_as(
        core,
        &m,
        &home,
        &reader,
        Surface::Rule,
        s.calendars.as_deref().unwrap_or(&[]),
        now - rcal::HORIZON_BACK_MS,
        now + rcal::HORIZON_AHEAD_MS,
    );
    schedule_value(
        &items,
        s.tags.as_deref().unwrap_or(&[]),
        s.words.as_deref().unwrap_or(&[]),
        s.values.as_ref(),
        now,
    )
}

// ------------------------------------------------------------------ event reminders

/// Reminders sent at once, at most, so that a fault cannot flood.
pub const REMINDERS_AT_ONCE: usize = 50;

/// The instants of an item's reminders, on the home's clock for an event of
/// whole days ([`rcal::reminder_at`]).
fn reminder_instants<'a>(
    i: &'a CalItem,
    tz: &'a homesm_base::tz::TimeZone,
) -> impl Iterator<Item = i64> + 'a {
    i.reminders
        .iter()
        .map(move |m| rcal::reminder_at(i.starts, i.all_day, *m, tz))
}

/// The reminders of items due after `after` up to `upto`: (item, when).
pub(crate) fn due_reminders(
    items: &[CalItem],
    after: i64,
    upto: i64,
    tz: &homesm_base::tz::TimeZone,
) -> Vec<(CalItem, i64)> {
    let mut out: Vec<(CalItem, i64)> = Vec::new();
    for i in items.iter().filter(|i| i.status != Status::Cancelled) {
        for at in reminder_instants(i, tz) {
            if at > after && at <= upto {
                out.push((i.clone(), at));
            }
        }
    }
    out.sort_by_key(|(_, at)| *at);
    out.truncate(REMINDERS_AT_ONCE);
    out
}

/// The next reminder after `after`.
pub(crate) fn next_reminder(items: &[CalItem], after: i64, tz: &homesm_base::tz::TimeZone) -> Option<i64> {
    items
        .iter()
        .filter(|i| i.status != Status::Cancelled)
        .flat_map(|i| reminder_instants(i, tz))
        .filter(|t| *t > after)
        .min()
}

/// A reminder's words for a person's tag; `time` as `HH:MM`.
pub(crate) fn reminder_text(lang: &str, title: &str, time: &str) -> String {
    let time = homesm_words::clock_text(lang, time);
    homesm_words::fill(
        text(lang, key!("calendar.reminder")),
        &[("title", title), ("time", &time)],
    )
}

/// Who an event's reminder goes to (rules.md, "Event reminders"): the
/// people it is for who see it at `titles` or above; with nobody named, the
/// calendar's owner, or for a home calendar whoever may change it.
fn reminder_people(m: &crate::model::Model, home: &str, item: &Item) -> Vec<(String, String, Vec<String>)> {
    let named: Vec<String> = if !item.people.is_empty() {
        item.people.clone()
    } else {
        match &item.sharing.owner {
            crate::calendar::Owner::Person(p) => vec![p.clone()],
            crate::calendar::Owner::Home => m
                .people
                .iter()
                .filter(|(id, p)| {
                    m.right_of(Some(id), &p.rights, &item.calendar) >= crate::model::Right::Control
                })
                .map(|(id, _)| id.clone())
                .collect(),
        }
    };
    named
        .into_iter()
        .filter_map(|p| {
            let v = cal::viewer(m, home, Some(&p));
            let seen = crate::calendar::seen(&v, Surface::App, item)?;
            let title = seen
                .title
                .clone()
                .filter(|_| seen.detail >= crate::calendar::Detail::Titles)?;
            // The lists it links that this person may see (seen cut the rest).
            Some((p, title, seen.marks.lists))
        })
        .collect()
}

/// Plans a home's next reminder: one timer per home, set again whenever its
/// calendars change. Nothing polls. A timer whose instant has come is never
/// stopped (it may be sending): it plans again itself once it has sent. The
/// home's reminders are dealt with up to an instant (`reminders_sent`), and
/// the next plan starts there, so a reminder whose instant passed while
/// another was being sent still goes. Takes the rules' lock alone.
pub fn plan_reminders(core: &Arc<Core>, home: &str) {
    let now = now_ms();
    let tz = core.home_time_zone(home);
    let items: Vec<CalItem> = cal::reminder_items(core, home, now, now + rcal::HORIZON_AHEAD_MS)
        .iter()
        .map(cal::rule_item)
        .collect();
    let mut a = lock(&core.auto);
    if let Some((at, h)) = a.reminders.get(home) {
        if *at <= now {
            return;
        }
        h.abort();
        // Nothing was due before its instant: every reminder up to now is
        // dealt with (one that a change just made and whose time has passed
        // is not sent late).
        a.reminders.remove(home);
        a.reminders_sent.insert(home.to_owned(), now);
    }
    let after = *a.reminders_sent.entry(home.to_owned()).or_insert(now);
    let Some(at) = next_reminder(&items, after, &tz) else {
        return;
    };
    let (core2, home2) = (core.clone(), home.to_owned());
    let Ok(rt) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let task = rt.spawn(async move {
        let wait = (at - now_ms()).max(0) as u64;
        tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
        send_reminders(&core2, &home2, after, at).await;
        {
            let mut a = lock(&core2.auto);
            if a.reminders.get(&home2).is_some_and(|(t, _)| *t == at) {
                a.reminders.remove(&home2);
            }
            let sent = a.reminders_sent.entry(home2.clone()).or_insert(at);
            *sent = (*sent).max(at);
        }
        plan_reminders(&core2, &home2);
    });
    a.reminders.insert(home.to_owned(), (at, task.abort_handle()));
}

/// A person's calendar view as last given (held, else from `home.db`);
/// `null` when they never saved one.
pub(crate) async fn view_of(core: &Core, home: &str, person: &str) -> serde_json::Value {
    let key = (home.to_owned(), person.to_owned());
    if let Some((doc, _)) = lock(&core.calendars).views.get(&key) {
        return doc.clone();
    }
    let (h, p) = key;
    let doc: Option<String> = core
        .db
        .call(move |dbs| {
            Ok(dbs
                .home
                .query_row(
                    "SELECT doc FROM calendar_view WHERE home = ?1 AND person = ?2",
                    rusqlite::params![h, p],
                    |r| r.get(0),
                )
                .ok())
        })
        .await
        .unwrap_or_default();
    doc.and_then(|d| serde_json::from_str(&d).ok())
        .unwrap_or(serde_json::Value::Null)
}

/// A person's default reminder for a new event, in minutes before it, when
/// they chose one: `settings.reminder` in their calendar view for a timed
/// event, `settings.all_day_reminder` for one of whole days.
pub async fn default_reminder(core: &Core, home: &str, person: &str, all_day: bool) -> Option<u64> {
    let key = if all_day { "all_day_reminder" } else { "reminder" };
    view_of(core, home, person).await["settings"][key]
        .as_u64()
        .filter(|m| *m > 0)
}

/// The people of a home who take their reminders from their phone's
/// calendar app (`reminders_from` `phone` in their calendar view): HomeSM
/// sends them none. Read from the views held, else from `home.db`.
async fn from_phone(core: &Core, home: &str, people: &[String]) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    let mut unread = Vec::new();
    {
        let c = lock(&core.calendars);
        for p in people {
            match c.views.get(&(home.to_owned(), p.clone())) {
                Some((doc, _)) => {
                    if doc["settings"]["reminders_from"] == "phone" {
                        out.insert(p.clone());
                    }
                }
                None => unread.push(p.clone()),
            }
        }
    }
    if unread.is_empty() {
        return out;
    }
    let h = home.to_owned();
    let docs: Vec<(String, String)> = core
        .db
        .call(move |dbs| {
            let mut st = dbs
                .home
                .prepare("SELECT person, doc FROM calendar_view WHERE home = ?1")
                .map_err(|e| e.to_string())?;
            let rows = st
                .query_map(rusqlite::params![h], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .map_err(|e| e.to_string())?;
            Ok(rows.flatten().collect())
        })
        .await
        .unwrap_or_default();
    for (p, doc) in docs {
        if unread.contains(&p)
            && serde_json::from_str::<serde_json::Value>(&doc)
                .is_ok_and(|v| v["settings"]["reminders_from"] == "phone")
        {
            out.insert(p);
        }
    }
    out
}

/// Sends the reminders due after `after` up to `upto`: to each recipient
/// who takes them from HomeSM, in their language, silent (importance low)
/// in quiet hours.
pub(crate) async fn send_reminders(core: &Arc<Core>, home: &str, after: i64, upto: i64) {
    let now = now_ms();
    let quiet = crate::quiet::silences(core, home, now);
    let mut due: Vec<(String, String, i64)> = Vec::new();
    let out: Vec<(String, String, String, Vec<String>)> = {
        let m = lock(&core.model);
        let tz = m.tz_of(home).clone();
        let whole = cal::reminder_items(
            core,
            home,
            after - rcal::HORIZON_BACK_MS,
            upto + rcal::HORIZON_AHEAD_MS,
        );
        let mut out = Vec::new();
        for i in &whole {
            let ri = cal::rule_item(i);
            let Some((_, at)) = due_reminders(std::slice::from_ref(&ri), after, upto, &tz)
                .into_iter()
                .next()
            else {
                continue;
            };
            due.push((i.calendar.clone(), i.occurrence.clone(), at));
            let c = tz.civil(i.starts);
            let time = format!("{:02}:{:02}", c.hour, c.minute);
            for (p, title, lists) in reminder_people(&m, home, i) {
                let lang = m.locale_of(&p);
                let text = reminder_text(&lang, &title, &time);
                out.push((p, lang, text, lists));
            }
        }
        out
    };
    // Pages that hold the item (a family board with its reminders on) show
    // it at their reader's level: the topic names it, with no text.
    for (calendar, occurrence, at) in due {
        core.bus.send(
            crate::events::Topic::Calendar {
                home: home.to_owned(),
                calendars: vec![calendar.clone()],
            },
            serde_json::json!({ "calendars": [calendar], "reminder": {
                "calendar": calendar, "occurrence": occurrence, "at": homesm_base::time::format_rfc3339(at) } }),
        );
    }
    let people: Vec<String> = out.iter().map(|(p, ..)| p.clone()).collect();
    let phone = from_phone(core, home, &people).await;
    let cause = homesm_base::Cause::system();
    for (p, lang, text, lists) in out.into_iter().filter(|(p, ..)| !phone.contains(p)) {
        // An event with linked lists says what is left on each and opens it.
        let (left, acts) = crate::calendars::kids::reminder_lists(core, &lang, &lists);
        let text = if left.is_empty() {
            text
        } else {
            format!("{text} · {left}")
        };
        crate::automation::notify_one(
            core,
            home,
            &p,
            None,
            &text,
            if quiet { "low" } else { "normal" },
            &acts,
            &cause,
            now,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(title: Option<&str>, detail: Detail, starts: i64, all_day: bool) -> CalItem {
        CalItem {
            calendar: "d_family".into(),
            event: "e".into(),
            occurrence: "e".into(),
            starts,
            ends: starts + 3_600_000,
            all_day,
            title: title.map(str::to_owned),
            busy: true,
            detail,
            ..CalItem::default()
        }
    }

    fn trip(people: &[&str], starts: i64, ends: i64) -> Item {
        let sharing = cal::sharing_of(&crate::model::Model::default(), "d_family");
        Item {
            kind: crate::calendar::ItemKind::Event,
            calendar: "d_family".into(),
            event: "italy".into(),
            occurrence: "italy".into(),
            uid: None,
            starts,
            ends,
            all_day: true,
            zone: None,
            title: Some("Italy".into()),
            place: None,
            place_zone: None,
            place_point: None,
            end_zone: None,
            people: people.iter().map(|p| (*p).to_owned()).collect(),
            tags: Vec::new(),
            status: None,
            busy: true,
            private: false,
            reminders: Vec::new(),
            marks: Default::default(),
            created_by: None,
            colour: None,
            origin: None,
            meeting: false,
            declined: false,
            repeats: false,
            changed: false,
            also_in: Vec::new(),
            synced: false,
            detail: crate::calendar::Detail::Full,
            sharing,
        }
    }

    #[test]
    fn an_event_counts_for_the_holiday_when_it_covers_everyone_a_night() {
        let tz = homesm_base::tz::TimeZone::named("Europe/London").unwrap();
        let day = |d: u32| tz.at_day_time(homesm_base::time::days_from_civil(2026, 8, d), 0);
        let everyone = ["u_amy".to_owned(), "u_ben".to_owned()];
        // 3 to 10 August, both: it counts, from the 3rd to the 10th.
        let italy = trip(&["u_amy", "u_ben"], day(3), day(11));
        assert!(holiday::counts_for_holiday(&italy, &everyone, &tz));
        let (a, b, _) = holiday::holiday_days(&italy, &tz).unwrap();
        assert_eq!(b - a, 7);
        // One of them only, one day only, or cancelled: it does not.
        assert!(!holiday::counts_for_holiday(
            &trip(&["u_amy"], day(3), day(11)),
            &everyone,
            &tz
        ));
        assert!(!holiday::counts_for_holiday(
            &trip(&["u_amy", "u_ben"], day(3), day(4)),
            &everyone,
            &tz
        ));
        let mut off = italy.clone();
        off.status = Some("cancelled".into());
        assert!(!holiday::counts_for_holiday(&off, &everyone, &tz));
        // A trip of more than 90 days is cut to 90.
        let long = trip(&["u_amy", "u_ben"], day(1), day(1) + 120 * 86_400_000);
        let (a, b, cut) = holiday::holiday_days(&long, &tz).unwrap();
        assert!(cut);
        assert_eq!(b - a + 1, MAX_HOLIDAY_DAYS);
    }

    fn timed(title: &str, starts: i64, ends: i64, tags: &[&str], detail: Detail) -> CalItem {
        CalItem {
            calendar: "d_office".into(),
            event: title.into(),
            occurrence: title.into(),
            starts,
            ends,
            title: Some(title.into()),
            tags: tags.iter().map(|t| (*t).to_owned()).collect(),
            busy: true,
            detail,
            ..CalItem::default()
        }
    }

    #[test]
    fn a_schedule_from_a_calendar_after_a_long_outage() {
        let h = 3_600_000;
        // An event tagged office from 08:00 to 17:00; the core comes back at
        // 10:00, after being down since 06:00: the schedule holds at once.
        let items = vec![
            timed("Office day", 8 * h, 17 * h, &["office"], Detail::Full),
            timed("Gym", 18 * h, 19 * h, &["sport"], Detail::Full),
        ];
        let values = ScheduleValues {
            unit: Some("celsius".into()),
            on: 21.0,
            off: 18.0,
            tags: std::collections::BTreeMap::from([("office".to_owned(), 22.0)]),
        };
        let office = ["office".to_owned()];
        let (v, next) = schedule_value(&items, &office, &[], Some(&values), 10 * h);
        assert_eq!(v, homesm_base::Data::Number(22.0));
        assert_eq!(next, Some(17 * h));
        let (v, _) = schedule_value(&items, &office, &[], Some(&values), 17 * h);
        assert_eq!(v, homesm_base::Data::Number(18.0));
        // On and off, by words; a tag needs the event in full.
        let (v, _) = schedule_value(&items, &[], &["gym".to_owned()], None, 18 * h + 1);
        assert_eq!(v, homesm_base::Data::Bool(true));
        let busy = vec![timed("Office day", 8 * h, 17 * h, &[], Detail::Busy)];
        let (v, _) = schedule_value(&busy, &office, &[], None, 10 * h);
        assert_eq!(v, homesm_base::Data::Bool(false));
    }

    #[test]
    fn reminders_are_due_at_their_minutes() {
        let mut i = timed("Piano", 10 * 3_600_000, 11 * 3_600_000, &[], Detail::Full);
        i.reminders = vec![10, 60];
        let items = vec![i];
        let tz = homesm_base::tz::TimeZone::named("UTC").unwrap();
        assert_eq!(next_reminder(&items, 0, &tz), Some(9 * 3_600_000));
        let due = due_reminders(&items, 9 * 3_600_000, 10 * 3_600_000, &tz);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].1, 10 * 3_600_000 - 600_000);
        assert_eq!(reminder_text("de", "Klavier", "10:00"), "Klavier um 10:00");
        assert_eq!(reminder_text("en", "Piano", "10:00"), "Piano at 10:00");
    }

    /// An all-day event's reminder is a time of a day before it on the
    /// home's clock: "2 days before at 19:00" (1,740 minutes) stays at
    /// 19:00 across the summer-time change, both ways.
    #[test]
    fn an_all_day_reminder_keeps_its_time_of_day_across_summer_time() {
        let tz = homesm_base::tz::TimeZone::named("Europe/London").unwrap();
        let at = |y: i64, m: u32, d: u32| homesm_base::time::days_from_civil(y, m, d);
        let civil = |t: i64| {
            let c = tz.civil(t);
            (c.year, c.month, c.day, c.hour, c.minute)
        };
        // Monday 30 March 2026; the clocks go forward on Sunday the 29th.
        let mut spring = item(
            Some("Trip"),
            Detail::Full,
            tz.at_day_time(at(2026, 3, 30), 0),
            true,
        );
        spring.ends = tz.at_day_time(at(2026, 3, 31), 0);
        spring.reminders = vec![1740, 360, 1440, 0];
        let due = due_reminders(&[spring.clone()], 0, i64::MAX, &tz);
        let times: Vec<_> = due.iter().map(|(_, t)| civil(*t)).collect();
        assert_eq!(
            times,
            vec![
                (2026, 3, 28, 19, 0),
                (2026, 3, 29, 0, 0),
                (2026, 3, 29, 18, 0),
                (2026, 3, 30, 0, 0)
            ]
        );
        // A stretch of 29 hours back from the start would have said 18:00.
        let start = spring.starts;
        assert_eq!(civil(start - 1740 * 60_000), (2026, 3, 28, 18, 0));
        assert_eq!(
            next_reminder(&[spring], 0, &tz),
            Some(tz.at_day_time(at(2026, 3, 28), 19 * 3600))
        );
        // Monday 26 October 2026; the clocks go back on Sunday the 25th.
        let mut autumn = item(
            Some("Trip"),
            Detail::Full,
            tz.at_day_time(at(2026, 10, 26), 0),
            true,
        );
        autumn.reminders = vec![1740];
        let due = due_reminders(&[autumn], 0, i64::MAX, &tz);
        assert_eq!(civil(due[0].1), (2026, 10, 24, 19, 0));
        // A timed event keeps its stretch of time.
        let mut timed = item(
            Some("Piano"),
            Detail::Full,
            tz.at_day_time(at(2026, 3, 30), 8 * 3600),
            false,
        );
        timed.reminders = vec![1740];
        let due = due_reminders(&[timed], 0, i64::MAX, &tz);
        assert_eq!(civil(due[0].1), (2026, 3, 29, 3, 0));
    }

    #[test]
    fn canary_chat_today_at_its_level() {
        let tz = homesm_base::tz::TimeZone::named("Europe/London").unwrap();
        let at = |h: u32| tz.at_day_time(20_600, h * 3600);
        let items = vec![
            item(Some("Dentist"), Detail::Full, at(15) + 1_800_000, false),
            item(Some("School run"), Detail::Titles, at(8), false),
            item(Some("Bins"), Detail::Full, at(0), true),
            // canary_chat: an item the chat sees at busy has no title.
            item(None, Detail::Busy, at(12), false),
        ];
        assert_eq!(
            today_text("en", &items, &tz),
            "Today: Bins, 08:00 School run, 12:00 busy, 15:30 Dentist"
        );
        assert_eq!(today_text("de", &[], &tz), "Heute steht nichts in den Kalendern.");
        assert!(today_text("it", &items[..1], &tz).starts_with("Oggi: "));
        assert!(today_text("pl", &items[..1], &tz).starts_with("Dzisiaj: "));
    }
}
