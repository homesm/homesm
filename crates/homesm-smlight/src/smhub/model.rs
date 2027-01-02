//! An SMHUB as HomeSM sees it through the SMHUB API 2.0: what its resources
//! say, kept as [`HubSeen`] so that it is described the same while it
//! cannot be reached, turned into the hub's device and its radios' devices
//! with their parts and capabilities, and into readings
//! (`docs/modules/smlight.md`, "An SMHUB").

use std::collections::{BTreeMap, HashMap};

use homesm_base::Data;
use homesm_protocol::{Availability, Device, Firmware, Identifier, Part, PartCapability, Versions};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::slzb::model::{Values, colons, mac12};

/// Apps and services shown per hub, at most.
pub const MAX_APPS: usize = 32;
pub const MAX_SERVICES: usize = 16;
/// Radios kept per hub, at most.
pub const MAX_RADIOS: usize = 4;
/// Characters of a part's id after its prefix, at most.
const MAX_PART_ID: usize = 32;
const MAX_TEXT: usize = 60;

/// The resources the module subscribes to; `metrics` not on the hub HomeSM
/// runs on, whose machine device has them from the kernel.
pub const RESOURCES: [&str; 7] = [
    "system", "metrics", "network", "services", "apps", "updates", "radios",
];

pub fn device_id(mac: &str) -> String {
    format!("smhub_{mac}")
}

pub fn radio_id(device: &str, index: u8) -> String {
    format!("{device}_r{index}")
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().chars().take(MAX_TEXT).collect()
}

