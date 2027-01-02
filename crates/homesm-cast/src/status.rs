//! What a device's status messages say: the receiver's (`RECEIVER_STATUS`:
//! the app that runs, the volume) and the media app's (`MEDIA_STATUS`: what
//! plays), read from their JSON, and how a person's address is offered to
//! the Default Media Receiver.

use serde_json::{Value, json};

use crate::proto::NS_MEDIA;

/// The app a Cast device shows when nothing is cast (its backdrop).
pub const BACKDROP: &str = "E8C28D3C";
/// Google's Default Media Receiver, which plays an address it is given.
pub const DEFAULT_RECEIVER: &str = "CC1AD845";
/// The longest title, artist or album kept, in characters.
pub const MAX_TEXT: usize = 256;
/// The longest album art address kept.
pub const MAX_ART: usize = 1024;
/// The longest app id, session or transport id kept.
const MAX_ID: usize = 128;

/// `supportedMediaCommands` bits.
pub const CAN_PAUSE: u64 = 1;
pub const CAN_NEXT: u64 = 64;
pub const CAN_PREVIOUS: u64 = 128;

fn cut(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

fn text(v: &Value, max: usize) -> Option<String> {
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| cut(s, max))
}

/// An app that runs on the device, other than its idle screen.
#[derive(Debug, Clone, PartialEq)]
pub struct App {
    pub app_id: String,
    /// Its name ("YouTube", "Spotify").
    pub name: String,
    pub session: String,
    /// Where its messages go: a virtual connection to it is opened there.
    pub transport: String,
    /// It has a media session (the media namespace).
    pub media: bool,
}

/// The receiver's status.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Receiver {
    /// 0 to 1.
    pub level: Option<f64>,
    pub muted: Option<bool>,
    /// The volume cannot be set (`controlType` `fixed`).
    pub fixed: bool,
    /// The app that runs; none while the idle screen shows.
    pub app: Option<App>,
}

/// Reads a `RECEIVER_STATUS` message. Values it leaves out are taken from
/// `before`.
pub fn receiver(msg: &Value, before: Option<&Receiver>) -> Option<Receiver> {
    let s = msg.get("status")?;
    let vol = &s["volume"];
    let app = s["applications"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| a["isIdleScreen"] != Value::Bool(true))
        .filter(|a| a["appId"].as_str().is_some_and(|id| id != BACKDROP))
        .find_map(|a| {
            Some(App {
                app_id: text(&a["appId"], MAX_ID)?,
                name: text(&a["displayName"], MAX_TEXT).unwrap_or_default(),
                session: text(&a["sessionId"], MAX_ID)?,
                transport: text(&a["transportId"], MAX_ID)?,
                media: a["namespaces"]
                    .as_array()
                    .is_some_and(|ns| ns.iter().any(|n| n["name"] == NS_MEDIA)),
            })
        });
    let level = vol["level"]
        .as_f64()
        .filter(|l| l.is_finite())
        .map(|l| l.clamp(0.0, 1.0))
        .or(before.and_then(|b| b.level));
    Some(Receiver {
        level,
        muted: vol["muted"].as_bool().or(before.and_then(|b| b.muted)),
        fixed: match vol["controlType"].as_str() {
            Some(t) => t == "fixed",
            None => before.is_some_and(|b| b.fixed),
        },
        app,
    })
}

/// A media session's player state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Player {
    Playing,
    Paused,
    Buffering,
    Idle,
}

impl Player {
    /// The catalogue's `state`; buffering gives none: the state it settles
    /// in follows.
    pub fn state(self) -> Option<&'static str> {
        match self {
            Player::Playing => Some("playing"),
            Player::Paused => Some("paused"),
            Player::Idle => Some("stopped"),
            Player::Buffering => None,
        }
    }
}

