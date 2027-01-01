//! The assistants' calendar tools (docs/contracts/mcp.md): `read_calendar`,
//! the time items of the connection's person at their level on the AI
//! surface (a personal calendar only when its owner turned AI on), and
//! `add_event`, the calendar's own command through the core's one command
//! path, at most 20 an hour from one connection.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use homesm_base::time::{HOUR, format_rfc3339, now_ms, parse_duration, parse_rfc3339};
use homesm_rules::Reader;
use homesm_rules::calendar::{CalItem, Detail, Status};
use serde::Deserialize;
use serde_json::{Value as Json, json};

use super::Caller;
use super::tools::{local, parse, result};
use crate::api::ApiError;
use crate::automation::calendar as cal;
use crate::calendar::Surface;
use crate::commands;
use crate::core::{Core, lock};

/// The longest range `read_calendar` reads: 92 days.
pub const MAX_RANGE_MS: i64 = 92 * 86_400_000;
/// Items one answer gives at most.
pub const MAX_ITEMS: usize = 200;
/// Calendars and people one call names at most.
pub const MAX_CALENDARS: usize = 60;
pub const MAX_PEOPLE: usize = 20;
/// Events one connection adds in an hour.
pub const ADDS_PER_HOUR: usize = 20;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    from: String,
    to: String,
    #[serde(default)]
    calendars: Vec<String>,
    #[serde(default)]
    people: Vec<String>,
}

/// One item as the API's `TimeItem`, at the level it was seen at: no title
/// or place at `busy`; no people or tags below `full`.
pub(crate) fn time_item_json(i: &CalItem) -> Json {
    let detail = match i.detail {
        Detail::Busy => "busy",
        Detail::Titles => "titles",
        Detail::Full => "full",
    };
    let mut v = json!({
        "kind": i.kind.as_str(),
        "calendar": i.calendar,
        "event": i.event,
        "occurrence": i.occurrence,
        "starts": format_rfc3339(i.starts),
        "ends": format_rfc3339(i.ends),
        "all_day": i.all_day,
        "status": i.status.as_str(),
        "busy": i.busy,
        "detail": detail,
    });
    if i.detail >= Detail::Titles {
        if let Some(t) = &i.title {
            v["title"] = json!(t);
        }
        if let Some(p) = &i.place {
            v["place"] = json!(p);
        }
    }
    if i.detail >= Detail::Full {
        v["people"] = json!(i.people);
        v["tags"] = json!(i.tags);
    }
    v
}

/// The text of an answer: each item's calendar and time in the home's
/// time zone, and its title where the person sees one.
pub(crate) fn items_text(
    items: &[CalItem],
    names: &BTreeMap<String, String>,
    when: &dyn Fn(i64) -> String,
    more: bool,
) -> String {
    if items.is_empty() {
        return "Nothing in these calendars then.".into();
    }
    let mut lines: Vec<String> = items
        .iter()
        .map(|i| {
            let what = match (&i.title, i.detail) {
                (Some(t), d) if d >= Detail::Titles => t.clone(),
                _ => "busy".into(),
            };
            let name = names
                .get(&i.calendar)
                .cloned()
                .unwrap_or_else(|| i.calendar.clone());
            let cancelled = if i.status == Status::Cancelled {
                " (cancelled)"
            } else {
                ""
            };
            format!(
                "{} to {}: {what}{cancelled}, in {name}",
                when(i.starts),
                when(i.ends)
            )
        })
        .collect();
    if more {
        lines.push("More in this range: read a shorter one for the rest.".into());
    }
    lines.join("\n")
}

