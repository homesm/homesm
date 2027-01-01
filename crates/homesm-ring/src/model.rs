//! What Ring's devices are in HomeSM (`docs/modules/ring.md`, "The
//! devices"): doorbells and cameras from Ring's device list, the Ring
//! Alarm's panel and sensors from its real-time connection.

use std::collections::BTreeMap;

use homesm_base::Data;
use homesm_protocol::{Availability, Device, Identifier, Limits, Part, PartCapability, Versions};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Doorbells and cameras at most.
pub const MAX_CAMERAS: usize = 64;
/// Alarm devices at most, per location.
pub const MAX_ALARM: usize = 128;
/// A battery at or below this is low, when Ring says nothing else.
const LOW_BATTERY: f64 = 20.0;

/// What a doorbell or a camera is, as Ring's list says.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cam {
    pub id: u64,
    pub doorbell: bool,
    /// Ring's code for the product (`doorbell_v3`, `stickup_cam_v4`).
    pub kind: String,
    pub light: bool,
    pub siren: bool,
    pub battery: bool,
    #[serde(default)]
    pub location: String,
}

/// What a doorbell or a camera reported in the last list.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CamState {
    pub online: bool,
    pub battery: Option<f64>,
    pub light_on: Option<bool>,
    pub siren_on: Option<bool>,
    pub firmware: Option<String>,
}

/// A doorbell or a camera from the list, with the name the person gave it.
#[derive(Debug, Clone)]
pub struct Listed {
    pub cam: Cam,
    pub state: CamState,
    pub name: Option<String>,
}

/// HomeSM's id of a doorbell or a camera.
pub fn cam_id(id: u64) -> String {
    format!("ring_{id}")
}

