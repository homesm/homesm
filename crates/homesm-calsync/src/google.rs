//! Google Calendar through Google's Calendar API (`calendar/v3`).
//!
//! - **Signing in.** The authorization code with PKCE: the person signs in
//!   on Google's page and pastes back the address the website's
//!   `/signed-in/` page shows. Linking asks to read only
//!   ([`SCOPE_LIST`], [`SCOPE_READ`]); the first save into the account asks
//!   once more, for [`SCOPE_WRITE`] alone (Google's incremental consent,
//!   `include_granted_scopes`). Never the whole `calendar` scope.
//! - **Reading.** Series and their exceptions (`singleEvents=false`), deleted
//!   ones too, then `syncToken`; a 410 starts a full read again. Items
//!   outside the window are dropped as they arrive.
//! - **Writing.** `patch` with only what changed and `If-Match`, an insert
//!   with an id HomeSM chose for the write (so a retry never adds twice),
//!   `sendUpdates=none` on every write, and never attendees.

use homesm_base::time::{DAY, format_rfc3339, parse_rfc3339};
use homesm_base::tz::TimeZone;
use homesm_modkit::https::{Method, Request, encode_component};
use homesm_oauth::Secret;
use homesm_oauth::oauth::{App, SecretIn};
use serde_json::{Value, json};

use crate::fields::{Change, Fields, Occ, When, date_basic, day_of, start_key, utc_basic};

pub const SCOPE_LIST: &str = "https://www.googleapis.com/auth/calendar.calendarlist.readonly";
pub const SCOPE_READ: &str = "https://www.googleapis.com/auth/calendar.events.readonly";
pub const SCOPE_WRITE: &str = "https://www.googleapis.com/auth/calendar.events";
/// Where the website shows the address Google sent the person to.
pub const REDIRECT: &str = "https://home-sm.com/signed-in/";
/// The largest answer read: a page of events or the calendar list.
pub const BODY_LIMIT: usize = 2 * 1024 * 1024;
/// Events in one page, and pages of one read at most (5,000 objects).
const PAGE: usize = 250;
pub const MAX_PAGES: usize = 20;
/// Calendars listed to choose from.
const MAX_LISTED: usize = 50;
/// The private extended properties HomeSM writes: the HomeSM event a copy
/// is of, and the rule that wrote it. Written, never trusted when read.
pub const PROP_EVENT: &str = "homesm_event";
pub const PROP_ORIGIN: &str = "homesm_origin";

/// Google's addresses: its sign-in page, its token endpoint and its API.
#[derive(Debug, Clone)]
pub struct Urls {
    pub auth: String,
    pub oauth: String,
    pub api: String,
}

impl Default for Urls {
    fn default() -> Urls {
        Urls {
            auth: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            oauth: "https://oauth2.googleapis.com".into(),
            api: "https://www.googleapis.com".into(),
        }
    }
}

/// An app to sign in with: a client id and its secret.
#[derive(Clone, PartialEq, Eq)]
pub struct Client {
    pub id: String,
    pub secret: Option<Secret>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

/// The OAuth app for `client` asking `scopes`.
pub fn app(urls: &Urls, client: &Client, scopes: &[&str]) -> App {
    App {
        maker: "Google",
        client_id: client.id.clone(),
        client_secret: client.secret.clone(),
        secret_in: SecretIn::Body,
        authorize_url: urls.auth.clone(),
        token_url: format!("{}/token", urls.oauth),
        device_url: None,
        redirect_uri: REDIRECT.into(),
        scopes: scopes.iter().map(|s| (*s).to_owned()).collect(),
    }
}

/// The extra parameters of Google's sign-in page: a refresh token, asked
/// again, and the scopes already given kept (incremental consent).
pub const AUTH_EXTRA: &[(&str, &str)] = &[
    ("access_type", "offline"),
    ("prompt", "consent"),
    ("include_granted_scopes", "true"),
];

/// Whether what Google said the person allowed includes writing events.
pub fn may_write(scope: Option<&str>) -> bool {
    scope.is_some_and(|s| {
        s.split_whitespace()
            .any(|x| x == SCOPE_WRITE || x.ends_with("/auth/calendar"))
    })
}

fn bearer(req: Request, access: &str) -> Request {
    req.header("Authorization", format!("Bearer {access}"))
}

/// A calendar of the account, to choose from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub id: String,
    pub name: String,
    pub writable: bool,
    pub own: bool,
    pub zone: Option<String>,
}

