//! The CalDAV server for HomeSM's own calendars, as a phone's calendar app
//! reads and writes them: the paths under `/dav/`, and what each request
//! answers (docs/contracts/api.md, "Calendars on other devices").
//!
//! ```text
//! /.well-known/caldav                    → /dav/ (the core redirects)
//! /dav/                                  the root: who is signed in
//! /dav/principals/<login>/               the person's principal
//! /dav/calendars/<login>/                their calendar home
//! /dav/calendars/<login>/<calendar>/     one calendar (its id carries its home)
//! /dav/calendars/<login>/<calendar>/<n>  one event, an iCalendar object
//! ```
//!
//! The core gives a [`Store`] for the person who asks, with every calendar
//! and object already at that person's level: a calendar or object served
//! below `full` comes with `writable` false, its privilege set lacks
//! `write-content`, and `PUT` and `DELETE` on it are refused with 403 and
//! `DAV:need-privileges`, so a redacted copy never overwrites the real
//! event. ETags come from the bytes served ([`crate::etag`]) and a
//! calendar's sync token from its change counter and the way this person
//! sees it ([`Calendar::view`]), so a change of level reaches the phone.
//!
//! Limits: a `PUT` body of [`MAX_PUT`], an XML body of [`MAX_BODY`],
//! [`MAX_HREFS`] hrefs a multiget, `Depth: infinity` refused, a
//! `calendar-query` with `expand` or `limit-recurrence-set` over at most
//! [`MAX_RANGE_MS`], an `expand` of at most [`MAX_EXPANDED`] occurrences
//! ([`Store::expand`] works them out). The number of clients at once is
//! the core's.

use std::future::Future;

use crate::ns::{CALDAV, CS, DAV, ICAL};
use crate::xml::{self, Element};
use crate::{encode_segment, etag, href_path, status_line};

/// The root of every path.
pub const BASE: &str = "/dav/";
/// The largest `PUT` body: one event with its overrides.
pub const MAX_PUT: usize = 256 * 1024;
/// The largest `PROPFIND`, `PROPPATCH` or `REPORT` body.
pub const MAX_BODY: usize = 64 * 1024;
/// Hrefs in one `calendar-multiget`.
pub const MAX_HREFS: usize = 200;
/// The longest stretch an `expand` or `limit-recurrence-set` covers.
pub const MAX_RANGE_MS: i64 = 92 * 86_400_000;
/// Occurrences one `calendar-query` with `expand` gives, all its objects
/// together; past them it is refused with `CALDAV:supported-filter`.
pub const MAX_EXPANDED: usize = 2_000;
/// The prefix of a sync token; the rest is the view and the counter.
pub const SYNC_PREFIX: &str = "http://home-sm.com/ns/sync/";

/// One calendar as this person is served it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Calendar {
    /// Its path segment: the home's id and the calendar's (`h1~d_family`).
    pub id: String,
    pub name: String,
    /// `#RRGGBB`, Apple's `calendar-color`.
    pub colour: Option<String>,
    pub order: u32,
    /// The person may add events to it and change them (they see it at
    /// `full` and may edit it).
    pub writable: bool,
    /// The calendar's change counter.
    pub sync: u64,
    /// The oldest counter its tombstones still answer from: a token older
    /// than it is answered `DAV:valid-sync-token`.
    pub floor: u64,
    /// How this person sees it (their level, whether alarms are left out):
    /// a token or a ctag of another view is no longer valid.
    pub view: String,
}

impl Calendar {
    /// Its sync token, which is also its `getctag`.
    pub fn token(&self) -> String {
        format!("{SYNC_PREFIX}{}-{}", self.view, self.sync)
    }
}

/// One event as this person is served it: its file name in the calendar
/// and its iCalendar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Object {
    pub name: String,
    pub ics: String,
    /// Served at `full` in a calendar the person may write.
    pub writable: bool,
}

/// What a `PUT` or a `DELETE` expects of what is there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expect {
    /// Nothing asked.
    Any,
    /// `If-None-Match: *`: nothing may be there.
    Absent,
    /// `If-Match`: what is there must have this ETag ([`crate::etag`] of
    /// what this person is served).
    Tag(String),
}

/// Why a write was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    NotFound,
    /// Not written by this person, or served below `full`.
    Forbidden,
    /// `If-Match` or `If-None-Match` did not hold.
    Precondition,
    /// Its UID is another event's, at this href.
    UidConflict(String),
    /// Not one event, or past a limit; the text says why.
    Invalid(String),
    /// The calendar has as many events as it may.
    Full,
    /// The store cannot be written now.
    Unavailable,
}

/// The person's calendars, at their level, from the core.
pub trait Store: Send + Sync {
    /// The person's login name: the principal's path segment.
    fn login(&self) -> &str;
    /// Every calendar the person is served, in order.
    fn calendars(&self) -> impl Future<Output = Vec<Calendar>> + Send;
    /// A calendar's objects; with `range`, those overlapping it. `None`
    /// for a calendar the person is not served.
    fn objects(
        &self,
        calendar: &str,
        range: Option<(i64, i64)>,
    ) -> impl Future<Output = Option<Vec<Object>>> + Send;
    fn object(&self, calendar: &str, name: &str) -> impl Future<Output = Option<Object>> + Send;
    /// The names changed and removed since the counter `since`; `None`
    /// when the tombstones no longer cover it.
    fn changes(
        &self,
        calendar: &str,
        since: u64,
    ) -> impl Future<Output = Option<(Vec<String>, Vec<String>)>> + Send;
    /// Writes one event; `Ok(true)` when it was new.
    fn put(
        &self,
        calendar: &str,
        name: &str,
        ics: &str,
        expect: Expect,
    ) -> impl Future<Output = Result<bool, Refusal>> + Send;
    fn delete(
        &self,
        calendar: &str,
        name: &str,
        expect: Expect,
    ) -> impl Future<Output = Result<(), Refusal>> + Send;
    /// An object's occurrences from `from` to `to` as events of their own
    /// (`CALDAV:expand`): each with the object's `UID` and, for a repeat,
    /// its `RECURRENCE-ID`, without `RRULE`, `RDATE` or `EXDATE`, its times
    /// in UTC, at the level the object is served at; and how many there
    /// are. `None` serves the object as it is (a store that does not
    /// expand).
    fn expand(
        &self,
        calendar: &str,
        name: &str,
        from: i64,
        to: i64,
    ) -> impl Future<Output = Option<(String, usize)>> + Send {
        let _ = (calendar, name, from, to);
        async { None }
    }
}

