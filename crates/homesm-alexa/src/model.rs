//! What an account's Echo devices are in HomeSM (`docs/modules/alexa.md`,
//! "The devices"), and the sequences that make them speak and set their
//! volume.

use std::collections::BTreeMap;

use homesm_base::Data;
use homesm_protocol::{Availability, Device, Identifier, Part, PartCapability, Versions};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Echo devices at most.
pub const MAX_DEVICES: usize = 64;
/// The longest text an Echo says at once, in characters.
pub const MAX_SPEECH: usize = 250;

/// The device families taken: Echo speakers, Echo Show displays and the
/// family Amazon gives some of its newer speakers. Others (the Alexa app
/// on a phone, speaker groups, Fire TV, other makers' speakers) are left
/// out.
const FAMILIES: &[&str] = &["ECHO", "KNIGHT", "ROOK"];

/// An Echo device, as Amazon's list says.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Echo {
    pub serial: String,
    pub device_type: String,
    pub family: String,
    /// It plays media (`AUDIO_PLAYER`).
    pub audio: bool,
    /// Its volume can be set (`VOLUME_SETTING`).
    pub volume: bool,
    /// The account the device belongs to, for what it is told to say.
    #[serde(default)]
    pub customer: String,
    #[serde(default)]
    pub temperature: bool,
    #[serde(default)]
    pub illuminance: bool,
}

/// An Echo device from the list, with its state and the name the person
/// gave it.
#[derive(Debug, Clone)]
pub struct Listed {
    pub echo: Echo,
    pub online: bool,
    pub software: Option<String>,
    pub name: Option<String>,
}

/// HomeSM's id of an Echo device: its serial, in lower case.
pub fn echo_id(serial: &str) -> String {
    format!("alexa_{}", serial.to_ascii_lowercase())
}

/// A serial Amazon gives: letters and digits.
fn valid_serial(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

pub fn parse_devices(v: &Value) -> Vec<Listed> {
    let mut out: Vec<Listed> = Vec::new();
    for d in v.get("devices").and_then(Value::as_array).into_iter().flatten() {
        let s = |k: &str| d.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
        let family = s("deviceFamily");
        let serial = s("serialNumber");
        if !FAMILIES.contains(&family.as_str()) || !valid_serial(&serial) || out.len() >= MAX_DEVICES {
            continue;
        }
        if out.iter().any(|l| l.echo.serial == serial) {
            continue;
        }
        let caps: Vec<&str> = d
            .get("capabilities")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let device_type = s("deviceType");
        if device_type.is_empty() || device_type.len() > 32 {
            continue;
        }
        out.push(Listed {
            echo: Echo {
                serial,
                device_type,
                family,
                audio: caps.contains(&"AUDIO_PLAYER"),
                volume: caps.contains(&"VOLUME_SETTING"),
                customer: s("deviceOwnerCustomerId").chars().take(64).collect(),
                temperature: false,
                illuminance: false,
            },
            online: d.get("online").and_then(Value::as_bool).unwrap_or(false),
            software: Some(s("softwareVersion"))
                .filter(|v| !v.is_empty())
                .map(|v| v.chars().take(64).collect()),
            name: Some(s("accountName"))
                .filter(|v| !v.trim().is_empty())
                .map(|v| v.chars().take(60).collect()),
        });
    }
    out
}

/// The device as the core sees it.
pub fn device(l: &Listed, suggested_name: bool) -> Device {
    let e = &l.echo;
    let mut main = Vec::new();
    if e.audio {
        main.push(PartCapability::new("media_playback").with_values(&["title", "artist", "album", "art"]));
    }
    if e.volume {
        main.push(PartCapability::new("volume"));
    }
    if e.temperature {
        main.push(PartCapability::new("temperature_measurement"));
    }
    if e.illuminance {
        main.push(PartCapability::new("illuminance_measurement"));
    }
    let mut parts = Vec::new();
    if !main.is_empty() {
        parts.push(Part::new("main", main));
    }
    parts.push(
        Part::new("announcements", vec![PartCapability::new("messaging")])
            .kind("message_channel")
            .label("Announcements"),
    );
    parts.push(Part::new("do_not_disturb", vec![PartCapability::new("onoff")]).label("Do not disturb"));
    Device::new(
        echo_id(&e.serial),
        vec![Identifier::new("serial", e.serial.clone())],
        if l.online {
            Availability::Online
        } else {
            Availability::Offline
        },
        parts,
    )
    .maker("Amazon".to_owned())
    .model(if e.family == "KNIGHT" { "Echo Show" } else { "Echo" }.to_owned())
    .model_id(e.device_type.clone())
    .versions(l.software.clone().map(|s| Versions::new().software(s)))
    .kind("speaker".to_owned())
    .suggested_name(if suggested_name { l.name.clone() } else { None })
}

/// What an Echo plays, from Amazon's player.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Playing {
    /// The catalogue's: playing, paused, stopped.
    pub state: String,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub art: Option<String>,
    pub volume: Option<f64>,
}

