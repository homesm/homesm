//! An SLZB device as HomeSM sees it: what SLZB-OS's API v3 resources say,
//! kept as [`Seen`] so that the device is described the same while it
//! cannot be reached, turned into the device and its radios' devices with
//! their parts and capabilities, and into readings
//! (`docs/modules/smlight.md`, "The devices").
//!
//! Nothing here knows a model: every part and value comes from what the
//! device reports, and a resource a model lacks (404) is left out.

use std::collections::{BTreeMap, HashMap};

use homesm_base::Data;
use homesm_protocol::{
    Availability, Device, Firmware, FirmwareRequired, Identifier, Part, PartCapability, Versions,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Radios kept per device, at most (API v3 numbers them 0 to 2).
pub const MAX_RADIOS: usize = 3;
/// Characters kept of a text the device names (its name, model, a chip).
const MAX_TEXT: usize = 60;

/// The resources the module subscribes to on every SLZB device.
pub const ALWAYS: [&str; 8] = [
    "system",
    "network",
    "internet",
    "radios",
    "radioflash",
    "ota",
    "leds",
    "updates",
];

/// Twelve lower-case hexadecimal digits of a hardware address written any way.
pub fn mac12(s: &str) -> Option<String> {
    let hex: String = s
        .chars()
        .filter(char::is_ascii_hexdigit)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    (hex.len() == 12 && hex != "000000000000").then_some(hex)
}

/// `58:e6:c5:12:34:56` from `58e6c5123456`.
pub fn colons(mac: &str) -> String {
    mac.as_bytes()
        .chunks(2)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect::<Vec<_>>()
        .join(":")
}

pub fn device_id(mac: &str) -> String {
    format!("slzb_{mac}")
}

/// A radio's device: the device's id, `_r` and the radio's number, 1 to 3.
pub fn radio_id(device: &str, n: u8) -> String {
    format!("{device}_r{n}")
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().chars().take(MAX_TEXT).collect()
}

/// A radio as it was last seen.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RadioSeen {
    /// As API v3 numbers it, 0 to 2; the device numbers it one more.
    pub idx: u8,
    pub chip: String,
    pub family: String,
    pub mode: String,
    /// `fw.version`, the firmware's date; `None` when not known.
    #[serde(default)]
    pub fw: Option<u64>,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub baud: Option<u64>,
}

impl RadioSeen {
    pub fn number(&self) -> u8 {
        self.idx + 1
    }
    /// Whether a program reaches the radio over its own port in its mode.
    pub fn has_port(&self) -> bool {
        !matches!(self.mode.as_str(), "zigbee_hub" | "thread_br")
    }
}

/// What an SLZB device was when last seen.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seen {
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub name: String,
    /// SLZB-OS's version, `v3.4.5`.
    #[serde(default)]
    pub fw: String,
    #[serde(default)]
    pub hw_rev: Option<i64>,
    #[serde(default)]
    pub dev_type: Option<i64>,
    /// An ESP32-S3 (`system.flags.u`): the U models, the MR U models, the Ultima.
    #[serde(default)]
    pub s3: bool,
    #[serde(default)]
    pub ultima: bool,
    #[serde(default)]
    pub lte: bool,
    #[serde(default)]
    pub temp: bool,
    #[serde(default)]
    pub storage: bool,
    /// It is on Wi-Fi now (`network.mode`): its signal is shown.
    #[serde(default)]
    pub wifi: bool,
    #[serde(default)]
    pub internet: bool,
    #[serde(default)]
    pub leds: bool,
    #[serde(default)]
    pub night: bool,
    #[serde(default)]
    pub radios: Vec<RadioSeen>,
}

/// The resources read and pushed, merged as they change.
#[derive(Debug, Clone, Default)]
pub struct Resources {
    map: HashMap<String, Value>,
}

