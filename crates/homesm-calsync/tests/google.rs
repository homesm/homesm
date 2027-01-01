//! calsync with Google, from answers written as Google's published
//! interface gives them (never a real account): the sign-in by the pasted
//! address with PKCE, read scopes only at linking and the write scope at
//! the first save, a series with an exception and a meeting read, a save
//! refused until the permission is given and then written as a `patch`
//! with `sendUpdates=none`, a clash merged with the account winning and the
//! other version restored, a copy written with its mark and no `added`, a
//! refresh refused after 7 days as "sign in again" and a new sign-in that
//! fires nothing twice, the household's own app, and calendars taken over
//! from the online module keeping the client they were issued to.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::{Arc, Mutex};

use homesm_oauth::testing::{Answer, Fake, Seen};
use serde_json::{Value, json};

const CAL: &str = "family@group.calendar.google.com";

#[derive(Default)]
struct Google {
    /// The refresh token is refused (a project in Testing after 7 days).
    refuse_refresh: bool,
    /// What the person allowed at the last sign-in.
    scope: String,
    events: Vec<Value>,
    /// Changes the next incremental read gives.
    changes: Vec<Value>,
    /// The location the account itself has for an event (a change made in
    /// Google while HomeSM's waited).
    their_place: Option<(String, String)>,
    refreshes: Vec<(String, String)>,
    /// The access token Google takes now.
    valid: String,
}

fn rfc(ms: i64) -> String {
    homesm_base::time::format_rfc3339(ms)
}

