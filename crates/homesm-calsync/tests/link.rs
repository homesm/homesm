//! calsync reading a calendar's link from a web server that is not
//! HomeSM's: nginx, from its official image, serving an iCalendar file with
//! its own ETag and Last-Modified (tools/calendar-interop/run.sh starts
//! it). Runs when `CALSYNC_NGINX_URL` names the file and
//! `CALSYNC_NGINX_DIR` the folder nginx serves; else it says so and passes.
//!
//! An unchanged calendar is asked with If-None-Match and costs a 304; a
//! changed one sends added, changed and removed by UID.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use serde_json::json;

fn calendar(events: &[(&str, &str, i64)]) -> String {
    let mut s = String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//a school//EN\r\n");
    for (uid, title, at) in events {
        s.push_str(&format!(
            "BEGIN:VEVENT\r\nUID:{uid}\r\nDTSTAMP:20261120T080000Z\r\nDTSTART:{}\r\nDTEND:{}\r\nSUMMARY:{title}\r\nEND:VEVENT\r\n",
            homesm_dav::client::utc(*at),
            homesm_dav::client::utc(at + 3_600_000)
        ));
    }
    s.push_str("END:VCALENDAR\r\n");
    s
}

#[tokio::test]
async fn a_link_read_with_its_etag() {
    let (Ok(url), Ok(dir)) = (
        std::env::var("CALSYNC_NGINX_URL"),
        std::env::var("CALSYNC_NGINX_DIR"),
    ) else {
        eprintln!(
            "CALSYNC_NGINX_URL is not set: nginx is not running for this test (tools/calendar-interop/run.sh)"
        );
        return;
    };
    let file = std::path::Path::new(&dir).join("school.ics");
    let now = homesm_base::time::now_ms();
    let t0 = (now / 3_600_000 + 30) * 3_600_000;
    std::fs::write(
        &file,
        calendar(&[
            ("trip@school", "School trip", t0),
            ("sports@school", "Sports day", t0 + 86_400_000),
        ]),
    )
    .unwrap();

    let m = common::start(&[]);
    let (mut core, _) = common::core(&m.endpoint).await;
    let (flow, _) = core.start_flow("link_calendar").await;
    let form = common::step(&mut core, &flow, json!({"choice": "link"})).await;
    assert_eq!(form["kind"], "form", "{form}");
    let done = common::step(&mut core, &flow, json!({"url": url})).await;
    assert_eq!(done["kind"], "done", "{done}");
    let device = common::added_device(&mut core).await;
    let items = loop {
        let items = common::full_horizon(&mut core, &device).await;
        if items.len() == 2 {
            break items;
        }
    };
    assert!(common::find(&items, "School trip").is_some());
    let st = core
        .wait("calendar.state", |p| {
            p["calendar"] == device.as_str() && p["synced_at"].is_number()
        })
        .await;
    assert_eq!(st["account"]["write"], "none");
    // A link is read only.
    let (code, _) = common::refused(
        &mut core,
        &device,
        "add_event",
        json!({"title": "x", "starts": t0}),
    )
    .await;
    assert_eq!(code, 1002);

    // Unchanged: asked with its ETag, a 304 (nginx's log shows it).
    core.ok("device.refresh", json!({"device": device})).await;
    core.settle(1500).await;
    assert!(
        core.seen("events").is_empty(),
        "an unchanged calendar sends no events"
    );

    // Changed: one title, one gone, one new.
    std::fs::write(
        &file,
        calendar(&[
            ("trip@school", "School trip (coach at 7)", t0),
            ("concert@school", "Concert", t0 + 2 * 86_400_000),
        ]),
    )
    .unwrap();
    core.ok("device.refresh", json!({"device": device})).await;
    let mut kinds = Vec::new();
    while kinds.len() < 3 {
        let e = core.wait("events", |_| true).await;
        for x in e["events"].as_array().unwrap() {
            kinds.push((
                x["event"].as_str().unwrap().to_owned(),
                x["data"]["text"].as_str().unwrap_or_default().to_owned(),
            ));
        }
    }
    kinds.sort();
    assert_eq!(
        kinds,
        vec![
            ("added".into(), "Concert".into()),
            ("changed".into(), "School trip (coach at 7)".into()),
            ("removed".into(), "Sports day".into())
        ]
    );
    println!("a link with its ETag: held");
    m.task.abort();
}
