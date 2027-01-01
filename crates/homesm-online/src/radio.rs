//! Radio stations from radio-browser.info, a free directory its community
//! keeps (`docs/modules/online.md`, "Internet radio"): the search, a
//! station's stream address with the listen counted, and the home's
//! stations as the parts of one device.
//!
//! The directory runs on several servers; `all.api.radio-browser.info`
//! names all of them, and every server's certificate covers that name, so
//! the request client looks its addresses up and takes them in a random
//! order (`http::Get::spread`).

use std::fmt::Write as _;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const CAPABILITY: &str = "radio_station";
/// The one device whose parts are the home's stations.
pub const DEVICE: &str = "radio";
/// The stations the home keeps.
pub const MAX_STATIONS: usize = 50;
/// The stations one search lists.
pub const MAX_FOUND: usize = 30;
/// A search's answer: 30 stations are about 32 KiB.
pub const SEARCH_LIMIT: usize = 256 * 1024;
/// A listen's answer: about 200 bytes.
pub const TUNE_LIMIT: usize = 8 * 1024;
/// A station's name, as long as a part's label may be.
pub const MAX_NAME: usize = 60;
/// A stream's address, as long as a player takes one.
pub const MAX_URL: usize = 1024;
const MAX_TAGS: usize = 100;
const MAX_FIELD: usize = 40;
pub const FILE: &str = "stations.json";

/// A station the home keeps, as the directory described it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Station {
    /// The directory's `stationuuid`.
    pub uuid: String,
    /// The station's own name in the directory: the part's label.
    pub name: String,
    /// The stream's address as the directory gave it last.
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    /// In kbit/s, as the directory gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate: Option<u32>,
    /// ISO 3166-1 alpha-2.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
}

impl Station {
    pub fn part(&self) -> String {
        part_id(&self.uuid).unwrap_or_default()
    }
}

/// A station a search found, with what is shown about it.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub station: Station,
    /// One line: country, languages, format, tags.
    pub text: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Stations {
    pub format: u32,
    pub stations: Vec<Station>,
}

/// The part of a station: `s_` and the first 24 hexadecimal digits of its
/// uuid, so the same station is the same part on every machine.
pub fn part_id(uuid: &str) -> Option<String> {
    let hex: String = uuid.chars().filter(|c| *c != '-').collect();
    if hex.len() != 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) || uuid.len() != 36 {
        return None;
    }
    Some(format!("s_{}", hex.to_ascii_lowercase().get(..24)?))
}

/// What a search asks for; each is optional, at least one is given.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Query {
    pub name: String,
    /// Two capital letters.
    pub country: String,
    pub language: String,
    pub tag: String,
}

impl Query {
    /// Reads the search form's answer; an error says what to change.
    pub fn from_input(input: &serde_json::Map<String, Value>) -> Result<Query, String> {
        let text = |k: &str| {
            input
                .get(k)
                .and_then(Value::as_str)
                .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
                .unwrap_or_default()
        };
        let q = Query {
            name: text("name"),
            country: text("country").to_ascii_uppercase(),
            language: text("language").to_lowercase(),
            tag: text("tag").to_lowercase(),
        };
        if q.name.is_empty() && q.country.is_empty() && q.language.is_empty() && q.tag.is_empty() {
            return Err("Give a name, a country, a language or a kind of music to search for.".into());
        }
        if q.name.chars().count() > 100 {
            return Err("A name to search for is at most 100 characters.".into());
        }
        if !q.country.is_empty()
            && (q.country.len() != 2 || !q.country.bytes().all(|b| b.is_ascii_uppercase()))
        {
            return Err("The country is its two-letter code, such as IE, DE or GB.".into());
        }
        if q.language.chars().count() > MAX_FIELD || q.tag.chars().count() > MAX_FIELD {
            return Err(format!(
                "A language or a kind of music is at most {MAX_FIELD} characters."
            ));
        }
        Ok(q)
    }

    /// The search's path: working stations only, the ones listened to most first.
    pub fn path(&self) -> String {
        let mut p = String::from("/json/stations/search?");
        for (k, v) in [
            ("name", &self.name),
            ("countrycode", &self.country),
            ("language", &self.language),
            ("tag", &self.tag),
        ] {
            if !v.is_empty() {
                let _ = write!(p, "{k}={}&", encode(v));
            }
        }
        let _ = write!(
            p,
            "hidebroken=true&order=clickcount&reverse=true&limit={MAX_FOUND}"
        );
        p
    }
}

/// The path that gives a station's stream address and counts a listen.
pub fn tune_path(uuid: &str) -> String {
    format!("/json/url/{}", encode(uuid))
}

