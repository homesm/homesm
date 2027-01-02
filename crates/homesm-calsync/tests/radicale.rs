//! calsync against a CalDAV server that is not HomeSM's: Radicale, from its
//! own package, in a container (tools/calendar-interop/run.sh starts it).
//! Runs when `CALSYNC_RADICALE` names the server's root
//! (`http://w34-sync-radicale:5232`), with the user `amy` and the password
//! in `CALSYNC_RADICALE_PASSWORD`; else it says so and passes.
//!
//! Both ways: events made in Radicale reach the index, a change made there
//! comes as `changed`, HomeSM's add, change and removal reach Radicale with
//! every line HomeSM does not map kept, and a meeting stays untouched; and
//! "this and following" as in Outlook, its override and the date it leaves
//! out moved to the rest.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use base64::Engine;
use homesm_modkit::https::{Client, Method, Request};
use serde_json::json;

const DENTIST: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//other program//EN\r\nBEGIN:VEVENT\r\nUID:dentist-interop\r\nDTSTAMP:20261120T090000Z\r\nDTSTART:{START}\r\nDTEND:{END}\r\nSUMMARY:Dentist\r\nX-OTHER-PROGRAM;KEEP=1:kept as it is\r\nATTACH:https://example.org/letter.pdf\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
const MEETING: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//other program//EN\r\nBEGIN:VEVENT\r\nUID:meeting-interop\r\nDTSTAMP:20261120T090000Z\r\nDTSTART:{START}\r\nDTEND:{END}\r\nSUMMARY:Parents' evening\r\nORGANIZER:mailto:teacher@school.example\r\nATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:amy@example.org\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
const SERIES: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//other program//EN\r\nBEGIN:VEVENT\r\nUID:run-interop\r\nDTSTAMP:20261120T090000Z\r\nDTSTART;TZID=Europe/London:{LOCAL}\r\nDTEND;TZID=Europe/London:{LOCAL_END}\r\nRRULE:FREQ=DAILY;COUNT=5\r\nSUMMARY:School run\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

fn utc(ms: i64) -> String {
    homesm_dav::client::utc(ms)
}

fn local(ms: i64) -> String {
    let tz = homesm_base::tz::TimeZone::named("Europe/London").unwrap();
    let c = tz.civil(ms);
    format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}",
        c.year, c.month, c.day, c.hour, c.minute, c.second
    )
}

struct Server {
    http: Client,
    root: String,
    auth: String,
}

impl Server {
    async fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<(&str, &str)>,
    ) -> homesm_modkit::https::Response {
        let mut r = Request::new(
            Method::from_bytes(method.as_bytes()).unwrap(),
            format!("{}{path}", self.root),
            1 << 20,
        )
        .header("Authorization", self.auth.clone())
        .header("Depth", "1")
        .accept("*/*");
        if let Some((t, b)) = body {
            r = r.body(t, b.as_bytes().to_vec());
        }
        self.http.send(&r).await.unwrap()
    }
    async fn get(&self, path: &str) -> Option<String> {
        let r = self.send("GET", path, None).await;
        (r.status == 200).then(|| String::from_utf8_lossy(&r.body).into_owned())
    }
}