/// A request, as the core read it.
#[derive(Debug, Clone, Copy)]
pub struct Req<'a> {
    pub method: &'a str,
    /// The path, percent-encoded as it came, without the query.
    pub path: &'a str,
    pub depth: Option<&'a str>,
    pub if_match: Option<&'a str>,
    pub if_none_match: Option<&'a str>,
    pub body: &'a [u8],
}

/// The answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

impl Answer {
    fn status(status: u16) -> Answer {
        Answer {
            status,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }
    fn xml(status: u16, body: String) -> Answer {
        Answer {
            status,
            headers: vec![("content-type", "application/xml; charset=utf-8".into())],
            body: body.into_bytes(),
        }
    }
    /// A precondition or postcondition refused (`DAV:error`).
    fn error(status: u16, ns: &str, name: &str) -> Answer {
        Answer::xml(
            status,
            format!(
                "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<d:error{}>{}</d:error>",
                xml::ROOT_NS,
                xml::empty(ns, name)
            ),
        )
    }
    fn header(mut self, name: &'static str, value: impl Into<String>) -> Answer {
        self.headers.push((name, value.into()));
        self
    }
}

/// What a path names.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    Root,
    Principal,
    Home,
    Calendar(String),
    Object(String, String),
}

fn target(path: &str, login: &str) -> Option<Target> {
    let p = href_path(path);
    let rest = p.strip_prefix("/dav")?;
    let parts: Vec<&str> = rest.split('/').filter(|s| !s.is_empty()).collect();
    match parts.as_slice() {
        [] => Some(Target::Root),
        ["principals", l] if *l == login => Some(Target::Principal),
        ["calendars", l] if *l == login => Some(Target::Home),
        ["calendars", l, c] if *l == login => Some(Target::Calendar((*c).to_owned())),
        ["calendars", l, c, n] if *l == login => Some(Target::Object((*c).to_owned(), (*n).to_owned())),
        _ => None,
    }
}

fn principal_href(login: &str) -> String {
    format!("{BASE}principals/{}/", encode_segment(login))
}
fn home_href(login: &str) -> String {
    format!("{BASE}calendars/{}/", encode_segment(login))
}
fn calendar_href(login: &str, cal: &str) -> String {
    format!("{}{}/", home_href(login), encode_segment(cal))
}
fn object_href(login: &str, cal: &str, name: &str) -> String {
    format!("{}{}", calendar_href(login, cal), encode_segment(name))
}

/// Handles one request of the signed-in person.
pub async fn handle<S: Store>(store: &S, req: Req<'_>) -> Answer {
    let login = store.login().to_owned();
    let Some(t) = target(req.path, &login) else {
        return Answer::status(404);
    };
    match req.method {
        "OPTIONS" => Answer::status(200).header("dav", "1, 3, calendar-access").header(
            "allow",
            "OPTIONS, GET, HEAD, PUT, DELETE, PROPFIND, PROPPATCH, REPORT",
        ),
        "PROPFIND" => propfind(store, &login, &t, req).await,
        "REPORT" => report(store, &login, &t, req).await,
        "GET" | "HEAD" => get(store, &t, req).await,
        "PUT" => put(store, &t, req).await,
        "DELETE" => delete(store, &t, req).await,
        "PROPPATCH" => proppatch(req, &t, &login),
        "MKCALENDAR" | "MKCOL" | "MOVE" | "COPY" | "LOCK" | "UNLOCK" => {
            Answer::error(403, DAV, "need-privileges")
        }
        _ => Answer::status(405),
    }
}

fn expect(req: &Req<'_>) -> Expect {
    if req.if_none_match.map(str::trim) == Some("*") {
        Expect::Absent
    } else if let Some(m) = req.if_match {
        Expect::Tag(m.trim().trim_start_matches("W/").to_owned())
    } else {
        Expect::Any
    }
}

fn refused(r: Refusal, login: &str, cal: &str) -> Answer {
    match r {
        Refusal::NotFound => Answer::status(404),
        Refusal::Forbidden => Answer::error(403, DAV, "need-privileges"),
        Refusal::Precondition => Answer::status(412),
        Refusal::UidConflict(other) => Answer::xml(
            409,
            format!(
                "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<d:error{}><c:no-uid-conflict>{}</c:no-uid-conflict></d:error>",
                xml::ROOT_NS,
                xml::text(DAV, "href", &object_href(login, cal, &other))
            ),
        ),
        Refusal::Invalid(why) => Answer {
            status: 400,
            headers: vec![("content-type", "text/plain; charset=utf-8".into())],
            body: why.into_bytes(),
        },
        Refusal::Full => Answer::error(507, CALDAV, "max-resource-size"),
        Refusal::Unavailable => Answer::status(503).header("retry-after", "30"),
    }
}