/// `read_calendar`.
pub(super) fn read_calendar(core: &Arc<Core>, c: &Caller, args: &Json) -> Result<Json, ApiError> {
    let a: ReadArgs = parse(args)?;
    let from = parse_rfc3339(&a.from).ok_or_else(|| ApiError::invalid("/from", "an RFC 3339 instant"))?;
    let to = parse_rfc3339(&a.to).ok_or_else(|| ApiError::invalid("/to", "an RFC 3339 instant"))?;
    if to <= from || to - from > MAX_RANGE_MS {
        return Err(ApiError::invalid(
            "/to",
            "after from, and at most 92 days after it",
        ));
    }
    if a.calendars.len() > MAX_CALENDARS {
        return Err(ApiError::invalid("/calendars", "at most 60 calendars"));
    }
    if a.people.len() > MAX_PEOPLE {
        return Err(ApiError::invalid("/people", "at most 20 people"));
    }
    let reader = Reader::person(c.person.clone());
    let m = lock(&core.model);
    let mut items = cal::items_as(core, &m, &c.home, &reader, Surface::Ai, &a.calendars, from, to);
    if !a.people.is_empty() {
        items.retain(|i| i.detail >= Detail::Full && a.people.iter().any(|p| i.is_for(p)));
    }
    let more = items.len() > MAX_ITEMS;
    items.truncate(MAX_ITEMS);
    let names: BTreeMap<String, String> = cal::list_as(core, &m, &c.home, &reader)
        .into_iter()
        .map(|i| (i.id, i.name))
        .collect();
    let home = c.home.clone();
    let text = items_text(&items, &names, &|t| local(&m, &home, t), more);
    let list: Vec<Json> = items.iter().map(time_item_json).collect();
    let mut data = json!({ "items": list, "more": more });
    // A visitor's assistant learns no calendar's people.
    crate::calendars::kids::ShownIds::of(&m, &c.principal(), false).apply(&mut data);
    Ok(result(text, data))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddArgs {
    calendar: String,
    title: String,
    starts: String,
    ends: Option<String>,
    duration: Option<String>,
    all_day: Option<bool>,
    #[serde(default)]
    people: Vec<String>,
    place: Option<String>,
    notes: Option<String>,
}

/// The events each connection added in the last hour.
static ADDED: Mutex<Option<HashMap<String, VecDeque<i64>>>> = Mutex::new(None);

/// Counts one more event for a connection, refusing past 20 an hour.
fn count_add(conn: &str, now: i64) -> Result<(), ApiError> {
    let mut g = lock(&ADDED);
    let all = g.get_or_insert_with(HashMap::new);
    let q = all.entry(conn.to_owned()).or_default();
    while q.front().is_some_and(|t| *t <= now - HOUR) {
        q.pop_front();
    }
    if q.len() >= ADDS_PER_HOUR {
        return Err(ApiError::new(
            axum::http::StatusCode::TOO_MANY_REQUESTS,
            "limit_reached",
            "this connection added 20 events in the last hour, the most it may",
        ));
    }
    q.push_back(now);
    // Connections gone quiet for an hour are forgotten.
    all.retain(|_, q| q.back().is_some_and(|t| *t > now - HOUR));
    Ok(())
}

/// `add_event`: through the one command path, with the person's rights.
pub(super) async fn add_event(core: &Arc<Core>, c: &Caller, args: &Json) -> Result<Json, ApiError> {
    let a: AddArgs = parse(args)?;
    let starts =
        parse_rfc3339(&a.starts).ok_or_else(|| ApiError::invalid("/starts", "an RFC 3339 instant"))?;
    if a.title.is_empty() || a.title.chars().count() > 100 {
        return Err(ApiError::invalid("/title", "1 to 100 characters"));
    }
    if a.people.len() > 10 {
        return Err(ApiError::invalid("/people", "at most 10 people"));
    }
    if let Some(d) = &a.duration
        && parse_duration(d).is_none_or(|ms| ms <= 0 || ms > 30 * 86_400_000)
    {
        return Err(ApiError::invalid(
            "/duration",
            "a duration such as PT1H30M, at most P30D",
        ));
    }
    let reader = Reader::person(c.person.clone());
    let name = {
        let m = lock(&core.model);
        let info = cal::info_as(core, &m, &c.home, &reader, &a.calendar)
            .filter(|i| i.level.is_some() && !i.layer)
            .ok_or_else(|| ApiError::not_found("calendar"))?;
        if !info.writable || !info.features.iter().any(|f| f == "write") {
            return Err(ApiError::forbidden("you may not add events to this calendar"));
        }
        if info.synced && !info.account_writes {
            return Err(ApiError::new(
                axum::http::StatusCode::CONFLICT,
                "account_write_needed",
                format!(
                    "{}'s account has not allowed saving; the person allows it in HomeSM",
                    info.name
                ),
            ));
        }
        info.name
    };
    count_add(&c.conn, now_ms())?;
    let mut data: serde_json::Map<String, Json> = serde_json::Map::new();
    data.insert("title".into(), json!(a.title));
    data.insert("starts".into(), json!(format_rfc3339(starts)));
    match (&a.ends, &a.duration) {
        (Some(e), _) => {
            let e = parse_rfc3339(e).ok_or_else(|| ApiError::invalid("/ends", "an RFC 3339 instant"))?;
            data.insert("ends".into(), json!(format_rfc3339(e)));
        }
        (None, Some(d)) => {
            data.insert("duration".into(), json!(d));
        }
        (None, None) => {
            data.insert("duration".into(), json!("PT1H"));
        }
    }
    if let Some(b) = a.all_day {
        data.insert("all_day".into(), json!(b));
    }
    if !a.people.is_empty() {
        data.insert("people".into(), json!(a.people.join(",")));
    }
    if let Some(p) = &a.place {
        data.insert("place".into(), json!(p));
    }
    if let Some(n) = &a.notes {
        data.insert("notes".into(), json!(n));
    }
    // A new event the person adds gets their default reminder, as in the tab.
    let all_day = a.all_day.unwrap_or(false);
    if let Some(m) = crate::calendar_rules::default_reminder(core, &c.home, &c.person, all_day).await {
        data.insert("reminders".into(), json!(m.to_string()));
    }
    let op = commands::command(
        core,
        &c.who(),
        &a.calendar,
        "main",
        cal::CALENDAR,
        "add_event",
        &data,
        commands::DEFAULT_TIMEOUT_MS,
        c.cause(),
        None,
    )
    .await?;
    let state = op["state"].as_str().unwrap_or("running").to_owned();
    let text = match state.as_str() {
        "failed" => format!("Failed: {} was not added to {name}.", a.title),
        "stored" => format!("Stored: {} will be saved in {name}'s account.", a.title),
        _ => format!("Added {} to {name}.", a.title),
    };
    let mut r = result(text, json!({ "operation": op, "calendar": a.calendar }));
    if state == "failed" {
        r["isError"] = json!(true);
    }
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(detail: Detail) -> CalItem {
        CalItem {
            calendar: "d_amy".into(),
            event: "e".into(),
            occurrence: "e".into(),
            starts: 0,
            ends: 3_600_000,
            title: Some("Canary therapy 7f3a".into()),
            place: Some("Clinic".into()),
            people: vec!["u_amy".into()],
            busy: true,
            detail,
            ..CalItem::default()
        }
    }

    /// canary_mcp: what read_calendar answers of an item the person sees at
    /// busy holds no title, place or people, in its text or its structure.
    #[test]
    fn canary_mcp_read_calendar_at_busy() {
        // The level function cut the item to busy; the answer keeps the cut.
        let mut i = item(Detail::Busy);
        i.title = None;
        i.place = None;
        i.people.clear();
        let names = BTreeMap::from([("d_amy".to_owned(), "Amy".to_owned())]);
        let text = items_text(std::slice::from_ref(&i), &names, &|t| t.to_string(), false);
        let json = time_item_json(&i).to_string();
        for out in [&text, &json] {
            assert!(
                !out.contains("Canary") && !out.contains("Clinic") && !out.contains("u_amy"),
                "{out}"
            );
        }
        assert!(text.contains("busy, in Amy"), "{text}");
        // Even an item that kept its text by mistake is written at its level.
        let leaky = item(Detail::Busy);
        let json = time_item_json(&leaky).to_string();
        assert!(!json.contains("Canary") && !json.contains("Clinic"), "{json}");
        let text = items_text(std::slice::from_ref(&leaky), &names, &|t| t.to_string(), false);
        assert!(!text.contains("Canary"), "{text}");
        // At full, the person reads it all.
        let full = item(Detail::Full);
        assert!(time_item_json(&full).to_string().contains("Canary"));
    }

    #[test]
    fn twenty_events_an_hour_a_connection() {
        let now = 1_800_000_000_000;
        for _ in 0..ADDS_PER_HOUR {
            count_add("conn_a", now).unwrap();
        }
        assert_eq!(count_add("conn_a", now + 1).unwrap_err().code, "limit_reached");
        count_add("conn_b", now).unwrap();
        count_add("conn_a", now + HOUR + 1).unwrap();
    }
}
