//! The Network application as HomeSM sees it: its access points, switches
//! and gateways as devices (`stat/device`), each PoE port of a switch as a
//! part, and the clients a person follows as phones (`stat/sta`,
//! `rest/user`). The console's answers are kept as they came, one JSON
//! object per device, merged with what the event WebSocket pushes, and read
//! from there.

use homesm_base::Data;
use homesm_protocol::{
    Availability, Device, Firmware, FirmwareUpdate, Identifier, Limits, Part, PartCapability, Versions,
};
use serde_json::{Map, Value, json};

pub const MAIN: &str = "main";
/// PoE ports of one switch, at most.
pub const MAX_PORTS: usize = 64;
/// Names are cut to this many characters.
pub const MAX_NAME: usize = 60;

/// A MAC address as `aa:bb:cc:dd:ee:ff`, from any common spelling.
pub fn mac(s: &str) -> Option<String> {
    let hex: String = s.chars().filter(char::is_ascii_hexdigit).collect();
    if hex.len() != 12 || s.len() > 17 {
        return None;
    }
    let hex = hex.to_ascii_lowercase();
    if hex == "000000000000" {
        return None;
    }
    Some(
        (0..6)
            .map(|i| &hex[i * 2..i * 2 + 2])
            .collect::<Vec<_>>()
            .join(":"),
    )
}

/// The 12 hexadecimal digits of a MAC address.
pub fn hex(mac: &str) -> String {
    mac.chars()
        .filter(char::is_ascii_hexdigit)
        .collect::<String>()
        .to_ascii_lowercase()
}

/// A device of the console (an access point, a switch, a gateway, a
/// camera, a light, a sensor): `unifi_` and its MAC address.
pub fn device_id(mac: &str) -> String {
    format!("unifi_{}", hex(mac))
}

/// A followed client: `unifi_client_` and its MAC address.
pub fn client_id(mac: &str) -> String {
    format!("unifi_client_{}", hex(mac))
}

/// A number, also one the console sends as text (`"2.56"`).
pub fn num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
    .filter(|n: &f64| n.is_finite())
}

/// A text cut to `max` characters, none when empty.
pub fn text(v: &Value, max: usize) -> Option<String> {
    v.as_str()
        .map(|s| s.trim().chars().take(max).collect::<String>())
        .filter(|s| !s.is_empty())
}

/// Merges what a push says into what is kept: its fields replace the kept
/// ones, the others stay.
pub fn merge(into: &mut Value, update: &Value) {
    match (into, update) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in b {
                a.insert(k.clone(), v.clone());
            }
        }
        (into, update) => *into = update.clone(),
    }
}

/// The kind a device is declared as, from its type.
pub fn kind(raw: &Value) -> &'static str {
    match raw["type"].as_str().unwrap_or_default() {
        "uap" => "access_point",
        "usw" => "network_switch",
        "ugw" | "udm" | "uxg" | "uxgpro" => "router",
        _ => "other",
    }
}

/// Whether the console says the device is with it: connected (1), or
/// upgrading or being provisioned (4, 5) while still adopted.
pub fn available(raw: &Value) -> Availability {
    if raw["disabled"].as_bool() == Some(true) {
        return Availability::Offline;
    }
    match raw["state"].as_i64() {
        Some(1 | 4 | 5) => Availability::Online,
        Some(_) => Availability::Offline,
        None => Availability::Unknown,
    }
}

/// A PoE port of a switch.
#[derive(Debug, Clone, PartialEq)]
pub struct Port {
    pub idx: u64,
    pub name: String,
    /// PoE is given (any mode but `off`).
    pub on: bool,
    pub power: Option<f64>,
    pub voltage: Option<f64>,
}

pub fn port_part(idx: u64) -> String {
    format!("port_{idx}")
}

/// The port of a part `port_<n>`.
pub fn part_port(part: &str) -> Option<u64> {
    part.strip_prefix("port_")?.parse().ok()
}

