//! UniFi Protect as HomeSM sees it: its cameras and doorbells, its lights
//! and its sensors as devices, read from the bootstrap
//! (`/proxy/protect/api/bootstrap`) and kept up to date by the updates
//! WebSocket (`/proxy/protect/ws/updates`), whose binary packets are
//! decoded here.
//!
//! A packet holds two frames, the action and the data, each with a header
//! of 8 bytes: the frame's type (1 the action, 2 the data), the payload's
//! format (1 JSON, 2 text, 3 bytes), whether the payload is deflated
//! (zlib), a byte left unused, and the payload's size as a 32-bit number,
//! most significant byte first.

use homesm_base::Data;
use homesm_protocol::{
    Availability, Device, Firmware, FirmwareUpdate, Identifier, Part, PartCapability, Versions,
};
use serde_json::Value;

use crate::network::{self, MAIN, MAX_NAME, mac, num, text};
use crate::session::MAX_MESSAGE;

/// The part a doorbell's button is.
pub const RING: &str = "ring";
/// RTSP's port on a console that does not say.
const RTSP: u16 = 7447;

/// The kinds of thing Protect reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Model {
    Camera,
    Light,
    Sensor,
}

impl Model {
    pub fn from_key(key: &str) -> Option<Model> {
        match key {
            "camera" => Some(Model::Camera),
            "light" => Some(Model::Light),
            "sensor" => Some(Model::Sensor),
            _ => None,
        }
    }

    /// The bootstrap's list of them.
    pub fn list(self) -> &'static str {
        match self {
            Model::Camera => "cameras",
            Model::Light => "lights",
            Model::Sensor => "sensors",
        }
    }
}

/// Where the console's video is served.
#[derive(Debug, Clone, PartialEq)]
pub struct Nvr {
    pub host: String,
    pub rtsp: u16,
}

impl Nvr {
    /// From the bootstrap's `nvr`; its address, else the console's.
    pub fn from(nvr: &Value, console_host: &str) -> Nvr {
        Nvr {
            host: text(&nvr["host"], 64).unwrap_or_else(|| console_host.to_owned()),
            rtsp: nvr["ports"]["rtsp"]
                .as_u64()
                .and_then(|p| u16::try_from(p).ok())
                .unwrap_or(RTSP),
        }
    }
}

/// The device id of something Protect reports: by its MAC address.
pub fn device_id(raw: &Value) -> Option<String> {
    Some(network::device_id(&mac(raw["mac"].as_str()?)?))
}

pub fn available(raw: &Value) -> Availability {
    match raw["state"].as_str() {
        Some("CONNECTED") => Availability::Online,
        Some("DISCONNECTED") => Availability::Offline,
        _ if raw["isConnected"].as_bool() == Some(false) => Availability::Offline,
        _ => Availability::Unknown,
    }
}

pub fn is_doorbell(raw: &Value) -> bool {
    raw["featureFlags"]["isDoorbell"].as_bool() == Some(true)
        || raw["type"].as_str().is_some_and(|t| t.contains("Doorbell"))
}

/// What the camera recognises, as the catalogue names it.
pub fn smart_types(raw: &Value) -> Vec<&'static str> {
    let mut out = Vec::new();
    for t in raw["featureFlags"]["smartDetectTypes"]
        .as_array()
        .into_iter()
        .flatten()
    {
        if let Some(k) = detection(t.as_str().unwrap_or_default())
            && !out.contains(&k)
        {
            out.push(k);
        }
    }
    out
}

/// A smart detection's type as the catalogue names it: person, vehicle or
/// animal; none for what the catalogue has no value for (a package, a
/// licence plate, a face).
pub fn detection(t: &str) -> Option<&'static str> {
    match t {
        "person" => Some("person"),
        "vehicle" => Some("vehicle"),
        "animal" => Some("animal"),
        _ => None,
    }
}

