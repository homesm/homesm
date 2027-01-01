//! The online services module end to end, against fakes of MET Norway's
//! Locationforecast, Forecast.Solar, Electricity Maps (carbon intensity and
//! power breakdown), Energy-Charts (prices and the renewable share), the
//! European Central Bank's reference rates and radio-browser.info on this
//! machine (plain HTTP, in their published shapes). This test is the
//! core.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_base::time::{HOUR, MINUTE, format_rfc3339, now_ms, parse_rfc3339};
use homesm_base::tz::TimeZone;
use homesm_modkit::Args;
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{Incoming, RpcError, rpc};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

const LAST_MODIFIED: &str = "Sat, 07 Nov 2026 19:37:03 GMT";
const GOOD_KEY: &str = "good-key-0123456789";
/// An Electricity Maps key that gives the carbon intensity and not the
/// power breakdown.
const INTENSITY_ONLY_KEY: &str = "intensity-only-key-0123";

// ---------------------------------------------------------------- the fakes

#[derive(Debug, Clone)]
struct Seen {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    /// When the fake answered it: what its answer was made from.
    at: i64,
}

impl Seen {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

struct Fake {
    url: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Fake {
    async fn start() -> Fake {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    return;
                };
                let log = log.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < 65536 {
                        match s.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let end = buf.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or(buf.len()) + 4;
                    let text = String::from_utf8_lossy(&buf[..end.min(buf.len())]).to_string();
                    let mut lines = text.split("\r\n");
                    let first = lines.next().unwrap_or_default().to_owned();
                    let method = first.split(' ').next().unwrap_or("GET").to_owned();
                    let path = first.split(' ').nth(1).unwrap_or("/").to_owned();
                    let headers: Vec<(String, String)> = lines
                        .take_while(|l| !l.is_empty())
                        .filter_map(|l| l.split_once(':'))
                        .map(|(n, v)| (n.trim().to_ascii_lowercase(), v.trim().to_owned()))
                        .collect();
                    // A request's body, as long as it says.
                    let length: usize = headers
                        .iter()
                        .find(|(n, _)| n == "content-length")
                        .and_then(|(_, v)| v.parse().ok())
                        .unwrap_or(0);
                    let mut body = buf.get(end..).unwrap_or_default().to_vec();
                    while body.len() < length {
                        match s.read(&mut chunk).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => body.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let req = Seen {
                        method,
                        path,
                        headers,
                        body,
                        at: now_ms(),
                    };
                    let (status, headers, body) = answer(&req);
                    log.lock().unwrap().push(req);
                    let mut out = format!("HTTP/1.1 {status} X\r\n");
                    for (n, v) in headers {
                        out.push_str(&format!("{n}: {v}\r\n"));
                    }
                    out.push_str(&format!(
                        "Content-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    ));
                    let _ = s.write_all(out.as_bytes()).await;
                    let _ = s.write_all(&body).await;
                    let _ = s.shutdown().await;
                });
            }
        });
        Fake { url, seen }
    }

    /// When the fake answered the first request whose path starts so.
    fn answered(&self, prefix: &str) -> i64 {
        self.requests(prefix).first().map(|r| r.at).unwrap()
    }

    fn requests(&self, prefix: &str) -> Vec<Seen> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.path.starts_with(prefix))
            .cloned()
            .collect()
    }

    async fn wait_for(&self, prefix: &str, n: usize) -> Vec<Seen> {
        for _ in 0..300 {
            let r = self.requests(prefix);
            if r.len() >= n {
                return r;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("fewer than {n} requests for {prefix}: {:#?}", self.requests(""));
    }
}

fn http_date(ms: i64) -> String {
    let c = homesm_base::time::Civil::from_ms(ms, 0);
    let wd = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][homesm_base::time::weekday(c.days()) as usize];
    let mon = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ][c.month as usize - 1];
    format!(
        "{wd}, {:02} {mon} {} {:02}:{:02}:{:02} GMT",
        c.day, c.year, c.hour, c.minute, c.second
    )
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3];
    out.extend(miniz_oxide::deflate::compress_to_vec(data, 6));
    out.extend(homesm_online::crc32(data).to_le_bytes());
    out.extend((data.len() as u32).to_le_bytes());
    out
}

/// A forecast in MET's shape from the current hour on: hourly for 60
/// hours, then every six hours; 7.5 °C now, rain in four hours.
fn met_forecast() -> Vec<u8> {
    met_forecast_from(7.5)
}

/// The temperature of the forecast for the weather at an event's place
/// now, which nothing else gives: never to be found in the module's files.
const AT_A_PLACE: f64 = 21.25;

/// [`met_forecast`] with another temperature now.
fn met_forecast_from(now_temperature: f64) -> Vec<u8> {
    let t0 = now_ms().div_euclid(HOUR) * HOUR;
    let at = |t: i64| format_rfc3339(t).replace(".000", "");
    let mut steps = Vec::new();
    for h in 0..60 {
        let rain = h == 4;
        steps.push(json!({"time": at(t0 + h * HOUR), "data": {
            "instant": {"details": {"air_pressure_at_sea_level": 1021.3, "air_temperature": now_temperature + h as f64 * 0.1,
                "cloud_area_fraction": 40.0, "relative_humidity": 81.0, "wind_from_direction": 225.0, "wind_speed": 3.4}},
            "next_1_hours": {"summary": {"symbol_code": if rain { "rain" } else { "fair_day" }},
                             "details": {"precipitation_amount": if rain { 2.3 } else { 0.0 }}},
            "next_6_hours": {"summary": {"symbol_code": "partlycloudy_day"}, "details": {"precipitation_amount": 2.3}},
            "next_12_hours": {"summary": {"symbol_code": "partlycloudy_day"}, "details": {}}}}));
    }
    for k in 0..30 {
        steps.push(json!({"time": at(t0 + 60 * HOUR + k * 6 * HOUR), "data": {
            "instant": {"details": {"air_temperature": 3.0, "wind_speed": 9.0}},
            "next_6_hours": {"summary": {"symbol_code": "snow"}, "details": {"precipitation_amount": 4.0}},
            "next_12_hours": {"summary": {"symbol_code": "snow"}, "details": {}}}}));
    }
    serde_json::to_vec(&json!({"type": "Feature", "geometry": {"type": "Point", "coordinates": [-0.134, 51.517, 298]},
        "properties": {"meta": {"updated_at": at(t0), "units": {"air_temperature": "celsius"}}, "timeseries": steps}}))
    .unwrap()
}

fn local_date(tz: &TimeZone, day: i64) -> String {
    let (y, m, d) = homesm_base::time::civil_from_days(day);
    let _ = tz;
    format!("{y:04}-{m:02}-{d:02}")
}

/// An estimate in Forecast.Solar's shape (`?time=utc`) for today and tomorrow.
fn solar_estimate() -> Vec<u8> {
    let tz = TimeZone::named("Europe/London").unwrap();
    let today = tz.local_day(now_ms());
    let mut watts = serde_json::Map::new();
    let mut wh = serde_json::Map::new();
    let mut days = serde_json::Map::new();
    for (d, peak, total) in [(today, 741.0, 4801.0), (today + 1, 1741.0, 9269.0)] {
        let mut sum = 0.0;
        for h in 7..=16 {
            let t = tz.at_day_time(d, h * 3600);
            let w = if h == 12 { peak } else { 300.0 };
            sum += w;
            let key = format_rfc3339(t).replace(".000Z", "+00:00");
            watts.insert(key.clone(), json!(w));
            wh.insert(key, json!(sum));
        }
        days.insert(local_date(&tz, d), json!(total));
    }
    serde_json::to_vec(&json!({"result": {"watts": watts, "watt_hours_period": {}, "watt_hours": wh, "watt_hours_day": days},
        "message": {"code": 0, "type": "success", "text": "",
            "info": {"latitude": 51.517, "longitude": -0.134, "place": "A street", "timezone": "Europe/London"},
            "ratelimit": {"period": 3600, "limit": 12, "remaining": 11}}}))
    .unwrap()
}

const CAFE: &str = "abcdef01-2345-4678-89ab-cdef01234567";
const CAFE_LOW: &str = "66666666-7777-4888-8999-aaaaaaaaaaaa";
const GONE: &str = "bbbbbbbb-cccc-4ddd-8eee-ffffffffffff";
/// The address the fake directory gives when a listen is counted: not the
/// one it listed, as when a station has moved its stream.
const MOVED: &str = "http://radio.example:8000/high-moved";

/// Stations in the shape radio-browser.info's search answered on
/// 2026-11-07, for a search of "cafe" in Ireland.
fn stations() -> Vec<u8> {
    let station = |uuid: &str, name: &str, url: &str, resolved: &str, bitrate: u32, tags: &str| {
        json!({"changeuuid": "00000000-0000-4000-8000-000000000001", "stationuuid": uuid, "serveruuid": null,
               "name": name, "url": url, "url_resolved": resolved, "homepage": "https://radio.example/",
               "favicon": "https://radio.example/favicon.ico", "tags": tags, "country": "Ireland",
               "countrycode": "IE", "iso_3166_2": "", "state": "", "language": "english", "languagecodes": "",
               "votes": 30, "lastchangetime": "2026-01-01 12:00:00", "lastchangetime_iso8601": "2026-01-01T12:00:00Z",
               "codec": "MP3", "bitrate": bitrate, "hls": 0, "lastcheckok": 1, "clickcount": 1, "clicktrend": 1,
               "ssl_error": 0, "geo_lat": null, "geo_long": null, "geo_distance": null, "has_extended_info": false})
    };
    serde_json::to_vec(&json!([
        station(
            CAFE,
            "Radio Café",
            "http://radio.example:8000/high.m3u",
            "http://radio.example:8000/high",
            256,
            "community,culture,news"
        ),
        station(
            CAFE_LOW,
            "Radio Café",
            "http://radio.example:8000/low.m3u",
            "http://radio.example:8000/low",
            96,
            "community,culture,low bandwidth,news"
        ),
        station(
            GONE,
            "Radio Cafe",
            "http://radio.example:8000/talk",
            "http://radio.example:8000/talk",
            320,
            "talk"
        ),
    ]))
    .unwrap()
}