/// A part's id: a to z and 0 to 9, every other character `_`.
pub fn part_id(prefix: &str, name: &str) -> String {
    let body: String = name
        .chars()
        .take(MAX_PART_ID)
        .map(|c| {
            let c = c.to_ascii_lowercase();
            if c.is_ascii_lowercase() || c.is_ascii_digit() {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{prefix}{body}")
}

/// A radio of the hub as it was last seen.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HubRadio {
    pub index: u8,
    pub chip: String,
    pub vendor: String,
    pub port: String,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
}

/// What an SMHUB was when last seen.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HubSeen {
    #[serde(default)]
    pub product: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub hostname: String,
    #[serde(default)]
    pub os_version: String,
    #[serde(default)]
    pub hardware_revision: Option<String>,
    #[serde(default)]
    pub device_id: Option<String>,
    /// An SD card is mounted.
    #[serde(default)]
    pub sdcard: bool,
    /// The apps that run as a service, not the hub's own.
    #[serde(default)]
    pub apps: Vec<String>,
    /// The hub's own services.
    #[serde(default)]
    pub services: Vec<String>,
    #[serde(default)]
    pub radios: Vec<HubRadio>,
}

/// Whether an answer of `GET /api/v2/system` is the SMHUB API 2.0's `System`.
pub fn is_system(v: &Value) -> bool {
    v["family"].is_string() && v["core_version"].is_string() && v["model"].is_string()
}

/// The resources pushed, each whole as its `GET` answers.
#[derive(Debug, Clone, Default)]
pub struct HubResources {
    map: HashMap<String, Value>,
}

impl HubResources {
    pub fn get(&self, name: &str) -> &Value {
        self.map.get(name).unwrap_or(&Value::Null)
    }
    pub fn set(&mut self, name: &str, v: Value) {
        self.map.insert(name.to_owned(), v);
    }

    /// The hardware address of its cable interface, the hub's id.
    pub fn mac(&self) -> Option<String> {
        ethernet_mac(self.get("network"))
    }

    /// What the hub is, from what it reported; what it has not reported
    /// yet stays as `old` had it.
    pub fn seen(&self, old: &HubSeen) -> HubSeen {
        let s = self.get("system");
        let mut seen = old.clone();
        if is_system(s) {
            seen.product = text(&s["product"]);
            seen.model = text(&s["model"]);
            seen.hostname = text(&s["hostname"]);
            seen.os_version = text(&s["os_version"]);
            seen.hardware_revision = s["hardware_revision"].as_str().map(str::to_owned);
            seen.device_id = s["device_id"].as_str().map(str::to_owned);
            seen.sdcard = s["features"]["sdcard"] == true;
        }
        if let Some(apps) = self.get("apps")["apps"].as_array() {
            seen.apps = apps
                .iter()
                .filter(|a| a["installed"] == true && a["is_service"] == true && a["system"] != true)
                .filter_map(|a| a["name"].as_str().map(str::to_owned))
                .take(MAX_APPS)
                .collect();
        }
        if let Some(svcs) = self.get("services")["services"].as_array() {
            seen.services = svcs
                .iter()
                .filter(|s| s["kind"] == "system")
                .filter_map(|s| s["name"].as_str().map(str::to_owned))
                .take(MAX_SERVICES)
                .collect();
        }
        if let Some(radios) = self.get("radios")["radios"].as_array() {
            seen.radios = radios
                .iter()
                .filter_map(|r| {
                    Some(HubRadio {
                        index: u8::try_from(r["index"].as_u64()?).ok()?,
                        chip: text(&r["chip"]),
                        vendor: text(&r["vendor"]),
                        port: text(&r["port"]),
                        mode: r["firmware"]["mode"].as_str().map(str::to_owned),
                        version: r["firmware"]["version"].as_str().map(str::to_owned),
                    })
                })
                .take(MAX_RADIOS)
                .collect();
        }
        seen
    }

    /// The service of an app: the one that names it, else its own name.
    pub fn service_of(&self, app: &str) -> String {
        self.get("services")["services"]
            .as_array()
            .and_then(|a| a.iter().find(|s| s["app"] == app))
            .and_then(|s| s["name"].as_str())
            .unwrap_or(app)
            .to_owned()
    }

    /// Who holds a radio's port.
    pub fn radio_user(&self, index: u8) -> Option<String> {
        self.get("radios")["radios"]
            .as_array()?
            .iter()
            .find(|r| r["index"].as_u64() == Some(u64::from(index)))?["in_use_by"]
            .as_str()
            .map(str::to_owned)
    }
}

/// The hardware address of a hub's cable interface in `network`.
pub fn ethernet_mac(network: &Value) -> Option<String> {
    let ifs = network["interfaces"].as_array()?;
    ifs.iter()
        .filter(|i| i["kind"] == "ethernet")
        .find_map(|i| i["mac"].as_str().and_then(mac12))
}

fn maker(vendor: &str) -> Option<&'static str> {
    match vendor {
        "ti" => Some("Texas Instruments"),
        "silabs" => Some("Silicon Labs"),
        _ => None,
    }
}

