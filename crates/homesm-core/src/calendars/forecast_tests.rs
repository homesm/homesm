//! The weather at an event's place, through the API (`GET
//! /calendar/forecast`), with the online module faked: the point each
//! source gives (the event's, its zone's centre, the home's), rounded to
//! two decimals before it is sent; the summary of the event's time; an
//! event beyond the forecast and one that has ended; the answers kept;
//! 503 with no module. The level gate is the canary's
//! (`canary.rs`, `canary_the_weather_of_an_event`).

#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::StatusCode;
use futures_util::{SinkExt, StreamExt};
use homesm_base::time::{DAY, HOUR, MINUTE, format_rfc3339, now_ms, parse_rfc3339};
use homesm_protocol::transport::{Listener, endpoint_for, ws_server};
use homesm_protocol::{Incoming, method, rpc};
use serde_json::{Value as Json, json};
use tokio_tungstenite::tungstenite::Message;

use crate::api::tests::{As, call, home, home_with, person, session};
use crate::core::{Core, lock};
use crate::host::Host;
use crate::model::Rights;

/// The params of every `weather.forecast` the fake module was sent.
pub(crate) type Asked = Arc<Mutex<Vec<Json>>>;

/// The steps the fake gives from the hour asked: hourly for 60 hours, then
/// six-hourly, nine days in all; 10 °C rising a degree an hour, rain
/// (2.5 mm) in the third hour, thunder in the eighth.
fn steps(from: i64, to: i64) -> Json {
    let until = from + 9 * DAY;
    let mut out = Vec::new();
    let mut t = from;
    let mut h = 0;
    while t < until {
        let len = if h < 60 { HOUR } else { 6 * HOUR };
        let cond = match h {
            2 => "rain",
            7 => "thunderstorm",
            _ => "partly_cloudy",
        };
        if t + len > from && t < to {
            out.push(json!({"starts": format_rfc3339(t), "ends": format_rfc3339(t + len), "condition": cond,
                "temperature": 10.0 + f64::from(h), "precipitation": if h == 2 { 2.5 } else { 0.0 }, "wind_speed": 3.0}));
        }
        t += len;
        h += 1;
    }
    json!({"points": out, "until": format_rfc3339(until)})
}

