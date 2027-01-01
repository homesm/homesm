//! The CalDAV server of HomeSM's own calendars (docs/contracts/api.md,
//! "Calendars on other devices"; architecture.md, A93): iPhones, Macs,
//! Thunderbird and DAVx5 read and change them in their own apps, on the
//! core's own listener, with an app password of their own
//! ([`super::passwords`]).
//!
//! `/.well-known/caldav` leads to `/dav/`; under it the engine of
//! `homesm-dav` answers ([`homesm_dav::server`]) over a [`Store`] made for
//! the person whose app password signed the request in, at their level in
//! every home of theirs whose hours and home network rule let them in now
//! (a home that refuses now is left out). Each calendar's path carries its
//! home's id (`<home>~<calendar>`). Served: the calendars kept in HomeSM the
//! person sees at `busy` or above, and the holiday layers, read-only;
//! never a synced calendar. Every event goes through the one level function
//! ([`crate::calendar::seen`], surface `CalDav`), is written by the
//! allow-list of its level ([`homesm_ical::kept::write_shown`]) and is
//! writable only when the person may change the calendar and sees the event
//! at `full`; its `VALARM`s only for a person who takes reminders from the
//! phone (`reminders_from: phone`). A `PUT` writes the event whole as the
//! phone sent it, keeping what only HomeSM has of it (its people, colour,
//! place's zone, holiday-aware repeat, copies, creator and origin).
//!
//! An object's name is its event's UID and `.ics`; a phone that names a new
//! event otherwise keeps its name (`calendar_href`). A UID that is not a
//! plain path segment is named by its hash.
//!
//! Limits: [`MAX_CLIENTS`] requests at once (`503` past them), the engine's
//! (a `PUT` of 256 KiB, 200 addresses a multiget, no `Depth: infinity`,
//! `expand` over 92 days and 2,000 occurrences), failed sign-ins counted
//! per login name and network in a table of their own, apart from the
//! people's sign-ins (A83). Nothing runs while no client asks.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use base64::Engine;
use homesm_base::time::{civil_from_days, now_ms};
use homesm_dav::server::{self, Calendar as DavCalendar, Expect, Object, Refusal, Req, Store};
use homesm_ical::kept::{self, Shown, When, Written};
use homesm_words::key;
use rusqlite::{OptionalExtension, params};

use super::api::{self, Asker};
use super::edit::{self, Scope, Writer};
use super::passwords::{self, Password};
use super::store::{self, Row};
use crate::access::{Key, Kind, Origin};
use crate::api::Principal;
use crate::calendar::{self as cal, Detail, Surface};
use crate::core::{Core, lock};
use crate::model::Right;

/// Requests served at once; one past them is answered `503`.
pub const MAX_CLIENTS: usize = 10;
/// Days before today and after it a holiday layer serves.
const HOLIDAYS_BACK: i64 = 35;
const HOLIDAYS_AHEAD: i64 = 396;

static CLIENTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(MAX_CLIENTS);

/// The calendar colours as `#RRGGBB`, as the UI draws them.
const COLOURS: [(&str, &str); 12] = [
    ("green", "#1F7A4D"),
    ("teal", "#0F7470"),
    ("blue", "#1F5FBF"),
    ("indigo", "#4A4FC4"),
    ("violet", "#7A44B8"),
    ("pink", "#B0306A"),
    ("red", "#BB3527"),
    ("orange", "#A94E0D"),
    ("amber", "#876000"),
    ("olive", "#5A6A10"),
    ("brown", "#7A5232"),
    ("slate", "#4F5D6B"),
];

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/.well-known/caldav", any(well_known))
        .route("/dav", any(serve))
        .route("/dav/", any(serve))
        .route("/dav/{*rest}", any(serve))
}

/// Text for XML (a configuration profile's).
pub fn xml_text(s: &str) -> String {
    homesm_dav::xml::escape(s)
}

async fn well_known() -> Response {
    (StatusCode::MOVED_PERMANENTLY, [(header::LOCATION, server::BASE)]).into_response()
}

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(
            header::WWW_AUTHENTICATE,
            "Basic realm=\"HomeSM\", charset=\"UTF-8\"",
        )],
    )
        .into_response()
}

