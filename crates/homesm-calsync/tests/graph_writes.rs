//! calsync writing into Outlook through Microsoft Graph, from answers
//! written as Microsoft's published interface gives them (never a real
//! account): the second permission asked with the device code; one
//! occurrence changed; a series moved whole by dragging one of its
//! occurrences; "this and following" (the rest made as a series of its own
//! with a `transactionId`, the overrides and the dates left out from the
//! split on moved to it, only then the master's range ended); a split cut
//! short and made again after a restart, with no second series; a removal
//! from one occurrence on and of a whole series; an occurrence key with a
//! character of more than one byte refused; a range past the window cut to
//! it and said so.
//!
//! The fake keeps series as Graph does: a master with its recurrence,
//! instances worked out from it (`{series}_{yyyymmdd}`), exceptions and
//! cancelled dates by their original day, all in UTC.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use homesm_base::time::{DAY, HOUR, MINUTE, civil_from_days, days_from_civil, format_rfc3339, parse_rfc3339};
use homesm_oauth::testing::{Answer, Fake, Seen};
use serde_json::{Value, json};

const CAL: &str = "AAMkCal1";
const WEEK: [&str; 7] = [
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
];

fn rfc(ms: i64) -> String {
    format_rfc3339(ms).trim_end_matches('Z').to_owned()
}

fn date(day: i64) -> String {
    let (y, m, d) = civil_from_days(day);
    format!("{y:04}-{m:02}-{d:02}")
}

fn day_of(s: &str) -> i64 {
    let p: Vec<i64> = s.split('-').map(|x| x.parse().unwrap()).collect();
    days_from_civil(p[0], p[1] as u32, p[2] as u32)
}

fn at(v: &Value) -> i64 {
    parse_rfc3339(&format!(
        "{}Z",
        v["dateTime"].as_str().unwrap().trim_end_matches('Z')
    ))
    .unwrap()
}

/// A weekly series, as Graph keeps it.
#[derive(Clone)]
struct Series {
    id: String,
    fields: serde_json::Map<String, Value>,
    /// The first occurrence's start and its length.
    start: i64,
    len: i64,
    weekday: String,
    range: Value,
    exceptions: BTreeMap<i64, serde_json::Map<String, Value>>,
    cancelled: BTreeSet<i64>,
    etag: u32,
    gone: bool,
}

impl Series {
    fn first_day(&self) -> i64 {
        day_of(self.range["startDate"].as_str().unwrap())
    }
    fn last_day(&self) -> Option<i64> {
        match self.range["type"].as_str() {
            Some("endDate") => Some(day_of(self.range["endDate"].as_str().unwrap())),
            Some("numbered") => {
                Some(self.first_day() + 7 * (self.range["numberOfOccurrences"].as_i64().unwrap() - 1))
            }
            _ => None,
        }
    }
    fn time_of_day(&self) -> i64 {
        self.start.rem_euclid(DAY)
    }
    fn master(&self) -> Value {
        let mut v = Value::Object(self.fields.clone());
        v["id"] = json!(self.id);
        v["type"] = json!("seriesMaster");
        v["@odata.etag"] = json!(format!("W/\"{}-{}\"", self.id, self.etag));
        v["start"] = json!({"dateTime": rfc(self.start), "timeZone": "UTC"});
        v["end"] = json!({"dateTime": rfc(self.start + self.len), "timeZone": "UTC"});
        v["recurrence"] = json!({"pattern": {"type": "weekly", "interval": 1, "daysOfWeek": [self.weekday]},
            "range": self.range});
        v["isOrganizer"] = json!(true);
        v
    }
    /// The days it has occurrences on, from `from` to `to`, cancelled ones
    /// left out.
    fn days(&self, from: i64, to: i64) -> Vec<i64> {
        let mut out = Vec::new();
        let mut d = self.first_day();
        while d * DAY + self.time_of_day() < to && self.last_day().is_none_or(|l| d <= l) && out.len() < 600 {
            let s = d * DAY + self.time_of_day();
            if s + self.len > from && !self.cancelled.contains(&d) {
                out.push(d);
            }
            d += 7;
        }
        out
    }
    fn instance(&self, d: i64) -> Value {
        let s = d * DAY + self.time_of_day();
        let mut v = Value::Object(self.fields.clone());
        let (y, m, dd) = civil_from_days(d);
        v["id"] = json!(format!("{}_{y:04}{m:02}{dd:02}", self.id));
        v["seriesMasterId"] = json!(self.id);
        v["type"] = json!("occurrence");
        v["originalStart"] = json!(format!("{}Z", rfc(s)));
        v["start"] = json!({"dateTime": rfc(s), "timeZone": "UTC"});
        v["end"] = json!({"dateTime": rfc(s + self.len), "timeZone": "UTC"});
        v["isOrganizer"] = json!(true);
        let mut tag = format!("{}-{}", self.id, self.etag);
        if let Some(x) = self.exceptions.get(&d) {
            v["type"] = json!("exception");
            for (k, val) in x {
                v[k] = val.clone();
            }
            tag = format!("{tag}-x{}", x.len());
        }
        v["@odata.etag"] = json!(format!("W/\"{tag}-{d}\""));
        v
    }
}