/// The RTSP addresses of a camera's channels whose RTSP is on, the largest
/// picture first: the stream, and a smaller one where there is another.
/// They carry no user name or password; a player signs in with an account
/// of the console.
pub fn streams(raw: &Value, nvr: &Nvr) -> (Option<String>, Option<String>) {
    let mut on: Vec<(u64, String)> = raw["channels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["isRtspEnabled"].as_bool() == Some(true) && c["enabled"].as_bool() != Some(false))
        .filter_map(|c| {
            let alias = c["rtspAlias"].as_str()?;
            let ok = !alias.is_empty()
                && alias
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-');
            let size = c["width"].as_u64().unwrap_or(0) * c["height"].as_u64().unwrap_or(0);
            ok.then(|| (size, format!("rtsp://{}:{}/{alias}", nvr.host, nvr.rtsp)))
        })
        .collect();
    on.sort_by_key(|a| std::cmp::Reverse(a.0));
    let mut it = on.into_iter().map(|(_, a)| a);
    (it.next(), it.next_back())
}

fn firmware(raw: &Value) -> (Option<Versions>, Option<Firmware>) {
    let installed = text(&raw["firmwareVersion"], 64);
    let latest = text(&raw["latestFirmwareVersion"], 64).filter(|l| Some(l) != installed.as_ref());
    (
        installed.clone().map(|v| Versions::new().software(v)),
        installed.map(|v| {
            Firmware::new()
                .installed(v)
                .update(latest.map(FirmwareUpdate::new))
        }),
    )
}

fn device(id: String, mac: String, raw: &Value, parts: Vec<Part>, kind: &str) -> Device {
    let (versions, fw) = firmware(raw);
    Device::new(id, vec![Identifier::new("mac", mac)], available(raw), parts)
        .maker("Ubiquiti".to_owned())
        .model(text(&raw["marketName"], MAX_NAME).or_else(|| text(&raw["type"], MAX_NAME)))
        .versions(versions)
        .firmware(fw)
        .kind(kind.to_owned())
        .suggested_name(text(&raw["name"], MAX_NAME))
}

/// The kind a sensor is declared as, from where it is mounted.
fn sensor_kind(raw: &Value) -> &'static str {
    match raw["mountType"].as_str().unwrap_or_default() {
        "door" | "window" | "garage" => "contact_sensor",
        "leak" => "leak_sensor",
        _ => "motion_sensor",
    }
}

fn has_contact(raw: &Value) -> bool {
    sensor_kind(raw) == "contact_sensor"
}

fn has_leak(raw: &Value) -> bool {
    sensor_kind(raw) == "leak_sensor"
}

/// The device as the protocol describes it; none without a MAC address.
pub fn describe(model: Model, raw: &Value, nvr: &Nvr) -> Option<Device> {
    let mac = mac(raw["mac"].as_str()?)?;
    let id = network::device_id(&mac);
    Some(match model {
        Model::Camera => {
            let mut values = vec!["motion"];
            values.extend(smart_types(raw));
            let (big, small) = streams(raw, nvr);
            if big.is_some() {
                values.push("stream");
            }
            if small.is_some() {
                values.push("small_stream");
            }
            let mut parts = vec![Part::new(
                MAIN,
                vec![
                    PartCapability::new("camera")
                        .with_values(&values)
                        .with_features(&["snapshot"]),
                ],
            )];
            let doorbell = is_doorbell(raw);
            if doorbell {
                parts.push(
                    Part::new(RING, vec![PartCapability::new("button")]).label("Doorbell button".to_owned()),
                );
            }
            device(id, mac, raw, parts, if doorbell { "doorbell" } else { "camera" })
        }
        Model::Light => {
            let parts = vec![Part::new(
                MAIN,
                vec![
                    PartCapability::new("onoff"),
                    PartCapability::new("level").with_limit("level", network::percent()),
                    PartCapability::new("occupancy"),
                ],
            )];
            device(id, mac, raw, parts, "light")
        }
        Model::Sensor => {
            let mut caps = Vec::new();
            if has_contact(raw) {
                caps.push(PartCapability::new("contact"));
            }
            if has_leak(raw) {
                caps.push(PartCapability::new("water_leak"));
            }
            caps.push(PartCapability::new("occupancy"));
            caps.push(PartCapability::new("temperature_measurement"));
            caps.push(PartCapability::new("humidity_measurement"));
            caps.push(PartCapability::new("illuminance_measurement"));
            caps.push(PartCapability::new("battery").with_values(&["level", "low"]));
            device(id, mac, raw, vec![Part::new(MAIN, caps)], sensor_kind(raw))
        }
    })
}

/// What the camera recognises now, from the events Protect reports.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Detections {
    pub person: bool,
    pub vehicle: bool,
    pub animal: bool,
}

