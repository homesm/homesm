//! A home at a glance, as a card of the Homes page shows it: its devices and
//! how many do not answer, its networks, what needs attention, when it was
//! last active. Counted for one person's rights, from memory.

use homesm_base::Data;
use homesm_base::time::format_rfc3339;
use serde_json::{Value as Json, json};

use crate::core::{Core, lock};
use crate::model::{Right, ValueNames};

/// Things that need attention, listed at most.
const MAX_ATTENTION: usize = 20;
/// Networks listed at most.
const MAX_NETWORKS: usize = 64;
/// A battery at or below this level is low (as the home screen says).
const LOW_BATTERY: f64 = 15.0;
/// Kinds of radio network: a module that connects one of them alone has
/// networks of that kind even when it leaves `type` out.
const RADIO_KINDS: &[&str] = &["zigbee", "bluetooth", "thread", "matter", "zwave"];
/// Module states that need attention.
const FAILING: &[&str] = &["failing", "stopped_after_failures", "incompatible"];

/// Devices that are not counted: helpers, lists, the machine and the home's
/// Energy device are not devices to look after, and a device shown from
/// another home is counted there.
const NOT_COUNTED: &[&str] = &[
    crate::helpers::MODULE,
    "lists",
    "machine",
    crate::energy::device::MODULE,
    super::MODULE,
];

/// One home of this installation at a glance, for the asker's rights there.
pub fn summary(core: &Core, p: &crate::api::Principal, home: &str) -> Json {
    let mut attention: Vec<(u8, Json)> = Vec::new();
    // Modules: the networks devices are on that serve the home, and the
    // modules that fail. The model before the modules (host.rs).
    let mut networks = Vec::new();
    let chosen = lock(&core.model).network_homes.clone();
    let serves = |module: &str, network: &str| {
        chosen
            .get(&(module.to_owned(), network.to_owned()))
            .is_none_or(|h| h.contains(home))
    };
    {
        let mods = lock(&core.host.mods);
        for m in mods.values().filter(|m| m.enabled) {
            if FAILING.contains(&m.state.as_str()) {
                attention.push((
                    1,
                    json!({ "kind": "module_failing", "name": m.name, "module": m.id }),
                ));
            }
            let radio: Vec<&String> = m
                .connects
                .iter()
                .filter(|c| RADIO_KINDS.contains(&c.as_str()))
                .collect();
            let alone = (radio.len() == 1 && m.connects.len() == 1).then(|| radio[0].clone());
            let sole = crate::networks::sole_of(m);
            for n in &m.networks {
                let Some(kind) = n.kind.clone().or_else(|| alone.clone()) else {
                    continue;
                };
                if !serves(&m.id, &n.id) {
                    continue;
                }
                if networks.len() >= MAX_NETWORKS {
                    break;
                }
                let mut j = json!({
                    "module": m.id, "id": n.id, "type": kind,
                    "title": n.title.clone().unwrap_or_else(|| m.name.clone()),
                    "state": n.state, "radios": n.radios.len(),
                });
                if let Some(d) = n.devices {
                    j["devices"] = json!(d);
                }
                networks.push((j, sole.clone()));
            }
        }
    }
    let m = lock(&core.model);
    let several = m.homes().len() > 1;
    let networks: Vec<Json> = networks
        .into_iter()
        .filter_map(|(mut n, sole)| {
            if several {
                let (module, id) = (n["module"].as_str()?, n["id"].as_str()?);
                let count = crate::networks::on_card(&m, module, id, sole.as_deref(), home)?;
                n.as_object_mut()?.remove("devices");
                if let Some(c) = count {
                    n["devices"] = json!(c);
                }
            }
            Some(n)
        })
        .collect();
    let mut devices = 0usize;
    let mut offline = 0usize;
    for d in m.devices.values() {
        if d.hidden
            || d.home != home
            || NOT_COUNTED.contains(&d.module.as_str())
            || m.right_of(Some(&p.person), &p.rights, &d.id) < Right::See
        {
            continue;
        }
        let offline_now = d.info.availability == homesm_protocol::Availability::Offline;
        // A device built into another is a part of it: not counted again,
        // and not answering only while that device answers.
        match d.part_of.as_ref().and_then(|p| m.devices.get(p)) {
            Some(parent) => {
                if offline_now && parent.info.availability != homesm_protocol::Availability::Offline {
                    offline += 1;
                }
            }
            None => {
                devices += 1;
                if offline_now {
                    offline += 1;
                }
            }
        }
        if d.info.left_at.is_some() {
            attention.push((
                2,
                json!({ "kind": "left_network", "name": d.name, "device": d.id }),
            ));
        }
        let value = |part: &str, cap: &str, v: &str| {
            let k: ValueNames = (d.id.clone(), part.to_owned(), cap.to_owned(), v.to_owned());
            m.values.get(&k).map(|s| s.data.clone())
        };
        let mut low = false;
        for p in &d.info.parts {
            for c in &p.capabilities {
                let alarm = match c.capability.as_str() {
                    "alarm_panel" => {
                        value(&p.part, "alarm_panel", "state") == Some(Data::Text("triggered".into()))
                    }
                    "smoke" | "carbon_monoxide" => {
                        value(&p.part, &c.capability, "detected") == Some(Data::Bool(true))
                    }
                    "water_leak" => value(&p.part, "water_leak", "leak") == Some(Data::Bool(true)),
                    "battery" => {
                        low |= value(&p.part, "battery", "low") == Some(Data::Bool(true))
                            || value(&p.part, "battery", "level")
                                .and_then(|x| x.as_f64())
                                .is_some_and(|l| l <= LOW_BATTERY);
                        false
                    }
                    _ => false,
                };
                if alarm {
                    attention.push((
                        0,
                        json!({ "kind": "alarm", "name": d.name, "device": d.id, "capability": c.capability }),
                    ));
                }
            }
        }
        if low {
            attention.push((
                3,
                json!({ "kind": "battery_low", "name": d.name, "device": d.id }),
            ));
        }
    }
    attention.sort_by_key(|(rank, _)| *rank);
    let more = attention.len().saturating_sub(MAX_ATTENTION);
    let mut v = json!({
        "name": m.home_name(home),
        "devices": devices,
        "not_answering": offline,
        "networks": networks,
        "attention": attention.into_iter().take(MAX_ATTENTION).map(|(_, j)| j).collect::<Vec<_>>(),
    });
    if more > 0 {
        v["more"] = json!(more);
    }
    // Who is home there, counted, for a person who may see the household.
    if crate::presence::sees_household(&m, home, p) {
        v["people_home"] = json!(crate::presence::household(&m, home).residents_home);
    }
    drop(m);
    // The newest of a command, a rule's run and an entry of the activity log.
    let logged = {
        let m = lock(&core.model);
        lock(&core.history)
            .recent_activity()
            .filter(|a| a.home_now(|d| m.device_home(d)) == home)
            .map(|a| a.t)
            .max()
    };
    if let Some(t) = core.homes.last_active().max(logged) {
        v["last_active"] = json!(format_rfc3339(t));
    }
    v
}