pub fn list_request(urls: &Urls, access: &str) -> Request {
    bearer(
        Request::get(
            format!(
                "{}/calendar/v3/users/me/calendarList?minAccessRole=reader&maxResults={MAX_LISTED}",
                urls.api
            ),
            BODY_LIMIT,
        ),
        access,
    )
}

pub fn read_list(v: &Value) -> Vec<Listed> {
    let Some(items) = v.get("items").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .take(MAX_LISTED)
        .filter_map(|c| {
            let role = c.get("accessRole").and_then(Value::as_str).unwrap_or("reader");
            if role == "freeBusyReader" {
                return None;
            }
            Some(Listed {
                id: c.get("id")?.as_str()?.to_owned(),
                name: c
                    .get("summaryOverride")
                    .or_else(|| c.get("summary"))
                    .and_then(Value::as_str)
                    .unwrap_or("Google calendar")
                    .chars()
                    .take(60)
                    .collect(),
                writable: matches!(role, "owner" | "writer"),
                own: role == "owner",
                zone: c.get("timeZone").and_then(Value::as_str).map(str::to_owned),
            })
        })
        .collect()
}

fn events_path(urls: &Urls, calendar: &str) -> String {
    format!(
        "{}/calendar/v3/calendars/{}/events",
        urls.api,
        encode_component(calendar)
    )
}

/// One page of a read: the series and exceptions from `window_from` on for
/// a full read (`token` none), or what changed since `token`.
pub fn page_request(
    urls: &Urls,
    access: &str,
    calendar: &str,
    token: Option<&str>,
    page: Option<&str>,
    window_from: i64,
) -> Request {
    let mut url = format!(
        "{}?singleEvents=false&showDeleted=true&maxResults={PAGE}",
        events_path(urls, calendar)
    );
    match token {
        Some(t) => url.push_str(&format!("&syncToken={}", encode_component(t))),
        None => url.push_str(&format!(
            "&timeMin={}",
            encode_component(&format_rfc3339(window_from))
        )),
    }
    if let Some(p) = page {
        url.push_str(&format!("&pageToken={}", encode_component(p)));
    }
    bearer(Request::get(url, BODY_LIMIT), access)
}