/// The ports that can give power over Ethernet.
pub fn poe_ports(raw: &Value) -> Vec<Port> {
    let Some(table) = raw["port_table"].as_array() else {
        return Vec::new();
    };
    table
        .iter()
        .filter(|p| p["port_poe"].as_bool() == Some(true))
        .filter_map(|p| {
            let idx = p["port_idx"].as_u64()?;
            Some(Port {
                idx,
                name: text(&p["name"], MAX_NAME).unwrap_or_else(|| format!("Port {idx}")),
                on: p["poe_mode"].as_str().is_some_and(|m| m != "off"),
                power: num(&p["poe_power"]),
                voltage: num(&p["poe_voltage"]),
            })
        })
        .take(MAX_PORTS)
        .collect()
}

/// The port overrides with one port's PoE mode set, keeping the others as
/// the console has them: the body of `PUT rest/device/{id}`.
pub fn overrides(raw: &Value, idx: u64, mode: &str) -> Value {
    let mut list: Vec<Value> = raw["port_overrides"].as_array().cloned().unwrap_or_default();
    let conf = raw["port_table"]
        .as_array()
        .and_then(|t| t.iter().find(|p| p["port_idx"].as_u64() == Some(idx)))
        .and_then(|p| p["portconf_id"].as_str())
        .map(str::to_owned);
    match list.iter_mut().find(|o| o["port_idx"].as_u64() == Some(idx)) {
        Some(Value::Object(o)) => {
            o.insert("poe_mode".into(), json!(mode));
        }
        _ => {
            let mut o = Map::new();
            o.insert("poe_mode".into(), json!(mode));
            o.insert("port_idx".into(), json!(idx));
            if let Some(c) = conf {
                o.insert("portconf_id".into(), json!(c));
            }
            list.push(Value::Object(o));
        }
    }
    json!({ "port_overrides": list })
}

/// What is kept after the console took a port's new PoE mode: the port's
/// mode and the overrides as sent.
pub fn set_poe(raw: &mut Value, idx: u64, mode: &str, body: &Value) {
    if let Some(table) = raw.get_mut("port_table").and_then(Value::as_array_mut)
        && let Some(p) = table.iter_mut().find(|p| p["port_idx"].as_u64() == Some(idx))
        && let Value::Object(p) = p
    {
        p.insert("poe_mode".into(), json!(mode));
        if mode == "off" {
            p.insert("poe_power".into(), json!("0.00"));
        }
    }
    if let Value::Object(o) = raw {
        o.insert("port_overrides".into(), body["port_overrides"].clone());
    }
}

/// The processor's use in per cent, and the load averages where the device
/// keeps them.
fn processor(raw: &Value) -> Vec<(&'static str, f64)> {
    let mut v = Vec::new();
    if let Some(cpu) = num(&raw["system-stats"]["cpu"]) {
        v.push(("usage", cpu.clamp(0.0, 100.0)));
    }
    for (key, value) in [
        ("loadavg_1", "load_1"),
        ("loadavg_5", "load_5"),
        ("loadavg_15", "load_15"),
    ] {
        if let Some(n) = num(&raw["sys_stats"][key]) {
            v.push((value, n.max(0.0)));
        }
    }
    v
}

/// Memory in use and in all, in bytes, where the device says.
fn memory(raw: &Value) -> Option<(f64, Option<f64>)> {
    let used = num(&raw["sys_stats"]["mem_used"])?;
    Some((
        used.max(0.0),
        num(&raw["sys_stats"]["mem_total"]).filter(|t| *t > 0.0),
    ))
}

fn temperature(raw: &Value) -> Option<f64> {
    if raw["has_temperature"].as_bool() == Some(true)
        && let Some(t) = num(&raw["general_temperature"])
    {
        return Some(t);
    }
    raw["temperatures"]
        .as_array()
        .and_then(|a| a.iter().find_map(|t| num(&t["value"])))
}

/// How many clients the console counts on it.
fn clients(raw: &Value) -> Option<f64> {
    num(&raw["num_sta"]).or_else(|| num(&raw["user-num_sta"]))
}

/// The seconds it has been running.
pub fn uptime_s(raw: &Value) -> Option<f64> {
    num(&raw["uptime"])
        .or_else(|| num(&raw["system-stats"]["uptime"]))
        .filter(|u| *u > 0.0)
}