/// Describes a hub and its radios from what it was last seen as.
pub fn describe(
    id: &str,
    mac: &str,
    seen: &HubSeen,
    this_hub: bool,
    availability: Availability,
    firmware: &BTreeMap<String, Firmware>,
) -> (Device, Vec<Device>) {
    let mut caps = Vec::new();
    if !this_hub {
        caps.push(PartCapability::new("processor").with_values(&["load_1", "load_5", "load_15"]));
        caps.push(PartCapability::new("memory").with_values(&["total", "usage"]));
        caps.push(PartCapability::new("uptime"));
    }
    caps.push(PartCapability::new("network_link").with_values(&["speed", "address"]));
    caps.push(PartCapability::new("internet_connection"));
    caps.push(PartCapability::new("restart"));
    let label = (!seen.hostname.is_empty()).then(|| seen.hostname.clone());
    let mut parts = vec![Part::new("main", caps).label(label)];
    if !this_hub {
        let cards: &[&str] = if seen.sdcard {
            &["user", "sdcard"]
        } else {
            &["user"]
        };
        for s in cards {
            parts.push(
                Part::new(
                    format!("storage_{s}"),
                    vec![PartCapability::new("storage").with_values(&["used", "total", "usage"])],
                )
                .label(if *s == "user" { "Storage" } else { "SD card" }),
            );
        }
    }
    for a in &seen.apps {
        parts.push(
            Part::new(
                part_id("app_", a),
                vec![
                    PartCapability::new("program")
                        .with_features(&["control"])
                        .with_values(&["version"]),
                    PartCapability::new("restart"),
                ],
            )
            .label(a.clone()),
        );
    }
    for s in &seen.services {
        parts.push(Part::new(part_id("svc_", s), vec![PartCapability::new("program")]).label(s.clone()));
    }
    let mut identifiers = vec![Identifier::new("mac", colons(mac))];
    if let Some(d) = &seen.device_id {
        identifiers.push(Identifier::new("vendor", format!("smhub:{d}")));
    }
    let main = Device::new(id, identifiers, availability, parts)
        .maker("SMLIGHT")
        .model((!seen.product.is_empty()).then(|| seen.product.clone()))
        .model_id((!seen.model.is_empty()).then(|| seen.model.clone()))
        .versions(
            Versions::new()
                .software((!seen.os_version.is_empty()).then(|| seen.os_version.clone()))
                .hardware(seen.hardware_revision.clone()),
        )
        .kind("computer")
        .firmware(firmware.get(id).cloned().unwrap_or_default());
    let name = if seen.hostname.is_empty() {
        "SMHUB"
    } else {
        seen.hostname.as_str()
    };
    let radios = seen
        .radios
        .iter()
        .map(|r| {
            let rid = radio_id(id, r.index);
            Device::new(
                rid.clone(),
                vec![Identifier::new("vendor", format!("smhub:{mac}:radio{}", r.index))],
                availability,
                vec![Part::new(
                    "main",
                    vec![PartCapability::new("network_radio").with_values(&["in_use", "used_by", "address"])],
                )],
            )
            .maker(maker(&r.vendor))
            .model((!r.chip.is_empty()).then(|| format!("{} radio", r.chip)))
            .versions(Versions::new().software(r.version.clone()))
            .kind("other")
            .via(id)
            .part_of(id)
            .suggested_name(format!("{name} radio {}", r.index))
            .firmware(firmware.get(&rid).cloned().unwrap_or_default())
        })
        .collect();
    (main, radios)
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64().filter(|n| n.is_finite())
}

fn percent(used: f64, total: f64) -> Option<f64> {
    (total > 0.0).then(|| (used / total * 100.0).round().clamp(0.0, 100.0))
}

/// The processor, memory and storage of `metrics` (running time is the task's).
pub fn metrics_values(m: &Value) -> Values {
    let mut out: Values = Vec::new();
    let main = || "main".to_owned();
    if let Some(c) = num(&m["cpu_percent"]) {
        out.push((main(), "processor", "usage", Data::Number(c.clamp(0.0, 100.0))));
    }
    if let Some(l) = m["load"].as_array() {
        for (i, v) in ["load_1", "load_5", "load_15"].into_iter().enumerate() {
            if let Some(x) = l.get(i).and_then(num) {
                out.push((main(), "processor", v, Data::Number(x)));
            }
        }
    }
    let mem = &m["memory"];
    if let (Some(total), Some(used)) = (num(&mem["total"]), num(&mem["used"])) {
        out.push((main(), "memory", "used", Data::Number(used)));
        out.push((main(), "memory", "total", Data::Number(total)));
        if let Some(p) = percent(used, total) {
            out.push((main(), "memory", "usage", Data::Number(p)));
        }
    }
    for s in m["storage"].as_array().into_iter().flatten() {
        let Some(id) = s["id"].as_str().filter(|i| matches!(*i, "user" | "sdcard")) else {
            continue;
        };
        if let (Some(total), Some(used)) = (num(&s["total"]), num(&s["used"])) {
            let part = format!("storage_{id}");
            out.push((
                part.clone(),
                "storage",
                "free",
                Data::Number((total - used).max(0.0)),
            ));
            out.push((part.clone(), "storage", "used", Data::Number(used)));
            out.push((part.clone(), "storage", "total", Data::Number(total)));
            if let Some(p) = percent(used, total) {
                out.push((part, "storage", "usage", Data::Number(p)));
            }
        }
    }
    out
}