fn answer(req: &Seen) -> (u16, Vec<(String, String)>, Vec<u8>) {
    let now = req.at;
    let json_type = ("Content-Type".to_owned(), "application/json".to_owned());
    if req.path.starts_with("/json/stations/search?") {
        let body = if req.path.contains("name=cafe") {
            stations()
        } else {
            b"[]".to_vec()
        };
        return (200, vec![json_type], body);
    }
    if let Some(uuid) = req.path.strip_prefix("/json/url/") {
        if uuid == GONE {
            return (404, Vec::new(), Vec::new());
        }
        let body = json!({"ok": true, "message": "retrieved station url", "stationuuid": uuid, "name": "Radio Café", "url": MOVED});
        return (200, vec![json_type], serde_json::to_vec(&body).unwrap());
    }
    if req.path.starts_with("/data/3.0/onecall") {
        if !req.path.contains("appid=GOODKEY0123456789") {
            return (
                401,
                vec![json_type],
                br#"{"cod":401,"message":"Invalid API key."}"#.to_vec(),
            );
        }
        // From the current hour on: 48 hours, then 8 days.
        let hour = now - now.rem_euclid(HOUR);
        let hourly: Vec<Value> = (0..48)
            .map(|i| json!({"dt": (hour + i * HOUR) / 1000, "temp": 10.0 + i as f64 / 10.0, "humidity": 70, "pressure": 1013,
                             "clouds": 50, "wind_speed": 3.0, "wind_deg": 200, "weather": [{"id": if i == 3 { 502 } else { 802 }}],
                             "rain": {"1h": if i == 3 { 4.0 } else { 0.0 }}}))
            .collect();
        let daily: Vec<Value> = (0..8)
            .map(|i| json!({"dt": (hour + 12 * HOUR + i * 24 * HOUR) / 1000, "temp": {"min": 3.0, "max": 15.0}, "humidity": 70,
                             "pressure": 1015, "clouds": 80, "wind_speed": 5.0, "wind_deg": 250, "weather": [{"id": 601}], "snow": 2.0}))
            .collect();
        let body = json!({"lat": 51.517, "lon": -0.134, "current": {"dt": now / 1000, "temp": 10.0}, "hourly": hourly, "daily": daily});
        return (200, vec![json_type], serde_json::to_vec(&body).unwrap());
    }
    if req.path.starts_with("/weatherapi/locationforecast/2.0/compact") {
        // The weather at an event's place asks for a point of two decimals:
        // its own forecast, which holds for an hour.
        let lat = req
            .path
            .split("lat=")
            .nth(1)
            .and_then(|q| q.split('&').next())
            .unwrap_or_default();
        if lat.split('.').nth(1).is_some_and(|d| d.len() == 2) {
            let headers = vec![
                json_type,
                ("Date".into(), http_date(now)),
                ("Expires".into(), http_date(now + HOUR)),
                ("Last-Modified".into(), LAST_MODIFIED.into()),
            ];
            return (200, headers, met_forecast_from(AT_A_PLACE));
        }
        if req.header("if-modified-since") == Some(LAST_MODIFIED) {
            return (
                304,
                vec![
                    ("Date".into(), http_date(now)),
                    ("Expires".into(), http_date(now + HOUR)),
                    ("Last-Modified".into(), LAST_MODIFIED.into()),
                ],
                Vec::new(),
            );
        }
        let body = met_forecast();
        let gz = req.header("accept-encoding").is_some_and(|v| v.contains("gzip"));
        let mut headers = vec![
            json_type,
            ("Date".into(), http_date(now)),
            ("Expires".into(), http_date(now + 2000)),
            ("Last-Modified".into(), LAST_MODIFIED.into()),
        ];
        if gz {
            headers.push(("Content-Encoding".into(), "gzip".into()));
            return (200, headers, gzip(&body));
        }
        return (200, headers, body);
    }
    if req.path.starts_with("/estimate/") {
        return (
            200,
            vec![json_type, ("X-Ratelimit-Remaining".into(), "11".into())],
            solar_estimate(),
        );
    }
    if req.path.starts_with("/v3/power-breakdown/latest") {
        return match req.header("auth-token") {
            Some(GOOD_KEY) => (200, vec![json_type], breakdown_answer(now)),
            Some(INTENSITY_ONLY_KEY) => (
                403,
                vec![json_type],
                br#"{"error":"Forbidden","message":"Your plan does not include this endpoint"}"#.to_vec(),
            ),
            _ => (
                401,
                vec![json_type],
                br#"{"error":"Invalid auth-token","message":"Please provide a valid authentication header."}"#.to_vec(),
            ),
        };
    }
    if req.path.starts_with("/v3/carbon-intensity/latest") {
        if req.header("auth-token") != Some(GOOD_KEY) && req.header("auth-token") != Some(INTENSITY_ONLY_KEY)
        {
            return (
                401,
                vec![json_type],
                br#"{"message":"Invalid authentication token"}"#.to_vec(),
            );
        }
        let hour = format_rfc3339(now.div_euclid(HOUR) * HOUR);
        let body = json!({"zone": "BE", "carbonIntensity": 254, "datetime": hour, "updatedAt": hour,
                          "emissionFactorType": "lifecycle", "isEstimated": true, "estimationMethod": "TIME_SLICER_AVERAGE"});
        return (200, vec![json_type], serde_json::to_vec(&body).unwrap());
    }
    if req.path == "/stats/eurofxref/eurofxref-daily.xml" {
        return (
            200,
            vec![("Content-Type".into(), "text/xml".into())],
            ecb_answer(),
        );
    }
    if let Some(country) = req.path.strip_prefix("/v2/signal?country=") {
        return match country {
            "be" | "dk" => (200, vec![json_type], signal_answer(country, now)),
            // Austria's share fails: its prices stay as they are.
            "at" => (500, Vec::new(), b"Internal Server Error".to_vec()),
            _ => (400, vec![json_type], br#"{"detail":"Invalid country"}"#.to_vec()),
        };
    }
    if req.path.starts_with("/v2/price?") {
        if !req.path.contains("bzn=BE&") && !req.path.contains("bzn=DK1&") && !req.path.contains("bzn=AT&") {
            return (
                400,
                vec![json_type],
                br#"{"detail":"Invalid bidding zone"}"#.to_vec(),
            );
        }
        return (200, vec![json_type], prices_answer(now));
    }
    if req.path == CALENDAR_PATH {
        return (
            200,
            vec![("Content-Type".into(), "text/calendar; charset=utf-8".into())],
            calendar_answer(now),
        );
    }
    if req.path.starts_with("/calendar/") {
        return (404, Vec::new(), b"Not Found".to_vec());
    }
    if req.path == WEB_PATH {
        if req.header("authorization") != Some(WEB_HEADER_VALUE) {
            return (401, vec![json_type], br#"{"error":"no"}"#.to_vec());
        }
        let n = WEB_ASKED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let body = json!({"data": [{"price": 21.5 + n as f64, "unit": "EUR"}]});
        return (200, vec![json_type], serde_json::to_vec(&body).unwrap());
    }
    if req.path.starts_with("/v2/voices") || req.path.starts_with("/v1/text-to-speech/") {
        return elevenlabs(req);
    }
    (404, Vec::new(), b"not here".to_vec())
}

const VOICE_KEY: &str = "sk_0123456789abcdef";
const RACHEL: &str = "21m00Tcm4TlvDq8ikWAM";
const ADAM: &str = "pNInz6obpgDQGcFmaJgB";

/// ElevenLabs as its API reference shows it: the account's voices
/// (`GET /v2/voices`) and a clip (`POST /v1/text-to-speech/<voice>`), MP3
/// at 64 kbit/s, 200 bytes for each character said (40 characters a
/// second); errors with `detail` as the service sends them.
fn elevenlabs(req: &Seen) -> (u16, Vec<(String, String)>, Vec<u8>) {
    let json_type = ("Content-Type".to_owned(), "application/json".to_owned());
    let refused = |status: u16, code: &str, message: &str| {
        let body = json!({"detail": {"type": "error", "code": code, "message": message, "status": code, "request_id": "r1"}});
        (
            status,
            vec![json_type.clone()],
            serde_json::to_vec(&body).unwrap(),
        )
    };
    if req.header("xi-api-key") != Some(VOICE_KEY) {
        return refused(401, "invalid_api_key", "Invalid API key");
    }
    if req.path.starts_with("/v2/voices") {
        let body = json!({"voices": [
            {"voice_id": RACHEL, "name": "Rachel", "category": "premade",
             "labels": {"accent": "american", "gender": "female", "age": "young"}, "description": null},
            {"voice_id": ADAM, "name": "Adam", "category": "premade", "labels": {"gender": "male"}},
            {"voice_id": "Xb7hH8MSUJpSbSDYk0k2", "name": "Grandma Mila", "category": "cloned", "labels": {}}
        ], "has_more": false, "total_count": 3, "next_page_token": null});
        return (200, vec![json_type], serde_json::to_vec(&body).unwrap());
    }
    let voice = req
        .path
        .trim_start_matches("/v1/text-to-speech/")
        .split('?')
        .next()
        .unwrap_or_default();
    if voice != RACHEL && voice != ADAM && voice != "Xb7hH8MSUJpSbSDYk0k2" {
        return refused(404, "voice_not_found", "The specified voice ID does not exist.");
    }
    let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
    let text = body["text"].as_str().unwrap_or_default();
    if text.contains("credits") {
        return refused(402, "insufficient_credits", "You have no credits left.");
    }
    let mut mp3 = vec![0xFF, 0xFB, 0x50, 0xC4];
    mp3.resize(200 * text.chars().count(), 0);
    (200, vec![("Content-Type".into(), "audio/mpeg".into())], mp3)
}

/// The calendar's secret address, and the web value's address with its key.
const CALENDAR_PATH: &str = "/calendar/private-0123abcd/basic.ics";
const WEB_PATH: &str = "/api/value?key=SECRET1";
const WEB_HEADER_VALUE: &str = "Bearer SECRET2";
static WEB_ASKED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Day-ahead prices in Energy-Charts' shape (`/v2/price`, quarter hours,
/// offsets in the answer's zone) from the current hour for 23 hours, as
/// before tomorrow's are published: an hour's quarters are 100, 110, 120
/// and 130 EUR/MWh and 10 more each hour, so the current hour's mean is 115.
fn prices_answer(now: i64) -> Vec<u8> {
    let t0 = now.div_euclid(HOUR) * HOUR;
    let mut data = Vec::new();
    for q in 0..23 * 4 {
        let t = t0 + q * 15 * 60_000;
        let v = [100.0, 110.0, 120.0, 130.0][(q % 4) as usize] + 10.0 * (q / 4) as f64;
        data.push(json!({"timestamp": format_rfc3339(t).replace(".000Z", "+00:00"), "values": {"day_ahead_price": v}}));
    }
    serde_json::to_vec(&json!({
        "schema_version": "2.0", "endpoint": "price", "country": "be", "bidding_zone": "BE",
        "timezone": "Europe/London", "resolution": "PT15M", "interval_minutes": 15, "unit": "EUR / MWh",
        "generated_at": format_rfc3339(now), "series": [{"id": "day_ahead_price", "name": "Day-ahead spot market price"}],
        "data": data, "attributes": {},
        "license": "CC BY 4.0 (creativecommons.org/licenses/by/4.0) from Bundesnetzagentur | SMARD.de", "deprecated": false
    }))
    .unwrap()
}

/// The fake's market price of the quarter hour starting at `starts`, in an
/// answer made at `answered`: 100, 110, 120 or 130 EUR/MWh in that hour,
/// 10 more each hour after.
fn quarter_price(starts: i64, answered: i64) -> f64 {
    let hours = (starts.div_euclid(HOUR) - answered.div_euclid(HOUR)) as f64;
    [100.0, 110.0, 120.0, 130.0][(starts.rem_euclid(HOUR) / (15 * MINUTE)) as usize] + 10.0 * hours
}

/// The fake's mean of the hour starting at `t`, in an answer made at
/// `answered`: 115 EUR/MWh in that hour, 10 more each hour after.
fn hour_mean(t: i64, answered: i64) -> f64 {
    115.0 + 10.0 * (t.div_euclid(HOUR) - answered.div_euclid(HOUR)) as f64
}

/// Energy-Charts' renewable share of the load (`/v2/signal`) in the shape
/// of the recorded answers (`data/energy-charts-signal-*.json`): by the
/// quarter hour from two hours before the current hour to four after,
/// 40 % and half a point more each quarter hour.
fn signal_answer(country: &str, now: i64) -> Vec<u8> {
    let from = now.div_euclid(HOUR) * HOUR - 2 * HOUR;
    let data: Vec<Value> = (0..24)
        .map(|q| {
            json!({"timestamp": format_rfc3339(from + q * 15 * MINUTE).replace(".000Z", "+00:00"),
                   "values": {"share": 40.0 + q as f64 * 0.5, "signal": 1}})
        })
        .collect();
    serde_json::to_vec(&json!({
        "schema_version": "2.0", "endpoint": "signal", "country": country, "bidding_zone": null,
        "timezone": "Europe/London", "resolution": "PT15M", "interval_minutes": 15, "unit": "%",
        "generated_at": format_rfc3339(now), "available_from": null, "available_until": null,
        "series": [{"id": "share", "name": "Renewable share of load"},
                   {"id": "signal", "name": "Traffic signal", "unit": "category"}],
        "data": data, "attributes": {"substitute": "false"},
        "license": "CC BY 4.0 (creativecommons.org/licenses/by/4.0), attribution: energy-charts.info",
        "deprecated": false
    }))
    .unwrap()
}

/// The fake's renewable share for the quarter hour starting at `starts`, in
/// an answer made at `answered`, as the module sends it: to whole percent.
fn share_at(starts: i64, answered: i64) -> f64 {
    let from = answered.div_euclid(HOUR) * HOUR - 2 * HOUR;
    (40.0 + ((starts - from) / (15 * MINUTE)) as f64 * 0.5).round()
}

/// Electricity Maps' power breakdown in the shape its API reference shows
/// for `/v3/power-breakdown/latest` (the figures made up).
fn breakdown_answer(now: i64) -> Vec<u8> {
    let hour = format_rfc3339(now.div_euclid(HOUR) * HOUR);
    serde_json::to_vec(&json!({
        "zone": "BE", "datetime": hour, "updatedAt": hour, "createdAt": hour,
        "powerConsumptionBreakdown": {"nuclear": 696, "geothermal": 0, "biomass": 31, "coal": 402, "wind": 2,
                                      "solar": 120, "hydro": 520, "gas": 61, "oil": 1, "unknown": 9,
                                      "hydro discharge": 40, "battery discharge": 0},
        "fossilFreePercentage": 63, "renewablePercentage": 51,
        "powerConsumptionTotal": 1882, "powerProductionTotal": 1790, "powerImportTotal": 420, "powerExportTotal": 328,
        "isEstimated": true, "estimationMethod": "TIME_SLICER_AVERAGE"
    }))
    .unwrap()
}

/// Today's day in Frankfurt, `YYYY-MM-DD`.
fn market_day() -> String {
    let tz = TimeZone::named("Europe/London").unwrap();
    let (y, m, d) = homesm_base::time::civil_from_days(tz.local_day(now_ms()));
    format!("{y:04}-{m:02}-{d:02}")
}

/// The European Central Bank's daily file as the ECB publishes it
/// (`/stats/eurofxref/eurofxref-daily.xml`): the recorded one of
/// 26 November 2026, given today's day in Frankfurt.
fn ecb_answer() -> Vec<u8> {
    include_str!("data/ecb-2026-11-26.xml")
        .replace("2026-11-26", &market_day())
        .into_bytes()
}

/// What a kilowatt-hour costs: (EUR/MWh / 1,000 x rate + surcharge) x
/// (1 + VAT / 100), to four decimals.
fn costs(eur_mwh: f64, rate: f64, surcharge: f64, vat: f64) -> f64 {
    ((eur_mwh / 1000.0 * rate + surcharge) * (1.0 + vat / 100.0) * 10_000.0).round() / 10_000.0
}

fn ical_time(ms: i64) -> String {
    let c = homesm_base::time::Civil::from_ms(ms, 0);
    format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        c.year, c.month, c.day, c.hour, c.minute, c.second
    )
}

/// A calendar as Google shares it, around `now`, the time it is asked for:
/// a meeting that began ten minutes before today's midnight in London
/// and goes on for 50 minutes after `now` (so that it always began before
/// today's all-day event and is listed ahead of it, whatever the time of
/// day), a short call in 4 s for 2 s, lunch in 64 s (so that "soon", a
/// minute before, comes in 4 s too), today all day in London, and a
/// weekly event with this week's occurrence cancelled.
fn calendar_answer(now: i64) -> Vec<u8> {
    let now = now.div_euclid(1000) * 1000;
    let tz = TimeZone::named("Europe/London").unwrap();
    let midnight = tz.at_day_time(tz.local_day(now), 0);
    let (y, m, d) = homesm_base::time::civil_from_days(tz.local_day(now));
    let today = format!("{y:04}{m:02}{d:02}");
    let event = |uid: &str, start: i64, end: i64, title: &str| {
        format!(
            "BEGIN:VEVENT\r\nDTSTART:{}\r\nDTEND:{}\r\nDTSTAMP:20261110T010000Z\r\nUID:{uid}@google.com\r\nSUMMARY:{title}\r\nSTATUS:CONFIRMED\r\nTRANSP:OPAQUE\r\nEND:VEVENT\r\n",
            ical_time(start),
            ical_time(end)
        )
    };
    let mut body = String::from(
        "BEGIN:VCALENDAR\r\nPRODID:-//Google Inc//Google Calendar 70.9054//EN\r\nVERSION:2.0\r\nCALSCALE:GREGORIAN\r\nMETHOD:PUBLISH\r\nX-WR-CALNAME:Family\r\nX-WR-TIMEZONE:Europe/London\r\n",
    );
    body.push_str(&event("standup", midnight - 600_000, now + 3_000_000, "Standup"));
    body.push_str(&event("call", now + 4_000, now + 6_000, "Short call"));
    body.push_str(&event("lunch", now + 64_000, now + 3_664_000, "Lunch"));
    body.push_str(&format!(
        "BEGIN:VEVENT\r\nDTSTART;VALUE=DATE:{today}\r\nDTEND;VALUE=DATE:{today}\r\nUID:day@google.com\r\nSUMMARY:Grandma visits\r\nEND:VEVENT\r\n"
    ));
    let week = now - 7 * 24 * HOUR + 2 * HOUR;
    body.push_str(&format!(
        "BEGIN:VEVENT\r\nDTSTART:{}\r\nDTEND:{}\r\nRRULE:FREQ=WEEKLY\r\nEXDATE:{}\r\nUID:weekly@google.com\r\nSUMMARY:Piano\r\nEND:VEVENT\r\n",
        ical_time(week),
        ical_time(week + HOUR),
        ical_time(week + 7 * 24 * HOUR)
    ));
    body.push_str("END:VCALENDAR\r\n");
    body.into_bytes()
}

// ---------------------------------------------------------------- the core

struct Core {
    ws: WebSocketStream<ClientStream>,
    next: u64,
    seen: Vec<(String, Value)>,
    unread: VecDeque<usize>,
    /// The latest reading of every value, by device/part/value.
    values: HashMap<String, Value>,
}

impl Core {
    async fn connect(endpoint: &str) -> Core {
        for _ in 0..100 {
            if let Ok(s) = connect(endpoint).await {
                return Core {
                    ws: ws_client(s).await.unwrap(),
                    next: 1,
                    seen: Vec::new(),
                    unread: VecDeque::new(),
                    values: HashMap::new(),
                };
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the module did not listen on {endpoint}");
    }

    async fn read(&mut self) -> Incoming {
        let msg = tokio::time::timeout(Duration::from_secs(15), self.ws.next())
            .await
            .expect("a message within 15 s")
            .expect("the connection is open")
            .unwrap();
        let m = Incoming::parse(msg.into_text().unwrap().as_str()).unwrap();
        if let Incoming::Notification { method, params } = &m {
            if method == "values.changed" {
                for r in params["readings"].as_array().into_iter().flatten() {
                    let key = format!(
                        "{}/{}/{}",
                        r["device"].as_str().unwrap_or(""),
                        r["part"].as_str().unwrap_or(""),
                        r["value"].as_str().unwrap_or("")
                    );
                    self.values.insert(key, r.clone());
                }
            }
            self.seen.push((method.clone(), params.clone()));
            self.unread.push_back(self.seen.len() - 1);
        }
        m
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value, RpcError> {
        let id = self.next;
        self.next += 1;
        self.ws
            .send(Message::text(rpc::request(id, method, &params)))
            .await
            .unwrap();
        loop {
            match self.read().await {
                Incoming::Response { id: got, result } if got == id => return Ok(result),
                Incoming::Error { id: Some(got), error } if got == id => return Err(error),
                _ => {}
            }
        }
    }

    async fn ok(&mut self, method: &str, params: Value) -> Value {
        match self.call(method, params).await {
            Ok(v) => v,
            Err(e) => panic!("{method}: {e}"),
        }
    }

    async fn wait(&mut self, method: &str, pred: impl Fn(&Value) -> bool) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(pos) = self
                .unread
                .iter()
                .position(|&i| self.seen[i].0 == method && pred(&self.seen[i].1))
            {
                let i = self.unread.remove(pos).unwrap();
                return self.seen[i].1.clone();
            }
            if tokio::time::Instant::now() > deadline {
                panic!("no {method} as expected; seen {:#?}", self.seen);
            }
            let _ = tokio::time::timeout(Duration::from_secs(15), self.read()).await;
        }
    }

    /// The latest reading of a value, waiting for one taken after `after`.
    async fn reading_after(&mut self, device: &str, part: &str, value: &str, after: i64) -> Value {
        let key = format!("{device}/{part}/{value}");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(r) = self
                .values
                .get(&key)
                .filter(|r| r["at"].as_i64().unwrap_or(0) > after)
            {
                return r.clone();
            }
            if tokio::time::Instant::now() > deadline {
                panic!(
                    "no reading of {key}; seen {:#?}",
                    self.values.keys().collect::<Vec<_>>()
                );
            }
            let _ = tokio::time::timeout(Duration::from_secs(15), self.read()).await;
        }
    }

    async fn reading(&mut self, device: &str, part: &str, value: &str) -> Value {
        self.reading_after(device, part, value, 0).await
    }

    /// The latest reading of a value once it holds a number.
    async fn number(&mut self, device: &str, part: &str, value: &str) -> Value {
        self.reading_until(device, part, value, |d| d.is_number()).await
    }

    /// The latest reading of a value once its data is `want`: a value the
    /// module sends again after a request of its own (the rates, the
    /// shares) is waited for, never timed.
    async fn reading_is(&mut self, device: &str, part: &str, value: &str, want: Value) -> Value {
        self.reading_until(device, part, value, |d| *d == want).await
    }

    /// The latest reading of a value once its data passes `ok`, read on
    /// for at most 15 s.
    async fn reading_until(
        &mut self,
        device: &str,
        part: &str,
        value: &str,
        ok: impl Fn(&Value) -> bool,
    ) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let r = self.reading(device, part, value).await;
            if ok(&r["data"]) {
                return r;
            }
            if tokio::time::Instant::now() > deadline {
                panic!("{device}/{part}/{value} is not as expected within 15 s: {r}");
            }
            let _ = tokio::time::timeout(Duration::from_millis(200), self.read()).await;
        }
    }

    /// `now`'s price and the start of its quarter hour, from one sending
    /// of them (read again if a quarter hour began in between).
    async fn price_now(&mut self, device: &str) -> (Value, i64) {
        self.now_with(device, "price").await
    }

    /// A value of `now` and the start of its quarter hour, from one sending
    /// of them (read again if a quarter hour began in between).
    async fn now_with(&mut self, device: &str, value: &str) -> (Value, i64) {
        loop {
            let before = self.reading(device, "now", "starts").await;
            let got = self.reading(device, "now", value).await;
            let after = self.reading(device, "now", "starts").await;
            if before["data"] == after["data"] {
                let starts = after["data"].as_str().and_then(parse_rfc3339).unwrap();
                return (got, starts);
            }
        }
    }

    async fn step(&mut self, flow: &str, input: Value) -> Value {
        self.ok("setup.step", json!({"flow_id": flow, "input": input}))
            .await["step"]
            .clone()
    }
}