fn handle(g: &Arc<Mutex<Google>>, s: &Seen) -> Answer {
    let mut g = g.lock().unwrap();
    let path = s.path().to_owned();
    if path == "/token" {
        let grant = s.form("grant_type").unwrap_or_default();
        if grant == "refresh_token" {
            g.refreshes.push((
                s.form("client_id").unwrap_or_default(),
                s.form("refresh_token").unwrap_or_default(),
            ));
            if g.refuse_refresh {
                return Answer::json(
                    400,
                    json!({"error": "invalid_grant", "error_description": "Token has been expired or revoked."}),
                );
            }
            g.valid = "ya29.made-up-access".into();
            return Answer::json(
                200,
                json!({"access_token": "ya29.made-up-access", "expires_in": 3599, "scope": g.scope}),
            );
        }
        assert!(
            s.form("code_verifier").is_some_and(|v| v.len() >= 43),
            "PKCE's verifier"
        );
        assert_eq!(
            s.form("redirect_uri").as_deref(),
            Some("https://home-sm.com/signed-in/")
        );
        let scope = if s.form("code").unwrap_or_default().contains("write") {
            "https://www.googleapis.com/auth/calendar.events.readonly https://www.googleapis.com/auth/calendar.calendarlist.readonly https://www.googleapis.com/auth/calendar.events"
        } else {
            "https://www.googleapis.com/auth/calendar.events.readonly https://www.googleapis.com/auth/calendar.calendarlist.readonly"
        };
        g.scope = scope.into();
        g.refuse_refresh = false;
        g.valid = "ya29.made-up-access".into();
        return Answer::json(
            200,
            json!({"access_token": "ya29.made-up-access", "expires_in": 3599, "refresh_token": format!("1//made-up-refresh-{}", s.form("code").unwrap_or_default()), "scope": scope, "token_type": "Bearer"}),
        );
    }
    if path == "/revoke" {
        return Answer::status(200);
    }
    if path == "/school.ics" {
        let body = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:a@school\r\nDTSTART;VALUE=DATE:20261201\r\nSUMMARY:Nativity play\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        return Answer::bytes(200, "text/calendar", body.as_bytes().to_vec());
    }
    if s.bearer() != Some(g.valid.as_str()) {
        return Answer::json(
            401,
            json!({"error": {"code": 401, "message": "Request had invalid authentication credentials."}}),
        );
    }
    if path == "/calendar/v3/users/me/calendarList" {
        return Answer::json(
            200,
            json!({"items": [
                {"id": "amy@example.org", "summary": "Amy", "accessRole": "owner", "primary": true, "timeZone": "Europe/London"},
                {"id": CAL, "summary": "Family", "accessRole": "owner", "timeZone": "Europe/London"},
                {"id": "holidays@group.v.calendar.google.com", "summary": "Holidays", "accessRole": "reader"}
            ]}),
        );
    }
    let events = format!(
        "/calendar/v3/calendars/{}/events",
        homesm_modkit::https::encode_component(CAL)
    );
    if path == events && s.method == "GET" {
        assert_eq!(s.query("singleEvents").as_deref(), Some("false"));
        assert_eq!(s.query("showDeleted").as_deref(), Some("true"));
        if s.query("syncToken").is_some() {
            let items = std::mem::take(&mut g.changes);
            return Answer::json(200, json!({"items": items, "nextSyncToken": "sync-2"}));
        }
        assert!(s.query("timeMin").is_some(), "a full read starts at the window");
        return Answer::json(200, json!({"items": g.events, "nextSyncToken": "sync-1"}));
    }
    if path == events && s.method == "POST" {
        assert_eq!(s.query("sendUpdates").as_deref(), Some("none"));
        let mut v = s.json();
        assert!(v.get("attendees").is_none(), "no write adds attendees");
        v["etag"] = json!("\"e-new\"");
        v["status"] = json!("confirmed");
        g.events.push(v.clone());
        return Answer::json(200, v);
    }
    if let Some(id) = path.strip_prefix(&format!("{events}/")) {
        let id = homesm_oauth::unpercent(id);
        // An occurrence of a series by its instance id (`{series}_{start}`):
        // Google answers it as the series has it until it is changed.
        if !g.events.iter().any(|e| e["id"] == id.as_str())
            && s.method != "DELETE"
            && let Some((series, key)) = id.rsplit_once('_')
            && let Some(m) = g
                .events
                .iter()
                .find(|e| e["id"] == series && e.get("recurrence").is_some())
                .cloned()
            && let Some(t) = homesm_base::time::parse_rfc3339(&format!(
                "{}-{}-{}T{}:{}:{}Z",
                &key[0..4],
                &key[4..6],
                &key[6..8],
                &key[9..11],
                &key[11..13],
                &key[13..15]
            ))
        {
            let len = homesm_base::time::parse_rfc3339(m["end"]["dateTime"].as_str().unwrap()).unwrap()
                - homesm_base::time::parse_rfc3339(m["start"]["dateTime"].as_str().unwrap()).unwrap();
            g.events.push(
                json!({"id": id, "recurringEventId": series, "etag": "\"e-i\"", "status": "confirmed",
                "summary": m["summary"], "originalStartTime": {"dateTime": rfc(t)},
                "start": {"dateTime": rfc(t)}, "end": {"dateTime": rfc(t + len)}}),
            );
        }
        let Some(pos) = g.events.iter().position(|e| e["id"] == id.as_str()) else {
            return Answer::json(404, json!({"error": {"code": 404, "message": "Not Found"}}));
        };
        match s.method.as_str() {
            "GET" => {
                let mut v = g.events[pos].clone();
                if let Some((who, place)) = &g.their_place
                    && *who == id
                {
                    v["location"] = json!(place);
                    v["etag"] = json!("\"e-theirs\"");
                }
                return Answer::json(200, v);
            }
            "PATCH" => {
                assert_eq!(s.query("sendUpdates").as_deref(), Some("none"));
                assert!(
                    s.header("if-match").is_some(),
                    "a patch names the version it changes"
                );
                let patch = s.json();
                assert!(patch.get("attendees").is_none(), "no write adds attendees");
                let mut v = g.events[pos].clone();
                if let Some((who, place)) = &g.their_place
                    && *who == id
                {
                    v["location"] = json!(place);
                }
                for (k, x) in patch.as_object().unwrap() {
                    v[k] = x.clone();
                }
                v["etag"] = json!(format!("\"e-{}\"", homesm_base::ids::random(4)));
                g.events[pos] = v.clone();
                return Answer::json(200, v);
            }
            "DELETE" => {
                g.events.remove(pos);
                return Answer::status(204);
            }
            _ => {}
        }
    }
    Answer::json(
        404,
        json!({"error": {"code": 404, "message": format!("no {path}")}}),
    )
}

