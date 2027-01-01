//! Spotify's Web API as the module uses it: the requests, and what their
//! answers say. Everything here is plain functions, tested on its own.

use homesm_modkit::https::{Method, Request, Response, encode_component};
use homesm_oauth::oauth::Tokens;
use serde_json::{Value, json};

/// The largest answer read.
pub const BODY_LIMIT: usize = 512 * 1024;
/// Playlists listed as a part's options, at most (Spotify's page).
pub const MAX_PLAYLISTS: usize = 50;
/// Connect devices listed, at most.
pub const MAX_DEVICES: usize = 20;
/// The longest option: a playlist's or a device's name.
pub const MAX_NAME: usize = 60;

/// What HomeSM asks the person to allow.
pub const SCOPES: &[&str] = &[
    "user-read-playback-state",
    "user-modify-playback-state",
    "user-read-currently-playing",
    "playlist-read-private",
    "playlist-read-collaborative",
];

/// What plays now, as `GET /v1/me/player` says it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Player {
    /// Nothing plays on any device of the account (204).
    pub idle: bool,
    pub playing: bool,
    pub device: Option<Connect>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub art: Option<String>,
    /// What it plays from: a playlist's, an album's or a show's URI.
    pub context: Option<String>,
    pub shuffle: bool,
    pub progress_ms: i64,
    pub duration_ms: i64,
}

/// A Spotify Connect device of the account.
#[derive(Debug, Clone, PartialEq)]
pub struct Connect {
    pub id: String,
    pub name: String,
    pub active: bool,
    pub volume: Option<f64>,
    pub supports_volume: bool,
}

/// One of the account's playlists.
#[derive(Debug, Clone, PartialEq)]
pub struct Playlist {
    pub name: String,
    pub uri: String,
}

/// The account, as `GET /v1/me` says it.
#[derive(Debug, Clone, PartialEq)]
pub struct Me {
    pub user: String,
    pub name: Option<String>,
    pub premium: bool,
}

/// What a command does to Spotify's player.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Play,
    Pause,
    Next,
    Previous,
    Volume(u8),
    Transfer(String),
    PlayContext(String),
    Shuffle(bool),
}

fn cut(s: &str) -> String {
    let s = s.trim();
    if s.chars().count() <= MAX_NAME {
        return s.to_owned();
    }
    let mut t: String = s.chars().take(MAX_NAME - 1).collect();
    t.push('…');
    t
}

fn get(base: &str, path: &str, access: &Tokens) -> Request {
    Request::get(format!("{base}{path}"), BODY_LIMIT).header("Authorization", access.bearer())
}

pub fn me_request(base: &str, access: &Tokens) -> Request {
    get(base, "/v1/me", access)
}

pub fn player_request(base: &str, access: &Tokens) -> Request {
    get(base, "/v1/me/player?additional_types=episode", access)
}

pub fn devices_request(base: &str, access: &Tokens) -> Request {
    get(base, "/v1/me/player/devices", access)
}

pub fn playlists_request(base: &str, access: &Tokens) -> Request {
    get(base, &format!("/v1/me/playlists?limit={MAX_PLAYLISTS}"), access)
}