/// The device as the protocol describes it; none without a MAC address.
pub fn describe(raw: &Value) -> Option<Device> {
    let mac = mac(raw["mac"].as_str()?)?;
    let kind = kind(raw);
    let mut caps = vec![PartCapability::new("uptime")];
    if clients(raw).is_some() || kind != "other" {
        caps.push(PartCapability::new("network_clients"));
    }
    let cpu = processor(raw);
    if cpu.iter().any(|(v, _)| *v == "usage") {
        let loads: Vec<&str> = cpu.iter().map(|(v, _)| *v).filter(|v| *v != "usage").collect();
        caps.push(PartCapability::new("processor").with_values(&loads));
    }
    if let Some((_, total)) = memory(raw) {
        caps.push(PartCapability::new("memory").with_values(if total.is_some() {
            &["total", "usage"]
        } else {
            &[]
        }));
    }
    if temperature(raw).is_some() {
        caps.push(PartCapability::new("temperature_measurement"));
    }
    caps.push(PartCapability::new("restart"));
    let mut parts = vec![Part::new(MAIN, caps)];
    for p in poe_ports(raw) {
        parts.push(
            Part::new(
                port_part(p.idx),
                vec![
                    PartCapability::new("onoff"),
                    PartCapability::new("power_measurement").with_values(&["voltage"]),
                    PartCapability::new("restart"),
                ],
            )
            .label(p.name),
        );
    }
    let version = text(&raw["version"], 64);
    let update = (raw["upgradable"].as_bool() == Some(true))
        .then(|| text(&raw["upgrade_to_firmware"], 64))
        .flatten()
        .map(FirmwareUpdate::new);
    let firmware = version
        .clone()
        .map(|v| Firmware::new().installed(v).update(update));
    Some(
        Device::new(
            device_id(&mac),
            vec![Identifier::new("mac", mac)],
            available(raw),
            parts,
        )
        .maker("Ubiquiti".to_owned())
        .model(text(&raw["model"], MAX_NAME))
        .versions(version.map(|v| Versions::new().software(v)))
        .firmware(firmware)
        .kind(kind.to_owned())
        .suggested_name(text(&raw["name"], MAX_NAME)),
    )
}

/// What a device reports now, but its running time (worked out against
/// when it was last seen to start).
pub fn readings(raw: &Value) -> Vec<(String, &'static str, &'static str, Data)> {
    let mut out = Vec::new();
    let main = || MAIN.to_owned();
    if let Some(n) = clients(raw) {
        out.push((
            main(),
            "network_clients",
            "count",
            Data::Number(n.max(0.0).round()),
        ));
    }
    for (value, n) in processor(raw) {
        out.push((main(), "processor", value, Data::Number(n)));
    }
    if let Some((used, total)) = memory(raw) {
        out.push((main(), "memory", "used", Data::Number(used)));
        if let Some(t) = total {
            out.push((main(), "memory", "total", Data::Number(t)));
            out.push((
                main(),
                "memory",
                "usage",
                Data::Number((used / t * 100.0).clamp(0.0, 100.0).round()),
            ));
        }
    }
    if let Some(t) = temperature(raw) {
        out.push((main(), "temperature_measurement", "temperature", Data::Number(t)));
    }
    for p in poe_ports(raw) {
        let part = port_part(p.idx);
        out.push((part.clone(), "onoff", "on", Data::Bool(p.on)));
        out.push((
            part.clone(),
            "power_measurement",
            "power",
            p.power
                .map_or(Data::Null, |w| Data::Number(if p.on { w } else { 0.0 })),
        ));
        out.push((
            part,
            "power_measurement",
            "voltage",
            p.voltage.map_or(Data::Null, Data::Number),
        ));
    }
    out
}

/// The limits a level of 0–100 takes; used by a light's part.
pub fn percent() -> Limits {
    Limits::range(0.0, 100.0)
}