/// The online module, faked as one the service manager runs: it offers
/// `forecast` and answers every `weather.forecast` with [`steps`], keeping
/// what it was asked. The core is one made with `home_with(["online"])`.
pub(crate) async fn weather_module(core: &Arc<Core>) -> Asked {
    let run_dir = core.cfg.runtime_dir.clone();
    std::fs::create_dir_all(&run_dir).unwrap();
    let mut listener = Listener::bind(&endpoint_for(&run_dir, "online")).unwrap();
    let asked: Asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    tokio::spawn(async move {
        let stream = listener.accept(None).await.unwrap();
        let mut ws = ws_server(stream).await.unwrap();
        let cursor = json!({"session": "s1", "seq": 1});
        while let Some(Ok(msg)) = ws.next().await {
            let Message::Text(text) = msg else { continue };
            let Ok(Incoming::Request { id, method, params }) = Incoming::parse(text.as_str()) else {
                continue;
            };
            let result = match method.as_str() {
                method::HELLO => json!({"protocol": 1,
                    "module": {"id": "online", "name": "Online services", "version": "1", "offers": ["forecast"]}}),
                method::INVENTORY_SNAPSHOT => json!({"cursor": cursor, "devices": []}),
                method::VALUES_SNAPSHOT => json!({"cursor": cursor, "readings": []}),
                method::HEALTH => json!({"state": "ok"}),
                method::WEATHER_FORECAST => {
                    log.lock().unwrap().push(params.clone());
                    let at = |k: &str| parse_rfc3339(params[k].as_str().unwrap()).unwrap();
                    steps(at("from"), at("to"))
                }
                _ => json!({}),
            };
            ws.send(Message::text(rpc::response(id, &result))).await.unwrap();
        }
    });
    Host::start(core, "online");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !core.host.is_running("online") || !core.host.offers("online", "forecast") {
        assert!(tokio::time::Instant::now() < deadline, "the module never ran");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    asked
}

#[tokio::test]
async fn the_weather_at_an_events_place_and_time() {
    let h = home_with(vec!["online".into()]).await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    lock(&c.model).meta.location = Some((51.50862, -0.16382));
    let req = |method: &'static str, path: String, body: Option<Json>| {
        let (c, s) = (c.clone(), s.clone());
        async move { call(&c, As::Cookie(&s), None, method, &path, body, &[]).await }
    };
    let r = req(
        "PUT",
        "/zones".into(),
        Some(json!({ "home_radius": 100, "zones": [
            { "name": "Museum", "latitude": 51.51087, "longitude": -0.14429, "radius": 100 }
        ] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = req("POST", "/calendars".into(), Some(json!({ "name": "Family" }))).await;
    let fam = r.json["id"].as_str().unwrap().to_owned();
    let base = now_ms().div_euclid(HOUR) * HOUR;
    let add = |body: Json| {
        let fam = fam.clone();
        async move {
            let r = req("POST", format!("/calendars/{fam}/events"), Some(body)).await;
            assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
            r.json["id"].as_str().unwrap().to_owned()
        }
    };
    let at = |t: i64| format_rfc3339(t);
    let swim = add(
        json!({ "title": "Swimming", "starts": at(base + 2 * HOUR), "ends": at(base + 3 * HOUR),
        "place": "Tivoli pool", "place_point": { "latitude": 51.51678, "longitude": -0.13419 } }),
    )
    .await;
    let piano = add(
        json!({ "title": "Piano", "starts": at(base + 6 * HOUR), "ends": at(base + 9 * HOUR),
        "place": "Museum", "place_zone": "z_museum" }),
    )
    .await;
    let dinner =
        add(json!({ "title": "Dinner", "starts": at(base + 4 * HOUR), "ends": at(base + 6 * HOUR) })).await;
    let call_ = add(json!({ "title": "A call", "starts": at(base + 2 * HOUR + 10 * MINUTE), "ends": at(base + 2 * HOUR + 30 * MINUTE) })).await;
    let far = add(json!({ "title": "Trip", "starts": at(base + 9 * DAY + 12 * HOUR), "ends": at(base + 9 * DAY + 14 * HOUR) })).await;
    let gone =
        add(json!({ "title": "Breakfast", "starts": at(base - 3 * HOUR), "ends": at(base - 2 * HOUR) }))
            .await;
    let get = |event: &str| {
        req(
            "GET",
            format!("/calendar/forecast?calendar={fam}&event={event}"),
            None,
        )
    };

    // No module gives the weather at a place: 503.
    let r = get(&swim).await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE, "{}", r.json);
    assert_eq!(r.json["error"]["code"], "forecast_unavailable");

    let asked = weather_module(c).await;
    // The event's own point, rounded to two decimals before it is sent.
    let r = get(&swim).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["place"], "event");
    assert_eq!(
        (
            &r.json["condition"],
            &r.json["temperature_min"],
            &r.json["temperature_max"],
            &r.json["precipitation"]
        ),
        (&json!("rain"), &json!(12.0), &json!(12.0), &json!(2.5)),
        "{}",
        r.json
    );
    assert_eq!(r.json["wind_speed_max"], 3.0);
    assert_eq!(
        (r.json["starts"].as_str(), r.json["ends"].as_str()),
        (
            Some(at(base + 2 * HOUR).as_str()),
            Some(at(base + 3 * HOUR).as_str())
        )
    );
    {
        let a = asked.lock().unwrap();
        assert_eq!(a.len(), 1);
        assert_eq!(
            (&a[0]["latitude"], &a[0]["longitude"]),
            (&json!(51.52), &json!(-0.13)),
            "{}",
            a[0]
        );
        assert_eq!(a[0]["from"], at(base), "the module is asked from this hour on");
        assert_eq!(a[0]["to"], at(base + 10 * DAY));
        assert!(!a[0].to_string().contains("Swimming") && !a[0].to_string().contains("Tivoli"));
    }
    // Asked again within 30 minutes: the answer kept, the module not asked.
    assert_eq!(get(&swim).await.status, StatusCode::OK);
    assert_eq!(asked.lock().unwrap().len(), 1);

    // A zone's centre: the worst weather of its hours, thunder.
    let r = get(&piano).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        (&r.json["place"], &r.json["condition"]),
        (&json!("zone"), &json!("thunderstorm")),
        "{}",
        r.json
    );
    assert_eq!(
        (&r.json["temperature_min"], &r.json["temperature_max"]),
        (&json!(16.0), &json!(18.0))
    );
    assert_eq!(r.json["precipitation"], 0.0);
    let sent = asked.lock().unwrap()[1].clone();
    assert_eq!(
        (&sent["latitude"], &sent["longitude"]),
        (&json!(51.51), &json!(-0.14))
    );

    // No place: the home's.
    let r = get(&dinner).await;
    assert_eq!(
        (r.status, &r.json["place"], &r.json["condition"]),
        (StatusCode::OK, &json!("home"), &json!("partly_cloudy")),
        "{}",
        r.json
    );
    let sent = asked.lock().unwrap()[2].clone();
    assert_eq!(
        (&sent["latitude"], &sent["longitude"]),
        (&json!(51.51), &json!(-0.16))
    );
    // Shorter than an hour: the hour that holds its start.
    let r = get(&call_).await;
    assert_eq!(
        (r.json["starts"].as_str(), r.json["ends"].as_str()),
        (
            Some(at(base + 2 * HOUR).as_str()),
            Some(at(base + 3 * HOUR).as_str())
        ),
        "{}",
        r.json
    );
    assert_eq!(asked.lock().unwrap().len(), 3, "the home's point is kept");

    // Beyond the forecast, and ended: no forecast, the module not asked.
    for e in [&far, &gone] {
        let r = get(e).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.json);
        assert_eq!(r.json["error"]["code"], "no_forecast", "{}", r.json);
    }
    // A repeating event's occurrence by its id; one that does not exist.
    let weekly = add(json!({ "title": "Swimming club", "starts": at(base + DAY + 2 * HOUR), "ends": at(base + DAY + 3 * HOUR), "repeat": "FREQ=WEEKLY" })).await;
    let r = req(
        "GET",
        format!(
            "/calendar/items?from={}&to={}",
            at(base).replace('+', "%2B"),
            at(base + 9 * DAY)
        ),
        None,
    )
    .await;
    let occ = r.json["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["event"] == json!(weekly))
        .unwrap()["occurrence"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = req(
        "GET",
        format!("/calendar/forecast?calendar={fam}&event={weekly}&occurrence={occ}"),
        None,
    )
    .await;
    assert_eq!(
        (r.status, &r.json["place"]),
        (StatusCode::OK, &json!("home")),
        "{}",
        r.json
    );
    let r = req(
        "GET",
        format!("/calendar/forecast?calendar={fam}&event={weekly}&occurrence={weekly}~19990101T010000Z"),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.json);
    assert_eq!(asked.lock().unwrap().len(), 3);
    // A calendar the asker does not see answers as none.
    let r = req(
        "GET",
        "/calendar/forecast?calendar=d_nothing&event=e".into(),
        None,
    )
    .await;
    assert_eq!(
        (r.status, &r.json["error"]["code"]),
        (StatusCode::NOT_FOUND, &json!("not_found"))
    );
}

/// A home without a place, and with no module: 404 for an event without a
/// place of its own, before any module is asked; 503 with a place.
#[tokio::test]
async fn no_place_and_no_module() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "POST",
        "/calendars",
        Some(json!({ "name": "Family" })),
        &[],
    )
    .await;
    let fam = r.json["id"].as_str().unwrap().to_owned();
    let t = now_ms() + HOUR;
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "POST",
        &format!("/calendars/{fam}/events"),
        Some(json!({ "title": "Dinner", "starts": format_rfc3339(t), "ends": format_rfc3339(t + HOUR) })),
        &[],
    )
    .await;
    let ev = r.json["id"].as_str().unwrap().to_owned();
    let path = format!("/calendar/forecast?calendar={fam}&event={ev}");
    let r = call(c, As::Cookie(&s), None, "GET", &path, None, &[]).await;
    assert_eq!(
        (r.status, &r.json["error"]["code"]),
        (StatusCode::NOT_FOUND, &json!("no_forecast")),
        "{}",
        r.json
    );
    lock(&c.model).meta.location = Some((51.50862, -0.16382));
    let r = call(c, As::Cookie(&s), None, "GET", &path, None, &[]).await;
    assert_eq!(
        (r.status, &r.json["error"]["code"]),
        (StatusCode::SERVICE_UNAVAILABLE, &json!("forecast_unavailable")),
        "{}",
        r.json
    );
}