/// Percent-encoding of a query value: everything but the unreserved characters.
fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn clip(s: &str, max: usize) -> String {
    let s = s.trim();
    match s.char_indices().nth(max) {
        Some((i, _)) => s[..i].trim_end().to_owned(),
        None => s.to_owned(),
    }
}

pub fn is_stream_address(u: &str) -> bool {
    (u.starts_with("http://") || u.starts_with("https://"))
        && u.len() <= MAX_URL
        && !u.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// One station as the directory sends it; the other fields are passed over.
/// A text the directory leaves out or sends as `null` is empty.
#[derive(Deserialize)]
struct Raw {
    #[serde(default, deserialize_with = "text")]
    stationuuid: String,
    #[serde(default, deserialize_with = "text")]
    name: String,
    #[serde(default, deserialize_with = "text")]
    url: String,
    #[serde(default, deserialize_with = "text")]
    url_resolved: String,
    #[serde(default, deserialize_with = "text")]
    codec: String,
    #[serde(default)]
    bitrate: Option<Value>,
    #[serde(default, deserialize_with = "text")]
    country: String,
    #[serde(default, deserialize_with = "text")]
    countrycode: String,
    #[serde(default, deserialize_with = "text")]
    language: String,
    #[serde(default, deserialize_with = "text")]
    tags: String,
    #[serde(default)]
    hls: Option<Value>,
}

fn text<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_default())
}

fn number(v: &Option<Value>) -> Option<u64> {
    match v {
        Some(Value::Number(n)) => n.as_u64(),
        Some(Value::String(s)) => s.trim().parse().ok(),
        _ => None,
    }
}

/// Reads a search's answer: at most [`MAX_FOUND`] stations with a uuid, a
/// name and an `http` or `https` address, in the directory's order.
pub fn parse_search(body: &[u8]) -> Result<Vec<Found>, String> {
    let raw: Vec<Raw> =
        serde_json::from_slice(body).map_err(|e| format!("the list of stations cannot be read ({e})"))?;
    let mut out = Vec::new();
    for r in raw {
        if out.len() >= MAX_FOUND {
            break;
        }
        let url = if r.url_resolved.trim().is_empty() {
            r.url.trim()
        } else {
            r.url_resolved.trim()
        };
        let name = clip(&r.name, MAX_NAME);
        if part_id(&r.stationuuid).is_none() || name.is_empty() || !is_stream_address(url) {
            continue;
        }
        let codec = clip(&r.codec, 16);
        let codec = (!codec.is_empty() && codec != "UNKNOWN").then_some(codec);
        let bitrate = number(&r.bitrate)
            .filter(|b| *b > 0 && *b < 100_000)
            .map(|b| b as u32);
        let code = r.countrycode.trim().to_ascii_uppercase();
        let country = (code.len() == 2 && code.bytes().all(|b| b.is_ascii_uppercase())).then_some(code);
        let mut words: Vec<String> = Vec::new();
        let place = clip(&r.country, MAX_FIELD);
        if !place.is_empty() {
            words.push(place);
        } else if let Some(c) = &country {
            words.push(c.clone());
        }
        let languages = clip(&r.language.replace(',', ", "), MAX_FIELD);
        if !languages.is_empty() {
            words.push(languages);
        }
        let mut format = match (&codec, bitrate) {
            (Some(c), Some(b)) => format!("{c}, {b} kbit/s"),
            (Some(c), None) => c.clone(),
            (None, Some(b)) => format!("{b} kbit/s"),
            (None, None) => String::new(),
        };
        if number(&r.hls) == Some(1) {
            format.push_str(if format.is_empty() { "HLS" } else { ", HLS" });
        }
        if !format.is_empty() {
            words.push(format);
        }
        let tags = clip(
            &r.tags
                .split(',')
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
                .join(", "),
            MAX_TAGS,
        );
        if !tags.is_empty() {
            words.push(tags);
        }
        out.push(Found {
            station: Station {
                uuid: r.stationuuid.to_ascii_lowercase(),
                name,
                url: url.to_owned(),
                codec,
                bitrate,
                country,
            },
            text: words.join(" · "),
        });
    }
    Ok(out)
}