/// The request an action is, on `device` when one is given.
pub fn action_request(base: &str, access: &Tokens, action: &Action, device: Option<&str>) -> Request {
    let on = |path: &str, first: char| match device {
        Some(d) => format!("{base}{path}{first}device_id={}", encode_component(d)),
        None => format!("{base}{path}"),
    };
    let empty =
        |m: Method, url: String| Request::new(m, url, BODY_LIMIT).body("application/json", Vec::new());
    let req = match action {
        Action::Play => empty(Method::PUT, on("/v1/me/player/play", '?')),
        Action::Pause => empty(Method::PUT, on("/v1/me/player/pause", '?')),
        Action::Next => empty(Method::POST, on("/v1/me/player/next", '?')),
        Action::Previous => empty(Method::POST, on("/v1/me/player/previous", '?')),
        Action::Volume(v) => empty(
            Method::PUT,
            on(&format!("/v1/me/player/volume?volume_percent={v}"), '&'),
        ),
        Action::Shuffle(s) => empty(Method::PUT, on(&format!("/v1/me/player/shuffle?state={s}"), '&')),
        Action::Transfer(id) => {
            Request::put(format!("{base}/v1/me/player"), BODY_LIMIT).json(&json!({"device_ids": [id]}))
        }
        Action::PlayContext(uri) => {
            Request::put(on("/v1/me/player/play", '?'), BODY_LIMIT).json(&json!({"context_uri": uri}))
        }
    };
    req.header("Authorization", access.bearer())
}

pub fn read_me(body: &[u8]) -> Option<Me> {
    let v: Value = serde_json::from_slice(body).ok()?;
    Some(Me {
        user: v["id"].as_str()?.to_owned(),
        name: v["display_name"].as_str().map(cut).filter(|n| !n.is_empty()),
        premium: v["product"] == "premium",
    })
}

fn connect(d: &Value) -> Option<Connect> {
    Some(Connect {
        id: d["id"].as_str()?.to_owned(),
        name: cut(d["name"].as_str().unwrap_or("Spotify device")),
        active: d["is_active"] == true,
        volume: d["volume_percent"].as_f64(),
        supports_volume: d["supports_volume"] != false,
    })
}

/// The player: 204 is nothing playing anywhere.
pub fn read_player(r: &Response) -> Option<Player> {
    if r.status == 204 || r.body.is_empty() {
        return Some(Player {
            idle: true,
            ..Player::default()
        });
    }
    let v: Value = serde_json::from_slice(&r.body).ok()?;
    let item = &v["item"];
    let artist = item["artists"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x["name"].as_str())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .filter(|s| !s.is_empty())
        // An episode's show stands for its artist.
        .or_else(|| item["show"]["name"].as_str().map(str::to_owned));
    let album = item["album"]["name"]
        .as_str()
        .or_else(|| item["show"]["name"].as_str());
    let images = item["album"]["images"]
        .as_array()
        .or_else(|| item["images"].as_array());
    // The largest picture.
    let art = images
        .into_iter()
        .flatten()
        .max_by_key(|i| i["width"].as_u64().unwrap_or(0))
        .and_then(|i| i["url"].as_str())
        .filter(|u| u.starts_with("https://"))
        .map(str::to_owned);
    Some(Player {
        idle: false,
        playing: v["is_playing"] == true,
        device: connect(&v["device"]),
        title: item["name"].as_str().map(str::to_owned),
        artist,
        album: album.map(str::to_owned),
        art,
        context: v["context"]["uri"].as_str().map(str::to_owned),
        shuffle: v["shuffle_state"] == true,
        progress_ms: v["progress_ms"].as_i64().unwrap_or(0),
        duration_ms: item["duration_ms"].as_i64().unwrap_or(0),
    })
}

pub fn read_devices(body: &[u8]) -> Option<Vec<Connect>> {
    let v: Value = serde_json::from_slice(body).ok()?;
    Some(
        v["devices"]
            .as_array()?
            .iter()
            .filter(|d| d["is_restricted"] != true)
            .filter_map(connect)
            .take(MAX_DEVICES)
            .collect(),
    )
}

/// The playlists, each name once: a second of the same name is numbered.
pub fn read_playlists(body: &[u8]) -> Option<Vec<Playlist>> {
    let v: Value = serde_json::from_slice(body).ok()?;
    let mut out: Vec<Playlist> = Vec::new();
    for p in v["items"].as_array()?.iter().take(MAX_PLAYLISTS) {
        let (Some(name), Some(uri)) = (p["name"].as_str(), p["uri"].as_str()) else {
            continue;
        };
        let base = cut(name);
        let mut name = base.clone();
        let mut n = 2;
        while out.iter().any(|o| o.name == name) {
            name = format!("{base} ({n})");
            n += 1;
        }
        out.push(Playlist {
            name,
            uri: uri.to_owned(),
        });
    }
    Some(out)
}