fn seed(now: i64) -> Vec<Value> {
    let h = 3_600_000;
    let t0 = (now / h + 26) * h;
    vec![
        json!({"id": "dentist1", "etag": "\"e1\"", "status": "confirmed", "summary": "Dentist", "location": "Town",
               "iCalUID": "dentist1@google.com", "start": {"dateTime": rfc(t0)}, "end": {"dateTime": rfc(t0 + h)},
               "organizer": {"email": "amy@example.org", "self": true}}),
        json!({"id": "run1", "etag": "\"e2\"", "status": "confirmed", "summary": "School run",
               "start": {"dateTime": rfc(t0 + 20 * h), "timeZone": "Europe/London"}, "end": {"dateTime": rfc(t0 + 21 * h), "timeZone": "Europe/London"},
               "recurrence": ["RRULE:FREQ=DAILY;COUNT=4"]}),
        json!({"id": format!("run1_{}", homesm_dav::client::utc(t0 + 44 * h)), "recurringEventId": "run1", "etag": "\"e3\"", "status": "confirmed",
               "summary": "School run (late)", "originalStartTime": {"dateTime": rfc(t0 + 44 * h)},
               "start": {"dateTime": rfc(t0 + 45 * h)}, "end": {"dateTime": rfc(t0 + 46 * h)}}),
        json!({"id": format!("run1_{}", homesm_dav::client::utc(t0 + 92 * h)), "recurringEventId": "run1", "etag": "\"e5\"", "status": "confirmed",
               "summary": "School run (dentist first)", "originalStartTime": {"dateTime": rfc(t0 + 92 * h)},
               "start": {"dateTime": rfc(t0 + 93 * h)}, "end": {"dateTime": rfc(t0 + 94 * h)}}),
        json!({"id": "lunch1", "etag": "\"e4\"", "status": "confirmed", "summary": "Team lunch",
               "start": {"dateTime": rfc(t0 + 3 * h)}, "end": {"dateTime": rfc(t0 + 4 * h)},
               "organizer": {"email": "boss@example.org"},
               "attendees": [{"email": "boss@example.org", "organizer": true}, {"email": "amy@example.org", "self": true}]}),
    ]
}

fn args(fake: &Fake, extra: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = [
        "--google-auth-url".into(),
        format!("{}/auth", fake.url),
        "--google-oauth-url".into(),
        fake.url.clone(),
        "--google-api-url".into(),
        fake.url.clone(),
        "--google-client-id".into(),
        "made-up-web.apps.googleusercontent.com".into(),
        "--google-client-secret".into(),
        "made-up-web-secret".into(),
    ]
    .into();
    v.extend(extra.iter().map(|s| (*s).to_owned()));
    v
}

/// The `state` and the query of the sign-in page's address.
fn state_of(link: &str) -> String {
    let q = link.split_once('?').unwrap().1;
    homesm_oauth::parse_query(q)
        .into_iter()
        .find(|(k, _)| k == "state")
        .unwrap()
        .1
}

async fn sign_in(core: &mut homesm_oauth::testing::Core, flow: &Value, step: &Value, code: &str) -> Value {
    let link = step["link"]["url"].as_str().unwrap();
    let pasted = format!(
        "https://home-sm.com/signed-in/?state={}&code={code}&scope=x",
        state_of(link)
    );
    common::step(core, flow, json!({"answer": pasted})).await
}

