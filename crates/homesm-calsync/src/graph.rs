//! Microsoft calendars of personal accounts through Microsoft Graph (v1.0).
//!
//! - **Signing in.** The device flow at tenant `common` with a public
//!   client (no secret): a code entered at Microsoft. Linking asks
//!   [`SCOPES_READ`]; the first save asks once more, for [`SCOPES_WRITE`].
//!   Refresh tokens rotate: each new one is written at once.
//! - **Reading.** `calendarView/delta` per calendar, its window fixed in the
//!   token and made again monthly; a calendar on which v1.0 refuses delta
//!   (one that is not the default) is read with `calendarView` and its
//!   ETags compared.
//! - **Writing.** Create (with a `transactionId` from the write's op, so a
//!   retry never adds twice), change and delete; a repeat Graph cannot
//!   say stays read-only. Never attendees: Graph would send invitations.
//! - **Work and school accounts.** Their two common refusals each have
//!   their own words ([`refusal`]).

use homesm_base::time::{DAY, format_rfc3339, parse_rfc3339};
use homesm_base::tz::TimeZone;
use homesm_modkit::https::{Method, Request, encode_component};
use homesm_oauth::oauth::{App, SecretIn};
use serde_json::{Value, json};

use crate::fields::{Change, Fields, Occ, When, day_of, start_key};

pub const SCOPES_READ: &[&str] = &["Calendars.Read", "offline_access", "User.Read"];
pub const SCOPES_WRITE: &[&str] = &["Calendars.ReadWrite", "offline_access", "User.Read"];
pub const BODY_LIMIT: usize = 2 * 1024 * 1024;
/// Events in one page (`Prefer: odata.maxpagesize`), and pages of a read.
const PAGE: usize = 100;
pub const MAX_PAGES: usize = 50;
/// A delta token's window is made again after this long.
pub const WINDOW_RENEW_MS: i64 = 30 * DAY;
/// The single-value extended property of a copy: the HomeSM event it is.
pub const PROP_EVENT: &str = "String {66f5a359-4659-4830-9070-00047ec6ac6e} Name homesm_event";

#[derive(Debug, Clone)]
pub struct Urls {
    pub login: String,
    pub graph: String,
}

impl Default for Urls {
    fn default() -> Urls {
        Urls {
            login: "https://login.microsoftonline.com".into(),
            graph: "https://graph.microsoft.com/v1.0".into(),
        }
    }
}

/// The app for `client_id` (a public client) asking `scopes`.
pub fn app(urls: &Urls, client_id: &str, scopes: &[&str]) -> App {
    App {
        maker: "Microsoft",
        client_id: client_id.to_owned(),
        client_secret: None,
        secret_in: SecretIn::Body,
        authorize_url: String::new(),
        token_url: format!("{}/common/oauth2/v2.0/token", urls.login),
        device_url: Some(format!("{}/common/oauth2/v2.0/devicecode", urls.login)),
        redirect_uri: String::new(),
        scopes: scopes.iter().map(|s| (*s).to_owned()).collect(),
    }
}

/// Whether what Microsoft said the person allowed includes writing.
pub fn may_write(scope: Option<&str>) -> bool {
    scope.is_some_and(|s| {
        s.split_whitespace()
            .any(|x| x.eq_ignore_ascii_case("Calendars.ReadWrite") || x.ends_with("/Calendars.ReadWrite"))
    })
}

/// A refusal of a work or school account in its own words, when it is one
/// of the two common ones; both point to the calendar's published link.
pub fn refusal(text: &str) -> Option<&'static str> {
    let t = text.to_ascii_lowercase();
    if t.contains("aadsts53003")
        || t.contains("aadsts50105")
        || t.contains("conditional access")
        || t.contains("device code flow") && t.contains("block")
    {
        return Some(
            "Your organisation blocks this sign-in. Link the calendar by its published address instead: in Outlook, Settings › Calendar › Shared calendars › Publish a calendar, then Link a calendar › A link.",
        );
    }
    if t.contains("aadsts65001")
        || t.contains("aadsts90094")
        || t.contains("aadsts90095")
        || t.contains("admin approval")
        || t.contains("needs permission")
    {
        return Some(
            "Your organisation's administrator must allow HomeSM before it can read this calendar. Until then, link the calendar by its published address: in Outlook, Settings › Calendar › Shared calendars › Publish a calendar.",
        );
    }
    None
}

fn bearer(req: Request, access: &str) -> Request {
    req.header("Authorization", format!("Bearer {access}"))
}