/// Ring's id of one of HomeSM's ids.
pub fn ring_id(device: &str) -> Option<u64> {
    device.strip_prefix("ring_")?.parse().ok()
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

/// The doorbells and cameras of Ring's device list: `doorbots`,
/// `authorized_doorbots` (shared with the person) and `stickup_cams`.
pub fn parse_devices(v: &Value) -> Vec<Listed> {
    let mut out = Vec::new();
    for (key, doorbell) in [
        ("doorbots", true),
        ("authorized_doorbots", true),
        ("stickup_cams", false),
    ] {
        for d in v.get(key).and_then(Value::as_array).into_iter().flatten() {
            let Some(id) = d.get("id").and_then(Value::as_u64) else {
                continue;
            };
            if out.iter().any(|l: &Listed| l.cam.id == id) || out.len() >= MAX_CAMERAS {
                continue;
            }
            let s = |k: &str| d.get(k).and_then(Value::as_str).map(str::to_owned);
            let battery = d
                .get("battery_life")
                .and_then(number)
                .map(|b| b.clamp(0.0, 100.0));
            let led = s("led_status");
            let light_installed = d
                .get("ring_cam_light_installed")
                .is_some_and(|x| x.as_bool() == Some(true) || x.as_str() == Some("true"));
            let siren = d.get("siren_status").filter(|x| x.is_object());
            out.push(Listed {
                cam: Cam {
                    id,
                    doorbell,
                    kind: s("kind").unwrap_or_default().chars().take(64).collect(),
                    light: light_installed || led.is_some(),
                    siren: siren.is_some(),
                    battery: battery.is_some(),
                    location: s("location_id").unwrap_or_default().chars().take(64).collect(),
                },
                state: CamState {
                    online: d
                        .get("alerts")
                        .and_then(|a| a.get("connection"))
                        .and_then(Value::as_str)
                        .is_none_or(|c| c != "offline"),
                    battery,
                    light_on: led.map(|l| l == "on"),
                    siren_on: siren
                        .and_then(|x| x.get("seconds_remaining"))
                        .and_then(number)
                        .map(|s| s > 0.0),
                    firmware: s("firmware_version")
                        .filter(|f| !f.is_empty())
                        .map(|f| f.chars().take(64).collect()),
                },
                name: s("description")
                    .filter(|n| !n.trim().is_empty())
                    .map(|n| n.chars().take(60).collect()),
            });
        }
    }
    out
}

/// The product as people know it, for Ring's codes that are well known;
/// otherwise what it is.
pub fn model(cam: &Cam) -> String {
    let k = cam.kind.as_str();
    let named = match k {
        "doorbot" | "doorbell" => "Video Doorbell",
        "doorbell_v3" => "Video Doorbell 2",
        "doorbell_v4" | "doorbell_v5" => "Video Doorbell 3",
        "doorbell_scallop" => "Video Doorbell 3 Plus",
        "lpd_v1" | "lpd_v2" => "Video Doorbell Pro",
        "lpd_v4" => "Video Doorbell Pro 2",
        "jbox_v1" => "Video Doorbell Elite",
        "hp_cam_v1" => "Floodlight Cam",
        "hp_cam_v2" => "Spotlight Cam Wired",
        "stickup_cam" | "stickup_cam_v3" => "Stick Up Cam",
        "stickup_cam_v4" => "Spotlight Cam Battery",
        "stickup_cam_elite" => "Stick Up Cam Elite",
        "stickup_cam_lunar" => "Stick Up Cam Battery",
        "cocoa_camera" => "Stick Up Cam (3rd generation)",
        "cocoa_doorbell" => "Video Doorbell (2nd generation)",
        "cocoa_floodlight" => "Floodlight Cam Plus",
        _ if cam.doorbell => "Ring doorbell",
        _ => "Ring camera",
    };
    named.to_owned()
}

/// A still comes through Ring's cloud: one a minute while someone looks at a
/// camera's card, for a wall panel looks all day.
const STILL_EVERY_S: u32 = 60;

/// The device as the core sees it.
pub fn cam_device(l: &Listed, suggested_name: bool) -> Device {
    let c = &l.cam;
    let mut parts = vec![Part::new("main", {
        let mut caps = vec![
            PartCapability::new("camera")
                .with_features(&["snapshot"])
                .with_still_every(STILL_EVERY_S),
        ];
        if c.battery {
            caps.push(PartCapability::new("battery").with_values(&["low"]));
        }
        caps
    })];
    if c.light {
        parts.push(Part::new("spotlight", vec![PartCapability::new("onoff")]).kind("light"));
    }
    if c.siren {
        parts.push(Part::new("siren", vec![PartCapability::new("siren")]).kind("siren"));
    }
    let availability = if l.state.online {
        Availability::Online
    } else {
        Availability::Offline
    };
    Device::new(
        cam_id(c.id),
        vec![Identifier::new("vendor", format!("ring:{}", c.id))],
        availability,
        parts,
    )
    .maker("Ring".to_owned())
    .model(model(c))
    .model_id((!c.kind.is_empty()).then(|| c.kind.clone()))
    .versions(l.state.firmware.clone().map(|f| Versions::new().software(f)))
    .kind(if c.doorbell { "doorbell" } else { "camera" }.to_owned())
    .suggested_name(if suggested_name { l.name.clone() } else { None })
}

/// The values of a doorbell or a camera: (part, capability, value, data).
pub fn cam_values(l: &Listed) -> Vec<(&'static str, &'static str, &'static str, Data)> {
    let mut out = Vec::new();
    if let Some(b) = l.state.battery {
        out.push(("main", "battery", "level", Data::Number(b.round())));
        out.push(("main", "battery", "low", Data::Bool(b <= LOW_BATTERY)));
    }
    if let (true, Some(on)) = (l.cam.light, l.state.light_on) {
        out.push(("spotlight", "onoff", "on", Data::Bool(on)));
    }
    if let (true, Some(on)) = (l.cam.siren, l.state.siren_on) {
        out.push(("siren", "siren", "active", Data::Bool(on)));
    }
    out
}

// ------------------------------------------------------------ the alarm

/// The Ring Alarm's devices at one location, as its connection sends
/// them: each a document by its `zid`, merged with each update.
#[derive(Debug, Clone, Default)]
pub struct Alarm {
    pub docs: BTreeMap<String, Value>,
}

/// What an alarm device is in HomeSM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlarmKind {
    Panel,
    Contact,
    Motion,
}