#[tokio::test]
async fn google_both_ways_from_recorded_answers() {
    let g = Arc::new(Mutex::new(Google::default()));
    let now = homesm_base::time::now_ms();
    g.lock().unwrap().events = seed(now);
    let gg = g.clone();
    let fake = Fake::start(move |s| handle(&gg, s)).await;
    let a = args(&fake, &[]);
    let a: Vec<&str> = a.iter().map(String::as_str).collect();
    let m = common::start(&a);
    let (mut core, _) = common::core(&m.endpoint).await;

    // Linking asks to read only, by the authorization code with PKCE.
    let (flow, first) = core.start_flow("link_calendar").await;
    assert!(
        first["choices"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["id"] == "google"),
        "{first}"
    );
    let form = common::step(&mut core, &flow, json!({"choice": "google"})).await;
    let link = form["link"]["url"].as_str().unwrap().to_owned();
    assert!(link.starts_with(&format!("{}/auth?", fake.url)), "{link}");
    let q: Vec<(String, String)> = homesm_oauth::parse_query(link.split_once('?').unwrap().1);
    let get = |k: &str| {
        q.iter()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    assert_eq!(get("code_challenge_method"), "S256");
    assert_eq!(get("redirect_uri"), "https://home-sm.com/signed-in/");
    assert_eq!(get("client_id"), "made-up-web.apps.googleusercontent.com");
    let scopes: Vec<&str> = get("scope").leak().split(' ').collect();
    assert_eq!(
        scopes,
        [
            "https://www.googleapis.com/auth/calendar.calendarlist.readonly",
            "https://www.googleapis.com/auth/calendar.events.readonly"
        ]
    );
    let pick = sign_in(&mut core, &flow, &form, "4/read").await;
    assert_eq!(pick["kind"], "choice", "{pick}");
    let done = common::step(&mut core, &flow, json!({"choice": CAL})).await;
    assert_eq!(done["kind"], "done", "{done}");
    let device = common::added_device(&mut core).await;
    let st = core
        .wait("calendar.state", |p| p["calendar"] == device.as_str())
        .await;
    assert_eq!(st["account"]["provider"], "google");
    assert_eq!(st["account"]["write"], "not_granted");
    assert_eq!(st["account"]["app"], "built_in");

    // The series with its exception, and the meeting.
    let items = loop {
        let items = common::full_horizon(&mut core, &device).await;
        if !items.is_empty() {
            break items;
        }
    };
    let runs: Vec<&Value> = items.iter().filter(|o| o["event"] == "run1").collect();
    assert_eq!(runs.len(), 4, "{items:#?}");
    assert!(
        runs.iter()
            .any(|o| o["title"] == "School run (late)" && o["changed"] == true)
    );
    assert_eq!(common::find(&items, "Team lunch").unwrap()["meeting"], true);

    // A save before the permission: refused, nothing written.
    let (code, data) = common::refused(
        &mut core,
        &device,
        "change_event",
        json!({"event": "dentist1", "title": "Dentist at 16:00"}),
    )
    .await;
    assert_eq!(
        (code, data["reason"].as_str()),
        (1007, Some("account_write_needed"))
    );
    assert_eq!(fake.count("PATCH"), 0);

    // The second consent: the write scope alone, the granted ones kept.
    let s = core
        .ok("setup.start", json!({"flow": "allow_writing", "device": device}))
        .await;
    let wflow = s["flow_id"].clone();
    let wlink = s["step"]["link"]["url"].as_str().unwrap().to_owned();
    assert!(
        wlink.contains("scope=https%3A%2F%2Fwww.googleapis.com%2Fauth%2Fcalendar.events&"),
        "{wlink}"
    );
    assert!(wlink.contains("include_granted_scopes=true"), "{wlink}");
    let wdone = sign_in(&mut core, &wflow, &s["step"], "4/write").await;
    assert_eq!(wdone["kind"], "done", "{wdone}");
    core.wait("calendar.state", |p| {
        p["calendar"] == device.as_str() && p["account"]["write"] == "granted"
    })
    .await;

    // A meeting is never changed.
    let (code, data) = common::refused(
        &mut core,
        &device,
        "change_event",
        json!({"event": "lunch1", "title": "x"}),
    )
    .await;
    assert_eq!((code, data["reason"].as_str()), (1007, Some("meeting")));

    // A save: stored, then a patch of only what changed.
    let op = common::write(
        &mut core,
        &device,
        "change_event",
        json!({"event": "dentist1", "title": "Dentist at 16:00"}),
    )
    .await;
    core.wait("operation.updated", |p| {
        p["op"] == op.as_str() && p["state"] == "stored"
    })
    .await;
    fake.wait_count("/calendar/v3/calendars/", 1).await;
    let patch = loop {
        if let Some(p) = fake.seen().into_iter().find(|s| s.method == "PATCH") {
            break p;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    };
    assert_eq!(
        patch.json(),
        json!({"summary": "Dentist at 16:00"}),
        "only what changed"
    );

    // A clash: the account moved the place while HomeSM's change waited.
    g.lock().unwrap().their_place = Some(("dentist1".into(), "Clinic".into()));
    let op = common::write(
        &mut core,
        &device,
        "change_event",
        json!({"event": "dentist1", "place": "Old town", "title": "Dentist, Amy"}),
    )
    .await;
    core.wait("operation.updated", |p| {
        p["op"] == op.as_str() && p["state"] == "stored"
    })
    .await;
    let mut whole = Value::Null;
    for _ in 0..50 {
        let r = core
            .ok("calendar.range", json!({"calendar": device, "from": now - 86_400_000, "to": now + 30 * 86_400_000, "mode": "items", "event": "dentist1"}))
            .await;
        if r["whole"]["other"].is_object() {
            whole = r;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(
        whole["whole"]["other"]["place"], "Old town",
        "HomeSM's value kept as the other version: {whole}"
    );
    let last = fake.seen().into_iter().rfind(|s| s.method == "PATCH").unwrap();
    assert_eq!(
        last.json(),
        json!({"summary": "Dentist, Amy"}),
        "the account's place wins"
    );
    // Restore the other version: the core sends it back as a change.
    let op = common::write(
        &mut core,
        &device,
        "change_event",
        json!({"event": "dentist1", "place": "Old town"}),
    )
    .await;
    core.wait("operation.updated", |p| {
        p["op"] == op.as_str() && p["state"] == "stored"
    })
    .await;
    g.lock().unwrap().their_place = None;
    loop {
        if fake
            .seen()
            .iter()
            .any(|s| s.method == "PATCH" && s.json() == json!({"location": "Old town"}))
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }

    // A copy of a HomeSM event: its mark written, no added of its own.
    let before = core.seen("events").len();
    let op = common::write(
        &mut core,
        &device,
        "add_event",
        json!({"title": "Swimming gala", "starts": now + 5 * 86_400_000, "all_day": true, "copy_of": "k2f9w3q1b7x0m4d8@homesm", "private": true}),
    )
    .await;
    let stored = core
        .wait("operation.updated", |p| {
            p["op"] == op.as_str() && p["state"] == "stored"
        })
        .await;
    // The outcome names the new event, so the core attaches what it keeps of it.
    assert!(
        stored["result"]["event"].as_str().is_some_and(|e| !e.is_empty()),
        "{stored}"
    );
    let insert = loop {
        if let Some(p) = fake
            .seen()
            .into_iter()
            .find(|s| s.method == "POST" && s.path().ends_with("/events"))
        {
            break p;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    };
    let body = insert.json();
    assert_eq!(
        body["extendedProperties"]["private"]["homesm_event"],
        "k2f9w3q1b7x0m4d8@homesm"
    );
    assert_eq!(
        body["visibility"], "private",
        "a copy of a private event keeps the mark"
    );
    assert!(
        body["id"]
            .as_str()
            .unwrap()
            .chars()
            .all(|c| matches!(c, 'a'..='v' | '0'..='9'))
    );
    core.settle(300).await;
    let added: Vec<Value> = core.seen("events")[before..]
        .iter()
        .flat_map(|e| e["events"].as_array().cloned().unwrap_or_default())
        .filter(|e| e["event"] == "added")
        .collect();
    assert!(added.is_empty(), "a copy fires no added: {added:?}");
    let copy = core
        .seen("calendar.horizon")
        .iter()
        .flat_map(|h| h["upsert"].as_array().cloned().unwrap_or_default())
        .find(|o| o["title"] == "Swimming gala")
        .unwrap();
    assert_eq!(copy["copy_of"], "k2f9w3q1b7x0m4d8@homesm");

    // Seven days on, Google refuses the refresh: sign in again.
    {
        let mut x = g.lock().unwrap();
        x.refuse_refresh = true;
        // The access token has run out too.
        x.valid = "ya29.another".into();
        x.changes = vec![
            json!({"id": "dentist1", "status": "confirmed", "etag": "\"e9\"", "summary": "Dentist (moved by Google)",
            "start": {"dateTime": rfc(now + 30 * 3_600_000)}, "end": {"dateTime": rfc(now + 31 * 3_600_000)}}),
        ];
    }
    // The access token runs out: the next read renews it, and is refused.
    core.ok("device.refresh", json!({"device": device})).await;
    let st = core
        .wait("calendar.state", |p| {
            p["calendar"] == device.as_str() && p["state"] == "sign_in_again"
        })
        .await;
    println!("refused refresh: {st}");
    let s = core
        .ok("setup.start", json!({"flow": "sign_in_again", "device": device}))
        .await;
    let aflow = s["flow_id"].clone();
    let adone = sign_in(&mut core, &aflow, &s["step"], "4/again-write").await;
    assert_eq!(adone["kind"], "done", "{adone}");
    assert_eq!(adone["device"], device.as_str());
    core.wait("calendar.state", |p| {
        p["calendar"] == device.as_str() && p["state"] == "ok"
    })
    .await;
    core.settle(800).await;
    let changed_after: Vec<Value> = core
        .seen("events")
        .iter()
        .flat_map(|e| e["events"].as_array().cloned().unwrap_or_default())
        .filter(|e| e["data"]["text"] == "Dentist (moved by Google)")
        .collect();
    assert!(
        changed_after.is_empty(),
        "the read after a new sign-in fires nothing: {changed_after:?}"
    );
    println!("google from recorded answers: held");
    m.task.abort();
}

#[tokio::test]
async fn a_household_app_and_calendars_taken_over() {
    let g = Arc::new(Mutex::new(Google::default()));
    g.lock().unwrap().events = seed(homesm_base::time::now_ms());
    let gg = g.clone();
    let fake = Fake::start(move |s| handle(&gg, s)).await;
    let a = args(
        &fake,
        &[
            "--google-device-client-id",
            "made-up-device.apps.googleusercontent.com",
            "--google-device-client-secret",
            "made-up-device-secret",
        ],
    );
    let a: Vec<&str> = a.iter().map(String::as_str).collect();
    let m = common::start(&a);
    let (mut core, _) = common::core(&m.endpoint).await;

    // The household's own app: new sign-ins use it.
    let (flow, _) = core.start_flow("own_app").await;
    let form = common::step(&mut core, &flow, json!({"choice": "google"})).await;
    assert_eq!(form["kind"], "form");
    let done = common::step(
        &mut core,
        &flow,
        json!({"client_id": "made-up-own.apps.googleusercontent.com", "client_secret": "made-up-own-secret"}),
    )
    .await;
    assert_eq!(done["kind"], "done", "{done}");
    let (flow, _) = core.start_flow("link_calendar").await;
    let form = common::step(&mut core, &flow, json!({"choice": "google"})).await;
    assert!(
        form["link"]["url"]
            .as_str()
            .unwrap()
            .contains("client_id=made-up-own.apps.googleusercontent.com")
    );
    let pick = sign_in(&mut core, &flow, &form, "4/own").await;
    common::step(&mut core, &flow, json!({"choice": CAL})).await;
    let own_device = common::added_device(&mut core).await;
    let st = core
        .wait("calendar.state", |p| p["calendar"] == own_device.as_str())
        .await;
    assert_eq!(st["account"]["app"], "own", "{st} {pick}");

    // Taken over from the online module: a link and a Google calendar of
    // the old device client, whose token refreshes with that client.
    let entries = json!({"entries": [
        {"id": "calendar_7hd2ma", "kind": "link", "time_zone": "Europe/London", "every": 15, "soon": 30, "url": format!("{}/school.ics", fake.url)},
        {"id": "gcal_k3m9q2", "kind": "google", "time_zone": "Europe/London", "every": 15, "calendar": CAL,
         "refresh_token": "1//made-up-old-device-token", "client_id": "made-up-device.apps.googleusercontent.com", "write": true, "soon": 60},
        {"id": "gcal_n0client", "kind": "google", "time_zone": "Europe/London", "every": 15, "calendar": CAL,
         "refresh_token": "1//made-up-old-device-token-2", "write": false, "soon": 60}
    ]});
    let adopted = core.ok("calendar.adopt", entries.clone()).await;
    let devices = adopted["devices"].as_array().unwrap().clone();
    assert_eq!(devices.len(), 3);
    let again = core.ok("calendar.adopt", entries).await;
    assert_eq!(
        again["devices"],
        json!(devices),
        "taking the same entries again answers the same devices"
    );
    let google_dev = devices.iter().find(|d| d["entry"] == "gcal_k3m9q2").unwrap()["device"]
        .as_str()
        .unwrap()
        .to_owned();
    let st = core
        .wait("calendar.state", |p| {
            p["calendar"] == google_dev.as_str() && p["synced_at"].is_number()
        })
        .await;
    assert_eq!(st["account"]["write"], "granted");
    let refreshed = g.lock().unwrap().refreshes.clone();
    assert!(
        refreshed
            .iter()
            .any(|(c, t)| c == "made-up-device.apps.googleusercontent.com"
                && t == "1//made-up-old-device-token"),
        "{refreshed:?}"
    );
    // One handed over with no client (the online module names none when
    // it was not built with one) refreshes with the device client too.
    let second = devices.iter().find(|d| d["entry"] == "gcal_n0client").unwrap()["device"]
        .as_str()
        .unwrap()
        .to_owned();
    core.wait("calendar.state", |p| {
        p["calendar"] == second.as_str() && p["synced_at"].is_number()
    })
    .await;
    let refreshed = g.lock().unwrap().refreshes.clone();
    assert!(
        refreshed
            .iter()
            .any(|(c, t)| c == "made-up-device.apps.googleusercontent.com"
                && t == "1//made-up-old-device-token-2"),
        "{refreshed:?}"
    );
    // A calendar taken over fires nothing when first read.
    core.settle(500).await;
    assert!(core.seen("events").is_empty(), "{:?}", core.seen("events"));
    println!("own app and calendars taken over: held");
    m.task.abort();
}

/// Links the recorded calendar and gives the permission to write: the
/// module, the core and the device.
async fn linked_for_writing(fake: &Fake) -> (common::Module, homesm_oauth::testing::Core, String) {
    let a = args(fake, &[]);
    let a: Vec<&str> = a.iter().map(String::as_str).collect();
    let m = common::start(&a);
    let (mut core, _) = common::core(&m.endpoint).await;
    let (flow, _) = core.start_flow("link_calendar").await;
    let form = common::step(&mut core, &flow, json!({"choice": "google"})).await;
    sign_in(&mut core, &flow, &form, "4/read").await;
    common::step(&mut core, &flow, json!({"choice": CAL})).await;
    let device = common::added_device(&mut core).await;
    loop {
        if !common::full_horizon(&mut core, &device).await.is_empty() {
            break;
        }
    }
    let s = core
        .ok("setup.start", json!({"flow": "allow_writing", "device": device}))
        .await;
    let wflow = s["flow_id"].clone();
    sign_in(&mut core, &wflow, &s["step"], "4/write").await;
    core.wait("calendar.state", |p| {
        p["calendar"] == device.as_str() && p["account"]["write"] == "granted"
    })
    .await;
    (m, core, device)
}

async fn patches(fake: &Fake, n: usize) -> Vec<Value> {
    loop {
        let p: Vec<Value> = fake
            .seen()
            .into_iter()
            .filter(|s| s.method == "PATCH")
            .map(|s| s.json())
            .collect();
        if p.len() >= n {
            return p;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// Two saves of one event in a row go one after the other, the second
/// merged over what the first left, so neither clashes with the other; a
/// "this and following" keeps both objects it leaves, so the account's
/// ended series is no change at the next read; "this and following" from
/// the first occurrence changes the series as a whole.
#[tokio::test]
async fn writes_of_one_event_go_in_turn_and_a_split_keeps_both() {
    let g = Arc::new(Mutex::new(Google::default()));
    let now = homesm_base::time::now_ms();
    g.lock().unwrap().events = seed(now);
    let gg = g.clone();
    let fake = Fake::start(move |s| handle(&gg, s)).await;
    let (m, mut core, device) = linked_for_writing(&fake).await;

    // Two titles, the second sent while the first is on its way.
    let first = common::write(
        &mut core,
        &device,
        "change_event",
        json!({"event": "dentist1", "title": "Dentist at 15:00"}),
    )
    .await;
    let second = common::write(
        &mut core,
        &device,
        "change_event",
        json!({"event": "dentist1", "title": "Dentist at 16:00"}),
    )
    .await;
    for op in [&first, &second] {
        core.wait("operation.updated", |p| {
            p["op"] == op.as_str() && p["state"] == "stored"
        })
        .await;
    }
    let p = patches(&fake, 2).await;
    assert_eq!(p[1], json!({"summary": "Dentist at 16:00"}), "{p:?}");
    core.settle(300).await;
    let dentist = g
        .lock()
        .unwrap()
        .events
        .iter()
        .find(|e| e["id"] == "dentist1")
        .cloned()
        .unwrap();
    assert_eq!(dentist["summary"], "Dentist at 16:00");
    let r = core
        .ok("calendar.range", json!({"calendar": device, "from": now - 86_400_000, "to": now + 30 * 86_400_000, "mode": "items", "event": "dentist1"}))
        .await;
    assert!(
        r["whole"]["other"].is_null(),
        "the second save did not clash with the first: {r}"
    );

    // This and following from the third school run on.
    let h = 3_600_000;
    let t0 = (now / h + 26) * h;
    let third = format!("run1~{}", homesm_dav::client::utc(t0 + 68 * h));
    let split = common::write(
        &mut core,
        &device,
        "change_event",
        json!({"event": "run1", "occurrence": third, "scope": "following", "title": "School run, new time"}),
    )
    .await;
    core.wait("operation.updated", |p| {
        p["op"] == split.as_str() && p["state"] == "stored"
    })
    .await;
    loop {
        if fake
            .seen()
            .iter()
            .any(|s| s.method == "POST" && s.json()["summary"] == "School run, new time")
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    core.settle(300).await;
    let ended = g
        .lock()
        .unwrap()
        .events
        .iter()
        .find(|e| e["id"] == "run1")
        .cloned()
        .unwrap();
    assert!(
        ended["recurrence"][0].as_str().unwrap().contains("UNTIL"),
        "{ended}"
    );
    // The rest repeats as often as the old series had left (4, less the 2
    // before the split), and Google's own change of the fourth run moved
    // to the rest's fourth, away from the old series.
    let rest = fake
        .seen()
        .into_iter()
        .find(|s| s.method == "POST" && s.json()["summary"] == "School run, new time")
        .unwrap()
        .json();
    assert!(
        rest["recurrence"][0].as_str().unwrap().contains("COUNT=2"),
        "{rest}"
    );
    let fourth = homesm_dav::client::utc(t0 + 92 * h);
    let moved = format!("{}_{fourth}", rest["id"].as_str().unwrap());
    loop {
        if fake
            .seen()
            .iter()
            .any(|s| s.method == "DELETE" && s.path().ends_with(&format!("run1_{fourth}")))
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    {
        let gl = g.lock().unwrap();
        let x = gl
            .events
            .iter()
            .find(|e| e["id"] == moved.as_str())
            .unwrap_or_else(|| panic!("not moved: {:#?}", gl.events));
        assert_eq!(x["summary"], "School run (dentist first)");
        assert!(
            !gl.events.iter().any(|e| e["id"] == format!("run1_{fourth}")),
            "gone from the old series"
        );
    }
    core.settle(300).await;
    let r = core
        .ok("calendar.range", json!({"calendar": device, "from": now - 86_400_000, "to": now + 30 * 86_400_000, "mode": "items"}))
        .await;
    let x = r["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["title"] == "School run (dentist first)")
        .cloned()
        .unwrap_or_else(|| panic!("{r}"));
    assert_eq!(
        x["starts"].as_i64(),
        Some(t0 + 93 * h),
        "an hour later, as it was: {x}"
    );
    assert_ne!(x["event"], "run1", "on the rest: {x}");
    let r = core
        .ok("calendar.range", json!({"calendar": device, "from": now - 86_400_000, "to": now + 30 * 86_400_000, "mode": "items", "event": "run1"}))
        .await;
    assert!(
        r["whole"]["repeat"]
            .as_str()
            .unwrap_or_default()
            .contains("UNTIL"),
        "the ended series is kept as the account has it: {r}"
    );
    // The account's next answer holds the series as HomeSM wrote it: no
    // change, so no event.
    let mark = core.seen("events").len();
    g.lock().unwrap().changes = vec![ended];
    core.ok("device.refresh", json!({"device": device})).await;
    core.settle(800).await;
    let changed: Vec<Value> = core.seen("events")[mark..]
        .iter()
        .flat_map(|e| e["events"].as_array().cloned().unwrap_or_default())
        .collect();
    assert!(
        changed.is_empty(),
        "HomeSM's own split is no change of the account: {changed:?}"
    );

    // From the first occurrence on is the whole series: changed in place.
    let count = patches(&fake, 0).await.len();
    let first_run = format!("run1~{}", homesm_dav::client::utc(t0 + 20 * h));
    let all = common::write(
        &mut core,
        &device,
        "change_event",
        json!({"event": "run1", "occurrence": first_run, "scope": "following", "place": "School gate"}),
    )
    .await;
    core.wait("operation.updated", |p| {
        p["op"] == all.as_str() && p["state"] == "stored"
    })
    .await;
    let p = patches(&fake, count + 1).await;
    assert_eq!(
        p[count],
        json!({"location": "School gate"}),
        "the series itself, not ended before its own start: {p:?}"
    );
    m.task.abort();
}
