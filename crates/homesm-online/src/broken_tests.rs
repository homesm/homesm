//! Broken input never ends the module: answers of the services it asks,
//! damaged (`homesm-base/src/broken.rs`), and what is made of them.

#![allow(clippy::unwrap_used)]

use homesm_base::time::parse_rfc3339;
use homesm_base::tz::TimeZone;
use homesm_modkit::https as http;

use crate::{
    ai, ai_tools, carbon, clips, forecast, gemini, mcp, met, owm, prices, radio, rates, renewable, solar,
    voice, web,
};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

fn now() -> i64 {
    parse_rfc3339("2026-11-28T11:20:00Z").unwrap()
}

fn answer(body: &str) -> http::Response {
    http::Response {
        status: 200,
        headers: vec![("content-type", "application/json".into())],
        body: body.as_bytes().to_vec(),
    }
}

const MET: &str = r#"{"properties":{"timeseries":[
    {"time":"2026-11-28T11:00:00Z","data":{"instant":{"details":{"air_temperature":4.5,"relative_humidity":81.2,"wind_speed":2.1,"wind_from_direction":270.5,"air_pressure_at_sea_level":1013.2,"cloud_area_fraction":50.0}},
        "next_1_hours":{"summary":{"symbol_code":"rain"},"details":{"precipitation_amount":0.4}},
        "next_6_hours":{"summary":{"symbol_code":"cloudy"},"details":{"precipitation_amount":2.0}},
        "next_12_hours":{"summary":{"symbol_code":"partlycloudy_day"}}}},
    {"time":"2026-11-28T12:00:00Z","data":{"instant":{"details":{"air_temperature":5.0}},"next_1_hours":{"summary":{"symbol_code":"fog"}}}},
    {"time":"2026-11-29T13:00:00Z","data":{"instant":{"details":{"air_temperature":-3.0}},"next_6_hours":{"summary":{"symbol_code":"snow"},"details":{"precipitation_amount":1.0}}}}]}}"#;

/// What the weather part makes of a forecast's points.
fn weather(points: &[met::Point], tz: &TimeZone) {
    let at = met::At {
        now: now(),
        tz,
        latitude: 47.0,
        longitude: 8.5,
    };
    met::values(points, &at);
    met::covers(points, now());
    met::merge(points, points.to_vec(), now());
    let steps = forecast::steps(points, now() + 48 * 3_600_000);
    forecast::answer(&steps, now(), now() + 24 * 3_600_000);
}

#[test]
fn weather_forecasts() {
    let tz = TimeZone::named("Europe/London").unwrap();
    broken::json("MET's forecast", &[MET], 3_000, |t| {
        if let Ok(points) = met::parse(t.as_bytes()) {
            weather(&points, &tz);
        }
    });
    let mut seeds = broken::samples(include_str!("owm.rs"), "\"dt\"");
    assert!(seeds.len() >= 2);
    seeds.push(r#"{"cod":401,"message":"Invalid API key"}"#);
    broken::json("OpenWeather's forecast", &seeds, 2_500, |t| {
        owm::said(t.as_bytes());
        for one_call in [false, true] {
            if let Ok(points) = owm::parse(t.as_bytes(), one_call, &tz, now()) {
                weather(&points, &tz);
            }
        }
    });
}

#[test]
fn electricity() {
    const PRICES: &str = r#"{"unit":"EUR / MWh","series":[{"id":"day_ahead_price"}],"data":[
        {"timestamp":"2026-11-28T11:00:00Z","values":{"day_ahead_price":81.25}},
        {"timestamp":"2026-11-28T11:15:00Z","values":{"day_ahead_price":-2.5}},
        {"timestamp":"2026-11-28T11:00:00+00:00","values":{"day_ahead_price":null}},
        {"timestamp":"2026-11-29T01:00:00Z","values":{"day_ahead_price":9}}]}"#;
    let day = rates::parse(include_bytes!("../tests/data/ecb-2026-11-27.xml")).unwrap();
    broken::json("prices", &[PRICES], 4_000, |t| {
        prices::message(t.as_bytes());
        let Ok(hours) = prices::parse(t.as_bytes()) else {
            return;
        };
        let p = prices::Pricing {
            currency: "DKK",
            rate: prices::Rate::Ecb(std::slice::from_ref(&day)),
            surcharge: 0.1,
            vat: 8.1,
        };
        prices::values(&hours, now(), &p, prices::Parts::All);
        prices::next_ask(&hours, now());
        prices::merge(&hours, hours.clone(), now());
    });
    let seeds = [
        include_str!("../tests/data/ecb-2026-11-26.xml"),
        "<Cube><Cube time='2026-11-26'><Cube currency='DKK' rate='7.4'/></Cube></Cube>",
    ];
    broken::xml("exchange rates", &seeds, 4_000, |t| {
        if let Ok(d) = rates::parse(t.as_bytes()) {
            rates::next_ask(now(), Some(&d.day));
            rates::merge(std::slice::from_ref(&day), d);
        }
    });
    let share = r#"{"unit":"%","interval_minutes":60,"license":"CC BY 4.0","attributes":{"substitute":"false"},"series":[{"id":"share"}],"data":[
        {"timestamp":"2026-11-28T11:00:00Z","values":{"share":43.1}},{"timestamp":"2026-11-28T12:00:00Z","values":{"share":81.7,"substitute":true}}]}"#;
    broken::json("the renewable share", &[share], 6_000, |t| {
        if let Ok(s) = renewable::parse(t.as_bytes(), now()) {
            renewable::at(&s, now());
            renewable::merge(Some(s.clone()), s);
        }
    });
    let mut seeds = broken::samples(include_str!("carbon.rs"), "zone");
    seeds.push(r#"{"zone":"CH","carbonIntensity":48,"datetime":"2026-11-28T11:00:00.000Z"}"#);
    broken::json("the grid's mix", &seeds, 8_000, |t| {
        let _ = carbon::parse(t.as_bytes());
        let _ = carbon::parse_breakdown(t.as_bytes(), now());
    });
    let seeds = broken::samples(include_str!("solar.rs"), "watt_hours_day");
    broken::json("the sun's estimate", &seeds, 2_000, |t| {
        solar::message(t.as_bytes());
        if let Ok(f) = solar::parse(t.as_bytes()) {
            solar::values(&f, now());
            solar::next_change(&f, now());
            solar::covers(&f, now());
        }
    });
}