impl Detections {
    pub fn set(&mut self, kind: &str, on: bool) {
        match kind {
            "person" => self.person = on,
            "vehicle" => self.vehicle = on,
            "animal" => self.animal = on,
            _ => {}
        }
    }
    pub fn get(&self, kind: &str) -> bool {
        match kind {
            "person" => self.person,
            "vehicle" => self.vehicle,
            "animal" => self.animal,
            _ => false,
        }
    }
}

/// A light's brightness, Protect's levels 1 to 6, in per cent.
pub fn led_to_level(led: f64) -> f64 {
    (led.clamp(1.0, 6.0) / 6.0 * 100.0).round()
}

/// A level in per cent as Protect's levels 1 to 6.
pub fn level_to_led(level: f64) -> u64 {
    (level.clamp(0.0, 100.0) / 100.0 * 6.0).ceil().clamp(1.0, 6.0) as u64
}

fn stat(raw: &Value, name: &str) -> Data {
    num(&raw["stats"][name]["value"]).map_or(Data::Null, Data::Number)
}

/// What something Protect reports says now.
pub fn readings(
    model: Model,
    raw: &Value,
    nvr: &Nvr,
    det: &Detections,
) -> Vec<(String, &'static str, &'static str, Data)> {
    let main = || MAIN.to_owned();
    let mut out = Vec::new();
    match model {
        Model::Camera => {
            out.push((
                main(),
                "camera",
                "motion",
                Data::Bool(raw["isMotionDetected"].as_bool() == Some(true)),
            ));
            for k in smart_types(raw) {
                out.push((main(), "camera", k, Data::Bool(det.get(k))));
            }
            let (big, small) = streams(raw, nvr);
            if let Some(b) = big {
                out.push((main(), "camera", "stream", Data::Text(b)));
            }
            if let Some(s) = small {
                out.push((main(), "camera", "small_stream", Data::Text(s)));
            }
        }
        Model::Light => {
            out.push((
                main(),
                "onoff",
                "on",
                Data::Bool(raw["isLightOn"].as_bool() == Some(true)),
            ));
            if let Some(led) = num(&raw["lightDeviceSettings"]["ledLevel"]) {
                out.push((main(), "level", "level", Data::Number(led_to_level(led))));
            }
            out.push((
                main(),
                "occupancy",
                "occupied",
                Data::Bool(raw["isPirMotionDetected"].as_bool() == Some(true)),
            ));
        }
        Model::Sensor => {
            if has_contact(raw) {
                out.push((
                    main(),
                    "contact",
                    "open",
                    Data::Bool(raw["isOpened"].as_bool() == Some(true)),
                ));
            }
            if has_leak(raw) {
                let leak = !raw["leakDetectedAt"].is_null() || !raw["externalLeakDetectedAt"].is_null();
                out.push((main(), "water_leak", "leak", Data::Bool(leak)));
            }
            out.push((
                main(),
                "occupancy",
                "occupied",
                Data::Bool(raw["isMotionDetected"].as_bool() == Some(true)),
            ));
            out.push((
                main(),
                "temperature_measurement",
                "temperature",
                stat(raw, "temperature"),
            ));
            out.push((main(), "humidity_measurement", "humidity", stat(raw, "humidity")));
            out.push((
                main(),
                "illuminance_measurement",
                "illuminance",
                stat(raw, "light"),
            ));
            out.push((
                main(),
                "battery",
                "level",
                num(&raw["batteryStatus"]["percentage"])
                    .map_or(Data::Null, |p| Data::Number(p.clamp(0.0, 100.0))),
            ));
            out.push((
                main(),
                "battery",
                "low",
                raw["batteryStatus"]["isLow"]
                    .as_bool()
                    .map_or(Data::Null, Data::Bool),
            ));
        }
    }
    out
}

/// One frame of a packet: its type, its payload as JSON (text as a JSON
/// string, bytes as null), and where the next frame starts.
fn frame(buf: &[u8]) -> Option<(u8, Value, usize)> {
    let head = buf.get(..8)?;
    let size = u32::from_be_bytes([head[4], head[5], head[6], head[7]]) as usize;
    if size > MAX_MESSAGE {
        return None;
    }
    let end = 8usize.checked_add(size)?;
    let payload = buf.get(8..end)?;
    let bytes = if head[2] == 1 {
        miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(payload, MAX_MESSAGE).ok()?
    } else {
        payload.to_vec()
    };
    let value = match head[1] {
        1 => serde_json::from_slice(&bytes).ok()?,
        2 => Value::String(String::from_utf8_lossy(&bytes).into_owned()),
        3 => Value::Null,
        _ => return None,
    };
    Some((head[0], value, end))
}