/// Why Spotify did not do it, in plain words, from its answer.
#[derive(Debug, Clone, PartialEq)]
pub enum Refusal {
    /// The access token: renew it and ask once more.
    Token,
    /// Playback is controlled only on a Premium account.
    Premium,
    /// Nothing is active to play on.
    NoDevice,
    /// Too many requests: wait this long.
    Rate(i64),
    Other(String),
}

pub fn refusal(r: &Response, now: i64) -> Refusal {
    let v: Value = serde_json::from_slice(&r.body).unwrap_or(Value::Null);
    let reason = v["error"]["reason"].as_str().unwrap_or_default();
    let message = v["error"]["message"].as_str().unwrap_or_default();
    match (r.status, reason) {
        (401, _) => Refusal::Token,
        (403, "PREMIUM_REQUIRED") => Refusal::Premium,
        (404, "NO_ACTIVE_DEVICE") => Refusal::NoDevice,
        (404, _) if message.to_ascii_lowercase().contains("no active device") => Refusal::NoDevice,
        (429, _) => Refusal::Rate(r.retry_after_ms(now).unwrap_or(30_000).clamp(1000, 3_600_000)),
        (s, _) => Refusal::Other(if message.is_empty() {
            format!("Spotify answered HTTP {s}")
        } else {
            format!(
                "Spotify answered HTTP {s}: {}",
                message.chars().take(200).collect::<String>()
            )
        }),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use homesm_oauth::Secret;

    fn access() -> Tokens {
        Tokens {
            access: Secret::new("BQ-SECRET"),
            refresh: None,
            expires_at: 0,
            scope: None,
        }
    }

    fn resp(status: u16, body: &str) -> Response {
        Response {
            status,
            headers: Vec::new(),
            body: body.as_bytes().to_vec(),
        }
    }

    #[test]
    fn actions_are_the_web_apis_requests() {
        let a = access();
        let r = action_request("https://api.spotify.com", &a, &Action::Play, None);
        assert_eq!(
            (r.method.as_str(), r.url.as_str()),
            ("PUT", "https://api.spotify.com/v1/me/player/play")
        );
        assert_eq!(
            r.headers,
            vec![("Authorization".to_owned(), "Bearer BQ-SECRET".to_owned())]
        );
        assert!(!format!("{r:?}").contains("SECRET"));
        let r = action_request("https://x", &a, &Action::Volume(35), Some("dev 1"));
        assert_eq!(
            r.url,
            "https://x/v1/me/player/volume?volume_percent=35&device_id=dev%201"
        );
        let r = action_request("https://x", &a, &Action::Next, None);
        assert_eq!(
            (r.method.as_str(), r.url.as_str()),
            ("POST", "https://x/v1/me/player/next")
        );
        let r = action_request("https://x", &a, &Action::Transfer("d2".into()), None);
        assert_eq!(
            (r.method.as_str(), r.url.as_str()),
            ("PUT", "https://x/v1/me/player")
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&r.body.unwrap().1).unwrap(),
            json!({"device_ids": ["d2"]})
        );
        let r = action_request(
            "https://x",
            &a,
            &Action::PlayContext("spotify:playlist:p1".into()),
            Some("d2"),
        );
        assert_eq!(r.url, "https://x/v1/me/player/play?device_id=d2");
        assert_eq!(
            serde_json::from_slice::<Value>(&r.body.unwrap().1).unwrap(),
            json!({"context_uri": "spotify:playlist:p1"})
        );
        let r = action_request("https://x", &a, &Action::Shuffle(true), None);
        assert_eq!(r.url, "https://x/v1/me/player/shuffle?state=true");
    }

    #[test]
    fn the_player_is_read() {
        let body = r#"{"device":{"id":"d1","is_active":true,"name":"Kitchen","type":"Speaker","volume_percent":40,"supports_volume":true},
          "shuffle_state":true,"repeat_state":"off","progress_ms":60000,"is_playing":true,"currently_playing_type":"track",
          "context":{"uri":"spotify:playlist:p1","type":"playlist"},
          "item":{"name":"Song","duration_ms":200000,"artists":[{"name":"A"},{"name":"B"}],
            "album":{"name":"Album","images":[{"url":"https://i.scdn.co/image/s","width":64},{"url":"https://i.scdn.co/image/l","width":640}]}}}"#;
        let p = read_player(&resp(200, body)).unwrap();
        assert!(p.playing && p.shuffle && !p.idle);
        assert_eq!(p.title.as_deref(), Some("Song"));
        assert_eq!(p.artist.as_deref(), Some("A, B"));
        assert_eq!(p.art.as_deref(), Some("https://i.scdn.co/image/l"));
        assert_eq!(p.context.as_deref(), Some("spotify:playlist:p1"));
        assert_eq!(p.device.unwrap().volume, Some(40.0));
        assert_eq!((p.progress_ms, p.duration_ms), (60_000, 200_000));
        let episode = r#"{"is_playing":false,"item":{"name":"Ep 4","show":{"name":"The Show"},"images":[{"url":"https://i/x","width":300}]}}"#;
        let p = read_player(&resp(200, episode)).unwrap();
        assert_eq!(
            (p.artist.as_deref(), p.album.as_deref()),
            (Some("The Show"), Some("The Show"))
        );
        assert!(read_player(&resp(204, "")).unwrap().idle);
        assert!(read_player(&resp(200, "<html>")).is_none());
    }

    #[test]
    fn devices_playlists_and_the_account_are_read() {
        let d = read_devices(
            br#"{"devices":[{"id":"d1","name":"Kitchen","is_active":false,"volume_percent":20,"supports_volume":true},
              {"id":"d2","name":"Car","is_restricted":true},{"id":"d3","name":"TV","supports_volume":false}]}"#,
        )
        .unwrap();
        assert_eq!(
            d.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            ["Kitchen", "TV"]
        );
        assert!(!d[1].supports_volume);
        let p = read_playlists(br#"{"items":[{"name":"Mix","uri":"spotify:playlist:a"},{"name":"Mix","uri":"spotify:playlist:b"},{"name":"Calm"}]}"#)
            .unwrap();
        assert_eq!(
            p.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(),
            ["Mix", "Mix (2)"]
        );
        let me = read_me(br#"{"id":"anna1990","display_name":"Anna","product":"premium"}"#).unwrap();
        assert_eq!(
            (me.user.as_str(), me.name.as_deref(), me.premium),
            ("anna1990", Some("Anna"), true)
        );
        assert!(!read_me(br#"{"id":"x","product":"free"}"#).unwrap().premium);
    }

    #[test]
    fn refusals_are_told_apart() {
        assert_eq!(refusal(&resp(401, "{}"), 0), Refusal::Token);
        let premium = r#"{"error":{"status":403,"message":"Player command failed: Premium required","reason":"PREMIUM_REQUIRED"}}"#;
        assert_eq!(refusal(&resp(403, premium), 0), Refusal::Premium);
        let none = r#"{"error":{"status":404,"message":"Player command failed: No active device found","reason":"NO_ACTIVE_DEVICE"}}"#;
        assert_eq!(refusal(&resp(404, none), 0), Refusal::NoDevice);
        assert_eq!(refusal(&resp(429, "{}"), 0), Refusal::Rate(30_000));
        assert!(
            matches!(refusal(&resp(502, "{}"), 0), Refusal::Other(s) if s == "Spotify answered HTTP 502")
        );
    }
}