/// The id of an event: for an exception, its series'.
pub fn event_key(item: &Value) -> Option<String> {
    item.get("recurringEventId")
        .or_else(|| item.get("id"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn when(v: Option<&Value>, tz: &TimeZone) -> Option<When> {
    let v = v?;
    if let Some(d) = v.get("date").and_then(Value::as_str) {
        return day_of(d).map(When::Day);
    }
    let t = v.get("dateTime").and_then(Value::as_str)?;
    let _ = tz;
    parse_rfc3339(t).map(When::At)
}

/// Whether an item is a meeting: attendees other than the account itself,
/// or another's organiser.
fn meeting(item: &Value, calendar: &str) -> bool {
    let other_attendee = item.get("attendees").and_then(Value::as_array).is_some_and(|a| {
        a.iter().any(|x| {
            !x.get("self").and_then(Value::as_bool).unwrap_or(false)
                && !x.get("resource").and_then(Value::as_bool).unwrap_or(false)
        })
    });
    let other_organiser = item.get("organizer").is_some_and(|o| {
        !o.get("self").and_then(Value::as_bool).unwrap_or(false)
            && o.get("email").and_then(Value::as_str) != Some(calendar)
    });
    other_attendee || other_organiser
}

/// What HomeSM maps of a Google event.
pub fn fields(item: &Value, tz: &TimeZone, calendar: &str) -> Fields {
    let text = |k: &str| {
        item.get(k)
            .and_then(Value::as_str)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    };
    let recurrence: Vec<&str> = item
        .get("recurrence")
        .and_then(Value::as_array)
        .map(|r| r.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let starts = when(item.get("start"), tz);
    let all_day = starts.is_some_and(When::is_day);
    let mut except = Vec::new();
    for line in &recurrence {
        if let Some(rest) = line.strip_prefix("EXDATE") {
            let (params, values) = rest.split_once(':').unwrap_or(("", rest));
            let zone = params
                .split(';')
                .find_map(|p| p.strip_prefix("TZID="))
                .and_then(crate::ics::zone_of);
            for v in values.split(',') {
                let p = crate::ics::Prop {
                    name: "EXDATE".into(),
                    params: if all_day { "VALUE=DATE" } else { "" },
                    value: v,
                };
                let w = crate::ics::when_of(&p, zone.as_ref().unwrap_or(tz));
                if let Some(w) = w {
                    except.push(start_key(w));
                }
            }
        }
    }
    let mut reminders: Vec<u32> = item
        .pointer("/reminders/overrides")
        .and_then(Value::as_array)
        .map(|o| {
            o.iter()
                .filter(|r| r.get("method").and_then(Value::as_str) == Some("popup"))
                .filter_map(|r| r.get("minutes").and_then(Value::as_u64))
                .filter_map(|m| u32::try_from(m).ok())
                .collect()
        })
        .unwrap_or_default();
    reminders.sort_unstable();
    reminders.truncate(crate::fields::MAX_REMINDERS);
    Fields {
        title: text("summary"),
        starts,
        ends: when(item.get("end"), tz),
        zone: item
            .pointer("/start/timeZone")
            .and_then(Value::as_str)
            .map(str::to_owned),
        place: text("location"),
        notes: text("description"),
        repeat: recurrence
            .iter()
            .find_map(|l| l.strip_prefix("RRULE:"))
            .map(str::to_owned),
        except,
        status: text("status").filter(|s| s != "confirmed"),
        busy: item.get("transparency").and_then(Value::as_str) != Some("transparent"),
        private: matches!(
            item.get("visibility").and_then(Value::as_str),
            Some("private" | "confidential")
        ),
        tags: Vec::new(),
        reminders,
        meeting: meeting(item, calendar),
        declined: item.get("attendees").and_then(Value::as_array).is_some_and(|a| {
            a.iter().any(|x| {
                x.get("self").and_then(Value::as_bool) == Some(true)
                    && x.get("responseStatus").and_then(Value::as_str) == Some("declined")
            })
        }),
        addresses: item
            .get("attendees")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.get("email").and_then(Value::as_str))
                    .map(crate::fields::address)
                    .take(crate::fields::MAX_ADDRESSES)
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// The original start's key of an exception (`originalStartTime`).
pub fn original_key(item: &Value, tz: &TimeZone) -> Option<String> {
    when(item.get("originalStartTime"), tz).map(start_key)
}

/// A series written as iCalendar, for HomeSM's reader to expand.
fn as_ics(f: &Fields, item: &Value, tz: &TimeZone) -> Option<String> {
    let (s, e) = (f.starts?, f.ends?);
    let zone = item
        .pointer("/start/timeZone")
        .and_then(Value::as_str)
        .filter(|z| TimeZone::named(z).is_some());
    let mut lines = vec![
        "BEGIN:VCALENDAR".to_owned(),
        "VERSION:2.0".into(),
        "BEGIN:VEVENT".into(),
        "UID:g".into(),
    ];
    let stamp = |name: &str, w: When| match (w, zone) {
        (When::Day(d), _) => format!("{name};VALUE=DATE:{}", date_basic(d)),
        (When::At(t), Some(z)) => {
            let c = TimeZone::named(z).unwrap_or_else(|| tz.clone()).civil(t);
            format!(
                "{name};TZID={z}:{:04}{:02}{:02}T{:02}{:02}{:02}",
                c.year, c.month, c.day, c.hour, c.minute, c.second
            )
        }
        (When::At(t), None) => format!("{name}:{}", utc_basic(t)),
    };
    lines.push(stamp("DTSTART", s));
    lines.push(stamp("DTEND", e));
    lines.push("SUMMARY:x".into());
    if let Some(r) = item.get("recurrence").and_then(Value::as_array) {
        for l in r.iter().filter_map(Value::as_str) {
            lines.push(l.to_owned());
        }
    }
    lines.extend(["END:VEVENT".into(), "END:VCALENDAR".into()]);
    Some(lines.join("\r\n"))
}

/// The occurrences of one Google event from `from` to `to`: the series
/// expanded, each exception in its place, cancelled ones left out.
pub fn occurrences(items: &[&Value], tz: &TimeZone, calendar: &str, from: i64, to: i64) -> Vec<Occ> {
    let master = items.iter().find(|i| i.get("recurringEventId").is_none());
    let exceptions: Vec<(String, &Value)> = items
        .iter()
        .filter(|i| i.get("recurringEventId").is_some())
        .filter_map(|i| Some((original_key(i, tz)?, *i)))
        .collect();
    let mut out = Vec::new();
    if let Some(m) = master
        && m.get("status").and_then(Value::as_str) != Some("cancelled")
    {
        let f = fields(m, tz, calendar);
        let all_day = f.starts.is_some_and(When::is_day);
        if f.repeat.is_some() {
            if let Some(ics) = as_ics(&f, m, tz) {
                let read = homesm_ical::ical::read_range(ics.as_bytes(), tz, from, to).unwrap_or_default();
                for o in read.occurrences {
                    let key = if all_day {
                        date_basic(tz.local_day(o.start))
                    } else {
                        utc_basic(o.start)
                    };
                    if exceptions.iter().any(|(k, _)| *k == key) {
                        continue;
                    }
                    out.push(Occ {
                        key: Some(key),
                        starts: o.start,
                        ends: o.end,
                        all_day,
                        fields: f.clone(),
                        changed: false,
                    });
                }
            }
        } else if let (Some(s), Some(e)) = (f.starts, f.ends) {
            let (s, e) = (s.instant(tz), e.instant(tz));
            if e > from && s < to {
                out.push(Occ {
                    key: None,
                    starts: s,
                    ends: e,
                    all_day,
                    fields: f,
                    changed: false,
                });
            }
        }
    }
    for (key, x) in exceptions {
        if x.get("status").and_then(Value::as_str) == Some("cancelled") {
            continue;
        }
        let f = fields(x, tz, calendar);
        let (Some(s), Some(e)) = (f.starts, f.ends) else {
            continue;
        };
        let (s, e) = (s.instant(tz), e.instant(tz));
        if e > from && s < to {
            out.push(Occ {
                key: Some(key),
                starts: s,
                ends: e,
                all_day: f.starts.is_some_and(When::is_day),
                fields: f,
                changed: true,
            });
        }
    }
    out.sort_by_key(|o| (o.starts, o.ends));
    out
}

/// Whether an item ends before the window: dropped as it arrives.
pub fn before_window(item: &Value, tz: &TimeZone, window_from: i64) -> bool {
    if item.get("recurrence").is_some() || item.get("recurringEventId").is_some() {
        return false;
    }
    when(item.get("end"), tz).is_some_and(|e| e.instant(tz) < window_from)
}

fn time_json(w: When, zone: Option<&str>) -> Value {
    match w {
        When::Day(d) => {
            let (y, m, dd) = homesm_base::time::civil_from_days(d);
            json!({"date": format!("{y:04}-{m:02}-{dd:02}")})
        }
        When::At(t) => match zone {
            Some(z) => json!({"dateTime": format_rfc3339(t), "timeZone": z}),
            None => json!({"dateTime": format_rfc3339(t)}),
        },
    }
}

/// The fields of a `patch` or an insert: only what the change names.
pub fn change_json(c: &Change, current: &Fields, zone: &str) -> Value {
    let mut v = serde_json::Map::new();
    if let Some(t) = &c.title {
        v.insert("summary".into(), json!(t));
    }
    let z = c.zone.as_deref().or(current.zone.as_deref()).unwrap_or(zone);
    let repeats = c
        .repeat
        .as_ref()
        .map_or(current.repeat.is_some(), Option::is_some);
    // A series needs its zone, for Google to expand it there.
    let zoned = repeats.then_some(z);
    if (c.starts.is_some() || c.zone.is_some())
        && let Some(s) = c.starts.or(current.starts)
    {
        v.insert("start".into(), time_json(s, zoned.or(Some(z))));
    }
    if (c.ends.is_some() || c.zone.is_some() || c.starts.is_some())
        && let Some(e) = c.ends.or(current.ends)
    {
        v.insert("end".into(), time_json(e, zoned.or(Some(z))));
    }
    if let Some(p) = &c.place {
        v.insert("location".into(), p.as_ref().map_or(Value::Null, |p| json!(p)));
    }
    if let Some(n) = &c.notes {
        v.insert("description".into(), n.as_ref().map_or(Value::Null, |n| json!(n)));
    }
    if c.repeat.is_some() || c.except.is_some() {
        let rule = c.repeat.clone().unwrap_or_else(|| current.repeat.clone());
        let except = c.except.clone().unwrap_or_else(|| current.except.clone());
        let mut lines = Vec::new();
        if let Some(r) = rule {
            lines.push(format!("RRULE:{r}"));
            for k in except {
                if k.len() == 8 {
                    lines.push(format!("EXDATE;VALUE=DATE:{k}"));
                } else {
                    lines.push(format!("EXDATE:{k}"));
                }
            }
        }
        v.insert("recurrence".into(), json!(lines));
    }
    if let Some(s) = &c.status {
        v.insert("status".into(), json!(s));
    }
    if let Some(b) = c.busy {
        v.insert(
            "transparency".into(),
            json!(if b { "opaque" } else { "transparent" }),
        );
    }
    if let Some(p) = c.private {
        v.insert("visibility".into(), json!(if p { "private" } else { "default" }));
    }
    if let Some(r) = &c.reminders {
        let overrides: Vec<Value> = r
            .iter()
            .map(|m| json!({"method": "popup", "minutes": m}))
            .collect();
        v.insert(
            "reminders".into(),
            json!({"useDefault": false, "overrides": overrides}),
        );
    }
    Value::Object(v)
}

/// An event id HomeSM chooses for a create, from the write's op: base32hex
/// as Google takes it, the same for every retry of the write.
pub fn id_for(op: &str) -> String {
    use sha2::{Digest, Sha256};
    const ALPHA: &[u8; 32] = b"0123456789abcdefghijklmnopqrstuv";
    let d = Sha256::digest(op.as_bytes());
    let mut out = String::with_capacity(26);
    let mut acc: u32 = 0;
    let mut bits = 0;
    for b in d.iter().take(16) {
        acc = (acc << 8) | u32::from(*b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHA[((acc >> bits) & 31) as usize] as char);
        }
    }
    out
}

/// The id of one occurrence of a series, as Google names its instances.
pub fn instance_id(event: &str, key: &str) -> String {
    format!("{event}_{key}")
}

pub fn get_request(urls: &Urls, access: &str, calendar: &str, id: &str) -> Request {
    bearer(
        Request::get(
            format!("{}/{}", events_path(urls, calendar), encode_component(id)),
            BODY_LIMIT,
        ),
        access,
    )
}

pub fn insert_request(urls: &Urls, access: &str, calendar: &str, body: &Value) -> Request {
    bearer(
        Request::post(
            format!("{}?sendUpdates=none", events_path(urls, calendar)),
            BODY_LIMIT,
        )
        .json(body),
        access,
    )
}

pub fn patch_request(
    urls: &Urls,
    access: &str,
    calendar: &str,
    id: &str,
    etag: Option<&str>,
    body: &Value,
) -> Request {
    let mut r = bearer(
        Request::new(
            Method::PATCH,
            format!(
                "{}/{}?sendUpdates=none",
                events_path(urls, calendar),
                encode_component(id)
            ),
            BODY_LIMIT,
        )
        .json(body),
        access,
    );
    if let Some(e) = etag {
        r = r.header("If-Match", e);
    }
    r
}

pub fn delete_request(urls: &Urls, access: &str, calendar: &str, id: &str, etag: Option<&str>) -> Request {
    let mut r = bearer(
        Request::new(
            Method::DELETE,
            format!(
                "{}/{}?sendUpdates=none",
                events_path(urls, calendar),
                encode_component(id)
            ),
            BODY_LIMIT,
        ),
        access,
    );
    if let Some(e) = etag {
        r = r.header("If-Match", e);
    }
    r
}

/// The request that gives a token back to Google, for an account removed.
pub fn revoke_request(urls: &Urls, token: &Secret) -> Request {
    Request::post(format!("{}/revoke", urls.oauth), 16 * 1024).body(
        "application/x-www-form-urlencoded",
        homesm_oauth::form(&[("token", token.expose())]),
    )
}

/// The private extended properties of a new event: the copy's original and
/// the rule that wrote it.
pub fn marks(copy_of: Option<&str>, origin: Option<&str>) -> Value {
    let mut p = serde_json::Map::new();
    if let Some(c) = copy_of {
        p.insert(PROP_EVENT.into(), json!(c));
    }
    if let Some(o) = origin {
        p.insert(PROP_ORIGIN.into(), json!(o));
    }
    json!({"private": p})
}

/// One day, for the window's start in messages.
pub fn days(n: i64) -> i64 {
    n * DAY
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn tz() -> TimeZone {
        TimeZone::named("Europe/London").unwrap()
    }

    #[test]
    fn a_series_with_an_exception_and_a_cancelled_one() {
        let master = json!({"id": "run1", "status": "confirmed", "summary": "School run",
            "start": {"dateTime": "2026-11-23T07:30:00+00:00", "timeZone": "Europe/London"},
            "end": {"dateTime": "2026-11-23T08:15:00+00:00", "timeZone": "Europe/London"},
            "recurrence": ["RRULE:FREQ=DAILY;COUNT=5"]});
        let moved = json!({"id": "run1_20261124T073000Z", "recurringEventId": "run1", "status": "confirmed",
            "summary": "School run (late)", "originalStartTime": {"dateTime": "2026-11-24T07:30:00+00:00"},
            "start": {"dateTime": "2026-11-24T09:00:00+00:00"}, "end": {"dateTime": "2026-11-24T09:45:00+00:00"}});
        let gone = json!({"id": "run1_20261125T073000Z", "recurringEventId": "run1", "status": "cancelled",
            "originalStartTime": {"dateTime": "2026-11-25T07:30:00+00:00"}});
        let from = parse_rfc3339("2026-11-23T01:00:00Z").unwrap();
        let occ = occurrences(
            &[&master, &moved, &gone],
            &tz(),
            "amy@example.org",
            from,
            from + 10 * DAY,
        );
        let keys: Vec<_> = occ.iter().map(|o| o.key.clone().unwrap()).collect();
        assert_eq!(
            keys,
            [
                "20261123T073000Z",
                "20261124T073000Z",
                "20261126T073000Z",
                "20261127T073000Z"
            ]
        );
        assert!(occ[1].changed && occ[1].fields.title.as_deref() == Some("School run (late)"));
    }

    #[test]
    fn meetings_and_private_marks() {
        let mine = json!({"id": "a", "organizer": {"email": "amy@example.org", "self": true},
            "attendees": [{"email": "amy@example.org", "self": true}], "visibility": "private",
            "start": {"date": "2026-11-24"}, "end": {"date": "2026-11-25"}});
        let f = fields(&mine, &tz(), "amy@example.org");
        assert!(!f.meeting && f.private);
        let theirs = json!({"id": "b", "organizer": {"email": "boss@example.org"},
            "attendees": [{"email": "amy@example.org", "self": true}, {"email": "boss@example.org"}]});
        assert!(fields(&theirs, &tz(), "amy@example.org").meeting);
        let family = json!({"id": "c", "organizer": {"email": "family@group.calendar.google.com"}});
        assert!(!fields(&family, &tz(), "family@group.calendar.google.com").meeting);
    }

    #[test]
    fn a_patch_names_only_what_changed() {
        let c = Change {
            starts: Some(When::At(parse_rfc3339("2026-11-24T16:00:00Z").unwrap())),
            ends: Some(When::At(parse_rfc3339("2026-11-24T17:00:00Z").unwrap())),
            private: Some(true),
            ..Change::default()
        };
        let v = change_json(&c, &Fields::default(), "Europe/London");
        let mut keys: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(keys, ["end", "start", "visibility"]);
        assert!(v.get("attendees").is_none());
        assert_eq!(id_for("op_1"), id_for("op_1"));
        assert!(id_for("op_1").chars().all(|c| matches!(c, '0'..='9' | 'a'..='v')));
        assert!(may_write(Some(
            "https://www.googleapis.com/auth/calendar.events https://www.googleapis.com/auth/calendar.calendarlist.readonly"
        )));
        assert!(!may_write(Some(SCOPE_READ)));
    }
}