#[test]
fn answers_of_ai() {
    let mut seeds = broken::samples(include_str!("ai.rs"), "\"");
    seeds.extend(broken::samples(include_str!("gemini.rs"), "candidates"));
    seeds.push(r#"{"stop_reason":"tool_use","content":[{"type":"text","text":"ok"},{"type":"tool_use","id":"t1","name":"a__b","input":{"x":1}}],"usage":{"input_tokens":5,"output_tokens":7}}"#);
    broken::json("a model's answer", &seeds, 6_000, |t| {
        ai::read(Ok(answer(t)), "claude-haiku-5-5", now());
        gemini::read(Ok(answer(t)), "gemini-3.5-flash-lite", now());
        ai_tools::Style::Claude.said(&answer(t));
        ai_tools::Style::Gemini.said(&answer(t));
    });
    let seeds = [
        r#"{"jsonrpc":"2.0","id":1,"result":{"tools":[{"name":"a","description":"€","inputSchema":{"type":"object"}}]}}"#,
        "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{\"code\":-32601,\"message\":\"no\"}}\n\n",
    ];
    broken::text("a tool server's answer", &seeds, 10_000, |t| {
        let mut r = answer(t);
        let _ = mcp::answer_of(&r, 1);
        r.headers = vec![("content-type", "text/event-stream".into())];
        let _ = mcp::answer_of(&r, 1);
        mcp::offered_name(t, t, &["a".into()]);
    });
}

#[test]
fn radio_voices_and_addresses() {
    let found = r#"[{"stationuuid":"abcdef02-2345-4678-89ab-cdef01234567","name":"Radio X €","url":"http://a.example/s","url_resolved":"https://a.example/s.mp3","codec":"MP3","bitrate":128,"hls":0,"countrycode":"GB","country":"The United Kingdom","language":"english","tags":"news,talk"}]"#;
    let tune = r#"{"ok":"true","message":"retrieved station url","url":"http://a.example/s"}"#;
    let mut seeds = vec![found, tune];
    seeds.extend(broken::samples(include_str!("voice.rs"), "{"));
    seeds.push(r#"{"data":[{"price":21.5,"name":"Heat pump","n":"7","on":true}]}"#);
    broken::json("stations, voices and values", &seeds, 10_000, |t| {
        let _ = radio::parse_search(t.as_bytes());
        let _ = radio::parse_tune(t.as_bytes());
        let _ = voice::parse_voices(t.as_bytes());
        voice::refusal(401, t.as_bytes());
        for p in ["", "/data/0/price", "/data/0/n", "/ok"] {
            let _ = web::read(t.as_bytes(), p);
        }
    });
    broken::text(
        "a range or a header",
        &["bytes=0-499", "bytes=-500", "X-Key: a"],
        20_000,
        |t| {
            if let Some((a, b)) = clips::byte_range(t, 1_000) {
                assert!(a <= b && b < 1_000);
            }
            web::parse_header(t);
            web::valid_pointer(t);
        },
    );
    let seeds: [&[u8]; 2] = [
        b"ID3\x04\x00\x00\x00\x00\x00\x02ab\xff\xfb\x90\x64rest",
        b"\xff\xf3\x40\xc0data",
    ];
    broken::bytes("a clip", &seeds, 25_000, |b| {
        if clips::is_mp3(b) {
            clips::duration(b, 128);
        }
    });
}