/// Merges a pushed change into a resource: objects field by field, `null`
/// and everything else replaced.
pub fn merge(into: &mut Value, change: &Value) {
    match (into, change) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in b {
                match a.get_mut(k) {
                    Some(old) if old.is_object() && v.is_object() => merge(old, v),
                    _ => {
                        a.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        (into, change) => *into = change.clone(),
    }
}

impl Resources {
    pub fn get(&self, name: &str) -> &Value {
        self.map.get(name).unwrap_or(&Value::Null)
    }
    pub fn has(&self, name: &str) -> bool {
        self.map.contains_key(name)
    }
    pub fn set(&mut self, name: &str, v: Value) {
        self.map.insert(name.to_owned(), v);
    }
    /// A pushed change of a resource the module follows.
    pub fn apply(&mut self, name: &str, d: &Value) {
        match self.map.get_mut(name) {
            Some(old) => merge(old, d),
            None => {
                self.map.insert(name.to_owned(), d.clone());
            }
        }
    }

    /// The resources to follow beside [`ALWAYS`]: `lte` on a device with the
    /// add-on's slot, `zhb` and `otbr` while a radio runs the device's own
    /// Zigbee network or its Thread border router.
    pub fn extra(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.get("system")["flags"]["lte"].as_bool() == Some(true) {
            out.push("lte");
        }
        let modes: Vec<&str> = self.get("radios")["radios"]
            .as_array()
            .map(|a| a.iter().filter_map(|r| r["mode"].as_str()).collect())
            .unwrap_or_default();
        if modes.contains(&"zigbee_hub") {
            out.push("zhb");
        }
        if modes.contains(&"thread_br") {
            out.push("otbr");
        }
        out
    }

    /// The hardware address of the chip, the one its announcement names as
    /// `mac` and `/ha_info` as `MAC`: the Wi-Fi interface's, which API v3
    /// lists with Wi-Fi off too.
    pub fn chip_mac(&self) -> Option<String> {
        self.get("network")["status"]["wifi"]["mac"]
            .as_str()
            .and_then(mac12)
    }

    /// What the device is, from what it reported.
    pub fn seen(&self) -> Seen {
        let s = self.get("system");
        let n = self.get("network");
        let leds = self.get("leds");
        let radios = self.get("radios")["radios"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|r| {
                        let idx = u8::try_from(r["idx"].as_u64()?).ok().filter(|i| *i < 3)?;
                        Some(RadioSeen {
                            idx,
                            chip: text(&r["chip"]),
                            family: text(&r["family"]),
                            mode: text(&r["mode"]),
                            fw: r["fw"]["version"].as_u64().filter(|v| *v > 0),
                            port: r["port"].as_u64().and_then(|p| u16::try_from(p).ok()),
                            baud: r["baud"].as_u64(),
                        })
                    })
                    .take(MAX_RADIOS)
                    .collect()
            })
            .unwrap_or_default();
        let modes = n["modes"].as_array();
        Seen {
            model: text(&s["model"]),
            name: text(&s["name"]),
            fw: text(&s["fw"]),
            hw_rev: s["hwRev"].as_i64(),
            dev_type: s["devType"].as_i64(),
            s3: s["flags"]["u"].as_bool() == Some(true)
                || s["chip"]["model"].as_str().is_some_and(|m| m.contains("S3")),
            ultima: s["flags"]["ult"].as_bool() == Some(true),
            lte: s["flags"]["lte"].as_bool() == Some(true),
            temp: s["temp"].is_number(),
            storage: s["mem"]["fs"]["total"].is_number(),
            wifi: n["mode"] == "wifi" && modes.is_none_or(|m| m.iter().any(|x| x == "wifi")),
            internet: self.has("internet"),
            leds: leds["disabled"].is_boolean(),
            night: leds["nightMode"]["enabled"].is_boolean(),
            radios,
        }
    }
}

/// The values of each part's capabilities, as the device reports them.
pub type Values = Vec<(String, &'static str, &'static str, Data)>;

fn role(mode: &str) -> &'static str {
    match mode {
        "coordinator" => "zigbee_coordinator",
        "router" => "zigbee_router",
        "zigbee_hub" => "zigbee_hub",
        "thread_rcp" => "thread_radio",
        "thread_br" => "thread_border_router",
        "zwave_eu" | "zwave_us" | "zwave_anz" => "zwave_controller",
        _ => "other",
    }
}

fn maker(family: &str) -> Option<&'static str> {
    match family {
        "efr32" | "zwave" => Some("Silicon Labs"),
        "cc26" => Some("Texas Instruments"),
        _ => None,
    }
}

/// The device and its radios' devices.
pub struct Described {
    pub main: Device,
    pub radios: Vec<Device>,
}