fn start(dir: &Path, fake: &Fake) -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
    let mut rest: Vec<String> = [
        "--met-url",
        "--solar-url",
        "--carbon-url",
        "--prices-url",
        "--voice-url",
        "--openweather-url",
    ]
    .iter()
    .flat_map(|o| [(*o).to_owned(), fake.url.clone()])
    .collect();
    // The directory by a name that may have more than one address
    // (localhost: ::1 and 127.0.0.1, where the fake listens on the second
    // only), as all.api.radio-browser.info names all of its servers.
    rest.push("--radio-url".into());
    rest.push(fake.url.replace("127.0.0.1", "localhost"));
    start_with(dir, rest)
}

fn start_with(dir: &Path, rest: Vec<String>) -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "online");
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest,
    };
    (endpoint, tokio::spawn(homesm_online::run(args)))
}

async fn begin(endpoint: &str) -> (Core, Value, Value) {
    let mut core = Core::connect(endpoint).await;
    let h = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert_eq!(h["module"]["id"], "online");
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let values = core.ok("values.snapshot", json!({})).await;
    core.ok("subscribe", json!({"from": values["cursor"]})).await;
    (core, inv, values)
}

fn temp() -> PathBuf {
    std::env::temp_dir().join(format!("homesm-online-e2e-{}", homesm_base::ids::random(8)))
}

