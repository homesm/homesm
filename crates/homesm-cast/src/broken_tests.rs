//! Broken input never ends the module: what Cast devices send, damaged
//! (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use homesm_modkit::mdns;
use serde_json::{Value, json};

use crate::proto::{CastMessage, Reader};
use crate::{found, model, status};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

#[test]
fn frames() {
    let m = CastMessage::json(
        "receiver-0",
        "urn:x-cast:com.google.cast.receiver",
        &json!({"type": "GET_STATUS", "requestId": 1}),
    );
    let two = [m.frame(), m.frame()].concat();
    broken::bytes("Cast frame", &[m.frame(), two], 30_000, |b| {
        let mut r = Reader::default();
        let (first, rest) = b.split_at(b.len() / 2);
        for part in [first, rest, first, rest] {
            r.buffer().extend_from_slice(part);
            while let Some(m) = r.take() {
                m.payload();
            }
        }
    });
}

#[test]
fn states() {
    let seeds = [
        r#"{"type":"RECEIVER_STATUS","requestId":1,"status":{"applications":[{"appId":"CC32E753","displayName":"Spotify €","sessionId":"8ce1",
            "transportId":"web-7","statusText":"Spotify","namespaces":[{"name":"urn:x-cast:com.google.cast.media"}]}],
            "volume":{"level":0.2,"muted":true,"controlType":"attenuation","stepInterval":0.05}}}"#,
        r#"{"type":"MEDIA_STATUS","requestId":0,"status":[{"mediaSessionId":3,"playerState":"PLAYING","supportedMediaCommands":207,
            "currentTime":3.5,"volume":{"level":1,"muted":false},"media":{"contentId":"spotify:track:1","duration":200.5,"metadata":{
            "metadataType":3,"title":"Paper Boats","artist":"The Small Rooms","albumName":"Harbour","images":[{"url":"https://i.example.org/a.jpg"}]}}}]}"#,
    ];
    let (mut before, mut playing) = (None, None);
    broken::json("Cast status", &seeds, 20_000, |t| {
        let v: Value = serde_json::from_str(t).unwrap();
        if let Some(r) = status::receiver(&v, before.as_ref()) {
            before = Some(r);
        }
        if let Some(m) = status::media(&v, playing.as_ref()) {
            playing = m;
        }
    });
}

/// Unasked and in clear text: anybody at home can announce a device.
#[test]
fn announcements() {
    const SERVICE: &str = "_googlecast._tcp.local";
    let seed = mdns::build::answer(
        SERVICE,
        "Chromecast-8d4d1e1b6b7a4f1d8b7d1a0bcd123456",
        8009,
        &[
            "id=8D4D1E1B-6B7A4F1D8B7D1A0BCD123456",
            "md=Google Home €",
            "fn=Living Room €",
            "ca=4101",
        ],
        [192, 168, 1, 40],
    );
    let from = "192.168.1.40".parse().unwrap();
    let mut seen = 0;
    broken::bytes("Cast announcement", &[seed], 20_000, |b| {
        let Some((_, list)) = mdns::parse(b, &[SERVICE]).and_then(|a| found::pick(from, &a)) else {
            return;
        };
        for f in list {
            seen += 1;
            model::known(&f.model);
            f.device_id();
        }
    });
    assert!(seen > 1000);
    status::content_type("http://x/€.mp3?a=b");
}