/// A client the console knows, for the list to follow from.
#[derive(Debug, Clone, PartialEq)]
pub struct Known {
    pub mac: String,
    pub name: String,
    /// Connected now.
    pub connected: bool,
    /// When the console last saw it, in milliseconds since 1970.
    pub last_seen_ms: Option<i64>,
    pub blocked: bool,
}

/// A client's name as the console gives it: the name a person gave it
/// there, else its host name, else its maker.
pub fn client_name(c: &Value) -> Option<String> {
    text(&c["name"], MAX_NAME)
        .or_else(|| text(&c["hostname"], MAX_NAME))
        .or_else(|| text(&c["oui"], MAX_NAME))
}

/// When the console last saw a client (it counts in seconds).
pub fn last_seen_ms(c: &Value) -> Option<i64> {
    num(&c["last_seen"])
        .map(|s| (s * 1000.0) as i64)
        .filter(|ms| *ms > 0)
}

/// The clients the console knows (`rest/user`) and those connected now
/// (`stat/sta`), connected first, then by when they were last seen, at most
/// `max`.
pub fn known_clients(sta: &Value, users: &Value, max: usize) -> Vec<Known> {
    let mut out: Vec<Known> = Vec::new();
    let mut add = |c: &Value, connected: bool| {
        let Some(mac) = c["mac"].as_str().and_then(mac) else {
            return;
        };
        if let Some(k) = out.iter_mut().find(|k| k.mac == mac) {
            k.connected |= connected;
            if k.name == k.mac
                && let Some(n) = client_name(c)
            {
                k.name = n;
            }
            k.last_seen_ms = k.last_seen_ms.max(last_seen_ms(c));
            return;
        }
        out.push(Known {
            name: client_name(c).unwrap_or_else(|| mac.clone()),
            mac,
            connected,
            last_seen_ms: last_seen_ms(c),
            blocked: c["blocked"].as_bool() == Some(true),
        });
    };
    for c in sta.as_array().into_iter().flatten() {
        add(c, true);
    }
    for c in users.as_array().into_iter().flatten() {
        add(c, false);
    }
    out.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then(b.last_seen_ms.cmp(&a.last_seen_ms))
    });
    out.truncate(max);
    out
}

/// A followed client as the protocol describes it.
pub fn describe_client(mac: &str, name: &str, availability: Availability) -> Device {
    Device::new(
        client_id(mac),
        vec![Identifier::new("mac", mac)],
        availability,
        vec![Part::new(
            MAIN,
            vec![
                PartCapability::new("presence").with_values(&["away_after"]),
                PartCapability::new("network_access"),
            ],
        )],
    )
    .kind("phone".to_owned())
    .suggested_name((!name.is_empty()).then(|| name.to_owned()))
}

/// What happened to a client, from an event's key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientEvent {
    Connected,
    Disconnected,
    Blocked,
    Unblocked,
}