/// What an app's media session plays.
#[derive(Debug, Clone, PartialEq)]
pub struct Media {
    pub session: i64,
    pub player: Player,
    /// Why it is idle: `FINISHED`, `CANCELLED`, `INTERRUPTED`, `ERROR`.
    pub idle_reason: Option<String>,
    /// `supportedMediaCommands`.
    pub supported: u64,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub art: Option<String>,
}

impl Media {
    pub fn can(&self, bit: u64) -> bool {
        self.supported & bit != 0
    }
}

/// Reads a `MEDIA_STATUS` message: `None` when it is not one, `Some(None)`
/// when no media session is open. A status of the same session that leaves
/// out what plays or the commands keeps them from `before`.
pub fn media(msg: &Value, before: Option<&Media>) -> Option<Option<Media>> {
    let list = msg.get("status")?.as_array()?;
    let Some(s) = list.first() else {
        return Some(None);
    };
    let Some(session) = s["mediaSessionId"].as_i64() else {
        return Some(None);
    };
    let player = match s["playerState"].as_str() {
        Some("PLAYING") => Player::Playing,
        Some("PAUSED") => Player::Paused,
        Some("BUFFERING") => Player::Buffering,
        Some("IDLE") => Player::Idle,
        // A state this module does not know keeps the last one.
        _ => before
            .filter(|b| b.session == session)
            .map_or(Player::Idle, |b| b.player),
    };
    let same = before.filter(|b| b.session == session);
    let media = s
        .get("media")
        .filter(|m| m.is_object())
        .or_else(|| s["extendedStatus"].get("media").filter(|m| m.is_object()));
    let mut m = Media {
        session,
        player,
        idle_reason: text(&s["idleReason"], 32),
        supported: s["supportedMediaCommands"]
            .as_u64()
            .or(same.map(|b| b.supported))
            .unwrap_or(0),
        title: None,
        artist: None,
        album: None,
        art: None,
    };
    match media {
        Some(media) => {
            let md = &media["metadata"];
            m.title = text(&md["title"], MAX_TEXT);
            m.artist = text(&md["artist"], MAX_TEXT)
                .or_else(|| text(&md["albumArtist"], MAX_TEXT))
                .or_else(|| text(&md["subtitle"], MAX_TEXT));
            m.album = text(&md["albumName"], MAX_TEXT).or_else(|| text(&md["seriesTitle"], MAX_TEXT));
            m.art = md["images"]
                .as_array()
                .and_then(|i| i.first())
                .and_then(|i| text(&i["url"], MAX_ART + 1))
                .filter(|u| u.chars().count() <= MAX_ART);
        }
        None => {
            if let Some(b) = same {
                m.title = b.title.clone();
                m.artist = b.artist.clone();
                m.album = b.album.clone();
                m.art = b.art.clone();
            }
        }
    }
    Some(Some(m))
}

/// The content type and stream type a person's address is offered with,
/// guessed from its ending (without the query); a stream with no known
/// ending is taken to be live audio (`audio/mpeg`).
pub fn content_type(url: &str) -> (&'static str, &'static str) {
    let path = url.split(['?', '#']).next().unwrap_or(url).to_ascii_lowercase();
    let file = path.rsplit('/').next().unwrap_or_default();
    let known = [
        (".mp3", "audio/mpeg", "BUFFERED"),
        (".flac", "audio/flac", "BUFFERED"),
        (".aac", "audio/aac", "BUFFERED"),
        (".m4a", "audio/mp4", "BUFFERED"),
        (".ogg", "audio/ogg", "BUFFERED"),
        (".opus", "audio/ogg", "BUFFERED"),
        (".wav", "audio/wav", "BUFFERED"),
        (".mp4", "video/mp4", "BUFFERED"),
        (".webm", "video/webm", "BUFFERED"),
        (".m3u8", "application/x-mpegURL", "LIVE"),
        (".mpd", "application/dash+xml", "LIVE"),
        (".jpg", "image/jpeg", "BUFFERED"),
        (".jpeg", "image/jpeg", "BUFFERED"),
        (".png", "image/png", "BUFFERED"),
    ];
    known
        .iter()
        .find(|(end, _, _)| file.ends_with(end))
        .map_or(("audio/mpeg", "LIVE"), |(_, t, s)| (*t, *s))
}