#[derive(Default)]
struct Graph {
    url: String,
    asked: String,
    granted: String,
    device_polls: u32,
    series: Vec<Series>,
    /// What the delta link last sent: id and ETag.
    sent: HashMap<String, String>,
    deltas: u32,
    transactions: HashMap<String, String>,
    /// Answers 503 to the next PATCH that ends this series.
    fail_end_of: Option<String>,
    posts: Vec<Value>,
}

impl Graph {
    fn view(&self, now: i64) -> Vec<Value> {
        let (from, to) = (now - 35 * DAY, now + 396 * DAY);
        self.series
            .iter()
            .filter(|s| !s.gone)
            .flat_map(|s| s.days(from, to).into_iter().map(|d| s.instance(d)))
            .collect()
    }
    fn find(&mut self, id: &str) -> Option<(usize, Option<i64>)> {
        let (sid, day) = match id.rsplit_once('_') {
            Some((s, d)) if d.len() == 8 => (
                s,
                Some(day_of(&format!("{}-{}-{}", &d[0..4], &d[4..6], &d[6..8]))),
            ),
            _ => (id, None),
        };
        let i = self.series.iter().position(|s| s.id == sid && !s.gone)?;
        Some((i, day))
    }
}

fn handle(g: &Arc<Mutex<Graph>>, s: &Seen) -> Answer {
    let mut g = g.lock().unwrap();
    let path = s.path().to_owned();
    let now = homesm_base::time::now_ms();
    match path.as_str() {
        "/common/oauth2/v2.0/devicecode" => {
            assert!(s.form("client_secret").is_none(), "a public client has no secret");
            g.asked = s.form("scope").unwrap_or_default();
            g.device_polls = 0;
            return Answer::json(
                200,
                json!({"device_code": "made-up-device-code", "user_code": "WXYZ-1234",
                "verification_uri": "https://microsoft.com/devicelogin", "expires_in": 900, "interval": 1}),
            );
        }
        "/common/oauth2/v2.0/token" => {
            if s.form("grant_type").as_deref() == Some("refresh_token") {
                return Answer::json(
                    200,
                    json!({"access_token": "eyJ.made-up", "expires_in": 3600,
                    "refresh_token": "M.R3_made-up-next", "scope": g.granted}),
                );
            }
            g.device_polls += 1;
            if g.device_polls == 1 {
                return Answer::json(400, json!({"error": "authorization_pending"}));
            }
            g.granted = g.asked.clone();
            return Answer::json(
                200,
                json!({"access_token": "eyJ.made-up", "expires_in": 3600, "refresh_token": "M.R3_made-up-1",
                "scope": g.granted, "token_type": "Bearer"}),
            );
        }
        _ => {}
    }
    if s.bearer() != Some("eyJ.made-up") {
        return Answer::json(401, json!({"error": {"code": "InvalidAuthenticationToken"}}));
    }
    let url = g.url.clone();
    let writes = g.granted.contains("Calendars.ReadWrite");
    if s.method != "GET" && !writes {
        return Answer::json(403, json!({"error": {"code": "ErrorAccessDenied"}}));
    }
    if s.method == "GET" {
        match path.as_str() {
            "/v1.0/me" => {
                return Answer::json(
                    200,
                    json!({"id": "u1", "mail": "amy@outlook.com", "userPrincipalName": "amy@outlook.com"}),
                );
            }
            "/v1.0/me/calendars" => {
                return Answer::json(
                    200,
                    json!({"value": [{"id": CAL, "name": "Calendar", "canEdit": true, "isDefaultCalendar": true,
                    "owner": {"address": "amy@outlook.com"}}]}),
                );
            }
            p if p == format!("/v1.0/me/calendars/{CAL}/calendarView/delta") || p == "/v1.0/delta" => {
                // The first read sends all; each delta link what changed
                // since the one before, and the ids gone.
                if p != "/v1.0/delta" {
                    g.sent.clear();
                }
                g.deltas += 1;
                let view = g.view(now);
                let mut out = Vec::new();
                let mut next = HashMap::new();
                for v in &view {
                    let id = v["id"].as_str().unwrap().to_owned();
                    let tag = v["@odata.etag"].as_str().unwrap().to_owned();
                    if g.sent.get(&id) != Some(&tag) {
                        out.push(v.clone());
                    }
                    next.insert(id, tag);
                }
                for id in g.sent.keys() {
                    if !next.contains_key(id) {
                        out.push(json!({"id": id, "@removed": {"reason": "deleted"}}));
                    }
                }
                g.sent = next;
                let n = g.deltas;
                return Answer::json(
                    200,
                    json!({"value": out, "@odata.deltaLink": format!("{url}/v1.0/delta?token=d{n}")}),
                );
            }
            _ => {}
        }
        if let Some(rest) = path.strip_prefix("/v1.0/me/events/") {
            if let Some(id) = rest.strip_suffix("/instances") {
                let from = parse_rfc3339(&s.query("startDateTime").unwrap()).unwrap();
                let to = parse_rfc3339(&s.query("endDateTime").unwrap()).unwrap();
                let Some((i, _)) = g.find(id) else {
                    return Answer::json(404, json!({"error": {"code": "ErrorItemNotFound"}}));
                };
                let sr = &g.series[i];
                let list: Vec<Value> = sr.days(from, to).into_iter().map(|d| sr.instance(d)).collect();
                return Answer::json(200, json!({"value": list}));
            }
            return match g.find(rest) {
                // With its changed and cancelled occurrences, wherever they lie.
                Some((i, None)) if s.query("$expand").is_some() => {
                    let sr = &g.series[i];
                    let changed: Vec<Value> = sr
                        .exceptions
                        .keys()
                        .map(|d| json!({"id": sr.instance(*d)["id"], "originalStart": format!("{}Z", rfc(d * DAY + sr.time_of_day()))}))
                        .collect();
                    let cancelled: Vec<String> = sr
                        .cancelled
                        .iter()
                        .map(|d| format!("OID.{}.{}", sr.id, date(*d)))
                        .collect();
                    Answer::json(
                        200,
                        json!({"id": sr.id, "exceptionOccurrences": changed, "cancelledOccurrences": cancelled}),
                    )
                }
                Some((i, None)) => Answer::json(200, g.series[i].master()),
                Some((i, Some(d))) if g.series[i].days(d * DAY, d * DAY + DAY).contains(&d) => {
                    Answer::json(200, g.series[i].instance(d))
                }
                _ => Answer::json(404, json!({"error": {"code": "ErrorItemNotFound"}})),
            };
        }
        return Answer::json(
            404,
            json!({"error": {"code": "ResourceNotFound", "message": path}}),
        );
    }
    let body = s.json();
    assert!(body.get("attendees").is_none(), "no write adds attendees: {body}");
    if s.method == "POST" && path == format!("/v1.0/me/calendars/{CAL}/events") {
        g.posts.push(body.clone());
        let tx = body["transactionId"].as_str().unwrap_or_default().to_owned();
        if let Some(id) = g.transactions.get(&tx).cloned() {
            // The same transaction again: the event made the first time.
            let i = g.find(&id).unwrap().0;
            return Answer::json(201, g.series[i].master());
        }
        let start = at(&body["start"]);
        let mut fields = serde_json::Map::new();
        for k in [
            "subject",
            "body",
            "location",
            "showAs",
            "sensitivity",
            "categories",
            "isReminderOn",
            "reminderMinutesBeforeStart",
            "isAllDay",
        ] {
            if let Some(v) = body.get(k) {
                fields.insert(k.to_owned(), v.clone());
            }
        }
        let id = format!("S{}", g.series.len() + 1);
        let rec = &body["recurrence"];
        g.series.push(Series {
            id: id.clone(),
            fields,
            start,
            len: at(&body["end"]) - start,
            weekday: rec["pattern"]["daysOfWeek"][0].as_str().unwrap().to_owned(),
            range: rec["range"].clone(),
            exceptions: BTreeMap::new(),
            cancelled: BTreeSet::new(),
            etag: 1,
            gone: false,
        });
        g.transactions.insert(tx, id.clone());
        let i = g.series.len() - 1;
        return Answer::json(201, g.series[i].master());
    }
    let Some(id) = path.strip_prefix("/v1.0/me/events/") else {
        return Answer::json(404, json!({"error": {"code": "ResourceNotFound"}}));
    };
    let Some((i, day)) = g.find(id) else {
        return Answer::json(404, json!({"error": {"code": "ErrorItemNotFound"}}));
    };
    match (s.method.as_str(), day) {
        ("DELETE", None) => {
            g.series[i].gone = true;
            Answer::status(204)
        }
        ("DELETE", Some(d)) => {
            g.series[i].cancelled.insert(d);
            g.series[i].exceptions.remove(&d);
            Answer::status(204)
        }
        ("PATCH", None) => {
            if let Some(rec) = body.get("recurrence") {
                if g.fail_end_of.as_deref() == Some(id) && rec["range"]["type"] == "endDate" {
                    g.fail_end_of = None;
                    return Answer::json(503, json!({"error": {"code": "ServiceNotAvailable"}}));
                }
                let sr = &mut g.series[i];
                sr.range = rec["range"].clone();
                sr.weekday = rec["pattern"]["daysOfWeek"][0].as_str().unwrap().to_owned();
                // Outlook drops what lies after a range it ended.
                if let Some(l) = sr.last_day() {
                    sr.exceptions.retain(|d, _| *d <= l);
                    sr.cancelled.retain(|d| *d <= l);
                }
            }
            let sr = &mut g.series[i];
            for (k, v) in body.as_object().unwrap() {
                match k.as_str() {
                    "start" => sr.start = at(v),
                    "end" => {}
                    "recurrence" => {}
                    _ => {
                        sr.fields.insert(k.clone(), v.clone());
                    }
                }
            }
            if let Some(e) = body.get("end") {
                sr.len = at(e) - sr.start;
            }
            sr.etag += 1;
            Answer::json(200, sr.master())
        }
        ("PATCH", Some(d)) => {
            let sr = &mut g.series[i];
            let x = sr.exceptions.entry(d).or_default();
            for (k, v) in body.as_object().unwrap() {
                x.insert(k.clone(), v.clone());
            }
            Answer::json(200, sr.instance(d))
        }
        _ => Answer::json(405, json!({"error": {"code": "BadRequest"}})),
    }
}