/// A client event of the event WebSocket's `events` message: the client's
/// MAC address and what happened. Roaming between access points counts as
/// being connected.
pub fn client_event(e: &Value) -> Option<(String, ClientEvent)> {
    let key = e["key"].as_str()?;
    let what = match key {
        "EVT_WU_Connected" | "EVT_WG_Connected" | "EVT_LU_Connected" | "EVT_LG_Connected" | "EVT_WU_Roam"
        | "EVT_WU_RoamRadio" | "EVT_WG_Roam" => ClientEvent::Connected,
        "EVT_WU_Disconnected" | "EVT_WG_Disconnected" | "EVT_LU_Disconnected" | "EVT_LG_Disconnected" => {
            ClientEvent::Disconnected
        }
        "EVT_WC_Blocked" => ClientEvent::Blocked,
        "EVT_WC_Unblocked" => ClientEvent::Unblocked,
        _ => return None,
    };
    let who = e["user"]
        .as_str()
        .or_else(|| e["guest"].as_str())
        .or_else(|| e["client"].as_str())?;
    Some((mac(who)?, what))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// A switch with four ports, two of them giving PoE, as Home Assistant's
    /// tests record one (`tests/components/unifi/test_switch.py`, DEVICE_1).
    fn switch() -> Value {
        serde_json::from_str(include_str!("../tests/fixtures/network_devices.json")).unwrap()
    }

    #[test]
    fn a_switch_is_described_with_its_poe_ports() {
        let all = switch();
        let sw = &all[0];
        let d = describe(sw).unwrap();
        assert_eq!(d.device, "unifi_100000000101");
        assert_eq!(d.kind.as_deref(), Some("network_switch"));
        assert_eq!(d.availability, Availability::Online);
        let parts: Vec<&str> = d.parts.iter().map(|p| p.part.as_str()).collect();
        assert_eq!(parts, ["main", "port_1", "port_2", "port_4"]);
        assert_eq!(d.parts[1].label.as_deref(), Some("Port 1"));
        let r = readings(sw);
        let get = |part: &str, value: &str| {
            r.iter()
                .find(|(p, _, v, _)| p == part && *v == value)
                .map(|(_, _, _, d)| d.clone())
        };
        assert_eq!(get("port_1", "on"), Some(Data::Bool(true)));
        assert_eq!(get("port_1", "power"), Some(Data::Number(2.56)));
        assert_eq!(get("port_4", "on"), Some(Data::Bool(true)));
        let ap = &all[1];
        let d = describe(ap).unwrap();
        assert_eq!(d.kind.as_deref(), Some("access_point"));
        assert_eq!(
            d.firmware.as_ref().unwrap().update.as_ref().unwrap().version,
            "6.6.55.15189"
        );
        let r = readings(ap);
        assert!(r.contains(&("main".into(), "processor", "usage", Data::Number(1.4))));
        assert!(r.contains(&("main".into(), "network_clients", "count", Data::Number(3.0))));
        assert!(r.contains(&(
            "main".into(),
            "temperature_measurement",
            "temperature",
            Data::Number(48.0)
        )));
        assert!(r.contains(&("main".into(), "memory", "usage", Data::Number(25.0))));
    }

    #[test]
    fn a_port_override_keeps_the_others() {
        let mut sw = switch()[0].clone();
        let body = overrides(&sw, 1, "off");
        assert_eq!(
            body,
            json!({"port_overrides": [{"poe_mode": "off", "port_idx": 1, "portconf_id": "1a1"}]})
        );
        set_poe(&mut sw, 1, "off", &body);
        let body = overrides(&sw, 2, "off");
        assert_eq!(body["port_overrides"].as_array().unwrap().len(), 2);
        let body = overrides(&sw, 1, "auto");
        assert_eq!(body["port_overrides"][0]["poe_mode"], "auto");
        assert!(!poe_ports(&sw)[0].on);
    }

    #[test]
    fn clients_and_their_events() {
        assert_eq!(mac("AA-BB-CC-DD-EE-FF").as_deref(), Some("aa:bb:cc:dd:ee:ff"));
        assert_eq!(mac("00:00:00:00:00:00"), None);
        assert_eq!(client_id("aa:bb:cc:dd:ee:ff"), "unifi_client_aabbccddeeff");
        let sta = json!([{"mac": "00:00:00:00:00:02", "hostname": "pixel", "last_seen": 1700000000}]);
        let users = json!([
            {"mac": "00:00:00:00:00:01", "name": "Amy's phone", "last_seen": 1690000000, "blocked": true},
            {"mac": "00:00:00:00:00:02", "name": "Bo's phone"}
        ]);
        let k = known_clients(&sta, &users, 10);
        assert_eq!(k.len(), 2);
        assert_eq!(k[0].mac, "00:00:00:00:00:02");
        assert!(k[0].connected);
        assert_eq!(k[0].name, "pixel");
        assert!(k[1].blocked && !k[1].connected);
        assert_eq!(
            client_event(&json!({"key": "EVT_WU_Disconnected", "user": "00:00:00:00:00:01"})),
            Some(("00:00:00:00:00:01".into(), ClientEvent::Disconnected))
        );
        assert_eq!(client_event(&json!({"key": "EVT_AP_Upgraded"})), None);
        let d = describe_client("00:00:00:00:00:01", "Amy's phone", Availability::Online);
        assert_eq!(d.kind.as_deref(), Some("phone"));
    }
}