async fn get<S: Store>(store: &S, t: &Target, req: Req<'_>) -> Answer {
    let Target::Object(cal, name) = t else {
        return Answer::status(405);
    };
    let Some(o) = store.object(cal, name).await else {
        return Answer::status(404);
    };
    let tag = etag(o.ics.as_bytes());
    if req
        .if_none_match
        .is_some_and(|m| m.split(',').any(|x| x.trim() == tag))
    {
        return Answer::status(304).header("etag", tag);
    }
    let body = if req.method == "HEAD" {
        Vec::new()
    } else {
        o.ics.into_bytes()
    };
    Answer {
        status: 200,
        headers: vec![
            ("content-type", "text/calendar; charset=utf-8".into()),
            ("etag", tag),
        ],
        body,
    }
}

async fn put<S: Store>(store: &S, t: &Target, req: Req<'_>) -> Answer {
    let Target::Object(cal, name) = t else {
        return Answer::error(403, DAV, "need-privileges");
    };
    if req.body.len() > MAX_PUT {
        return Answer::error(413, CALDAV, "max-resource-size");
    }
    let Ok(ics) = std::str::from_utf8(req.body) else {
        return Answer::error(400, CALDAV, "valid-calendar-data");
    };
    if !ics.contains("BEGIN:VCALENDAR") || !ics.contains("BEGIN:VEVENT") {
        return Answer::error(403, CALDAV, "supported-calendar-component");
    }
    match store.put(cal, name, ics, expect(&req)).await {
        // What is kept is not byte for byte what came (the origin and copy
        // marks are dropped): no ETag, so the client reads it again.
        Ok(true) => Answer::status(201),
        Ok(false) => Answer::status(204),
        Err(r) => refused(r, store.login(), cal),
    }
}

async fn delete<S: Store>(store: &S, t: &Target, req: Req<'_>) -> Answer {
    let Target::Object(cal, name) = t else {
        return Answer::error(403, DAV, "need-privileges");
    };
    match store.delete(cal, name, expect(&req)).await {
        Ok(()) => Answer::status(204),
        Err(r) => refused(r, store.login(), cal),
    }
}

fn proppatch(req: Req<'_>, t: &Target, login: &str) -> Answer {
    // Nothing of a calendar is changed from a phone: every property asked
    // is refused, in the multistatus the client reads.
    let href = match t {
        Target::Root => BASE.to_owned(),
        Target::Principal => principal_href(login),
        Target::Home => home_href(login),
        Target::Calendar(c) => calendar_href(login, c),
        Target::Object(c, n) => object_href(login, c, n),
    };
    let mut names = Vec::new();
    if req.body.len() <= MAX_BODY
        && let Ok(root) = xml::parse(req.body)
    {
        for set in root.children.iter() {
            if let Some(p) = set.child(DAV, "prop") {
                for c in &p.children {
                    names.push(xml::empty(&c.ns, &c.name));
                }
            }
        }
    }
    let props = xml::wrap(DAV, "prop", &names.concat());
    Answer::xml(
        207,
        multistatus(&[response(&href, &[propstat(&props, 403)])], None),
    )
}

// ---------------------------------------------------------------- PROPFIND

/// The properties asked for: names, or `None` for `allprop` (or no body).
fn asked(body: &[u8]) -> Result<Option<Vec<(String, String)>>, Answer> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }
    if body.len() > MAX_BODY {
        return Err(Answer::status(413));
    }
    let root = xml::parse(body).map_err(|_| Answer::status(400))?;
    if !root.is(DAV, "propfind") {
        return Err(Answer::status(400));
    }
    Ok(root.child(DAV, "prop").map(|p| {
        p.children
            .iter()
            .map(|c| (c.ns.clone(), c.name.clone()))
            .collect()
    }))
}

/// The properties of `allprop`.
const ALL: &[(&str, &str)] = &[
    (DAV, "resourcetype"),
    (DAV, "displayname"),
    (DAV, "getetag"),
    (DAV, "getcontenttype"),
    (DAV, "current-user-principal"),
    (CS, "getctag"),
    (DAV, "sync-token"),
];

/// What a resource answers to one property: its value written, or none.
type Value = Option<String>;

fn privileges(write: bool) -> String {
    let mut p = vec!["read", "read-current-user-privilege-set"];
    if write {
        p.extend(["write", "write-content", "bind", "unbind"]);
    }
    p.iter()
        .map(|n| xml::wrap(DAV, "privilege", &xml::empty(DAV, n)))
        .collect()
}

fn common(login: &str, ns: &str, name: &str) -> Value {
    match (ns, name) {
        (DAV, "current-user-principal") | (DAV, "principal-URL") | (DAV, "owner") => {
            Some(xml::text(DAV, "href", &principal_href(login)))
        }
        (CALDAV, "calendar-home-set") => Some(xml::text(DAV, "href", &home_href(login))),
        _ => None,
    }
}

fn root_prop(login: &str, ns: &str, name: &str) -> Value {
    match (ns, name) {
        (DAV, "resourcetype") => Some(xml::empty(DAV, "collection")),
        (DAV, "displayname") => Some(xml::escape("HomeSM")),
        _ => common(login, ns, name),
    }
}

fn principal_prop(login: &str, ns: &str, name: &str) -> Value {
    match (ns, name) {
        (DAV, "resourcetype") => Some(format!(
            "{}{}",
            xml::empty(DAV, "collection"),
            xml::empty(DAV, "principal")
        )),
        (DAV, "displayname") => Some(xml::escape(login)),
        (DAV, "current-user-privilege-set") => Some(privileges(false)),
        _ => common(login, ns, name),
    }
}

fn home_prop(login: &str, cals: &[Calendar], ns: &str, name: &str) -> Value {
    match (ns, name) {
        (DAV, "resourcetype") => Some(xml::empty(DAV, "collection")),
        (DAV, "displayname") => Some(xml::escape("HomeSM")),
        (DAV, "current-user-privilege-set") => Some(privileges(false)),
        (CS, "getctag") => {
            let all: String = cals.iter().map(Calendar::token).collect::<Vec<_>>().join(",");
            Some(xml::escape(etag(all.as_bytes()).trim_matches('"')))
        }
        _ => common(login, ns, name),
    }
}