/// Two hashes compared without stopping early.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The app password a request signed in with (`Authorization: Basic`): its
/// login name in small letters, its secret as typed. Failures are counted
/// per login name and network, apart from the people's own sign-ins.
fn signed_in(core: &Core, headers: &HeaderMap, from: Origin) -> Result<Password, Box<Response>> {
    let raw = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Basic ").or_else(|| v.strip_prefix("basic ")))
        .and_then(|v| base64::engine::general_purpose::STANDARD.decode(v.trim()).ok())
        .and_then(|b| String::from_utf8(b).ok());
    let Some((login, secret)) = raw.as_deref().and_then(|r| r.split_once(':')) else {
        return Err(Box::new(unauthorized()));
    };
    let login: String = login
        .trim()
        .to_lowercase()
        .chars()
        .take(passwords::MAX_LOGIN + 1)
        .collect();
    let now = now_ms();
    let found = lock(&core.calendars).passwords.get(&login).cloned();
    let keys = vec![
        if found.is_some() {
            Key::User(login.clone())
        } else {
            Key::Unknown(login.clone())
        },
        Key::From(Kind::SignIn, from),
    ];
    if let Some(w) = lock(&core.calendars).dav_attempts.wait_s(&keys, now) {
        let mut r = StatusCode::TOO_MANY_REQUESTS.into_response();
        if let Ok(v) = HeaderValue::from_str(&w.to_string()) {
            r.headers_mut().insert(header::RETRY_AFTER, v);
        }
        return Err(Box::new(r));
    }
    let hash = crate::access::hash_secret(&passwords::normal(secret));
    match found.filter(|p| same(&p.hash, &hash)) {
        Some(p) => {
            lock(&core.calendars).dav_attempts.succeeded(&keys[..1]);
            passwords::used(core, &p.login, now);
            Ok(p)
        }
        None => {
            lock(&core.calendars).dav_attempts.failed(&keys, now);
            Err(Box::new(unauthorized()))
        }
    }
}