#[tokio::test]
async fn both_ways_with_radicale() {
    let Ok(root) = std::env::var("CALSYNC_RADICALE") else {
        eprintln!(
            "CALSYNC_RADICALE is not set: Radicale is not running for this test (tools/calendar-interop/run.sh)"
        );
        return;
    };
    let password = std::env::var("CALSYNC_RADICALE_PASSWORD").unwrap();
    let srv = Server {
        http: Client::new(Vec::new()),
        root: root.trim_end_matches('/').to_owned(),
        auth: format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(format!("amy:{password}"))
        ),
    };
    // A calendar of the account, with events made by another program.
    let cal = format!(
        "/amy/family-{}/",
        homesm_base::ids::random(6).to_ascii_lowercase()
    );
    let mk = srv
        .send(
            "MKCALENDAR",
            &cal,
            Some((
                "application/xml",
                "<?xml version=\"1.0\"?><C:mkcalendar xmlns:D=\"DAV:\" xmlns:C=\"urn:ietf:params:xml:ns:caldav\"><D:set><D:prop><D:displayname>Family</D:displayname></D:prop></D:set></C:mkcalendar>",
            )),
        )
        .await;
    assert_eq!(mk.status, 201, "MKCALENDAR");
    let now = homesm_base::time::now_ms();
    let hour = 3_600_000;
    let t0 = (now / hour + 26) * hour;
    let fill = |s: &str, a: i64, b: i64| {
        s.replace("{START}", &utc(a))
            .replace("{END}", &utc(b))
            .replace("{LOCAL}", &local(a))
            .replace("{LOCAL_END}", &local(b))
    };
    let dentist = fill(DENTIST, t0, t0 + hour);
    let meeting = fill(MEETING, t0 + 3 * hour, t0 + 4 * hour);
    for (name, body) in [
        ("dentist.ics", dentist.clone()),
        ("meeting.ics", meeting.clone()),
        ("run.ics", fill(SERIES, t0 + 20 * hour, t0 + 21 * hour)),
    ] {
        let r = srv
            .send("PUT", &format!("{cal}{name}"), Some(("text/calendar", &body)))
            .await;
        assert!(r.status == 201 || r.status == 204, "PUT {name}: {}", r.status);
    }
    let meeting_before = srv.get(&format!("{cal}meeting.ics")).await.unwrap();

    let m = common::start(&[]);
    let (mut core, _) = common::core(&m.endpoint).await;
    // Link the account: the server's address, the user and the password.
    let (flow, first) = core.start_flow("link_calendar").await;
    assert_eq!(first["kind"], "choice", "{first}");
    let form = common::step(&mut core, &flow, json!({"choice": "caldav"})).await;
    assert_eq!(form["kind"], "form", "{form}");
    let pick = common::step(
        &mut core,
        &flow,
        json!({"url": srv.root, "user": "amy", "password": password}),
    )
    .await;
    assert_eq!(pick["kind"], "choice", "{pick}");
    let entry = pick["choices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["title"] == "Family" && c["id"].as_str().unwrap().contains(&cal))
        .unwrap_or_else(|| panic!("the calendar among {pick}"))["id"]
        .clone();
    let done = common::step(&mut core, &flow, json!({"choice": entry})).await;
    assert_eq!(done["kind"], "done", "{done}");
    let device = common::added_device(&mut core).await;
    let st = core
        .wait("calendar.state", |p| p["calendar"] == device.as_str())
        .await;
    assert_eq!(st["account"]["provider"], "caldav");
    assert_eq!(st["account"]["write"], "password");

    // Read: the single event, the series expanded, the meeting marked.
    let items = loop {
        let items = common::full_horizon(&mut core, &device).await;
        if common::find(&items, "Dentist").is_some() {
            break items;
        }
    };
    let runs = items.iter().filter(|o| o["title"] == "School run").count();
    assert!(runs >= 4, "the series expanded: {items:?}");
    assert_eq!(common::find(&items, "Parents' evening").unwrap()["meeting"], true);
    let dentist_event = common::find(&items, "Dentist").unwrap()["event"]
        .as_str()
        .unwrap()
        .to_owned();
    let meeting_event = common::find(&items, "Parents' evening").unwrap()["event"]
        .as_str()
        .unwrap()
        .to_owned();
    println!(
        "read from Radicale: {} occurrences, {runs} of the series",
        items.len()
    );

    // Writing needs the calendar set to show and edit.
    let (code, data) = common::refused(
        &mut core,
        &device,
        "add_event",
        json!({"title": "Swim", "starts": t0 + 6 * hour}),
    )
    .await;
    assert_eq!(
        (code, data["reason"].as_str()),
        (1007, Some("account_write_needed"))
    );
    core.ok(
        "calendar.configure",
        json!({"calendar": device, "every": 5, "edit": true}),
    )
    .await;

    // A meeting is never changed, and stays byte for byte as it was.
    let (code, data) = common::refused(
        &mut core,
        &device,
        "change_event",
        json!({"event": meeting_event, "title": "Moved"}),
    )
    .await;
    assert_eq!((code, data["reason"].as_str()), (1007, Some("meeting")));

    // HomeSM adds an event: stored, then in Radicale.
    let op = common::write(
        &mut core,
        &device,
        "add_event",
        json!({"title": "Swim", "starts": t0 + 6 * hour, "duration": "PT45M"}),
    )
    .await;
    core.wait("operation.updated", |p| {
        p["op"] == op.as_str() && p["state"] == "stored"
    })
    .await;
    let added = core.wait("events", |p| p["events"][0]["event"] == "added").await;
    assert_eq!(added["events"][0]["cause"]["by"], "person", "{added}");
    let mut swim = None;
    for _ in 0..50 {
        let r = srv.send("PROPFIND", &cal, Some(("application/xml", "<?xml version=\"1.0\"?><D:propfind xmlns:D=\"DAV:\"><D:prop><D:getetag/></D:prop></D:propfind>"))).await;
        let body = String::from_utf8_lossy(&r.body).into_owned();
        if let Some(h) = body
            .split("<href>")
            .chain(body.split("<D:href>"))
            .find(|p| p.contains("homesm.ics"))
        {
            swim = Some(h.split('<').next().unwrap().to_owned());
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    let swim = swim.expect("HomeSM's event in Radicale");
    let swim_text = srv
        .http
        .send(
            &Request::get(format!("{}{}", srv.root, swim), 1 << 20)
                .header("Authorization", srv.auth.clone())
                .accept("*/*"),
        )
        .await
        .unwrap();
    let swim_text = String::from_utf8_lossy(&swim_text.body).into_owned();
    assert!(swim_text.contains("SUMMARY:Swim"), "{swim_text}");
    assert!(!swim_text.contains("ATTENDEE"), "no write adds attendees");
    println!("HomeSM's event in Radicale at {swim}");

    // A change made in Radicale comes as changed, with what changed.
    let moved = dentist.replace("SUMMARY:Dentist", "SUMMARY:Dentist (Dr Brown)");
    let r = srv
        .send(
            "PUT",
            &format!("{cal}dentist.ics"),
            Some(("text/calendar", &moved)),
        )
        .await;
    assert!(r.status == 201 || r.status == 204);
    core.ok("device.refresh", json!({"device": device})).await;
    let changed = core
        .wait("events", |p| p["events"][0]["event"] == "changed")
        .await;
    assert_eq!(changed["events"][0]["data"]["changed"], "title", "{changed}");
    assert!(
        changed["events"][0].get("cause").is_none(),
        "a change in the account has no cause"
    );

    // HomeSM changes the place: read-modify-write keeps every other line.
    let op = common::write(
        &mut core,
        &device,
        "change_event",
        json!({"event": dentist_event, "place": "Clinic, 2nd floor"}),
    )
    .await;
    core.wait("operation.updated", |p| {
        p["op"] == op.as_str() && p["state"] == "stored"
    })
    .await;
    let mut after = String::new();
    for _ in 0..50 {
        after = srv.get(&format!("{cal}dentist.ics")).await.unwrap();
        if after.contains("LOCATION") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    assert!(after.contains("LOCATION:Clinic\\, 2nd floor"), "{after}");
    assert!(
        after.contains("SUMMARY:Dentist (Dr Brown)"),
        "the account's own change stays: {after}"
    );
    assert!(after.contains("X-OTHER-PROGRAM;KEEP=1:kept as it is"), "{after}");
    assert!(after.contains("ATTACH:https://example.org/letter.pdf"), "{after}");

    // HomeSM removes its event: gone from Radicale.
    let swim_event = core
        .seen("calendar.horizon")
        .iter()
        .flat_map(|h| h["upsert"].as_array().cloned().unwrap_or_default())
        .find(|o| o["title"] == "Swim")
        .unwrap()["event"]
        .as_str()
        .unwrap()
        .to_owned();
    let op = common::write(
        &mut core,
        &device,
        "remove_event",
        json!({"title": "", "event": swim_event}),
    )
    .await;
    core.wait("operation.updated", |p| {
        p["op"] == op.as_str() && p["state"] == "stored"
    })
    .await;
    let mut gone = false;
    for _ in 0..50 {
        if srv.get(&swim).await.is_none() {
            gone = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    assert!(gone, "HomeSM's removal reached Radicale");

    // The meeting, after all of it, is as it was.
    assert_eq!(
        srv.get(&format!("{cal}meeting.ics")).await.unwrap(),
        meeting_before
    );
    println!("both ways with Radicale: held");
    m.task.abort();
}

const CHOIR: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//other program//EN\r\nBEGIN:VEVENT\r\nUID:choir-interop\r\nDTSTAMP:20261120T090000Z\r\nDTSTART:{START}\r\nDTEND:{END}\r\nRRULE:FREQ=WEEKLY\r\nEXDATE:{LEFT_OUT}\r\nSUMMARY:Choir\r\nLOCATION:Hall A\r\nX-OTHER-PROGRAM:kept as it is\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:choir-interop\r\nDTSTAMP:20261120T090000Z\r\nRECURRENCE-ID:{CONCERT}\r\nDTSTART:{CONCERT_START}\r\nDTEND:{CONCERT_END}\r\nSUMMARY:Choir concert\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

/// "This and following" against Radicale, as in Outlook
/// (tests/graph_writes.rs): the old series ends before the split with every
/// line HomeSM does not map kept, the rest is a series of its own from the
/// split on with the change, and the override and the date left out from
/// the split on go to it.
#[tokio::test]
async fn this_and_following_with_radicale() {
    let Ok(root) = std::env::var("CALSYNC_RADICALE") else {
        eprintln!(
            "CALSYNC_RADICALE is not set: Radicale is not running for this test (tools/calendar-interop/run.sh)"
        );
        return;
    };
    let password = std::env::var("CALSYNC_RADICALE_PASSWORD").unwrap();
    let srv = Server {
        http: Client::new(Vec::new()),
        root: root.trim_end_matches('/').to_owned(),
        auth: format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(format!("amy:{password}"))
        ),
    };
    let cal = format!("/amy/choir-{}/", homesm_base::ids::random(6).to_ascii_lowercase());
    let mk = srv
        .send(
            "MKCALENDAR",
            &cal,
            Some((
                "application/xml",
                "<?xml version=\"1.0\"?><C:mkcalendar xmlns:D=\"DAV:\" xmlns:C=\"urn:ietf:params:xml:ns:caldav\"><D:set><D:prop><D:displayname>Choir</D:displayname></D:prop></D:set></C:mkcalendar>",
            )),
        )
        .await;
    assert_eq!(mk.status, 201, "MKCALENDAR");
    let now = homesm_base::time::now_ms();
    let (hour, week) = (3_600_000, 7 * 86_400_000);
    let t0 = (now / hour + 26) * hour;
    let choir = CHOIR
        .replace("{START}", &utc(t0))
        .replace("{END}", &utc(t0 + hour))
        .replace("{LEFT_OUT}", &utc(t0 + 6 * week))
        .replace("{CONCERT}", &utc(t0 + 5 * week))
        .replace("{CONCERT_START}", &utc(t0 + 5 * week + hour))
        .replace("{CONCERT_END}", &utc(t0 + 5 * week + 3 * hour));
    let r = srv
        .send("PUT", &format!("{cal}choir.ics"), Some(("text/calendar", &choir)))
        .await;
    assert!(r.status == 201 || r.status == 204, "PUT: {}", r.status);

    let m = common::start(&[]);
    let (mut core, _) = common::core(&m.endpoint).await;
    let (flow, _) = core.start_flow("link_calendar").await;
    common::step(&mut core, &flow, json!({"choice": "caldav"})).await;
    let pick = common::step(
        &mut core,
        &flow,
        json!({"url": srv.root, "user": "amy", "password": password}),
    )
    .await;
    let entry = pick["choices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"].as_str().unwrap().contains(&cal))
        .unwrap_or_else(|| panic!("the calendar among {pick}"))["id"]
        .clone();
    let done = common::step(&mut core, &flow, json!({"choice": entry})).await;
    assert_eq!(done["kind"], "done", "{done}");
    let device = common::added_device(&mut core).await;
    core.ok(
        "calendar.configure",
        json!({"calendar": device, "every": 5, "edit": true, "zone": "Europe/London"}),
    )
    .await;
    let (from, to) = (now, now + 60 * 86_400_000);
    let range = |r: &serde_json::Value| r["items"].as_array().cloned().unwrap_or_default();
    let on = |items: &[serde_json::Value], k: i64| -> Vec<String> {
        items
            .iter()
            .filter(|o| (o["starts"].as_i64().unwrap() - t0).div_euclid(week) == k)
            .map(|o| o["title"].as_str().unwrap_or_default().to_owned())
            .collect()
    };
    let mut items = Vec::new();
    for _ in 0..100 {
        let r = core
            .ok(
                "calendar.range",
                json!({"calendar": device, "from": from, "to": to, "mode": "items"}),
            )
            .await;
        items = range(&r);
        if items.len() >= 7 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    assert_eq!(on(&items, 5), ["Choir concert"], "{items:#?}");
    assert!(on(&items, 6).is_empty(), "{items:#?}");
    let fifth = items
        .iter()
        .find(|o| o["starts"].as_i64() == Some(t0 + 4 * week))
        .unwrap()
        .clone();
    let op = common::write(
        &mut core,
        &device,
        "change_event",
        json!({"event": fifth["event"], "occurrence": fifth["occurrence"], "scope": "following", "title": "Choir, new hall"}),
    )
    .await;
    core.wait("operation.updated", |p| {
        p["op"] == op.as_str() && p["state"] == "stored"
    })
    .await;
    // Radicale now holds the old series ended and the rest as its own.
    let mut rest = None;
    for _ in 0..50 {
        let r = srv.send("PROPFIND", &cal, Some(("application/xml", "<?xml version=\"1.0\"?><D:propfind xmlns:D=\"DAV:\"><D:prop><D:getetag/></D:prop></D:propfind>"))).await;
        let body = String::from_utf8_lossy(&r.body).into_owned();
        if let Some(h) = body
            .split("<href>")
            .chain(body.split("<D:href>"))
            .find(|p| p.contains("homesm.ics"))
        {
            rest = Some(h.split('<').next().unwrap().to_owned());
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    let rest = rest.expect("the rest in Radicale");
    let rest_text = srv
        .http
        .send(
            &Request::get(format!("{}{}", srv.root, rest), 1 << 20)
                .header("Authorization", srv.auth.clone())
                .accept("*/*"),
        )
        .await
        .unwrap();
    let rest_text = String::from_utf8_lossy(&rest_text.body).replace("\r\n ", "");
    let old = srv
        .get(&format!("{cal}choir.ics"))
        .await
        .unwrap()
        .replace("\r\n ", "");
    println!("the old series:\n{old}\nthe rest:\n{rest_text}");
    assert!(
        old.contains(&format!("UNTIL={}", utc(t0 + 4 * week - 1000))),
        "the old series ends before the split: {old}"
    );
    assert!(old.contains("X-OTHER-PROGRAM:kept as it is"), "{old}");
    assert!(!old.contains("Choir concert"), "the override moved: {old}");
    assert!(rest_text.contains("SUMMARY:Choir\\, new hall"), "{rest_text}");
    assert!(
        rest_text.contains(&format!("DTSTART:{}", utc(t0 + 4 * week))),
        "{rest_text}"
    );
    assert!(
        rest_text.contains(&format!("EXDATE:{}", utc(t0 + 6 * week))),
        "{rest_text}"
    );
    assert!(
        rest_text.contains(&format!("RECURRENCE-ID:{}", utc(t0 + 5 * week))),
        "{rest_text}"
    );
    assert!(rest_text.contains("SUMMARY:Choir concert"), "{rest_text}");
    assert!(
        !rest_text.contains("UID:choir-interop"),
        "the rest has a UID of its own: {rest_text}"
    );
    // And as HomeSM shows it after the next read.
    core.ok("device.refresh", json!({"device": device})).await;
    for _ in 0..100 {
        let r = core
            .ok(
                "calendar.range",
                json!({"calendar": device, "from": from, "to": to, "mode": "items"}),
            )
            .await;
        items = range(&r);
        if on(&items, 4) == ["Choir, new hall"] && on(&items, 5) == ["Choir concert"] {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    assert_eq!(on(&items, 3), ["Choir"], "{items:#?}");
    assert_eq!(on(&items, 4), ["Choir, new hall"], "{items:#?}");
    assert_eq!(on(&items, 5), ["Choir concert"], "{items:#?}");
    assert!(on(&items, 6).is_empty(), "{items:#?}");
    assert_eq!(on(&items, 7), ["Choir, new hall"], "{items:#?}");
    println!("this and following with Radicale: held");
    m.task.abort();
}