/// The connection in use (a connected interface with a gateway, a cable
/// one first) and the internet.
pub fn network_values(n: &Value) -> Values {
    let mut out: Values = Vec::new();
    let ifs: Vec<&Value> = n["interfaces"]
        .as_array()
        .map(|a| a.iter().collect())
        .unwrap_or_default();
    let up = |kind: &str| {
        ifs.iter()
            .copied()
            .find(|i| i["kind"] == kind && i["state"] == "connected" && i["gateway"].is_string())
    };
    let link = ["ethernet", "wifi", "usb", "lte"].into_iter().find_map(up);
    if let Some(i) = link {
        let medium = match i["kind"].as_str() {
            Some("ethernet") => "ethernet",
            Some("wifi") => "wifi",
            Some("usb") => "usb",
            Some("lte") => "mobile",
            _ => "other",
        };
        out.push(("main".into(), "network_link", "medium", Data::Text(medium.into())));
        if let Some(s) = num(&i["speed_mbps"]).filter(|s| *s > 0.0) {
            out.push((
                "main".into(),
                "network_link",
                "speed",
                Data::Number(s * 1_000_000.0),
            ));
        }
        let addrs: Vec<&str> = i["addresses"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let first = addrs.iter().find(|a| !a.contains(':')).or(addrs.first());
        if let Some(a) = first {
            let a = a.split('/').next().unwrap_or(a);
            out.push(("main".into(), "network_link", "address", Data::Text(a.into())));
        }
    }
    match n["internet"].as_bool() {
        Some(true) => out.push((
            "main".into(),
            "internet_connection",
            "state",
            Data::Text("connected".into()),
        )),
        Some(false) => out.push((
            "main".into(),
            "internet_connection",
            "state",
            Data::Text("disconnected".into()),
        )),
        None => {}
    }
    out
}

/// A service state as `program` says it; `None` for no value.
pub fn program_state(state: &str) -> Option<&'static str> {
    Some(match state {
        "started" => "running",
        "starting" => "starting",
        "stopping" => "stopping",
        "stopped" | "inactive" => "stopped",
        "crashed" => "failed",
        _ => return None,
    })
}

