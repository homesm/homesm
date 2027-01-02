//! A FRITZ!Box and what it knows, as HomeSM sees them: the box itself (a
//! router with its line, its running time, its guest Wi-Fi and a restart),
//! the hosts a person follows as presence, and each FRITZ!SmartHome
//! device by its AIN.

use homesm_base::Data;
use homesm_protocol::{Availability, Device, Identifier, Limits, Part, PartCapability, Versions};
use serde::{Deserialize, Serialize};

use crate::aha::{self, AhaDevice, bit};

pub const MAIN: &str = "main";
pub const GUEST: &str = "guest_wifi";
pub const WINDOW: &str = "window";

/// The box's id: `fritz_box_` and its serial number.
pub fn box_id(serial: &str) -> Option<String> {
    let s: String = serial
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(24)
        .collect::<String>()
        .to_ascii_lowercase();
    (!s.is_empty()).then(|| format!("fritz_box_{s}"))
}

pub fn host_id(mac: &str) -> String {
    format!("fritz_host_{mac}")
}

/// A smart home device's id from its AIN: `08761 0114116` is
/// `fritz_dect_087610114116`, the unit `14276 0503450-1` is
/// `fritz_dect_142760503450_1`.
pub fn dect_id(ain: &str) -> String {
    let s: String = ain
        .chars()
        .filter_map(|c| match c {
            '0'..='9' | 'a'..='z' => Some(c),
            'A'..='Z' => Some(c.to_ascii_lowercase()),
            '-' | '_' => Some('_'),
            _ => None,
        })
        .take(40)
        .collect();
    format!("fritz_dect_{s}")
}

/// What the box is, kept so that it is described the same while it cannot
/// be reached.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub firmware: String,
    /// It reaches the internet itself (it has WANCommonInterfaceConfig).
    #[serde(default)]
    pub line: bool,
    /// The guest Wi-Fi's service, where the box has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guest: Option<String>,
}

pub fn describe_box(id: &str, serial: &str, p: &Profile, availability: Availability) -> Device {
    let mut caps = Vec::new();
    if p.line {
        caps.push(PartCapability::new("internet_line").with_values(&["download_rate", "upload_rate"]));
    }
    caps.push(PartCapability::new("uptime"));
    caps.push(PartCapability::new("restart"));
    let mut parts = vec![Part::new(MAIN, caps).kind("router")];
    if p.guest.is_some() {
        parts.push(Part::new(GUEST, vec![PartCapability::new("onoff")]).label("Guest Wi-Fi"));
    }
    Device::new(id, vec![Identifier::new("serial", serial)], availability, parts)
        .maker("AVM")
        .model((!p.model.is_empty()).then(|| p.model.clone()))
        .versions((!p.firmware.is_empty()).then(|| Versions::new().software(p.firmware.clone())))
        .kind("router")
        .suggested_name((!p.model.is_empty()).then(|| p.model.clone()))
}

pub fn describe_host(id: &str, mac: &str, name: &str, via: &str) -> Device {
    Device::new(
        id,
        vec![Identifier::new("mac", crate::tr064::mac_colons(mac))],
        Availability::Online,
        vec![Part::new(
            MAIN,
            vec![PartCapability::new("presence").with_values(&["away_after"])],
        )],
    )
    .kind("phone")
    .via(via)
    .suggested_name((!name.is_empty()).then(|| name.to_owned()))
}

/// A smart home device as the box listed it, kept so that it is described
/// the same while it is out of reach.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dect {
    pub ain: String,
    pub bits: u32,
    #[serde(default)]
    pub product: String,
    #[serde(default)]
    pub maker: String,
    #[serde(default)]
    pub firmware: String,
    #[serde(default)]
    pub name: String,
    /// Each button's identifier and name.
    #[serde(default)]
    pub buttons: Vec<(String, String)>,
    #[serde(default)]
    pub battery: bool,
    #[serde(default)]
    pub window: bool,
}

impl Dect {
    pub fn of(d: &AhaDevice) -> Dect {
        Dect {
            ain: d.ain.clone(),
            bits: d.bits,
            product: d.product.clone(),
            maker: d.maker.clone(),
            firmware: d.firmware.clone(),
            name: d.name.clone(),
            buttons: d
                .buttons
                .iter()
                .map(|b| (b.identifier.clone(), b.name.clone()))
                .collect(),
            battery: d.battery.is_some() || d.battery_low.is_some(),
            window: d.hkr.as_ref().is_some_and(|h| h.window_open.is_some()),
        }
    }

    pub fn has(&self, b: u32) -> bool {
        self.bits & b != 0
    }