/// Reads a listen's answer: the stream's address now.
pub fn parse_tune(body: &[u8]) -> Result<String, String> {
    #[derive(Deserialize)]
    struct Answer {
        #[serde(default)]
        ok: Option<Value>,
        #[serde(default)]
        url: String,
        #[serde(default)]
        message: String,
    }
    let a: Answer = serde_json::from_slice(body).map_err(|e| format!("the answer cannot be read ({e})"))?;
    let ok = match &a.ok {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s == "true",
        _ => false,
    };
    if !ok {
        return Err(if a.message.is_empty() {
            "the directory did not give the address".into()
        } else {
            format!("the directory said: {}", clip(&a.message, 120))
        });
    }
    let url = a.url.trim();
    if !is_stream_address(url) {
        return Err("the directory gave no http or https address of at most 1,024 characters".into());
    }
    Ok(url.to_owned())
}

pub fn load(dir: &Path) -> Result<Stations, String> {
    match std::fs::read(dir.join(FILE)) {
        Ok(bytes) => {
            let s: Stations =
                serde_json::from_slice(&bytes).map_err(|e| format!("{FILE} cannot be read: {e}"))?;
            if s.format != 1 {
                return Err(format!(
                    "{FILE} is of format {}, which this version does not know",
                    s.format
                ));
            }
            if s.stations.iter().any(|x| part_id(&x.uuid).is_none()) {
                return Err(format!("{FILE} holds a station without a valid uuid"));
            }
            Ok(s)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Stations {
            format: 1,
            stations: Vec::new(),
        }),
        Err(e) => Err(format!("{FILE} cannot be read: {e}")),
    }
}