/// Describes a device from what it was last seen as.
pub fn describe(
    id: &str,
    mac: &str,
    seen: &Seen,
    availability: Availability,
    radio_availability: &dyn Fn(u8) -> Availability,
    firmware: &BTreeMap<String, Firmware>,
    required: Option<&FirmwareRequired>,
) -> Described {
    let mut caps = Vec::new();
    if seen.temp {
        caps.push(PartCapability::new("temperature_measurement"));
    }
    caps.push(PartCapability::new("memory").with_values(&["total", "usage"]));
    if seen.storage {
        caps.push(PartCapability::new("storage").with_values(&["used", "total", "usage"]));
    }
    caps.push(PartCapability::new("uptime"));
    caps.push(PartCapability::new("network_link").with_values(&["speed", "address"]));
    if seen.wifi {
        caps.push(PartCapability::new("signal").with_values(&["strength"]));
    }
    if seen.internet {
        caps.push(PartCapability::new("internet_connection"));
    }
    caps.push(PartCapability::new("restart"));
    let label = (!seen.name.is_empty()).then(|| seen.name.clone());
    let mut parts = vec![Part::new("main", caps).label(label)];
    if seen.leds {
        parts.push(Part::new("leds", vec![PartCapability::new("onoff")]).label("LEDs"));
    }
    if seen.night {
        parts.push(Part::new("night_mode", vec![PartCapability::new("onoff")]).label("LED night mode"));
    }
    let versions = Versions::new()
        .software((!seen.fw.is_empty()).then(|| seen.fw.clone()))
        .hardware(seen.hw_rev.map(|h| h.to_string()));
    // A device too old is not updated through HomeSM: API v3 installs.
    let main = Device::new(id, vec![Identifier::new("mac", colons(mac))], availability, parts)
        .maker("SMLIGHT")
        .model((!seen.model.is_empty()).then(|| seen.model.clone()))
        .versions(versions)
        .kind("computer")
        .firmware(match required {
            Some(_) => None,
            None => Some(firmware.get(id).cloned().unwrap_or_default()),
        })
        .firmware_required(required.cloned());
    let name = if seen.name.is_empty() {
        seen.model.as_str()
    } else {
        seen.name.as_str()
    };
    let radios = seen
        .radios
        .iter()
        .map(|r| {
            let rid = radio_id(id, r.number());
            let mut values = vec!["in_use", "address"];
            if !r.has_port() {
                values.clear();
            }
            let parts = vec![Part::new(
                "main",
                vec![
                    PartCapability::new("network_radio").with_values(&values),
                    PartCapability::new("restart"),
                ],
            )];
            let a = match required {
                Some(_) => Availability::Offline,
                None => radio_availability(r.idx),
            };
            Device::new(
                rid.clone(),
                vec![Identifier::new(
                    "vendor",
                    format!("slzb:{mac}:radio{}", r.number()),
                )],
                a,
                parts,
            )
            .maker(maker(&r.family))
            .model((!r.chip.is_empty()).then(|| format!("{} radio", r.chip)))
            .versions(Versions::new().software(r.fw.map(|f| f.to_string())))
            .kind("other")
            .via(id)
            .part_of(id)
            .suggested_name((!name.is_empty()).then(|| format!("{name} radio {}", r.number())))
            .firmware(match required {
                Some(_) => None,
                None => Some(firmware.get(&rid).cloned().unwrap_or_default()),
            })
        })
        .collect();
    Described { main, radios }
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64().filter(|n| n.is_finite())
}

fn percent(used: f64, total: f64) -> Option<f64> {
    (total > 0.0).then(|| (used / total * 100.0).round().clamp(0.0, 100.0))
}