pub fn parse_player(v: &Value) -> Playing {
    let p = v.get("playerInfo").unwrap_or(&Value::Null);
    let text = |ptr: &str| {
        p.pointer(ptr)
            .and_then(Value::as_str)
            .filter(|t| !t.trim().is_empty())
            .map(|t| t.chars().take(255).collect::<String>())
    };
    let state = match p.get("state").and_then(Value::as_str) {
        Some("PLAYING") => "playing",
        Some("PAUSED") => "paused",
        _ => "stopped",
    };
    Playing {
        state: state.into(),
        title: text("/infoText/title"),
        artist: text("/infoText/subText1"),
        album: text("/infoText/subText2"),
        art: text("/mainArt/url").filter(|u| u.starts_with("https://")),
        volume: p
            .pointer("/volume/volume")
            .and_then(Value::as_f64)
            .map(|v| v.clamp(0.0, 100.0)),
    }
}

/// The values of what an Echo plays: (capability, value, data).
pub fn playing_values(p: &Playing) -> Vec<(&'static str, &'static str, Data)> {
    let t = |o: &Option<String>| o.clone().map_or(Data::Null, Data::Text);
    let mut out = vec![
        ("media_playback", "state", Data::Text(p.state.clone())),
        ("media_playback", "title", t(&p.title)),
        ("media_playback", "artist", t(&p.artist)),
        ("media_playback", "album", t(&p.album)),
        ("media_playback", "art", t(&p.art)),
    ];
    if let Some(v) = p.volume {
        out.push(("volume", "volume", Data::Number(v.round())));
    }
    out
}