async fn serve(State(core): State<Arc<Core>>, req: Request) -> Response {
    // A demo has no app passwords.
    if core.demo.is_some() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(_permit) = CLIENTS.try_acquire() else {
        return (StatusCode::SERVICE_UNAVAILABLE, [(header::RETRY_AFTER, "5")]).into_response();
    };
    let (parts, body) = req.into_parts();
    let from = crate::api::attempts_address(&parts.extensions);
    let peer = crate::api::peer_of(&parts.extensions);
    let pw = match signed_in(&core, &parts.headers, from) {
        Ok(p) => p,
        Err(r) => return *r,
    };
    let Some(store) = PersonStore::new(&core, &pw, peer).await else {
        return unauthorized();
    };
    let body = match axum::body::to_bytes(body, server::MAX_PUT + 1).await {
        Ok(b) => b,
        Err(_) => return StatusCode::PAYLOAD_TOO_LARGE.into_response(),
    };
    let h = |n: &str| parts.headers.get(n).and_then(|v| v.to_str().ok());
    let a = server::handle(
        &store,
        Req {
            method: parts.method.as_str(),
            path: parts.uri.path(),
            depth: h("depth"),
            if_match: h("if-match"),
            if_none_match: h("if-none-match"),
            body: &body,
        },
    )
    .await;
    let mut r = (
        StatusCode::from_u16(a.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        a.body,
    )
        .into_response();
    for (n, v) in a.headers {
        if let Ok(v) = HeaderValue::from_str(&v) {
            r.headers_mut().insert(n, v);
        }
    }
    r
}

// ------------------------------------------------------------------ the person's calendars

/// One home of the person, as they are let in there now.
struct HomeView {
    p: Principal,
    /// They take reminders from the phone: alarms are served.
    alarms: bool,
}

/// The calendars of one person, at their level, for one request.
pub(crate) struct PersonStore {
    core: Arc<Core>,
    login: String,
    person: String,
    homes: Vec<HomeView>,
    language: String,
}

/// The person's choice of where reminders come from, in a home: the phone
/// when their calendar view says so.
async fn reminders_from_phone(core: &Core, home: &str, person: &str) -> bool {
    let held = lock(&core.calendars)
        .views
        .get(&(home.to_owned(), person.to_owned()))
        .map(|(v, _)| v.clone());
    let doc = match held {
        Some(v) => Some(v),
        None => {
            let (h, p) = (home.to_owned(), person.to_owned());
            core.db
                .call(move |dbs| {
                    dbs.home
                        .query_row(
                            "SELECT doc FROM calendar_view WHERE home = ?1 AND person = ?2",
                            params![h, p],
                            |r| r.get::<_, String>(0),
                        )
                        .optional()
                        .map_err(|e| e.to_string())
                })
                .await
                .ok()
                .flatten()
                .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        }
    };
    doc.and_then(|v| {
        v.pointer("/settings/reminders_from")
            .and_then(serde_json::Value::as_str)
            .map(|s| s == "phone")
    })
    .unwrap_or(false)
}

impl PersonStore {
    /// The person's homes that let them in now from `peer`, each with
    /// their rights there; none when the person is gone.
    async fn new(core: &Arc<Core>, pw: &Password, peer: Option<std::net::IpAddr>) -> Option<PersonStore> {
        let now = now_ms();
        let (homes, language): (Vec<Principal>, String) = {
            let m = lock(&core.model);
            let person = m.people.get(&pw.person)?;
            let ids: Vec<String> = if m.building.on {
                m.building
                    .homes_of(&person.id)
                    .into_iter()
                    .map(str::to_owned)
                    .collect()
            } else {
                m.homes().into_iter().map(|h| h.id.clone()).collect()
            };
            let homes = ids
                .into_iter()
                .filter_map(|home| {
                    let base = crate::building::rights_in(&m, person, &home)?;
                    if crate::access::refusal(&base, m.tz_of(&home), peer, now).is_some() {
                        return None;
                    }
                    Some(Principal {
                        person: person.id.clone(),
                        rights: base,
                        read_all: false,
                        token: pw.id.clone(),
                        kind: passwords::KIND.to_owned(),
                        home,
                        installation: Right::None,
                        building: m.building.on,
                    })
                })
                .collect();
            let lang = m.language_of(&person.id);
            (homes, lang)
        };
        let mut views = Vec::with_capacity(homes.len());
        for p in homes {
            views.push(HomeView {
                alarms: reminders_from_phone(core, &p.home, &p.person).await,
                p,
            });
        }
        let homes = views;
        Some(PersonStore {
            core: core.clone(),
            login: pw.login.clone(),
            person: pw.person.clone(),
            homes,
            language,
        })
    }

    /// The home and the calendar a path segment names, if the person is
    /// served it: a device id, or a holiday layer (`holidays:<area>`).
    fn find(&self, segment: &str) -> Option<(&HomeView, String)> {
        let (home, id) = segment.split_once('~')?;
        let hv = self.homes.iter().find(|h| h.p.home == home)?;
        Some((hv, id.to_owned()))
    }

    /// The person's view of a calendar kept in HomeSM.
    fn asker(&self, hv: &HomeView, id: &str) -> Option<Asker> {
        api::may(&self.core, &hv.p, id, Right::See)
            .ok()
            .filter(|a| a.cal.kept() && !a.cal.sharing.hidden)
    }

    fn writer(&self) -> Writer {
        Writer {
            person: Some(self.person.clone()),
            cause: Some(homesm_base::Cause {
                by: homesm_base::CauseBy::Person,
                id: Some(self.person.clone()),
                parent: None,
            }),
        }
    }

    async fn rows(&self, id: &str, range: Option<(i64, i64)>) -> Vec<Row> {
        let id2 = id.to_owned();
        self.core
            .db
            .call(move |dbs| store::of_calendar(&dbs.home, &id2, range, true))
            .await
            .unwrap_or_default()
    }

    async fn row(&self, id: &str, event: &str) -> Option<Row> {
        let (id2, ev2) = (id.to_owned(), event.to_owned());
        self.core
            .db
            .call(move |dbs| store::one(&dbs.home, &id2, &ev2))
            .await
            .ok()
            .flatten()
    }

    /// One event as served to this person: its iCalendar at their level, and
    /// whether they may write it.
    fn object_of(&self, hv: &HomeView, a: &Asker, r: &Row, skipped: &[When], name: String) -> Option<Object> {
        let s = cal::seen(&a.viewer, Surface::CalDav, &api::row_item(r, &a.cal))?;
        let shown = shown_of(s.detail);
        let tz = self.core.home_time_zone(&a.cal.home);
        let ics = kept::write_shown(
            "",
            &[Written {
                event: &r.event,
                shown,
                skipped,
            }],
            &tz,
            r.changed,
            kept::Options {
                alarms: hv.alarms,
                attendees: true,
            },
        );
        Some(Object {
            name,
            ics,
            writable: a.writes() && s.detail == Detail::Full,
        })
    }

    /// The names phones gave events of a calendar, by event.
    async fn hrefs(&self, id: &str) -> HashMap<String, String> {
        let id2 = id.to_owned();
        self.core
            .db
            .call(move |dbs| {
                let mut st = dbs
                    .home
                    .prepare("SELECT name, event FROM calendar_href WHERE calendar = ?1")
                    .map_err(|e| e.to_string())?;
                let v: Vec<(String, String)> = st
                    .query_map(params![id2], |r| Ok((r.get(1)?, r.get(0)?)))
                    .map_err(|e| e.to_string())?
                    .flatten()
                    .collect();
                Ok(v.into_iter().collect())
            })
            .await
            .unwrap_or_default()
    }

    /// The event an object's name is, in a calendar kept in HomeSM.
    async fn event_named(&self, id: &str, name: &str) -> Option<String> {
        let (id2, n2) = (id.to_owned(), name.to_owned());
        let given: Option<String> = self
            .core
            .db
            .call(move |dbs| {
                dbs.home
                    .query_row(
                        "SELECT event FROM calendar_href WHERE calendar = ?1 AND name = ?2",
                        params![id2, n2],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| e.to_string())
            })
            .await
            .ok()
            .flatten();
        if given.is_some() {
            return given;
        }
        let stem = name.strip_suffix(".ics")?;
        if stem.starts_with("h-") && stem.len() == 34 {
            // A UID named by its hash: the calendar's events are looked through.
            return self
                .rows(id, None)
                .await
                .into_iter()
                .map(|r| r.event.uid)
                .find(|u| default_name(u) == name);
        }
        Some(stem.to_owned())
    }

    fn holidays(&self, hv: &HomeView) -> Vec<(String, Vec<Object>)> {
        let tz = self.core.home_time_zone(&hv.p.home);
        let today = tz.local_day(now_ms());
        let mut by: Vec<(String, Vec<Object>)> = Vec::new();
        for (area, d) in crate::holidays::layer(
            &self.core,
            &hv.p.home,
            Some(&self.person),
            today - HOLIDAYS_BACK,
            today + HOLIDAYS_AHEAD,
        ) {
            let doc = self.core.holidays.store.country(&d.country);
            let title: String = doc
                .as_ref()
                .map_or_else(
                    || d.id.to_string(),
                    |doc| d.name_in(&self.language, &doc.languages),
                )
                .chars()
                .take(100)
                .collect();
            let uid = format!("{}-{}@holidays.home-sm.com", d.id, date_basic(d.date));
            let ics = holiday_ics(&uid, d.date, d.date, &title);
            put(&mut by, format!("holidays:{area}"), &uid, ics);
        }
        // School holidays, each period one all-day event over its days, on
        // the school layer, as the tab shows them.
        for (area, s, langs) in crate::holidays::school_layer(
            &self.core,
            &hv.p.home,
            Some(&self.person),
            today - HOLIDAYS_BACK,
            today + HOLIDAYS_AHEAD,
        ) {
            let title: String = s.name_in(&self.language, &langs).chars().take(100).collect();
            let uid =
                format!("school-{}-{}@holidays.home-sm.com", s.area, date_basic(s.from)).replace(':', "-");
            let ics = holiday_ics(&uid, s.from, s.until, &title);
            put(&mut by, format!("holidays:{area}"), &uid, ics);
        }
        by
    }
}

/// Adds a holiday's object to its layer's.
fn put(by: &mut Vec<(String, Vec<Object>)>, layer: String, uid: &str, ics: String) {
    let o = Object {
        name: default_name(uid),
        ics,
        writable: false,
    };
    match by.iter_mut().find(|(c, _)| *c == layer) {
        Some((_, l)) => l.push(o),
        None => by.push((layer, vec![o])),
    }
}

/// The name an event goes by when no phone gave it one: its UID and `.ics`,
/// or for a UID that is no plain path segment its hash.
pub fn default_name(uid: &str) -> String {
    let plain = !uid.is_empty()
        && uid.len() <= 200
        && uid.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'@' | b'+' | b'=' | b'~')
        })
        && !uid.starts_with("h-");
    if plain {
        format!("{uid}.ics")
    } else {
        let tag = homesm_dav::etag(uid.as_bytes());
        format!("h-{}.ics", tag.trim_matches('"'))
    }
}