pub fn me_request(urls: &Urls, access: &str) -> Request {
    bearer(
        Request::get(
            format!("{}/me?$select=id,userPrincipalName,mail", urls.graph),
            64 * 1024,
        ),
        access,
    )
}

/// The account's own addresses, from `/me`.
pub fn own_addresses(me: &Value) -> Vec<String> {
    ["mail", "userPrincipalName"]
        .iter()
        .filter_map(|k| me.get(*k).and_then(Value::as_str))
        .map(|a| format!("mailto:{}", a.to_ascii_lowercase()))
        .collect()
}

pub fn list_request(urls: &Urls, access: &str) -> Request {
    bearer(
        Request::get(
            format!(
                "{}/me/calendars?$select=id,name,canEdit,isDefaultCalendar,owner&$top=50",
                urls.graph
            ),
            BODY_LIMIT,
        ),
        access,
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub id: String,
    pub name: String,
    pub writable: bool,
    pub own: bool,
    pub default: bool,
}

pub fn read_list(v: &Value, own: &[String]) -> Vec<Listed> {
    let Some(items) = v.get("value").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .take(50)
        .filter_map(|c| {
            let owner = c
                .pointer("/owner/address")
                .and_then(Value::as_str)
                .map(|a| format!("mailto:{}", a.to_ascii_lowercase()));
            Some(Listed {
                id: c.get("id")?.as_str()?.to_owned(),
                name: c
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("Outlook calendar")
                    .chars()
                    .take(60)
                    .collect(),
                writable: c.get("canEdit").and_then(Value::as_bool).unwrap_or(false),
                own: owner.is_none_or(|o| own.contains(&o)),
                default: c
                    .get("isDefaultCalendar")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            })
        })
        .collect()
}

/// The first request of a delta read over the window, or the next one by
/// a link Graph gave (a page's `nextLink`, the `deltaLink`).
pub fn delta_request(
    urls: &Urls,
    access: &str,
    calendar: &str,
    link: Option<&str>,
    from: i64,
    to: i64,
) -> Request {
    let url = match link {
        Some(l) => l.to_owned(),
        None => format!(
            "{}/me/calendars/{}/calendarView/delta?startDateTime={}&endDateTime={}",
            urls.graph,
            encode_component(calendar),
            encode_component(&format_rfc3339(from)),
            encode_component(&format_rfc3339(to))
        ),
    };
    bearer(Request::get(url, BODY_LIMIT), access)
        .header(
            "Prefer",
            format!("odata.maxpagesize={PAGE}, outlook.timezone=\"UTC\""),
        )
        .private()
}

/// The calendar's view over the window, for a calendar delta is refused on.
pub fn view_request(
    urls: &Urls,
    access: &str,
    calendar: &str,
    link: Option<&str>,
    from: i64,
    to: i64,
) -> Request {
    let url = match link {
        Some(l) => l.to_owned(),
        None => format!(
            "{}/me/calendars/{}/calendarView?startDateTime={}&endDateTime={}&$top={PAGE}",
            urls.graph,
            encode_component(calendar),
            encode_component(&format_rfc3339(from)),
            encode_component(&format_rfc3339(to))
        ),
    };
    bearer(Request::get(url, BODY_LIMIT), access)
        .header("Prefer", "outlook.timezone=\"UTC\"")
        .private()
}

/// Whether Graph refused delta itself on this calendar (it is not the
/// default one, on v1.0).
pub fn delta_refused(status: u16, body: &Value) -> bool {
    let code = body
        .pointer("/error/code")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let msg = body
        .pointer("/error/message")
        .and_then(Value::as_str)
        .unwrap_or_default();
    matches!(status, 400 | 501)
        && (code.contains("NotSupported") || msg.to_ascii_lowercase().contains("not supported"))
}

/// The id of an event: an occurrence's or exception's is its series'.
pub fn event_key(item: &Value) -> Option<String> {
    item.get("seriesMasterId")
        .filter(|v| !v.is_null())
        .or_else(|| item.get("id"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn when(v: Option<&Value>, all_day: bool) -> Option<When> {
    let t = v?.get("dateTime")?.as_str()?;
    // Asked in UTC: `2026-11-24T07:30:00.0000000`, no zone written.
    let t = if t.ends_with('Z') || t.contains('+') {
        t.to_owned()
    } else {
        format!("{t}Z")
    };
    if all_day {
        return day_of(t.get(..10)?).map(When::Day);
    }
    parse_rfc3339(&t).map(When::At)
}

pub fn fields(item: &Value, own: &[String]) -> Fields {
    let all_day = item.get("isAllDay").and_then(Value::as_bool).unwrap_or(false);
    let text = |k: &str| {
        item.get(k)
            .and_then(Value::as_str)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    };
    let organiser_other = item.get("isOrganizer").and_then(Value::as_bool) == Some(false);
    let attendee_other = item.get("attendees").and_then(Value::as_array).is_some_and(|a| {
        a.iter().any(|x| {
            x.pointer("/emailAddress/address")
                .and_then(Value::as_str)
                .is_none_or(|e| !own.contains(&format!("mailto:{}", e.to_ascii_lowercase())))
        })
    });
    let mut reminders = Vec::new();
    if item.get("isReminderOn").and_then(Value::as_bool) == Some(true)
        && let Some(m) = item.get("reminderMinutesBeforeStart").and_then(Value::as_u64)
        && let Ok(m) = u32::try_from(m)
    {
        reminders.push(m);
    }
    Fields {
        title: text("subject"),
        starts: when(item.get("start"), all_day),
        ends: when(item.get("end"), all_day),
        zone: text("originalStartTimeZone"),
        place: item
            .pointer("/location/displayName")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty()),
        notes: text("bodyPreview"),
        repeat: None,
        except: Vec::new(),
        status: if item.get("isCancelled").and_then(Value::as_bool) == Some(true) {
            Some("cancelled".into())
        } else if item.get("showAs").and_then(Value::as_str) == Some("tentative") {
            Some("tentative".into())
        } else {
            None
        },
        busy: item.get("showAs").and_then(Value::as_str) != Some("free"),
        private: matches!(
            item.get("sensitivity").and_then(Value::as_str),
            Some("private" | "confidential")
        ),
        tags: item
            .get("categories")
            .and_then(Value::as_array)
            .map(|c| {
                c.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .take(10)
                    .collect()
            })
            .unwrap_or_default(),
        reminders,
        meeting: organiser_other || attendee_other,
        declined: item.pointer("/responseStatus/response").and_then(Value::as_str) == Some("declined"),
        addresses: item
            .get("attendees")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.pointer("/emailAddress/address").and_then(Value::as_str))
                    .map(crate::fields::address)
                    .take(crate::fields::MAX_ADDRESSES)
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// The occurrence of one item (Graph's view gives occurrences already).
pub fn occurrence(item: &Value, own: &[String], tz: &TimeZone, from: i64, to: i64) -> Option<Occ> {
    let f = fields(item, own);
    if f.status.as_deref() == Some("cancelled") {
        return None;
    }
    let (s, e) = (f.starts?.instant(tz), f.ends?.instant(tz));
    if e <= from || s >= to {
        return None;
    }
    let kind = item
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("singleInstance");
    let key = match kind {
        "occurrence" | "exception" => {
            let original = item
                .get("originalStart")
                .and_then(Value::as_str)
                .and_then(parse_rfc3339)
                .map(When::At)
                .or(f.starts)?;
            Some(start_key(if f.starts.is_some_and(When::is_day) {
                When::Day(tz.local_day(original.instant(tz)))
            } else {
                original
            }))
        }
        _ => None,
    };
    Some(Occ {
        key,
        starts: s,
        ends: e,
        all_day: f.starts.is_some_and(When::is_day),
        changed: kind == "exception",
        fields: f,
    })
}

/// The id of the series an item belongs to: an occurrence's or an
/// exception's master, or a master itself. None for a single event.
pub fn master_id(item: &Value) -> Option<String> {
    if is_master(item) {
        return item.get("id").and_then(Value::as_str).map(str::to_owned);
    }
    item.get("seriesMasterId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

pub fn is_master(item: &Value) -> bool {
    item.get("type").and_then(Value::as_str) == Some("seriesMaster")
}

/// The zone a master's recurrence counts its dates in: its
/// `recurrenceTimeZone` (a Windows or an IANA name), else `fallback`.
pub fn recurrence_zone(master: &Value, fallback: &TimeZone) -> TimeZone {
    let name = master
        .pointer("/recurrence/range/recurrenceTimeZone")
        .and_then(Value::as_str)
        .unwrap_or_default();
    TimeZone::named(name)
        .or_else(|| {
            WINDOWS
                .iter()
                .find(|(_, w)| *w == name)
                .and_then(|(i, _)| TimeZone::named(i))
        })
        .unwrap_or_else(|| fallback.clone())
}

fn date_of(v: Option<&Value>) -> Option<i64> {
    day_of(v?.as_str()?)
}

pub fn date_text(day: i64) -> String {
    let (y, m, d) = homesm_base::time::civil_from_days(day);
    format!("{y:04}-{m:02}-{d:02}")
}

/// A master's series as days in its recurrence's zone: its first day and
/// its last (none for a series without an end, or one ended by a count).
pub fn series_days(master: &Value) -> Option<(i64, Option<i64>)> {
    let range = master.pointer("/recurrence/range")?;
    let first = date_of(range.get("startDate"))?;
    let last = match range.get("type").and_then(Value::as_str) {
        Some("endDate") => date_of(range.get("endDate")),
        _ => None,
    };
    Some((first, last))
}

/// A master's recurrence ended on the day before `day`: its pattern, its
/// first day and zone kept.
pub fn ended_before(master: &Value, day: i64) -> Option<Value> {
    let rec = master.get("recurrence")?;
    let range = rec.get("range")?;
    let mut r =
        json!({"type": "endDate", "startDate": range.get("startDate")?, "endDate": date_text(day - 1)});
    if let Some(z) = range.get("recurrenceTimeZone") {
        r["recurrenceTimeZone"] = z.clone();
    }
    Some(json!({"pattern": rec.get("pattern")?, "range": r}))
}

/// A recurrence pattern for occurrences moved by `days` to the first day
/// `first`: weekdays and a month's day move with them. None for a pattern
/// that cannot move so (a weekday of the month).
fn moved_pattern(pattern: &Value, days: i64, first: i64) -> Option<Value> {
    const WEEK: [&str; 7] = [
        "monday",
        "tuesday",
        "wednesday",
        "thursday",
        "friday",
        "saturday",
        "sunday",
    ];
    let mut p = pattern.clone();
    if days == 0 {
        return Some(p);
    }
    let (_, m, d) = homesm_base::time::civil_from_days(first);
    match p.get("type").and_then(Value::as_str)? {
        "daily" => {}
        "weekly" => {
            let moved: Option<Vec<&str>> = p
                .get("daysOfWeek")?
                .as_array()?
                .iter()
                .map(|x| {
                    let i = WEEK.iter().position(|w| Some(*w) == x.as_str())? as i64;
                    Some(WEEK[(i + days).rem_euclid(7) as usize])
                })
                .collect();
            p["daysOfWeek"] = json!(moved?);
        }
        "absoluteMonthly" => p["dayOfMonth"] = json!(d),
        "absoluteYearly" => {
            p["dayOfMonth"] = json!(d);
            p["month"] = json!(m);
        }
        _ => return None,
    }
    Some(p)
}

/// A master's recurrence for its series moved by `days`, its first day now
/// `first`; an end date moves with it. None when the pattern cannot move.
pub fn moved_recurrence(master: &Value, days: i64, first: i64) -> Option<Value> {
    let rec = master.get("recurrence")?;
    let pattern = moved_pattern(rec.get("pattern")?, days, first)?;
    let mut range = rec.get("range")?.clone();
    range["startDate"] = json!(date_text(first));
    if let Some(e) = date_of(range.get("endDate"))
        && range.get("type").and_then(Value::as_str) == Some("endDate")
    {
        range["endDate"] = json!(date_text(e + days));
    }
    Some(json!({"pattern": pattern, "range": range}))
}

/// The recurrence of a series' rest from `day` on, its occurrences moved by
/// `shift` days from where the old series had them: the same pattern, to
/// the old series' end (a count turned into its last day, `last`). None
/// when the pattern cannot move so.
pub fn rest_recurrence(master: &Value, day: i64, last: Option<i64>, shift: i64) -> Option<Value> {
    let rec = master.get("recurrence")?;
    let range = rec.get("range")?;
    let mut r = match range.get("type").and_then(Value::as_str) {
        Some("endDate") => {
            json!({"type": "endDate", "startDate": date_text(day), "endDate": date_text(date_of(range.get("endDate"))? + shift)})
        }
        Some("numbered") => {
            json!({"type": "endDate", "startDate": date_text(day), "endDate": date_text(last?)})
        }
        _ => json!({"type": "noEnd", "startDate": date_text(day)}),
    };
    if let Some(z) = range.get("recurrenceTimeZone") {
        r["recurrenceTimeZone"] = z.clone();
    }
    Some(json!({"pattern": moved_pattern(rec.get("pattern")?, shift, day)?, "range": r}))
}

/// What a series' rest takes of its master: its own fields, never its
/// attendees (Graph would send invitations), nor its ids.
pub const REST_FIELDS: &[&str] = &[
    "subject",
    "body",
    "location",
    "showAs",
    "sensitivity",
    "categories",
    "isReminderOn",
    "reminderMinutesBeforeStart",
    "isAllDay",
];

/// What an exception holds of its own against its master: the fields of
/// [`REST_FIELDS`] it changed, and its times when it moved on its own.
pub fn own_of(exception: &Value, master: &Value, regular: (i64, i64)) -> serde_json::Map<String, Value> {
    let mut out = serde_json::Map::new();
    for k in REST_FIELDS.iter().filter(|k| **k != "isAllDay") {
        if let Some(v) = exception.get(*k)
            && master.get(*k) != Some(v)
        {
            out.insert((*k).to_owned(), v.clone());
        }
    }
    let at = |k: &str| {
        exception
            .pointer(&format!("/{k}/dateTime"))
            .and_then(Value::as_str)
            .and_then(|t| {
                parse_rfc3339(&if t.ends_with('Z') {
                    t.to_owned()
                } else {
                    format!("{t}Z")
                })
            })
    };
    if (at("start"), at("end")) != (Some(regular.0), Some(regular.1)) {
        for k in ["start", "end"] {
            if let Some(v) = exception.get(k) {
                out.insert(k.to_owned(), v.clone());
            }
        }
    }
    out
}

/// An item's original start: an occurrence's or exception's
/// `originalStart`, else its own start.
pub fn original_start(item: &Value) -> Option<i64> {
    item.get("originalStart")
        .and_then(Value::as_str)
        .and_then(parse_rfc3339)
        .or_else(|| {
            let t = item.pointer("/start/dateTime")?.as_str()?;
            parse_rfc3339(&if t.ends_with('Z') || t.contains('+') {
                t.to_owned()
            } else {
                format!("{t}Z")
            })
        })
}

/// A series' instances from `from` to `to` (`/events/{id}/instances`),
/// the first page or the next by its link.
pub fn instances_request(
    urls: &Urls,
    access: &str,
    master: &str,
    link: Option<&str>,
    from: i64,
    to: i64,
) -> Request {
    let url = match link {
        Some(l) => l.to_owned(),
        None => format!(
            "{}/me/events/{}/instances?startDateTime={}&endDateTime={}&$top={PAGE}",
            urls.graph,
            encode_component(master),
            encode_component(&format_rfc3339(from)),
            encode_component(&format_rfc3339(to))
        ),
    };
    bearer(Request::get(url, BODY_LIMIT), access)
        .header("Prefer", "outlook.timezone=\"UTC\"")
        .private()
}

/// IANA zones as Windows names, for a series written (CLDR's
/// `windowsZones`, the zones homes are in most).
const WINDOWS: &[(&str, &str)] = &[
    ("UTC", "UTC"),
    ("Europe/London", "GMT Standard Time"),
    ("Europe/Dublin", "GMT Standard Time"),
    ("Europe/Lisbon", "GMT Standard Time"),
    ("Europe/Berlin", "W. Europe Standard Time"),
    ("Europe/Zurich", "W. Europe Standard Time"),
    ("Europe/Vienna", "W. Europe Standard Time"),
    ("Europe/Rome", "W. Europe Standard Time"),
    ("Europe/Amsterdam", "W. Europe Standard Time"),
    ("Europe/Stockholm", "W. Europe Standard Time"),
    ("Europe/Oslo", "W. Europe Standard Time"),
    ("Europe/Ljubljana", "Central Europe Standard Time"),
    ("Europe/Budapest", "Central Europe Standard Time"),
    ("Europe/Prague", "Central Europe Standard Time"),
    ("Europe/Belgrade", "Central Europe Standard Time"),
    ("Europe/Warsaw", "Central European Standard Time"),
    ("Europe/Zagreb", "Central European Standard Time"),
    ("Europe/Paris", "Romance Standard Time"),
    ("Europe/Brussels", "Romance Standard Time"),
    ("Europe/Madrid", "Romance Standard Time"),
    ("Europe/Copenhagen", "Romance Standard Time"),
    ("Europe/Kyiv", "FLE Standard Time"),
    ("Europe/Kiev", "FLE Standard Time"),
    ("Europe/Helsinki", "FLE Standard Time"),
    ("Europe/Athens", "GTB Standard Time"),
    ("Europe/Bucharest", "GTB Standard Time"),
    ("Europe/Istanbul", "Turkey Standard Time"),
    ("Europe/Moscow", "Russian Standard Time"),
    ("America/New_York", "Eastern Standard Time"),
    ("America/Chicago", "Central Standard Time"),
    ("America/Denver", "Mountain Standard Time"),
    ("America/Phoenix", "US Mountain Standard Time"),
    ("America/Los_Angeles", "Pacific Standard Time"),
    ("America/Anchorage", "Alaskan Standard Time"),
    ("Pacific/Honolulu", "Hawaiian Standard Time"),
    ("America/Toronto", "Eastern Standard Time"),
    ("America/Halifax", "Atlantic Standard Time"),
    ("America/Mexico_City", "Central Standard Time (Mexico)"),
    ("America/Sao_Paulo", "E. South America Standard Time"),
    ("Asia/Tokyo", "Tokyo Standard Time"),
    ("Asia/Shanghai", "China Standard Time"),
    ("Asia/Kolkata", "India Standard Time"),
    ("Asia/Dubai", "Arabian Standard Time"),
    ("Australia/Sydney", "AUS Eastern Standard Time"),
    ("Pacific/Auckland", "New Zealand Standard Time"),
];

pub fn windows_zone(iana: &str) -> Option<&'static str> {
    WINDOWS.iter().find(|(i, _)| *i == iana).map(|(_, w)| *w)
}

/// A rule HomeSM can say written as Graph's recurrence, from the first
/// day; `None` for one Graph cannot say (hourly, several month days, a
/// set position), which stays read-only.
pub fn recurrence(rule: &str, start_day: i64, zone: &str) -> Option<Value> {
    let mut freq = None;
    let (mut interval, mut count, mut until, mut by_day, mut by_month_day, mut by_month) =
        (1u32, None, None, Vec::new(), None, None);
    for part in rule.split(';') {
        let (k, v) = part.split_once('=')?;
        match k.to_ascii_uppercase().as_str() {
            "FREQ" => freq = Some(v.to_ascii_uppercase()),
            "INTERVAL" => interval = v.parse().ok()?,
            "COUNT" => count = Some(v.parse::<u32>().ok()?),
            "UNTIL" => until = Some(v.to_owned()),
            "BYDAY" => by_day = v.split(',').map(str::to_owned).collect(),
            "BYMONTHDAY" if !v.contains(',') => by_month_day = Some(v.parse::<u32>().ok()?),
            "BYMONTH" if !v.contains(',') => by_month = Some(v.parse::<u32>().ok()?),
            "WKST" => {}
            _ => return None,
        }
    }
    let day = |d: &str| -> Option<&'static str> {
        Some(match d {
            "MO" => "monday",
            "TU" => "tuesday",
            "WE" => "wednesday",
            "TH" => "thursday",
            "FR" => "friday",
            "SA" => "saturday",
            "SU" => "sunday",
            _ => return None,
        })
    };
    let (y, m, d) = homesm_base::time::civil_from_days(start_day);
    let pattern = match freq?.as_str() {
        "DAILY" if by_day.is_empty() => json!({"type": "daily", "interval": interval}),
        "WEEKLY" => {
            let days: Option<Vec<&str>> = if by_day.is_empty() {
                Some(vec![day(
                    ["TH", "FR", "SA", "SU", "MO", "TU", "WE"][start_day.rem_euclid(7) as usize]
                )?])
            } else {
                by_day.iter().map(|d| day(d)).collect()
            };
            json!({"type": "weekly", "interval": interval, "daysOfWeek": days?})
        }
        "MONTHLY" if by_day.is_empty() => {
            json!({"type": "absoluteMonthly", "interval": interval, "dayOfMonth": by_month_day.unwrap_or(d)})
        }
        "YEARLY" if by_day.is_empty() => json!({"type": "absoluteYearly", "interval": interval,
            "dayOfMonth": by_month_day.unwrap_or(d), "month": by_month.unwrap_or(m)}),
        _ => return None,
    };
    let start = format!("{y:04}-{m:02}-{d:02}");
    let range = match (count, until) {
        (Some(n), _) => {
            json!({"type": "numbered", "startDate": start, "numberOfOccurrences": n, "recurrenceTimeZone": zone})
        }
        (None, Some(u)) => {
            let end = format!("{}-{}-{}", u.get(0..4)?, u.get(4..6)?, u.get(6..8)?);
            json!({"type": "endDate", "startDate": start, "endDate": end, "recurrenceTimeZone": zone})
        }
        (None, None) => json!({"type": "noEnd", "startDate": start, "recurrenceTimeZone": zone}),
    };
    Some(json!({"pattern": pattern, "range": range}))
}

fn time_json(w: When, zone: &str) -> Value {
    match w {
        When::Day(d) => {
            let (y, m, dd) = homesm_base::time::civil_from_days(d);
            json!({"dateTime": format!("{y:04}-{m:02}-{dd:02}T00:00:00"), "timeZone": windows_zone(zone).unwrap_or("UTC")})
        }
        When::At(t) => {
            let s = format_rfc3339(t);
            json!({"dateTime": s.trim_end_matches('Z'), "timeZone": "UTC"})
        }
    }
}

/// The body of a create or a change: only what the change names. `Err`
/// for a repeat Graph cannot say.
pub fn change_json(c: &Change, current: &Fields, zone: &str) -> Result<Value, String> {
    let mut v = serde_json::Map::new();
    if let Some(t) = &c.title {
        v.insert("subject".into(), json!(t));
    }
    let z = c.zone.as_deref().or(current.zone.as_deref()).unwrap_or(zone);
    if let Some(s) = c.starts {
        v.insert("start".into(), time_json(s, z));
        v.insert("isAllDay".into(), json!(s.is_day()));
    }
    if let Some(e) = c.ends {
        v.insert("end".into(), time_json(e, z));
    }
    if let Some(p) = &c.place {
        v.insert(
            "location".into(),
            json!({"displayName": p.clone().unwrap_or_default()}),
        );
    }
    if let Some(n) = &c.notes {
        v.insert(
            "body".into(),
            json!({"contentType": "text", "content": n.clone().unwrap_or_default()}),
        );
    }
    if let Some(r) = &c.repeat {
        match r {
            Some(rule) => {
                let day = c
                    .starts
                    .or(current.starts)
                    .map(|w| match w {
                        When::Day(d) => d,
                        When::At(t) => TimeZone::named(z).unwrap_or_else(TimeZone::utc).local_day(t),
                    })
                    .ok_or("a repeat needs a start")?;
                let rec = recurrence(rule, day, z).ok_or_else(|| {
                    "Outlook cannot say this repeat: change it in Outlook, or choose a daily, weekly, monthly or yearly one".to_owned()
                })?;
                v.insert("recurrence".into(), rec);
            }
            None => {
                v.insert("recurrence".into(), Value::Null);
            }
        }
    }
    if let Some(b) = c.busy {
        v.insert("showAs".into(), json!(if b { "busy" } else { "free" }));
    }
    if c.status.as_deref() == Some("tentative") {
        v.insert("showAs".into(), json!("tentative"));
    }
    if let Some(p) = c.private {
        v.insert("sensitivity".into(), json!(if p { "private" } else { "normal" }));
    }
    if let Some(t) = &c.tags {
        v.insert("categories".into(), json!(t));
    }
    if let Some(r) = &c.reminders {
        match r.first() {
            Some(m) => {
                v.insert("isReminderOn".into(), json!(true));
                v.insert("reminderMinutesBeforeStart".into(), json!(m));
            }
            None => {
                v.insert("isReminderOn".into(), json!(false));
            }
        }
    }
    Ok(Value::Object(v))
}

/// A `transactionId` from the write's op: the same for every retry.
pub fn transaction_id(op: &str) -> String {
    use sha2::{Digest, Sha256};
    let d = Sha256::digest(op.as_bytes());
    let h: String = d.iter().take(16).map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

pub fn create_request(urls: &Urls, access: &str, calendar: &str, body: &Value) -> Request {
    bearer(
        Request::post(
            format!(
                "{}/me/calendars/{}/events",
                urls.graph,
                encode_component(calendar)
            ),
            BODY_LIMIT,
        )
        .json(body),
        access,
    )
}

/// A series master's changed and cancelled occurrences, wherever they lie
/// (`exceptionOccurrences` with their original starts, and
/// `cancelledOccurrences`): what a split must move, beyond any window.
pub fn changed_request(urls: &Urls, access: &str, master: &str) -> Request {
    bearer(
        Request::get(
            format!(
                "{}/me/events/{}?$select=id,cancelledOccurrences,exceptionOccurrences&$expand={}",
                urls.graph,
                encode_component(master),
                encode_component("exceptionOccurrences($select=id,originalStart)")
            ),
            BODY_LIMIT,
        ),
        access,
    )
    .header("Prefer", "outlook.timezone=\"UTC\"")
}

/// The original starts of a master's changed occurrences, and the days of
/// its cancelled ones (an `occurrenceId` ends with its date,
/// `OID.<master>.2027-06-01`), from [`changed_request`]'s answer.
pub fn changed_of(v: &Value) -> (Vec<i64>, Vec<i64>) {
    let starts = v
        .get("exceptionOccurrences")
        .and_then(Value::as_array)
        .map(|l| l.iter().filter_map(original_start).collect())
        .unwrap_or_default();
    let days = v
        .get("cancelledOccurrences")
        .and_then(Value::as_array)
        .map(|l| {
            l.iter()
                .filter_map(Value::as_str)
                .filter_map(|s| s.rsplit('.').next())
                .filter_map(crate::fields::day_of)
                .collect()
        })
        .unwrap_or_default();
    (starts, days)
}

pub fn get_request(urls: &Urls, access: &str, id: &str) -> Request {
    bearer(
        Request::get(
            format!("{}/me/events/{}", urls.graph, encode_component(id)),
            BODY_LIMIT,
        ),
        access,
    )
    .header("Prefer", "outlook.timezone=\"UTC\"")
}

pub fn patch_request(urls: &Urls, access: &str, id: &str, etag: Option<&str>, body: &Value) -> Request {
    let mut r = bearer(
        Request::new(
            Method::PATCH,
            format!("{}/me/events/{}", urls.graph, encode_component(id)),
            BODY_LIMIT,
        )
        .json(body),
        access,
    )
    .header("Prefer", "outlook.timezone=\"UTC\"");
    if let Some(e) = etag {
        r = r.header("If-Match", e);
    }
    r
}

pub fn delete_request(urls: &Urls, access: &str, id: &str) -> Request {
    bearer(
        Request::new(
            Method::DELETE,
            format!("{}/me/events/{}", urls.graph, encode_component(id)),
            64 * 1024,
        ),
        access,
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn refusals_of_work_accounts_have_their_own_words() {
        assert!(
            refusal("AADSTS53003: Access has been blocked by Conditional Access policies.")
                .unwrap()
                .contains("blocks")
        );
        assert!(
            refusal("AADSTS65001: The user or administrator has not consented")
                .unwrap()
                .contains("administrator")
        );
        assert!(refusal("AADSTS70000: something else").is_none());
    }

    #[test]
    fn repeats_graph_can_say_and_one_it_cannot() {
        let day = homesm_base::time::days_from_civil(2026, 11, 23);
        let w = recurrence("FREQ=WEEKLY;BYDAY=MO,WE;COUNT=10", day, "Europe/London").unwrap();
        assert_eq!(w["pattern"]["daysOfWeek"], json!(["monday", "wednesday"]));
        assert_eq!(w["range"]["numberOfOccurrences"], 10);
        assert!(recurrence("FREQ=MONTHLY;BYDAY=-1FR", day, "UTC").is_none());
        assert!(recurrence("FREQ=HOURLY", day, "UTC").is_none());
        let c = Change {
            repeat: Some(Some("FREQ=MONTHLY;BYSETPOS=2".into())),
            starts: Some(When::Day(day)),
            ..Change::default()
        };
        assert!(change_json(&c, &Fields::default(), "Europe/London").is_err());
        assert_eq!(transaction_id("op_1").len(), 36);
    }

    #[test]
    fn an_occurrence_of_a_series_and_a_meeting() {
        let own = vec!["mailto:amy@outlook.com".to_owned()];
        let item = json!({"id": "AAMk1", "type": "occurrence", "seriesMasterId": "AAMk0", "subject": "Team lunch",
            "start": {"dateTime": "2026-11-26T11:00:00.0000000", "timeZone": "UTC"},
            "end": {"dateTime": "2026-11-26T12:00:00.0000000", "timeZone": "UTC"},
            "originalStart": "2026-11-26T12:00:00Z", "isOrganizer": false,
            "attendees": [{"emailAddress": {"address": "boss@contoso.com"}}]});
        let tz = TimeZone::utc();
        let from = parse_rfc3339("2026-11-25T01:00:00Z").unwrap();
        let o = occurrence(&item, &own, &tz, from, from + 7 * DAY).unwrap();
        assert_eq!(o.key.as_deref(), Some("20261126T120000Z"));
        assert!(o.fields.meeting);
        assert_eq!(event_key(&item).as_deref(), Some("AAMk0"));
    }
}