    /// What it is, from what it can do; `None` for a device this module has
    /// nothing to offer for (a repeater without a thermometer).
    pub fn kind(&self) -> Option<&'static str> {
        Some(if self.has(bit::RADIATOR) {
            "radiator_valve"
        } else if self.has(bit::BLIND) {
            "blind"
        } else if self.has(bit::LIGHT) {
            "light"
        } else if self.has(bit::SOCKET) || self.has(bit::SWITCHABLE) {
            "plug"
        } else if self.has(bit::BUTTON) {
            "remote"
        } else if self.has(bit::ALARM) {
            "contact_sensor"
        } else if self.has(bit::TEMPERATURE) || self.has(bit::HUMIDITY) {
            "climate_sensor"
        } else {
            return None;
        })
    }

    /// A button's part: `button_1` onwards, in the box's order.
    pub fn button_part(i: usize) -> String {
        format!("button_{}", i + 1)
    }
}

/// The device as the protocol describes it, or `None` when this module has
/// nothing to offer for it.
pub fn describe_dect(d: &Dect, via: &str) -> Option<Device> {
    let kind = d.kind()?;
    let mut caps = Vec::new();
    match kind {
        "radiator_valve" => caps.push(
            PartCapability::new("thermostat")
                .with_limit("setpoint", Limits::range(8.0, 28.0).step(0.5))
                .with_limit(
                    "mode",
                    Limits::new().options(vec!["off".to_owned(), "heat".to_owned()]),
                ),
        ),
        "blind" => caps.push(
            PartCapability::new("window_covering")
                .with_values(&["position"])
                .with_features(&["position"]),
        ),
        "light" => {
            caps.push(PartCapability::new("onoff"));
            if d.has(bit::LEVEL) {
                caps.push(PartCapability::new("level"));
            }
        }
        "plug" => caps.push(PartCapability::new("onoff")),
        "contact_sensor" => caps.push(PartCapability::new("contact")),
        _ => {}
    }
    if d.has(bit::ENERGY) {
        caps.push(PartCapability::new("power_measurement").with_values(&["voltage"]));
        caps.push(PartCapability::new("energy_meter"));
    }
    if d.has(bit::TEMPERATURE) || d.has(bit::RADIATOR) {
        caps.push(PartCapability::new("temperature_measurement"));
    }
    if d.has(bit::HUMIDITY) {
        caps.push(PartCapability::new("humidity_measurement"));
    }
    if d.battery {
        caps.push(PartCapability::new("battery").with_values(&["level", "low"]));
    }
    let mut parts = vec![Part::new(MAIN, caps).kind(kind)];
    if d.window {
        parts.push(Part::new(WINDOW, vec![PartCapability::new("contact")]).label("Window open"));
    }
    if d.has(bit::BUTTON) {
        for (i, (_, name)) in d.buttons.iter().enumerate() {
            parts.push(
                Part::new(Dect::button_part(i), vec![PartCapability::new("button")])
                    .label((!name.is_empty()).then(|| button_label(name, &d.name))),
            );
        }
    }
    // A maker's number (`0x37c4`, a HAN-FUN device's) says nothing to people.
    let maker = (!d.maker.is_empty() && !d.maker.starts_with("0x")).then(|| d.maker.clone());
    Some(
        Device::new(
            dect_id(&d.ain),
            vec![Identifier::new("vendor", format!("fritz:ain:{}", d.ain))],
            Availability::Unknown,
            parts,
        )
        .maker(maker)
        .model((!d.product.is_empty()).then(|| d.product.clone()))
        .versions(
            (!d.firmware.is_empty() && d.firmware != "0.0")
                .then(|| Versions::new().software(d.firmware.clone())),
        )
        .kind(kind)
        .via(via)
        .suggested_name((!d.name.is_empty()).then(|| d.name.clone())),
    )
}

/// A button's own words: the box names it after its device, `Hall
/// buttons: Top right`, and the part is labelled `Top right`.
fn button_label(name: &str, device: &str) -> String {
    name.strip_prefix(device)
        .and_then(|r| r.strip_prefix(':'))
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .unwrap_or(name)
        .to_owned()
}

/// One value to report.
pub type Value = (String, &'static str, &'static str, Data);

fn opt(v: Option<f64>) -> Data {
    v.map_or(Data::Null, Data::Number)
}