fn shown_of(d: Detail) -> Shown {
    match d {
        Detail::Full => Shown::Full,
        Detail::Titles => Shown::Titles,
        Detail::Busy => Shown::Busy,
    }
}

fn date_basic(day: i64) -> String {
    let (y, m, d) = civil_from_days(day);
    format!("{y:04}{m:02}{d:02}")
}

/// iCalendar's escaping of a text value, and a content line folded at 75
/// octets.
fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            c => out.push(c),
        }
    }
    out
}

fn line(out: &mut String, text: &str) {
    let mut n = 0;
    for c in text.chars() {
        if n + c.len_utf8() > 75 {
            out.push_str("\r\n ");
            n = 1;
        }
        out.push(c);
        n += c.len_utf8();
    }
    out.push_str("\r\n");
}

/// A holiday as a read-only all-day event from its first day to its last,
/// both counted.
fn holiday_ics(uid: &str, day: i64, last: i64, title: &str) -> String {
    let mut out = String::new();
    for l in [
        "BEGIN:VCALENDAR".to_owned(),
        "VERSION:2.0".to_owned(),
        "PRODID:-//HomeSM//HomeSM//EN".to_owned(),
        "BEGIN:VEVENT".to_owned(),
        format!("UID:{}", esc(uid)),
        format!("DTSTAMP:{}T000000Z", date_basic(day)),
        format!("DTSTART;VALUE=DATE:{}", date_basic(day)),
        format!("DTEND;VALUE=DATE:{}", date_basic(last.max(day) + 1)),
        format!("SUMMARY:{}", esc(title)),
        "TRANSP:TRANSPARENT".to_owned(),
        "END:VEVENT".to_owned(),
        "END:VCALENDAR".to_owned(),
    ] {
        line(&mut out, &l);
    }
    out
}

fn utc_basic(t: i64) -> String {
    let s = homesm_base::time::format_rfc3339(t - t.rem_euclid(1000));
    let b: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    format!("{}T{}Z", b.get(0..8).unwrap_or(""), b.get(8..14).unwrap_or(""))
}