/// Each app's and each of the hub's own services' state, and an app's version.
pub fn program_values(res: &HubResources, seen: &HubSeen) -> Values {
    let mut out: Values = Vec::new();
    let services = res.get("services")["services"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let state_of = |name: &str| {
        services
            .iter()
            .find(|s| s["name"] == name)
            .and_then(|s| s["state"].as_str())
            .and_then(program_state)
    };
    let apps = res.get("apps")["apps"].as_array().cloned().unwrap_or_default();
    for a in &seen.apps {
        let part = part_id("app_", a);
        let svc = res.service_of(a);
        let app = apps.iter().find(|x| x["name"] == a.as_str());
        let state = state_of(&svc).or_else(|| app.and_then(|x| x["state"].as_str()).and_then(program_state));
        if let Some(s) = state {
            out.push((part.clone(), "program", "state", Data::Text(s.into())));
        }
        if let Some(v) = app.and_then(|x| x["installed_version"].as_str()) {
            out.push((part, "program", "version", Data::Text(v.into())));
        }
    }
    for s in &seen.services {
        if let Some(st) = state_of(s) {
            out.push((part_id("svc_", s), "program", "state", Data::Text(st.into())));
        }
    }
    out
}

/// Each radio's values, by its index.
pub fn radio_values(radios: &Value) -> Vec<(u8, Values)> {
    let Some(list) = radios["radios"].as_array() else {
        return Vec::new();
    };
    list.iter()
        .take(MAX_RADIOS)
        .filter_map(|r| {
            let index = u8::try_from(r["index"].as_u64()?).ok()?;
            let mut v: Values = Vec::new();
            if let Some(mode) = r["firmware"]["mode"].as_str() {
                let role = match mode {
                    "zigbee_coordinator" => "zigbee_coordinator",
                    "zigbee_router" => "zigbee_router",
                    "thread" => "thread_radio",
                    "zwave_eu" | "zwave_us" | "zwave_anz" => "zwave_controller",
                    _ => "other",
                };
                v.push(("main".into(), "network_radio", "role", Data::Text(role.into())));
            }
            let user = r["in_use_by"].as_str();
            v.push((
                "main".into(),
                "network_radio",
                "in_use",
                Data::Bool(user.is_some()),
            ));
            if let Some(u) = user {
                v.push(("main".into(), "network_radio", "used_by", Data::Text(u.into())));
            }
            if let Some(p) = r["port"].as_str() {
                v.push(("main".into(), "network_radio", "address", Data::Text(p.into())));
            }
            Some((index, v))
        })
        .collect()
}

/// Whether version `a` is newer than `b`: as numbers when both are, else
/// part by part.
pub fn newer(a: &str, b: &str) -> bool {
    match (a.parse::<u64>(), b.parse::<u64>()) {
        (Ok(x), Ok(y)) => x > y,
        _ => {
            let parts = |s: &str| -> Vec<u64> {
                s.split(['.', '-', '~'])
                    .map(|p| p.trim_matches(|c: char| !c.is_ascii_digit()).parse().unwrap_or(0))
                    .collect()
            };
            parts(a) > parts(b)
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    fn fixture(name: &str) -> Value {
        let path = format!("{}/tests/fixtures/smhub/{name}.json", env!("CARGO_MANIFEST_DIR"));
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn smhub1() -> HubResources {
        let mut r = HubResources::default();
        for n in [
            "system", "metrics", "network", "services", "apps", "updates", "radios",
        ] {
            r.set(n, fixture(n));
        }
        r
    }

    #[test]
    fn smhub1_is_described_from_what_it_reports() {
        let r = smhub1();
        assert!(is_system(r.get("system")));
        assert!(!is_system(&serde_json::json!({"model": "x"})));
        assert_eq!(r.mac().as_deref(), Some("5ac6a5123456"));
        let seen = r.seen(&HubSeen::default());
        assert_eq!(seen.product, "SMHUB Essential");
        assert_eq!(seen.os_version, "1.0.2");
        assert_eq!(
            seen.apps,
            ["tailscale", "zeesm", "zigbee2mqtt"],
            "running as a service, not the hub's own"
        );
        assert!(seen.services.contains(&"smhub-broker".to_owned()));
        assert!(!seen.services.contains(&"tailscale".to_owned()));
        assert_eq!(seen.radios.len(), 3);
        assert_eq!(seen.radios[0].version.as_deref(), Some("20250325"));
        let (d, radios) = describe(
            &device_id("5ac6a5123456"),
            "5ac6a5123456",
            &seen,
            false,
            Availability::Online,
            &BTreeMap::new(),
        );
        assert_eq!(d.device, "smhub_5ac6a5123456");
        assert_eq!(d.model.as_deref(), Some("SMHUB Essential"));
        assert_eq!(d.model_id.as_deref(), Some("essential"));
        assert_eq!(d.identifiers[1].value, "smhub:0123456789abcdef0123456789abcdef");
        let parts: Vec<&str> = d.parts.iter().map(|p| p.part.as_str()).collect();
        assert!(
            parts.contains(&"app_zigbee2mqtt")
                && parts.contains(&"svc_smhub_broker")
                && parts.contains(&"storage_user")
        );
        assert_eq!(radios.len(), 3);
        assert_eq!(radios[0].model.as_deref(), Some("CC2652P radio"));
        assert_eq!(radios[0].maker.as_deref(), Some("Texas Instruments"));
        assert_eq!(radios[2].suggested_name.as_deref(), Some("SMHUB radio 3"));
        // The hub HomeSM runs on: no processor, memory, running time or storage.
        let (d, _) = describe(
            "smhub_x",
            "5ac6a5123456",
            &seen,
            true,
            Availability::Online,
            &BTreeMap::new(),
        );
        assert!(!d.parts.iter().any(|p| p.part.starts_with("storage_")));
        assert!(
            !d.parts[0]
                .capabilities
                .iter()
                .any(|c| c.capability == "processor")
        );
    }

    #[test]
    fn smhub1_values_are_read() {
        let r = smhub1();
        let seen = r.seen(&HubSeen::default());
        let get = |v: &Values, part: &str, cap: &str, val: &str| {
            v.iter()
                .find(|(p, c, x, _)| p == part && *c == cap && *x == val)
                .map(|(_, _, _, d)| d.clone())
        };
        let m = metrics_values(r.get("metrics"));
        let fm = r.get("metrics");
        assert_eq!(
            get(&m, "main", "processor", "usage"),
            fm["cpu_percent"].as_f64().map(Data::Number)
        );
        assert_eq!(
            get(&m, "main", "memory", "used"),
            fm["memory"]["used"].as_f64().map(Data::Number)
        );
        assert!(get(&m, "storage_user", "storage", "free").is_some());
        let n = network_values(r.get("network"));
        assert_eq!(
            get(&n, "main", "network_link", "medium"),
            Some(Data::Text("ethernet".into()))
        );
        assert_eq!(
            get(&n, "main", "network_link", "address"),
            Some(Data::Text("192.168.1.72".into()))
        );
        assert_eq!(
            get(&n, "main", "network_link", "speed"),
            Some(Data::Number(100e6))
        );
        assert_eq!(
            get(&n, "main", "internet_connection", "state"),
            Some(Data::Text("connected".into()))
        );
        let p = program_values(&r, &seen);
        assert_eq!(
            get(&p, "app_tailscale", "program", "state"),
            Some(Data::Text("running".into()))
        );
        assert_eq!(
            get(&p, "app_zeesm", "program", "state"),
            Some(Data::Text("stopped".into()))
        );
        assert_eq!(
            get(&p, "app_zeesm", "program", "version"),
            Some(Data::Text("0.1.0-4".into()))
        );
        assert_eq!(
            get(&p, "svc_ser2net", "program", "state"),
            Some(Data::Text("stopped".into()))
        );
        let rv = radio_values(r.get("radios"));
        assert_eq!(
            get(&rv[0].1, "main", "network_radio", "role"),
            Some(Data::Text("zigbee_coordinator".into()))
        );
        assert_eq!(
            get(&rv[0].1, "main", "network_radio", "used_by"),
            Some(Data::Text("homesm".into()))
        );
        assert_eq!(
            get(&rv[1].1, "main", "network_radio", "in_use"),
            Some(Data::Bool(false))
        );
        assert_eq!(
            get(&rv[1].1, "main", "network_radio", "role"),
            None,
            "no firmware: no role"
        );
        assert_eq!(r.radio_user(1).as_deref(), Some("homesm"));
        assert_eq!(r.service_of("zeesm"), "zeesm");
    }

    #[test]
    fn part_ids_and_versions() {
        assert_eq!(part_id("app_", "Home-Assistant 2"), "app_home_assistant_2");
        assert_eq!(part_id("svc_", &"x".repeat(50)).len(), 4 + 32);
        assert!(newer("20260101", "20250325"));
        assert!(!newer("20250325", "20250325"));
        assert!(newer("1.0.10", "1.0.9"));
        assert!(!newer("1.0.2", "1.0.2"));
        assert_eq!(program_state("crashed"), Some("failed"));
        assert_eq!(program_state("unknown"), None);
    }
}
