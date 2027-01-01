//! What another home's API says, read as this module's devices: a device
//! of the other home becomes one of this module's with the same parts and
//! capabilities; its readings, events and command outcomes are passed on.
//! What is kept of a device is what it is, never its name.

use std::collections::BTreeMap;

use homesm_base::time::parse_rfc3339;
use homesm_base::{Data, Quality};
use homesm_protocol::{Availability, Device, Event, Identifier, OpState, Part, PartCapability, Reading};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A device of another home shown in this one, as the module keeps it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Shown {
    pub link: String,
    /// Its id in the other home.
    pub remote: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maker: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    pub parts: Vec<Part>,
}

/// This module's id of a device of a link: `<link>.<its id there>`.
pub fn device_id(link: &str, remote: &str) -> String {
    format!("{link}.{remote}")
}

fn text(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(str::to_owned)
}

/// Reads a device of the other home's API (`Device`).
pub fn shown_of(link: &str, b: &Value) -> Option<Shown> {
    let remote = text(b, "id")?;
    let kind = text(b, "kind").filter(|k| k != "other");
    let mut parts = Vec::new();
    for p in b.get("parts")?.as_array()? {
        let id = text(p, "id")?;
        let caps: Vec<PartCapability> = p
            .get("capabilities")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|c| serde_json::from_value::<PartCapability>(c.clone()).ok())
                    .collect()
            })
            .unwrap_or_default();
        let part_kind = text(p, "kind").filter(|k| Some(k) != kind.as_ref() && k != "other");
        parts.push(Part::new(id, caps).kind(part_kind));
    }
    if parts.is_empty() {
        return None;
    }
    Some(Shown {
        link: link.to_owned(),
        remote,
        kind,
        maker: text(b, "maker"),
        model: text(b, "model"),
        model_id: text(b, "model_id"),
        parts,
    })
}

/// The device as this module reports it; `name` only when it is first shown.
pub fn device(s: &Shown, availability: Availability, name: Option<&str>) -> Device {
    Device::new(
        device_id(&s.link, &s.remote),
        vec![Identifier::new("vendor", format!("homesm:{}", s.remote))],
        availability,
        s.parts.clone(),
    )
    .kind(s.kind.clone())
    .maker(s.maker.clone())
    .model(s.model.clone())
    .model_id(s.model_id.clone())
    .network(s.link.clone())
    .suggested_name(name.map(str::to_owned))
}

/// Whether the other home says the device answers.
pub fn available(b: &Value) -> Availability {
    match b.get("availability").and_then(Value::as_str) {
        Some("online") => Availability::Online,
        Some("offline") => Availability::Offline,
        _ => Availability::Unknown,
    }
}

/// What arrived on a `values:<device>` topic: a reading, or an event.
pub enum Item {
    Reading(Reading),
    Event(Event),
}

/// Reads one entry of a `values:` topic of the other home as this
/// module's, for the device `id` here.
pub fn item(id: &str, v: &Value) -> Option<Item> {
    let part = text(v, "part")?;
    let capability = text(v, "capability")?;
    let at = text(v, "at").and_then(|t| parse_rfc3339(&t));
    if let Some(event) = text(v, "event") {
        let data: Option<BTreeMap<String, Data>> =
            v.get("data").and_then(|d| serde_json::from_value(d.clone()).ok());
        let mut e = Event::new(id, part, capability, event).data(data);
        if let Some(t) = at {
            e = e.at(t);
        }
        return Some(Item::Event(e));
    }
    let value = text(v, "value")?;
    let data: Data = serde_json::from_value(v.get("data")?.clone()).ok()?;
    let quality: Quality = v
        .get("quality")
        .and_then(|q| serde_json::from_value(q.clone()).ok())
        .unwrap_or(Quality::Fresh);
    let mut r = Reading::new(id, part, capability, value, data).quality(quality);
    if let Some(t) = at {
        r = r.at(t);
    }
    Some(Item::Reading(r))
}

/// The state of an operation of the other home.
pub fn op_state(v: &Value) -> Option<OpState> {
    serde_json::from_value(v.get("state")?.clone()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_device_of_another_home() {
        let b = json!({
            "id": "d_hall", "name": "Hall switch", "kind": "light", "module": "sim",
            "availability": "online", "maker": "IKEA", "model": "TRÅDFRI bulb",
            "parts": [
                { "id": "main", "kind": "light", "name": "Hall switch", "capabilities": [
                    { "capability": "onoff", "values": ["on"] },
                    { "capability": "level", "values": ["level"], "limits": { "level": { "min": 1, "max": 100 } } }
                ] },
                { "id": "battery", "kind": "sensor", "capabilities": [ { "capability": "battery", "values": ["level", "low"] } ] }
            ]
        });
        let s = shown_of("l_abcdefgh", &b).unwrap();
        assert_eq!(s.remote, "d_hall");
        assert_eq!(s.kind.as_deref(), Some("light"));
        assert_eq!(s.parts.len(), 2);
        assert_eq!(s.parts[0].kind, None, "the device's kind is not repeated");
        assert_eq!(s.parts[1].kind.as_deref(), Some("sensor"));
        assert_eq!(s.parts[0].capabilities[1].limits["level"].max, Some(100.0));
        let d = device(&s, available(&b), Some("Hall switch"));
        assert_eq!(d.device, "l_abcdefgh.d_hall");
        assert_eq!(d.network.as_deref(), Some("l_abcdefgh"));
        assert_eq!(d.suggested_name.as_deref(), Some("Hall switch"));
        assert_eq!(d.availability, Availability::Online);
        // What is kept says what it is, not what it is called.
        let kept = serde_json::to_string(&s).unwrap();
        assert!(!kept.contains("Hall switch"), "{kept}");
    }

    #[test]
    fn readings_and_events() {
        let r = json!({ "device": "d_hall", "part": "main", "capability": "onoff", "value": "on",
            "data": true, "quality": "fresh", "at": "2026-11-08T10:00:00.000Z" });
        let Some(Item::Reading(r)) = item("l_x.d_hall", &r) else {
            panic!()
        };
        assert_eq!(
            (r.device.as_str(), r.data.clone()),
            ("l_x.d_hall", Data::Bool(true))
        );
        assert_eq!(r.at, parse_rfc3339("2026-11-08T10:00:00.000Z").unwrap());
        let e = json!({ "device": "d_b", "part": "main", "capability": "push_button", "event": "pressed",
            "data": { "count": 2 }, "at": "2026-11-08T10:00:00.000Z" });
        let Some(Item::Event(e)) = item("l_x.d_b", &e) else {
            panic!()
        };
        assert_eq!(e.event, "pressed");
        assert_eq!(
            op_state(&json!({ "state": "confirmed" })),
            Some(OpState::Confirmed)
        );
    }
}