/// An event's occurrences from `from` to `to` as events of their own
/// (CalDAV's `expand`): each with its UID and, for a repeat, its
/// `RECURRENCE-ID`, its times in UTC (dates for whole days), at its level.
fn expanded(r: &Row, list: &[cal::Occurrence], shown: Shown, tz: &homesm_base::tz::TimeZone) -> String {
    let mut out = String::new();
    line(&mut out, "BEGIN:VCALENDAR");
    line(&mut out, "VERSION:2.0");
    line(&mut out, "PRODID:-//HomeSM//HomeSM//EN");
    for o in list {
        let c = &o.occurrence;
        line(&mut out, "BEGIN:VEVENT");
        line(&mut out, &format!("UID:{}", esc(&r.event.uid)));
        line(&mut out, &format!("DTSTAMP:{}", utc_basic(r.changed)));
        if let Some((_, rid)) = c.occurrence.rsplit_once('~') {
            if rid.len() == 8 {
                line(&mut out, &format!("RECURRENCE-ID;VALUE=DATE:{rid}"));
            } else {
                line(&mut out, &format!("RECURRENCE-ID:{rid}"));
            }
        }
        if c.all_day {
            let z = c
                .zone
                .as_deref()
                .and_then(homesm_base::tz::TimeZone::named)
                .unwrap_or_else(|| tz.clone());
            line(
                &mut out,
                &format!("DTSTART;VALUE=DATE:{}", date_basic(z.local_day(c.starts))),
            );
            line(
                &mut out,
                &format!(
                    "DTEND;VALUE=DATE:{}",
                    date_basic(z.local_day(c.ends).max(z.local_day(c.starts) + 1))
                ),
            );
        } else {
            line(&mut out, &format!("DTSTART:{}", utc_basic(c.starts)));
            line(&mut out, &format!("DTEND:{}", utc_basic(c.ends.max(c.starts))));
        }
        match shown {
            Shown::Busy => {
                line(&mut out, "SUMMARY:Busy");
                line(&mut out, "CLASS:PRIVATE");
            }
            _ => {
                line(
                    &mut out,
                    &format!("SUMMARY:{}", esc(c.title.as_deref().unwrap_or(&r.event.title))),
                );
                if let Some(p) = c.place.as_deref().filter(|p| !p.is_empty()) {
                    line(&mut out, &format!("LOCATION:{}", esc(p)));
                }
                if shown == Shown::Full && r.event.private {
                    line(&mut out, "CLASS:PRIVATE");
                }
            }
        }
        if let Some(s) = c.status.as_deref().filter(|s| *s != "confirmed") {
            line(&mut out, &format!("STATUS:{}", s.to_ascii_uppercase()));
        }
        if c.busy == Some(false) {
            line(&mut out, "TRANSP:TRANSPARENT");
        }
        if shown == Shown::Full
            && let Some(n) = r.event.notes.as_deref().filter(|n| !n.is_empty())
        {
            line(&mut out, &format!("DESCRIPTION:{}", esc(n)));
        }
        line(&mut out, "END:VEVENT");
    }
    line(&mut out, "END:VCALENDAR");
    out
}

/// What a `PUT` expects of what is there, checked against what this person
/// is served of it.
fn check(current: Option<&Object>, expect: &Expect) -> Result<(), Refusal> {
    match (expect, current) {
        (Expect::Absent, Some(_)) => Err(Refusal::Precondition),
        (Expect::Tag(_), None) => Err(Refusal::Precondition),
        (Expect::Tag(t), Some(c)) if homesm_dav::etag(c.ics.as_bytes()) != *t => Err(Refusal::Precondition),
        _ => Ok(()),
    }
}

/// What a phone sent made into an event of the calendar: the event whole
/// as read, with what only HomeSM keeps of it from the event there was.
/// Reminders come from the phone only for a person who takes them from it;
/// the days a holiday-aware repeat leaves out are HomeSM's, not dates left
/// out by hand.
fn row_from(
    mut e: kept::Event,
    old: Option<&Row>,
    id: &str,
    alarms: bool,
    skipped: &[When],
    home_zone: &str,
) -> Result<Row, Refusal> {
    if e.title.trim().is_empty() {
        e.title = "(no title)".into();
    }
    e.title = e.title.chars().take(super::MAX_TITLE).collect();
    e.notes = e.notes.map(|n| n.chars().take(super::MAX_NOTES).collect());
    e.place = e.place.map(|p| p.chars().take(kept::MAX_PLACE).collect());
    e.tags.truncate(kept::MAX_TAGS);
    if e.repeat.as_ref().is_some_and(|r| r.len() > edit::MAX_RULE) {
        return Err(Refusal::Invalid("a repeat rule of at most 256 characters".into()));
    }
    if e.overrides.len() > kept::MAX_OVERRIDES {
        return Err(Refusal::Invalid("at most 100 changed occurrences".into()));
    }
    e.except.retain(|x| !skipped.contains(x));
    if e.except.len() > edit::MAX_EXCEPT {
        return Err(Refusal::Invalid("at most 100 occurrences left out".into()));
    }
    if e.zone.as_deref() == Some(home_zone) {
        e.zone = None;
    }
    let now = now_ms();
    let mut row = match old {
        Some(o) => {
            if !alarms {
                e.reminders = o.event.reminders.clone();
            }
            e.sequence = e.sequence.max(o.event.sequence + 1);
            // The place's point and zone stay while its text does (a phone
            // may leave GEO out); a new text has neither but its own GEO.
            if e.place == o.event.place && e.point.is_none() {
                e.point = o.event.point;
            }
            let mut r = o.clone();
            if e.place != o.event.place {
                r.place_zone = None;
            }
            r.event = e;
            r
        }
        None => {
            if !alarms {
                e.reminders.clear();
            }
            let created = e.created.unwrap_or(now);
            let mut r = Row::new(id, e, now);
            r.created = created;
            r
        }
    };
    if row.event.repeat.is_none() {
        row.repeat_skip = None;
    }
    row.calendar = id.to_owned();
    row.changed = now;
    Ok(row)
}

