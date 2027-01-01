//! calsync with Microsoft Graph, from answers written as Microsoft's
//! published interface gives them (never a real account): the device code
//! at tenant `common` asking to read, the calendar read with
//! `calendarView/delta` page by page and then by its delta link, a
//! removal, refresh tokens that rotate and are used as they come, and the
//! two refusals of work and school accounts in their own words.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::{Arc, Mutex};

use homesm_oauth::testing::{Answer, Fake, Seen};
use serde_json::{Value, json};

#[derive(Default)]
struct Graph {
    url: String,
    /// How the token endpoint answers a device code: "ok", "blocked",
    /// "consent".
    mode: String,
    asked: u32,
    refresh_n: u32,
    used: Vec<String>,
    delta_reads: u32,
}

fn rfc(ms: i64) -> String {
    homesm_base::time::format_rfc3339(ms)
        .trim_end_matches('Z')
        .to_owned()
}

fn handle(g: &Arc<Mutex<Graph>>, s: &Seen, t0: i64) -> Answer {
    let mut g = g.lock().unwrap();
    let path = s.path().to_owned();
    let h = 3_600_000;
    match path.as_str() {
        "/common/oauth2/v2.0/devicecode" => {
            assert!(s.form("client_secret").is_none(), "a public client has no secret");
            assert_eq!(
                s.form("scope").as_deref(),
                Some("Calendars.Read offline_access User.Read")
            );
            return Answer::json(
                200,
                json!({"device_code": "made-up-device-code", "user_code": "ABCD-EFGH",
                "verification_uri": "https://microsoft.com/devicelogin", "expires_in": 900, "interval": 1}),
            );
        }
        "/common/oauth2/v2.0/token" => {
            let grant = s.form("grant_type").unwrap_or_default();
            if grant == "refresh_token" {
                g.used.push(s.form("refresh_token").unwrap_or_default());
                g.refresh_n += 1;
                return Answer::json(
                    200,
                    json!({"access_token": "eyJ.made-up", "expires_in": 60,
                    "refresh_token": format!("M.R3_made-up-{}", g.refresh_n + 1), "scope": "Calendars.Read offline_access User.Read"}),
                );
            }
            g.asked += 1;
            match g.mode.as_str() {
                "blocked" => {
                    return Answer::json(
                        400,
                        json!({"error": "invalid_grant",
                    "error_description": "AADSTS53003: Access has been blocked by Conditional Access policies. The access policy does not allow token issuance."}),
                    );
                }
                "consent" => {
                    return Answer::json(
                        400,
                        json!({"error": "invalid_grant",
                    "error_description": "AADSTS65001: The user or administrator has not consented to use the application."}),
                    );
                }
                _ => {}
            }
            if g.asked == 1 {
                return Answer::json(400, json!({"error": "authorization_pending"}));
            }
            return Answer::json(
                200,
                json!({"access_token": "eyJ.made-up", "expires_in": 60, "refresh_token": "M.R3_made-up-1",
                "scope": "Calendars.Read offline_access User.Read", "token_type": "Bearer"}),
            );
        }
        _ => {}
    }
    if s.bearer() != Some("eyJ.made-up") {
        return Answer::json(
            401,
            json!({"error": {"code": "InvalidAuthenticationToken", "message": "Access token is empty."}}),
        );
    }
    let url = g.url.clone();
    match path.as_str() {
        "/v1.0/me" => Answer::json(
            200,
            json!({"id": "u1", "mail": "amy@outlook.com", "userPrincipalName": "amy@outlook.com"}),
        ),
        "/v1.0/me/calendars" => Answer::json(
            200,
            json!({"value": [
                {"id": "AAMkCal1", "name": "Calendar", "canEdit": true, "isDefaultCalendar": true, "owner": {"address": "amy@outlook.com"}},
                {"id": "AAMkCal2", "name": "Ben's calendar", "canEdit": false, "isDefaultCalendar": false, "owner": {"address": "ben@outlook.com"}}
            ]}),
        ),
        "/v1.0/me/calendars/AAMkCal1/calendarView/delta" => {
            assert!(
                s.header("prefer")
                    .is_some_and(|p| p.contains("odata.maxpagesize"))
            );
            assert!(
                s.query("startDateTime").is_some() && s.query("endDateTime").is_some(),
                "the window is in the first request"
            );
            Answer::json(
                200,
                json!({"value": [
                {"id": "single1", "@odata.etag": "W/\"1\"", "type": "singleInstance", "subject": "Dentist",
                 "start": {"dateTime": rfc(t0), "timeZone": "UTC"}, "end": {"dateTime": rfc(t0 + h), "timeZone": "UTC"},
                 "isOrganizer": true, "showAs": "busy", "sensitivity": "normal"},
                {"id": "occ1", "@odata.etag": "W/\"2\"", "type": "occurrence", "seriesMasterId": "series1", "subject": "Choir",
                 "originalStart": format!("{}Z", rfc(t0 + 24 * h)),
                 "start": {"dateTime": rfc(t0 + 24 * h), "timeZone": "UTC"}, "end": {"dateTime": rfc(t0 + 25 * h), "timeZone": "UTC"},
                 "isOrganizer": true}
             ], "@odata.nextLink": format!("{url}/v1.0/next?page=2")}),
            )
        }
        "/v1.0/next" => Answer::json(
            200,
            json!({"value": [
            {"id": "meet1", "@odata.etag": "W/\"3\"", "type": "singleInstance", "subject": "Team lunch",
             "start": {"dateTime": rfc(t0 + 3 * h), "timeZone": "UTC"}, "end": {"dateTime": rfc(t0 + 4 * h), "timeZone": "UTC"},
             "isOrganizer": false, "attendees": [{"emailAddress": {"address": "boss@contoso.com"}}],
             "sensitivity": "private"}
        ], "@odata.deltaLink": format!("{url}/v1.0/delta?token=d1")}),
        ),
        "/v1.0/delta" => {
            g.delta_reads += 1;
            if s.query("token").as_deref() == Some("d1") {
                return Answer::json(
                    200,
                    json!({"value": [{"id": "single1", "@removed": {"reason": "deleted"}}],
                    "@odata.deltaLink": format!("{url}/v1.0/delta?token=d2")}),
                );
            }
            Answer::json(
                200,
                json!({"value": [], "@odata.deltaLink": format!("{url}/v1.0/delta?token=d2")}),
            )
        }
        _ => Answer::json(
            404,
            json!({"error": {"code": "ResourceNotFound", "message": path}}),
        ),
    }
}