#[tokio::test(flavor = "current_thread")]
async fn a_core_adds_the_weather_a_solar_forecast_and_the_grid() {
    let fake = Fake::start().await;
    let dir = temp();
    let (endpoint, module) = start(&dir, &fake);
    let (mut core, inv, _) = begin(&endpoint).await;
    assert_eq!(inv["devices"].as_array().map(Vec::len), Some(0));
    let h = core.ok("health", json!({})).await;
    assert_eq!(h["state"], "ok", "{h}");

    // The weather: a place that is not one is asked for again.
    let s = core.ok("setup.start", json!({"flow": "weather"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    let form = &s["step"]["form"];
    assert_eq!(form["order"], json!(["name", "location", "time_zone"]));
    assert!(
        form["properties"]["time_zone"]["enum"]
            .as_array()
            .unwrap()
            .iter()
            .any(|z| z == "Europe/London")
    );
    // A zone typed by its old name is taken, and the form shown again has it by today's, once.
    let step = core
        .step(
            &flow,
            json!({"name": "Weather at home", "location": "London", "time_zone": "Europe/Kiev"}),
        )
        .await;
    let zone = &step["form"]["properties"]["time_zone"];
    assert_eq!(zone["default"], "Europe/Kyiv", "{step}");
    let named = |name: &str| {
        zone["enum"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|z| *z == name)
            .count()
    };
    assert_eq!((named("Europe/Kyiv"), named("Europe/Kiev")), (1, 0));
    let step = core
        .step(
            &flow,
            json!({"name": "Weather at home", "location": "London", "time_zone": "Europe/London"}),
        )
        .await;
    assert_eq!(step["kind"], "form");
    assert!(
        step["text"].as_str().unwrap().contains("latitude and longitude"),
        "{step}"
    );
    assert_eq!(step["form"]["properties"]["name"]["default"], "Weather at home");
    let step = core
        .step(
            &flow,
            json!({"name": "Weather at home", "location": "51.5169, -0.1342", "time_zone": "Europe/London"}),
        )
        .await;
    assert_eq!(step["kind"], "done", "{step}");
    let added = core.wait("inventory.changed", |p| p.get("added").is_some()).await;
    let dev = &added["added"][0];
    let weather = dev["device"].as_str().unwrap().to_owned();
    assert!(weather.starts_with("weather_"));
    assert_eq!(dev["kind"], "weather");
    assert_eq!(dev["maker"], "MET Norway");
    assert_eq!(dev["suggested_name"], "Weather at home");
    assert_eq!(dev["parts"].as_array().map(Vec::len), Some(20));
    assert_eq!(dev["parts"][13]["part"], "today");
    assert_eq!(dev["parts"][13]["label"], "Today");
    let r = core.reading(&weather, "now", "temperature").await;
    assert_eq!(r["data"], 7.5);
    assert_eq!(r["quality"], "fresh");
    let first = r["at"].as_i64().unwrap();
    let r = core.reading(&weather, "hour_4", "precipitation").await;
    assert_eq!(r["data"], 2.3);
    let r = core.reading(&weather, "hour_4", "condition").await;
    assert_eq!(r["data"], "rain");
    let r = core.reading(&weather, "tomorrow", "temperature_max").await;
    assert!(r["data"].as_f64().unwrap() > 7.5, "{r}");
    let met = fake.requests("/weatherapi/");
    assert_eq!(met.len(), 1);
    assert!(
        met[0].path.ends_with("compact?lat=51.517&lon=-0.134"),
        "{}",
        met[0].path
    );
    assert_eq!(
        met[0].header("user-agent"),
        Some(homesm_online::user_agent().as_str())
    );
    assert!(met[0].header("accept-encoding").unwrap().contains("gzip"));
    assert!(met[0].header("if-modified-since").is_none());

    // Asked again exactly when the answer expires (2 s here), with the
    // answer's Last-Modified; unchanged, it stays.
    let met = fake.wait_for("/weatherapi/", 2).await;
    assert_eq!(met[1].header("if-modified-since"), Some(LAST_MODIFIED));
    let r = core
        .reading_after(&weather, "now", "temperature", first + 1000)
        .await;
    assert_eq!(
        (r["data"].as_f64(), r["quality"].as_str()),
        (Some(7.5), Some("fresh"))
    );

    // A solar forecast: the weather's place is offered.
    let s = core.ok("setup.start", json!({"flow": "solar"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    assert_eq!(
        s["step"]["form"]["properties"]["location"]["default"],
        "51.517, -0.134"
    );
    let step = core
        .step(
            &flow,
            json!({"name": "Roof", "location": "51.517, -0.134", "tilt": 35, "direction": 180, "power": 91.5e9}),
        )
        .await;
    assert_eq!(step["kind"], "form", "too much power is asked for again: {step}");
    let step = core
        .step(
            &flow,
            json!({"name": "Roof", "location": "51.517, -0.134", "tilt": 35, "direction": 180, "power": 5}),
        )
        .await;
    assert_eq!(step["kind"], "done", "{step}");
    let added = core
        .wait("inventory.changed", |p| {
            p["added"][0]["device"]
                .as_str()
                .is_some_and(|d| d.starts_with("solar_"))
        })
        .await;
    let solar = added["added"][0]["device"].as_str().unwrap().to_owned();
    assert_eq!(added["added"][0]["kind"], "solar_forecast");
    // Now, 48 hours, today and tomorrow.
    let parts = added["added"][0]["parts"].as_array().unwrap();
    assert_eq!(parts.len(), 51);
    assert_eq!(parts[1]["part"], "hour_1");
    assert_eq!(parts[1]["capabilities"][0]["values"], json!(["power", "starts"]));
    assert_eq!(parts[50]["part"], "tomorrow");
    let next_hour = format_rfc3339((now_ms().div_euclid(HOUR) + 1) * HOUR);
    assert_eq!(
        core.reading(&solar, "hour_1", "starts").await["data"],
        next_hour.as_str()
    );
    assert!(core.reading(&solar, "hour_1", "power").await["data"].is_number());
    assert_eq!(core.reading(&solar, "today", "energy").await["data"], 4801.0);
    assert_eq!(core.reading(&solar, "tomorrow", "energy").await["data"], 9269.0);
    assert_eq!(
        core.reading(&solar, "tomorrow", "peak_power").await["data"],
        1741.0
    );
    let est = fake.requests("/estimate/");
    assert_eq!(est.len(), 1);
    assert_eq!(est[0].path, "/estimate/51.517/-0.134/35/0/5?time=utc");

    // The grid: a wrong key is refused, then the right one finds the zone.
    let s = core.ok("setup.start", json!({"flow": "carbon"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    assert_eq!(s["step"]["form"]["properties"]["key"]["format"], "password");
    let step = core
        .step(
            &flow,
            json!({"name": "Grid", "key": "wrong-key", "location": "51.5169, -0.1342"}),
        )
        .await;
    assert_eq!(step["kind"], "progress");
    let up = core
        .wait("setup.updated", |p| p["flow_id"] == flow.as_str())
        .await;
    assert_eq!(up["step"]["kind"], "error");
    assert_eq!(up["step"]["title"], "The key was refused");
    let step = core.step(&flow, json!({})).await;
    assert_eq!(step["kind"], "form");
    let step = core
        .step(
            &flow,
            json!({"name": "Grid", "key": GOOD_KEY, "location": "51.5169, -0.1342"}),
        )
        .await;
    assert_eq!(step["kind"], "progress");
    let up = core
        .wait("setup.updated", |p| p["flow_id"] == flow.as_str())
        .await;
    assert_eq!(up["step"]["kind"], "done", "{up}");
    let text = up["step"]["text"].as_str().unwrap();
    assert!(text.contains("254 g/kWh") && text.contains("zone BE"), "{text}");
    let added = core
        .wait("inventory.changed", |p| {
            p["added"][0]["device"]
                .as_str()
                .is_some_and(|d| d.starts_with("carbon_"))
        })
        .await;
    let grid = added["added"][0]["device"].as_str().unwrap().to_owned();
    assert_eq!(added["added"][0]["kind"], "power_grid");
    assert_eq!(
        added["added"][0]["parts"][0]["capabilities"],
        json!([{"capability": "carbon_intensity"}, {"capability": "grid_mix", "values": ["fossil_free", "renewable"]}])
    );
    assert!(
        added["added"][0]["description"]
            .as_str()
            .unwrap()
            .contains("fossil-free and renewable shares, data from Electricity Maps"),
        "{added}"
    );
    let r = core.reading(&grid, "main", "intensity").await;
    assert_eq!(r["data"], 254.0);
    // The power breakdown's shares, with the same key and header.
    let f = core.number(&grid, "main", "fossil_free").await;
    assert_eq!(
        (f["data"].as_f64(), f["quality"].as_str()),
        (Some(63.0), Some("fresh"))
    );
    assert_eq!(f["capability"], "grid_mix");
    core.reading_is(&grid, "main", "renewable", json!(51.0)).await;
    let breakdown = fake.requests("/v3/power-breakdown/");
    assert_eq!(breakdown.len(), 1);
    assert_eq!(breakdown[0].path, "/v3/power-breakdown/latest?zone=BE");
    assert_eq!(breakdown[0].header("auth-token"), Some(GOOD_KEY));
    let asked = fake.requests("/v3/carbon-intensity/");
    assert_eq!(asked.len(), 2);
    assert!(
        asked[1].path.ends_with("?lat=51.52&lon=-0.13"),
        "{}",
        asked[1].path
    );
    assert_eq!(asked[1].header("auth-token"), Some(GOOD_KEY));
    // Only the zone and the key are kept for the grid.
    let file = std::fs::read_to_string(dir.join("data").join("services.json")).unwrap();
    let kept: Value = serde_json::from_str(&file).unwrap();
    let entry = kept["services"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == grid.as_str())
        .unwrap();
    assert_eq!(
        entry,
        &json!({"id": grid, "service": "carbon", "zone": "BE", "key": GOOD_KEY})
    );
    assert!(
        !file.contains("Weather at home") && !file.contains("Grid\""),
        "names are the core's: {file}"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join("data").join("services.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0);
    }
    let h = core.ok("health", json!({})).await;
    assert_eq!(h["state"], "ok", "{h}");
    assert_eq!(h["detail"], "3 services, up to date.");

    // No commands; a backup; removing a device.
    let e = core
        .call(
            "command",
            json!({"op": "op1", "device": weather, "part": "now", "capability": "weather", "command": "refresh",
                   "deadline_ms": 5000, "cause": {"by": "person", "id": "p_owner"}}),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002);
    let b = dir.join("backup");
    std::fs::create_dir_all(&b).unwrap();
    let files = core.ok("backup", json!({"folder": b})).await;
    let names: Vec<&str> = files["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["path"].as_str())
        .collect();
    assert!(
        names.contains(&"services.json") && names.contains(&"cache.json"),
        "{names:?}"
    );
    core.ok("device.remove", json!({"device": solar})).await;
    let gone = core
        .wait("inventory.changed", |p| p.get("removed").is_some())
        .await;
    assert_eq!(gone["removed"][0], solar.as_str());

    // After a restart: the devices come back without their names, with the
    // values from before, and no service is asked before its answer expires.
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    drop(core);
    let before = fake.requests("").len();
    let (endpoint, module) = start(&dir, &fake);
    let (mut core, inv, values) = begin(&endpoint).await;
    let devices = inv["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 2);
    assert!(devices.iter().all(|d| d.get("suggested_name").is_none()));
    let temp = values["readings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["device"] == weather.as_str() && r["part"] == "now" && r["value"] == "temperature")
        .cloned()
        .unwrap();
    assert_eq!(temp["data"], 7.5);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        fake.requests("").len(),
        before,
        "nothing asked again before it expires"
    );
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// Every file under a folder, by its path there, with what it holds.
fn files(dir: &Path) -> std::collections::BTreeMap<String, String> {
    let mut out = std::collections::BTreeMap::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                todo.push(p);
            } else {
                let name = p.strip_prefix(dir).unwrap().to_string_lossy().replace('\\', "/");
                out.insert(
                    name,
                    String::from_utf8_lossy(&std::fs::read(&p).unwrap()).into_owned(),
                );
            }
        }
    }
    out
}

/// The weather at an event's place (`weather.forecast`): refused while the
/// module has no forecast from MET Norway; then a point of two decimals in
/// MET's own steps, asked of MET once while its answer holds; a third
/// decimal refused before MET is asked; 32 points kept, the one used
/// longest ago let go first; nothing of it written to the module's folder.
#[tokio::test(flavor = "current_thread")]
async fn the_weather_at_an_events_place() {
    let fake = Fake::start().await;
    let dir = temp();
    let (endpoint, module) = start(&dir, &fake);
    let mut core = Core::connect(&endpoint).await;
    let h = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert!(
        h["module"]["offers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o == "forecast"),
        "{h}"
    );
    let values = core.ok("values.snapshot", json!({})).await;
    core.ok("subscribe", json!({"from": values["cursor"]})).await;
    let now = now_ms();
    let ask = |latitude: &str, longitude: &str| {
        json!({"latitude": latitude.parse::<f64>().unwrap(), "longitude": longitude.parse::<f64>().unwrap(),
               "from": format_rfc3339(now), "to": format_rfc3339(now + 72 * HOUR)})
    };
    let asked = |query: &str| {
        fake.requests("/weatherapi/")
            .iter()
            .filter(|r| r.path.ends_with(query))
            .count()
    };

    // No forecast from MET Norway yet: refused, and MET is not asked.
    let e = core
        .call("weather.forecast", ask("51.51", "-0.16"))
        .await
        .unwrap_err();
    assert_eq!(e.code, homesm_protocol::code::METHOD_NOT_FOUND, "{e}");
    assert!(fake.requests("/weatherapi/").is_empty());

    let s = core.ok("setup.start", json!({"flow": "weather"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    let step = core
        .step(
            &flow,
            json!({"name": "Weather at home", "location": "51.5169, -0.1342", "time_zone": "Europe/London"}),
        )
        .await;
    assert_eq!(step["kind"], "done", "{step}");
    let added = core.wait("inventory.changed", |p| p.get("added").is_some()).await;
    let weather = added["added"][0]["device"].as_str().unwrap().to_owned();
    fake.wait_for("/weatherapi/", 1).await;
    // The module writes its files with the answer, before it sends the
    // values: they are read once the values came, not when MET was asked.
    core.reading(&weather, "now", "temperature").await;
    let kept = files(&dir.join("data"));

    // A point: MET's steps, hourly then six-hourly, over the span asked.
    let f = core.ok("weather.forecast", ask("51.51", "-0.16")).await;
    assert_eq!(asked("compact?lat=51.51&lon=-0.16"), 1);
    let points = f["points"].as_array().unwrap();
    assert_eq!(points[0]["temperature"], 21.3, "{f}");
    assert_eq!(points[0]["condition"], "mostly_clear");
    assert_eq!(
        (&points[4]["condition"], &points[4]["precipitation"]),
        (&json!("rain"), &json!(2.3))
    );
    assert_eq!(points[0]["wind_speed"], 3.4);
    let span = |p: &Value| {
        homesm_base::time::parse_rfc3339(p["ends"].as_str().unwrap()).unwrap()
            - homesm_base::time::parse_rfc3339(p["starts"].as_str().unwrap()).unwrap()
    };
    assert_eq!(span(&points[0]), HOUR);
    let last = points.last().unwrap();
    assert_eq!((span(last), &last["condition"]), (6 * HOUR, &json!("snow")));
    assert!(homesm_base::time::parse_rfc3339(last["starts"].as_str().unwrap()).unwrap() < now + 72 * HOUR);
    let until = homesm_base::time::parse_rfc3339(f["until"].as_str().unwrap()).unwrap();
    assert!(until > now + 8 * 24 * HOUR, "{f}");

    // Again while MET's answer holds: nothing is sent to MET.
    core.ok("weather.forecast", ask("51.51", "-0.16")).await;
    assert_eq!(asked("compact?lat=51.51&lon=-0.16"), 1);

    // A third decimal is refused before MET is asked.
    let e = core
        .call("weather.forecast", ask("51.511", "-0.16"))
        .await
        .unwrap_err();
    assert_eq!(e.code, homesm_protocol::code::INVALID_PARAMS, "{e}");
    assert_eq!(asked("compact?lat=51.511&lon=-0.16"), 0);

    // 32 points are kept: 31 more, then the first used again is still kept.
    for i in 1..32 {
        core.ok("weather.forecast", ask("51.51", &format!("9.{i:02}")))
            .await;
    }
    core.ok("weather.forecast", ask("51.51", "-0.16")).await;
    assert_eq!(asked("compact?lat=51.51&lon=-0.16"), 1);
    // A 33rd lets go of the one used longest ago, which MET is asked for again.
    core.ok("weather.forecast", ask("51.51", "10.00")).await;
    core.ok("weather.forecast", ask("51.51", "-0.16")).await;
    assert_eq!(asked("compact?lat=51.51&lon=-0.16"), 1);
    assert_eq!(asked("compact?lat=51.51&lon=9.01"), 1);
    core.ok("weather.forecast", ask("51.51", "9.01")).await;
    assert_eq!(asked("compact?lat=51.51&lon=9.01"), 2);
    assert_eq!(asked("compact?lat=51.51&lon=9.02"), 1);

    // Nothing of it is written: the same files, none with its forecast.
    let now_kept = files(&dir.join("data"));
    assert_eq!(
        now_kept.keys().collect::<Vec<_>>(),
        kept.keys().collect::<Vec<_>>()
    );
    for (name, text) in &now_kept {
        assert!(
            !text.contains(&AT_A_PLACE.to_string()),
            "{name} holds the forecast of a place"
        );
    }
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn a_core_adds_the_weather_from_openweathermap() {
    let fake = Fake::start().await;
    let dir = temp();
    let (endpoint, module) = start(&dir, &fake);
    let (mut core, _, _) = begin(&endpoint).await;
    let add = |key: &str| json!({"name": "Weather", "location": "51.5169, -0.1342", "time_zone": "Europe/London", "key": key, "plan": "one_call"});
    // A key that is not one is refused in the form; one OpenWeather refuses shows in the health.
    let s = core.ok("setup.start", json!({"flow": "openweathermap"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    assert_eq!(s["step"]["form"]["properties"]["key"]["format"], "password");
    let step = core.step(&flow, add("short")).await;
    assert_eq!(step["kind"], "form", "{step}");
    let step = core.step(&flow, add("BADKEY0123456789")).await;
    assert_eq!(step["kind"], "done", "{step}");
    let added = core.wait("inventory.changed", |p| p.get("added").is_some()).await;
    let bad = added["added"][0]["device"].as_str().unwrap().to_owned();
    assert_eq!(added["added"][0]["maker"], "OpenWeather");
    let h = core
        .wait("health.changed", |p| {
            p["detail"]
                .as_str()
                .is_some_and(|d| d.contains("refused the key"))
        })
        .await;
    assert_eq!(h["state"], "degraded", "{h}");
    core.ok("device.remove", json!({"device": bad})).await;

    // A good key: the hours and the days, as the weather's parts.
    let s = core.ok("setup.start", json!({"flow": "openweathermap"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    let step = core.step(&flow, add("GOODKEY0123456789")).await;
    assert_eq!(step["kind"], "done", "{step}");
    let added = core.wait("inventory.changed", |p| p.get("added").is_some()).await;
    let weather = added["added"][0]["device"].as_str().unwrap().to_owned();
    assert_eq!(core.reading(&weather, "now", "temperature").await["data"], 10.0);
    let r = core.reading(&weather, "hour_3", "condition").await;
    assert_eq!(r["data"], "heavy_rain", "{r}");
    assert_eq!(
        core.reading(&weather, "hour_3", "precipitation").await["data"],
        4.0
    );
    let r = core.reading(&weather, "day_3", "temperature_min").await;
    assert_eq!(r["data"], 3.0, "{r}");
    assert_eq!(core.reading(&weather, "day_3", "condition").await["data"], "snow");
    let asked = fake.requests("/data/3.0/onecall");
    assert!(asked.iter().all(|r| r.path.contains("units=metric")));
    // The key stays in the module's data folder, never in what it says.
    let kept = std::fs::read_to_string(dir.join("data/services.json")).unwrap();
    assert!(kept.contains("GOODKEY0123456789"));
    assert!(!added.to_string().contains("GOODKEY"));
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn a_core_finds_keeps_tunes_and_removes_radio_stations() {
    let fake = Fake::start().await;
    let dir = temp();
    let (endpoint, module) = start(&dir, &fake);
    let (mut core, _, _) = begin(&endpoint).await;
    let cafe = "s_abcdef012345467889abcdef";
    let low = "s_66666666777748888999aaaa";
    let gone = "s_bbbbbbbbcccc4ddd8eeeffff";

    // The search: something must be given; then the stations found.
    let s = core.ok("setup.start", json!({"flow": "radio"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    assert_eq!(s["step"]["kind"], "form");
    assert_eq!(
        s["step"]["form"]["order"],
        json!(["name", "country", "language", "tag"])
    );
    let step = core.step(&flow, json!({"name": "", "country": ""})).await;
    assert_eq!(step["kind"], "form");
    assert!(
        step["text"].as_str().unwrap().starts_with("Give a name"),
        "{step}"
    );
    let step = core.step(&flow, json!({"name": "cafe", "country": "ie"})).await;
    assert_eq!(step["kind"], "progress", "{step}");
    let up = core
        .wait("setup.updated", |p| p["flow_id"] == flow.as_str())
        .await;
    let found = &up["step"];
    assert_eq!(found["kind"], "choice", "{up}");
    assert_eq!(found["title"], "3 stations found");
    let ids: Vec<&str> = found["choices"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["id"].as_str())
        .collect();
    assert_eq!(ids, [CAFE, CAFE_LOW, GONE, "search"]);
    assert_eq!(found["choices"][0]["title"], "Radio Café");
    assert_eq!(
        found["choices"][0]["text"],
        "Ireland · english · MP3, 256 kbit/s · community, culture, news"
    );
    let asked = fake.requests("/json/stations/search");
    assert_eq!(asked.len(), 1);
    assert_eq!(
        asked[0].path,
        "/json/stations/search?name=cafe&countrycode=IE&hidebroken=true&order=clickcount&reverse=true&limit=30"
    );
    assert_eq!(
        asked[0].header("user-agent"),
        Some(homesm_online::user_agent().as_str())
    );
    assert!(
        asked[0].header("host").unwrap().starts_with("localhost:"),
        "the name is kept"
    );

    // Chosen: the radio appears, with the station as its part.
    let step = core.step(&flow, json!({"choice": CAFE})).await;
    assert_eq!(
        (step["kind"].as_str(), step["title"].as_str()),
        (Some("done"), Some("Radio Café added")),
        "{step}"
    );
    let added = core
        .wait("inventory.changed", |p| p["added"][0]["device"] == "radio")
        .await;
    let dev = &added["added"][0];
    assert_eq!(
        (dev["kind"].as_str(), dev["maker"].as_str()),
        (Some("radio"), Some("radio-browser.info"))
    );
    assert_eq!(dev["suggested_name"], "Radio");
    assert_eq!(
        dev["parts"],
        json!([{"part": cafe, "label": "Radio Café",
            "capabilities": [{"capability": "radio_station", "values": ["codec", "bitrate"]}]}])
    );
    assert_eq!(
        core.reading("radio", cafe, "url").await["data"],
        "http://radio.example:8000/high"
    );
    assert_eq!(core.reading("radio", cafe, "codec").await["data"], "MP3");
    assert_eq!(core.reading("radio", cafe, "bitrate").await["data"], 256_000.0);

    // A search that finds nothing asks again; another finds the same and
    // more: the one kept is marked, and two more are kept.
    for (uuid, title) in [
        (CAFE, "Radio Café is kept already"),
        (CAFE_LOW, "Radio Café added"),
        (GONE, "Radio Cafe added"),
    ] {
        let s = core.ok("setup.start", json!({"flow": "radio"})).await;
        let flow = s["flow_id"].as_str().unwrap().to_owned();
        if uuid == CAFE {
            core.step(&flow, json!({"name": "nothing like it"})).await;
            let up = core
                .wait("setup.updated", |p| p["flow_id"] == flow.as_str())
                .await;
            assert_eq!(up["step"]["kind"], "form", "{up}");
            assert!(
                up["step"]["text"]
                    .as_str()
                    .unwrap()
                    .starts_with("No working station")
            );
            assert_eq!(
                up["step"]["form"]["properties"]["name"]["default"],
                "nothing like it"
            );
        }
        core.step(&flow, json!({"name": "cafe"})).await;
        let up = core
            .wait("setup.updated", |p| p["flow_id"] == flow.as_str())
            .await;
        if uuid == CAFE {
            assert!(
                up["step"]["choices"][0]["text"]
                    .as_str()
                    .unwrap()
                    .ends_with("· kept already"),
                "{up}"
            );
        }
        let step = core.step(&flow, json!({"choice": uuid})).await;
        assert_eq!(step["title"], title, "{step}");
    }
    let up = core
        .wait("inventory.changed", |p| {
            p["updated"][0]["parts"].as_array().is_some_and(|a| a.len() == 3)
        })
        .await;
    assert_eq!(up["updated"][0]["parts"][2]["part"], gone);

    // Tuned in: the directory gives the address now, which is reported with
    // the command's cause, and counts the listen.
    let cause = json!({"by": "rule", "id": "radio_in_the_morning", "parent": "op_run_1"});
    let before = now_ms();
    let r = core
        .ok(
            "command",
            json!({"op": "op_t1", "device": "radio", "part": cafe, "capability": "radio_station",
                   "command": "tune", "deadline_ms": 10000, "cause": cause}),
        )
        .await;
    assert_eq!(r["accepted"], true, "{r}");
    let url = core.reading_after("radio", cafe, "url", before - 1).await;
    assert_eq!((url["data"].as_str(), &url["cause"]), (Some(MOVED), &cause));
    let op = core.wait("operation.updated", |p| p["op"] == "op_t1").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert!(op["evidence"].as_str().unwrap().contains("has changed"), "{op}");
    let tuned = fake.requests("/json/url/");
    assert_eq!(tuned.len(), 1);
    assert_eq!(tuned[0].path, format!("/json/url/{CAFE}"));
    assert_eq!(
        tuned[0].header("user-agent"),
        Some(homesm_online::user_agent().as_str())
    );
    // A station the directory no longer lists keeps its address.
    core.ok(
        "command",
        json!({"op": "op_t2", "device": "radio", "part": gone, "capability": "radio_station",
               "command": "tune", "deadline_ms": 10000, "cause": {"by": "person", "id": "u_amy"}}),
    )
    .await;
    let op = core.wait("operation.updated", |p| p["op"] == "op_t2").await;
    assert_eq!(op["state"], "failed", "{op}");
    assert!(
        op["error"]
            .as_str()
            .unwrap()
            .contains("no longer lists this station"),
        "{op}"
    );
    // Refused at once.
    for (part, cap, cmd, args, want) in [
        (
            "s_000000000000000000000000",
            "radio_station",
            "tune",
            json!({}),
            1001,
        ),
        (cafe, "media_playback", "play", json!({}), 1002),
        (cafe, "radio_station", "tune", json!({"url": "http://x"}), 1003),
    ] {
        let e = core
            .call(
                "command",
                json!({"op": "op_x", "device": "radio", "part": part, "capability": cap, "command": cmd,
                       "args": args, "deadline_ms": 5000, "cause": {"by": "person", "id": "u_amy"}}),
            )
            .await
            .unwrap_err();
        assert_eq!(e.code, want, "{part} {cmd}: {e}");
    }

    // What is kept: the stations as the directory gave them, no name of the home's.
    let file = std::fs::read_to_string(dir.join("data").join("stations.json")).unwrap();
    let kept: Value = serde_json::from_str(&file).unwrap();
    assert_eq!(kept["format"], 1);
    assert_eq!(
        kept["stations"][0],
        json!({"uuid": CAFE, "name": "Radio Café", "url": MOVED, "codec": "MP3", "bitrate": 256, "country": "IE"})
    );
    assert!(!file.contains("\"Radio\""), "{file}");
    let h = core.ok("health", json!({})).await;
    assert_eq!(
        (h["state"].as_str(), h["detail"].as_str()),
        (Some("ok"), Some("3 radio stations.")),
        "{h}"
    );

    // Removing one.
    let s = core.ok("setup.start", json!({"flow": "radio_remove"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    let ids: Vec<&str> = s["step"]["choices"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["id"].as_str())
        .collect();
    assert_eq!(ids, [cafe, low, gone]);
    let step = core.step(&flow, json!({"choice": gone})).await;
    assert_eq!(step["title"], "Radio Cafe removed", "{step}");
    core.wait("inventory.changed", |p| {
        p["updated"][0]["parts"].as_array().is_some_and(|a| a.len() == 2)
    })
    .await;

    // After a restart: the radio is back without its name, with the address
    // last given, and the directory is not asked.
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    drop(core);
    let asked = fake.requests("").len();
    let (endpoint, module) = start(&dir, &fake);
    let (mut core, inv, values) = begin(&endpoint).await;
    let dev = &inv["devices"][0];
    assert_eq!(dev["device"], "radio");
    assert!(dev.get("suggested_name").is_none());
    assert_eq!(dev["parts"].as_array().map(Vec::len), Some(2));
    assert!(
        values["readings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["part"] == cafe && r["value"] == "url" && r["data"] == MOVED)
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(fake.requests("").len(), asked, "nothing asked at start");

    // The radio removed as a device: its stations go with it.
    core.ok("device.remove", json!({"device": "radio"})).await;
    let gone = core
        .wait("inventory.changed", |p| p.get("removed").is_some())
        .await;
    assert_eq!(gone["removed"][0], "radio");
    let e = core
        .call("device.remove", json!({"device": "radio"}))
        .await
        .unwrap_err();
    assert_eq!(e.code, 1001);
    let s = core.ok("setup.start", json!({"flow": "radio_remove"})).await;
    assert_eq!(s["step"]["kind"], "error");
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn a_core_adds_prices_a_calendar_and_a_web_value() {
    let fake = Fake::start().await;
    let dir = temp();
    let (endpoint, module) = start(&dir, &fake);
    let (mut core, _, _) = begin(&endpoint).await;

    // Electricity prices: a zone Energy-Charts does not license is not offered.
    let s = core.ok("setup.start", json!({"flow": "prices"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    let form = &s["step"]["form"];
    assert_eq!(
        form["order"],
        json!([
            "name",
            "zone",
            "currency",
            "conversion",
            "rate",
            "surcharge",
            "vat"
        ])
    );
    let currencies = form["properties"]["currency"]["enum"].as_array().unwrap();
    assert_eq!(currencies.len(), 30, "the euro and the ECB's 29");
    assert_eq!(form["properties"]["currency"]["default"], "Euro (EUR)");
    assert!(currencies.iter().any(|c| c == "Danish krone (DKK)"));
    assert_eq!(
        form["properties"]["conversion"]["default"],
        "Automatic (European Central Bank)"
    );
    let zones = form["properties"]["zone"]["enum"].as_array().unwrap();
    assert_eq!(zones.len(), 15);
    assert!(zones.iter().any(|z| z == "Belgium (BE)"));
    assert!(!zones.iter().any(|z| z.as_str().unwrap().contains("(ES)")));
    let step = core
        .step(
            &flow,
            json!({"name": "Electricity price", "zone": "Spain (ES)", "surcharge": 0.12, "vat": 22}),
        )
        .await;
    assert_eq!(step["kind"], "form", "{step}");
    let step = core
        .step(
            &flow,
            json!({"name": "Electricity price", "zone": "Belgium (BE)", "surcharge": 0.12, "vat": 22}),
        )
        .await;
    assert_eq!(step["kind"], "progress", "{step}");
    let up = core
        .wait("setup.updated", |p| p["flow_id"] == flow.as_str())
        .await;
    assert_eq!(up["step"]["kind"], "done", "{up}");
    assert!(up["step"]["text"].as_str().unwrap().contains("0.2867 €"), "{up}");
    let added = core
        .wait("inventory.changed", |p| {
            p["added"][0]["device"]
                .as_str()
                .is_some_and(|d| d.starts_with("prices_"))
        })
        .await;
    let dev = &added["added"][0];
    let prices = dev["device"].as_str().unwrap().to_owned();
    assert_eq!(
        (dev["kind"].as_str(), dev["maker"].as_str()),
        (Some("power_grid"), Some("Energy-Charts"))
    );
    assert!(dev["description"].as_str().unwrap().contains("CC BY 4.0"));
    assert_eq!(dev["parts"].as_array().map(Vec::len), Some(37));
    assert_eq!(dev["parts"][36]["part"], "hour_36");
    assert_eq!(
        dev["parts"][0]["capabilities"],
        json!([{"capability": "electricity_price", "values": ["starts", "currency"]},
               {"capability": "grid_mix", "values": ["renewable"]}])
    );
    assert_eq!(
        dev["parts"][1]["capabilities"],
        json!([{"capability": "electricity_price", "values": ["starts", "currency"]}])
    );
    assert!(
        dev["description"].as_str().unwrap().contains("0.12 €/kWh"),
        "{dev}"
    );
    assert!(
        dev["description"]
            .as_str()
            .unwrap()
            .contains("and the renewable share of Belgium's load now"),
        "{dev}"
    );
    // The price now, as a rule reads it: the current quarter hour's, (its
    // 100, 110, 120 or 130 EUR/MWh + 0.12) × 1.22, starting at the quarter.
    let answered = fake.answered("/v2/price");
    let (r, starts) = core.price_now(&prices).await;
    assert_eq!(
        (r["data"].as_f64(), r["quality"].as_str()),
        (
            Some(costs(quarter_price(starts, answered), 1.0, 0.12, 22.0)),
            Some("fresh")
        )
    );
    assert_eq!(starts.rem_euclid(15 * MINUTE), 0);
    assert!(starts <= now_ms() && now_ms() - starts < 16 * MINUTE, "{starts}");
    // The hours ahead stay hourly: 10 EUR/MWh more an hour, each the mean
    // of its quarters; tomorrow not yet.
    let (_, starts) = core.now_with(&prices, "starts").await;
    let hour = starts.div_euclid(HOUR) * HOUR;
    assert_eq!(
        core.reading(&prices, "hour_1", "starts").await["data"],
        format_rfc3339(hour + HOUR).as_str()
    );
    core.reading_is(
        &prices,
        "hour_2",
        "price",
        json!(costs(hour_mean(hour + 2 * HOUR, answered), 1.0, 0.12, 22.0)),
    )
    .await;
    let r = core.reading(&prices, "hour_30", "price").await;
    assert_eq!(r["quality"], "unknown", "{r}");
    assert_eq!(core.reading(&prices, "now", "currency").await["data"], "EUR");
    // Energy-Charts' renewable share of Belgium's load, of now's quarter.
    core.number(&prices, "now", "renewable").await;
    let (share, starts) = core.now_with(&prices, "renewable").await;
    let shared = fake.answered("/v2/signal");
    assert_eq!(
        (
            share["data"].as_f64(),
            share["quality"].as_str(),
            share["capability"].as_str()
        ),
        (Some(share_at(starts, shared)), Some("fresh"), Some("grid_mix"))
    );
    assert_eq!(
        fake.requests("/v2/signal")
            .iter()
            .map(|r| r.path.clone())
            .collect::<Vec<_>>(),
        ["/v2/signal?country=be"]
    );
    assert!(
        fake.requests("/stats/eurofxref/").is_empty(),
        "euros need no rate"
    );
    let asked = fake.requests("/v2/price");
    assert_eq!(asked.len(), 1, "the zone refused in the form was not asked");
    let from = now_ms().div_euclid(HOUR) * HOUR / 1000;
    assert_eq!(
        asked[0].path,
        format!("/v2/price?bzn=BE&start={from}&end={}", from + 48 * 3600)
    );
    assert_eq!(
        asked[0].header("user-agent"),
        Some(homesm_online::user_agent().as_str())
    );

    // Calendars are linked in calsync now: this module adds none.
    let s = core.ok("setup.start", json!({"flow": "calendar"})).await;
    assert!(
        s["step"]["text"].as_str().unwrap().contains("Link a calendar"),
        "{s}"
    );

    // A web value with a secret header, read now by `fetch`.
    let s = core.ok("setup.start", json!({"flow": "web_value"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    assert_eq!(s["step"]["form"]["properties"]["header"]["format"], "password");
    let url = format!("{}{WEB_PATH}", fake.url);
    let step = core
        .step(
            &flow,
            json!({"name": "Oil", "url": url, "pointer": "data.price", "every": 5, "header": ""}),
        )
        .await;
    assert_eq!(step["kind"], "form", "{step}");
    let step = core
        .step(
            &flow,
            json!({"name": "Oil", "url": url, "pointer": "/data/0/price", "every": 5, "header": format!("Authorization: {WEB_HEADER_VALUE}")}),
        )
        .await;
    assert_eq!(step["kind"], "progress", "{step}");
    let up = core
        .wait("setup.updated", |p| p["flow_id"] == flow.as_str())
        .await;
    assert_eq!(up["step"]["text"], "The address gave 21.5.", "{up}");
    let added = core
        .wait("inventory.changed", |p| {
            p["added"][0]["device"]
                .as_str()
                .is_some_and(|d| d.starts_with("web_"))
        })
        .await;
    let dev = &added["added"][0];
    let web = dev["device"].as_str().unwrap().to_owned();
    assert_eq!(dev["kind"], "web_value");
    assert!(!dev.to_string().contains("SECRET"), "{dev}");
    assert_eq!(core.reading(&web, "main", "text").await["data"], "21.5");
    assert_eq!(core.reading(&web, "main", "number").await["data"], 21.5);
    let cause = json!({"by": "person", "id": "u_amy"});
    let before = now_ms();
    let r = core
        .ok(
            "command",
            json!({"op": "op_f1", "device": web, "part": "main", "capability": "web_value", "command": "fetch",
                   "deadline_ms": 10000, "cause": cause}),
        )
        .await;
    assert_eq!(r["accepted"], true, "{r}");
    let n = core.reading_after(&web, "main", "number", before - 1).await;
    assert_eq!((n["data"].as_f64(), &n["cause"]), (Some(22.5), &cause));
    let op = core.wait("operation.updated", |p| p["op"] == "op_f1").await;
    assert_eq!(
        (op["state"].as_str(), op["evidence"].as_str()),
        (Some("confirmed"), Some("127.0.0.1 answered"))
    );
    let asked = fake.requests("/api/");
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[1].path, WEB_PATH);
    assert_eq!(asked[1].header("authorization"), Some(WEB_HEADER_VALUE));
    for (cap, cmd, args, want) in [
        ("web_value", "fetch", json!({"now": true}), 1003),
        ("web_value", "refresh", json!({}), 1002),
        ("calendar", "fetch", json!({}), 1002),
    ] {
        let e = core
            .call(
                "command",
                json!({"op": "op_x", "device": web, "part": "main", "capability": cap, "command": cmd,
                       "args": args, "deadline_ms": 5000, "cause": cause}),
            )
            .await
            .unwrap_err();
        assert_eq!(e.code, want, "{cap}.{cmd}: {e}");
    }
    // Kept: the secrets in services.json only; never in the health.
    let file = std::fs::read_to_string(dir.join("data").join("services.json")).unwrap();
    assert!(file.contains("SECRET2"), "{file}");
    assert!(
        !file.contains("Family") && !file.contains("Oil"),
        "names are the core's: {file}"
    );
    let h = core.ok("health", json!({})).await;
    assert_eq!(
        (h["state"].as_str(), h["detail"].as_str()),
        (Some("ok"), Some("2 services, up to date.")),
        "{h}"
    );

    // After a restart: back from the cache, and nothing asked before it is due.
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    drop(core);
    let asked = fake.requests("").len();
    let (endpoint, module) = start(&dir, &fake);
    let (mut core, inv, values) = begin(&endpoint).await;
    assert_eq!(inv["devices"].as_array().map(Vec::len), Some(2));
    let readings = values["readings"].as_array().unwrap();
    let got = |d: &str, v: &str| {
        readings
            .iter()
            .find(|r| r["device"] == d && r["part"] == "main" && r["value"] == v)
            .map(|r| r["data"].clone())
    };
    assert_eq!(got(&web, "number"), Some(json!(22.5)));
    let now_of = |v: &str| {
        readings
            .iter()
            .find(|r| r["device"] == prices.as_str() && r["part"] == "now" && r["value"] == v)
            .map(|r| r["data"].clone())
            .unwrap_or_default()
    };
    let starts = now_of("starts").as_str().and_then(parse_rfc3339).unwrap();
    assert_eq!(
        now_of("price").as_f64(),
        Some(costs(quarter_price(starts, answered), 1.0, 0.12, 22.0))
    );
    assert_eq!(now_of("renewable").as_f64(), Some(share_at(starts, shared)));
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(fake.requests("").len(), asked, "nothing asked at start");
    core.ok("device.remove", json!({"device": web})).await;
    core.wait("inventory.changed", |p| p["removed"][0] == web.as_str())
        .await;
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// Fetches an address on this machine as a program does: the status line,
/// the headers (names in lower case) and the body.
async fn fetch(address: &str, extra: &str) -> (String, String, Vec<u8>) {
    let rest = address.strip_prefix("http://").unwrap();
    let (host, path) = rest.split_once('/').unwrap();
    let mut s = tokio::net::TcpStream::connect(host).await.unwrap();
    s.write_all(format!("GET /{path} HTTP/1.1\r\nHost: {host}\r\n{extra}\r\n").as_bytes())
        .await
        .unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    let end = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8_lossy(&out[..end]).to_ascii_lowercase();
    let (status, headers) = head.split_once("\r\n").unwrap();
    (status.to_owned(), headers.to_owned(), out[end + 4..].to_vec())
}

#[tokio::test(flavor = "current_thread")]
async fn a_core_adds_a_voice_from_elevenlabs_that_speaks() {
    let fake = Fake::start().await;
    let dir = temp();
    let (endpoint, module) = start(&dir, &fake);
    let (mut core, _, _) = begin(&endpoint).await;

    // A key that is no key, then a wrong one: refused, the form again
    // without the key.
    let s = core.ok("setup.start", json!({"flow": "voice"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    assert_eq!(s["step"]["form"]["order"], json!(["name", "key"]));
    assert_eq!(s["step"]["form"]["properties"]["key"]["format"], "password");
    let step = core
        .step(&flow, json!({"name": "House voice", "key": "two words"}))
        .await;
    assert_eq!(step["kind"], "form", "{step}");
    let step = core
        .step(&flow, json!({"name": "House voice", "key": "sk_wrong"}))
        .await;
    assert_eq!(step["kind"], "progress", "{step}");
    let up = core
        .wait("setup.updated", |p| p["flow_id"] == flow.as_str())
        .await;
    assert_eq!(up["step"]["kind"], "error", "{up}");
    assert_eq!(up["step"]["title"], "The key was refused");
    assert!(
        up["step"]["text"].as_str().unwrap().contains("Invalid API key"),
        "{up}"
    );
    let step = core.step(&flow, json!({})).await;
    assert_eq!(step["kind"], "form", "{step}");
    assert!(
        !step.to_string().contains("sk_wrong"),
        "a key is never given back: {step}"
    );

    // The right key: the account's voices to choose from, one request.
    let step = core
        .step(&flow, json!({"name": "House voice", "key": VOICE_KEY}))
        .await;
    assert_eq!(step["kind"], "progress", "{step}");
    let up = core
        .wait("setup.updated", |p| p["flow_id"] == flow.as_str())
        .await;
    let choices = up["step"]["choices"].as_array().unwrap();
    let names: Vec<&str> = choices.iter().map(|c| c["title"].as_str().unwrap()).collect();
    assert_eq!(names, ["Rachel", "Adam", "Grandma Mila"], "{up}");
    assert_eq!(choices[0]["id"], RACHEL);
    assert_eq!(choices[0]["text"], "premade · female · young · american");
    let asked = fake.requests("/v2/voices");
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[1].path, "/v2/voices?page_size=100");
    assert_eq!(asked[1].header("xi-api-key"), Some(VOICE_KEY));
    assert!(asked[1].header("user-agent").unwrap().starts_with("homesm/"));
    let step = core.step(&flow, json!({"choice": ADAM})).await;
    assert_eq!(step["kind"], "done", "{step}");
    assert!(step["text"].as_str().unwrap().contains("Adam's voice"), "{step}");
    let added = core
        .wait("inventory.changed", |p| {
            p["added"][0]["device"]
                .as_str()
                .is_some_and(|d| d.starts_with("voice_"))
        })
        .await;
    let dev = &added["added"][0];
    let voice = dev["device"].as_str().unwrap().to_owned();
    assert_eq!(
        (dev["kind"].as_str(), dev["maker"].as_str(), dev["model"].as_str()),
        (Some("voice"), Some("ElevenLabs"), Some("Text to speech"))
    );
    assert_eq!(dev["suggested_name"], "House voice");
    assert_eq!(
        dev["parts"][0]["capabilities"][0],
        json!({"capability": "speech", "limits": {"voice": {"options": ["Rachel", "Adam", "Grandma Mila"]}}})
    );
    assert!(!dev.to_string().contains(VOICE_KEY), "{dev}");
    assert_eq!(core.reading(&voice, "main", "voice").await["data"], "Adam");

    // Speaking: a clip of the text in the voice asked for, kept and served here.
    let cause = json!({"by": "rule", "id": "say_at_the_door"});
    let speak = |op: &str, args: Value| {
        json!({"op": op, "device": voice, "part": "main", "capability": "speech", "command": "speak",
               "args": args, "deadline_ms": 30000, "cause": cause})
    };
    let r = core
        .ok(
            "command",
            speak(
                "op_s1",
                json!({"text": "Someone is at the door.", "voice": "Rachel"}),
            ),
        )
        .await;
    assert_eq!(r["accepted"], true, "{r}");
    let op = core.wait("operation.updated", |p| p["op"] == "op_s1").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(
        op["evidence"],
        "ElevenLabs spoke 23 characters in Rachel's voice: a clip of 0.6 s, kept for 15 minutes."
    );
    let clip = op["result"]["clip"].as_str().unwrap().to_owned();
    assert!(
        clip.starts_with("http://127.0.0.1:") && clip.ends_with(".mp3"),
        "{clip}"
    );
    assert_eq!(op["result"]["duration"], 0.6);
    let tts = fake.requests("/v1/text-to-speech/");
    assert_eq!(tts.len(), 1);
    assert_eq!(tts[0].method, "POST");
    assert_eq!(
        tts[0].path,
        format!("/v1/text-to-speech/{RACHEL}?output_format=mp3_44100_64")
    );
    assert_eq!(tts[0].header("xi-api-key"), Some(VOICE_KEY));
    assert_eq!(tts[0].header("accept"), Some("audio/mpeg"));
    assert_eq!(tts[0].header("content-type"), Some("application/json"));
    let body: Value = serde_json::from_slice(&tts[0].body).unwrap();
    assert_eq!(
        body,
        json!({"text": "Someone is at the door.", "model_id": "eleven_multilingual_v2"})
    );
    let (status, headers, body) = fetch(&clip, "").await;
    assert!(status.starts_with("http/1.1 200"), "{status}");
    assert!(headers.contains("content-type: audio/mpeg"), "{headers}");
    assert_eq!(body.len(), 23 * 200);
    let (status, headers, body) = fetch(&clip, "Range: bytes=0-3\r\n").await;
    assert!(status.starts_with("http/1.1 206"), "{status}");
    assert!(headers.contains("content-range: bytes 0-3/4600"), "{headers}");
    assert_eq!(body, [0xFF, 0xFB, 0x50, 0xC4]);

    // The same text in the same voice: the same clip, without a request.
    core.ok(
        "command",
        speak(
            "op_s2",
            json!({"text": " Someone is at the door. ", "voice": "Rachel"}),
        ),
    )
    .await;
    let op = core.wait("operation.updated", |p| p["op"] == "op_s2").await;
    assert_eq!(
        (op["state"].as_str(), op["result"]["clip"].as_str()),
        (Some("confirmed"), Some(clip.as_str()))
    );
    assert!(
        op["evidence"]
            .as_str()
            .unwrap()
            .contains("without asking ElevenLabs"),
        "{op}"
    );
    assert_eq!(fake.requests("/v1/text-to-speech/").len(), 1);
    // In its own voice, the device's.
    core.ok("command", speak("op_s3", json!({"text": "Good night."})))
        .await;
    let op = core.wait("operation.updated", |p| p["op"] == "op_s3").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert!(fake.requests("/v1/text-to-speech/")[1].path.contains(ADAM));

    // ElevenLabs refuses: the reason, in words.
    core.ok("command", speak("op_s4", json!({"text": "No credits left now."})))
        .await;
    let op = core.wait("operation.updated", |p| p["op"] == "op_s4").await;
    assert_eq!(
        (op["state"].as_str(), op["error"].as_str()),
        (
            Some("failed"),
            Some("the ElevenLabs account has no credits left (HTTP 402): You have no credits left.")
        )
    );
    // Refused at once.
    let long = "a".repeat(1001);
    for (part, cap, cmd, args, want) in [
        (
            "main",
            "speech",
            "speak",
            json!({"text": "Hi", "voice": "Bob"}),
            1003,
        ),
        ("main", "speech", "speak", json!({"text": long}), 1003),
        ("main", "speech", "speak", json!({"text": "  "}), 1003),
        (
            "main",
            "speech",
            "speak",
            json!({"text": "Hi", "loud": true}),
            1003,
        ),
        ("main", "speech", "shout", json!({}), 1002),
        ("main", "web_value", "fetch", json!({}), 1002),
        ("other", "speech", "speak", json!({"text": "Hi"}), 1001),
    ] {
        let e = core
            .call(
                "command",
                json!({"op": "op_x", "device": voice, "part": part, "capability": cap, "command": cmd,
                       "args": args, "deadline_ms": 5000, "cause": cause}),
            )
            .await
            .unwrap_err();
        assert_eq!(e.code, want, "{part} {cap}.{cmd}: {e}");
    }

    // Kept: the key in services.json only, the voices in the cache, no name.
    let file = std::fs::read_to_string(dir.join("data").join("services.json")).unwrap();
    assert!(file.contains(VOICE_KEY) && file.contains(ADAM), "{file}");
    assert!(!file.contains("House voice"), "names are the core's: {file}");
    let cache = std::fs::read_to_string(dir.join("data").join("cache.json")).unwrap();
    assert!(
        cache.contains("Grandma Mila") && !cache.contains(VOICE_KEY),
        "{cache}"
    );
    let h = core.ok("health", json!({})).await;
    assert_eq!(h["state"], "ok", "{h}");
    assert!(!h.to_string().contains(VOICE_KEY));

    // After a restart: the voice back with its voices, nothing asked.
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    drop(core);
    let asked = fake.requests("").len();
    let (endpoint, module) = start(&dir, &fake);
    let (mut core, inv, values) = begin(&endpoint).await;
    let d = inv["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["device"] == voice.as_str())
        .unwrap()
        .clone();
    assert_eq!(
        d["parts"][0]["capabilities"][0]["limits"]["voice"]["options"]
            .as_array()
            .map(Vec::len),
        Some(3)
    );
    assert!(d.get("suggested_name").is_none(), "{d}");
    assert!(
        values["readings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["device"] == voice.as_str() && r["value"] == "voice" && r["data"] == "Adam")
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(fake.requests("").len(), asked, "nothing asked at start");
    core.ok("device.remove", json!({"device": voice})).await;
    core.wait("inventory.changed", |p| p["removed"][0] == voice.as_str())
        .await;
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// By hand only (`cargo test -p homesm-online -- --ignored`): one search of
/// radio-browser.info, through the module, over HTTPS with this machine's
/// root certificates and a server chosen from all.api.radio-browser.info.
/// It counts no listen.
#[tokio::test(flavor = "current_thread")]
#[ignore]
async fn the_real_directory_answers() {
    let dir = temp();
    let (endpoint, module) = start_with(&dir, Vec::new());
    let (mut core, _, _) = begin(&endpoint).await;
    let s = core.ok("setup.start", json!({"flow": "radio"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    core.step(&flow, json!({"name": "cafe", "country": "IE"})).await;
    let up = core
        .wait("setup.updated", |p| p["flow_id"] == flow.as_str())
        .await;
    for c in up["step"]["choices"].as_array().into_iter().flatten() {
        println!("{} | {} | {}", c["id"], c["title"], c["text"]);
    }
    assert_eq!(up["step"]["kind"], "choice", "{up}");
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// By hand only (`cargo test -p homesm-online -- --ignored`): one real
/// request to MET Norway and one to Forecast.Solar, over HTTPS with this
/// machine's root certificates and gzip, for London.
#[tokio::test(flavor = "current_thread")]
#[ignore]
async fn the_real_services_answer() {
    let dir = temp();
    let (endpoint, module) = start_with(&dir, Vec::new());
    let (mut core, _, _) = begin(&endpoint).await;
    let s = core.ok("setup.start", json!({"flow": "weather"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    core.step(
        &flow,
        json!({"name": "Weather", "location": "51.5169, -0.1342", "time_zone": "Europe/London"}),
    )
    .await;
    let added = core.wait("inventory.changed", |p| p.get("added").is_some()).await;
    let weather = added["added"][0]["device"].as_str().unwrap().to_owned();
    let s = core.ok("setup.start", json!({"flow": "solar"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    core.step(
        &flow,
        json!({"name": "Roof", "location": "51.5169, -0.1342", "tilt": 35, "direction": 180, "power": 5}),
    )
    .await;
    let added = core
        .wait("inventory.changed", |p| {
            p["added"][0]["device"]
                .as_str()
                .is_some_and(|d| d.starts_with("solar_"))
        })
        .await;
    let solar = added["added"][0]["device"].as_str().unwrap().to_owned();
    for (d, p, v) in [
        (&weather, "now", "temperature"),
        (&weather, "now", "condition"),
        (&weather, "tomorrow", "temperature_max"),
        (&weather, "day_6", "precipitation"),
        (&solar, "today", "energy"),
        (&solar, "tomorrow", "peak_at"),
    ] {
        let r = core.reading(d, p, v).await;
        println!("{p} {v}: {} ({})", r["data"], r["quality"]);
        assert!(!r["data"].is_null(), "{p} {v}: {r}");
    }
    let h = core.ok("health", json!({})).await;
    println!("health: {h}");
    assert_eq!(h["state"], "ok", "{h}");
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// By hand only (`cargo test -p homesm-online -- --ignored`): one real
/// request to Energy-Charts for Belgium's prices, over HTTPS with this
/// machine's root certificates.
#[tokio::test(flavor = "current_thread")]
#[ignore]
async fn the_real_prices_answer() {
    let dir = temp();
    let (endpoint, module) = start_with(&dir, Vec::new());
    let (mut core, _, _) = begin(&endpoint).await;
    let s = core.ok("setup.start", json!({"flow": "prices"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    core.step(
        &flow,
        json!({"name": "Prices", "zone": "Belgium (BE)", "surcharge": 0.0, "vat": 0}),
    )
    .await;
    let up = core
        .wait("setup.updated", |p| p["flow_id"] == flow.as_str())
        .await;
    println!("{}", up["step"]["text"]);
    assert_eq!(up["step"]["kind"], "done", "{up}");
    let added = core.wait("inventory.changed", |p| p.get("added").is_some()).await;
    let prices = added["added"][0]["device"].as_str().unwrap().to_owned();
    for part in ["now", "hour_1", "hour_12", "hour_24", "hour_36"] {
        let r = core.reading(&prices, part, "price").await;
        let s = core.reading(&prices, part, "starts").await;
        println!("{part}: {} at {} ({})", r["data"], s["data"], r["quality"]);
    }
    // Belgium's renewable share of its load comes after the hour: now's
    // is an earlier hour's (stale) or not known.
    tokio::time::sleep(Duration::from_secs(3)).await;
    let _ = tokio::time::timeout(Duration::from_secs(1), core.read()).await;
    let r = core.reading(&prices, "now", "renewable").await;
    println!("renewable now: {} ({})", r["data"], r["quality"]);
    let h = core.ok("health", json!({})).await;
    println!("health: {h}");
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// Adds a price service with this form's input; answers its device as the
/// module announced it and the set-up's last text.
async fn add_prices(core: &mut Core, input: Value) -> (Value, String) {
    let s = core.ok("setup.start", json!({"flow": "prices"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    let step = core.step(&flow, input).await;
    assert_eq!(step["kind"], "progress", "{step}");
    let up = core
        .wait("setup.updated", |p| p["flow_id"] == flow.as_str())
        .await;
    assert_eq!(up["step"]["kind"], "done", "{up}");
    let dev = core
        .wait("inventory.changed", |p| {
            p["added"][0]["device"]
                .as_str()
                .is_some_and(|d| d.starts_with("prices_"))
        })
        .await;
    (
        dev["added"][0].clone(),
        up["step"]["text"].as_str().unwrap_or_default().to_owned(),
    )
}

/// An Electricity Maps key without the power breakdown: the intensity goes
/// on, the shares are not known (never 0), the breakdown is not asked
/// again for six hours, and the health says why.
#[tokio::test(flavor = "current_thread")]
async fn a_key_without_the_power_breakdown_keeps_the_intensity() {
    let fake = Fake::start().await;
    let dir = temp();
    let (endpoint, module) = start(&dir, &fake);
    let (mut core, _, _) = begin(&endpoint).await;
    let s = core.ok("setup.start", json!({"flow": "carbon"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    core.step(
        &flow,
        json!({"name": "Grid", "key": INTENSITY_ONLY_KEY, "location": "51.5169, -0.1342"}),
    )
    .await;
    let up = core
        .wait("setup.updated", |p| p["flow_id"] == flow.as_str())
        .await;
    assert_eq!(up["step"]["kind"], "done", "{up}");
    let added = core.wait("inventory.changed", |p| p.get("added").is_some()).await;
    let grid = added["added"][0]["device"].as_str().unwrap().to_owned();
    fake.wait_for("/v3/power-breakdown/", 1).await;
    let asked_at = now_ms();
    let mut detail = String::new();
    for _ in 0..50 {
        let h = core.ok("health", json!({})).await;
        detail = h["detail"].as_str().unwrap_or_default().to_owned();
        if detail.contains("power breakdown") {
            assert_eq!(h["state"], "degraded", "{h}");
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        detail.contains(&format!(
            "The carbon intensity ({grid}): The key does not include the power breakdown (HTTP 403); asked again with the first intensity after"
        )),
        "{detail}"
    );
    // Six hours on, by the clock of the health's line (HH:MM UTC).
    let six = (0..=1)
        .map(|m| format_rfc3339(asked_at + 6 * HOUR - m * MINUTE)[11..16].to_owned())
        .any(|hm| detail.contains(&format!("first intensity after {hm} UTC")));
    assert!(six, "{detail}");
    let r = core.reading(&grid, "main", "intensity").await;
    assert_eq!(
        (r["data"].as_f64(), r["quality"].as_str()),
        (Some(254.0), Some("fresh"))
    );
    for share in ["fossil_free", "renewable"] {
        let r = core.reading(&grid, "main", share).await;
        assert_eq!(
            (r["data"].clone(), r["quality"].as_str()),
            (Value::Null, Some("unknown")),
            "{share}: {r}"
        );
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        fake.requests("/v3/power-breakdown/").len(),
        1,
        "not again for six hours"
    );
    let inv = core.ok("inventory.snapshot", json!({})).await;
    assert_eq!(inv["devices"][0]["availability"], "online", "{inv}");
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// A key Electricity Maps refuses outright (revoked, mistyped): the health
/// has the one line about the key, and the power breakdown is not asked,
/// since it is asked only after an intensity that came.
#[tokio::test(flavor = "current_thread")]
async fn a_refused_key_says_so_once_and_asks_no_breakdown() {
    let fake = Fake::start().await;
    let dir = temp();
    std::fs::create_dir_all(dir.join("data")).unwrap();
    std::fs::write(
        dir.join("data").join("services.json"),
        r#"{"format": 1, "services": [{"id": "carbon_r4t8wz", "service": "carbon", "zone": "BE", "key": "revoked-key-0123"}]}"#,
    )
    .unwrap();
    let (endpoint, module) = start(&dir, &fake);
    let (mut core, _, _) = begin(&endpoint).await;
    fake.wait_for("/v3/carbon-intensity/", 1).await;
    let mut detail = String::new();
    for _ in 0..50 {
        let h = core.ok("health", json!({})).await;
        detail = h["detail"].as_str().unwrap_or_default().to_owned();
        if detail.contains("refused the key") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        detail
            .starts_with("The carbon intensity (carbon_r4t8wz): Electricity Maps refused the key (HTTP 401)"),
        "{detail}"
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    let h = core.ok("health", json!({})).await;
    let detail = h["detail"].as_str().unwrap_or_default();
    assert_eq!(detail.matches("carbon_r4t8wz").count(), 1, "{detail}");
    assert!(!detail.contains("power breakdown"), "{detail}");
    assert!(fake.requests("/v3/power-breakdown/").is_empty());
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// Energy-Charts' renewable share failing (Austria's here) leaves the
/// prices as they are: their values, their quality and their requests; the
/// share is not known and the health says why.
#[tokio::test(flavor = "current_thread")]
async fn a_failed_renewable_share_leaves_the_prices_alone() {
    let fake = Fake::start().await;
    let dir = temp();
    let (endpoint, module) = start(&dir, &fake);
    let (mut core, _, _) = begin(&endpoint).await;
    let (dev, _) = add_prices(
        &mut core,
        json!({"name": "Strom", "zone": "Austria (AT)", "surcharge": 0.12, "vat": 20}),
    )
    .await;
    let id = dev["device"].as_str().unwrap().to_owned();
    fake.wait_for("/v2/signal?country=at", 1).await;
    let mut detail = String::new();
    for _ in 0..50 {
        let h = core.ok("health", json!({})).await;
        detail = h["detail"].as_str().unwrap_or_default().to_owned();
        if detail.contains("renewable share") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        detail.contains(&format!(
            "The electricity prices ({id}): The renewable share: Energy-Charts answered HTTP 500; tried again at"
        )),
        "{detail}"
    );
    let (price, starts) = core.price_now(&id).await;
    let answered = fake.answered("/v2/price");
    assert_eq!(
        (price["data"].as_f64(), price["quality"].as_str()),
        (
            Some(costs(quarter_price(starts, answered), 1.0, 0.12, 20.0)),
            Some("fresh")
        )
    );
    let share = core.reading(&id, "now", "renewable").await;
    assert_eq!(
        (share["data"].clone(), share["quality"].as_str()),
        (Value::Null, Some("unknown")),
        "{share}"
    );
    let inv = core.ok("inventory.snapshot", json!({})).await;
    assert_eq!(inv["devices"][0]["availability"], "online", "{inv}");
    assert_eq!(
        fake.requests("/v2/price").len(),
        1,
        "the prices are not asked again"
    );
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// A bill in Danish kroner: the market's euros at the European Central
/// Bank's rate of the day, read when the service is added and kept over a
/// restart, the rate and its day beside each price; at a typed rate, with
/// no day; a surcharge in kroner may be above 2.
#[tokio::test(flavor = "current_thread")]
async fn prices_in_kroner_at_the_central_banks_rate_or_a_typed_one() {
    let fake = Fake::start().await;
    let dir = temp();
    let rest: Vec<String> = ["--prices-url", "--ecb-url", "--met-url"]
        .iter()
        .flat_map(|o| [(*o).to_owned(), fake.url.clone()])
        .collect();
    let (endpoint, module) = start_with(&dir, rest.clone());
    let (mut core, _, _) = begin(&endpoint).await;

    // A typed rate needs the rate.
    let s = core.ok("setup.start", json!({"flow": "prices"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    let step = core
        .step(
            &flow,
            json!({"name": "Strom fest", "zone": "Denmark, west (DK1)", "currency": "DKK",
                   "conversion": "A rate I type", "surcharge": 0.15, "vat": 25}),
        )
        .await;
    assert_eq!(step["kind"], "form", "{step}");
    assert!(
        step["text"].as_str().unwrap().contains("1 euro is in DKK"),
        "{step}"
    );

    let (ecb_dev, _) = add_prices(
        &mut core,
        json!({"name": "Strom", "zone": "Denmark, west (DK1)", "currency": "Danish krone (DKK)",
               "conversion": "Automatic (European Central Bank)", "surcharge": 2.5, "vat": 25}),
    )
    .await;
    let ecb = ecb_dev["device"].as_str().unwrap().to_owned();
    assert!(
        ecb_dev["description"]
            .as_str()
            .unwrap()
            .contains("2.5 DKK/kWh and 25 % VAT, in DKK at the European Central Bank's daily rate"),
        "{ecb_dev}"
    );
    assert_eq!(
        ecb_dev["parts"][0]["capabilities"][0]["values"],
        json!(["starts", "currency", "exchange_rate", "exchange_rate_day"])
    );
    // The quarter hour's price now: at the day's 7.4737, once the rates are
    // read.
    fake.wait_for("/stats/eurofxref/", 1).await;
    let mut price = Value::Null;
    let mut want = 0.0;
    let answered = fake.answered("/v2/price");
    for _ in 0..50 {
        let (p, starts) = core.price_now(&ecb).await;
        price = p;
        want = costs(quarter_price(starts, answered), 7.4737, 2.5, 25.0);
        if price["data"].as_f64() == Some(want) {
            break;
        }
        let _ = tokio::time::timeout(Duration::from_millis(200), core.read()).await;
    }
    assert_eq!(price["data"].as_f64(), Some(want), "{price}");
    // The rate and its day come with the rates' answer: waited for.
    core.reading_is(&ecb, "now", "currency", json!("DKK")).await;
    core.reading_is(&ecb, "now", "exchange_rate", json!(7.4737)).await;
    core.reading_is(&ecb, "now", "exchange_rate_day", json!(market_day()))
        .await;

    // At a typed rate: no day, and the rates are not read for it.
    let (typed_dev, text) = add_prices(
        &mut core,
        json!({"name": "Strom fest", "zone": "Denmark, west (DK1)", "currency": "DKK",
               "conversion": "A rate I type", "rate": 7.45, "surcharge": 0.15, "vat": 25}),
    )
    .await;
    let typed = typed_dev["device"].as_str().unwrap().to_owned();
    assert!(text.contains("at 7.45 DKK per euro"), "{text}");
    assert_eq!(
        typed_dev["parts"][0]["capabilities"][0]["values"],
        json!(["starts", "currency", "exchange_rate"])
    );
    let answered_typed = fake.requests("/v2/price").last().map(|r| r.at).unwrap();
    let (_, starts) = core.now_with(&typed, "starts").await;
    let hour = starts.div_euclid(HOUR) * HOUR;
    core.reading_is(
        &typed,
        "hour_2",
        "price",
        json!(costs(
            hour_mean(hour + 2 * HOUR, answered_typed),
            7.45,
            0.15,
            25.0
        )),
    )
    .await;
    core.reading_is(&typed, "now", "exchange_rate", json!(7.45)).await;
    assert_eq!(fake.requests("/stats/eurofxref/").len(), 1);
    let h = core.ok("health", json!({})).await;
    assert_eq!(h["state"], "ok", "{h}");

    // After a restart the rates are back from the cache, and read again.
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    drop(core);
    let cache = std::fs::read_to_string(dir.join("data").join("cache.json")).unwrap();
    assert!(cache.contains("\"DKK\":7.4737"), "{cache}");
    let (endpoint, module) = start_with(&dir, rest);
    let (mut core, _, values) = begin(&endpoint).await;
    let now_of = |v: &str| {
        values["readings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["device"] == ecb.as_str() && r["part"] == "now" && r["value"] == v)
            .map(|r| r["data"].clone())
            .unwrap_or_default()
    };
    let starts = now_of("starts").as_str().and_then(parse_rfc3339).unwrap();
    assert_eq!(
        now_of("price").as_f64(),
        Some(costs(quarter_price(starts, answered), 7.4737, 2.5, 25.0)),
        "{values}"
    );
    fake.wait_for("/stats/eurofxref/", 2).await;
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// With no rate read yet and none typed, a bill in kroner has no prices,
/// and the health says why.
#[tokio::test(flavor = "current_thread")]
async fn without_a_rate_there_is_no_price_and_the_health_says_why() {
    let fake = Fake::start().await;
    let dir = temp();
    let rest = vec![
        "--prices-url".to_owned(),
        fake.url.clone(),
        "--ecb-url".to_owned(),
        format!("{}/not-here", fake.url),
    ];
    let (endpoint, module) = start_with(&dir, rest);
    let (mut core, _, _) = begin(&endpoint).await;
    let (dev, text) = add_prices(
        &mut core,
        json!({"name": "Strom", "zone": "Denmark, west (DK1)", "currency": "Danish krone (DKK)",
               "conversion": "Automatic (European Central Bank)", "surcharge": 0.15, "vat": 25}),
    )
    .await;
    assert!(
        text.contains("follow once the European Central Bank's rate is read"),
        "{text}"
    );
    let id = dev["device"].as_str().unwrap().to_owned();
    fake.wait_for("/not-here/stats/eurofxref/", 1).await;
    let mut detail = String::new();
    for _ in 0..50 {
        let h = core.ok("health", json!({})).await;
        detail = h["detail"].as_str().unwrap_or_default().to_owned();
        if detail.contains("HTTP 404") {
            assert_eq!(h["state"], "degraded", "{h}");
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(detail.contains("No exchange rate for DKK yet"), "{detail}");
    assert!(detail.contains("HTTP 404"), "{detail}");
    let r = core.reading(&id, "now", "price").await;
    assert_eq!(
        (r["data"].clone(), r["quality"].as_str()),
        (Value::Null, Some("unknown")),
        "{r}"
    );
    assert_eq!(core.reading(&id, "now", "currency").await["data"], "DKK");
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}