impl Store for PersonStore {
    fn login(&self) -> &str {
        &self.login
    }

    async fn calendars(&self) -> Vec<DavCalendar> {
        let counters: HashMap<String, (u64, u64)> = self
            .core
            .db
            .call(|dbs| {
                let mut st = dbs
                    .home
                    .prepare("SELECT device, changes, tombstones_from FROM calendar")
                    .map_err(|e| e.to_string())?;
                let v: Vec<(String, (u64, u64))> = st
                    .query_map([], |r| {
                        Ok((
                            r.get(0)?,
                            (
                                r.get::<_, i64>(1)?.max(0) as u64,
                                r.get::<_, i64>(2)?.max(0) as u64,
                            ),
                        ))
                    })
                    .map_err(|e| e.to_string())?
                    .flatten()
                    .collect();
                Ok(v.into_iter().collect())
            })
            .await
            .unwrap_or_default();
        let several = self.homes.len() > 1;
        let mut out = Vec::new();
        for hv in &self.homes {
            let home_name = lock(&self.core.model).home_name(&hv.p.home);
            for id in api::visible(&self.core, &hv.p) {
                let Some(a) = self.asker(hv, &id) else { continue };
                let name = lock(&self.core.model)
                    .devices
                    .get(&id)
                    .map(|d| d.name.clone())
                    .unwrap_or_default();
                let (sync, floor) = counters.get(&id).copied().unwrap_or((0, 0));
                let writable = a.writes();
                let level = match a.level.detail() {
                    Some(Detail::Full) => 'f',
                    Some(Detail::Titles) => 't',
                    _ => 'b',
                };
                out.push(DavCalendar {
                    id: format!("{}~{id}", hv.p.home),
                    name: if several {
                        format!("{name} ({home_name})")
                    } else {
                        name
                    },
                    colour: a
                        .cal
                        .colour
                        .as_deref()
                        .and_then(|c| COLOURS.iter().find(|(n, _)| *n == c))
                        .map(|(_, h)| (*h).to_owned()),
                    order: out.len() as u32,
                    writable,
                    sync,
                    floor,
                    view: format!(
                        "{level}{}{}",
                        if hv.alarms { 'a' } else { 'n' },
                        if writable { 'w' } else { 'r' }
                    ),
                });
            }
            for (id, objs) in self.holidays(hv) {
                let all: String = objs.iter().map(|o| o.ics.as_str()).collect();
                let tag = homesm_dav::etag(all.as_bytes());
                let area = id.trim_start_matches("holidays:");
                // A region's own school layer: "School holidays · Bavaria".
                let (word, area) = match area.strip_suffix(crate::holidays::SCHOOL_LAYER) {
                    Some(region) => (
                        homesm_words::text(&self.language, key!("calendar.school_holidays")),
                        region,
                    ),
                    None => (
                        homesm_words::text(&self.language, key!("calendar.holidays")),
                        area,
                    ),
                };
                out.push(DavCalendar {
                    id: format!("{}~{id}", hv.p.home),
                    name: format!(
                        "{word} · {}",
                        super::api::area_label(&self.core, area, &self.language)
                    ),
                    colour: Some("#876000".into()),
                    order: out.len() as u32,
                    writable: false,
                    sync: 0,
                    floor: 0,
                    view: format!("h{}", tag.trim_matches('"').get(0..12).unwrap_or("0")),
                });
            }
        }
        out
    }

    async fn objects(&self, calendar: &str, range: Option<(i64, i64)>) -> Option<Vec<Object>> {
        let (hv, id) = self.find(calendar)?;
        if id.starts_with("holidays:") {
            return self
                .holidays(hv)
                .into_iter()
                .find(|(c, _)| *c == id)
                .map(|(_, l)| l)
                .or(Some(Vec::new()));
        }
        let a = self.asker(hv, &id)?;
        let rows = self.rows(&id, range).await;
        let names = self.hrefs(&id).await;
        let skipped = api::skipped_days(&self.core, &a.cal.home, &rows);
        Some(
            rows.iter()
                .enumerate()
                .filter_map(|(k, r)| {
                    let name = names
                        .get(&r.event.uid)
                        .cloned()
                        .unwrap_or_else(|| default_name(&r.event.uid));
                    self.object_of(hv, &a, r, skipped.get(k).map(Vec::as_slice).unwrap_or(&[]), name)
                })
                .collect(),
        )
    }

