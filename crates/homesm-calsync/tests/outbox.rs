//! The outbox survives `kill -9`: a write the module ended `stored` while
//! the account could not be reached is written once the module is started
//! again after it was killed, with no notice to stop. The module runs as a
//! process of its own here, this test program started again in the role
//! of the module (`outbox_module`), killed with SIGKILL.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::{Arc, Mutex};

use homesm_oauth::testing::{self, Answer, Fake};
use serde_json::json;

const CAL: &str = "family@group.calendar.google.com";

/// The module's role: runs it until it is killed.
#[tokio::test]
async fn outbox_module() {
    let Ok(dir) = std::env::var("CALSYNC_CHILD_DIR") else {
        return;
    };
    let rest: Vec<String> = std::env::var("CALSYNC_CHILD_ARGS")
        .unwrap()
        .split(' ')
        .map(str::to_owned)
        .collect();
    let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
    let args = testing::args(std::path::Path::new(&dir), "calsync", &rest);
    let _ = homesm_calsync::run(args).await;
}

fn child(dir: &std::path::Path, args: &str) -> std::process::Child {
    std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "outbox_module", "--nocapture"])
        .env("CALSYNC_CHILD_DIR", dir)
        .env("CALSYNC_CHILD_ARGS", args)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap()
}

#[tokio::test]
async fn a_write_stored_survives_kill_9() {
    if std::env::var("CALSYNC_CHILD_DIR").is_ok() {
        return;
    }
    // Google that cannot be reached for writes until `up`.
    let up = Arc::new(Mutex::new(false));
    let patched = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
    let (u, p) = (up.clone(), patched.clone());
    let now = homesm_base::time::now_ms();
    let start = homesm_base::time::format_rfc3339((now / 3_600_000 + 26) * 3_600_000);
    let end = homesm_base::time::format_rfc3339((now / 3_600_000 + 27) * 3_600_000);
    let fake = Fake::start(move |s| {
        let path = s.path();
        if path == "/token" {
            return Answer::json(
                200,
                json!({"access_token": "ya29.t", "expires_in": 3599,
                "scope": "https://www.googleapis.com/auth/calendar.events"}),
            );
        }
        let event = json!({"id": "dentist1", "etag": "\"e1\"", "status": "confirmed", "summary": "Dentist",
            "start": {"dateTime": start}, "end": {"dateTime": end}});
        if path.ends_with("/events") {
            return Answer::json(200, json!({"items": [event], "nextSyncToken": "s1"}));
        }
        if path.ends_with("/events/dentist1") {
            if !*u.lock().unwrap() {
                return Answer::json(503, json!({"error": {"code": 503, "message": "Backend Error"}}));
            }
            if s.method == "PATCH" {
                p.lock().unwrap().push(s.json());
                let mut v = event.clone();
                v["summary"] = s.json()["summary"].clone();
                return Answer::json(200, v);
            }
            return Answer::json(200, event);
        }
        Answer::json(404, json!({}))
    })
    .await;
    let args = format!(
        "--google-oauth-url {u} --google-api-url {u} --google-auth-url {u}/auth --google-device-client-id made-up-device --google-device-client-secret made-up-secret",
        u = fake.url
    );
    let dir = testing::temp("calsync-outbox");
    let endpoint = testing::args(&dir, "calsync", &[]).endpoint;

    let mut first = child(&dir, &args);
    let (mut core, _) = common::core(&endpoint).await;
    let adopted = core
        .ok(
            "calendar.adopt",
            json!({"entries": [{"id": "gcal_1", "kind": "google", "time_zone": "Europe/London", "every": 15,
                "calendar": CAL, "refresh_token": "1//made-up", "client_id": "made-up-device", "write": true}]}),
        )
        .await;
    let device = adopted["devices"][0]["device"].as_str().unwrap().to_owned();
    core.wait("calendar.state", |p| {
        p["calendar"] == device.as_str() && p["synced_at"].is_number()
    })
    .await;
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
    // The account is down: the write waits. Then, with no warning: SIGKILL.
    fake.wait_count(
        "/calendar/v3/calendars/family%40group.calendar.google.com/events/dentist1",
        1,
    )
    .await;
    first.kill().unwrap();
    let status = first.wait().unwrap();
    println!("the module was killed: {status}");
    assert!(patched.lock().unwrap().is_empty());

    *up.lock().unwrap() = true;
    let mut second = child(&dir, &args);
    let (_core, _) = common::core(&endpoint).await;
    for _ in 0..100 {
        if !patched.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let got = patched.lock().unwrap().clone();
    assert_eq!(
        got,
        vec![json!({"summary": "Dentist at 16:00"})],
        "the write went out once, after the restart"
    );
    second.kill().unwrap();
    let _ = second.wait();
    println!("the outbox survived kill -9: held");
}