/// A packet of the updates WebSocket: its action and its data.
pub fn decode(packet: &[u8]) -> Option<(Value, Value)> {
    let (t1, action, end) = frame(packet)?;
    let (t2, data, _) = frame(packet.get(end..)?)?;
    (t1 == 1 && t2 == 2).then_some((action, data))
}

/// A packet as the console sends one (for the tests' fake console).
pub fn encode(action: &Value, data: &Value, deflate: bool) -> Vec<u8> {
    let mut out = Vec::new();
    for (t, v) in [(1u8, action), (2u8, data)] {
        let body = v.to_string().into_bytes();
        let body = if deflate {
            miniz_oxide::deflate::compress_to_vec_zlib(&body, 6)
        } else {
            body
        };
        out.extend([t, 1, u8::from(deflate), 0]);
        out.extend((body.len() as u32).to_be_bytes());
        out.extend(body);
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use serde_json::json;

    fn fixture(name: &str) -> Value {
        let text = match name {
            "camera" => include_str!("../tests/fixtures/sample_camera.json"),
            "doorbell" => include_str!("../tests/fixtures/sample_camera_all_features.json"),
            "light" => include_str!("../tests/fixtures/sample_light.json"),
            _ => include_str!("../tests/fixtures/sample_sensor.json"),
        };
        serde_json::from_str(text).unwrap()
    }

    fn nvr() -> Nvr {
        Nvr::from(
            &serde_json::from_str(include_str!("../tests/fixtures/sample_nvr.json")).unwrap(),
            "x",
        )
    }

    #[test]
    fn cameras_doorbells_lights_and_sensors_are_described() {
        let c = describe(Model::Camera, &fixture("camera"), &nvr()).unwrap();
        assert_eq!(c.device, "unifi_72c7836a47dc");
        assert_eq!(c.kind.as_deref(), Some("camera"));
        assert_eq!(c.parts.len(), 1);
        assert_eq!(c.parts[0].capabilities[0].values, ["motion", "stream"]);
        let r = readings(Model::Camera, &fixture("camera"), &nvr(), &Detections::default());
        assert!(r.contains(&(
            "main".into(),
            "camera",
            "stream",
            Data::Text("rtsp://192.168.216.198:7447/test_high_alias".into())
        )));
        let d = describe(Model::Camera, &fixture("doorbell"), &nvr()).unwrap();
        assert_eq!(d.kind.as_deref(), Some("doorbell"));
        assert_eq!(d.parts[1].part, "ring");
        assert!(d.parts[0].capabilities[0].values.contains(&"person".to_owned()));
        let l = describe(Model::Light, &fixture("light"), &nvr()).unwrap();
        assert_eq!(l.kind.as_deref(), Some("light"));
        let r = readings(Model::Light, &fixture("light"), &nvr(), &Detections::default());
        assert!(r.contains(&("main".into(), "level", "level", Data::Number(100.0))));
        let s = describe(Model::Sensor, &fixture("sensor"), &nvr()).unwrap();
        assert_eq!(s.kind.as_deref(), Some("contact_sensor"));
        let r = readings(Model::Sensor, &fixture("sensor"), &nvr(), &Detections::default());
        assert!(r.contains(&("main".into(), "contact", "open", Data::Bool(false))));
        assert!(r.contains(&("main".into(), "battery", "level", Data::Number(10.0))));
        assert!(r.contains(&(
            "main".into(),
            "humidity_measurement",
            "humidity",
            Data::Number(10.0)
        )));
    }

    #[test]
    fn levels_and_packets() {
        assert_eq!(level_to_led(100.0), 6);
        assert_eq!(level_to_led(1.0), 1);
        assert_eq!(level_to_led(50.0), 3);
        assert_eq!(led_to_level(3.0), 50.0);
        for deflate in [false, true] {
            let a = json!({"action": "update", "modelKey": "camera", "id": "x", "newUpdateId": "u2"});
            let d = json!({"isMotionDetected": true});
            let p = encode(&a, &d, deflate);
            assert_eq!(decode(&p), Some((a, d)));
            assert_eq!(decode(&p[..p.len() - 1]), None, "a packet cut short");
        }
    }
}