fn reports() -> String {
    [
        (CALDAV, "calendar-query"),
        (CALDAV, "calendar-multiget"),
        (DAV, "sync-collection"),
    ]
    .iter()
    .map(|(ns, n)| {
        xml::wrap(
            DAV,
            "supported-report",
            &xml::wrap(DAV, "report", &xml::empty(ns, n)),
        )
    })
    .collect()
}

fn calendar_prop(login: &str, c: &Calendar, ns: &str, name: &str) -> Value {
    match (ns, name) {
        (DAV, "resourcetype") => Some(format!(
            "{}{}",
            xml::empty(DAV, "collection"),
            xml::empty(CALDAV, "calendar")
        )),
        (DAV, "displayname") => Some(xml::escape(&c.name)),
        (CALDAV, "supported-calendar-component-set") => Some("<c:comp name=\"VEVENT\"/>".into()),
        (CALDAV, "supported-calendar-data") => {
            Some("<c:calendar-data content-type=\"text/calendar\" version=\"2.0\"/>".into())
        }
        (CALDAV, "max-resource-size") => Some(MAX_PUT.to_string()),
        (CS, "getctag") | (DAV, "sync-token") => Some(xml::escape(&c.token())),
        (DAV, "current-user-privilege-set") => Some(privileges(c.writable)),
        (DAV, "supported-report-set") => Some(reports()),
        (ICAL, "calendar-color") => c.colour.as_ref().map(|v| xml::escape(v)),
        (ICAL, "calendar-order") => Some(c.order.to_string()),
        _ => common(login, ns, name),
    }
}

const CONTENT_TYPE: &str = "text/calendar; charset=utf-8; component=vevent";

fn object_prop(login: &str, o: &Object, ns: &str, name: &str, data: bool) -> Value {
    match (ns, name) {
        (DAV, "resourcetype") => Some(String::new()),
        (DAV, "getetag") => Some(xml::escape(&etag(o.ics.as_bytes()))),
        (DAV, "getcontenttype") => Some(xml::escape(CONTENT_TYPE)),
        (DAV, "getcontentlength") => Some(o.ics.len().to_string()),
        (DAV, "current-user-privilege-set") => Some(privileges(o.writable)),
        (CALDAV, "calendar-data") if data => Some(xml::escape(&o.ics)),
        _ => common(login, ns, name),
    }
}

fn propstat(props: &str, code: u16) -> String {
    xml::wrap(
        DAV,
        "propstat",
        &format!("{props}{}", xml::text(DAV, "status", &status_line(code))),
    )
}

fn response(href: &str, parts: &[String]) -> String {
    xml::wrap(
        DAV,
        "response",
        &format!("{}{}", xml::text(DAV, "href", href), parts.concat()),
    )
}

fn multistatus(responses: &[String], token: Option<&str>) -> String {
    let mut inner = responses.concat();
    if let Some(t) = token {
        inner.push_str(&xml::text(DAV, "sync-token", t));
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<d:multistatus{}>{inner}</d:multistatus>",
        xml::ROOT_NS
    )
}

/// One resource's response for the names asked (or `allprop`), each found
/// or not.
fn answer_props(
    href: &str,
    names: &Option<Vec<(String, String)>>,
    value: impl Fn(&str, &str) -> Value,
) -> String {
    let list: Vec<(String, String)> = match names {
        Some(n) => n.clone(),
        None => ALL
            .iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect(),
    };
    let (mut found, mut missing) = (String::new(), String::new());
    for (ns, name) in &list {
        match value(ns, name) {
            Some(v) if v.is_empty() => found.push_str(&xml::empty(ns, name)),
            Some(v) => found.push_str(&xml::wrap(ns, name, &v)),
            None if names.is_some() => missing.push_str(&xml::empty(ns, name)),
            None => {}
        }
    }
    let mut parts = Vec::new();
    if !found.is_empty() {
        parts.push(propstat(&xml::wrap(DAV, "prop", &found), 200));
    }
    if !missing.is_empty() {
        parts.push(propstat(&xml::wrap(DAV, "prop", &missing), 404));
    }
    response(href, &parts)
}

async fn propfind<S: Store>(store: &S, login: &str, t: &Target, req: Req<'_>) -> Answer {
    let depth = match req.depth.map(str::trim) {
        None | Some("0") => 0,
        Some("1") => 1,
        Some(_) => return Answer::error(403, DAV, "propfind-finite-depth"),
    };
    let names = match asked(req.body) {
        Ok(n) => n,
        Err(a) => return a,
    };
    let mut out = Vec::new();
    match t {
        Target::Root => {
            out.push(answer_props(BASE, &names, |ns, n| root_prop(login, ns, n)));
            if depth == 1 {
                out.push(answer_props(&principal_href(login), &names, |ns, n| {
                    principal_prop(login, ns, n)
                }));
            }
        }
        Target::Principal => {
            out.push(answer_props(&principal_href(login), &names, |ns, n| {
                principal_prop(login, ns, n)
            }));
        }
        Target::Home => {
            let cals = store.calendars().await;
            out.push(answer_props(&home_href(login), &names, |ns, n| {
                home_prop(login, &cals, ns, n)
            }));
            if depth == 1 {
                for c in &cals {
                    out.push(answer_props(&calendar_href(login, &c.id), &names, |ns, n| {
                        calendar_prop(login, c, ns, n)
                    }));
                }
            }
        }
        Target::Calendar(id) => {
            let cals = store.calendars().await;
            let Some(c) = cals.iter().find(|c| &c.id == id) else {
                return Answer::status(404);
            };
            out.push(answer_props(&calendar_href(login, id), &names, |ns, n| {
                calendar_prop(login, c, ns, n)
            }));
            if depth == 1 {
                let objs = store.objects(id, None).await.unwrap_or_default();
                for o in &objs {
                    out.push(answer_props(&object_href(login, id, &o.name), &names, |ns, n| {
                        object_prop(login, o, ns, n, false)
                    }));
                }
            }
        }
        Target::Object(c, n) => {
            let Some(o) = store.object(c, n).await else {
                return Answer::status(404);
            };
            out.push(answer_props(&object_href(login, c, n), &names, |ns, name| {
                object_prop(login, &o, ns, name, false)
            }));
        }
    }
    Answer::xml(207, multistatus(&out, None))
}