/// Do not disturb, by serial.
pub fn parse_dnd(v: &Value) -> BTreeMap<String, bool> {
    v.get("doNotDisturbDeviceStatusList")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| {
                    let s = x.get("deviceSerialNumber")?.as_str()?;
                    Some((s.to_owned(), x.get("enabled")?.as_bool()?))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn node(op_type: &str, payload: Value) -> Value {
    json!({
        "@type": "com.amazon.alexa.behaviors.model.Sequence",
        "startNode": {
            "@type": "com.amazon.alexa.behaviors.model.OpaquePayloadOperationNode",
            "type": op_type,
            "operationPayload": payload
        }
    })
}

/// Text cut at a word to [`MAX_SPEECH`] characters, and whether it was.
pub fn speech(text: &str) -> (String, bool) {
    let t = text.trim();
    if t.chars().count() <= MAX_SPEECH {
        return (t.to_owned(), false);
    }
    let cut: String = t.chars().take(MAX_SPEECH).collect();
    let at = cut
        .rfind(char::is_whitespace)
        .filter(|i| *i > MAX_SPEECH / 2)
        .unwrap_or(cut.len());
    (cut[..at].trim_end().to_owned(), true)
}

/// The Echo says `text`, without a chime.
pub fn speak(e: &Echo, customer: &str, locale: &str, text: &str) -> Value {
    node(
        "Alexa.Speak",
        json!({
            "deviceType": e.device_type, "deviceSerialNumber": e.serial,
            "customerId": customer, "locale": locale, "textToSpeak": text
        }),
    )
}

/// An announcement: a chime, then the text; a display shows the title.
pub fn announce(e: &Echo, customer: &str, locale: &str, title: &str, text: &str) -> Value {
    node(
        "AlexaAnnouncement",
        json!({
            "expireAfter": "PT5S",
            "content": [{
                "locale": locale,
                "display": {"title": title, "body": text},
                "speak": {"type": "text", "value": text}
            }],
            "target": {"customerId": customer, "devices": [{"deviceSerialNumber": e.serial, "deviceTypeId": e.device_type}]},
            "customerId": customer
        }),
    )
}

pub fn set_volume(e: &Echo, customer: &str, locale: &str, volume: u32) -> Value {
    node(
        "Alexa.DeviceControls.Volume",
        json!({
            "deviceType": e.device_type, "deviceSerialNumber": e.serial,
            "customerId": customer, "locale": locale, "value": volume
        }),
    )
}

/// The sensors an Echo has itself, from the account's smart-home list: for
/// each serial, the entity of its temperature and of its light level.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sensors {
    pub temperature: Option<String>,
    pub illuminance: Option<String>,
}

/// Walks the smart-home list (its `networkDetail`, JSON in a string) for
/// appliances that are an Echo's own sensors.
pub fn sensors(phoenix: &Value) -> BTreeMap<String, Sensors> {
    let detail: Value = phoenix
        .get("networkDetail")
        .and_then(Value::as_str)
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or(Value::Null);
    let mut out = BTreeMap::new();
    walk(&detail, &mut out, 0);
    out
}

fn walk(v: &Value, out: &mut BTreeMap<String, Sensors>, depth: usize) {
    if depth > 16 {
        return;
    }
    match v {
        Value::Object(m) => {
            if let (Some(id), Some(list)) = (
                m.get("applianceId").and_then(Value::as_str),
                m.get("alexaDeviceIdentifierList").and_then(Value::as_array),
            ) {
                let caps: Vec<&str> = m
                    .get("capabilities")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|c| c.get("interfaceName")?.as_str())
                            .collect()
                    })
                    .unwrap_or_default();
                for ident in list {
                    if let Some(serial) = ident.get("dmsDeviceSerialNumber").and_then(Value::as_str) {
                        let s: &mut Sensors = out.entry(serial.to_owned()).or_default();
                        if caps.contains(&"Alexa.TemperatureSensor") {
                            s.temperature = Some(id.to_owned());
                        }
                        if caps.contains(&"Alexa.LightSensor") {
                            s.illuminance = Some(id.to_owned());
                        }
                    }
                }
            }
            for x in m.values() {
                walk(x, out, depth + 1);
            }
        }
        Value::Array(a) => {
            for x in a {
                walk(x, out, depth + 1);
            }
        }
        _ => {}
    }
}