/// What a smart home device reports now. A value it left empty is
/// `Data::Null`: unavailable.
pub fn dect_values(d: &AhaDevice, known: &Dect) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut put = |part: &str, cap: &'static str, value: &'static str, data: Data| {
        out.push((part.to_owned(), cap, value, data));
    };
    let kind = known.kind();
    match kind {
        Some("plug") | Some("light") => {
            let on = d.switch_on.or(d.simple_on);
            put(MAIN, "onoff", "on", on.map_or(Data::Null, Data::Bool));
        }
        _ => {}
    }
    if kind == Some("light") && known.has(bit::LEVEL) {
        put(MAIN, "level", "level", opt(d.level));
    }
    if kind == Some("blind") {
        put(
            MAIN,
            "window_covering",
            "position",
            opt(d.level.map(|l| 100.0 - l)),
        );
    }
    if kind == Some("contact_sensor") {
        put(MAIN, "contact", "open", d.alert.map_or(Data::Null, Data::Bool));
    }
    if let Some(h) = &d.hkr {
        let mode = match h.tsoll {
            Some(aha::HKR_OFF) => Data::Text("off".into()),
            // Fully open (`HKR_ON`) or a temperature: it heats.
            Some(_) => Data::Text("heat".into()),
            None => Data::Null,
        };
        put(MAIN, "thermostat", "mode", mode);
        if let Some(c) = h.tsoll.and_then(aha::celsius) {
            put(MAIN, "thermostat", "setpoint", Data::Number(c));
        }
        if known.window {
            put(
                WINDOW,
                "contact",
                "open",
                h.window_open.map_or(Data::Null, Data::Bool),
            );
        }
    }
    if known.has(bit::ENERGY) {
        put(MAIN, "power_measurement", "power", opt(d.power_w));
        put(MAIN, "power_measurement", "voltage", opt(d.voltage_v));
        put(MAIN, "energy_meter", "imported", opt(d.energy_wh));
    }
    if known.has(bit::TEMPERATURE) || known.has(bit::RADIATOR) {
        let t = d
            .temperature
            .or_else(|| d.hkr.as_ref().and_then(|h| h.tist).and_then(aha::celsius));
        put(MAIN, "temperature_measurement", "temperature", opt(t));
    }
    if known.has(bit::HUMIDITY) {
        put(MAIN, "humidity_measurement", "humidity", opt(d.humidity));
    }
    if known.battery {
        put(MAIN, "battery", "level", opt(d.battery));
        put(
            MAIN,
            "battery",
            "low",
            d.battery_low.map_or(Data::Null, Data::Bool),
        );
    }
    out
}

/// The line's state in the catalogue's words, from `PhysicalLinkStatus`.
pub fn line_state(s: &str) -> &'static str {
    match s.trim() {
        "Up" => "up",
        "Initializing" | "Training" | "Synchronizing" => "starting",
        _ => "down",
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn list() -> Vec<AhaDevice> {
        aha::devices(include_str!("../tests/fixtures/devicelist.xml")).unwrap()
    }

    #[test]
    fn ids_are_stable() {
        assert_eq!(box_id("1CED6F123411").unwrap(), "fritz_box_1ced6f123411");
        assert!(box_id("--").is_none());
        assert_eq!(dect_id("08761 0114116"), "fritz_dect_087610114116");
        assert_eq!(dect_id("14276 0503450-1"), "fritz_dect_142760503450_1");
    }

    #[test]
    fn devices_have_the_parts_they_can_fill() {
        let l = list();
        let kinds: Vec<_> = l.iter().map(|d| Dect::of(d).kind()).collect();
        assert_eq!(
            kinds,
            [
                Some("plug"),
                Some("radiator_valve"),
                Some("remote"),
                Some("blind"),
                Some("light"),
                Some("contact_sensor"),
                Some("plug")
            ]
        );
        let valve = describe_dect(&Dect::of(&l[1]), "fritz_box_1").unwrap();
        let caps: Vec<_> = valve.parts[0]
            .capabilities
            .iter()
            .map(|c| c.capability.as_str())
            .collect();
        assert_eq!(caps, ["thermostat", "temperature_measurement", "battery"]);
        assert_eq!(valve.parts[1].part, WINDOW);
        let remote = describe_dect(&Dect::of(&l[2]), "fritz_box_1").unwrap();
        assert_eq!(remote.parts.len(), 5);
        assert_eq!(remote.parts[1].label.as_deref(), Some("Top right"));
        let blind = describe_dect(&Dect::of(&l[3]), "fritz_box_1").unwrap();
        assert_eq!(blind.maker, None);
        assert_eq!(blind.versions, None);
    }

    #[test]
    fn values_follow_the_list() {
        let l = list();
        let v = dect_values(&l[0], &Dect::of(&l[0]));
        let get = |v: &[Value], cap: &str, value: &str| {
            v.iter().find(|x| x.1 == cap && x.2 == value).map(|x| x.3.clone())
        };
        assert_eq!(get(&v, "onoff", "on"), Some(Data::Bool(true)));
        assert_eq!(get(&v, "power_measurement", "power"), Some(Data::Number(1.673)));
        assert_eq!(get(&v, "energy_meter", "imported"), Some(Data::Number(5182.0)));
        let v = dect_values(&l[1], &Dect::of(&l[1]));
        assert_eq!(get(&v, "thermostat", "setpoint"), Some(Data::Number(22.0)));
        assert_eq!(get(&v, "thermostat", "mode"), Some(Data::Text("heat".into())));
        assert_eq!(
            get(&v, "temperature_measurement", "temperature"),
            Some(Data::Number(21.0))
        );
        let v = dect_values(&l[3], &Dect::of(&l[3]));
        assert_eq!(get(&v, "window_covering", "position"), Some(Data::Number(75.0)));
        let v = dect_values(&l[6], &Dect::of(&l[6]));
        assert_eq!(get(&v, "onoff", "on"), Some(Data::Null));
        assert_eq!(line_state("Up"), "up");
        assert_eq!(line_state("Training"), "starting");
        assert_eq!(line_state("Unavailable"), "down");
    }
}