// ---------------------------------------------------------------- REPORT

fn report_props(root: &Element) -> Option<Vec<(String, String)>> {
    root.child(DAV, "prop").map(|p| {
        p.children
            .iter()
            .map(|c| (c.ns.clone(), c.name.clone()))
            .collect()
    })
}

/// iCalendar's UTC (`20261124T070000Z`) or a date in milliseconds.
pub fn parse_utc(s: &str) -> Option<i64> {
    let s = s.trim();
    let date = s.get(0..8)?;
    let y: i64 = date.get(0..4)?.parse().ok()?;
    let m: u32 = date.get(4..6)?.parse().ok()?;
    let d: u32 = date.get(6..8)?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let days = days_from_civil(y, m, d);
    let secs = match s.get(8..) {
        None | Some("") => 0,
        Some(t) => {
            let t = t.strip_prefix('T')?.trim_end_matches('Z');
            let h: i64 = t.get(0..2)?.parse().ok()?;
            let mi: i64 = t.get(2..4)?.parse().ok()?;
            let se: i64 = t.get(4..6)?.parse().ok()?;
            h * 3600 + mi * 60 + se
        }
    };
    Some((days * 86_400 + secs) * 1000)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (i64::from(m) + 9) % 12;
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The time range of a `calendar-query`'s filter, wherever it stands in it.
fn time_range(e: &Element) -> Option<(Option<i64>, Option<i64>)> {
    if e.is(CALDAV, "time-range") {
        return Some((
            e.attr("start").and_then(parse_utc),
            e.attr("end").and_then(parse_utc),
        ));
    }
    e.children.iter().find_map(time_range)
}

fn find<'a>(e: &'a Element, ns: &str, name: &str) -> Option<&'a Element> {
    if e.is(ns, name) {
        return Some(e);
    }
    e.children.iter().find_map(|c| find(c, ns, name))
}

async fn report<S: Store>(store: &S, login: &str, t: &Target, req: Req<'_>) -> Answer {
    if req.body.len() > MAX_BODY {
        return Answer::status(413);
    }
    let Ok(root) = xml::parse(req.body) else {
        return Answer::status(400);
    };
    let Target::Calendar(cal) = t else {
        return Answer::error(403, DAV, "supported-report");
    };
    let cals = store.calendars().await;
    let Some(c) = cals.iter().find(|x| &x.id == cal) else {
        return Answer::status(404);
    };
    let names = report_props(&root);
    let wants_data = names
        .as_ref()
        .is_some_and(|n| n.iter().any(|(ns, name)| ns == CALDAV && name == "calendar-data"));
    let one = |o: &Object| {
        answer_props(&object_href(login, cal, &o.name), &names, |ns, n| {
            object_prop(login, o, ns, n, wants_data)
        })
    };
    // An object served expanded: its own ETag, the expanded text as its data.
    let one_expanded = |o: &Object, text: &str| {
        answer_props(&object_href(login, cal, &o.name), &names, |ns, n| {
            if ns == CALDAV && n == "calendar-data" && wants_data {
                Some(xml::escape(text))
            } else {
                object_prop(login, o, ns, n, false)
            }
        })
    };
    if root.is(CALDAV, "calendar-query") {
        let range = root.child(CALDAV, "filter").and_then(time_range);
        let bounded = range.map(|(a, b)| (a.unwrap_or(i64::MIN / 2), b.unwrap_or(i64::MAX / 2)));
        let expands = find(&root, CALDAV, "expand").or_else(|| find(&root, CALDAV, "limit-recurrence-set"));
        let mut expand = None;
        if let Some(x) = expands {
            let a = x.attr("start").and_then(parse_utc);
            let b = x.attr("end").and_then(parse_utc);
            match (a, b) {
                (Some(a), Some(b)) if b > a && b - a <= MAX_RANGE_MS => {
                    // `limit-recurrence-set` asks only for the overrides in
                    // the range: the object whole answers it.
                    if x.is(CALDAV, "expand") {
                        expand = Some((a, b));
                    }
                }
                _ => return Answer::error(403, CALDAV, "supported-filter"),
            }
        }
        let objs = store.objects(cal, bounded).await.unwrap_or_default();
        let mut out: Vec<String> = Vec::with_capacity(objs.len());
        let mut expanded = 0usize;
        for o in &objs {
            match expand {
                Some((a, b)) if wants_data => match store.expand(cal, &o.name, a, b).await {
                    Some((text, n)) => {
                        expanded += n;
                        if expanded > MAX_EXPANDED {
                            return Answer::error(403, CALDAV, "supported-filter");
                        }
                        if n > 0 {
                            out.push(one_expanded(o, &text));
                        }
                    }
                    None => out.push(one(o)),
                },
                _ => out.push(one(o)),
            }
        }
        return Answer::xml(207, multistatus(&out, None));
    }
    if root.is(CALDAV, "calendar-multiget") {
        let hrefs: Vec<&str> = root.all(DAV, "href").map(Element::trimmed).collect();
        if hrefs.len() > MAX_HREFS {
            return Answer::error(403, DAV, "number-of-matches-within-limits");
        }
        let mut out = Vec::new();
        for h in hrefs {
            let found = match target(h, login) {
                Some(Target::Object(hc, n)) if &hc == cal => store.object(cal, &n).await,
                _ => None,
            };
            out.push(match found {
                Some(o) => one(&o),
                None => xml::wrap(
                    DAV,
                    "response",
                    &format!(
                        "{}{}",
                        xml::text(DAV, "href", h),
                        xml::text(DAV, "status", &status_line(404))
                    ),
                ),
            });
        }
        return Answer::xml(207, multistatus(&out, None));
    }
    if root.is(DAV, "sync-collection") {
        if root.child_text(DAV, "sync-level").is_some_and(|l| l != "1") {
            return Answer::error(403, DAV, "supported-report");
        }
        let token = root.child_text(DAV, "sync-token").unwrap_or_default();
        let mut out = Vec::new();
        if token.is_empty() {
            for o in store.objects(cal, None).await.unwrap_or_default() {
                out.push(one(&o));
            }
            return Answer::xml(207, multistatus(&out, Some(&c.token())));
        }
        let since = token
            .strip_prefix(SYNC_PREFIX)
            .and_then(|r| r.rsplit_once('-'))
            .filter(|(view, _)| *view == c.view)
            .and_then(|(_, n)| n.parse::<u64>().ok())
            .filter(|n| *n >= c.floor && *n <= c.sync);
        let Some(since) = since else {
            return Answer::error(403, DAV, "valid-sync-token");
        };
        let Some((changed, removed)) = store.changes(cal, since).await else {
            return Answer::error(403, DAV, "valid-sync-token");
        };
        for n in &changed {
            if let Some(o) = store.object(cal, n).await {
                out.push(one(&o));
            }
        }
        for n in &removed {
            out.push(xml::wrap(
                DAV,
                "response",
                &format!(
                    "{}{}",
                    xml::text(DAV, "href", &object_href(login, cal, n)),
                    xml::text(DAV, "status", &status_line(404))
                ),
            ));
        }
        return Answer::xml(207, multistatus(&out, Some(&c.token())));
    }
    Answer::error(403, DAV, "supported-report")
}