/// The states asked for, by entity: (°C, lux).
pub fn parse_states(v: &Value) -> BTreeMap<String, (Option<f64>, Option<f64>)> {
    let mut out = BTreeMap::new();
    for d in v
        .get("deviceStates")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(id) = d.pointer("/entity/entityId").and_then(Value::as_str) else {
            continue;
        };
        let (mut t, mut l) = (None, None);
        for c in d
            .get("capabilityStates")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let c: Value = match c {
                Value::String(s) => serde_json::from_str(s).unwrap_or(Value::Null),
                other => other.clone(),
            };
            match (
                c.get("namespace").and_then(Value::as_str),
                c.get("name").and_then(Value::as_str),
            ) {
                (Some("Alexa.TemperatureSensor"), Some("temperature")) => {
                    let n = c.pointer("/value/value").and_then(Value::as_f64);
                    let f = c.pointer("/value/scale").and_then(Value::as_str) == Some("FAHRENHEIT");
                    t = n.map(|n| if f { (n - 32.0) * 5.0 / 9.0 } else { n });
                }
                (Some("Alexa.LightSensor"), Some("illuminance")) => {
                    l = c.get("value").and_then(Value::as_f64).filter(|x| *x >= 0.0);
                }
                _ => {}
            }
        }
        out.insert(id.to_owned(), (t, l));
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn echo_devices_from_the_list() {
        let v = json!({"devices": [
            {"accountName": "Kitchen", "deviceFamily": "ECHO", "deviceType": "A3RMGO6LYLH7YN", "serialNumber": "G090XX0011",
             "online": true, "capabilities": ["AUDIO_PLAYER", "VOLUME_SETTING"], "softwareVersion": "8289"},
            {"accountName": "Amy's phone", "deviceFamily": "VOX", "deviceType": "A2TF17PFR55MTB", "serialNumber": "x1"},
            {"accountName": "Everywhere", "deviceFamily": "WHA", "deviceType": "A3C9PE6TNYLTCH", "serialNumber": "x2"},
            {"accountName": "Hall", "deviceFamily": "KNIGHT", "deviceType": "A4ZP7ZC4PI6TO", "serialNumber": "G0911", "online": false,
             "capabilities": ["AUDIO_PLAYER"]}
        ]});
        let l = parse_devices(&v);
        assert_eq!(l.len(), 2);
        let d = serde_json::to_value(device(&l[0], true)).unwrap();
        assert_eq!(d["device"], "alexa_g090xx0011");
        assert_eq!(d["kind"], "speaker");
        assert_eq!(d["suggested_name"], "Kitchen");
        let parts: Vec<&str> = d["parts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["part"].as_str().unwrap())
            .collect();
        assert_eq!(parts, ["main", "announcements", "do_not_disturb"]);
        let d = serde_json::to_value(device(&l[1], false)).unwrap();
        assert_eq!(d["model"], "Echo Show");
        assert_eq!(d["availability"], "offline");
    }

    #[test]
    fn what_plays() {
        let p = parse_player(&json!({"playerInfo": {"state": "PLAYING",
            "infoText": {"title": "Song", "subText1": "Artist", "subText2": ""},
            "mainArt": {"url": "https://m.media-amazon.com/x.jpg"}, "volume": {"volume": 35, "muted": false}}}));
        assert_eq!(p.state, "playing");
        assert_eq!(p.album, None);
        assert_eq!(p.volume, Some(35.0));
        let v = playing_values(&p);
        assert!(v.contains(&("media_playback", "title", Data::Text("Song".into()))));
        assert!(v.contains(&("volume", "volume", Data::Number(35.0))));
        assert_eq!(parse_player(&json!({"playerInfo": null})).state, "stopped");
    }

    #[test]
    fn speech_is_cut_at_a_word() {
        let long = "word ".repeat(80);
        let (t, cut) = speech(&long);
        assert!(cut && t.chars().count() <= MAX_SPEECH && !t.ends_with(' '));
        assert_eq!(speech(" Hello "), ("Hello".into(), false));
        let e = Echo {
            serial: "S1".into(),
            device_type: "T1".into(),
            family: "ECHO".into(),
            audio: true,
            volume: true,
            customer: String::new(),
            temperature: false,
            illuminance: false,
        };
        let a = announce(&e, "C1", "en-GB", "homesm", "Hi");
        assert_eq!(a["startNode"]["type"], "AlexaAnnouncement");
        assert_eq!(
            a["startNode"]["operationPayload"]["target"]["devices"][0]["deviceSerialNumber"],
            "S1"
        );
        assert_eq!(
            speak(&e, "C1", "en-GB", "Hi")["startNode"]["operationPayload"]["textToSpeak"],
            "Hi"
        );
        assert_eq!(
            set_volume(&e, "C1", "en-GB", 40)["startNode"]["operationPayload"]["value"],
            40
        );
    }

    #[test]
    fn sensors_and_their_states() {
        let detail = json!({"locationDetails": {"a": {"b": {"applianceDetails": {"x": {
            "applianceId": "AlexaBridge_S1@T1_S1", "alexaDeviceIdentifierList": [{"dmsDeviceSerialNumber": "S1"}],
            "capabilities": [{"interfaceName": "Alexa.TemperatureSensor"}, {"interfaceName": "Alexa.LightSensor"}]
        }}}}}});
        let s = sensors(&json!({"networkDetail": detail.to_string()}));
        assert_eq!(s["S1"].temperature.as_deref(), Some("AlexaBridge_S1@T1_S1"));
        assert!(s["S1"].illuminance.is_some());
        let st = parse_states(
            &json!({"deviceStates": [{"entity": {"entityId": "AlexaBridge_S1@T1_S1"}, "capabilityStates": [
                "{\"namespace\":\"Alexa.TemperatureSensor\",\"name\":\"temperature\",\"value\":{\"value\":71.6,\"scale\":\"FAHRENHEIT\"}}",
                "{\"namespace\":\"Alexa.LightSensor\",\"name\":\"illuminance\",\"value\":120}"
            ]}]}),
        );
        let (t, l) = st["AlexaBridge_S1@T1_S1"];
        assert!((t.unwrap() - 22.0).abs() < 0.01);
        assert_eq!(l, Some(120.0));
        assert!(
            parse_dnd(
                &json!({"doNotDisturbDeviceStatusList": [{"deviceSerialNumber": "S1", "enabled": true}]})
            )["S1"]
        );
    }
}