pub fn save(dir: &Path, s: &Stations) -> std::io::Result<()> {
    homesm_modkit::files::write_private(
        dir,
        FILE,
        &serde_json::to_vec_pretty(s).map_err(std::io::Error::other)?,
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use serde_json::json;

    #[test]
    fn parts_come_from_uuids() {
        assert_eq!(
            part_id("abcdef01-2345-4678-89ab-cdef01234567").as_deref(),
            Some("s_abcdef012345467889abcdef")
        );
        assert_eq!(
            part_id("ABCDEF01-2345-4678-89AB-CDEF01234567").as_deref(),
            Some("s_abcdef012345467889abcdef")
        );
        assert!(part_id("not-a-uuid").is_none());
        assert!(
            part_id("abcdef012345467889abcdef01234567").is_none(),
            "without dashes it is no uuid"
        );
        assert!(part_id("abcdef01-2345-4678-89ab-cdef0123456g").is_none());
    }

    #[test]
    fn searches() {
        let input = |v: Value| v.as_object().unwrap().clone();
        let q = Query::from_input(&input(json!({"name": "  radio   café ", "country": "ie"}))).unwrap();
        assert_eq!(
            q.path(),
            "/json/stations/search?name=radio%20caf%C3%A9&countrycode=IE&hidebroken=true&order=clickcount&reverse=true&limit=30"
        );
        let q = Query::from_input(&input(json!({"language": "German", "tag": "Jazz & Blues"}))).unwrap();
        assert!(
            q.path().contains("language=german&tag=jazz%20%26%20blues&"),
            "{}",
            q.path()
        );
        assert!(Query::from_input(&input(json!({"name": " "}))).is_err());
        assert!(Query::from_input(&input(json!({"country": "Ireland"}))).is_err());
        assert!(Query::from_input(&input(json!({"tag": "x".repeat(41)}))).is_err());
        assert_eq!(
            tune_path("abcdef01-2345-4678-89ab-cdef01234567"),
            "/json/url/abcdef01-2345-4678-89ab-cdef01234567"
        );
    }

    /// Two stations as radio-browser.info's search answered on 2026-11-07
    /// (fields the module passes over left out), and three it leaves out.
    fn answer() -> Value {
        json!([
            {"changeuuid": "00000000-0000-4000-8000-000000000001", "stationuuid": "abcdef01-2345-4678-89ab-cdef01234567",
             "serveruuid": null, "name": "Radio Café", "url": "http://radio.example:8000/high.m3u",
             "url_resolved": "http://radio.example:8000/high", "homepage": "https://radio.example/",
             "favicon": "https://radio.example/favicon.ico", "tags": "community,culture,news", "country": "Ireland",
             "countrycode": "IE", "iso_3166_2": "", "state": "", "language": "english", "languagecodes": "",
             "votes": 30, "codec": "MP3", "bitrate": 256, "hls": 0, "lastcheckok": 1, "clickcount": 4, "clicktrend": 1,
             "ssl_error": 0, "geo_lat": null, "geo_long": null, "has_extended_info": false},
            {"stationuuid": "00000000-0000-4000-8000-000000000002", "name": "Radio Cafe",
             "url": "https://radio.example:8001/high", "url_resolved": "", "tags": "", "country": "",
             "countrycode": "IE", "language": "", "codec": "", "bitrate": 0, "hls": 1, "lastcheckok": 1},
            {"stationuuid": "bad", "name": "No uuid", "url_resolved": "http://example.org/s"},
            {"stationuuid": "11111111-2222-3333-4444-777777777777", "name": "Nulls", "url": "http://example.org/n",
             "url_resolved": null, "tags": null, "country": null, "codec": null, "bitrate": null},
            {"stationuuid": "11111111-2222-3333-4444-555555555555", "name": "", "url_resolved": "http://example.org/s"},
            {"stationuuid": "11111111-2222-3333-4444-666666666666", "name": "Not a stream", "url_resolved": "rtsp://example.org/s"}
        ])
    }

    #[test]
    fn a_search_is_read() {
        let found = parse_search(&serde_json::to_vec(&answer()).unwrap()).unwrap();
        assert_eq!(found.len(), 3, "texts sent as null are empty");
        assert_eq!(found[2].station.url, "http://example.org/n");
        assert_eq!(found[2].text, "");
        let s = &found[0].station;
        assert_eq!(s.name, "Radio Café");
        assert_eq!(s.url, "http://radio.example:8000/high", "the resolved address");
        assert_eq!(
            (s.codec.as_deref(), s.bitrate, s.country.as_deref()),
            (Some("MP3"), Some(256), Some("IE"))
        );
        assert_eq!(
            found[0].text,
            "Ireland · english · MP3, 256 kbit/s · community, culture, news"
        );
        let s = &found[1].station;
        assert_eq!(
            s.url, "https://radio.example:8001/high",
            "the given address when none is resolved"
        );
        assert_eq!((s.codec.as_deref(), s.bitrate), (None, None));
        assert_eq!(found[1].text, "IE · HLS");
        assert!(parse_search(b"{\"not\": \"a list\"}").is_err());
        let many: Vec<Value> = (0..40)
            .map(|i| json!({"stationuuid": format!("11111111-2222-3333-4444-{i:012}"), "name": "S", "url": "http://e.org/s"}))
            .collect();
        assert_eq!(
            parse_search(&serde_json::to_vec(&many).unwrap()).unwrap().len(),
            MAX_FOUND
        );
        let long = json!([{"stationuuid": "11111111-2222-3333-4444-555555555555", "name": "N".repeat(80),
                           "url": format!("http://e.org/{}", "a".repeat(1100))}]);
        assert!(
            parse_search(&serde_json::to_vec(&long).unwrap())
                .unwrap()
                .is_empty(),
            "an address too long"
        );
        let long = json!([{"stationuuid": "11111111-2222-3333-4444-555555555555", "name": "N".repeat(80), "url": "http://e.org/s"}]);
        assert_eq!(
            parse_search(&serde_json::to_vec(&long).unwrap()).unwrap()[0]
                .station
                .name
                .chars()
                .count(),
            MAX_NAME
        );
    }

    #[test]
    fn a_listen_is_read() {
        // As radio-browser.info answered on 2026-11-07.
        let body = r#"{"ok":true,"message":"retrieved station url","stationuuid":"abcdef01-2345-4678-89ab-cdef01234567","name":"Radio Café","url":"http://radio.example:8000/high"}"#;
        assert_eq!(
            parse_tune(body.as_bytes()).unwrap(),
            "http://radio.example:8000/high"
        );
        // As its documentation shows it.
        let body = br#"{"ok":"true","message":"retrieved station url","stationuuid":"x","name":"S","url":"http://this.is.an.url"}"#;
        assert_eq!(parse_tune(body).unwrap(), "http://this.is.an.url");
        assert!(
            parse_tune(br#"{"ok":false,"message":"station not found"}"#)
                .unwrap_err()
                .contains("station not found")
        );
        assert!(parse_tune(br#"{"ok":true,"url":"ftp://x"}"#).is_err());
        assert!(parse_tune(b"").is_err());
    }

    #[test]
    fn the_file_round_trips() {
        let dir = std::env::temp_dir().join(format!("homesm-online-radio-{}", homesm_base::ids::random(8)));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(load(&dir).unwrap().stations.is_empty());
        let found = parse_search(&serde_json::to_vec(&answer()).unwrap()).unwrap();
        let s = Stations {
            format: 1,
            stations: found.into_iter().map(|f| f.station).collect(),
        };
        save(&dir, &s).unwrap();
        assert_eq!(load(&dir).unwrap().stations, s.stations);
        std::fs::write(dir.join(FILE), br#"{"format": 2, "stations": []}"#).unwrap();
        assert!(load(&dir).unwrap_err().contains("format 2"));
        std::fs::write(dir.join(FILE), b"{broken").unwrap();
        assert!(load(&dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