/// The `LOAD` request that plays `url` (its `requestId` is added when sent).
pub fn load(url: &str) -> Value {
    let (content_type, stream) = content_type(url);
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let name = path
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|n| !n.is_empty() && !n.contains(':'))
        .unwrap_or(path);
    json!({
        "type": "LOAD",
        "media": {
            "contentId": url,
            "contentUrl": url,
            "contentType": content_type,
            "streamType": stream,
            "metadata": { "metadataType": 0, "title": cut(name, 100) }
        },
        "autoplay": true,
        "currentTime": 0
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn the_receiver_while_nothing_is_cast() {
        let m = json!({"type": "RECEIVER_STATUS", "requestId": 1, "status": {
            "applications": [{"appId": "E8C28D3C", "displayName": "Backdrop", "isIdleScreen": true,
                "sessionId": "s0", "transportId": "t0", "namespaces": []}],
            "volume": {"controlType": "attenuation", "level": 0.35, "muted": false, "stepInterval": 0.05},
            "isActiveInput": true, "isStandBy": false}});
        let r = receiver(&m, None).unwrap();
        assert_eq!(r.app, None);
        assert_eq!(r.level, Some(0.35));
        assert_eq!(r.muted, Some(false));
        assert!(!r.fixed);
        // An idle screen marked so, whatever its id; and no apps at all.
        let m = json!({"status": {"applications": [{"appId": "X1", "isIdleScreen": true,
            "sessionId": "s", "transportId": "t"}], "volume": {"level": 1.5, "controlType": "fixed"}}});
        let r = receiver(&m, None).unwrap();
        assert_eq!((r.app, r.level, r.fixed), (None, Some(1.0), true));
        assert!(receiver(&json!({"type": "RECEIVER_STATUS"}), None).is_none());
    }

    #[test]
    fn the_receiver_with_an_app() {
        let m = json!({"status": {"applications": [{"appId": "CC32E753", "displayName": "Spotify",
            "sessionId": "8ce1", "transportId": "web-7", "statusText": "Spotify",
            "namespaces": [{"name": "urn:x-cast:com.google.cast.media"}, {"name": "urn:x-cast:com.spotify.chromecast.secure.v1"}]}],
            "volume": {"level": 0.2, "muted": true}}});
        let before = Receiver {
            fixed: true,
            ..Default::default()
        };
        let r = receiver(&m, Some(&before)).unwrap();
        let a = r.app.unwrap();
        assert_eq!(a.name, "Spotify");
        assert_eq!(a.transport, "web-7");
        assert!(a.media);
        assert!(r.fixed, "a status without the control type keeps it");
        // A status without the volume keeps it.
        let m = json!({"status": {"applications": []}});
        let r2 = receiver(
            &m,
            Some(&Receiver {
                level: Some(0.2),
                muted: Some(true),
                fixed: false,
                app: None,
            }),
        )
        .unwrap();
        assert_eq!((r2.level, r2.muted), (Some(0.2), Some(true)));
    }

    #[test]
    fn a_music_track() {
        let m = json!({"type": "MEDIA_STATUS", "requestId": 0, "status": [{
            "mediaSessionId": 3, "playerState": "PLAYING", "supportedMediaCommands": 207,
            "volume": {"level": 1, "muted": false},
            "media": {"contentId": "spotify:track:1", "streamType": "BUFFERED", "metadata": {
                "metadataType": 3, "title": "Paper Boats", "artist": "The Small Rooms",
                "albumName": "Harbour", "images": [{"url": "https://i.example.org/a.jpg"}]}}}]});
        let s = media(&m, None).unwrap().unwrap();
        assert_eq!(s.player.state(), Some("playing"));
        assert_eq!(s.title.as_deref(), Some("Paper Boats"));
        assert_eq!(s.artist.as_deref(), Some("The Small Rooms"));
        assert_eq!(s.album.as_deref(), Some("Harbour"));
        assert_eq!(s.art.as_deref(), Some("https://i.example.org/a.jpg"));
        assert!(s.can(CAN_PAUSE) && s.can(CAN_NEXT) && s.can(CAN_PREVIOUS));
        // The next status of the session leaves the media out.
        let m = json!({"status": [{"mediaSessionId": 3, "playerState": "PAUSED"}]});
        let p = media(&m, Some(&s)).unwrap().unwrap();
        assert_eq!(p.player, Player::Paused);
        assert_eq!(p.title, s.title);
        assert_eq!(p.supported, 207);
        // Another session does not inherit them.
        let m = json!({"status": [{"mediaSessionId": 4, "playerState": "BUFFERING"}]});
        let n = media(&m, Some(&s)).unwrap().unwrap();
        assert_eq!((n.title, n.supported, n.player.state()), (None, 0, None));
    }

    #[test]
    fn other_kinds_of_media() {
        let tv = json!({"status": [{"mediaSessionId": 1, "playerState": "IDLE", "idleReason": "FINISHED",
            "media": {"metadata": {"metadataType": 2, "seriesTitle": "The Long Coast", "title": "Episode 4"}}}]});
        let s = media(&tv, None).unwrap().unwrap();
        assert_eq!(s.player.state(), Some("stopped"));
        assert_eq!(s.idle_reason.as_deref(), Some("FINISHED"));
        assert_eq!(
            (s.title.as_deref(), s.album.as_deref()),
            (Some("Episode 4"), Some("The Long Coast"))
        );
        let video = json!({"status": [{"mediaSessionId": 2, "playerState": "PLAYING",
            "media": {"metadata": {"metadataType": 0, "title": "A walk", "subtitle": "A channel",
                "images": [{"url": format!("https://x/{}", "a".repeat(2000))}]}}}]});
        let s = media(&video, None).unwrap().unwrap();
        assert_eq!(s.artist.as_deref(), Some("A channel"));
        assert_eq!(s.art, None, "an address too long is left out");
        let long = json!({"status": [{"mediaSessionId": 2, "playerState": "PLAYING",
            "media": {"metadata": {"title": "t".repeat(400)}}}]});
        assert_eq!(
            media(&long, None)
                .unwrap()
                .unwrap()
                .title
                .unwrap()
                .chars()
                .count(),
            MAX_TEXT
        );
        // No session.
        assert_eq!(media(&json!({"status": []}), None), Some(None));
        assert_eq!(media(&json!({"type": "MEDIA_STATUS"}), None), None);
    }

    #[test]
    fn addresses_are_offered_by_their_ending() {
        assert_eq!(content_type("http://x/door.mp3"), ("audio/mpeg", "BUFFERED"));
        assert_eq!(content_type("http://x/a.FLAC?x=1"), ("audio/flac", "BUFFERED"));
        assert_eq!(
            content_type("https://x/live/index.m3u8"),
            ("application/x-mpegURL", "LIVE")
        );
        assert_eq!(
            content_type("http://radio.example.org:8000/stream"),
            ("audio/mpeg", "LIVE")
        );
        let l = load("http://192.168.1.5/sounds/door.mp3?v=2");
        assert_eq!(l["media"]["contentId"], "http://192.168.1.5/sounds/door.mp3?v=2");
        assert_eq!(l["media"]["metadata"]["title"], "door.mp3");
        assert_eq!(l["autoplay"], true);
        assert_eq!(
            load("http://radio.example.org/")["media"]["metadata"]["title"],
            "radio.example.org"
        );
    }
}