/// The panel's state, in the catalogue's words.
pub fn panel_state(doc: &Value, now: i64) -> &'static str {
    let dev = doc.pointer("/device/v1").unwrap_or(&Value::Null);
    let alarm = dev
        .get("alarmInfo")
        .and_then(|a| a.get("state"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    if alarm == "entry-delay" {
        return "pending";
    }
    if !alarm.is_empty() {
        return "triggered";
    }
    let mode = dev.get("mode").and_then(Value::as_str).unwrap_or("none");
    let delay = dev
        .get("transitionDelayEndTimestamp")
        .and_then(Value::as_i64)
        .is_some_and(|t| t > now);
    match mode {
        "some" | "all" if delay => "arming",
        "some" => "armed_home",
        "all" => "armed_away",
        _ => "disarmed",
    }
}

/// Ring's mode for an arming mode of the catalogue: `none` disarms.
pub fn ring_mode(mode: &str) -> Option<&'static str> {
    match mode {
        "armed_home" => Some("some"),
        "armed_away" => Some("all"),
        "disarmed" => Some("none"),
        _ => None,
    }
}

impl Alarm {
    /// Takes in a list or an update: each document merged into the one
    /// with its `zid`. Gives the zids that changed.
    pub fn take(&mut self, body: &Value) -> Vec<String> {
        let mut changed = Vec::new();
        for doc in body.as_array().into_iter().flatten() {
            let Some(zid) = doc
                .pointer("/general/v2/zid")
                .or_else(|| doc.get("zid"))
                .and_then(Value::as_str)
            else {
                continue;
            };
            if !self.docs.contains_key(zid) && self.docs.len() >= MAX_ALARM {
                continue;
            }
            let entry = self
                .docs
                .entry(zid.to_owned())
                .or_insert(Value::Object(Default::default()));
            merge(entry, doc);
            changed.push(zid.to_owned());
        }
        changed
    }

    pub fn kind(&self, zid: &str) -> Option<AlarmKind> {
        let t = self.docs.get(zid)?.pointer("/general/v2/deviceType")?.as_str()?;
        match t {
            "security-panel" => Some(AlarmKind::Panel),
            "sensor.contact" | "sensor.zone" => Some(AlarmKind::Contact),
            "sensor.motion" => Some(AlarmKind::Motion),
            _ => None,
        }
    }

    /// The panel's zid.
    pub fn panel(&self) -> Option<&str> {
        self.docs
            .keys()
            .find(|z| self.kind(z) == Some(AlarmKind::Panel))
            .map(String::as_str)
    }
}

/// Merges `from` into `into`, object by object.
fn merge(into: &mut Value, from: &Value) {
    match (into, from) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in b {
                merge(a.entry(k.clone()).or_insert(Value::Null), v);
            }
        }
        (a, b) => *a = b.clone(),
    }
}

/// HomeSM's id of an alarm device.
pub fn alarm_id(zid: &str) -> String {
    format!("ring_alarm_{zid}")
}

/// The device as the core sees it, for a panel, a contact or a motion
/// sensor.
pub fn alarm_device(alarm: &Alarm, zid: &str, suggested_name: bool) -> Option<Device> {
    let kind = alarm.kind(zid)?;
    let doc = alarm.docs.get(zid)?;
    let g = doc.pointer("/general/v2").unwrap_or(&Value::Null);
    let has_battery = g
        .get("batteryStatus")
        .and_then(Value::as_str)
        .is_some_and(|s| s != "none")
        || g.get("batteryLevel").is_some_and(|b| b.is_number());
    let mut caps = vec![match kind {
        AlarmKind::Panel => PartCapability::new("alarm_panel").with_limit(
            "mode",
            Limits::new().options(vec!["armed_home".to_owned(), "armed_away".to_owned()]),
        ),
        AlarmKind::Contact => PartCapability::new("contact"),
        AlarmKind::Motion => PartCapability::new("occupancy"),
    }];
    if has_battery && kind != AlarmKind::Panel {
        caps.push(PartCapability::new("battery").with_values(&["low"]));
    }
    let online = g
        .get("commStatus")
        .and_then(Value::as_str)
        .is_none_or(|s| s == "ok");
    let name = g
        .get("name")
        .and_then(Value::as_str)
        .filter(|n| !n.trim().is_empty())
        .map(|n| n.chars().take(60).collect::<String>());
    let (model, kind_id) = match kind {
        AlarmKind::Panel => ("Ring Alarm", "alarm"),
        AlarmKind::Contact => ("Ring Alarm contact sensor", "contact_sensor"),
        AlarmKind::Motion => ("Ring Alarm motion detector", "motion_sensor"),
    };
    let panel = alarm.panel().map(alarm_id);
    Some(
        Device::new(
            alarm_id(zid),
            vec![Identifier::new("vendor", format!("ring:{zid}"))],
            if online {
                Availability::Online
            } else {
                Availability::Offline
            },
            vec![Part::new("main", caps)],
        )
        .maker("Ring".to_owned())
        .model(model.to_owned())
        .model_id(g.get("deviceType").and_then(Value::as_str).map(str::to_owned))
        .kind(kind_id.to_owned())
        .via(if kind == AlarmKind::Panel { None } else { panel })
        .suggested_name(if suggested_name { name } else { None }),
    )
}