/// The readings of the main part from `system`: temperature, memory and
/// storage (running time is the task's: it keeps it steady).
pub fn system_values(system: &Value, seen: &Seen) -> Values {
    let mut out: Values = Vec::new();
    let main = || "main".to_owned();
    if seen.temp
        && let Some(t) = num(&system["temp"])
    {
        out.push((main(), "temperature_measurement", "temperature", Data::Number(t)));
    }
    let ram = &system["mem"]["ram"];
    if let (Some(total), Some(free)) = (num(&ram["total"]), num(&ram["free"])) {
        let used = (total - free).max(0.0);
        out.push((main(), "memory", "used", Data::Number(used)));
        out.push((main(), "memory", "total", Data::Number(total)));
        if let Some(p) = percent(used, total) {
            out.push((main(), "memory", "usage", Data::Number(p)));
        }
    }
    let fs = &system["mem"]["fs"];
    if seen.storage
        && let (Some(total), Some(used)) = (num(&fs["total"]), num(&fs["used"]))
    {
        out.push((main(), "storage", "free", Data::Number((total - used).max(0.0))));
        out.push((main(), "storage", "used", Data::Number(used)));
        out.push((main(), "storage", "total", Data::Number(total)));
        if let Some(p) = percent(used, total) {
            out.push((main(), "storage", "usage", Data::Number(p)));
        }
    }
    out
}

/// The connection in use: its medium, speed and address, and the Wi-Fi's
/// signal on Wi-Fi.
pub fn network_values(network: &Value, lte: &Value, seen: &Seen) -> Values {
    let mut out: Values = Vec::new();
    let st = &network["status"];
    let mobile = lte["primary"].as_bool() == Some(true) && lte["status"]["state"] == "connected";
    let mode = network["mode"].as_str().unwrap_or_default();
    let (medium, address) = if mobile {
        ("mobile", lte["status"]["ip"].as_str())
    } else {
        match mode {
            "ethernet" => ("ethernet", st["ethernet"]["ip"].as_str()),
            "wifi" => ("wifi", st["wifi"]["ip"].as_str()),
            "usb" => ("usb", None),
            "" => return out,
            _ => ("other", None),
        }
    };
    out.push(("main".into(), "network_link", "medium", Data::Text(medium.into())));
    if medium == "ethernet"
        && let Some(mbit) = num(&st["ethernet"]["speed"]).filter(|s| *s > 0.0)
    {
        out.push((
            "main".into(),
            "network_link",
            "speed",
            Data::Number(mbit * 1_000_000.0),
        ));
    }
    if let Some(a) = address.filter(|a| !a.is_empty()) {
        out.push(("main".into(), "network_link", "address", Data::Text(a.into())));
    }
    if seen.wifi
        && medium == "wifi"
        && let Some(rssi) = num(&st["wifi"]["rssi"])
    {
        out.push(("main".into(), "signal", "strength", Data::Number(rssi)));
    }
    out
}

/// `internet.state`: `ok` connected, `none` disconnected; `checking`
/// connecting only while no state is known (`known`), so that a look-up
/// does not write two changes; `unknown` gives no reading.
pub fn internet_values(internet: &Value, known: bool) -> Values {
    let state = match internet["state"].as_str() {
        Some("ok") => "connected",
        Some("none") => "disconnected",
        Some("checking") if !known => "connecting",
        _ => return Vec::new(),
    };
    vec![(
        "main".into(),
        "internet_connection",
        "state",
        Data::Text(state.into()),
    )]
}

/// The LEDs (`disabled`, the other way round) and the night mode.
pub fn led_values(leds: &Value) -> Values {
    let mut out: Values = Vec::new();
    if let Some(d) = leds["disabled"].as_bool() {
        out.push(("leds".into(), "onoff", "on", Data::Bool(!d)));
    }
    if let Some(e) = leds["nightMode"]["enabled"].as_bool() {
        out.push(("night_mode".into(), "onoff", "on", Data::Bool(e)));
    }
    out
}

/// Each radio's values, by its number: its role, whether a program holds
/// its port, and where that port is.
pub fn radio_values(radios: &Value, host: &str) -> Vec<(u8, Values)> {
    let Some(list) = radios["radios"].as_array() else {
        return Vec::new();
    };
    list.iter()
        .take(MAX_RADIOS)
        .filter_map(|r| {
            let idx = u8::try_from(r["idx"].as_u64()?).ok().filter(|i| *i < 3)?;
            let mode = r["mode"].as_str().unwrap_or("unknown");
            let mut v: Values = vec![(
                "main".into(),
                "network_radio",
                "role",
                Data::Text(role(mode).into()),
            )];
            let with_port = !matches!(mode, "zigbee_hub" | "thread_br");
            if with_port {
                if let Some(c) = r["socket"]["clients"].as_u64() {
                    v.push(("main".into(), "network_radio", "in_use", Data::Bool(c > 0)));
                }
                if let Some(p) = r["port"].as_u64() {
                    v.push((
                        "main".into(),
                        "network_radio",
                        "address",
                        Data::Text(format!("tcp://{host}:{p}")),
                    ));
                }
            }
            Some((idx + 1, v))
        })
        .collect()
}