fn args(f: &Fake) -> Vec<String> {
    vec![
        "--microsoft-login-url".into(),
        f.url.clone(),
        "--graph-url".into(),
        format!("{}/v1.0", f.url),
        "--microsoft-client-id".into(),
        "00000000-made-up-public-client".into(),
    ]
}

/// A calendar's occurrences the module holds from `from` to `to`.
async fn range(core: &mut homesm_oauth::testing::Core, device: &str, from: i64, to: i64) -> Value {
    core.ok(
        "calendar.range",
        json!({"calendar": device, "from": from, "to": to, "mode": "items"}),
    )
    .await
}

/// Waits until the module's occurrences from `from` to `to` hold what
/// `ok` looks for.
async fn until(
    core: &mut homesm_oauth::testing::Core,
    device: &str,
    from: i64,
    to: i64,
    ok: impl Fn(&[Value]) -> bool,
) -> Vec<Value> {
    for _ in 0..100 {
        let r = range(core, device, from, to).await;
        let items = r["items"].as_array().cloned().unwrap_or_default();
        if ok(&items) {
            return items;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("not as expected: {:#?}", range(core, device, from, to).await);
}

fn titles_on(items: &[Value], day: i64) -> Vec<String> {
    items
        .iter()
        .filter(|o| o["starts"].as_i64().unwrap().div_euclid(DAY) == day)
        .map(|o| o["title"].as_str().unwrap_or_default().to_owned())
        .collect()
}

fn occurrence_on(items: &[Value], day: i64) -> Value {
    items
        .iter()
        .find(|o| o["starts"].as_i64().unwrap().div_euclid(DAY) == day)
        .cloned()
        .unwrap_or_else(|| panic!("nothing on day {day}: {items:#?}"))
}

/// Waits up to 10 s for a request the fake was sent.
async fn wait_seen(f: &Fake, pred: impl Fn(&Seen) -> bool) {
    for _ in 0..200 {
        if f.seen().iter().any(&pred) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let seen: Vec<String> = f
        .seen()
        .iter()
        .map(|x| format!("{} {} {}", x.method, x.target, String::from_utf8_lossy(&x.body)))
        .collect();
    panic!("not sent; the fake saw {seen:#?}");
}

#[tokio::test]
async fn outlook_writes_and_this_and_following() {
    let now = homesm_base::time::now_ms();
    let day0 = now / DAY + 2;
    // 1 January 1970 was a Thursday.
    let weekday = WEEK[(day0 + 3).rem_euclid(7) as usize];
    let mut choir = Series {
        id: "S1".into(),
        fields: json!({"subject": "Choir", "showAs": "busy", "sensitivity": "normal",
            "location": {"displayName": "Hall A"}, "body": {"contentType": "text", "content": "Bring the folder"}})
        .as_object()
        .cloned()
        .unwrap(),
        start: day0 * DAY + 17 * HOUR,
        len: HOUR,
        weekday: weekday.into(),
        range: json!({"type": "noEnd", "startDate": date(day0), "recurrenceTimeZone": "UTC"}),
        exceptions: BTreeMap::new(),
        cancelled: BTreeSet::new(),
        etag: 1,
        gone: false,
    };
    // Changed on its own (a concert, an hour later and longer), and left out.
    choir.exceptions.insert(
        day0 + 35,
        json!({"subject": "Choir concert", "start": {"dateTime": rfc((day0 + 35) * DAY + 18 * HOUR), "timeZone": "UTC"},
            "end": {"dateTime": rfc((day0 + 35) * DAY + 19 * HOUR + 30 * MINUTE), "timeZone": "UTC"}})
        .as_object()
        .cloned()
        .unwrap(),
    );
    choir.cancelled.insert(day0 + 42);
    let g = Arc::new(Mutex::new(Graph {
        series: vec![choir],
        ..Graph::default()
    }));
    let gg = g.clone();
    let f = Fake::start(move |s| handle(&gg, s)).await;
    g.lock().unwrap().url = f.url.clone();
    let a = args(&f);
    let a: Vec<&str> = a.iter().map(String::as_str).collect();
    let m = common::start(&a);
    let (mut core, _) = common::core(&m.endpoint).await;

    // Linked to read: the device code asks to read only.
    let (flow, _) = core.start_flow("link_calendar").await;
    let pick = common::step(&mut core, &flow, json!({"choice": "microsoft"})).await;
    assert_eq!(pick["kind"], "choice", "{pick}");
    assert_eq!(g.lock().unwrap().asked, "Calendars.Read offline_access User.Read");
    let done = common::step(&mut core, &flow, json!({"choice": CAL})).await;
    assert_eq!(done["kind"], "done", "{done}");
    let device = common::added_device(&mut core).await;
    let (from, to) = (now - DAY, now + 60 * DAY);
    let items = until(&mut core, &device, from, to, |i| i.len() >= 7).await;
    assert_eq!(titles_on(&items, day0 + 35), ["Choir concert"]);
    assert!(titles_on(&items, day0 + 42).is_empty(), "left out");
    let event = items[0]["event"].as_str().unwrap().to_owned();

    // Before the permission to write: refused, nothing sent.
    let first = occurrence_on(&items, day0 + 7);
    let (code, data) = common::refused(
        &mut core,
        &device,
        "change_event",
        json!({"event": event, "occurrence": first["occurrence"], "scope": "this", "title": "Choir (hall B)"}),
    )
    .await;
    assert_eq!(
        (code, data["reason"].as_str()),
        (1007, Some("account_write_needed"))
    );

    // The second permission, asked with the device code once more.
    core.ok("setup.start", json!({"flow": "allow_writing", "device": device}))
        .await;
    core.wait("calendar.state", |p| {
        p["calendar"] == device.as_str() && p["account"]["write"] == "granted"
    })
    .await;
    assert_eq!(
        g.lock().unwrap().asked,
        "Calendars.ReadWrite offline_access User.Read",
        "the second sign-in asks to write"
    );

    // One occurrence: a patch of that instance, of only what changed.
    let op = common::write(
        &mut core,
        &device,
        "change_event",
        json!({"event": event, "occurrence": first["occurrence"], "scope": "this", "title": "Choir (hall B)"}),
    )
    .await;
    core.wait("operation.updated", |p| {
        p["op"] == op.as_str() && p["state"] == "stored"
    })
    .await;
    let (y1, m1, d1) = civil_from_days(day0 + 7);
    f.wait_count(&format!("/v1.0/me/events/S1_{y1:04}{m1:02}{d1:02}"), 2)
        .await;
    let p = f.seen().into_iter().rfind(|x| x.method == "PATCH").unwrap();
    assert_eq!(p.path(), format!("/v1.0/me/events/S1_{y1:04}{m1:02}{d1:02}"));
    assert_eq!(p.json(), json!({"subject": "Choir (hall B)"}));

    // A series moved whole by dragging one occurrence half an hour on: its
    // master moves by as much from its own first start, not to that day.
    let items = until(&mut core, &device, from, to, |i| {
        titles_on(i, day0 + 7) == ["Choir (hall B)"]
    })
    .await;
    let second = occurrence_on(&items, day0 + 14);
    let s0 = second["starts"].as_i64().unwrap();
    let op = common::write(
        &mut core,
        &device,
        "change_event",
        json!({"event": event, "occurrence": second["occurrence"], "scope": "all",
               "starts": s0 + 30 * MINUTE, "ends": s0 + 90 * MINUTE}),
    )
    .await;
    core.wait("operation.updated", |p| {
        p["op"] == op.as_str() && p["state"] == "stored"
    })
    .await;
    for _ in 0..100 {
        if f.seen()
            .iter()
            .any(|x| x.method == "PATCH" && x.path() == "/v1.0/me/events/S1")
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let p = f
        .seen()
        .into_iter()
        .rfind(|x| x.method == "PATCH" && x.path() == "/v1.0/me/events/S1")
        .expect("the master patched");
    assert_eq!(
        at(&p.json()["start"]),
        day0 * DAY + 17 * HOUR + 30 * MINUTE,
        "{}",
        p.json()
    );
    assert!(
        p.json().get("recurrence").is_none(),
        "the same days: {}",
        p.json()
    );
    let items = until(&mut core, &device, from, to, |i| {
        i.iter()
            .filter(|o| o["title"] == "Choir")
            .all(|o| o["starts"].as_i64().unwrap().rem_euclid(DAY) == 17 * HOUR + 30 * MINUTE)
    })
    .await;

    // This and following from the fifth on, with a new title.
    let fifth = occurrence_on(&items, day0 + 28);
    let op = common::write(
        &mut core,
        &device,
        "change_event",
        json!({"event": event, "occurrence": fifth["occurrence"], "scope": "following", "title": "Choir, new hall"}),
    )
    .await;
    core.wait("operation.updated", |p| {
        p["op"] == op.as_str() && p["state"] == "stored"
    })
    .await;
    wait_seen(&f, |x| {
        x.method == "PATCH" && x.path() == "/v1.0/me/events/S1" && x.json().get("recurrence").is_some()
    })
    .await;
    core.settle(300).await;
    let items = until(&mut core, &device, from, to, |i| {
        titles_on(i, day0 + 28) == ["Choir, new hall"]
    })
    .await;
    let seen = f.seen();
    let post = seen
        .iter()
        .find(|x| x.method == "POST" && x.path().ends_with("/events"))
        .expect("the rest made as a series of its own");
    let rest = post.json();
    assert!(
        rest["transactionId"].as_str().is_some_and(|t| t.len() == 36),
        "{rest}"
    );
    assert_eq!(rest["subject"], "Choir, new hall");
    assert_eq!(
        rest["body"]["content"], "Bring the folder",
        "the master's own fields: {rest}"
    );
    assert_eq!(rest["recurrence"]["range"]["startDate"], date(day0 + 28));
    assert_eq!(rest["recurrence"]["range"]["type"], "noEnd");
    let ended = seen
        .iter()
        .rfind(|x| x.method == "PATCH" && x.path() == "/v1.0/me/events/S1")
        .unwrap()
        .json();
    assert_eq!(
        ended["recurrence"]["range"],
        json!({"type": "endDate", "startDate": date(day0), "endDate": date(day0 + 27), "recurrenceTimeZone": "UTC"}),
        "the old series ends the day before"
    );
    let order: Vec<String> = seen
        .iter()
        .filter(|x| x.method != "GET" && x.path().starts_with("/v1.0/"))
        .map(|x| format!("{} {}", x.method, x.path()))
        .collect();
    let made = order.iter().position(|x| x.starts_with("POST")).unwrap();
    let end = order
        .iter()
        .rposition(|x| x == "PATCH /v1.0/me/events/S1")
        .unwrap();
    assert!(
        made < end,
        "the rest is made before the old series ends: {order:?}"
    );
    // The concert and the date left out moved to the rest.
    assert_eq!(titles_on(&items, day0 + 35), ["Choir concert"], "{items:#?}");
    let concert = occurrence_on(&items, day0 + 35);
    assert_eq!(concert["starts"], (day0 + 35) * DAY + 18 * HOUR);
    assert!(
        titles_on(&items, day0 + 42).is_empty(),
        "still left out: {items:#?}"
    );
    assert_eq!(titles_on(&items, day0 + 49), ["Choir, new hall"]);
    assert_eq!(
        titles_on(&items, day0 + 21),
        ["Choir"],
        "before the split, as it was"
    );
    {
        let gl = g.lock().unwrap();
        assert_eq!(gl.series.len(), 2);
        assert_eq!(gl.series[0].last_day(), Some(day0 + 27));
        assert!(gl.series[1].exceptions.contains_key(&(day0 + 35)));
        assert!(gl.series[1].cancelled.contains(&(day0 + 42)));
    }
    let rest_event = occurrence_on(&items, day0 + 28)["event"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(rest_event, event, "the rest is an event of its own");

    // A split cut short (Outlook busy when the old series is ended) is made
    // again after a restart from what the account still holds: one series
    // made, not two.
    g.lock().unwrap().fail_end_of = Some("S2".into());
    let seventh = occurrence_on(&items, day0 + 49);
    let op = common::write(
        &mut core,
        &device,
        "change_event",
        json!({"event": rest_event, "occurrence": seventh["occurrence"], "scope": "following", "place": "Hall C"}),
    )
    .await;
    core.wait("operation.updated", |p| {
        p["op"] == op.as_str() && p["state"] == "stored"
    })
    .await;
    for _ in 0..100 {
        if g.lock().unwrap().fail_end_of.is_none() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(g.lock().unwrap().fail_end_of.is_none(), "the end was tried");
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    m.task.abort();
    let _ = m.task.await;
    let m = common::start_in(m.dir.clone(), &a);
    let (mut core, _) = common::core(&m.endpoint).await;
    for _ in 0..200 {
        if g.lock().unwrap().series[1].last_day().is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    core.settle(300).await;
    let items = until(&mut core, &device, from, to, |i| {
        i.iter()
            .any(|o| o["place"] == "Hall C" && o["starts"].as_i64().unwrap().div_euclid(DAY) == day0 + 49)
    })
    .await;
    {
        let gl = g.lock().unwrap();
        assert_eq!(gl.series.len(), 3, "made once");
        assert_eq!(gl.series[1].last_day(), Some(day0 + 48));
        let tx: Vec<&str> = gl
            .posts
            .iter()
            .filter_map(|p| p["transactionId"].as_str())
            .collect();
        assert_eq!(tx.len(), 3, "{tx:?}");
        assert_eq!(tx[1], tx[2], "the same transaction made again");
    }
    assert_eq!(titles_on(&items, day0 + 35), ["Choir concert"]);

    // Removed from one occurrence on: the series ends, nothing new is made.
    let posts = g.lock().unwrap().posts.len();
    let later = occurrence_on(&items, day0 + 56);
    let last_event = later["event"].as_str().unwrap().to_owned();
    let op = common::write(
        &mut core,
        &device,
        "remove_event",
        json!({"event": last_event, "occurrence": later["occurrence"], "scope": "following", "title": ""}),
    )
    .await;
    core.wait("operation.updated", |p| {
        p["op"] == op.as_str() && p["state"] == "stored"
    })
    .await;
    let items = until(&mut core, &device, from, to, |i| {
        titles_on(i, day0 + 56).is_empty()
    })
    .await;
    assert_eq!(g.lock().unwrap().posts.len(), posts, "nothing new made");
    assert_eq!(g.lock().unwrap().series[2].last_day(), Some(day0 + 55));
    assert_eq!(titles_on(&items, day0 + 49), ["Choir, new hall"]);

    // The old series removed whole: its master goes, and its occurrences.
    let op = common::write(
        &mut core,
        &device,
        "remove_event",
        json!({"event": event, "title": ""}),
    )
    .await;
    core.wait("operation.updated", |p| {
        p["op"] == op.as_str() && p["state"] == "stored"
    })
    .await;
    let items = until(&mut core, &device, from, to, |i| {
        titles_on(i, day0 + 21).is_empty()
    })
    .await;
    assert!(g.lock().unwrap().series[0].gone);
    assert_eq!(titles_on(&items, day0 + 35), ["Choir concert"], "the rest stays");

    // An occurrence key with a character of more than one byte: refused,
    // and the module goes on answering.
    for bad in [
        format!("{rest_event}~202é1234"),
        format!("{rest_event}~2026120é"),
        format!("{rest_event}~2026-12-01"),
    ] {
        let (code, _) = common::refused(
            &mut core,
            &device,
            "change_event",
            json!({"event": rest_event, "occurrence": bad, "scope": "this", "title": "x"}),
        )
        .await;
        assert_eq!(code, 1003, "{bad}");
    }
    let (code, _) = common::refused(
        &mut core,
        &device,
        "change_event",
        json!({"event": rest_event, "occurrence": format!("{rest_event}~20261201"), "scope": "sideways", "title": "x"}),
    )
    .await;
    assert_eq!(code, 1003, "a scope it does not know");

    // A range reaching past the window: what lies inside is answered, and
    // the answer says which stretch that is.
    let now = homesm_base::time::now_ms();
    let r = range(&mut core, &device, now - 90 * DAY, now + 60 * DAY).await;
    assert!(r["items"].as_array().is_some_and(|i| !i.is_empty()), "{r}");
    let cut = r["from"].as_i64().expect("the stretch it covers");
    assert!(cut > now - 37 * DAY && cut <= now - 35 * DAY, "{r}");
    assert!(
        r.get("to").is_some_and(|t| t.as_i64() == Some(now + 60 * DAY)),
        "{r}"
    );
    let whole = range(&mut core, &device, now - DAY, now + 60 * DAY).await;
    assert!(
        whole.get("from").is_none(),
        "inside the window it says nothing: {whole}"
    );
    let days = core
        .ok(
            "calendar.range",
            json!({"calendar": device, "from": now, "to": now + 500 * DAY, "mode": "days"}),
        )
        .await;
    assert!(days["to"].as_i64().is_some_and(|t| t < now + 400 * DAY), "{days}");
    let (code, _) = match core
        .call(
            "calendar.range",
            json!({"calendar": device, "from": now + 500 * DAY, "to": now + 600 * DAY, "mode": "items"}),
        )
        .await
    {
        Err(e) => (e.code, ()),
        Ok(v) => panic!("a range wholly outside was answered: {v}"),
    };
    assert_eq!(code, 1003);
    println!("outlook writes and this and following: held");
    m.task.abort();
}

/// A series linked and writable, as the walk's own test makes it.
async fn linked_writable(
    series: Vec<Series>,
) -> (
    Arc<Mutex<Graph>>,
    Fake,
    common::Module,
    homesm_oauth::testing::Core,
    String,
) {
    let g = Arc::new(Mutex::new(Graph {
        series,
        ..Graph::default()
    }));
    let gg = g.clone();
    let f = Fake::start(move |s| handle(&gg, s)).await;
    g.lock().unwrap().url = f.url.clone();
    let a = args(&f);
    let a: Vec<&str> = a.iter().map(String::as_str).collect();
    let m = common::start(&a);
    let (mut core, _) = common::core(&m.endpoint).await;
    let (flow, _) = core.start_flow("link_calendar").await;
    common::step(&mut core, &flow, json!({"choice": "microsoft"})).await;
    common::step(&mut core, &flow, json!({"choice": CAL})).await;
    let device = common::added_device(&mut core).await;
    core.ok("setup.start", json!({"flow": "allow_writing", "device": device}))
        .await;
    core.wait("calendar.state", |p| {
        p["calendar"] == device.as_str() && p["account"]["write"] == "granted"
    })
    .await;
    (g, f, m, core, device)
}

fn weekly(id: &str, day0: i64, range: Value) -> Series {
    Series {
        id: id.into(),
        fields: json!({"subject": "Swimming", "showAs": "busy", "sensitivity": "normal"})
            .as_object()
            .cloned()
            .unwrap(),
        start: day0 * DAY + 16 * HOUR,
        len: HOUR,
        weekday: WEEK[(day0 + 3).rem_euclid(7) as usize].into(),
        range,
        exceptions: BTreeMap::new(),
        cancelled: BTreeSet::new(),
        etag: 1,
        gone: false,
    }
}

/// "This and following" in Outlook moves changed occurrences to the
/// series' own end, past the 13 months the module reads: a series that ends
/// in 18 months keeps its change of the 60th week on the rest; one with no
/// end whose changed occurrence lies past what can be read is refused, in
/// plain words, and nothing is ended or made.
#[tokio::test]
async fn an_outlook_split_moves_changes_to_the_series_end_or_is_refused() {
    let now = homesm_base::time::now_ms();
    let day0 = now / DAY + 2;
    let far = day0 + 60 * 7;
    let mut ended = weekly(
        "S1",
        day0,
        json!({"type": "endDate", "startDate": date(day0), "endDate": date(day0 + 78 * 7), "recurrenceTimeZone": "UTC"}),
    );
    ended.exceptions.insert(
        far,
        json!({"subject": "Swimming gala"}).as_object().cloned().unwrap(),
    );
    ended.cancelled.insert(far + 7);
    let (g, f, m, mut core, device) = linked_writable(vec![ended]).await;
    let items = until(&mut core, &device, now - DAY, now + 60 * DAY, |i| i.len() >= 7).await;
    let event = items[0]["event"].as_str().unwrap().to_owned();
    let third = occurrence_on(&items, day0 + 14);
    let op = common::write(
        &mut core,
        &device,
        "change_event",
        json!({"event": event, "occurrence": third["occurrence"], "scope": "following", "title": "Swimming, new pool"}),
    )
    .await;
    core.wait("operation.updated", |p| {
        p["op"] == op.as_str() && p["state"] == "stored"
    })
    .await;
    wait_seen(&f, |x| {
        x.method == "PATCH" && x.path() == "/v1.0/me/events/S1" && x.json().get("recurrence").is_some()
    })
    .await;
    {
        let gl = g.lock().unwrap();
        assert_eq!(gl.series.len(), 2, "the rest made");
        let rest = &gl.series[1];
        assert_eq!(
            rest.exceptions.get(&far).and_then(|x| x.get("subject")),
            Some(&json!("Swimming gala")),
            "the change of the 60th week, past the window, moved to the rest"
        );
        assert!(rest.cancelled.contains(&(far + 7)), "and the date left out");
        assert_eq!(
            rest.last_day(),
            Some(day0 + 78 * 7),
            "the rest ends where the series did"
        );
    }
    m.task.abort();

    // No end, a change 70 weeks ahead: past what can be read, refused.
    let mut endless = weekly(
        "S1",
        day0,
        json!({"type": "noEnd", "startDate": date(day0), "recurrenceTimeZone": "UTC"}),
    );
    endless.exceptions.insert(
        day0 + 70 * 7,
        json!({"subject": "Swimming gala"}).as_object().cloned().unwrap(),
    );
    let (g, f, m, mut core, device) = linked_writable(vec![endless]).await;
    let items = until(&mut core, &device, now - DAY, now + 60 * DAY, |i| i.len() >= 7).await;
    let event = items[0]["event"].as_str().unwrap().to_owned();
    let third = occurrence_on(&items, day0 + 14);
    let op = common::write(
        &mut core,
        &device,
        "change_event",
        json!({"event": event, "occurrence": third["occurrence"], "scope": "following", "title": "Swimming, new pool"}),
    )
    .await;
    core.wait("operation.updated", |p| {
        p["op"] == op.as_str() && p["state"] == "stored"
    })
    .await;
    core.wait("events", |p| {
        p["events"].as_array().is_some_and(|l| {
            l.iter()
                .any(|e| e["event"] == "write_failed" && e["data"]["reason"] == "refused")
        })
    })
    .await;
    let gl = g.lock().unwrap();
    assert_eq!(gl.series.len(), 1, "nothing made");
    assert_eq!(gl.series[0].range["type"], "noEnd", "nothing ended");
    assert!(
        !f.seen()
            .iter()
            .any(|x| x.method != "GET" && x.path().starts_with("/v1.0/me/")),
        "no write went out"
    );
    drop(gl);
    m.task.abort();
}