async fn fake(mode: &str, t0: i64) -> (Fake, Arc<Mutex<Graph>>) {
    let g = Arc::new(Mutex::new(Graph {
        mode: mode.into(),
        ..Graph::default()
    }));
    let gg = g.clone();
    let f = Fake::start(move |s| handle(&gg, s, t0)).await;
    g.lock().unwrap().url = f.url.clone();
    (f, g)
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

async fn link(core: &mut homesm_oauth::testing::Core) -> (Value, Value) {
    let (flow, _) = core.start_flow("link_calendar").await;
    let s = core.step(&flow, json!({"choice": "microsoft"})).await;
    assert_eq!(s["kind"], "progress", "{s}");
    let code = core.moved(&flow).await;
    (flow, code)
}

#[tokio::test]
async fn microsoft_by_its_device_code_and_delta() {
    let now = homesm_base::time::now_ms();
    let t0 = (now / 3_600_000 + 26) * 3_600_000;
    let (f, g) = fake("ok", t0).await;
    let a = args(&f);
    let a: Vec<&str> = a.iter().map(String::as_str).collect();
    let m = common::start(&a);
    let (mut core, _) = common::core(&m.endpoint).await;
    let (flow, code) = link(&mut core).await;
    assert!(code["text"].as_str().unwrap().contains("ABCD-EFGH"), "{code}");
    assert_eq!(code["link"]["url"], "https://microsoft.com/devicelogin");
    let pick = core.moved(&flow).await;
    assert_eq!(pick["kind"], "choice", "{pick}");
    let done = common::step(&mut core, &flow, json!({"choice": "AAMkCal1"})).await;
    assert_eq!(done["kind"], "done", "{done}");
    let device = common::added_device(&mut core).await;
    let st = core
        .wait("calendar.state", |p| p["calendar"] == device.as_str())
        .await;
    assert_eq!(st["account"]["provider"], "microsoft");
    assert_eq!(st["account"]["write"], "not_granted");

    let items = loop {
        let items = common::full_horizon(&mut core, &device).await;
        if items.len() == 3 {
            break items;
        }
    };
    assert_eq!(common::find(&items, "Choir").unwrap()["repeats"], true);
    let lunch = common::find(&items, "Team lunch").unwrap();
    assert_eq!(
        (lunch["meeting"].clone(), lunch["private"].clone()),
        (json!(true), json!(true))
    );

    // The delta link: the dentist removed in Outlook.
    core.ok("device.refresh", json!({"device": device})).await;
    let removed = core
        .wait("events", |p| p["events"][0]["event"] == "removed")
        .await;
    assert_eq!(removed["events"][0]["data"]["text"], "Dentist");
    // Refresh tokens rotate, and each new one is the next one used.
    core.ok("device.refresh", json!({"device": device})).await;
    for _ in 0..100 {
        if g.lock().unwrap().delta_reads >= 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let used = g.lock().unwrap().used.clone();
    assert!(used.len() >= 2, "{used:?}");
    assert_eq!(used[0], "M.R3_made-up-1");
    assert_eq!(
        used[1], "M.R3_made-up-2",
        "the rotated token is the one used next: {used:?}"
    );
    println!("microsoft by its device code and delta: held");
    m.task.abort();
}

#[tokio::test]
async fn the_two_refusals_of_work_accounts() {
    let t0 = homesm_base::time::now_ms();
    for (mode, words) in [
        ("blocked", "Your organisation blocks this sign-in"),
        ("consent", "administrator must allow HomeSM"),
    ] {
        let (f, _) = fake(mode, t0).await;
        let a = args(&f);
        let a: Vec<&str> = a.iter().map(String::as_str).collect();
        let m = common::start(&a);
        let (mut core, _) = common::core(&m.endpoint).await;
        let (flow, _) = link(&mut core).await;
        let step = core.moved(&flow).await;
        assert_eq!(step["kind"], "error", "{step}");
        let text = step["text"].as_str().unwrap();
        assert!(text.contains(words), "{mode}: {text}");
        assert!(
            text.contains("published address"),
            "it points to the link: {text}"
        );
        m.task.abort();
    }
}