/// Whether the device says that a radio does not answer: its Zigbee
/// network (`zhb.status` `nwk_error`) or its Thread border router
/// (`otbr.status` `radio_reset_failed`, `runtime_error`).
pub fn radio_down(res: &Resources, idx: u8) -> bool {
    let radios = res.get("radios")["radios"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mode = radios
        .iter()
        .find(|r| r["idx"].as_u64() == Some(u64::from(idx)))
        .and_then(|r| r["mode"].as_str())
        .unwrap_or_default()
        .to_owned();
    match mode.as_str() {
        "zigbee_hub" => {
            let z = res.get("zhb");
            z["status"] == "nwk_error" && z["radio"].as_i64().is_none_or(|r| r == i64::from(idx))
        }
        "thread_br" => matches!(
            res.get("otbr")["status"].as_str(),
            Some("radio_reset_failed" | "runtime_error")
        ),
        _ => false,
    }
}

/// A change to the LEDs, as `PATCH /api/v3/leds` takes it.
pub fn leds_patch(part: &str, on: bool, leds: &Value) -> Option<Value> {
    match part {
        "leds" => Some(serde_json::json!({ "disabled": !on })),
        "night_mode" => {
            let n = &leds["nightMode"];
            let mut m = Map::new();
            m.insert("enabled".into(), Value::Bool(on));
            if let Some(s) = n["start"].as_u64() {
                m.insert("start".into(), s.into());
            }
            if let Some(e) = n["end"].as_u64() {
                m.insert("end".into(), e.into());
            }
            Some(serde_json::json!({ "nightMode": Value::Object(m) }))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;
    use serde_json::json;

    fn fixture(name: &str) -> Value {
        let path = format!(
            "{}/tests/fixtures/ultima3/{name}.json",
            env!("CARGO_MANIFEST_DIR")
        );
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn ultima3() -> Resources {
        let mut r = Resources::default();
        for n in [
            "system",
            "network",
            "internet",
            "radios",
            "radioflash",
            "ota",
            "leds",
            "updates",
            "lte",
        ] {
            r.set(n, fixture(n));
        }
        r
    }

    #[test]
    fn the_ultima3_is_described_from_what_it_reports() {
        let r = ultima3();
        assert_eq!(r.chip_mac().as_deref(), Some("58e6c5123456"));
        assert_eq!(r.extra(), vec!["lte"]);
        let seen = r.seen();
        assert_eq!(seen.model, "SLZB-Ultima3");
        assert_eq!(seen.fw, "v3.4.5.dev1");
        assert_eq!(seen.dev_type, Some(27));
        assert_eq!(seen.hw_rev, Some(104));
        assert!(seen.s3 && seen.ultima && seen.lte && seen.temp && seen.storage);
        assert!(!seen.wifi, "on Ethernet: no signal");
        assert!(seen.leds && seen.night);
        assert_eq!(seen.radios.len(), 2);
        assert_eq!(seen.radios[0].chip, "EFR32MG24");
        assert_eq!(seen.radios[0].mode, "thread_rcp");
        assert_eq!(seen.radios[0].fw, Some(20260601));
        assert_eq!(seen.radios[1].fw, None, "fw.version null is not known");
        let id = device_id("58e6c5123456");
        let d = describe(
            &id,
            "58e6c5123456",
            &seen,
            Availability::Online,
            &|_| Availability::Online,
            &BTreeMap::new(),
            None,
        );
        assert_eq!(d.main.device, "slzb_58e6c5123456");
        assert_eq!(d.main.identifiers[0].value, "58:e6:c5:12:34:56");
        assert_eq!(d.main.model.as_deref(), Some("SLZB-Ultima3"));
        assert_eq!(d.main.kind.as_deref(), Some("computer"));
        assert!(d.main.firmware.is_some());
        let parts: Vec<&str> = d.main.parts.iter().map(|p| p.part.as_str()).collect();
        assert_eq!(parts, ["main", "leds", "night_mode"]);
        let caps: Vec<&str> = d.main.parts[0]
            .capabilities
            .iter()
            .map(|c| c.capability.as_str())
            .collect();
        assert_eq!(
            caps,
            [
                "temperature_measurement",
                "memory",
                "storage",
                "uptime",
                "network_link",
                "internet_connection",
                "restart"
            ]
        );
        assert_eq!(d.radios.len(), 2);
        let r1 = &d.radios[0];
        assert_eq!(r1.device, "slzb_58e6c5123456_r1");
        assert_eq!(r1.maker.as_deref(), Some("Silicon Labs"));
        assert_eq!(r1.model.as_deref(), Some("EFR32MG24 radio"));
        assert_eq!(r1.via.as_deref(), Some("slzb_58e6c5123456"));
        assert_eq!(r1.part_of.as_deref(), Some("slzb_58e6c5123456"));
        assert_eq!(r1.suggested_name.as_deref(), Some("SLZB-Ultima3 radio 1"));
        assert_eq!(
            r1.versions.as_ref().unwrap().software.as_deref(),
            Some("20260601")
        );
        assert_eq!(r1.identifiers[0].value, "slzb:58e6c5123456:radio1");
        assert_eq!(d.radios[1].maker.as_deref(), Some("Texas Instruments"));
    }

    #[test]
    fn the_ultima3_values_are_read() {
        let r = ultima3();
        let seen = r.seen();
        let sys = system_values(r.get("system"), &seen);
        let get = |v: &Values, cap: &str, val: &str| {
            v.iter()
                .find(|(_, c, x, _)| *c == cap && *x == val)
                .map(|(_, _, _, d)| d.clone())
        };
        assert_eq!(
            get(&sys, "temperature_measurement", "temperature"),
            Some(Data::Number(37.0))
        );
        assert_eq!(get(&sys, "memory", "used"), Some(Data::Number(177_660.0)));
        assert_eq!(get(&sys, "memory", "usage"), Some(Data::Number(61.0)));
        assert_eq!(get(&sys, "storage", "free"), Some(Data::Number(3_346_432.0)));
        assert_eq!(get(&sys, "storage", "usage"), Some(Data::Number(5.0)));
        let net = network_values(r.get("network"), r.get("lte"), &seen);
        assert_eq!(
            get(&net, "network_link", "medium"),
            Some(Data::Text("ethernet".into()))
        );
        assert_eq!(get(&net, "network_link", "speed"), Some(Data::Number(100e6)));
        assert_eq!(
            get(&net, "network_link", "address"),
            Some(Data::Text("192.168.1.62".into()))
        );
        assert_eq!(get(&net, "signal", "strength"), None, "not on Wi-Fi");
        assert_eq!(
            internet_values(r.get("internet"), false)[0].3,
            Data::Text("connected".into())
        );
        let checking = json!({"state": "checking"});
        assert!(
            internet_values(&checking, true).is_empty(),
            "the last state stays"
        );
        assert_eq!(
            internet_values(&checking, false)[0].3,
            Data::Text("connecting".into())
        );
        let leds = led_values(r.get("leds"));
        assert_eq!(leds[0], ("leds".into(), "onoff", "on", Data::Bool(true)));
        assert_eq!(leds[1], ("night_mode".into(), "onoff", "on", Data::Bool(true)));
        let radios = radio_values(r.get("radios"), "192.168.1.62");
        assert_eq!(radios.len(), 2);
        let (n, v) = &radios[0];
        assert_eq!(*n, 1);
        assert_eq!(
            get(v, "network_radio", "role"),
            Some(Data::Text("thread_radio".into()))
        );
        assert_eq!(get(v, "network_radio", "in_use"), Some(Data::Bool(false)));
        assert_eq!(
            get(v, "network_radio", "address"),
            Some(Data::Text("tcp://192.168.1.62:6638".into()))
        );
        let (_, v) = &radios[1];
        assert_eq!(
            get(v, "network_radio", "role"),
            Some(Data::Text("zigbee_coordinator".into()))
        );
        assert_eq!(get(v, "network_radio", "in_use"), Some(Data::Bool(true)));
    }

    #[test]
    fn pushed_changes_are_merged() {
        let mut r = ultima3();
        r.apply("system", &json!({"temp": 39, "mem": {"ram": {"free": 100000}}}));
        let s = r.get("system");
        assert_eq!(s["temp"], 39);
        assert_eq!(s["mem"]["ram"]["free"], 100000);
        assert_eq!(s["mem"]["ram"]["total"], 292875, "the rest stays");
        r.apply("internet", &json!({"state": "none"}));
        assert_eq!(
            internet_values(r.get("internet"), false)[0].3,
            Data::Text("disconnected".into())
        );
        r.apply(
            "radios",
            &json!({"radios": [{"idx": 0, "mode": "thread_br", "socket": {"clients": null}}]}),
        );
        assert_eq!(r.extra(), vec!["lte", "otbr"], "arrays are replaced");
        r.set("otbr", json!({"status": "radio_reset_failed"}));
        assert!(radio_down(&r, 0));
        assert!(!radio_down(&r, 1));
        let v = radio_values(r.get("radios"), "h");
        assert_eq!(v[0].1.len(), 1, "a border router has no port");
    }

    #[test]
    fn a_device_without_radios_or_leds_is_described() {
        // An SLZB-U2L-Bridge: no radio, no LED groups beyond the service LEDs.
        let mut r = Resources::default();
        r.set(
            "system",
            json!({"model": "SLZB-U2L-Bridge", "name": "u2l", "fw": "v3.4.5", "devType": 40, "hwRev": 1,
                   "flags": {"u": true, "lte": true}, "radios": 0, "uptimeMs": 1000,
                   "mem": {"ram": {"total": 300000, "free": 150000}}}),
        );
        r.set("radios", json!({"radios": []}));
        r.set("network", json!({"mode": "wifi", "modes": ["wifi", "usb"],
            "status": {"wifi": {"mac": "AA:BB:CC:DD:EE:01", "connected": true, "ip": "10.0.0.9", "rssi": -61}}}));
        let seen = r.seen();
        assert!(seen.radios.is_empty());
        assert!(!seen.leds && !seen.temp && !seen.internet && !seen.storage);
        let d = describe(
            "slzb_x",
            "aabbccddee01",
            &seen,
            Availability::Online,
            &|_| Availability::Online,
            &BTreeMap::new(),
            None,
        );
        assert!(d.radios.is_empty());
        assert_eq!(d.main.parts.len(), 1);
        let net = network_values(r.get("network"), r.get("lte"), &seen);
        assert!(net.contains(&("main".into(), "signal", "strength", Data::Number(-61.0))));
        assert!(net.contains(&("main".into(), "network_link", "medium", Data::Text("wifi".into()))));
        assert!(
            system_values(r.get("system"), &seen)
                .iter()
                .all(|(_, c, _, _)| *c == "memory")
        );
    }

    #[test]
    fn a_device_too_old_is_not_updated_through_homesm() {
        let seen = Seen {
            model: "SLZB-06".into(),
            radios: vec![RadioSeen {
                idx: 0,
                chip: "CC2652P".into(),
                family: "cc26".into(),
                mode: "coordinator".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let req = FirmwareRequired::new("v3.4.5.dev1").installed("v2.7.6");
        let d = describe(
            "slzb_a",
            "aabbccddeeff",
            &seen,
            Availability::Online,
            &|_| Availability::Online,
            &BTreeMap::new(),
            Some(&req),
        );
        assert!(d.main.firmware.is_none());
        assert_eq!(
            d.main.firmware_required.as_ref().unwrap().installed.as_deref(),
            Some("v2.7.6")
        );
        assert_eq!(d.radios[0].availability, Availability::Offline);
    }

    #[test]
    fn led_changes() {
        let leds = fixture("leds");
        assert_eq!(leds_patch("leds", false, &leds), Some(json!({"disabled": true})));
        assert_eq!(
            leds_patch("night_mode", false, &leds),
            Some(json!({"nightMode": {"enabled": false, "start": 23, "end": 8}}))
        );
        assert_eq!(leds_patch("main", true, &leds), None);
        assert_eq!(mac12("58:E6:C5:12:34:56").as_deref(), Some("58e6c5123456"));
        assert_eq!(mac12("00:00:00:00:00:00"), None);
        assert_eq!(mac12("58:E6"), None);
    }
}