    async fn object(&self, calendar: &str, name: &str) -> Option<Object> {
        let (hv, id) = self.find(calendar)?;
        if id.starts_with("holidays:") {
            return self
                .holidays(hv)
                .into_iter()
                .find(|(c, _)| *c == id)?
                .1
                .into_iter()
                .find(|o| o.name == name);
        }
        let a = self.asker(hv, &id)?;
        let event = self.event_named(&id, name).await?;
        let r = self.row(&id, &event).await?;
        let names = self.hrefs(&id).await;
        let served = names
            .get(&r.event.uid)
            .cloned()
            .unwrap_or_else(|| default_name(&r.event.uid));
        if served != name {
            return None;
        }
        let skipped = api::skipped_days(&self.core, &a.cal.home, std::slice::from_ref(&r));
        self.object_of(
            hv,
            &a,
            &r,
            skipped.first().map(Vec::as_slice).unwrap_or(&[]),
            served,
        )
    }

    async fn changes(&self, calendar: &str, since: u64) -> Option<(Vec<String>, Vec<String>)> {
        let (hv, id) = self.find(calendar)?;
        if id.starts_with("holidays:") {
            // A holiday layer's token names what it holds: one that still
            // stands has nothing new.
            return Some((Vec::new(), Vec::new()));
        }
        self.asker(hv, &id)?;
        let id2 = id.clone();
        let since = since as i64;
        let (changed, removed, floor): (Vec<String>, Vec<String>, i64) = self
            .core
            .db
            .call(move |dbs| {
                let ids = |sql: &str| -> Result<Vec<String>, String> {
                    let mut st = dbs.home.prepare(sql).map_err(|e| e.to_string())?;
                    let v = st
                        .query_map(params![id2, since], |r| r.get::<_, String>(0))
                        .map_err(|e| e.to_string())?
                        .flatten()
                        .collect();
                    Ok(v)
                };
                let changed = ids("SELECT id FROM calendar_event WHERE calendar = ?1 AND change > ?2")?;
                let removed = ids("SELECT id FROM calendar_tombstone WHERE calendar = ?1 AND change > ?2")?;
                let floor: i64 = dbs
                    .home
                    .query_row(
                        "SELECT tombstones_from FROM calendar WHERE device = ?1",
                        params![id2],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?
                    .unwrap_or(0);
                Ok((changed, removed, floor))
            })
            .await
            .ok()?;
        if since < floor {
            return None;
        }
        let names = self.hrefs(&id).await;
        let name = |u: &String| names.get(u).cloned().unwrap_or_else(|| default_name(u));
        Some((
            changed.iter().map(name).collect(),
            removed.iter().map(name).collect(),
        ))
    }

    async fn put(&self, calendar: &str, name: &str, ics: &str, expect: Expect) -> Result<bool, Refusal> {
        let (hv, id) = self.find(calendar).ok_or(Refusal::NotFound)?;
        if id.starts_with("holidays:") {
            return Err(Refusal::Forbidden);
        }
        let a = self.asker(hv, &id).ok_or(Refusal::NotFound)?;
        if !a.writes() {
            return Err(Refusal::Forbidden);
        }
        let tz = self.core.home_time_zone(&a.cal.home);
        let (events, _) = homesm_ical::ical::events(ics.as_bytes(), &tz).map_err(Refusal::Invalid)?;
        let mut events = events.into_iter();
        let e = events
            .next()
            .ok_or_else(|| Refusal::Invalid("no event in the object".into()))?;
        if events.any(|x| x.uid != e.uid) {
            return Err(Refusal::Invalid("one event in an object".into()));
        }
        if e.uid.is_empty() || e.uid.len() > 256 {
            return Err(Refusal::Invalid("a UID of 1 to 256 characters".into()));
        }
        let named = self.event_named(&id, name).await;
        let named_row = match &named {
            Some(ev) => self.row(&id, ev).await,
            None => None,
        };
        let names = self.hrefs(&id).await;
        let old = match named_row {
            Some(r) if r.event.uid != e.uid => {
                return Err(Refusal::Invalid("an event's UID does not change".into()));
            }
            Some(r) => Some(r),
            None => {
                if let Some(other) = self.row(&id, &e.uid).await {
                    let at = names
                        .get(&other.event.uid)
                        .cloned()
                        .unwrap_or_else(|| default_name(&other.event.uid));
                    return Err(Refusal::UidConflict(at));
                }
                None
            }
        };
        let skipped = match &old {
            Some(r) => api::skipped_days(&self.core, &a.cal.home, std::slice::from_ref(r))
                .into_iter()
                .next()
                .unwrap_or_default(),
            None => Vec::new(),
        };
        let current = match &old {
            Some(r) => {
                let served = names
                    .get(&r.event.uid)
                    .cloned()
                    .unwrap_or_else(|| default_name(&r.event.uid));
                let o = self.object_of(hv, &a, r, &skipped, served);
                if o.as_ref().is_none_or(|o| !o.writable) {
                    return Err(Refusal::Forbidden);
                }
                o
            }
            None => None,
        };
        check(current.as_ref(), &expect)?;
        let row = row_from(e, old.as_ref(), &id, hv.alarms, &skipped, &tz.name)?;
        let href = (old.is_none() && name != default_name(&row.event.uid)).then(|| name.to_owned());
        let created = old.is_none();
        match edit::put_whole(&self.core, &id, row, old.as_ref(), href, &self.writer()).await {
            Ok(_) => Ok(created),
            Err(e) if e.code == "limit_reached" => Err(Refusal::Full),
            Err(e) if e.status == StatusCode::BAD_REQUEST => Err(Refusal::Invalid(e.message)),
            Err(_) => Err(Refusal::Unavailable),
        }
    }

    async fn delete(&self, calendar: &str, name: &str, expect: Expect) -> Result<(), Refusal> {
        let (hv, id) = self.find(calendar).ok_or(Refusal::NotFound)?;
        if id.starts_with("holidays:") {
            return Err(Refusal::Forbidden);
        }
        let a = self.asker(hv, &id).ok_or(Refusal::NotFound)?;
        let event = self.event_named(&id, name).await.ok_or(Refusal::NotFound)?;
        let r = self.row(&id, &event).await.ok_or(Refusal::NotFound)?;
        let skipped = api::skipped_days(&self.core, &a.cal.home, std::slice::from_ref(&r));
        let o = self
            .object_of(
                hv,
                &a,
                &r,
                skipped.first().map(Vec::as_slice).unwrap_or(&[]),
                name.to_owned(),
            )
            .ok_or(Refusal::NotFound)?;
        if !o.writable {
            return Err(Refusal::Forbidden);
        }
        check(Some(&o), &expect)?;
        // A phone's calendar app undoes nothing: what undoes it is dropped.
        edit::remove(&self.core, &id, &event, None, Scope::All, &self.writer())
            .await
            .map(|_| ())
            .map_err(|_| Refusal::Unavailable)
    }

    async fn expand(&self, calendar: &str, name: &str, from: i64, to: i64) -> Option<(String, usize)> {
        let (hv, id) = self.find(calendar)?;
        if id.starts_with("holidays:") {
            return None;
        }
        let a = self.asker(hv, &id)?;
        let event = self.event_named(&id, name).await?;
        let r = self.row(&id, &event).await?;
        let s = cal::seen(&a.viewer, Surface::CalDav, &api::row_item(&r, &a.cal))?;
        let tz = self.core.home_time_zone(&a.cal.home);
        let skips = super::Skips::of(&self.core, &a.cal.home, from, to);
        let (list, _) = super::expand_rows(
            std::slice::from_ref(&r),
            &a.cal.sharing.people,
            &tz,
            &skips,
            from,
            to,
        );
        let list: Vec<cal::Occurrence> = list
            .into_iter()
            .filter(|o| o.occurrence.starts < to && o.occurrence.ends > from)
            .take(server::MAX_EXPANDED + 1)
            .collect();
        let n = list.len();
        Some((expanded(&r, &list, shown_of(s.detail), &tz), n))
    }
}

/// The names phones gave events that are gone, with neither the event nor
/// its tombstone left, are let go (with the tombstones' trim).
pub fn trim_hrefs(conn: &rusqlite::Connection, calendar: &str) -> Result<(), String> {
    conn.execute(
        "DELETE FROM calendar_href WHERE calendar = ?1
           AND event NOT IN (SELECT id FROM calendar_event WHERE calendar = ?1)
           AND event NOT IN (SELECT id FROM calendar_tombstone WHERE calendar = ?1)",
        params![calendar],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_objects() {
        assert_eq!(default_name("k3m9q2@homesm"), "k3m9q2@homesm.ics");
        assert_eq!(default_name("A1B2-C3D4"), "A1B2-C3D4.ics");
        let odd = default_name("a/b c");
        assert!(
            odd.starts_with("h-") && odd.ends_with(".ics") && odd.len() == 38,
            "{odd}"
        );
        assert_eq!(default_name("a/b c"), odd);
        assert!(default_name("h-x").starts_with("h-") && default_name("h-x").len() == 38);
    }

    #[test]
    fn a_holiday_is_a_day_of_its_own() {
        let day = homesm_base::time::days_from_civil;
        let t = holiday_ics(
            "x@holidays.home-sm.com",
            day(2026, 12, 25),
            day(2026, 12, 25),
            "Weihnachten",
        );
        assert!(t.contains("DTSTART;VALUE=DATE:20261225\r\n") && t.contains("DTEND;VALUE=DATE:20261226\r\n"));
        assert!(t.contains("TRANSP:TRANSPARENT"));
        // School holidays: one event over their days, the last counted.
        let t = holiday_ics(
            "s@holidays.home-sm.com",
            day(2026, 12, 21),
            day(2027, 1, 2),
            "Weihnachtsferien",
        );
        assert!(t.contains("DTSTART;VALUE=DATE:20261221\r\n") && t.contains("DTEND;VALUE=DATE:20270103\r\n"));
    }
}
