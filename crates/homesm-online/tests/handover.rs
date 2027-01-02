//! The online module hands its calendars to calsync through the core
//! (module-protocol.md, "Calendars handed over"): it offers
//! `calendar_handover`, announces none of them and reads none, answers
//! them with what reading them needs, and forgets them only when the core
//! says so, once they are moved, without giving a Google token back, which is
//! calsync's now.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use homesm_oauth::testing::{self, Core};
use serde_json::json;

#[tokio::test]
async fn calendars_are_handed_over_and_dropped_when_told() {
    let dir = testing::temp("online-handover");
    let args = testing::args(&dir, "online", &["--google-oauth-url", "http://127.0.0.1:9"]);
    std::fs::create_dir_all(&args.data_dir).unwrap();
    let services = json!({"format": 1, "services": [
        {"id": "calendar_7hd2ma", "service": "calendar", "url": "https://outlook.example/owa/calendar/made-up-secret/calendar.ics",
         "time_zone": "Europe/London", "every": 15, "soon": 30},
        {"id": "gcal_k3m9q2", "service": "google_calendar", "calendar": "family@group.calendar.google.com",
         "refresh": "1//made-up-test-token", "write": true, "time_zone": "Europe/London", "every": 20, "soon": 60},
        {"id": "prices_1", "service": "prices", "zone": "BE", "surcharge": 0.1, "vat": 6.0}
    ]});
    std::fs::write(args.data_dir.join("services.json"), services.to_string()).unwrap();
    let data = args.data_dir.clone();
    let endpoint = args.endpoint.clone();
    let module = tokio::spawn(homesm_online::run(args));

    let (mut core, inv) = Core::begin(&endpoint, "online").await;
    let hello = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": homesm_base::catalogue::VERSION}),
        )
        .await;
    assert!(
        hello["module"]["offers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o == "calendar_handover"),
        "{hello}"
    );
    let flows: Vec<&str> = hello["module"]["setup"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["id"].as_str().unwrap())
        .collect();
    assert!(
        !flows.contains(&"calendar") && !flows.contains(&"google_calendar"),
        "{flows:?}"
    );
    let devices: Vec<&str> = inv["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["device"].as_str().unwrap())
        .collect();
    assert!(
        !devices
            .iter()
            .any(|d| d.starts_with("calendar_") || d.starts_with("gcal_")),
        "announced none: {devices:?}"
    );

    let entries = core.ok("calendar.handover", json!({})).await;
    let list = entries["entries"].as_array().unwrap();
    assert_eq!(list.len(), 2, "{entries}");
    let link = list.iter().find(|e| e["kind"] == "link").unwrap();
    assert_eq!(
        (link["id"].clone(), link["every"].clone(), link["soon"].clone()),
        (json!("calendar_7hd2ma"), json!(15), json!(30))
    );
    assert_eq!(
        link["url"],
        "https://outlook.example/owa/calendar/made-up-secret/calendar.ics"
    );
    let google = list.iter().find(|e| e["kind"] == "google").unwrap();
    assert_eq!(google["refresh_token"], "1//made-up-test-token");
    assert_eq!(google["calendar"], "family@group.calendar.google.com");
    assert_eq!(
        (
            google["write"].clone(),
            google["soon"].clone(),
            google["every"].clone()
        ),
        (json!(true), json!(60), json!(20))
    );

    // Until the core says to drop them, they stay where they were.
    let file = std::fs::read_to_string(data.join("services.json")).unwrap();
    assert!(file.contains("gcal_k3m9q2"));
    core.ok(
        "calendar.handover",
        json!({"drop": ["calendar_7hd2ma", "gcal_k3m9q2"]}),
    )
    .await;
    let file = std::fs::read_to_string(data.join("services.json")).unwrap();
    assert!(
        !file.contains("gcal_k3m9q2") && !file.contains("calendar_7hd2ma") && file.contains("prices_1"),
        "{file}"
    );
    // Asked again: nothing more to hand over, and the move can run twice.
    let again = core.ok("calendar.handover", json!({})).await;
    assert_eq!(again["entries"], json!([]));
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), module).await;
}
