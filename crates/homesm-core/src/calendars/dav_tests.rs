//! CalDAV, app passwords and feeds through the core's own routes, on the
//! canary's home ([`super::canary`]): the canary's CalDAV and feed paths,
//! and a phone's writes.

#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use axum::Router;
use axum::body::Body as HttpBody;
use axum::http::{Request as HttpRequest, StatusCode};
use base64::Engine;
use serde_json::json;

use super::canary::{CANARY, assert_clean, setup};
use crate::api::tests::{As, call};
use crate::core::Core;

struct Got {
    status: StatusCode,
    etag: Option<String>,
    text: String,
}

/// One request to the core's CalDAV routes, signed in as `login`.
async fn dav(
    core: &Arc<Core>,
    auth: Option<(&str, &str)>,
    method: &str,
    path: &str,
    depth: Option<&str>,
    body: &str,
    extra: &[(&str, &str)],
) -> Got {
    let app: Router = super::dav::routes().with_state(core.clone());
    let mut b = HttpRequest::builder().method(method).uri(path);
    if let Some((l, s)) = auth {
        let v = base64::engine::general_purpose::STANDARD.encode(format!("{l}:{s}"));
        b = b.header("authorization", format!("Basic {v}"));
    }
    if let Some(d) = depth {
        b = b.header("depth", d);
    }
    for (k, v) in extra {
        b = b.header(*k, *v);
    }
    let r = tower::ServiceExt::oneshot(app, b.body(HttpBody::from(body.to_owned())).unwrap())
        .await
        .unwrap();
    let status = r.status();
    let etag = r
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let bytes = axum::body::to_bytes(r.into_body(), usize::MAX).await.unwrap();
    Got {
        status,
        etag,
        text: String::from_utf8_lossy(&bytes).into_owned(),
    }
}

/// A feed read with no sign-in.
async fn feed(core: &Arc<Core>, url: &str, if_none: Option<&str>) -> Got {
    let path = url.split_once("/api/v1").map(|(_, p)| p).unwrap();
    let extra: Vec<(&str, &str)> = if_none.map(|t| vec![("if-none-match", t)]).unwrap_or_default();
    let r = call(core, As::Nobody, None, "GET", path, None, &extra).await;
    Got {
        status: r.status,
        etag: None,
        text: r.text,
    }
}

const ALL_DATA: &str = r#"<?xml version="1.0"?><c:calendar-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:getetag/><c:calendar-data/></d:prop><c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="VEVENT"/></c:comp-filter></c:filter></c:calendar-query>"#;
const HOME_PROPS: &str = r#"<?xml version="1.0"?><d:propfind xmlns:d="DAV:" xmlns:cs="http://calendarserver.org/ns/" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:displayname/><d:resourcetype/><cs:getctag/><d:current-user-privilege-set/></d:prop></d:propfind>"#;

/// The calendars' path segments a home answer lists.
fn segments(text: &str, login: &str) -> Vec<String> {
    let home = format!("/dav/calendars/{login}/");
    text.split("<d:href>")
        .skip(1)
        .filter_map(|h| h.split("</d:href>").next())
        .filter_map(|h| h.strip_prefix(&home))
        .filter(|h| !h.is_empty())
        .map(|h| h.trim_end_matches('/').to_owned())
        .collect()
}