/// A store in memory, for tests and for the server a client of another
/// program is tried against (`examples/memory_server.rs`).
pub mod memory {
    use std::sync::Mutex;

    use super::*;

    #[derive(Debug, Default)]
    struct Inner {
        calendars: Vec<Calendar>,
        /// By calendar: name, iCalendar, writable, the counter it was
        /// written at.
        objects: Vec<(String, String, String, bool, u64)>,
        /// Removed: calendar, name, the counter.
        tombstones: Vec<(String, String, u64)>,
    }

    /// Calendars and their objects in memory, for one login.
    #[derive(Debug, Default)]
    pub struct Memory {
        login: String,
        inner: Mutex<Inner>,
    }

    fn uid_of(ics: &str) -> Option<String> {
        ics.lines()
            .find_map(|l| l.strip_prefix("UID:"))
            .map(|u| u.trim().to_owned())
    }

    impl Memory {
        pub fn new(login: &str) -> Memory {
            Memory {
                login: login.to_owned(),
                inner: Mutex::new(Inner::default()),
            }
        }
        pub fn add_calendar(&self, id: &str, name: &str, writable: bool) {
            if let Ok(mut i) = self.inner.lock() {
                let order = i.calendars.len() as u32;
                i.calendars.push(Calendar {
                    id: id.to_owned(),
                    name: name.to_owned(),
                    colour: Some("#2E7D32".into()),
                    order,
                    writable,
                    sync: 1,
                    floor: 1,
                    view: "full".into(),
                });
            }
        }
        /// Puts an object as the server's own (a change made in HomeSM).
        pub fn add_object(&self, cal: &str, name: &str, ics: &str, writable: bool) {
            if let Ok(mut i) = self.inner.lock() {
                let n = bump(&mut i, cal);
                i.objects.retain(|o| !(o.0 == cal && o.1 == name));
                i.objects
                    .push((cal.to_owned(), name.to_owned(), ics.to_owned(), writable, n));
            }
        }
        pub fn ics(&self, cal: &str, name: &str) -> Option<String> {
            let i = self.inner.lock().ok()?;
            i.objects
                .iter()
                .find(|o| o.0 == cal && o.1 == name)
                .map(|o| o.2.clone())
        }
        /// Changes how the person sees a calendar.
        pub fn set_view(&self, cal: &str, view: &str) {
            if let Ok(mut i) = self.inner.lock()
                && let Some(c) = i.calendars.iter_mut().find(|c| c.id == cal)
            {
                c.view = view.to_owned();
            }
        }
    }

    fn bump(i: &mut Inner, cal: &str) -> u64 {
        match i.calendars.iter_mut().find(|c| c.id == cal) {
            Some(c) => {
                c.sync += 1;
                c.sync
            }
            None => 0,
        }
    }

    fn check(current: Option<&str>, expect: &Expect) -> Result<(), Refusal> {
        match (expect, current) {
            (Expect::Absent, Some(_)) => Err(Refusal::Precondition),
            (Expect::Tag(_), None) => Err(Refusal::Precondition),
            (Expect::Tag(t), Some(c)) if etag(c.as_bytes()) != *t => Err(Refusal::Precondition),
            _ => Ok(()),
        }
    }

