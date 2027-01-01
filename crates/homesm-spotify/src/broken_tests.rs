//! Broken input never ends the module: Spotify's answers, damaged
//! (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use homesm_modkit::https::Response;

use crate::api;

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

#[test]
fn answers() {
    let seeds = [
        r#"{"id":"u1","display_name":"Amy €","product":"premium"}"#,
        r#"{"is_playing":true,"progress_ms":1000,"shuffle_state":false,"device":{"id":"d1","name":"Kitchen","type":"Speaker","volume_percent":40,"supports_volume":true},"context":{"uri":"spotify:playlist:1"},"item":{"name":"Song","duration_ms":180000,"artists":[{"name":"A"},{"name":"B"}],"album":{"name":"C","images":[{"url":"https://i.scdn.co/1","width":640},{"url":"https://i.scdn.co/2","width":64}]}}}"#,
        r#"{"devices":[{"id":"d1","name":"Kitchen","type":"Speaker","is_active":true,"is_restricted":false,"volume_percent":40}]}"#,
        r#"{"items":[{"name":"Morning","uri":"spotify:playlist:1"},{"name":"Morning","uri":"spotify:playlist:2"}]}"#,
        r#"{"error":{"status":404,"message":"Player command failed: No active device found","reason":"NO_ACTIVE_DEVICE"}}"#,
    ];
    broken::json("Spotify's answer", &seeds, 12_000, |t| {
        let body = t.as_bytes();
        api::read_me(body);
        api::read_devices(body);
        api::read_playlists(body);
        for status in [200, 403, 404, 429, 500] {
            let r = Response {
                status,
                headers: vec![("retry-after", t.chars().take(20).collect())],
                body: body.to_vec(),
            };
            api::read_player(&r);
            api::refusal(&r, 1_795_000_000_000);
        }
    });
}