#[tokio::test]
async fn canary_caldav_and_feeds() {
    let k = setup().await;
    let c = k.core().clone();
    // Ben makes his own app password; nobody makes one for him, an
    // administrator included.
    let r = call(
        &c,
        As::Cookie(&k.sc),
        None,
        "POST",
        &format!("/people/{}/calendar-passwords", k.ben),
        Some(json!({ "device": "iPhone" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    let r = call(
        &c,
        As::Cookie(&k.sb),
        None,
        "POST",
        &format!("/people/{}/calendar-passwords", k.ben),
        Some(json!({ "device": "iPhone" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let login = r.json["login"].as_str().unwrap().to_owned();
    let secret = r.json["secret"].as_str().unwrap().to_owned();
    assert_eq!(login, "ben-iphone");
    let r = call(
        &c,
        As::Cookie(&k.sb),
        None,
        "POST",
        &format!("/people/{}/calendar-passwords", k.ben),
        Some(json!({ "device": "iPhone" })),
        &[],
    )
    .await;
    assert_eq!(r.json["login"], "ben-iphone-2", "login names stay unique");
    // A wrong secret, and none.
    assert_eq!(
        dav(
            &c,
            Some((&login, "wrong")),
            "PROPFIND",
            "/dav/",
            Some("0"),
            "",
            &[]
        )
        .await
        .status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        dav(&c, None, "PROPFIND", "/dav/", Some("0"), "", &[])
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    // iOS types the login with a capital first letter: it is the same login.
    let auth = Some((login.as_str(), secret.as_str()));
    let g = dav(
        &c,
        Some(("Ben-iphone", secret.as_str())),
        "PROPFIND",
        "/dav/",
        Some("0"),
        "",
        &[],
    )
    .await;
    assert_eq!(g.status.as_u16(), 207, "{}", g.text);
    let home = format!("/dav/calendars/{login}/");
    let g = dav(&c, auth, "PROPFIND", &home, Some("1"), HOME_PROPS, &[]).await;
    assert_eq!(g.status.as_u16(), 207, "{}", g.text);
    assert_clean("PROPFIND of the calendar home", "ben", &g.text);
    let cals = segments(&g.text, &login);
    let mine = cals.iter().find(|s| s.ends_with(&k.mine)).cloned().unwrap();
    let family = cals.iter().find(|s| s.ends_with(&k.family)).cloned().unwrap();
    // Every calendar's events at Ben's level: Amy's at busy, her private
    // event in Family at busy, the open one whole.
    for seg in &cals {
        let g = dav(
            &c,
            auth,
            "REPORT",
            &format!("{home}{seg}/"),
            Some("1"),
            ALL_DATA,
            &[],
        )
        .await;
        assert_eq!(g.status.as_u16(), 207, "{seg}: {}", g.text);
        assert_clean(&format!("calendar-query of {seg}"), "ben", &g.text);
        let g = dav(&c, auth, "PROPFIND", &format!("{home}{seg}/"), Some("1"), "", &[]).await;
        assert_clean(&format!("PROPFIND of {seg}"), "ben", &g.text);
    }
    let g = dav(
        &c,
        auth,
        "REPORT",
        &format!("{home}{family}/"),
        Some("1"),
        ALL_DATA,
        &[],
    )
    .await;
    assert!(
        g.text.contains("Swimming") && g.text.contains("SUMMARY:Busy"),
        "{}",
        g.text
    );
    let g = dav(
        &c,
        auth,
        "GET",
        &format!("{home}{mine}/{}.ics", k.mine_event),
        None,
        "",
        &[],
    )
    .await;
    assert_eq!(g.status, StatusCode::OK, "{}", g.text);
    assert_clean("GET of Amy's event", "ben", &g.text);
    // Nothing he sees below full is written: Amy's calendar, her private event.
    let put = format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:{}\r\nDTSTART:20261201T110000Z\r\nDTEND:20261201T120000Z\r\nSUMMARY:Mine now\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        k.mine_event
    );
    let g = dav(
        &c,
        auth,
        "PUT",
        &format!("{home}{mine}/{}.ics", k.mine_event),
        None,
        &put,
        &[],
    )
    .await;
    assert_eq!(g.status, StatusCode::FORBIDDEN, "{}", g.text);
    let put2 = put.replace(&k.mine_event, &k.private_event);
    let g = dav(
        &c,
        auth,
        "PUT",
        &format!("{home}{family}/{}.ics", k.private_event),
        None,
        &put2,
        &[],
    )
    .await;
    assert_eq!(g.status, StatusCode::FORBIDDEN, "{}", g.text);
    let g = dav(
        &c,
        auth,
        "DELETE",
        &format!("{home}{family}/{}.ics", k.private_event),
        None,
        "",
        &[],
    )
    .await;
    assert_eq!(g.status, StatusCode::FORBIDDEN, "{}", g.text);
    let r = call(
        &c,
        As::Cookie(&k.sa),
        None,
        "GET",
        &format!("/calendars/{}/events/{}", k.family, k.private_event),
        None,
        &[],
    )
    .await;
    assert!(
        r.text.contains(CANARY),
        "the private event is as it was: {}",
        r.json
    );

    // Feeds: Carl, an administrator, makes the Family calendar's at full;
    // Amy's private event in it is busy there.
    let r = call(
        &c,
        As::Cookie(&k.sb),
        None,
        "POST",
        &format!("/calendars/{}/feed", k.family),
        Some(json!({ "level": "full" })),
        &[("host", "hub.local")],
    )
    .await;
    assert_eq!(
        r.status,
        StatusCode::FORBIDDEN,
        "only an administrator makes a home calendar's feed: {}",
        r.json
    );
    let r = call(
        &c,
        As::Cookie(&k.sc),
        None,
        "POST",
        &format!("/calendars/{}/feed", k.family),
        Some(json!({ "level": "full" })),
        &[("host", "hub.local")],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let url = r.json["url"].as_str().unwrap().to_owned();
    assert!(url.starts_with("http://hub.local/api/v1/calendars/"), "{url}");
    let g = feed(&c, &url, None).await;
    assert_eq!(g.status, StatusCode::OK, "{}", g.text);
    assert_clean("the Family calendar's feed", "anyone with the address", &g.text);
    assert!(
        g.text.contains("Swimming")
            && g.text.contains("NAME:Family")
            && g.text.contains("REFRESH-INTERVAL;VALUE=DURATION:PT1H"),
        "{}",
        g.text
    );
    assert!(!g.text.contains("X-HOMESM"));
    // Only Amy makes her personal calendar's feed, administrators not.
    let r = call(
        &c,
        As::Cookie(&k.sc),
        None,
        "POST",
        &format!("/calendars/{}/feed", k.mine),
        Some(json!({ "level": "busy" })),
        &[("host", "hub.local")],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    let r = call(
        &c,
        As::Cookie(&k.sa),
        None,
        "POST",
        &format!("/calendars/{}/feed", k.mine),
        Some(json!({ "level": "busy" })),
        &[("host", "hub.local")],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let g = feed(&c, r.json["url"].as_str().unwrap(), None).await;
    assert_clean("Amy's feed at busy", "anyone with the address", &g.text);
    // A wrong secret answers as an unknown calendar.
    let wrong = format!(
        "{}/feed/{}.ics",
        url.split("/feed/").next().unwrap(),
        "a".repeat(26)
    );
    assert_eq!(feed(&c, &wrong, None).await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_phone_adds_changes_and_removes_events_and_syncs_by_token() {
    let k = setup().await;
    let c = k.core().clone();
    let r = call(
        &c,
        As::Cookie(&k.sa),
        None,
        "POST",
        &format!("/people/{}/calendar-passwords", k.amy),
        Some(json!({ "device": "iPad" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let login = r.json["login"].as_str().unwrap().to_owned();
    let secret = r.json["secret"].as_str().unwrap().to_owned();
    let pw = r.json["id"].as_str().unwrap().to_owned();
    let auth = Some((login.as_str(), secret.as_str()));
    let home = format!("/dav/calendars/{login}/");
    let g = dav(&c, auth, "PROPFIND", &home, Some("1"), HOME_PROPS, &[]).await;
    let seg = segments(&g.text, &login)
        .into_iter()
        .find(|s| s.ends_with(&k.family))
        .unwrap();
    let cal = format!("{home}{seg}/");
    let token_of = |t: &str| {
        t.split("<d:sync-token>")
            .nth(1)
            .and_then(|x| x.split("</d:sync-token>").next())
            .unwrap()
            .to_owned()
    };
    let sync = |token: &str| {
        format!(
            r#"<?xml version="1.0"?><d:sync-collection xmlns:d="DAV:"><d:sync-token>{token}</d:sync-token><d:sync-level>1</d:sync-level><d:prop><d:getetag/></d:prop></d:sync-collection>"#
        )
    };
    let g = dav(&c, auth, "REPORT", &cal, Some("1"), &sync(""), &[]).await;
    assert_eq!(g.status.as_u16(), 207, "{}", g.text);
    let t0 = token_of(&g.text);
    // A new event as an iPhone writes it, named by the phone.
    let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Apple Inc.//iOS 18//EN\r\nBEGIN:VEVENT\r\nUID:6F2E-PHONE-1\r\nDTSTAMP:20261125T090000Z\r\nDTSTART;TZID=Europe/London:20261202T180000\r\nDTEND;TZID=Europe/London:20261202T190000\r\nSUMMARY:Choir\r\nLOCATION:Hall\r\nX-HOMESM-ORIGIN:{\"rule\":\"r_fake\"}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let g = dav(
        &c,
        auth,
        "PUT",
        &format!("{cal}A1B2C3.ics"),
        None,
        ics,
        &[("if-none-match", "*")],
    )
    .await;
    assert_eq!(g.status, StatusCode::CREATED, "{}", g.text);
    let g = dav(
        &c,
        auth,
        "PUT",
        &format!("{cal}A1B2C3.ics"),
        None,
        ics,
        &[("if-none-match", "*")],
    )
    .await;
    assert_eq!(
        g.status,
        StatusCode::PRECONDITION_FAILED,
        "If-None-Match: * on what is there"
    );
    let g = dav(&c, auth, "GET", &format!("{cal}A1B2C3.ics"), None, "", &[]).await;
    assert_eq!(g.status, StatusCode::OK, "the phone's own name: {}", g.text);
    assert!(
        g.text.contains("SUMMARY:Choir") && !g.text.contains("X-HOMESM"),
        "{}",
        g.text
    );
    let tag = g.etag.clone().unwrap();
    // The same UID under another name is refused.
    let g = dav(&c, auth, "PUT", &format!("{cal}other.ics"), None, ics, &[]).await;
    assert_eq!(g.status, StatusCode::CONFLICT, "{}", g.text);
    assert!(
        g.text.contains("no-uid-conflict") && g.text.contains("A1B2C3.ics"),
        "{}",
        g.text
    );
    // HomeSM sees it, made by Amy.
    let r = call(
        &c,
        As::Cookie(&k.sa),
        None,
        "GET",
        &format!("/calendars/{}/events/6F2E-PHONE-1", k.family),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["title"], "Choir");
    assert_eq!(r.json["starts"], "2026-12-02T18:00:00.000Z", "{}", r.json);
    assert_eq!(r.json["created_by"], k.amy.as_str());
    assert!(
        r.json.get("origin").is_none(),
        "an origin is never read from a phone"
    );
    // Changed with If-Match: a stale tag is refused, the right one taken.
    let changed = ics.replace("SUMMARY:Choir", "SUMMARY:Choir rehearsal");
    let g = dav(
        &c,
        auth,
        "PUT",
        &format!("{cal}A1B2C3.ics"),
        None,
        &changed,
        &[("if-match", "\"0000\"")],
    )
    .await;
    assert_eq!(g.status, StatusCode::PRECONDITION_FAILED);
    let g = dav(
        &c,
        auth,
        "PUT",
        &format!("{cal}A1B2C3.ics"),
        None,
        &changed,
        &[("if-match", &tag)],
    )
    .await;
    assert_eq!(g.status, StatusCode::NO_CONTENT, "{}", g.text);
    let g = dav(&c, auth, "REPORT", &cal, Some("1"), &sync(&t0), &[]).await;
    assert!(g.text.contains("A1B2C3.ics"), "the change by token: {}", g.text);
    let t1 = token_of(&g.text);
    // Removed: the token tells it, by the phone's name.
    let g = dav(&c, auth, "DELETE", &format!("{cal}A1B2C3.ics"), None, "", &[]).await;
    assert_eq!(g.status, StatusCode::NO_CONTENT, "{}", g.text);
    let g = dav(&c, auth, "REPORT", &cal, Some("1"), &sync(&t1), &[]).await;
    assert!(
        g.text.contains("A1B2C3.ics") && g.text.contains("404"),
        "{}",
        g.text
    );
    // A token of another view (the calendar's level changed) is answered
    // valid-sync-token.
    let g = dav(
        &c,
        auth,
        "REPORT",
        &cal,
        Some("1"),
        &sync("http://home-sm.com/ns/sync/tnr-1"),
        &[],
    )
    .await;
    assert_eq!(g.status, StatusCode::FORBIDDEN);
    assert!(g.text.contains("valid-sync-token"));
    // Revoked: the phone is refused from the next request.
    let r = call(
        &c,
        As::Cookie(&k.sc),
        None,
        "DELETE",
        &format!("/people/{}/calendar-passwords/{pw}", k.amy),
        None,
        &[],
    )
    .await;
    assert_eq!(
        r.status,
        StatusCode::NO_CONTENT,
        "an administrator revokes: {}",
        r.json
    );
    assert_eq!(
        dav(&c, auth, "PROPFIND", &home, Some("1"), HOME_PROPS, &[])
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn a_feed_answers_304_and_stops_with_its_maker() {
    let k = setup().await;
    let c = k.core().clone();
    let r = call(
        &c,
        As::Cookie(&k.sc),
        None,
        "POST",
        &format!("/calendars/{}/feed", k.family),
        Some(json!({ "level": "titles" })),
        &[("host", "hub.local")],
    )
    .await;
    let url = r.json["url"].as_str().unwrap().to_owned();
    let r = call(
        &c,
        As::Nobody,
        None,
        "GET",
        url.split_once("/api/v1").unwrap().1,
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    let app: Router = Router::new()
        .nest("/api/v1", crate::api::routes())
        .with_state(c.clone());
    let req = HttpRequest::builder()
        .uri(url.split_once("hub.local").unwrap().1)
        .body(HttpBody::empty())
        .unwrap();
    let a = tower::ServiceExt::oneshot(app.clone(), req).await.unwrap();
    let tag = a.headers().get("etag").unwrap().to_str().unwrap().to_owned();
    let req = HttpRequest::builder()
        .uri(url.split_once("hub.local").unwrap().1)
        .header("if-none-match", &tag)
        .body(HttpBody::empty())
        .unwrap();
    let a = tower::ServiceExt::oneshot(app.clone(), req).await.unwrap();
    assert_eq!(a.status(), StatusCode::NOT_MODIFIED);
    // Its maker leaves the installation: the feed stops.
    super::person_left(&c, None, &k.carl).await;
    let r = call(
        &c,
        As::Nobody,
        None,
        "GET",
        url.split_once("/api/v1").unwrap().1,
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn expand_gives_each_occurrence_within_92_days() {
    let k = setup().await;
    let c = k.core().clone();
    let r = call(
        &c,
        As::Cookie(&k.sa),
        None,
        "POST",
        &format!("/people/{}/calendar-passwords", k.amy),
        Some(json!({ "device": "Mac" })),
        &[],
    )
    .await;
    let (login, secret) = (
        r.json["login"].as_str().unwrap().to_owned(),
        r.json["secret"].as_str().unwrap().to_owned(),
    );
    let r = call(&c, As::Cookie(&k.sa), None, "POST", &format!("/calendars/{}/events", k.family), Some(json!({
        "title": "Choir", "starts": "2026-12-01T18:00:00Z", "ends": "2026-12-01T19:00:00Z", "repeat": "FREQ=WEEKLY"
    })), &[]).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let auth = Some((login.as_str(), secret.as_str()));
    let home = format!("/dav/calendars/{login}/");
    let g = dav(&c, auth, "PROPFIND", &home, Some("1"), HOME_PROPS, &[]).await;
    let seg = segments(&g.text, &login)
        .into_iter()
        .find(|s| s.ends_with(&k.family))
        .unwrap();
    let q = |a: &str, b: &str| {
        format!(
            r#"<?xml version="1.0"?><c:calendar-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><c:calendar-data><c:expand start="{a}" end="{b}"/></c:calendar-data></d:prop><c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="VEVENT"><c:time-range start="{a}" end="{b}"/></c:comp-filter></c:comp-filter></c:filter></c:calendar-query>"#
        )
    };
    let g = dav(
        &c,
        auth,
        "REPORT",
        &format!("{home}{seg}/"),
        Some("1"),
        &q("20261201T010000Z", "20261222T010000Z"),
        &[],
    )
    .await;
    assert_eq!(g.status.as_u16(), 207, "{}", g.text);
    assert_eq!(
        g.text.matches("RECURRENCE-ID:").count(),
        3,
        "three weeks, three occurrences: {}",
        g.text
    );
    assert!(
        !g.text.contains("RRULE") && g.text.contains("DTSTART:20261208T180000Z"),
        "{}",
        g.text
    );
    // Past 92 days it is refused.
    let g = dav(
        &c,
        auth,
        "REPORT",
        &format!("{home}{seg}/"),
        Some("1"),
        &q("20261201T010000Z", "20270601T010000Z"),
        &[],
    )
    .await;
    assert_eq!(g.status, StatusCode::FORBIDDEN);
    assert!(g.text.contains("supported-filter"));
}

/// The address a phone's calendar program is given is the one the profile
/// names: where the request came, with its port, over HTTPS when it came
/// so, ending in `/dav/`; any signed-in person may ask for it.
#[tokio::test]
async fn the_dav_address_is_the_one_the_profile_names() {
    let k = setup().await;
    let c = k.core().clone();
    let r = call(
        &c,
        As::Cookie(&k.sb),
        None,
        "GET",
        "/calendar/dav",
        None,
        &[("host", "hub.local:8080")],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        r.json,
        json!({ "url": "http://hub.local:8080/dav/", "remote": false })
    );
    let r = call(
        &c,
        As::Cookie(&k.sb),
        None,
        "GET",
        "/calendar/dav",
        None,
        &[("host", "[fd00::5]:8443"), ("x-forwarded-proto", "https")],
    )
    .await;
    assert_eq!(r.json["url"], "https://[fd00::5]:8443/dav/");
    let r = call(
        &c,
        As::Nobody,
        None,
        "GET",
        "/calendar/dav",
        None,
        &[("host", "hub.local")],
    )
    .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

/// A phone's flight: DTEND keeps its own TZID and LOCATION its GEO, in and
/// out over CalDAV; a later PUT without GEO keeps the point while the place
/// is the same, and a new place has none.
#[tokio::test]
async fn a_phone_flight_keeps_its_end_zone_and_its_place_point() {
    let k = setup().await;
    let c = k.core().clone();
    let r = call(
        &c,
        As::Cookie(&k.sa),
        None,
        "POST",
        &format!("/people/{}/calendar-passwords", k.amy),
        Some(json!({ "device": "iPhone" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let login = r.json["login"].as_str().unwrap().to_owned();
    let secret = r.json["secret"].as_str().unwrap().to_owned();
    let auth = Some((login.as_str(), secret.as_str()));
    let home = format!("/dav/calendars/{login}/");
    let g = dav(&c, auth, "PROPFIND", &home, Some("1"), HOME_PROPS, &[]).await;
    let seg = segments(&g.text, &login)
        .into_iter()
        .find(|s| s.ends_with(&k.family))
        .unwrap();
    let at = format!("{home}{seg}/FLIGHT-1.ics");
    let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Apple Inc.//iOS 18//EN\r\nBEGIN:VEVENT\r\nUID:FLIGHT-1\r\nDTSTAMP:20261125T090000Z\r\nDTSTART;TZID=Europe/London:20261129T100000\r\nDTEND;TZID=America/New_York:20261129T130000\r\nSUMMARY:Flight to New York\r\nLOCATION:London Airport\r\nGEO:51.47002;-0.45428\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let g = dav(&c, auth, "PUT", &at, None, ics, &[("if-none-match", "*")]).await;
    assert_eq!(g.status, StatusCode::CREATED, "{}", g.text);
    let event = || {
        let c = c.clone();
        let (sa, fam) = (k.sa.clone(), k.family.clone());
        async move {
            call(
                &c,
                As::Cookie(&sa),
                None,
                "GET",
                &format!("/calendars/{fam}/events/FLIGHT-1"),
                None,
                &[],
            )
            .await
            .json
        }
    };
    let e = event().await;
    assert_eq!(e["ends"], "2026-11-29T18:00:00.000Z", "{e}");
    assert_eq!(e["end_zone"], "America/New_York", "{e}");
    assert_eq!(
        e["place_point"],
        json!({ "latitude": 51.47002, "longitude": -0.45428 }),
        "{e}"
    );
    let g = dav(&c, auth, "GET", &at, None, "", &[]).await;
    assert!(
        g.text.contains("DTEND;TZID=America/New_York:20261129T130000"),
        "{}",
        g.text
    );
    assert!(g.text.contains("GEO:51.47002;-0.45428"), "{}", g.text);
    // The phone writes it again without GEO: the point stays with the same place.
    let tag = g.etag.clone().unwrap();
    let again = ics
        .replace("GEO:51.47002;-0.45428\r\n", "")
        .replace("SUMMARY:Flight to New York", "SUMMARY:Flight LX 16");
    let g = dav(&c, auth, "PUT", &at, None, &again, &[("if-match", tag.as_str())]).await;
    assert_eq!(g.status, StatusCode::NO_CONTENT, "{}", g.text);
    let e = event().await;
    assert_eq!(e["title"], "Flight LX 16");
    assert_eq!(e["place_point"]["latitude"], 51.47002, "{e}");
    // Another place, without GEO: no point.
    let g = dav(&c, auth, "GET", &at, None, "", &[]).await;
    let moved = again.replace("LOCATION:London Airport", "LOCATION:Munich Airport");
    let g = dav(
        &c,
        auth,
        "PUT",
        &at,
        None,
        &moved,
        &[("if-match", g.etag.clone().unwrap().as_str())],
    )
    .await;
    assert_eq!(g.status, StatusCode::NO_CONTENT, "{}", g.text);
    let e = event().await;
    assert!(e.get("place_point").is_none(), "{e}");
}

/// A school type's holiday layer is named by the school holidays
/// after its region ("… · Vocational Schools", never its code), and a
/// phone gets it too: each period one read-only all-day event, as the tab
/// shows it, on the school layer: the region's own periods too, never on
/// the region's layer.
#[tokio::test]
async fn a_school_holiday_layer_is_named_and_reaches_phones() {
    use homesm_base::time::{civil_from_days, now_ms};
    let k = setup().await;
    let c = k.core().clone();
    crate::core::lock(&c.model).meta.tz = homesm_base::tz::TimeZone::named("Europe/London").unwrap();
    let today = c.home_time_zone("p_home").local_day(now_ms());
    let date = |d: i64| {
        let (y, m, d) = civil_from_days(d);
        format!("{y:04}-{m:02}-{d:02}")
    };
    let (from, until) = (today + 20, today + 32);
    let (ski, ski_until) = (today + 60, today + 70);
    c.holidays.store.set_school(homesm_holidays::Document::parse(&format!(
            r#"{{
  "format": 1, "kind": "school_holidays", "country": "DE", "updated": "2026-11-25",
  "source": {{ "path": "holidays/school/DE.toml", "sha256": "0000000000000000000000000000000000000000000000000000000000000000" }},
  "licence": "ODbL-1.0", "languages": ["de", "en"], "observed": [],
  "sources": ["https://www.kmk.org/service/ferien.html"],
  "areas": [ {{ "id": "DE-MV", "name": {{ "de": "Mecklenburg-Vorpommern" }} }}, {{ "id": "DE-MV:bbs", "name": {{ "de": "Berufliche Schulen", "en": "Vocational Schools" }} }} ],
  "days": [],
  "periods": [
    {{ "from": "{}", "until": "{}", "areas": ["DE-MV:bbs"], "kind": "school", "name": {{ "de": "Weihnachtsferien", "en": "Christmas holidays" }} }},
    {{ "from": "{}", "until": "{}", "areas": ["DE-MV"], "kind": "school", "name": {{ "de": "Winterferien", "en": "Winter holidays" }} }}
  ],
  "ahead": "2030-01-06"
}}"#,
            date(from),
            date(until),
            date(ski),
            date(ski_until)
        )).unwrap());
    let r = call(
        &c,
        As::Cookie(&k.sa),
        None,
        "PUT",
        "/holidays/settings/home",
        Some(json!({ "areas": ["DE-MV", "DE-MV:bbs"], "school": true })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = call(&c, As::Cookie(&k.sb), None, "GET", "/calendars", None, &[]).await;
    let layer = r
        .json
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == "holidays:DE-MV:bbs")
        .cloned()
        .unwrap_or_else(|| panic!("no school layer: {}", r.json));
    let name = layer["name"].as_str().unwrap();
    assert!(
        name.ends_with(" · Vocational Schools") && !name.contains("DE-MV"),
        "{name}"
    );
    // Ben's phone lists the layer by that name and gets the period.
    let r = call(
        &c,
        As::Cookie(&k.sb),
        None,
        "POST",
        &format!("/people/{}/calendar-passwords", k.ben),
        Some(json!({ "device": "iPhone" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let login = r.json["login"].as_str().unwrap().to_owned();
    let secret = r.json["secret"].as_str().unwrap().to_owned();
    let auth = Some((login.as_str(), secret.as_str()));
    let home = format!("/dav/calendars/{login}/");
    let g = dav(&c, auth, "PROPFIND", &home, Some("1"), HOME_PROPS, &[]).await;
    assert!(g.text.contains("Vocational Schools"), "{}", g.text);
    let seg = segments(&g.text, &login)
        .into_iter()
        .find(|s| s.contains("DE-MV:bbs") || s.contains("DE-MV%3Abbs"))
        .unwrap_or_else(|| panic!("the school layer is not served: {}", g.text));
    let g = dav(
        &c,
        auth,
        "REPORT",
        &format!("{home}{seg}/"),
        Some("1"),
        ALL_DATA,
        &[],
    )
    .await;
    assert_eq!(g.status.as_u16(), 207, "{}", g.text);
    assert!(g.text.contains("SUMMARY:Christmas holidays"), "{}", g.text);
    assert!(
        g.text.contains("SUMMARY:Winter holidays"),
        "the region's too: {}",
        g.text
    );
    let compact = |d: i64| date(d).replace('-', "");
    assert!(
        g.text.contains(&format!("DTSTART;VALUE=DATE:{}", compact(from)))
            && g.text
                .contains(&format!("DTEND;VALUE=DATE:{}", compact(until + 1))),
        "{}",
        g.text
    );
    // The region's layer holds the public days alone.
    let g = dav(&c, auth, "PROPFIND", &home, Some("1"), HOME_PROPS, &[]).await;
    let seg = segments(&g.text, &login)
        .into_iter()
        .find(|s| s.ends_with("DE-MV"))
        .unwrap_or_else(|| panic!("the region's layer is not served: {}", g.text));
    let g = dav(
        &c,
        auth,
        "REPORT",
        &format!("{home}{seg}/"),
        Some("1"),
        ALL_DATA,
        &[],
    )
    .await;
    assert_eq!(g.status.as_u16(), 207, "{}", g.text);
    assert!(
        g.text.contains("BEGIN:VEVENT")
            && !g.text.contains("SUMMARY:Winter holidays")
            && !g.text.contains("SUMMARY:Christmas holidays"),
        "{}",
        g.text
    );
    // The region alone: its own school layer, "School holidays · …", holds
    // the region's period, and the region's layer still the public days alone.
    let r = call(
        &c,
        As::Cookie(&k.sa),
        None,
        "PUT",
        "/holidays/settings/home",
        Some(json!({ "areas": ["DE-MV"], "school": true })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let g = dav(&c, auth, "PROPFIND", &home, Some("1"), HOME_PROPS, &[]).await;
    assert!(g.text.contains("School holidays · "), "{}", g.text);
    let all = segments(&g.text, &login);
    let school = all
        .iter()
        .find(|s| s.ends_with("school_holidays"))
        .unwrap_or_else(|| panic!("the region's school layer is not served: {}", g.text));
    let report = |seg: String| {
        let c = c.clone();
        let home = home.clone();
        async move {
            dav(
                &c,
                auth,
                "REPORT",
                &format!("{home}{seg}/"),
                Some("1"),
                ALL_DATA,
                &[],
            )
            .await
        }
    };
    let g = report(school.clone()).await;
    assert_eq!(g.status.as_u16(), 207, "{}", g.text);
    assert!(
        g.text.contains("SUMMARY:Winter holidays") && !g.text.contains("SUMMARY:Christmas holidays"),
        "{}",
        g.text
    );
    let region = all
        .iter()
        .find(|s| s.ends_with("DE-MV"))
        .unwrap_or_else(|| panic!("the region's layer is not served: {}", g.text));
    let g = report(region.clone()).await;
    assert!(
        g.text.contains("BEGIN:VEVENT") && !g.text.contains("SUMMARY:Winter holidays"),
        "{}",
        g.text
    );
}