    impl Store for Memory {
        fn login(&self) -> &str {
            &self.login
        }
        async fn calendars(&self) -> Vec<Calendar> {
            self.inner.lock().map(|i| i.calendars.clone()).unwrap_or_default()
        }
        async fn objects(&self, calendar: &str, _range: Option<(i64, i64)>) -> Option<Vec<Object>> {
            let i = self.inner.lock().ok()?;
            i.calendars.iter().find(|c| c.id == calendar)?;
            Some(
                i.objects
                    .iter()
                    .filter(|o| o.0 == calendar)
                    .map(|o| Object {
                        name: o.1.clone(),
                        ics: o.2.clone(),
                        writable: o.3,
                    })
                    .collect(),
            )
        }
        async fn object(&self, calendar: &str, name: &str) -> Option<Object> {
            let i = self.inner.lock().ok()?;
            i.objects
                .iter()
                .find(|o| o.0 == calendar && o.1 == name)
                .map(|o| Object {
                    name: o.1.clone(),
                    ics: o.2.clone(),
                    writable: o.3,
                })
        }
        async fn changes(&self, calendar: &str, since: u64) -> Option<(Vec<String>, Vec<String>)> {
            let i = self.inner.lock().ok()?;
            let changed = i
                .objects
                .iter()
                .filter(|o| o.0 == calendar && o.4 > since)
                .map(|o| o.1.clone())
                .collect();
            let removed = i
                .tombstones
                .iter()
                .filter(|t| t.0 == calendar && t.2 > since)
                .map(|t| t.1.clone())
                .collect();
            Some((changed, removed))
        }
        async fn put(&self, calendar: &str, name: &str, ics: &str, expect: Expect) -> Result<bool, Refusal> {
            let mut i = self.inner.lock().map_err(|_| Refusal::Unavailable)?;
            let cal = i
                .calendars
                .iter()
                .find(|c| c.id == calendar)
                .ok_or(Refusal::NotFound)?;
            if !cal.writable {
                return Err(Refusal::Forbidden);
            }
            let current = i.objects.iter().find(|o| o.0 == calendar && o.1 == name);
            if current.is_some_and(|o| !o.3) {
                return Err(Refusal::Forbidden);
            }
            check(current.map(|o| o.2.as_str()), &expect)?;
            let uid = uid_of(ics).ok_or_else(|| Refusal::Invalid("no UID".into()))?;
            if let Some(o) = i
                .objects
                .iter()
                .find(|o| o.0 == calendar && o.1 != name && uid_of(&o.2).as_deref() == Some(uid.as_str()))
            {
                return Err(Refusal::UidConflict(o.1.clone()));
            }
            let created = current.is_none();
            // What HomeSM keeps drops the origin and copy marks a phone sent.
            let kept: String = ics
                .split_inclusive('\n')
                .filter(|l| !l.starts_with("X-HOMESM-ORIGIN") && !l.starts_with("X-HOMESM-EVENT"))
                .collect();
            let n = bump(&mut i, calendar);
            i.objects.retain(|o| !(o.0 == calendar && o.1 == name));
            i.objects
                .push((calendar.to_owned(), name.to_owned(), kept, true, n));
            Ok(created)
        }
        async fn delete(&self, calendar: &str, name: &str, expect: Expect) -> Result<(), Refusal> {
            let mut i = self.inner.lock().map_err(|_| Refusal::Unavailable)?;
            let current = i
                .objects
                .iter()
                .find(|o| o.0 == calendar && o.1 == name)
                .ok_or(Refusal::NotFound)?;
            if !current.3 {
                return Err(Refusal::Forbidden);
            }
            check(Some(current.2.as_str()), &expect)?;
            let n = bump(&mut i, calendar);
            i.objects.retain(|o| !(o.0 == calendar && o.1 == name));
            i.tombstones.push((calendar.to_owned(), name.to_owned(), n));
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]
    use super::memory::Memory;
    use super::*;
    use crate::client;

    const EVENT: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//t//t//EN\r\nBEGIN:VEVENT\r\nUID:e1@x\r\nDTSTAMP:20261124T070000Z\r\nDTSTART:20261124T070000Z\r\nDTEND:20261124T080000Z\r\nSUMMARY:School run\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    fn store() -> Memory {
        let m = Memory::new("amy-iphone");
        m.add_calendar("h1~d_family", "Family", true);
        m.add_calendar("h1~d_ben", "Ben", false);
        m.add_object("h1~d_family", "e1.ics", EVENT, true);
        m.add_object(
            "h1~d_ben",
            "b1.ics",
            &EVENT.replace("e1@x", "b1@x").replace("School run", "Busy"),
            false,
        );
        m
    }

    fn req<'a>(method: &'a str, path: &'a str, depth: Option<&'a str>, body: &'a [u8]) -> Req<'a> {
        Req {
            method,
            path,
            depth,
            if_match: None,
            if_none_match: None,
            body,
        }
    }

    async fn ms(s: &Memory, r: Req<'_>) -> client::MultiStatus {
        let a = handle(s, r).await;
        assert_eq!(a.status, 207, "{}", String::from_utf8_lossy(&a.body));
        client::read_multistatus(&a.body).unwrap()
    }

    #[tokio::test]
    async fn discovery_leads_from_the_root_to_the_calendars() {
        let s = store();
        let body = client::propfind(client::DISCOVERY);
        let root = ms(&s, req("PROPFIND", "/dav/", Some("0"), &body)).await;
        let principal = root.responses[0].href_in(DAV, "current-user-principal").unwrap();
        assert_eq!(principal, "/dav/principals/amy-iphone/");
        let p = ms(&s, req("PROPFIND", &principal, Some("0"), &body)).await;
        let home = p.responses[0].href_in(CALDAV, "calendar-home-set").unwrap();
        let cals = ms(
            &s,
            req("PROPFIND", &home, Some("1"), &client::propfind(client::CALENDARS)),
        )
        .await;
        let listed: Vec<_> = cals
            .responses
            .iter()
            .filter(|r| r.is_a(CALDAV, "calendar"))
            .collect();
        assert_eq!(listed.len(), 2);
        assert!(listed[0].may_write() && !listed[1].may_write());
        assert!(listed[0].text(CS, "getctag").unwrap().starts_with(SYNC_PREFIX));
        // Another person's principal does not exist for this one.
        assert_eq!(
            handle(&s, req("PROPFIND", "/dav/principals/ben/", Some("0"), &body))
                .await
                .status,
            404
        );
        let inf = handle(&s, req("PROPFIND", &home, Some("infinity"), &body)).await;
        assert_eq!(inf.status, 403);
        assert!(String::from_utf8_lossy(&inf.body).contains("propfind-finite-depth"));
    }