/// The values of an alarm device: (capability, value, data).
pub fn alarm_values(alarm: &Alarm, zid: &str, now: i64) -> Vec<(&'static str, &'static str, Data)> {
    let (Some(kind), Some(doc)) = (alarm.kind(zid), alarm.docs.get(zid)) else {
        return Vec::new();
    };
    let g = doc.pointer("/general/v2").unwrap_or(&Value::Null);
    let faulted = doc.pointer("/device/v1/faulted").and_then(Value::as_bool);
    let mut out = Vec::new();
    match kind {
        AlarmKind::Panel => out.push(("alarm_panel", "state", Data::Text(panel_state(doc, now).into()))),
        AlarmKind::Contact => {
            if let Some(f) = faulted {
                out.push(("contact", "open", Data::Bool(f)));
            }
        }
        AlarmKind::Motion => {
            if let Some(f) = faulted {
                out.push(("occupancy", "occupied", Data::Bool(f)));
            }
        }
    }
    if kind != AlarmKind::Panel {
        if let Some(b) = g.get("batteryLevel").and_then(number) {
            out.push(("battery", "level", Data::Number(b.clamp(0.0, 100.0).round())));
        }
        if let Some(s) = g
            .get("batteryStatus")
            .and_then(Value::as_str)
            .filter(|s| *s != "none")
        {
            out.push(("battery", "low", Data::Bool(s == "low" || s == "critical")));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use serde_json::json;

    fn list() -> Value {
        json!({
            "doorbots": [{
                "id": 101, "description": "Front door", "kind": "doorbell_v3", "battery_life": "84",
                "firmware_version": "Up to Date", "location_id": "loc-1", "alerts": {"connection": "online"}
            }],
            "authorized_doorbots": [],
            "stickup_cams": [
                {"id": 202, "description": "Garden", "kind": "hp_cam_v1", "battery_life": null,
                 "led_status": "off", "ring_cam_light_installed": "true", "siren_status": {"seconds_remaining": 0},
                 "alerts": {"connection": "offline"}, "location_id": "loc-1"},
                {"id": 101, "kind": "duplicate"}
            ],
            "chimes": [{"id": 303, "kind": "chime"}]
        })
    }

    #[test]
    fn doorbells_and_cameras_from_the_list() {
        let l = parse_devices(&list());
        assert_eq!(l.len(), 2);
        let bell = &l[0];
        assert!(bell.cam.doorbell && bell.cam.battery && !bell.cam.light && !bell.cam.siren);
        assert_eq!(bell.state.battery, Some(84.0));
        assert_eq!(bell.name.as_deref(), Some("Front door"));
        assert_eq!(model(&bell.cam), "Video Doorbell 2");
        let cam = &l[1];
        assert!(!cam.cam.doorbell && cam.cam.light && cam.cam.siren && !cam.cam.battery);
        assert!(!cam.state.online);
        assert_eq!(
            (cam.state.light_on, cam.state.siren_on),
            (Some(false), Some(false))
        );
        let d = serde_json::to_value(cam_device(cam, true)).unwrap();
        assert_eq!(d["kind"], "camera");
        assert_eq!(d["availability"], "offline");
        assert_eq!(d["suggested_name"], "Garden");
        let parts: Vec<&str> = d["parts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["part"].as_str().unwrap())
            .collect();
        assert_eq!(parts, ["main", "spotlight", "siren"]);
        // A still is asked of the cloud: one a minute for a card someone looks at.
        assert_eq!(d["parts"][0]["capabilities"][0]["still_every_s"], 60);
        let d = serde_json::to_value(cam_device(bell, false)).unwrap();
        assert_eq!(d["kind"], "doorbell");
        assert!(d.get("suggested_name").is_none());
        assert_eq!(d["identifiers"][0]["value"], "ring:101");
        let v = cam_values(bell);
        assert!(v.contains(&("main", "battery", "level", Data::Number(84.0))));
        assert!(v.contains(&("main", "battery", "low", Data::Bool(false))));
        assert_eq!(ring_id("ring_101"), Some(101));
        assert_eq!(ring_id("ring_alarm_x"), None);
    }

    #[test]
    fn the_alarm_from_its_documents_and_updates() {
        let mut a = Alarm::default();
        let changed = a.take(&json!([
            {"general": {"v2": {"zid": "p1", "deviceType": "security-panel", "name": "Alarm"}},
             "device": {"v1": {"mode": "none", "alarmInfo": null}}},
            {"general": {"v2": {"zid": "c1", "deviceType": "sensor.contact", "name": "Back door",
                                 "batteryLevel": 90, "batteryStatus": "ok", "commStatus": "ok"}},
             "device": {"v1": {"faulted": false}}},
            {"general": {"v2": {"zid": "m1", "deviceType": "sensor.motion", "batteryStatus": "low"}},
             "device": {"v1": {"faulted": true}}},
            {"general": {"v2": {"zid": "k1", "deviceType": "security-keypad"}}}
        ]));
        assert_eq!(changed.len(), 4);
        assert_eq!(a.panel(), Some("p1"));
        assert!(alarm_device(&a, "k1", true).is_none(), "a keypad is not shown");
        let c = serde_json::to_value(alarm_device(&a, "c1", true).unwrap()).unwrap();
        assert_eq!(
            (c["kind"].as_str(), c["via"].as_str()),
            (Some("contact_sensor"), Some("ring_alarm_p1"))
        );
        assert!(alarm_values(&a, "c1", 0).contains(&("contact", "open", Data::Bool(false))));
        assert!(alarm_values(&a, "m1", 0).contains(&("occupancy", "occupied", Data::Bool(true))));
        assert!(alarm_values(&a, "m1", 0).contains(&("battery", "low", Data::Bool(true))));
        assert_eq!(panel_state(&a.docs["p1"], 0), "disarmed");
        a.take(
            &json!([{"zid": "p1", "device": {"v1": {"mode": "all", "transitionDelayEndTimestamp": 2000}}}]),
        );
        assert_eq!(panel_state(&a.docs["p1"], 1000), "arming");
        assert_eq!(panel_state(&a.docs["p1"], 3000), "armed_away");
        a.take(&json!([{"general": {"v2": {"zid": "p1"}}, "device": {"v1": {"alarmInfo": {"state": "entry-delay"}}}}]));
        assert_eq!(panel_state(&a.docs["p1"], 3000), "pending");
        a.take(&json!([{"general": {"v2": {"zid": "p1"}}, "device": {"v1": {"alarmInfo": {"state": "burglar-alarm"}}}}]));
        assert_eq!(panel_state(&a.docs["p1"], 3000), "triggered");
        a.take(&json!([{"general": {"v2": {"zid": "p1"}}, "device": {"v1": {"alarmInfo": null, "mode": "some"}}}]));
        assert_eq!(panel_state(&a.docs["p1"], 3000), "armed_home");
        assert_eq!(ring_mode("armed_home"), Some("some"));
        assert_eq!(ring_mode("armed_night"), None);
    }
}