    #[tokio::test]
    async fn reports_query_multiget_and_sync() {
        let s = store();
        let cal = "/dav/calendars/amy-iphone/h1~d_family/";
        let q = ms(
            &s,
            req("REPORT", cal, Some("1"), &client::calendar_query(0, 1, true)),
        )
        .await;
        assert_eq!(q.responses.len(), 1);
        assert!(
            q.responses[0]
                .text(CALDAV, "calendar-data")
                .unwrap()
                .contains("School run")
        );
        let m = ms(
            &s,
            req(
                "REPORT",
                cal,
                Some("1"),
                &client::multiget(&[format!("{cal}e1.ics"), format!("{cal}nope.ics")]),
            ),
        )
        .await;
        assert_eq!(m.responses[1].status, Some(404));
        let first = ms(&s, req("REPORT", cal, Some("1"), &client::sync_collection(""))).await;
        let token = first.sync_token.unwrap();
        // A change and a removal since.
        s.add_object("h1~d_family", "e2.ics", &EVENT.replace("e1@x", "e2@x"), true);
        let del = handle(&s, req("DELETE", &format!("{cal}e1.ics"), None, b"")).await;
        assert_eq!(del.status, 204);
        let next = ms(
            &s,
            req("REPORT", cal, Some("1"), &client::sync_collection(&token)),
        )
        .await;
        let hrefs: Vec<_> = next
            .responses
            .iter()
            .map(|r| (r.href.clone(), r.status))
            .collect();
        assert!(hrefs.contains(&(format!("{cal}e2.ics"), None)), "{hrefs:?}");
        assert!(hrefs.contains(&(format!("{cal}e1.ics"), Some(404))), "{hrefs:?}");
        // A token of another view (the level changed) syncs whole again.
        s.set_view("h1~d_family", "titles");
        let stale = handle(
            &s,
            req("REPORT", cal, Some("1"), &client::sync_collection(&token)),
        )
        .await;
        assert_eq!(stale.status, 403);
        assert!(client::error_names(&stale.body, DAV, "valid-sync-token"));
        let wide = br#"<c:calendar-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><c:calendar-data><c:expand start="20260101T000000Z" end="20270101T000000Z"/></c:calendar-data></d:prop><c:filter><c:comp-filter name="VCALENDAR"/></c:filter></c:calendar-query>"#;
        assert_eq!(handle(&s, req("REPORT", cal, Some("1"), wide)).await.status, 403);
        let many: Vec<String> = (0..201).map(|i| format!("{cal}{i}.ics")).collect();
        assert_eq!(
            handle(&s, req("REPORT", cal, Some("1"), &client::multiget(&many)))
                .await
                .status,
            403
        );
    }

    #[tokio::test]
    async fn writes_need_full_and_their_preconditions() {
        let s = store();
        let path = "/dav/calendars/amy-iphone/h1~d_family/e1.ics";
        let got = handle(&s, req("GET", path, None, b"")).await;
        let tag = got.headers.iter().find(|h| h.0 == "etag").unwrap().1.clone();
        let mut not_modified = req("GET", path, None, b"");
        not_modified.if_none_match = Some(&tag);
        assert_eq!(handle(&s, not_modified).await.status, 304);
        let changed = EVENT
            .replace("School run", "School run, late")
            .replace("END:VEVENT", "X-HOMESM-ORIGIN:rule;id=x\r\nEND:VEVENT");
        let mut stale = req("PUT", path, None, changed.as_bytes());
        stale.if_match = Some("\"0000\"");
        assert_eq!(handle(&s, stale).await.status, 412);
        let mut ok = req("PUT", path, None, changed.as_bytes());
        ok.if_match = Some(&tag);
        let a = handle(&s, ok).await;
        assert_eq!(a.status, 204);
        assert!(
            a.headers.iter().all(|h| h.0 != "etag"),
            "no ETag: what is kept differs"
        );
        assert!(
            !s.ics("h1~d_family", "e1.ics")
                .unwrap()
                .contains("X-HOMESM-ORIGIN")
        );
        let mut again = req(
            "PUT",
            "/dav/calendars/amy-iphone/h1~d_family/new.ics",
            None,
            changed.as_bytes(),
        );
        again.if_none_match = Some("*");
        let conflict = handle(&s, again).await;
        assert_eq!(conflict.status, 409);
        assert!(String::from_utf8_lossy(&conflict.body).contains("no-uid-conflict"));
        // A calendar served below full is read-only.
        let ben = "/dav/calendars/amy-iphone/h1~d_ben/b1.ics";
        let r = handle(&s, req("PUT", ben, None, EVENT.as_bytes())).await;
        assert_eq!(r.status, 403);
        assert!(String::from_utf8_lossy(&r.body).contains("need-privileges"));
        assert_eq!(handle(&s, req("DELETE", ben, None, b"")).await.status, 403);
        let big = vec![b'a'; MAX_PUT + 1];
        assert_eq!(handle(&s, req("PUT", path, None, &big)).await.status, 413);
        let opt = handle(&s, req("OPTIONS", "/dav/", None, b"")).await;
        assert!(
            opt.headers
                .iter()
                .any(|h| h.0 == "dav" && h.1.contains("calendar-access"))
        );
    }
}
