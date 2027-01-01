//! Home Assistant's discovery format (`docs/modules/mqtt.md#mqtt-discovery`):
//! the retained configs under `homeassistant/`, per entity
//! (`<component>/[<node_id>/]<object_id>/config`) and per device
//! (`device/<object_id>/config` with its components), with their
//! abbreviations written out and `~` put back, grouped by device, and each
//! entity made into a value of a part, read through its templates.

use std::collections::{BTreeMap, HashMap};

use homesm_base::{Color, Data};
use homesm_modkit::energy;
use homesm_protocol::{Limits, Part, PartCapability};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::template::{Template, render_command};
use crate::z2m;

/// The discovery prefix.
pub const PREFIX: &str = "homeassistant";
/// Configs kept, at most; entities of a device, at most.
pub const MAX_CONFIGS: usize = 2000;
const MAX_ENTITIES: usize = 48;
/// The largest config read.
pub const MAX_CONFIG: usize = 64 * 1024;
/// A select's options, at most, and the longest option in characters.
pub const MAX_OPTIONS: usize = 64;
pub const MAX_OPTION: usize = 64;
/// The longest text of a text component, in characters.
pub const MAX_TEXT: usize = 255;
/// The "left out" line of an added device whose program announces a set of
/// components that would lose parts of it.
pub const ANOTHER_SET: &str = "its program now announces another set of components; \
     remove the device and add it again to take them";
/// The "left out" line of an added device whose program announces commands
/// to topics, or with payloads, that were not listed when it was added.
pub const OTHER_COMMANDS: &str = "its program now announces commands to other topics or with other \
     payloads; remove the device and add it again to take them";
/// What a button sends when its config names no payload.
const PRESS: &str = "PRESS";

/// Abbreviations of a config's keys, as Home Assistant reads them.
const ABBREVIATIONS: &[(&str, &str)] = &[
    ("act_t", "action_topic"),
    ("act_tpl", "action_template"),
    ("atype", "automation_type"),
    ("avty", "availability"),
    ("avty_mode", "availability_mode"),
    ("avty_t", "availability_topic"),
    ("avty_tpl", "availability_template"),
    ("bri_cmd_t", "brightness_command_topic"),
    ("bri_cmd_tpl", "brightness_command_template"),
    ("bri_scl", "brightness_scale"),
    ("bri_stat_t", "brightness_state_topic"),
    ("bri_val_tpl", "brightness_value_template"),
    ("clr_temp_cmd_t", "color_temp_command_topic"),
    ("clr_temp_cmd_tpl", "color_temp_command_template"),
    ("clr_temp_k", "color_temp_kelvin"),
    ("clr_temp_stat_t", "color_temp_state_topic"),
    ("clr_temp_val_tpl", "color_temp_value_template"),
    ("cmd_t", "command_topic"),
    ("cmd_tpl", "command_template"),
    ("cmps", "components"),
    ("curr_temp_t", "current_temperature_topic"),
    ("curr_temp_tpl", "current_temperature_template"),
    ("dev", "device"),
    ("dev_cla", "device_class"),
    ("ent_cat", "entity_category"),
    ("evt_typ", "event_types"),
    ("exp_aft", "expire_after"),
    ("hs_cmd_t", "hs_command_topic"),
    ("hs_stat_t", "hs_state_topic"),
    ("hs_val_tpl", "hs_value_template"),
    ("json_attr_t", "json_attributes_topic"),
    ("lrst_t", "last_reset_topic"),
    ("lrst_val_tpl", "last_reset_value_template"),
    ("max_mirs", "max_mireds"),
    ("min_mirs", "min_mireds"),
    ("max_temp", "max_temp"),
    ("min_temp", "min_temp"),
    ("mode_cmd_t", "mode_command_topic"),
    ("mode_cmd_tpl", "mode_command_template"),
    ("mode_stat_t", "mode_state_topic"),
    ("mode_stat_tpl", "mode_state_template"),
    ("o", "origin"),
    ("obj_id", "object_id"),
    ("ops", "options"),
    ("opt", "optimistic"),
    ("p", "platform"),
    ("pct_cmd_t", "percentage_command_topic"),
    ("pct_cmd_tpl", "percentage_command_template"),
    ("pct_stat_t", "percentage_state_topic"),
    ("pct_val_tpl", "percentage_value_template"),
    ("pl", "payload"),
    ("pl_avail", "payload_available"),
    ("pl_cls", "payload_close"),
    ("pl_lock", "payload_lock"),
    ("pl_not_avail", "payload_not_available"),
    ("pl_off", "payload_off"),
    ("pl_on", "payload_on"),
    ("pl_open", "payload_open"),
    ("pl_prs", "payload_press"),
    ("pl_stop", "payload_stop"),
    ("pl_unlk", "payload_unlock"),
    ("pos_clsd", "position_closed"),
    ("pos_open", "position_open"),
    ("pos_t", "position_topic"),
    ("pos_tpl", "position_template"),
    ("pr_mode_cmd_t", "preset_mode_command_topic"),
    ("pr_mode_cmd_tpl", "preset_mode_command_template"),
    ("pr_mode_stat_t", "preset_mode_state_topic"),
    ("pr_mode_val_tpl", "preset_mode_value_template"),
    ("pr_modes", "preset_modes"),
    ("ptrn", "pattern"),
    ("set_pos_t", "set_position_topic"),
    ("set_pos_tpl", "set_position_template"),
    ("spd_rng_max", "speed_range_max"),
    ("spd_rng_min", "speed_range_min"),
    ("stat_cla", "state_class"),
    ("stat_clsd", "state_closed"),
    ("stat_closing", "state_closing"),
    ("stat_jam", "state_jammed"),
    ("stat_locked", "state_locked"),
    ("stat_off", "state_off"),
    ("stat_on", "state_on"),
    ("stat_open", "state_open"),
    ("stat_opening", "state_opening"),
    ("stat_stopped", "state_stopped"),
    ("stat_t", "state_topic"),
    ("stat_tpl", "state_template"),
    ("stat_unlocked", "state_unlocked"),
    ("stat_val_tpl", "state_value_template"),
    ("stype", "subtype"),
    ("sup_clrm", "supported_color_modes"),
    ("t", "topic"),
    ("temp_cmd_t", "temperature_command_topic"),
    ("temp_cmd_tpl", "temperature_command_template"),
    ("temp_stat_t", "temperature_state_topic"),
    ("temp_stat_tpl", "temperature_state_template"),
    ("temp_unit", "temperature_unit"),
    ("tilt_cmd_t", "tilt_command_topic"),
    ("tilt_status_t", "tilt_status_topic"),
    ("uniq_id", "unique_id"),
    ("unit_of_meas", "unit_of_measurement"),
    ("val_tpl", "value_template"),
    ("xy_cmd_t", "xy_command_topic"),
    ("xy_stat_t", "xy_state_topic"),
    ("xy_val_tpl", "xy_value_template"),
];
const DEVICE_ABBREVIATIONS: &[(&str, &str)] = &[
    ("cns", "connections"),
    ("hw", "hw_version"),
    ("ids", "identifiers"),
    ("mdl", "model"),
    ("mdl_id", "model_id"),
    ("mf", "manufacturer"),
    ("sa", "suggested_area"),
    ("sn", "serial_number"),
    ("sw", "sw_version"),
    ("via_device", "via_device"),
];
const ORIGIN_ABBREVIATIONS: &[(&str, &str)] = &[("sw", "sw_version"), ("url", "support_url")];

fn expand_keys(m: Map<String, Value>, table: &[(&str, &str)]) -> Map<String, Value> {
    m.into_iter()
        .map(|(k, v)| {
            let k = table
                .iter()
                .find(|(a, _)| *a == k)
                .map(|(_, full)| (*full).to_owned())
                .unwrap_or(k);
            (k, v)
        })
        .collect()
}

/// A config with its keys written out, `~` put back in its topics, and its
/// device's and origin's keys written out too.
pub fn expand(v: Value) -> Option<Map<String, Value>> {
    let Value::Object(m) = v else { return None };
    let mut m = expand_keys(m, ABBREVIATIONS);
    if let Some(Value::Object(d)) = m.remove("device") {
        m.insert(
            "device".into(),
            Value::Object(expand_keys(d, DEVICE_ABBREVIATIONS)),
        );
    }
    if let Some(Value::Object(o)) = m.remove("origin") {
        m.insert(
            "origin".into(),
            Value::Object(expand_keys(o, ORIGIN_ABBREVIATIONS)),
        );
    }
    if let Some(Value::Array(list)) = m.remove("availability") {
        let list = list
            .into_iter()
            .map(|a| match a {
                Value::Object(o) => Value::Object(expand_keys(o, ABBREVIATIONS)),
                x => x,
            })
            .collect();
        m.insert("availability".into(), Value::Array(list));
    }
    tilde(&mut m);
    Some(m)
}

/// Puts the base topic `~` back in the topics that start or end with it.
fn tilde(m: &mut Map<String, Value>) {
    if let Some(Value::String(base)) = m.get("~").cloned() {
        for (k, v) in m.iter_mut() {
            if (k.ends_with("_topic") || k == "topic")
                && let Value::String(s) = v
            {
                if let Some(rest) = s.strip_prefix('~') {
                    *s = format!("{base}{rest}");
                } else if let Some(rest) = s.strip_suffix('~') {
                    *s = format!("{rest}{base}");
                }
            }
        }
    }
}

/// The entities of a config topic and payload: one, or a device's
/// components, each with its component and its key.
pub fn entities(topic: &str, payload: &[u8]) -> Option<Vec<Entity>> {
    let rest = topic
        .strip_prefix(PREFIX)?
        .strip_prefix('/')?
        .strip_suffix("/config")?;
    let mut levels = rest.split('/');
    let component = levels.next()?.to_owned();
    let levels: Vec<&str> = levels.collect();
    let own = levels.last().copied().unwrap_or_default().to_owned();
    let object = levels.join("_");
    if payload.is_empty() || payload.len() > MAX_CONFIG {
        return Some(Vec::new());
    }
    let cfg = expand(serde_json::from_slice(payload).ok()?)?;
    if component == "device" {
        let device = cfg.get("device").cloned().unwrap_or(Value::Null);
        let origin = cfg.get("origin").cloned();
        let Some(Value::Object(cmps)) = cfg.get("components") else {
            return Some(Vec::new());
        };
        let shared: Map<String, Value> = cfg
            .iter()
            .filter(|(k, _)| !matches!(k.as_str(), "components" | "device" | "origin"))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let mut out = Vec::new();
        for (key, c) in cmps.iter().take(MAX_ENTITIES) {
            let Some(mut c) = expand(c.clone()) else { continue };
            let Some(platform) = c.get("platform").and_then(Value::as_str).map(str::to_owned) else {
                continue;
            };
            for (k, v) in &shared {
                c.entry(k.clone()).or_insert_with(|| v.clone());
            }
            // The device's `~` serves its components' topics too.
            tilde(&mut c);
            c.insert("device".into(), device.clone());
            if let Some(o) = &origin {
                c.insert("origin".into(), o.clone());
            }
            out.push(Entity {
                component: platform,
                key: format!("{object}_{key}"),
                own: key.clone(),
                config: c,
            });
        }
        return Some(out);
    }
    Some(vec![Entity {
        component,
        key: object,
        own,
        config: cfg,
    }])
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entity {
    pub component: String,
    /// Its topic's node and object ids, joined by `_`, or its device's node
    /// and its key among the device's components.
    pub key: String,
    /// Its own id: the topic's object id (its last level), or its key among
    /// a device's components; never its device's node.
    pub own: String,
    pub config: Map<String, Value>,
}

impl Entity {
    fn s(&self, k: &str) -> Option<String> {
        self.config.get(k).and_then(Value::as_str).map(str::to_owned)
    }
    fn n(&self, k: &str) -> Option<f64> {
        self.config.get(k).and_then(Value::as_f64)
    }
    fn word(&self, k: &str, default: &str) -> String {
        match self.config.get(k) {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Bool(b)) => b.to_string(),
            Some(Value::Number(n)) => n.to_string(),
            _ => default.to_owned(),
        }
    }
    fn name(&self) -> Option<String> {
        self.s("name").filter(|n| !n.is_empty())
    }
    /// Its program, from its origin: `Zigbee2MQTT`, `OpenMQTTGateway`.
    pub fn origin(&self) -> Option<String> {
        self.config
            .get("origin")?
            .get("name")?
            .as_str()
            .map(str::to_owned)
    }
}

/// The device an entity belongs to: the first of its device's identifiers
/// or connections, else its own unique id.
pub fn device_key(e: &Entity) -> Option<String> {
    let d = e.config.get("device");
    let first = |v: Option<&Value>| match v {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Array(a)) => a.first().and_then(|x| match x {
            Value::String(s) => Some(s.clone()),
            Value::Array(pair) => pair.get(1).and_then(Value::as_str).map(str::to_owned),
            _ => None,
        }),
        _ => None,
    };
    first(d.and_then(|d| d.get("identifiers")))
        .or_else(|| first(d.and_then(|d| d.get("connections"))))
        .or_else(|| e.s("unique_id"))
        .filter(|k| !k.is_empty())
}

/// Whose a config topic is: the node of `<prefix>/<component>/<node>/<object>/config`,
/// the first level after `device` of `<prefix>/device/<name>[/<object>]/config`,
/// and nobody's (empty) for `<prefix>/<component>/<object>/config`. An
/// account of HomeSM's broker that may publish under one node cannot
/// publish under another.
pub fn owner(topic: &str) -> &str {
    let Some(rest) = topic
        .strip_prefix(PREFIX)
        .and_then(|r| r.strip_prefix('/'))
        .and_then(|r| r.strip_suffix("/config"))
    else {
        return "";
    };
    let levels: Vec<&str> = rest.split('/').collect();
    match levels.as_slice() {
        ["device", name, ..] => name,
        [_, node, _] => node,
        _ => "",
    }
}

/// The device an entity of a config topic belongs to: its [`device_key`],
/// within the topic's [`owner`] (`<owner>/<identifier>`), so that configs
/// under one node never join a device announced under another. A device
/// whose identifier is its node's name, and one announced under nobody's
/// node, keep the identifier alone.
pub fn key_of(topic: &str, e: &Entity) -> Option<String> {
    let id = device_key(e)?;
    let o = owner(topic);
    Some(if o.is_empty() || o == id {
        id
    } else {
        format!("{o}/{id}")
    })
}

/// A device's id within this module: `mqtt_` and its key made plain.
pub fn device_id(key: &str) -> String {
    let mut s: String = key
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    s.truncate(48);
    format!("mqtt_{}", s.trim_matches('_'))
}

/// Read by this module from its own format, or published by HomeSM's own
/// face: not offered twice.
pub fn skipped(e: &Entity) -> bool {
    let o = e.origin().unwrap_or_default().to_ascii_lowercase();
    let key = device_key(e).unwrap_or_default().to_ascii_lowercase();
    o == "zigbee2mqtt" || o == "homesm" || key.starts_with("zigbee2mqtt_")
}

/// How a message becomes a value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "as", rename_all = "snake_case")]
pub enum In {
    Bool {
        on: String,
        off: String,
        invert: bool,
    },
    Number {
        factor: f64,
        offset: f64,
    },
    /// 0–`max` to percent.
    Scale {
        max: f64,
    },
    Mired,
    Kelvin,
    Words {
        map: Vec<(String, String)>,
    },
    Text,
    /// `{"x": …, "y": …}`, `{"h": …, "s": …}`, or "x,y" / "h,s".
    Color {
        hs: bool,
    },
    /// An event entity's `event_type`.
    Event {
        map: Vec<(String, String, String, Option<u8>)>,
    },
    /// A trigger: this payload on this topic.
    Trigger {
        payload: String,
        part: String,
        event: String,
        count: Option<u8>,
    },
}

/// How a value of ours becomes a command's payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "as", rename_all = "snake_case")]
pub enum Out {
    Words {
        on: String,
        off: String,
    },
    /// The command's own payload (open, close, lock).
    Fixed {
        payload: String,
    },
    Number {
        factor: f64,
        offset: f64,
        round: bool,
    },
    Mired,
    Kelvin,
    /// The device's words for the catalogue's.
    Map {
        map: Vec<(String, String)>,
    },
    /// "x,y" or "h,s".
    ColorText {
        hs: bool,
    },
    /// The value as it is: a number (at most six decimals, a whole number
    /// without a fraction) or a text.
    Value,
    /// One field of a JSON light's command.
    Json {
        field: String,
        inner: Box<Out>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HaBind {
    pub part: String,
    pub capability: String,
    pub value: String,
    pub topic: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
    pub conv: In,
    /// One of the terms its value is the sum of (a part's power drawn less
    /// its power returned, a home battery's charge power less its discharge
    /// power): its last value is held, and the value is sent once each of
    /// its terms has been heard ([`seen_held`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sum: Option<Sum>,
}

/// A bind's place in a sum ([`HaBind::sum`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sum {
    /// The sum is a home battery's power: its state is sent with it,
    /// `charging` above zero, `discharging` below it, `idle` at zero.
    #[serde(default)]
    pub state: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HaCommand {
    pub part: String,
    pub capability: String,
    /// The command, or `turn` for turn_on, turn_off and toggle.
    pub command: String,
    pub topic: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
    pub out: Out,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Avail {
    pub topic: String,
    pub on: String,
    pub off: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
}

/// A device of Home Assistant's format as this module serves it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct HaPlan {
    pub kind: Option<String>,
    pub parts: Vec<Part>,
    pub binds: Vec<HaBind>,
    pub commands: Vec<HaCommand>,
    pub availability: Vec<Avail>,
    /// `latest` (Home Assistant's default), `all` or `any`.
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub left_out: Vec<String>,
    /// Its program and version, from its configs' origin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
}

impl HaPlan {
    /// Whether an energy meter's `value` (`imported`, `exported`) reads
    /// the entity: its state topic, through its template.
    fn reads_meter(&self, e: &Entity, value: &str) -> bool {
        let (topic, template) = (e.s("state_topic"), e.s("value_template"));
        self.binds.iter().any(|b| {
            (b.capability.as_str(), b.value.as_str()) == ("energy_meter", value)
                && Some(&b.topic) == topic.as_ref()
                && b.template == template
        })
    }

    /// The part on which `capability`'s `value` reads the entity, if it
    /// does: its state topic, through its template.
    fn reads_on(&self, e: &Entity, capability: &str, value: &str) -> Option<String> {
        let (topic, template) = (e.s("state_topic"), e.s("value_template"));
        self.binds
            .iter()
            .find(|b| {
                (b.capability.as_str(), b.value.as_str()) == (capability, value)
                    && Some(&b.topic) == topic.as_ref()
                    && b.template == template
            })
            .map(|b| b.part.clone())
    }

    /// Every topic it reads.
    pub fn topics(&self) -> Vec<String> {
        let mut t: Vec<String> = self
            .binds
            .iter()
            .map(|b| b.topic.clone())
            .chain(self.availability.iter().map(|a| a.topic.clone()))
            .collect();
        t.sort();
        t.dedup();
        t
    }

    /// Every topic its commands publish to, in the order of its commands.
    pub fn command_topics(&self) -> Vec<String> {
        let mut t: Vec<String> = Vec::new();
        for c in &self.commands {
            if !t.contains(&c.topic) {
                t.push(c.topic.clone());
            }
        }
        t
    }
}

struct Builder {
    parts: Vec<(Part, Vec<PartCapability>)>,
    binds: Vec<HaBind>,
    commands: Vec<HaCommand>,
    left_out: Vec<String>,
    kinds: Vec<&'static str>,
    /// Each part of an entity's own, with the entity's key.
    owners: Vec<(String, String)>,
    /// Where its sensors of energy and power go, by entity key
    /// ([`energy_roles`]).
    roles: BTreeMap<String, EnergyRole>,
    /// The part each meter and power went to, by entity key.
    placed: BTreeMap<String, String>,
    /// Sensors placed once the others are ([`place_later`]).
    later: Vec<(Entity, EnergyRole)>,
    /// The parts of meters of energy returned that pair with none.
    alone: Vec<String>,
    /// A home battery's part.
    battery: Option<String>,
    /// The device is an inverter OpenDTU announces ([`OpenDtu`]).
    opendtu: bool,
    /// Its meters of gas, water and heat ([`other_meters`]), each with its
    /// part's id, and the totals of theirs that are readings.
    meters: Vec<(MeterOf, String)>,
    meter_readings: Vec<(String, &'static str, In)>,
}

impl Builder {
    /// The part for a capability: `main` while it does not have it, else one
    /// of the entity's own. Two entities whose keys are one id once made
    /// plain and shortened get `_2`, `_3` … (within 32 characters).
    fn part_for(&mut self, e: &Entity, capability: &str, own: bool) -> String {
        let main_has = self
            .parts
            .iter()
            .find(|(p, _)| p.part == "main")
            .is_some_and(|(_, caps)| caps.iter().any(|c| c.capability == capability));
        let id = if own || main_has {
            let base = homesm_base::ids::slug(&e.key, 32);
            let mut id = base.clone();
            let mut n = 1;
            while let Some((_, k)) = self.owners.iter().find(|(p, _)| *p == id) {
                if *k == e.key {
                    break;
                }
                n += 1;
                let tail = format!("_{n}");
                id = format!("{}{tail}", base.chars().take(32 - tail.len()).collect::<String>());
            }
            if !self.owners.iter().any(|(p, _)| *p == id) {
                self.owners.push((id.clone(), e.key.clone()));
            }
            id
        } else {
            "main".to_owned()
        };
        if !self.parts.iter().any(|(p, _)| p.part == id) {
            let label = if id == "main" {
                None
            } else {
                e.name().or_else(|| Some(e.key.replace('_', " ")))
            };
            self.parts
                .push((Part::new(id.clone(), Vec::new()).label(label), Vec::new()));
        }
        id
    }

    fn cap(&mut self, part: &str, capability: &str) -> &mut PartCapability {
        let idx = self.parts.iter().position(|(p, _)| p.part == part).unwrap_or(0);
        let caps = &mut self.parts[idx].1;
        let at = match caps.iter().position(|c| c.capability == capability) {
            Some(i) => i,
            None => {
                caps.push(PartCapability::new(capability));
                caps.len() - 1
            }
        };
        &mut caps[at]
    }

    #[allow(clippy::too_many_arguments)]
    fn read(
        &mut self,
        part: &str,
        capability: &str,
        value: &str,
        optional: bool,
        topic: Option<String>,
        template: Option<String>,
        conv: In,
    ) -> bool {
        let Some(topic) = topic.filter(|t| !t.is_empty()) else {
            return false;
        };
        let c = self.cap(part, capability);
        if optional && !c.values.iter().any(|v| v == value) {
            c.values.push(value.to_owned());
        }
        self.binds.push(HaBind {
            part: part.to_owned(),
            capability: capability.to_owned(),
            value: value.to_owned(),
            topic,
            template,
            conv,
            sum: None,
        });
        true
    }

    /// Makes the bind just read a term of its value's sum: only after a
    /// read that made one.
    fn sum(&mut self, state: bool) {
        if let Some(b) = self.binds.last_mut() {
            b.sum = Some(Sum { state });
        }
    }

    fn command(
        &mut self,
        part: &str,
        capability: &str,
        command: &str,
        topic: Option<String>,
        template: Option<String>,
        out: Out,
    ) -> bool {
        let Some(topic) = topic.filter(|t| !t.is_empty()) else {
            return false;
        };
        self.cap(part, capability);
        self.commands.push(HaCommand {
            part: part.to_owned(),
            capability: capability.to_owned(),
            command: command.to_owned(),
            topic,
            template,
            out,
        });
        true
    }

    fn limit(&mut self, part: &str, capability: &str, value: &str, l: Limits) {
        self.cap(part, capability).limits.insert(value.to_owned(), l);
    }

    fn feature(&mut self, part: &str, capability: &str, f: &str) {
        let c = self.cap(part, capability);
        if !c.features.iter().any(|x| x == f) {
            c.features.push(f.to_owned());
        }
    }
}

/// The words that say what an entity's energy is: its own name, or its own
/// id when it has none. Never its device's node or its unique id, which
/// name the device ("pv_monitor", "solar-shed") or hold a MAC address
/// ("a0feed12").
fn own_name(e: &Entity) -> String {
    e.name().unwrap_or_else(|| e.own.clone())
}

/// A sensor of energy this module may count: device class `energy` in Wh
/// or kWh, the state class `total_increasing` (a `total` may go down) and
/// no last reset (a count that starts again).
fn counted_energy(e: &Entity) -> bool {
    energy_of_class(e, "total_increasing")
}

/// A sensor of energy in Wh or kWh of the state class given, with no last
/// reset: `total_increasing` for a meter of one way ([`counted_energy`]),
/// `total` for a register that counts both ways in one and may go down
/// (its part's `net`).
fn energy_of_class(e: &Entity, class: &str) -> bool {
    let unit = e.s("unit_of_measurement").unwrap_or_default();
    e.component == "sensor"
        && e.s("device_class").as_deref() == Some("energy")
        && e.s("state_class").as_deref() == Some(class)
        && matches!(unit.as_str(), "Wh" | "kWh")
        && !e.config.contains_key("last_reset_topic")
        && !e.config.contains_key("last_reset_value_template")
}

/// A sensor of power in W or kW.
fn power_sensor(e: &Entity) -> bool {
    e.component == "sensor"
        && e.s("device_class").as_deref() == Some("power")
        && e.s("unit_of_measurement")
            .is_some_and(|u| matches!(u.as_str(), "W" | "kW"))
}

/// A battery's percentage.
fn battery_level(e: &Entity) -> bool {
    e.component == "sensor"
        && e.s("device_class").as_deref() == Some("battery")
        && e.s("unit_of_measurement").as_deref() == Some("%")
}

/// Where a sensor of energy or power goes on a device.
#[derive(Debug, Clone, PartialEq)]
enum EnergyRole {
    /// A meter of energy drawn: `imported`.
    Meter,
    /// A register of energy both ways in one, which may go down: `net`, on
    /// a part with no other energy meter.
    Net,
    /// A meter of energy returned: `exported`, beside the meter of energy
    /// drawn it pairs with (by its key), else on a part of its own.
    Out(Option<String>),
    /// A home battery's charge (`false`) or discharge (`true`): its part's
    /// `imported` or `exported`.
    Stored(bool),
    /// A home battery's percentage: its part's `energy_storage.level`.
    Level,
    /// Power drawn, or signed as the device gives it; with the key of the
    /// power returned that pairs with it, their difference.
    Power(Option<String>),
    /// Power returned: the power returned of the power drawn it pairs with
    /// (its key), else its part's power with its sign turned.
    PowerOut(Option<String>),
    /// A home battery's power: signed as the device gives it (`None`), its
    /// charge or its discharge power (`Some(true)`), with the other one's
    /// key.
    BatteryPower(Option<bool>, Option<String>),
}

/// The keys of the entities of `of`, and the one each of `out` pairs with
/// by their names ([`energy::pair_up`]).
fn pair_keys(drawn: &[&Entity], out: &[&Entity]) -> Vec<Option<String>> {
    let names = |of: &[&Entity]| -> Vec<[String; 1]> { of.iter().map(|e| [own_name(e)]).collect() };
    let (dn, on) = (names(drawn), names(out));
    let dn: Vec<[&str; 1]> = dn.iter().map(|[n]| [n.as_str()]).collect();
    let on: Vec<[&str; 1]> = on.iter().map(|[n]| [n.as_str()]).collect();
    let dn: Vec<&[&str]> = dn.iter().map(|n| n.as_slice()).collect();
    let on: Vec<&[&str]> = on.iter().map(|n| n.as_slice()).collect();
    energy::pair_up(&dn, &on)
        .into_iter()
        .map(|d| d.map(|d| drawn[d].key.clone()))
        .collect()
}

/// Where a device's sensors of energy and power go, by entity key; a
/// sensor not named is a reading or a measurement as any other.
///
/// Of the energy this module may count ([`counted_energy`]), energy drawn
/// is a meter, energy returned (returned, produced, exported, fed in…) a
/// meter of its own direction, and a battery's charge and discharge a home
/// battery's, where the device gives the battery's percentage (the first
/// charge and the first discharge); a count of a period, heat and gas are
/// none ([`homesm_modkit::energy`]). Within each direction, a phase's or a
/// tariff's share beside a total of the whole and a second total of the
/// same energy are none ([`energy::among`], by their names); for a device
/// added before with the plan `old`, a total that was a meter there stays
/// one ([`energy::among_after`]). Each meter of energy returned pairs with
/// a meter of energy drawn whose words differ from its own only by words
/// of direction ([`energy::pair_up`]), and a power returned with a power
/// drawn the same way. On a home battery, a power whose words name the
/// battery is the battery's: its charge and its discharge power, the first
/// of each, else the first signed one.
fn energy_roles(entities: &[Entity], old: Option<&HaPlan>, skip: &[String]) -> BTreeMap<String, EnergyRole> {
    #[derive(Clone, Copy, PartialEq)]
    enum Dir {
        Drawn,
        Out,
        Net,
        Charge,
        Discharge,
    }
    let level = entities.iter().find(|e| battery_level(e));
    let dir = |e: &Entity| -> Option<Dir> {
        let name = own_name(e);
        let unit = e.s("unit_of_measurement").unwrap_or_default();
        // A `total` drawn or out, no period's count: both ways in one; a
        // battery's is a reading, whatever the device's level, never a net
        // register on a part with no `energy_storage`.
        if energy_of_class(e, "total") {
            if energy::names_a_battery(&[&name]) || energy::discharges(&[&name], &unit).is_some() {
                return None;
            }
            return matches!(
                energy::counts(&[&name], &unit),
                energy::Counts::Drawn | energy::Counts::Returned
            )
            .then_some(Dir::Net)
            .filter(|_| !energy::period(&[&name]));
        }
        if !counted_energy(e) {
            return None;
        }
        match energy::counts(&[&name], &unit) {
            energy::Counts::Drawn => Some(Dir::Drawn),
            // On a home battery, a battery's energy out is its discharge
            // ("Battery Energy Out").
            energy::Counts::Returned
                if !energy::period(&[&name]) && level.is_some() && energy::names_a_battery(&[&name]) =>
            {
                Some(Dir::Discharge)
            }
            energy::Counts::Returned if !energy::period(&[&name]) => Some(Dir::Out),
            energy::Counts::Stored if !energy::period(&[&name]) && level.is_some() => {
                Some(if energy::discharges(&[&name], &unit) == Some(true) {
                    Dir::Discharge
                } else {
                    Dir::Charge
                })
            }
            _ => None,
        }
    };
    let meters = |d: Dir| -> Vec<&Entity> {
        let of: Vec<&Entity> = entities.iter().filter(|e| dir(e) == Some(d)).collect();
        let value = match d {
            Dir::Drawn | Dir::Charge => "imported",
            Dir::Net => "net",
            Dir::Out | Dir::Discharge => "exported",
        };
        let was: Vec<bool> = of
            .iter()
            .map(|e| old.is_some_and(|p| p.reads_meter(e, value)))
            .collect();
        let names: Vec<[String; 1]> = of.iter().map(|e| [own_name(e)]).collect();
        let names: Vec<[&str; 1]> = names.iter().map(|[n]| [n.as_str()]).collect();
        let names: Vec<&[&str]> = names.iter().map(|n| n.as_slice()).collect();
        of.iter()
            .copied()
            .zip(energy::among_after(&names, &was))
            .filter(|(_, among)| *among == energy::Among::Meter)
            .map(|(e, _)| e)
            .collect()
    };
    let (drawn, out) = (meters(Dir::Drawn), meters(Dir::Out));
    let mut roles = BTreeMap::new();
    for e in &drawn {
        roles.insert(e.key.clone(), EnergyRole::Meter);
    }
    // A net register beside a pair of meters drawn and returned of its own
    // words is their energy: a reading, never a second meter.
    let pairs = pair_keys(&drawn, &out);
    for e in meters(Dir::Net) {
        let of_a_pair = out.iter().zip(&pairs).any(|(o, d)| {
            d.as_ref()
                .and_then(|d| drawn.iter().find(|x| x.key == *d))
                .is_some_and(|d| energy::net_of(&[&own_name(e)], &[&own_name(d)], &[&own_name(o)]))
        });
        if !of_a_pair {
            roles.insert(e.key.clone(), EnergyRole::Net);
        }
    }
    for (e, pair) in out.iter().zip(pair_keys(&drawn, &out)) {
        roles.insert(e.key.clone(), EnergyRole::Out(pair));
    }
    let charge = meters(Dir::Charge).first().copied();
    let discharge = meters(Dir::Discharge).first().copied();
    let store = charge.is_some() || discharge.is_some();
    for (e, way) in [(charge, false), (discharge, true)] {
        if let Some(e) = e {
            roles.insert(e.key.clone(), EnergyRole::Stored(way));
        }
    }
    if store && let Some(l) = level {
        roles.insert(l.key.clone(), EnergyRole::Level);
    }
    // Powers: the battery's, then those returned beside those drawn.
    let powers: Vec<&Entity> = entities
        .iter()
        .filter(|e| power_sensor(e) && !skip.contains(&e.key))
        .collect();
    let battery: Vec<(&Entity, Option<bool>)> = powers
        .iter()
        .filter(|e| store && energy::names_a_battery(&[&own_name(e)]))
        .map(|e| {
            let unit = e.s("unit_of_measurement").unwrap_or_default();
            let name = own_name(e);
            // A battery's power out ("Battery Power Out") is its discharge
            // power.
            let out = energy::counts(&[&name], &unit) == energy::Counts::Returned;
            (*e, energy::discharges(&[&name], &unit).or(out.then_some(true)))
        })
        .collect();
    let side = |w: bool| battery.iter().find(|(_, x)| *x == Some(w)).map(|(e, _)| *e);
    let (c, d) = (side(false), side(true));
    match (c, d) {
        (None, None) => {
            if let Some((e, _)) = battery.iter().find(|(_, x)| x.is_none()) {
                roles.insert(e.key.clone(), EnergyRole::BatteryPower(None, None));
            }
        }
        (c, d) => {
            for (one, other, w) in [(c, d, false), (d, c, true)] {
                if let Some(e) = one {
                    roles.insert(
                        e.key.clone(),
                        EnergyRole::BatteryPower(Some(w), other.map(|o| o.key.clone())),
                    );
                }
            }
        }
    }
    let rest: Vec<&Entity> = powers
        .into_iter()
        .filter(|e| !roles.contains_key(&e.key))
        .collect();
    let returned = |e: &Entity| {
        let unit = e.s("unit_of_measurement").unwrap_or_default();
        energy::counts(&[&own_name(e)], &unit) == energy::Counts::Returned
    };
    let drawn: Vec<&Entity> = rest.iter().copied().filter(|e| !returned(e)).collect();
    let out: Vec<&Entity> = rest.iter().copied().filter(|e| returned(e)).collect();
    for e in &drawn {
        roles.insert(e.key.clone(), EnergyRole::Power(None));
    }
    for (e, pair) in out.iter().zip(pair_keys(&drawn, &out)) {
        if let Some(p) = &pair {
            roles.insert(p.clone(), EnergyRole::Power(Some(e.key.clone())));
        }
        roles.insert(e.key.clone(), EnergyRole::PowerOut(pair));
    }
    roles
}

/// A meter's capability, which is its part's kind too.
fn meter_capability(m: energy::Meter) -> &'static str {
    match m {
        energy::Meter::Gas => "gas_meter",
        energy::Meter::Water => "water_meter",
        energy::Meter::Heat => "heat_meter",
    }
}

/// The values of the meters of gas, water and heat that the catalogue
/// marks optional: a part lists those it has.
fn meter_value_optional(capability: &str, value: &str) -> bool {
    matches!(
        (capability, value),
        ("gas_meter", "energy" | "flow")
            | ("water_meter", "flow" | "temperature")
            | (
                "heat_meter",
                "power" | "volume" | "supply_temperature" | "return_temperature" | "flow"
            )
    )
}

/// A meter of gas, water or heat of one discovery device, a part of its
/// own: its label (its first total's name), its sensors by entity key
/// with the value each fills and how its state becomes that value, and the
/// part it had in the device's plan before.
#[derive(Debug, Clone)]
struct MeterOf {
    meter: energy::Meter,
    label: String,
    members: Vec<(String, &'static str, In)>,
    part: Option<String>,
}

impl MeterOf {
    fn has(&self, value: &str) -> bool {
        self.members.iter().any(|m| m.1 == value)
    }
}

/// A device's meters of gas, water and heat, and the totals of theirs that
/// are readings (by entity key: the reading's value and how its state
/// becomes it).
struct Others {
    meters: Vec<MeterOf>,
    readings: Vec<(String, &'static str, In)>,
}

/// A total of gas, water or heat this module may count: a sensor of the
/// state class `total_increasing` (a `total` may go down), with no last
/// reset and no word of a period ([`energy::period`]).
fn rising_total(e: &Entity) -> bool {
    e.component == "sensor"
        && e.s("state_class").as_deref() == Some("total_increasing")
        && !e.config.contains_key("last_reset_topic")
        && !e.config.contains_key("last_reset_value_template")
        && !energy::period(&[&own_name(e)])
}

/// Whether a meter's value is one its meter cannot be without, so that a
/// total of it may open a meter: a gas meter's volume or energy, a water
/// meter's volume, a heat meter's energy.
fn opens(meter: energy::Meter, value: &str) -> bool {
    match meter {
        energy::Meter::Gas => matches!(value, "volume" | "energy"),
        energy::Meter::Water => value == "volume",
        energy::Meter::Heat => value == "energy",
    }
}

/// The meters of gas, water and heat of a device's sensors
/// (`docs/development/modules.md`, "Energy totals"), by their
/// `device_class`, `unit_of_measurement`, `state_class` and own words. Its
/// totals ([`rising_total`]): energy that is heat or gas
/// ([`energy::Counts::HeatOrGas`], in Wh to GJ) is the gas meter's when
/// its words name gas ([`energy::names_gas`]), else the heat meter's;
/// energy of the class `gas` the gas meter's; a volume of the class `gas`
/// the gas meter's; a volume of the class `water` or `volume` the heat
/// meter's on a device with a heat meter's energy unless its words name
/// water and no heat, and otherwise one of the class `water` the water
/// meter's. The totals of one value of one meter are weighed by their
/// names ([`energy::among_after`], with the meters of the plan `old`): a
/// share or a second total of the same is a reading. A total joins the
/// first meter of its kind that lacks its value; one its meter cannot be
/// without ([`opens`]) else opens a meter, any other is a reading. Then,
/// on the device's meters: a `volume_flow_rate` is the meter's its words
/// name, when exactly one of those is there, or, with words that name
/// none, the device's one meter's; a power whose words say heat power and
/// a temperature whose words name a circuit's side the heat meter's; a
/// temperature whose words name water and no heat the water meter's. A
/// measurement only joins a meter that lacks its value. Each meter keeps
/// the part it had in `old`.
fn other_meters(entities: &[Entity], old: Option<&HaPlan>) -> Others {
    use energy::Meter::{Gas, Heat, Water};
    let unit = |e: &Entity| e.s("unit_of_measurement").unwrap_or_default();
    let class = |e: &Entity| e.s("device_class").unwrap_or_default();
    let number = |factor: f64| In::Number { factor, offset: 0.0 };
    let mut totals: Vec<Option<(energy::Meter, &'static str, f64)>> = vec![None; entities.len()];
    for (i, e) in entities.iter().enumerate() {
        if !rising_total(e) {
            continue;
        }
        let (name, u) = (own_name(e), unit(e));
        totals[i] = match class(e).as_str() {
            "energy" if energy::counts(&[&name], &u) == energy::Counts::HeatOrGas => energy::watt_hours(&u)
                .map(|f| (if energy::names_gas(&[&name]) { Gas } else { Heat }, "energy", f)),
            "gas" => energy::litres(&u)
                .map(|f| (Gas, "volume", f))
                .or_else(|| energy::watt_hours(&u).map(|f| (Gas, "energy", f))),
            _ => None,
        };
    }
    let heat = totals
        .iter()
        .any(|t| t.is_some_and(|t| (t.0, t.1) == (Heat, "energy")));
    for (i, e) in entities.iter().enumerate() {
        if !rising_total(e) || totals[i].is_some() {
            continue;
        }
        let water = energy::meters_named(&[&own_name(e)]) == [Water];
        let u = unit(e);
        totals[i] = match class(e).as_str() {
            "water" | "volume" if heat && !water => energy::litres(&u).map(|f| (Heat, "volume", f)),
            "water" => energy::litres(&u).map(|f| (Water, "volume", f)),
            _ => None,
        };
    }
    // Where a total was in the plan before: its meter's part.
    let was = |e: &Entity, meter: energy::Meter, value: &str| {
        old.and_then(|p| p.reads_on(e, meter_capability(meter), value))
    };
    // The totals of one value of one meter, weighed by their names: a share
    // of a whole and a second total of the same are readings.
    let reading_of = |value: &str| {
        if value == "energy" {
            "energy_total"
        } else {
            "volume_total"
        }
    };
    let mut readings: Vec<(usize, &'static str, f64)> = Vec::new();
    let mut groups: Vec<(energy::Meter, &'static str)> = Vec::new();
    for t in totals.iter().flatten() {
        if !groups.contains(&(t.0, t.1)) {
            groups.push((t.0, t.1));
        }
    }
    for (m, v) in groups {
        let of: Vec<usize> = (0..entities.len())
            .filter(|i| totals[*i].is_some_and(|t| (t.0, t.1) == (m, v)))
            .collect();
        let names: Vec<[String; 1]> = of.iter().map(|i| [own_name(&entities[*i])]).collect();
        let names: Vec<[&str; 1]> = names.iter().map(|[n]| [n.as_str()]).collect();
        let names: Vec<&[&str]> = names.iter().map(|n| n.as_slice()).collect();
        let then: Vec<bool> = of.iter().map(|i| was(&entities[*i], m, v).is_some()).collect();
        for (i, among) in of.into_iter().zip(energy::among_after(&names, &then)) {
            if among != energy::Among::Meter
                && let Some((_, v, f)) = totals[i].take()
            {
                readings.push((i, reading_of(v), f));
            }
        }
    }
    // The meters: first the totals a meter cannot be without, which open
    // one where none of their kind lacks them, then the others, which join
    // one or are readings.
    let mut out: Vec<MeterOf> = Vec::new();
    for first in [true, false] {
        for (i, (e, t)) in entities.iter().zip(&totals).enumerate() {
            let Some((meter, value, factor)) = *t else {
                continue;
            };
            if opens(meter, value) != first {
                continue;
            }
            let member = (e.key.clone(), value, number(factor));
            match out.iter().position(|m| m.meter == meter && !m.has(value)) {
                Some(m) => out[m].members.push(member),
                None if first => out.push(MeterOf {
                    meter,
                    label: e.name().unwrap_or_else(|| e.key.replace('_', " ")),
                    members: vec![member],
                    part: None,
                }),
                None => readings.push((i, reading_of(value), factor)),
            }
        }
    }
    readings.sort_by_key(|r| r.0);
    let found = |m: energy::Meter| out.iter().any(|o| o.meter == m);
    let mut measured: Vec<(energy::Meter, String, &'static str, In)> = Vec::new();
    for (i, (e, t)) in entities.iter().zip(&totals).enumerate() {
        if e.component != "sensor" || t.is_some() || readings.iter().any(|r| r.0 == i) {
            continue;
        }
        let (name, u) = (own_name(e), unit(e));
        let temperature = || {
            z2m::unit_of(&u)
                .filter(|x| x.0 == "temperature")
                .map(|(_, factor, offset)| In::Number { factor, offset })
        };
        let m = match class(e).as_str() {
            "volume_flow_rate" => energy::litres_a_minute(&u).and_then(|f| {
                let named = energy::meters_named(&[&name]);
                let here: Vec<energy::Meter> = if named.is_empty() {
                    [Gas, Water, Heat].into_iter().filter(|m| found(*m)).collect()
                } else {
                    named.into_iter().filter(|m| found(*m)).collect()
                };
                match here[..] {
                    [m] => Some((m, "flow", number(f))),
                    _ => None,
                }
            }),
            _ if power_sensor(e) && found(Heat) && energy::heat_power(&[&name]) => {
                Some((Heat, "power", number_in(Some(&u))))
            }
            "temperature" => match energy::side(&[&name]) {
                Some(energy::Side::Supply) if found(Heat) => {
                    temperature().map(|c| (Heat, "supply_temperature", c))
                }
                Some(energy::Side::Return) if found(Heat) => {
                    temperature().map(|c| (Heat, "return_temperature", c))
                }
                _ if found(Water) && energy::meters_named(&[&name]) == [Water] => {
                    temperature().map(|c| (Water, "temperature", c))
                }
                _ => None,
            },
            _ => None,
        };
        if let Some((meter, value, conv)) = m {
            measured.push((meter, e.key.clone(), value, conv));
        }
    }
    for (meter, key, value, conv) in measured {
        if let Some(m) = out.iter().position(|m| m.meter == meter && !m.has(value)) {
            out[m].members.push((key, value, conv));
        }
    }
    // Each meter keeps the part one of its totals had, where no meter
    // before it took that part.
    for m in 0..out.len() {
        let had = out[m].members.iter().find_map(|(key, value, _)| {
            let e = entities.iter().find(|e| e.key == *key)?;
            was(e, out[m].meter, value)
        });
        if let Some(id) = had
            && !out[..m].iter().any(|o| o.part.as_deref() == Some(id.as_str()))
        {
            out[m].part = Some(id);
        }
    }
    Others {
        meters: out,
        readings: readings
            .into_iter()
            .map(|(i, value, factor)| (entities[i].key.clone(), value, number(factor)))
            .collect(),
    }
}

/// A sensor of a meter of gas, water or heat, on its meter's part
/// (`gas`, `water`, `heat`, `gas_2`… for a second), which is of that kind.
/// Whether it placed the sensor.
fn meter_sensor(b: &mut Builder, e: &Entity) -> bool {
    if let Some((_, value, conv)) = b.meter_readings.iter().find(|x| x.0 == e.key).cloned() {
        let part = b.part_for(e, "reading", true);
        b.read(
            &part,
            "reading",
            value,
            true,
            e.s("state_topic"),
            e.s("value_template"),
            conv,
        );
        return true;
    }
    let Some((m, id)) = b
        .meters
        .iter()
        .find(|(m, _)| m.members.iter().any(|x| x.0 == e.key))
    else {
        return false;
    };
    let cap = meter_capability(m.meter);
    let label = m.label.clone();
    let id = id.clone();
    let Some((_, value, conv)) = m.members.iter().find(|x| x.0 == e.key).cloned() else {
        return false;
    };
    if !b.parts.iter().any(|(p, _)| p.part == id) {
        b.parts.push((
            Part::new(id.clone(), Vec::new()).kind(cap).label(label),
            Vec::new(),
        ));
    }
    b.read(
        &id,
        cap,
        value,
        meter_value_optional(cap, value),
        e.s("state_topic"),
        e.s("value_template"),
        conv,
    );
    true
}

fn number_in(unit: Option<&str>) -> In {
    let (_, factor, offset) = z2m::unit_of(unit.unwrap_or_default()).unwrap_or(("number", 1.0, 0.0));
    In::Number { factor, offset }
}

/// The same with its sign turned, for what goes out.
fn turned(conv: In) -> In {
    match conv {
        In::Number { factor, offset } => In::Number {
            factor: -factor,
            offset: -offset,
        },
        c => c,
    }
}

/// A sensor of energy or power, placed by its role ([`energy_roles`]): a
/// meter of energy drawn and a power where any such value goes, a meter of
/// energy returned that pairs with none on a part of its own, a home
/// battery's level on a part of its own; the others, which go beside
/// another, once the others are ([`place_later`]).
fn place_energy(b: &mut Builder, e: &Entity, role: &EnergyRole) {
    let unit = e.s("unit_of_measurement");
    let (topic, tpl) = (e.s("state_topic"), e.s("value_template"));
    let conv = number_in(unit.as_deref());
    match role {
        EnergyRole::Meter => {
            let part = b.part_for(e, "energy_meter", false);
            b.read(&part, "energy_meter", "imported", false, topic, tpl, conv);
            b.placed.insert(e.key.clone(), part);
            b.kinds.push("power_meter");
        }
        EnergyRole::Out(None) => {
            let part = b.part_for(e, "energy_meter", true);
            b.read(&part, "energy_meter", "exported", true, topic, tpl, conv);
            b.placed.insert(e.key.clone(), part.clone());
            b.alone.push(part);
        }
        EnergyRole::Net => {
            // A register the name gives as energy out rises with what went
            // out: turned, a rise is energy returned.
            let out = energy::counts(&[&own_name(e)], unit.as_deref().unwrap_or_default())
                == energy::Counts::Returned;
            let conv = if out { turned(conv) } else { conv };
            let part = b.part_for(e, "energy_meter", false);
            b.read(&part, "energy_meter", "net", true, topic, tpl, conv);
            b.placed.insert(e.key.clone(), part);
            b.kinds.push("power_meter");
        }
        EnergyRole::Level => {
            let part = b.part_for(e, "energy_storage", true);
            b.read(&part, "energy_storage", "level", false, topic, tpl, conv);
            b.battery = Some(part);
        }
        EnergyRole::Power(pair) => {
            let part = b.part_for(e, "power_measurement", false);
            if b.read(&part, "power_measurement", "power", false, topic, tpl, conv) && pair.is_some() {
                b.sum(false);
            }
            b.placed.insert(e.key.clone(), part);
            b.kinds.push("power_meter");
        }
        _ => {
            // A power says what the device is where it is seen, as any
            // power does.
            if matches!(role, EnergyRole::PowerOut(_) | EnergyRole::BatteryPower(..)) {
                b.kinds.push("power_meter");
            }
            b.later.push((e.clone(), role.clone()));
        }
    }
}

/// The sensors placed beside others ([`place_energy`]), once the others
/// are: energy and power returned beside what they pair with, a home
/// battery's, and a power returned that pairs with none on the part of a
/// meter of energy returned that pairs with none (else where any power
/// goes), its sign turned.
fn place_later(b: &mut Builder) {
    let later = std::mem::take(&mut b.later);
    let mut alone_power = Vec::new();
    for (e, role) in later {
        let unit = e.s("unit_of_measurement");
        let (topic, tpl) = (e.s("state_topic"), e.s("value_template"));
        let conv = number_in(unit.as_deref());
        match &role {
            EnergyRole::Out(Some(pair)) => {
                let part = b
                    .placed
                    .get(pair)
                    .cloned()
                    .unwrap_or_else(|| b.part_for(&e, "energy_meter", true));
                b.read(&part, "energy_meter", "exported", true, topic, tpl, conv);
            }
            EnergyRole::PowerOut(Some(pair)) => {
                let part = b
                    .placed
                    .get(pair)
                    .cloned()
                    .unwrap_or_else(|| b.part_for(&e, "power_measurement", true));
                if b.read(
                    &part,
                    "power_measurement",
                    "power",
                    false,
                    topic,
                    tpl,
                    turned(conv),
                ) {
                    b.sum(false);
                }
            }
            EnergyRole::Stored(out) => {
                let Some(part) = b.battery.clone() else { continue };
                let value = if *out { "exported" } else { "imported" };
                b.read(&part, "energy_meter", value, *out, topic, tpl, conv);
            }
            EnergyRole::BatteryPower(way, _) => {
                let Some(part) = b.battery.clone() else { continue };
                let conv = if *way == Some(true) { turned(conv) } else { conv };
                if b.read(&part, "power_measurement", "power", false, topic, tpl, conv) && way.is_some() {
                    b.sum(true);
                }
            }
            EnergyRole::PowerOut(None) => alone_power.push(e),
            _ => {}
        }
    }
    for e in alone_power {
        let has_power = |b: &Builder, part: &str| {
            b.parts
                .iter()
                .any(|(p, caps)| p.part == part && caps.iter().any(|c| c.capability == "power_measurement"))
        };
        // A part of energy out alone only where its total shares the power's
        // words (the first such in the order of the config topics), never
        // one of other words (a part of energy out alone is labelled with
        // its total's name); else `main` where it holds no energy meter and
        // no power, else a part of its own: never beside a meter of energy
        // drawn or a net register.
        let name = own_name(&e);
        let words_of = |b: &Builder, part: &str| {
            b.parts.iter().any(|(p, _)| {
                p.part == part
                    && p.label
                        .as_deref()
                        .is_some_and(|l| energy::shares_words(&[&name], &[l]))
            })
        };
        let metered = |b: &Builder, part: &str| {
            b.binds
                .iter()
                .any(|x| x.part == part && x.capability == "energy_meter")
        };
        let first = b
            .alone
            .iter()
            .find(|p| !has_power(b, p) && words_of(b, p))
            .cloned();
        let part = match first {
            Some(p) => p,
            None if !has_power(b, "main") && !metered(b, "main") => {
                b.part_for(&e, "power_measurement", false)
            }
            None => b.part_for(&e, "power_measurement", true),
        };
        let conv = turned(number_in(e.s("unit_of_measurement").as_deref()));
        b.read(
            &part,
            "power_measurement",
            "power",
            false,
            e.s("state_topic"),
            e.s("value_template"),
            conv,
        );
    }
}

/// What a device whose maker is "OpenDTU" is, by the shape OpenDTU gives
/// its configs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenDtu {
    /// An inverter: a model other than "OpenDTU" and sensors whose config
    /// topic is `…/dtu_<serial>/ch<N>_<field>/config` ([`opendtu_field`]),
    /// reached through the DTU (`via_device`) or not (older OpenDTU
    /// releases, up to at least v23.9).
    Inverter,
    /// The DTU itself: maker and model "OpenDTU". Its totals and powers
    /// ("Yield Total", "Yield Day", "AC Power") sum its inverters'. It has
    /// no kind.
    Dtu,
    /// Any other (OpenDTU-OnBattery's battery, solar charger or power
    /// limiter), which sits behind the inverters, whose AC yield counts its
    /// energy once. It has no kind.
    Other,
}

/// A device's maker or model, as its config says.
fn device_word(e: &Entity, k: &str) -> String {
    e.config
        .get("device")
        .and_then(|d| d.get(k))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// What a device is, when its maker is "OpenDTU" ([`OpenDtu`]). Of the
/// DTU and every other one that is no inverter, the totals and powers are
/// readings only, never an energy meter or a part's power
/// ([`energy_roles`] is not asked), and the device has no kind.
fn opendtu_device(entities: &[Entity]) -> Option<OpenDtu> {
    let ours: Vec<&Entity> = entities
        .iter()
        .filter(|e| device_word(e, "manufacturer") == "OpenDTU")
        .collect();
    if ours.is_empty() {
        None
    } else if ours.iter().any(|e| device_word(e, "model") == "OpenDTU") {
        Some(OpenDtu::Dtu)
    } else if ours.iter().any(|e| opendtu_field(e).is_some()) {
        Some(OpenDtu::Inverter)
    } else {
        Some(OpenDtu::Other)
    }
}

/// An OpenDTU inverter's field by its config topic,
/// `…/dtu_<serial>/ch<N>_<field>/config`: its channel (0 the inverter's AC
/// side, 1, 2… its DC inputs) and its field.
fn opendtu_field(e: &Entity) -> Option<(u32, &str)> {
    let (n, field) = e.own.strip_prefix("ch")?.split_once('_')?;
    let n = n.parse().ok()?;
    (e.key.starts_with("dtu_") && e.key.ends_with(&format!("_{}", e.own))).then_some((n, field))
}

/// A DC input's field that is not mapped: its day's yield, its total and
/// its irradiation, so that every input's power, voltage and current find
/// a part within the parts a device may have.
fn opendtu_left(e: &Entity) -> bool {
    opendtu_field(e).is_some_and(|(n, f)| n > 0 && matches!(f, "YieldDay" | "YieldTotal" | "Irradiation"))
}

/// One of an OpenDTU inverter's sensors, by OpenDTU's own id of it,
/// `ch<N>_<field>` ([`opendtu_field`]): its AC power (`ch0_Power`) is the
/// main part's power with its sign turned, as it produces; its lifetime
/// yield (`ch0_YieldTotal`, kWh) the main part's `exported`, with no
/// `imported`; its AC voltage and current and its temperature
/// (`ch0_Temperature`) the main part's, the day's highest temperature
/// (`ch0_MaxTemperature`) a reading; each DC input, a panel string, the
/// part `pv1`, `pv2`… of its input with readings of its power (above zero
/// while it produces), voltage and current, never a power measured.
/// Everything else (the day's yield, the DC power, the efficiency) is what
/// any sensor is, a reading at most. Whether it placed the sensor.
fn opendtu_sensor(b: &mut Builder, e: &Entity) -> bool {
    let Some((ch, field)) = opendtu_field(e) else {
        return false;
    };
    let unit = e.s("unit_of_measurement");
    let (topic, tpl) = (e.s("state_topic"), e.s("value_template"));
    let conv = number_in(unit.as_deref());
    let (part, cap, value, optional, conv) = match (ch, field) {
        (0, "Power") => (
            "main".to_owned(),
            "power_measurement",
            "power",
            false,
            turned(conv),
        ),
        (0, "YieldTotal") => ("main".to_owned(), "energy_meter", "exported", true, conv),
        (0, "Voltage") => ("main".to_owned(), "power_measurement", "voltage", true, conv),
        (0, "Current") => ("main".to_owned(), "power_measurement", "current", true, conv),
        (0, "Temperature") => (
            "main".to_owned(),
            "temperature_measurement",
            "temperature",
            false,
            conv,
        ),
        (0, "MaxTemperature") => (
            b.part_for(e, "reading", true),
            "reading",
            "temperature",
            true,
            conv,
        ),
        (n, "Power") if n > 0 => (format!("pv{n}"), "reading", "power", true, conv),
        (n, "Voltage") if n > 0 => (format!("pv{n}"), "reading", "voltage", true, conv),
        (n, "Current") if n > 0 => (format!("pv{n}"), "reading", "current", true, conv),
        _ => return false,
    };
    if !b.parts.iter().any(|(p, _)| p.part == part) {
        let label = (part != "main").then(|| format!("CH{ch}"));
        b.parts
            .push((Part::new(part.clone(), Vec::new()).label(label), Vec::new()));
    }
    b.read(&part, cap, value, optional, topic, tpl, conv);
    true
}

fn sensor(b: &mut Builder, e: &Entity) {
    if b.opendtu && opendtu_sensor(b, e) {
        return;
    }
    if meter_sensor(b, e) {
        return;
    }
    if let Some(role) = b.roles.get(&e.key).cloned() {
        place_energy(b, e, &role);
        return;
    }
    let unit = e.s("unit_of_measurement");
    let class = e.s("device_class").unwrap_or_default();
    let total = e.s("state_class").is_some_and(|s| s.starts_with("total"));
    let topic = e.s("state_topic");
    let tpl = e.s("value_template");
    let u = unit.as_deref();
    let known: Option<(&str, &str, bool, &'static str)> = match class.as_str() {
        "temperature" => Some(("temperature_measurement", "temperature", false, "climate_sensor")),
        "humidity" => Some(("humidity_measurement", "humidity", false, "climate_sensor")),
        "pressure" | "atmospheric_pressure"
            if u.is_some_and(|u| matches!(u, "hPa" | "mbar" | "kPa" | "Pa" | "bar")) =>
        {
            Some(("pressure_measurement", "pressure", false, ""))
        }
        "illuminance" if u == Some("lx") => {
            Some(("illuminance_measurement", "illuminance", false, "light_sensor"))
        }
        "battery" if u == Some("%") => Some(("battery", "level", false, "")),
        "voltage" if u.is_some_and(|u| matches!(u, "V" | "mV")) => {
            Some(("power_measurement", "voltage", true, ""))
        }
        "current" if u.is_some_and(|u| matches!(u, "A" | "mA")) => {
            Some(("power_measurement", "current", true, ""))
        }
        "carbon_dioxide" if u == Some("ppm") => Some(("co2_measurement", "co2", false, "air_quality_sensor")),
        "pm25" => Some(("pm25_measurement", "pm25", false, "air_quality_sensor")),
        "pm10" => Some(("pm10_measurement", "pm10", false, "air_quality_sensor")),
        "signal_strength" if u == Some("dBm") => Some(("signal", "strength", true, "")),
        _ => None,
    };
    if let Some((cap, value, optional, kind)) = known {
        let part = b.part_for(e, cap, false);
        b.read(&part, cap, value, optional, topic, tpl, number_in(u));
        if !kind.is_empty() {
            b.kinds.push(kind);
        }
        return;
    }
    if e.s("entity_category").as_deref() == Some("config") {
        b.left_out.push(e.name().unwrap_or_else(|| e.key.clone()));
        return;
    }
    // A reading of its own: by its unit, a total with a `total…` state
    // class (energy that is not drawn among them), a text without a unit.
    let (value, conv) = match u.and_then(z2m::unit_of) {
        Some((v, factor, offset)) => {
            let v = if total {
                match v {
                    "volume" => "volume_total",
                    "length" => "length_total",
                    "time" => "time_total",
                    "number" => "count_total",
                    "energy" | "energy_total" => "energy_total",
                    v => v,
                }
            } else if v == "energy_total" {
                "energy"
            } else {
                v
            };
            (v, In::Number { factor, offset })
        }
        None if u.is_none() => ("text", In::Text),
        None => {
            b.left_out.push(e.name().unwrap_or_else(|| e.key.clone()));
            return;
        }
    };
    let part = b.part_for(e, "reading", true);
    b.read(&part, "reading", value, true, topic, tpl, conv);
}

fn binary_sensor(b: &mut Builder, e: &Entity) {
    let on = e.word("payload_on", "ON");
    let off = e.word("payload_off", "OFF");
    let class = e.s("device_class").unwrap_or_default();
    let topic = e.s("state_topic");
    let tpl = e.s("value_template");
    let known = match class.as_str() {
        "door" | "window" | "opening" | "garage_door" => Some(("contact", "open", false, "contact_sensor")),
        "motion" | "occupancy" | "presence" => Some(("occupancy", "occupied", false, "motion_sensor")),
        "moisture" => Some(("water_leak", "leak", false, "leak_sensor")),
        "smoke" => Some(("smoke", "detected", false, "smoke_sensor")),
        "carbon_monoxide" => Some(("carbon_monoxide", "detected", false, "")),
        "battery" => Some(("battery", "low", true, "")),
        _ => None,
    };
    let conv = In::Bool {
        on,
        off,
        invert: false,
    };
    match known {
        Some((cap, value, optional, kind)) => {
            let part = b.part_for(e, cap, false);
            b.read(&part, cap, value, optional, topic, tpl, conv);
            if !kind.is_empty() {
                b.kinds.push(kind);
            }
        }
        None => {
            let part = b.part_for(e, "reading", true);
            let In::Bool { on, off, .. } = conv else { return };
            let map = vec![(on, "on".to_owned()), (off, "off".to_owned())];
            b.read(&part, "reading", "text", true, topic, tpl, In::Words { map });
        }
    }
}

fn switch(b: &mut Builder, e: &Entity) {
    let part = b.part_for(e, "onoff", false);
    let on = e.word("payload_on", "ON");
    let off = e.word("payload_off", "OFF");
    let son = e
        .config
        .get("state_on")
        .map(|_| e.word("state_on", &on))
        .unwrap_or_else(|| on.clone());
    let soff = e
        .config
        .get("state_off")
        .map(|_| e.word("state_off", &off))
        .unwrap_or_else(|| off.clone());
    b.read(
        &part,
        "onoff",
        "on",
        false,
        e.s("state_topic"),
        e.s("value_template"),
        In::Bool {
            on: son,
            off: soff,
            invert: false,
        },
    );
    if !b.command(
        &part,
        "onoff",
        "turn",
        e.s("command_topic"),
        None,
        Out::Words { on, off },
    ) {
        b.left_out.push(format!(
            "{} (no command topic)",
            e.name().unwrap_or_else(|| e.key.clone())
        ));
    }
    b.kinds.push("switch");
}

fn light(b: &mut Builder, e: &Entity) {
    let part = b.part_for(e, "onoff", false);
    let modes: Vec<String> = e
        .config
        .get("supported_color_modes")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect())
        .unwrap_or_default();
    let kelvin = e
        .config
        .get("color_temp_kelvin")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if e.s("schema").as_deref() == Some("json") {
        let st = e.s("state_topic");
        let cmd = e.s("command_topic");
        let scale = e.n("brightness_scale").unwrap_or(255.0);
        let path = |f: &str| Some(format!("{{{{ value_json.{f} }}}}"));
        b.read(
            &part,
            "onoff",
            "on",
            false,
            st.clone(),
            path("state"),
            In::Bool {
                on: "ON".into(),
                off: "OFF".into(),
                invert: false,
            },
        );
        b.command(
            &part,
            "onoff",
            "turn",
            cmd.clone(),
            None,
            Out::Json {
                field: "state".into(),
                inner: Box::new(Out::Words {
                    on: "ON".into(),
                    off: "OFF".into(),
                }),
            },
        );
        let dims = e
            .config
            .get("brightness")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || modes.iter().any(|m| m != "onoff");
        if dims {
            b.read(
                &part,
                "level",
                "level",
                false,
                st.clone(),
                path("brightness"),
                In::Scale { max: scale },
            );
            b.command(
                &part,
                "level",
                "set_level",
                cmd.clone(),
                None,
                Out::Json {
                    field: "brightness".into(),
                    inner: Box::new(Out::Number {
                        factor: scale / 100.0,
                        offset: 0.0,
                        round: true,
                    }),
                },
            );
            b.feature(&part, "level", "transition");
        }
        if modes.iter().any(|m| m == "color_temp") {
            let (i, o) = if kelvin {
                (In::Kelvin, Out::Kelvin)
            } else {
                (In::Mired, Out::Mired)
            };
            b.read(
                &part,
                "color_temperature",
                "kelvin",
                false,
                st.clone(),
                path("color_temp"),
                i,
            );
            b.command(
                &part,
                "color_temperature",
                "set_color_temperature",
                cmd.clone(),
                None,
                Out::Json {
                    field: "color_temp".into(),
                    inner: Box::new(o),
                },
            );
        }
        if modes
            .iter()
            .any(|m| matches!(m.as_str(), "xy" | "hs" | "rgb" | "rgbw" | "rgbww"))
        {
            let hs = modes.iter().any(|m| m == "hs") && !modes.iter().any(|m| m == "xy");
            b.read(
                &part,
                "color",
                "color",
                false,
                st,
                path("color"),
                In::Color { hs },
            );
            b.command(
                &part,
                "color",
                "set_color",
                cmd,
                None,
                Out::Json {
                    field: "color".into(),
                    inner: Box::new(Out::ColorText { hs }),
                },
            );
        }
    } else {
        let on = e.word("payload_on", "ON");
        let off = e.word("payload_off", "OFF");
        b.read(
            &part,
            "onoff",
            "on",
            false,
            e.s("state_topic"),
            e.s("state_value_template"),
            In::Bool {
                on: on.clone(),
                off: off.clone(),
                invert: false,
            },
        );
        b.command(
            &part,
            "onoff",
            "turn",
            e.s("command_topic"),
            None,
            Out::Words { on, off },
        );
        let scale = e.n("brightness_scale").unwrap_or(255.0);
        if e.s("brightness_command_topic").is_some() {
            b.read(
                &part,
                "level",
                "level",
                false,
                e.s("brightness_state_topic"),
                e.s("brightness_value_template"),
                In::Scale { max: scale },
            );
            b.command(
                &part,
                "level",
                "set_level",
                e.s("brightness_command_topic"),
                e.s("brightness_command_template"),
                Out::Number {
                    factor: scale / 100.0,
                    offset: 0.0,
                    round: true,
                },
            );
        }
        if e.s("color_temp_command_topic").is_some() {
            let (i, o) = if kelvin {
                (In::Kelvin, Out::Kelvin)
            } else {
                (In::Mired, Out::Mired)
            };
            b.read(
                &part,
                "color_temperature",
                "kelvin",
                false,
                e.s("color_temp_state_topic"),
                e.s("color_temp_value_template"),
                i,
            );
            b.command(
                &part,
                "color_temperature",
                "set_color_temperature",
                e.s("color_temp_command_topic"),
                e.s("color_temp_command_template"),
                o,
            );
        }
        let (xy, hs) = (e.s("xy_command_topic"), e.s("hs_command_topic"));
        if xy.is_some() || hs.is_some() {
            let use_hs = xy.is_none();
            let (st, tpl) = if use_hs {
                (e.s("hs_state_topic"), e.s("hs_value_template"))
            } else {
                (e.s("xy_state_topic"), e.s("xy_value_template"))
            };
            b.read(&part, "color", "color", false, st, tpl, In::Color { hs: use_hs });
            b.command(
                &part,
                "color",
                "set_color",
                if use_hs { hs } else { xy },
                None,
                Out::ColorText { hs: use_hs },
            );
        }
    }
    b.kinds.push("light");
}

fn cover(b: &mut Builder, e: &Entity) {
    let part = b.part_for(e, "window_covering", false);
    let cmd = e.s("command_topic");
    for (command, key, default) in [
        ("open", "payload_open", "OPEN"),
        ("close", "payload_close", "CLOSE"),
        ("stop", "payload_stop", "STOP"),
    ] {
        b.command(
            &part,
            "window_covering",
            command,
            cmd.clone(),
            None,
            Out::Fixed {
                payload: e.word(key, default),
            },
        );
    }
    let open = e.n("position_open").unwrap_or(100.0);
    let closed = e.n("position_closed").unwrap_or(0.0);
    if open != closed {
        let factor = 100.0 / (open - closed);
        let offset = -closed * factor;
        if e.s("position_topic").is_some() {
            b.read(
                &part,
                "window_covering",
                "position",
                false,
                e.s("position_topic"),
                e.s("position_template"),
                In::Number { factor, offset },
            );
            b.feature(&part, "window_covering", "position");
        }
        if b.command(
            &part,
            "window_covering",
            "set_position",
            e.s("set_position_topic"),
            e.s("set_position_template"),
            Out::Number {
                factor: 1.0 / factor,
                offset: closed,
                round: true,
            },
        ) {
            b.feature(&part, "window_covering", "position");
        }
    }
    let map = vec![
        (e.word("state_opening", "opening"), "opening".to_owned()),
        (e.word("state_closing", "closing"), "closing".to_owned()),
        (e.word("state_stopped", "stopped"), "stopped".to_owned()),
        (e.word("state_open", "open"), "stopped".to_owned()),
        (e.word("state_closed", "closed"), "stopped".to_owned()),
    ];
    b.read(
        &part,
        "window_covering",
        "moving",
        false,
        e.s("state_topic"),
        e.s("value_template"),
        In::Words { map },
    );
    b.kinds.push("blind");
}

fn lock(b: &mut Builder, e: &Entity) {
    let part = b.part_for(e, "lock", false);
    b.command(
        &part,
        "lock",
        "lock",
        e.s("command_topic"),
        e.s("command_template"),
        Out::Fixed {
            payload: e.word("payload_lock", "LOCK"),
        },
    );
    b.command(
        &part,
        "lock",
        "unlock",
        e.s("command_topic"),
        e.s("command_template"),
        Out::Fixed {
            payload: e.word("payload_unlock", "UNLOCK"),
        },
    );
    let map = vec![
        (e.word("state_locked", "LOCKED"), "locked".to_owned()),
        (e.word("state_unlocked", "UNLOCKED"), "unlocked".to_owned()),
        (e.word("state_jammed", "JAMMED"), "jammed".to_owned()),
    ];
    b.read(
        &part,
        "lock",
        "state",
        false,
        e.s("state_topic"),
        e.s("value_template"),
        In::Words { map },
    );
    b.kinds.push("lock");
}

const HA_MODES: &[(&str, &str)] = &[
    ("off", "off"),
    ("heat", "heat"),
    ("cool", "cool"),
    ("auto", "auto"),
    ("heat_cool", "auto"),
    ("dry", "dry"),
    ("fan_only", "fan_only"),
];
const HA_ACTIONS: &[(&str, &str)] = &[
    ("off", "idle"),
    ("idle", "idle"),
    ("heating", "heating"),
    ("cooling", "cooling"),
    ("fan", "fan"),
    ("drying", "drying"),
    ("defrosting", "defrosting"),
    ("preheating", "preheating"),
];

fn climate(b: &mut Builder, e: &Entity) {
    let part = b.part_for(e, "thermostat", false);
    let fahrenheit = e.s("temperature_unit").as_deref() == Some("F");
    let (factor, offset) = if fahrenheit {
        (5.0 / 9.0, -160.0 / 9.0)
    } else {
        (1.0, 0.0)
    };
    b.read(
        &part,
        "thermostat",
        "setpoint",
        false,
        e.s("temperature_state_topic"),
        e.s("temperature_state_template"),
        In::Number { factor, offset },
    );
    b.command(
        &part,
        "thermostat",
        "set_setpoint",
        e.s("temperature_command_topic"),
        e.s("temperature_command_template"),
        Out::Number {
            factor: 1.0 / factor,
            offset: -offset / factor,
            round: false,
        },
    );
    let device_modes: Vec<String> = e
        .config
        .get("modes")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect())
        .unwrap_or_else(|| {
            ["auto", "off", "cool", "heat", "dry", "fan_only"]
                .iter()
                .map(|s| (*s).to_owned())
                .collect()
        });
    let map: Vec<(String, String)> = device_modes
        .iter()
        .filter_map(|m| {
            HA_MODES
                .iter()
                .find(|(h, _)| h == m)
                .map(|(_, o)| (m.clone(), (*o).to_owned()))
        })
        .collect();
    if !map.is_empty() {
        let mut options: Vec<String> = Vec::new();
        for (_, o) in &map {
            if !options.contains(o) {
                options.push(o.clone());
            }
        }
        b.read(
            &part,
            "thermostat",
            "mode",
            false,
            e.s("mode_state_topic"),
            e.s("mode_state_template"),
            In::Words { map: map.clone() },
        );
        b.command(
            &part,
            "thermostat",
            "set_mode",
            e.s("mode_command_topic"),
            e.s("mode_command_template"),
            Out::Map { map },
        );
        let mut l = Limits::new();
        l.options = Some(options);
        b.limit(&part, "thermostat", "mode", l);
    }
    let actions = HA_ACTIONS
        .iter()
        .map(|(h, o)| ((*h).to_owned(), (*o).to_owned()))
        .collect();
    b.read(
        &part,
        "thermostat",
        "action",
        true,
        e.s("action_topic"),
        e.s("action_template"),
        In::Words { map: actions },
    );
    if let (Some(lo), Some(hi)) = (e.n("min_temp"), e.n("max_temp")) {
        let mut l = Limits::new();
        l.min = Some(lo * factor + offset);
        l.max = Some(hi * factor + offset);
        b.limit(&part, "thermostat", "setpoint", l);
    }
    if e.s("current_temperature_topic").is_some() {
        let tpart = b.part_for(e, "temperature_measurement", false);
        b.read(
            &tpart,
            "temperature_measurement",
            "temperature",
            false,
            e.s("current_temperature_topic"),
            e.s("current_temperature_template"),
            In::Number { factor, offset },
        );
    }
    b.kinds.push("thermostat");
}

fn fan(b: &mut Builder, e: &Entity) {
    let part = b.part_for(e, "onoff", false);
    let on = e.word("payload_on", "ON");
    let off = e.word("payload_off", "OFF");
    b.read(
        &part,
        "onoff",
        "on",
        false,
        e.s("state_topic"),
        e.s("state_value_template"),
        In::Bool {
            on: on.clone(),
            off: off.clone(),
            invert: false,
        },
    );
    b.command(
        &part,
        "onoff",
        "turn",
        e.s("command_topic"),
        e.s("command_template"),
        Out::Words { on, off },
    );
    if e.s("percentage_command_topic").is_some() {
        let lo = e.n("speed_range_min").unwrap_or(1.0);
        let hi = e.n("speed_range_max").unwrap_or(100.0);
        if hi > lo {
            let factor = 100.0 / (hi - lo + 1.0);
            b.read(
                &part,
                "fan",
                "speed",
                false,
                e.s("percentage_state_topic"),
                e.s("percentage_value_template"),
                In::Number {
                    factor,
                    offset: -(lo - 1.0) * factor,
                },
            );
            b.command(
                &part,
                "fan",
                "set_speed",
                e.s("percentage_command_topic"),
                e.s("percentage_command_template"),
                Out::Number {
                    factor: 1.0 / factor,
                    offset: lo - 1.0,
                    round: true,
                },
            );
        }
    }
    let presets: Vec<String> = e
        .config
        .get("preset_modes")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect())
        .unwrap_or_default();
    if !presets.is_empty() && e.s("preset_mode_command_topic").is_some() {
        let map: Vec<(String, String)> = presets.iter().map(|p| (p.clone(), p.clone())).collect();
        b.read(
            &part,
            "fan",
            "mode",
            false,
            e.s("preset_mode_state_topic"),
            e.s("preset_mode_value_template"),
            In::Words { map: map.clone() },
        );
        b.command(
            &part,
            "fan",
            "set_mode",
            e.s("preset_mode_command_topic"),
            e.s("preset_mode_command_template"),
            Out::Map { map },
        );
        let mut l = Limits::new();
        l.options = Some(presets);
        b.limit(&part, "fan", "mode", l);
    }
    b.kinds.push("fan");
}

/// A press word of an event or a trigger, as the catalogue's event.
fn press(word: &str) -> (&'static str, Option<u8>) {
    let w = word.to_ascii_lowercase();
    if w.contains("quadruple") {
        ("multi_pressed", Some(4))
    } else if w.contains("triple") {
        ("multi_pressed", Some(3))
    } else if w.contains("double") {
        ("multi_pressed", Some(2))
    } else if w.contains("release") {
        ("released", None)
    } else if w.contains("long") || w.contains("hold") {
        ("long_pressed", None)
    } else {
        ("pressed", None)
    }
}

fn event(b: &mut Builder, e: &Entity) {
    let types: Vec<String> = e
        .config
        .get("event_types")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect())
        .unwrap_or_default();
    let part = b.part_for(e, "button", true);
    let mut map = Vec::new();
    for t in types {
        let (ev, n) = press(&t);
        if n.is_some() {
            b.feature(&part, "button", "multi_press");
        }
        if ev == "long_pressed" {
            b.feature(&part, "button", "long_press");
        }
        map.push((t, part.clone(), ev.to_owned(), n));
    }
    let tpl = e
        .s("value_template")
        .or_else(|| Some("{{ value_json.event_type }}".into()));
    b.read(
        &part,
        "button",
        "",
        false,
        e.s("state_topic"),
        tpl,
        In::Event { map },
    );
    b.kinds.push("remote");
}

fn trigger(b: &mut Builder, e: &Entity) {
    let ty = e.s("type").unwrap_or_default();
    if !ty.starts_with("button") {
        b.left_out.push(
            format!("{ty} {}", e.s("subtype").unwrap_or_default())
                .trim()
                .to_owned(),
        );
        return;
    }
    let sub = e.s("subtype").unwrap_or_else(|| "button".into());
    let name = sub.strip_prefix("button_").unwrap_or(&sub);
    let id = homesm_base::ids::slug(&format!("button_{name}"), 32);
    if !b.parts.iter().any(|(p, _)| p.part == id) {
        b.parts.push((
            Part::new(id.clone(), Vec::new()).label(Some(sub.replace('_', " "))),
            Vec::new(),
        ));
    }
    let (ev, n) = press(&ty);
    if n.is_some() {
        b.feature(&id, "button", "multi_press");
    }
    if ev == "long_pressed" {
        b.feature(&id, "button", "long_press");
    }
    let payload = e.word("payload", "");
    b.read(
        &id,
        "button",
        "",
        false,
        e.s("topic"),
        e.s("value_template"),
        In::Trigger {
            payload,
            part: id.clone(),
            event: ev.to_owned(),
            count: n,
        },
    );
    b.kinds.push("remote");
}

fn label(e: &Entity) -> String {
    e.name().unwrap_or_else(|| e.key.clone())
}

/// A number of the config, the default when it is left out; none when it is
/// there and not a finite number.
fn number_or(e: &Entity, k: &str, default: f64) -> Option<f64> {
    match e.config.get(k) {
        None | Some(Value::Null) => Some(default),
        Some(v) => v.as_f64().filter(|n| n.is_finite()),
    }
}

/// Its command topic, or the component left out for want of one.
fn command_topic(b: &mut Builder, e: &Entity) -> Option<String> {
    let t = e.s("command_topic").filter(|t| !t.is_empty());
    if t.is_none() {
        b.left_out.push(format!("{} (no command topic)", label(e)));
    }
    t
}

/// A `number`: the capability `number`, with its range and step (1, 100 and
/// 1 where they are left out) as the part's limits.
fn number(b: &mut Builder, e: &Entity) {
    let range = (
        number_or(e, "min", 1.0),
        number_or(e, "max", 100.0),
        number_or(e, "step", 1.0),
    );
    let (Some(min), Some(max), Some(step)) = range else {
        b.left_out
            .push(format!("{} (a number whose range is not a number)", label(e)));
        return;
    };
    if min >= max || step <= 0.0 {
        b.left_out.push(format!(
            "{} (a number whose lowest is not below its highest, or whose step is not above zero)",
            label(e)
        ));
        return;
    }
    let Some(cmd) = command_topic(b, e) else { return };
    let part = b.part_for(e, "number", true);
    b.read(
        &part,
        "number",
        "value",
        false,
        e.s("state_topic"),
        e.s("value_template"),
        In::Number {
            factor: 1.0,
            offset: 0.0,
        },
    );
    b.command(
        &part,
        "number",
        "set_value",
        Some(cmd),
        e.s("command_template"),
        Out::Value,
    );
    b.limit(&part, "number", "value", Limits::range(min, max).step(step));
    if let Some(unit) = e.s("unit_of_measurement").filter(|u| !u.trim().is_empty()) {
        b.left_out.push(format!(
            "{} (its unit {unit} is not shown: a number has none)",
            label(e)
        ));
    }
}

/// A `select`: the capability `choice`, its options as the part's.
fn select(b: &mut Builder, e: &Entity) {
    let options: Option<Vec<String>> = e.config.get("options").and_then(Value::as_array).and_then(|a| {
        a.iter()
            .map(|x| x.as_str().map(str::to_owned))
            .collect::<Option<Vec<String>>>()
    });
    let Some(options) = options.filter(|o| !o.is_empty()) else {
        b.left_out
            .push(format!("{} (a choice without options)", label(e)));
        return;
    };
    if options.len() > MAX_OPTIONS {
        b.left_out.push(format!(
            "{} (a choice of {} options; at most {MAX_OPTIONS} are taken)",
            label(e),
            options.len()
        ));
        return;
    }
    if options
        .iter()
        .any(|o| o.is_empty() || o.chars().count() > MAX_OPTION)
    {
        b.left_out.push(format!(
            "{} (a choice with an option empty or longer than {MAX_OPTION} characters)",
            label(e)
        ));
        return;
    }
    let Some(cmd) = command_topic(b, e) else { return };
    let part = b.part_for(e, "choice", true);
    let map: Vec<(String, String)> = options.iter().map(|o| (o.clone(), o.clone())).collect();
    b.read(
        &part,
        "choice",
        "option",
        false,
        e.s("state_topic"),
        e.s("value_template"),
        In::Words { map: map.clone() },
    );
    b.command(
        &part,
        "choice",
        "choose",
        Some(cmd),
        e.s("command_template"),
        Out::Map { map },
    );
    b.limit(&part, "choice", "option", Limits::new().options(options));
}

/// A `text`: the capability `text`, its longest the smaller of the
/// announced one and 255. Its pattern is the program's to check.
fn text(b: &mut Builder, e: &Entity) {
    if e.s("mode").as_deref() == Some("password") {
        b.left_out.push(format!(
            "{} (a password: it would be shown and kept in the history)",
            label(e)
        ));
        return;
    }
    let Some(max) = number_or(e, "max", MAX_TEXT as f64).map(|m| m.floor().min(MAX_TEXT as f64)) else {
        b.left_out
            .push(format!("{} (a text whose longest is not a number)", label(e)));
        return;
    };
    if max < 1.0 {
        b.left_out.push(format!(
            "{} (a text whose longest is under one character)",
            label(e)
        ));
        return;
    }
    let Some(cmd) = command_topic(b, e) else { return };
    let part = b.part_for(e, "text", true);
    b.read(
        &part,
        "text",
        "text",
        false,
        e.s("state_topic"),
        e.s("value_template"),
        In::Text,
    );
    b.command(
        &part,
        "text",
        "set_text",
        Some(cmd),
        e.s("command_template"),
        Out::Value,
    );
    b.limit(&part, "text", "text", Limits::new().max(max));
}

/// A `button`, whatever its device class (a restart and an identify too):
/// the capability `push_button`; a press sends its payload.
fn button(b: &mut Builder, e: &Entity) {
    let Some(cmd) = command_topic(b, e) else { return };
    let part = b.part_for(e, "push_button", true);
    b.command(
        &part,
        "push_button",
        "press",
        Some(cmd),
        e.s("command_template"),
        Out::Fixed {
            payload: e.word("payload_press", PRESS),
        },
    );
    let c = b.cap(&part, "push_button");
    if !c.values.iter().any(|v| v == "last_pressed") {
        c.values.push("last_pressed".to_owned());
    }
}

fn availability(e: &Entity) -> Vec<Avail> {
    let on = e.word("payload_available", "online");
    let off = e.word("payload_not_available", "offline");
    let mut out = Vec::new();
    if let Some(t) = e.s("availability_topic") {
        out.push(Avail {
            topic: t,
            on: on.clone(),
            off: off.clone(),
            template: e.s("availability_template"),
        });
    }
    if let Some(Value::Array(list)) = e.config.get("availability") {
        for a in list {
            let Some(t) = a.get("topic").and_then(Value::as_str) else {
                continue;
            };
            let w = |k: &str, d: &str| a.get(k).and_then(Value::as_str).unwrap_or(d).to_owned();
            out.push(Avail {
                topic: t.to_owned(),
                on: w("payload_available", "online"),
                off: w("payload_not_available", "offline"),
                template: a.get("value_template").and_then(Value::as_str).map(str::to_owned),
            });
        }
    }
    out
}

/// Makes a device's entities into its parts, values and commands.
pub fn plan(entities: &[Entity]) -> HaPlan {
    plan_after(entities, None)
}

/// [`plan`] for a device added before with the plan `old`: a total of
/// energy drawn that was a meter there stays one when its program announces
/// other totals beside it, so the meter goes on reading the counter it read
/// ([`energy::among_after`]).
pub fn replan(entities: &[Entity], old: &HaPlan) -> HaPlan {
    plan_after(entities, Some(old))
}

fn plan_after(entities: &[Entity], old: Option<&HaPlan>) -> HaPlan {
    // An inverter OpenDTU announces is mapped by OpenDTU's own fields, not
    // by the words of its names, those fields before its other entities
    // and no DC input's totals and irradiation; any other device of
    // OpenDTU's (the DTU, which sums its inverters, and OpenDTU-OnBattery's
    // devices, behind them) gives its totals and powers as readings, so
    // energy and power are counted once, at the inverters.
    let od = opendtu_device(entities);
    let ordered: Vec<Entity>;
    let entities = if od == Some(OpenDtu::Inverter) {
        let (fields, rest): (Vec<&Entity>, Vec<&Entity>) =
            entities.iter().partition(|e| opendtu_field(e).is_some());
        ordered = fields
            .into_iter()
            .filter(|e| !opendtu_left(e))
            .chain(rest)
            .cloned()
            .collect();
        &ordered[..]
    } else {
        entities
    };
    // The meters of gas, water and heat of a device that is no OpenDTU's
    // (an OpenDTU device's roles are cleared, its fields its own).
    let entities_read = &entities[..entities.len().min(MAX_ENTITIES)];
    let others = if od.is_none() {
        other_meters(entities_read, old)
    } else {
        Others {
            meters: Vec::new(),
            readings: Vec::new(),
        }
    };
    let skip: Vec<String> = others
        .meters
        .iter()
        .flat_map(|m| m.members.iter().map(|x| x.0.clone()))
        .chain(others.readings.iter().map(|x| x.0.clone()))
        .collect();
    let mut b = Builder {
        parts: Vec::new(),
        binds: Vec::new(),
        commands: Vec::new(),
        left_out: Vec::new(),
        kinds: Vec::new(),
        owners: Vec::new(),
        roles: energy_roles(entities_read, old, &skip),
        placed: BTreeMap::new(),
        later: Vec::new(),
        alone: Vec::new(),
        battery: None,
        opendtu: od == Some(OpenDtu::Inverter),
        meters: Vec::new(),
        meter_readings: Vec::new(),
    };
    if od.is_some() {
        b.roles.clear();
    } else {
        // Each meter's part: the one it had, else `gas`, `water`, `heat`,
        // `gas_2`… for a second of one kind; an id no entity's own part
        // takes.
        let mut ids: Vec<String> = others.meters.iter().filter_map(|m| m.part.clone()).collect();
        for m in others.meters {
            let id = match &m.part {
                Some(id) => id.clone(),
                None => {
                    let base = meter_capability(m.meter).trim_end_matches("_meter");
                    let id = (1..)
                        .map(|n| {
                            if n == 1 {
                                base.to_owned()
                            } else {
                                format!("{base}_{n}")
                            }
                        })
                        .find(|id| !ids.contains(id))
                        .unwrap_or_else(|| base.to_owned());
                    ids.push(id.clone());
                    id
                }
            };
            b.owners.push((id.clone(), format!("\0{id}")));
            b.meters.push((m, id));
        }
        b.meter_readings = others.readings;
    }
    let mut avail: Vec<Avail> = Vec::new();
    let mut mode = String::new();
    for e in entities.iter().take(MAX_ENTITIES) {
        if b.parts.len() >= z2m::MAX_PARTS {
            b.left_out.push(e.name().unwrap_or_else(|| e.key.clone()));
            continue;
        }
        match e.component.as_str() {
            "sensor" => sensor(&mut b, e),
            "binary_sensor" => binary_sensor(&mut b, e),
            "switch" => switch(&mut b, e),
            "light" => light(&mut b, e),
            "cover" => cover(&mut b, e),
            "lock" => lock(&mut b, e),
            "climate" => climate(&mut b, e),
            "fan" => fan(&mut b, e),
            "event" => event(&mut b, e),
            "device_automation" => trigger(&mut b, e),
            "number" => number(&mut b, e),
            "select" => select(&mut b, e),
            "text" => text(&mut b, e),
            "button" => button(&mut b, e),
            other => b
                .left_out
                .push(format!("{} ({other})", e.name().unwrap_or_else(|| e.key.clone()))),
        }
        for a in availability(e) {
            if !avail.iter().any(|x| x.topic == a.topic) {
                avail.push(a);
            }
        }
        if mode.is_empty()
            && let Some(m) = e.s("availability_mode")
        {
            mode = m;
        }
    }
    place_later(&mut b);
    // OpenDTU's inverter is a solar inverter; its other devices have no
    // kind, whatever their sensors are. A device whose totals are all of
    // one meter other than electricity's, and that controls nothing, is
    // that meter.
    let electricity = b.binds.iter().any(|x| x.capability == "energy_meter");
    let controls = b.kinds.iter().any(|k| energy::control_kind(k));
    let kind = match od {
        Some(OpenDtu::Inverter) => Some("solar_inverter".to_owned()),
        Some(OpenDtu::Dtu | OpenDtu::Other) => None,
        None => match b.meters.first() {
            Some((m, _)) if !electricity && !controls && b.meters.iter().all(|(o, _)| o.meter == m.meter) => {
                Some(meter_capability(m.meter).to_owned())
            }
            _ => b.kinds.first().map(|k| (*k).to_owned()),
        },
    };
    let parts = b
        .parts
        .into_iter()
        .map(|(mut p, caps)| {
            p.capabilities = caps;
            p
        })
        .filter(|p| !p.capabilities.is_empty())
        .collect();
    let origin = entities.iter().find_map(|e| {
        let o = e.config.get("origin")?;
        let name = o.get("name")?.as_str()?;
        Some(match o.get("sw_version").and_then(Value::as_str) {
            Some(v) => format!("{name} {v}"),
            None => name.to_owned(),
        })
    });
    HaPlan {
        kind,
        parts,
        binds: b.binds,
        commands: b.commands,
        availability: avail,
        mode: if mode.is_empty() { "latest".into() } else { mode },
        left_out: b.left_out,
        origin,
    }
}

/// What a device says about itself in its configs: name, maker, model,
/// model id, version.
pub fn about(entities: &[Entity]) -> (String, String, String, String, String) {
    let d = entities
        .iter()
        .find_map(|e| e.config.get("device").filter(|d| d.is_object()));
    let f = |k: &str| {
        d.and_then(|d| d.get(k))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let name = Some(f("name"))
        .filter(|n| !n.is_empty())
        .or_else(|| entities.first().and_then(Entity::name))
        .unwrap_or_default();
    (
        name,
        f("manufacturer"),
        f("model"),
        f("model_id"),
        f("sw_version"),
    )
}

/// A value read from a message; a number that is not finite (`nan`, `inf`,
/// `1e999`) is not read.
fn convert(conv: &In, text: &str) -> Option<Data> {
    match convert_any(conv, text)? {
        Data::Number(n) if !n.is_finite() => None,
        d => Some(d),
    }
}

fn convert_any(conv: &In, text: &str) -> Option<Data> {
    let t = text.trim();
    let json = || serde_json::from_str::<Value>(t).ok();
    Some(match conv {
        In::Bool { on, off, invert } => {
            let is = if t == on {
                true
            } else if t == off {
                false
            } else {
                return None;
            };
            Data::Bool(is != *invert)
        }
        In::Number { factor, offset } => Data::Number(t.parse::<f64>().ok()? * factor + offset),
        In::Scale { max } => {
            let n = t.parse::<f64>().ok()?;
            if *max <= 0.0 {
                return None;
            }
            Data::Number((n / max * 100.0).clamp(0.0, 100.0))
        }
        In::Mired => {
            let m = t.parse::<f64>().ok()?;
            if m <= 0.0 {
                return None;
            }
            Data::Number((1e6 / m).round())
        }
        In::Kelvin => Data::Number(t.parse::<f64>().ok()?.round()),
        // As it came, else trimmed: an option may begin or end with a space.
        In::Words { map } => Data::Text(
            map.iter()
                .find(|(d, _)| d == text)
                .or_else(|| map.iter().find(|(d, _)| d == t))?
                .1
                .clone(),
        ),
        // As it came but for a line end after it: spaces are part of a text.
        In::Text => Data::Text(
            text.trim_end_matches(['\r', '\n'])
                .chars()
                .take(MAX_TEXT)
                .collect(),
        ),
        In::Color { hs } => {
            let (a, b) = match json() {
                Some(v) if v.is_object() => {
                    let g = |k: &str| v.get(k).and_then(Value::as_f64);
                    match (g("x"), g("y"), g("h"), g("s")) {
                        (Some(x), Some(y), _, _) => {
                            return Some(Data::Color(Color {
                                xy: Some([x, y]),
                                hs: None,
                                rgb: None,
                            }));
                        }
                        (_, _, Some(h), Some(s)) => {
                            return Some(Data::Color(Color {
                                xy: None,
                                hs: Some([h, s]),
                                rgb: None,
                            }));
                        }
                        _ => return None,
                    }
                }
                _ => {
                    let (a, b) = t.split_once(',')?;
                    (a.trim().parse::<f64>().ok()?, b.trim().parse::<f64>().ok()?)
                }
            };
            Data::Color(if *hs {
                Color {
                    xy: None,
                    hs: Some([a, b]),
                    rgb: None,
                }
            } else {
                Color {
                    xy: Some([a, b]),
                    hs: None,
                    rgb: None,
                }
            })
        }
        In::Event { .. } | In::Trigger { .. } => return None,
    })
}

/// A message on one of a device's topics, read: its readings, its events,
/// and the availability it says.
#[derive(Debug, Default, PartialEq)]
pub struct Seen {
    pub readings: Vec<(String, String, String, Data)>,
    pub events: Vec<(String, String, Option<u8>)>,
    pub available: Option<bool>,
    /// Templates that ran in the engine and failed, by value.
    pub failed: Vec<String>,
}

pub fn seen(plan: &HaPlan, topic: &str, payload: &[u8]) -> Seen {
    let mut out = Seen::default();
    let text = String::from_utf8_lossy(payload);
    let json: Option<Value> = serde_json::from_slice(payload).ok();
    let render = |tpl: &Option<String>| -> Option<String> {
        match tpl {
            Some(t) => Template::compile(t).render(&text, json.as_ref()),
            None => Some(text.to_string()),
        }
    };
    for a in plan.availability.iter().filter(|a| a.topic == topic) {
        if let Some(v) = render(&a.template) {
            if v == a.on {
                out.available = Some(true);
            } else if v == a.off {
                out.available = Some(false);
            }
        }
    }
    for b in plan.binds.iter().filter(|b| b.topic == topic && b.sum.is_none()) {
        match &b.conv {
            In::Trigger {
                payload,
                part,
                event,
                count,
            } => {
                let v = render(&b.template).unwrap_or_default();
                if payload.is_empty() || v == *payload {
                    out.events.push((part.clone(), event.clone(), *count));
                }
            }
            In::Event { map } => {
                if let Some(v) = render(&b.template)
                    && let Some((_, part, ev, n)) = map.iter().find(|(w, ..)| *w == v)
                {
                    out.events.push((part.clone(), ev.clone(), *n));
                }
            }
            conv => match render(&b.template) {
                Some(v) if !v.is_empty() => {
                    if let Some(d) = convert(conv, &v).map(|d| within_max(plan, b, d)) {
                        out.readings
                            .push((b.part.clone(), b.capability.clone(), b.value.clone(), d));
                    }
                }
                Some(_) => {}
                None => {
                    // A path that is not in this message is no failure: a
                    // shared state topic carries other values too.
                    if b.template
                        .as_deref()
                        .is_some_and(|t| !Template::compile(t).is_compiled())
                    {
                        out.failed.push(format!("{}.{}", b.capability, b.value));
                    }
                }
            },
        }
    }
    out
}

/// A message read as [`seen`] reads it, with the values that are sums
/// ([`HaBind::sum`]): each term's last value is kept in `held` (by its
/// topic, template and value), and a sum is sent when one of its terms
/// came, once each has been heard.
pub fn seen_held(plan: &HaPlan, topic: &str, payload: &[u8], held: &mut HashMap<String, f64>) -> Seen {
    let mut out = seen(plan, topic, payload);
    let text = String::from_utf8_lossy(payload);
    let json: Option<Value> = serde_json::from_slice(payload).ok();
    let key = |b: &HaBind| {
        format!(
            "{}\u{1f}{}\u{1f}{}/{}/{}",
            b.topic,
            b.template.as_deref().unwrap_or_default(),
            b.part,
            b.capability,
            b.value
        )
    };
    let mut touched: Vec<(&str, &str, &str)> = Vec::new();
    for b in plan.binds.iter().filter(|b| b.topic == topic && b.sum.is_some()) {
        let v = match &b.template {
            Some(t) => Template::compile(t).render(&text, json.as_ref()),
            None => Some(text.to_string()),
        };
        let Some(Data::Number(n)) = v.and_then(|v| convert(&b.conv, &v)) else {
            continue;
        };
        held.insert(key(b), n);
        let value = (b.part.as_str(), b.capability.as_str(), b.value.as_str());
        if !touched.contains(&value) {
            touched.push(value);
        }
    }
    for (part, cap, value) in touched {
        let terms: Vec<&HaBind> = plan
            .binds
            .iter()
            .filter(|b| {
                b.sum.is_some()
                    && (b.part.as_str(), b.capability.as_str(), b.value.as_str()) == (part, cap, value)
            })
            .collect();
        let Some(values) = terms
            .iter()
            .map(|b| held.get(&key(b)).copied())
            .collect::<Option<Vec<f64>>>()
        else {
            continue;
        };
        let total = six_decimals(values.iter().sum());
        out.readings.push((
            part.to_owned(),
            cap.to_owned(),
            value.to_owned(),
            Data::Number(total),
        ));
        let factors = terms.iter().map(|b| match b.conv {
            In::Number { factor, .. } => factor,
            _ => 1.0,
        });
        if terms.iter().any(|b| b.sum.as_ref().is_some_and(|s| s.state))
            && let Some(s) = battery_state(total, factors)
        {
            out.readings.push((
                part.to_owned(),
                "energy_storage".to_owned(),
                "state".to_owned(),
                Data::Text(s.to_owned()),
            ));
        }
    }
    out
}

/// A home battery's state from its power, positive while it charges, and
/// the factors of the powers it is summed from: with a charge and a
/// discharge power, `charging` above zero, `discharging` below it, `idle`
/// at zero; with a charge power alone (a factor above zero) `charging`
/// above zero, with a discharge power alone `discharging` below it, and
/// no state otherwise.
fn battery_state(total: f64, factors: impl Iterator<Item = f64>) -> Option<&'static str> {
    let factors: Vec<f64> = factors.collect();
    match factors[..] {
        [f] if f > 0.0 => (total > 0.0).then_some("charging"),
        [_] => (total < 0.0).then_some("discharging"),
        _ if total > 0.0 => Some("charging"),
        _ if total < 0.0 => Some("discharging"),
        _ => Some("idle"),
    }
}

/// A text cut at its part's own longest, when the part has one.
fn within_max(plan: &HaPlan, b: &HaBind, d: Data) -> Data {
    let max = plan
        .parts
        .iter()
        .find(|p| p.part == b.part)
        .and_then(|p| p.capabilities.iter().find(|c| c.capability == b.capability))
        .and_then(|c| c.limits.get(&b.value))
        .and_then(|l| l.max);
    match (d, max) {
        (Data::Text(t), Some(m)) if m >= 0.0 && t.chars().count() as f64 > m => {
            Data::Text(t.chars().take(m as usize).collect())
        }
        (d, _) => d,
    }
}

/// A number with six decimals at most; one too large to have decimals left
/// (from 10^15) as it is.
pub fn six_decimals(n: f64) -> f64 {
    if n.abs() < 1e15 {
        (n * 1e6).round() / 1e6
    } else {
        n
    }
}

fn out_value(out: &Out, d: &Data) -> Option<Value> {
    Some(match out {
        Out::Words { on, off } => Value::String(if d.as_bool()? { on.clone() } else { off.clone() }),
        Out::Fixed { payload } => Value::String(payload.clone()),
        Out::Number {
            factor,
            offset,
            round,
        } => {
            let n = d.as_f64()? * factor + offset;
            if *round {
                json!(n.round() as i64)
            } else {
                json!((n * 100.0).round() / 100.0)
            }
        }
        Out::Mired => {
            let k = d.as_f64()?;
            if k <= 0.0 {
                return None;
            }
            json!((1e6 / k).round() as i64)
        }
        Out::Kelvin => json!(d.as_f64()?.round() as i64),
        Out::Value => match d {
            Data::Number(n) => {
                if !n.is_finite() {
                    return None;
                }
                let n = six_decimals(*n);
                if n.fract() == 0.0 && n.abs() < 1e15 {
                    json!(n as i64)
                } else {
                    json!(n)
                }
            }
            Data::Text(t) => Value::String(t.clone()),
            _ => return None,
        },
        Out::Map { map } => Value::String(
            map.iter()
                .find(|(_, o)| Some(o.as_str()) == d.as_str())?
                .0
                .clone(),
        ),
        Out::ColorText { hs } => match d {
            Data::Color(c) => {
                if *hs {
                    let (h, s) = c.to_hs()?;
                    Value::String(format!("{h},{s}"))
                } else {
                    let [x, y] = c.xy?;
                    Value::String(format!("{x},{y}"))
                }
            }
            _ => return None,
        },
        Out::Json { field, inner } => {
            let v = out_value(inner, d)?;
            let v = match (inner.as_ref(), v) {
                // A JSON light takes its colour as an object.
                (Out::ColorText { hs }, Value::String(s)) => {
                    let (a, b) = s.split_once(',')?;
                    let (a, b): (f64, f64) = (a.parse().ok()?, b.parse().ok()?);
                    if *hs {
                        json!({"h": a, "s": b})
                    } else {
                        json!({"x": a, "y": b})
                    }
                }
                (_, v) => v,
            };
            json!({ field.clone(): v })
        }
    })
}

/// The topic and payload a command sends, by the device's commands.
pub fn payload(cmd: &HaCommand, d: &Data) -> Option<(String, Vec<u8>)> {
    let v = out_value(&cmd.out, d)?;
    let text = match (&cmd.template, &v) {
        (Some(t), v) => render_command(t, v)?,
        (None, Value::String(s)) => s.clone(),
        (None, v) => v.to_string(),
    };
    Some((cmd.topic.clone(), text.into_bytes()))
}

/// The configs kept, by config topic, and the devices they make.
#[derive(Default)]
pub struct Configs {
    pub configs: BTreeMap<String, Vec<Entity>>,
}

impl Configs {
    /// A config came, or was cleared (empty).
    pub fn config(&mut self, topic: &str, payload: &[u8]) {
        match entities(topic, payload) {
            Some(list) if !list.is_empty() => {
                if self.configs.contains_key(topic) || self.configs.len() < MAX_CONFIGS {
                    self.configs.insert(topic.to_owned(), list);
                }
            }
            _ => {
                self.configs.remove(topic);
            }
        }
    }

    /// The devices the configs make, by key ([`key_of`]), each with its
    /// entities.
    pub fn devices(&self) -> BTreeMap<String, Vec<Entity>> {
        let mut out: BTreeMap<String, Vec<Entity>> = BTreeMap::new();
        for (topic, list) in &self.configs {
            for e in list {
                if skipped(e) {
                    continue;
                }
                if let Some(k) = key_of(topic, e) {
                    out.entry(k).or_default().push(e.clone());
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen_with(cfgs: &[(&str, Value)]) -> BTreeMap<String, Vec<Entity>> {
        let mut s = Configs::default();
        for (t, v) in cfgs {
            s.config(t, v.to_string().as_bytes());
        }
        s.devices()
    }

    #[test]
    fn abbreviations_and_the_tilde_are_written_out() {
        let e = entities(
            "homeassistant/sensor/omg/tempc/config",
            json!({"~": "home/OMG/BTtoMQTT/A4C138", "stat_t": "~/state", "val_tpl": "{{ value_json.tempc }}",
                "dev_cla": "temperature", "unit_of_meas": "°C", "uniq_id": "A4C138-tempc",
                "dev": {"ids": ["A4C138"], "mf": "Xiaomi", "mdl": "LYWSD03MMC", "name": "Bedroom"},
                "o": {"name": "OpenMQTTGateway", "sw": "1.8.1"}})
            .to_string()
            .as_bytes(),
        )
        .unwrap();
        assert_eq!(e.len(), 1);
        assert_eq!(
            e[0].s("state_topic").as_deref(),
            Some("home/OMG/BTtoMQTT/A4C138/state")
        );
        assert_eq!(e[0].config["device"]["manufacturer"], "Xiaomi");
        assert_eq!(e[0].origin().as_deref(), Some("OpenMQTTGateway"));
        assert_eq!(device_key(&e[0]).as_deref(), Some("A4C138"));
        assert_eq!(device_id("A4C138"), "mqtt_a4c138");
    }

    #[test]
    fn a_sensor_device_is_its_measurements_and_readings() {
        let dev = json!({"ids": ["boiler1"], "name": "Boiler", "mf": "ebusd", "mdl": "Vaillant ecoTEC"});
        let devices = seen_with(&[
            (
                "homeassistant/sensor/boiler1/flow/config",
                json!({"name": "Flow temperature", "stat_t": "ebusd/bai/FlowTemp",
                "unit_of_meas": "°C", "uniq_id": "b1_flow", "dev": dev}),
            ),
            (
                "homeassistant/sensor/boiler1/room/config",
                json!({"name": "Room", "stat_t": "ebusd/room", "dev_cla": "temperature",
                "unit_of_meas": "°C", "uniq_id": "b1_room", "dev": dev}),
            ),
            (
                "homeassistant/sensor/boiler1/hours/config",
                json!({"name": "Hours run", "stat_t": "ebusd/bai/Hours",
                "unit_of_meas": "h", "stat_cla": "total_increasing", "uniq_id": "b1_hours", "dev": dev}),
            ),
            (
                "homeassistant/sensor/boiler1/status/config",
                json!({"name": "Status", "stat_t": "ebusd/bai/Status",
                "uniq_id": "b1_status", "dev": dev}),
            ),
            (
                "homeassistant/binary_sensor/boiler1/flame/config",
                json!({"name": "Flame", "stat_t": "ebusd/bai/Flame",
                "pl_on": "on", "pl_off": "off", "uniq_id": "b1_flame", "dev": dev}),
            ),
        ]);
        let entities = &devices["boiler1"];
        let p = plan(entities);
        assert_eq!(p.kind.as_deref(), Some("climate_sensor"));
        let ids: Vec<&str> = p.parts.iter().map(|x| x.part.as_str()).collect();
        assert!(ids.contains(&"main"), "{ids:?}");
        let flow = p.binds.iter().find(|b| b.topic == "ebusd/bai/FlowTemp").unwrap();
        assert_eq!(
            (flow.capability.as_str(), flow.value.as_str()),
            ("reading", "temperature")
        );
        let hours = p.binds.iter().find(|b| b.topic == "ebusd/bai/Hours").unwrap();
        assert_eq!(hours.value, "time_total");
        let s = seen(&p, "ebusd/bai/Hours", b"12");
        assert_eq!(s.readings[0].3, Data::Number(43200.0));
        let s = seen(&p, "ebusd/bai/Status", b"Heating");
        assert_eq!(s.readings[0].3, Data::Text("Heating".into()));
        let s = seen(&p, "ebusd/bai/Flame", b"on");
        assert_eq!(s.readings[0].3, Data::Text("on".into()));
        let (name, maker, model, ..) = about(entities);
        assert_eq!(
            (name.as_str(), maker.as_str(), model.as_str()),
            ("Boiler", "ebusd", "Vaillant ecoTEC")
        );
    }

    /// An energy sensor's config of the device `meter1`.
    fn energy_cfg(obj: &str, name: &str, class: &str) -> (String, Value) {
        (
            format!("homeassistant/sensor/meter1/{obj}/config"),
            json!({"name": name, "stat_t": format!("meter/{obj}"), "dev_cla": "energy",
                "unit_of_meas": "kWh", "stat_cla": class, "uniq_id": format!("m1_{obj}"),
                "dev": {"ids": ["meter1"], "name": "Mains"}}),
        )
    }

    /// What the core's `/energy` counts of a plan: each `energy_meter`'s
    /// `imported`, by its part, from the states given (`meter/<obj>`
    /// carrying `1.5`, `2.5`… in kWh by the order given); a home battery's
    /// (with `energy_storage`) is no use.
    fn counted(p: &HaPlan, objs: &[&str]) -> Vec<(String, f64)> {
        let mut out = Vec::new();
        let battery = |part: &str| {
            p.parts
                .iter()
                .any(|x| x.part == part && x.capabilities.iter().any(|c| c.capability == "energy_storage"))
        };
        for (i, obj) in objs.iter().enumerate() {
            let payload = format!("{}.5", i + 1);
            for (part, cap, value, d) in seen(p, &format!("meter/{obj}"), payload.as_bytes()).readings {
                if (cap.as_str(), value.as_str()) == ("energy_meter", "imported") && !battery(&part) {
                    let has = p.parts.iter().any(|x| {
                        x.part == part && x.capabilities.iter().any(|c| c.capability == "energy_meter")
                    });
                    assert!(has, "{part}");
                    out.push((part, d.as_f64().unwrap()));
                }
            }
        }
        out
    }

    fn of(cfgs: Vec<(String, Value)>) -> HaPlan {
        let refs: Vec<(&str, Value)> = cfgs.iter().map(|(t, v)| (t.as_str(), v.clone())).collect();
        plan(&seen_with(&refs)["meter1"])
    }

    #[test]
    fn energy_drawn_is_imported_and_energy_out_exported() {
        let mut lrst = energy_cfg("legacy", "Consumed", "total");
        lrst.1["lrst_val_tpl"] = json!("{{ value_json.last_reset }}");
        let mut reset = energy_cfg("counted", "Counted", "total_increasing");
        reset.1["lrst_t"] = json!("meter/reset");
        let p = of(vec![
            energy_cfg("import", "Energy import", "total_increasing"),
            energy_cfg("export", "Energy exported", "total_increasing"),
            energy_cfg("net", "Net energy", "total"),
            energy_cfg("today", "Energy Today", "total_increasing"),
            energy_cfg("yesterday", "Energy Yesterday", "total_increasing"),
            energy_cfg("feedin", "Einspeisung", "total_increasing"),
            lrst,
            reset,
        ]);
        let objs = [
            "import",
            "export",
            "net",
            "today",
            "yesterday",
            "feedin",
            "legacy",
            "counted",
        ];
        assert_eq!(counted(&p, &objs), [("main".to_owned(), 1500.0)]);
        // The export is the import's other way; a feed-in that pairs with
        // no energy drawn is a part of its own, with no `imported`.
        assert_eq!(
            flows(&p, &objs),
            [
                ("main".to_owned(), "imported".to_owned(), 1500.0),
                ("main".to_owned(), "exported".to_owned(), 2500.0),
                ("meter1_feedin".to_owned(), "exported".to_owned(), 6500.0)
            ]
        );
        assert_eq!(meter_values(&p, "main"), ["exported"]);
        assert_eq!(meter_values(&p, "meter1_feedin"), ["exported"]);
        // The rest are readings of their own, totals in Wh: the net
        // register of the import's and the export's words is their energy.
        for (i, obj) in objs.iter().enumerate() {
            if matches!(*obj, "import" | "export" | "feedin") {
                continue;
            }
            let b = p
                .binds
                .iter()
                .find(|b| b.topic == format!("meter/{obj}"))
                .unwrap();
            assert_eq!(
                (b.capability.as_str(), b.value.as_str()),
                ("reading", "energy_total"),
                "{obj}"
            );
            let s = seen(&p, &b.topic, format!("{}.5", i + 1).as_bytes());
            assert_eq!(s.readings[0].3, Data::Number((i as f64 + 1.5) * 1000.0));
        }
        assert_eq!(
            p.parts.iter().filter(|x| x.part != "main").count(),
            6,
            "a part each"
        );
    }

    /// Each energy meter's values that the states given reach (as
    /// [`counted`] sends them): the part, `imported` or `exported`, the
    /// watt-hours.
    fn flows(p: &HaPlan, objs: &[&str]) -> Vec<(String, String, f64)> {
        let mut out = Vec::new();
        for (i, obj) in objs.iter().enumerate() {
            let payload = format!("{}.5", i + 1);
            for (part, cap, value, d) in seen(p, &format!("meter/{obj}"), payload.as_bytes()).readings {
                if cap == "energy_meter" {
                    out.push((part, value, d.as_f64().unwrap()));
                }
            }
        }
        out
    }

    /// A part's energy meter's optional values.
    fn meter_values<'a>(p: &'a HaPlan, part: &str) -> &'a [String] {
        &p.parts
            .iter()
            .find(|x| x.part == part)
            .unwrap()
            .capabilities
            .iter()
            .find(|c| c.capability == "energy_meter")
            .unwrap()
            .values
    }

    /// A sensor's config of the device `meter1`: its device class, unit
    /// and state class.
    fn sensor_cfg(obj: &str, name: &str, class: &str, unit: &str, state: &str) -> (String, Value) {
        (
            format!("homeassistant/sensor/meter1/{obj}/config"),
            json!({"name": name, "stat_t": format!("meter/{obj}"), "dev_cla": class,
                "unit_of_meas": unit, "stat_cla": state, "uniq_id": format!("m1_{obj}"),
                "dev": {"ids": ["meter1"], "name": "Mains"}}),
        )
    }

    #[test]
    fn a_total_that_may_go_down_is_a_net_register_with_energy_out_or_not() {
        let p = of(vec![
            energy_cfg("import", "Energy import", "total_increasing"),
            energy_cfg("export", "Energy export", "total"),
            energy_cfg("net", "Net energy", "total"),
            energy_cfg("returned", "Energy returned", "total_increasing"),
        ]);
        let objs = ["import", "export", "net", "returned"];
        // Each `total` beside the import and its other way, of their words,
        // is their energy: a reading; the import and its other way one
        // part's.
        assert_eq!(
            flows(&p, &objs),
            [
                ("main".to_owned(), "imported".to_owned(), 1500.0),
                ("main".to_owned(), "exported".to_owned(), 4500.0)
            ]
        );
        for obj in ["export", "net"] {
            assert_eq!(bound(&p, obj).1, "reading", "{obj}");
        }
    }

    #[test]
    fn totals_whose_names_differ_by_direction_are_one_part() {
        for (drawn, returned) in [
            ("Energy Consumed", "Energy Produced"),
            ("Grid import", "Grid export"),
            ("Energie Bezug", "Energie Einspeisung"),
            ("Total energy", "Total energy returned"),
        ] {
            let p = of(vec![
                energy_cfg("returned", returned, "total_increasing"),
                energy_cfg("drawn", drawn, "total_increasing"),
            ]);
            assert_eq!(
                flows(&p, &["returned", "drawn"]),
                [
                    ("main".to_owned(), "exported".to_owned(), 1500.0),
                    ("main".to_owned(), "imported".to_owned(), 2500.0)
                ],
                "{drawn} / {returned}"
            );
        }
        // A grid pair and a solar total beside it: the solar total a part
        // of its own, its power there too, below zero while it produces.
        let p = of(vec![
            sensor_cfg("grid_power", "Grid power", "power", "W", "measurement"),
            energy_cfg("grid_import", "Grid import", "total_increasing"),
            energy_cfg("grid_export", "Grid export", "total_increasing"),
            sensor_cfg("solar_power", "Solar power", "power", "W", "measurement"),
            energy_cfg("solar_yield", "Solar yield", "total_increasing"),
        ]);
        let objs = ["grid_import", "grid_export", "solar_yield"];
        assert_eq!(counted(&p, &objs), [("main".to_owned(), 1500.0)]);
        assert_eq!(
            flows(&p, &objs),
            [
                ("main".to_owned(), "imported".to_owned(), 1500.0),
                ("main".to_owned(), "exported".to_owned(), 2500.0),
                ("meter1_solar_yield".to_owned(), "exported".to_owned(), 3500.0)
            ]
        );
        let solar = seen(&p, "meter/solar_power", b"1200").readings;
        assert_eq!(
            solar,
            [(
                "meter1_solar_yield".to_owned(),
                "power_measurement".to_owned(),
                "power".to_owned(),
                Data::Number(-1200.0)
            )]
        );
        let grid = seen(&p, "meter/grid_power", b"-300").readings;
        assert_eq!(grid[0].0, "main");
        assert_eq!(grid[0].3, Data::Number(-300.0), "as the device signs it");
    }

    #[test]
    fn a_power_drawn_and_a_power_returned_are_one_part_s_power() {
        let p = of(vec![
            energy_cfg("consumed", "Energy Consumed", "total_increasing"),
            energy_cfg("produced", "Energy Produced", "total_increasing"),
            sensor_cfg("power_consumed", "Power Consumed", "power", "kW", "measurement"),
            sensor_cfg("power_produced", "Power Produced", "power", "kW", "measurement"),
        ]);
        let mut held = HashMap::new();
        // Nothing until both have been heard; then drawn less returned,
        // sent when either changes.
        assert!(
            seen_held(&p, "meter/power_consumed", b"0.4", &mut held)
                .readings
                .is_empty()
        );
        let power = |s: Seen| s.readings.into_iter().map(|r| (r.0, r.3)).collect::<Vec<_>>();
        assert_eq!(
            power(seen_held(&p, "meter/power_produced", b"1.5", &mut held)),
            [("main".to_owned(), Data::Number(-1100.0))]
        );
        assert_eq!(
            power(seen_held(&p, "meter/power_produced", b"0", &mut held)),
            [("main".to_owned(), Data::Number(400.0))]
        );
        // The plan says so when it is kept and read again.
        let kept: HaPlan = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(kept, p);
    }

    #[test]
    fn a_battery_with_its_level_is_a_home_battery() {
        let cfgs = vec![
            sensor_cfg("soc", "Battery SOC", "battery", "%", "measurement"),
            sensor_cfg(
                "charge_power",
                "Battery charge power",
                "power",
                "W",
                "measurement",
            ),
            sensor_cfg(
                "discharge_power",
                "Battery discharge power",
                "power",
                "W",
                "measurement",
            ),
            energy_cfg("charge", "Battery energy in", "total_increasing"),
            energy_cfg("discharge", "Total Battery Discharge", "total_increasing"),
            energy_cfg("grid", "Grid import", "total_increasing"),
        ];
        let p = of(cfgs.clone());
        let part = "meter1_soc";
        let x = p.parts.iter().find(|x| x.part == part).unwrap();
        let mut caps: Vec<&str> = x.capabilities.iter().map(|c| c.capability.as_str()).collect();
        caps.sort_unstable();
        assert_eq!(caps, ["energy_meter", "energy_storage", "power_measurement"]);
        assert_eq!(meter_values(&p, part), ["exported"]);
        let objs = [
            "soc",
            "charge_power",
            "discharge_power",
            "charge",
            "discharge",
            "grid",
        ];
        assert_eq!(
            flows(&p, &objs),
            [
                (part.to_owned(), "imported".to_owned(), 4500.0),
                (part.to_owned(), "exported".to_owned(), 5500.0),
                ("main".to_owned(), "imported".to_owned(), 6500.0)
            ]
        );
        // The battery's charge is no use: `/energy` leaves a part with
        // `energy_storage` out.
        assert_eq!(counted(&p, &objs), [("main".to_owned(), 6500.0)]);
        assert_eq!(
            seen(&p, "meter/soc", b"64").readings,
            [(
                part.to_owned(),
                "energy_storage".to_owned(),
                "level".to_owned(),
                Data::Number(64.0)
            )]
        );
        let mut held = HashMap::new();
        assert!(
            seen_held(&p, "meter/charge_power", b"0", &mut held)
                .readings
                .is_empty()
        );
        let s = seen_held(&p, "meter/discharge_power", b"700", &mut held);
        assert_eq!(
            s.readings
                .iter()
                .map(|r| (r.0.as_str(), r.1.as_str(), r.3.clone()))
                .collect::<Vec<_>>(),
            [
                (part, "power_measurement", Data::Number(-700.0)),
                (part, "energy_storage", Data::Text("discharging".into()))
            ]
        );
        // Without the battery's level, its totals stay readings.
        let p = of(cfgs[1..].to_vec());
        assert!(
            p.parts
                .iter()
                .all(|x| x.capabilities.iter().all(|c| c.capability != "energy_storage"))
        );
        for obj in ["charge", "discharge"] {
            let b = p
                .binds
                .iter()
                .find(|b| b.topic == format!("meter/{obj}"))
                .unwrap();
            assert_eq!(
                (b.capability.as_str(), b.value.as_str()),
                ("reading", "energy_total"),
                "{obj}"
            );
        }
    }

    /// A heat meter's and a gas meter's energy in kWh is no electricity:
    /// their meters' energy, each meter a part of its own, never added to
    /// what the home drew; a heat pump's draw is.
    #[test]
    fn heat_and_gas_in_kwh_are_no_use() {
        let objs = ["heat", "waerme", "gas", "heat_pump"];
        let p = of(vec![
            energy_cfg("heat", "Heat energy", "total_increasing"),
            energy_cfg("waerme", "Wärmemenge", "total_increasing"),
            energy_cfg("gas", "Gas energy", "total_increasing"),
            energy_cfg("heat_pump", "Heat pump energy", "total_increasing"),
        ]);
        assert_eq!(counted(&p, &objs), [("main".to_owned(), 4500.0)]);
        for (obj, part, cap) in [
            ("heat", "heat", "heat_meter"),
            ("waerme", "heat_2", "heat_meter"),
            ("gas", "gas", "gas_meter"),
        ] {
            let b = p
                .binds
                .iter()
                .find(|b| b.topic == format!("meter/{obj}"))
                .unwrap();
            assert_eq!(
                (b.part.as_str(), b.capability.as_str(), b.value.as_str()),
                (part, cap, "energy"),
                "{obj}"
            );
        }
    }

    /// Electricity is the default: heat or gas beside an appliance or a
    /// word of electricity used is drawn, energy received from the grid is
    /// drawn, a strip's output is drawn; heat measured and energy out are
    /// not.
    #[test]
    fn electricity_is_the_default() {
        let objs = [
            "baseboard",
            "dryer",
            "from_grid",
            "socket_out",
            "heat_meter",
            "received",
        ];
        let p = of(vec![
            energy_cfg("baseboard", "Baseboard heat energy", "total_increasing"),
            energy_cfg("dryer", "Gas dryer energy", "total_increasing"),
            energy_cfg("from_grid", "Energy received from the grid", "total_increasing"),
            energy_cfg("socket_out", "Socket out energy", "total_increasing"),
            energy_cfg("heat_meter", "Heat Meter Energy", "total_increasing"),
            energy_cfg("received", "Summation received", "total_increasing"),
        ]);
        let counted: Vec<f64> = counted(&p, &objs).into_iter().map(|(_, wh)| wh).collect();
        assert_eq!(counted, [1500.0, 2500.0, 3500.0, 4500.0]);
    }

    #[test]
    fn a_three_phase_meter_counts_its_total_once() {
        let phases = |whole: bool| {
            let mut c = vec![
                energy_cfg("energy_l1", "Energy L1", "total_increasing"),
                energy_cfg("energy_l2", "Energy L2", "total_increasing"),
                energy_cfg("energy_l3", "Energy L3", "total_increasing"),
            ];
            if whole {
                c.push(energy_cfg("energy_total", "Energy total", "total_increasing"));
            }
            of(c)
        };
        let objs = ["energy_l1", "energy_l2", "energy_l3", "energy_total"];
        let p = phases(true);
        let total: Vec<(String, f64)> = counted(&p, &objs);
        assert_eq!(total.len(), 1);
        assert_eq!(total[0].1, 4500.0, "the whole");
        let l1 = p.binds.iter().find(|b| b.topic == "meter/energy_l1").unwrap();
        assert_eq!(l1.value, "energy_total");
        // Without a total of the whole, the phases are each a meter.
        let p = phases(false);
        let each: Vec<f64> = counted(&p, &objs).into_iter().map(|(_, wh)| wh).collect();
        assert_eq!(each, [1500.0, 2500.0, 3500.0]);
    }

    /// The watt-hours each meter of a plan counts, in the order given.
    fn wh(p: &HaPlan, objs: &[&str]) -> Vec<f64> {
        counted(p, objs).into_iter().map(|(_, wh)| wh).collect()
    }

    #[test]
    fn only_a_sensor_s_own_words_say_what_its_energy_is() {
        let cfg = |topic: &str, name: Option<&str>, uniq: &str| {
            let mut v = json!({"stat_t": "x/energy", "dev_cla": "energy", "unit_of_meas": "kWh",
                "stat_cla": "total_increasing", "uniq_id": uniq,
                "dev": {"ids": ["d1"], "name": "PV monitor"}});
            if let Some(n) = name {
                v["name"] = json!(n);
            }
            (topic.to_owned(), v)
        };
        let count = |(topic, v): (String, Value)| -> Vec<f64> {
            let p = plan(&seen_with(&[(topic.as_str(), v)]).into_values().next().unwrap());
            seen(&p, "x/energy", b"1.5")
                .readings
                .into_iter()
                .filter(|r| (r.1.as_str(), r.2.as_str()) == ("energy_meter", "imported"))
                .map(|r| r.3.as_f64().unwrap())
                .collect()
        };
        // A node named for the device's solar panels: its grid import is
        // energy drawn.
        let pv = "homeassistant/sensor/pv_monitor/grid_import/config";
        assert_eq!(count(cfg(pv, Some("Grid import"), "pvmon_grid_import")), [1500.0]);
        let shed = "homeassistant/sensor/solar-shed/energy/config";
        assert_eq!(count(cfg(shed, Some("Energy"), "solar_shed_energy")), [1500.0]);
        // A unique id with a MAC address that holds "feed".
        let plug = "homeassistant/sensor/plug1/energy/config";
        assert_eq!(count(cfg(plug, Some("Energy"), "a0feed12_energy")), [1500.0]);
        // Without a name, its own id in the topic says it, not its node.
        assert_eq!(count(cfg(pv, None, "pvmon_grid_import")), [1500.0]);
        let out = "homeassistant/sensor/meter/energy_exported/config";
        assert_eq!(count(cfg(out, None, "m_energy_exported")), [0.0; 0]);
        // Its name says it.
        let e1 = "homeassistant/sensor/meter/e1/config";
        assert_eq!(count(cfg(e1, Some("Energy exported"), "m_e1")), [0.0; 0]);
    }

    #[test]
    fn a_total_announced_later_never_moves_a_meter() {
        let refs = |cfgs: &[(String, Value)]| -> Vec<Entity> {
            let refs: Vec<(&str, Value)> = cfgs.iter().map(|(t, v)| (t.as_str(), v.clone())).collect();
            seen_with(&refs)["meter1"].clone()
        };
        let objs = ["energy_l1", "energy_l2", "energy_l3", "energy_total"];
        let mut cfgs = vec![
            energy_cfg("energy_l1", "Energy L1", "total_increasing"),
            energy_cfg("energy_l2", "Energy L2", "total_increasing"),
            energy_cfg("energy_l3", "Energy L3", "total_increasing"),
        ];
        let old = of(cfgs.clone());
        let before = counted(&old, &objs);
        assert_eq!(before.len(), 3, "{before:?}");
        // The device announces a total of the whole too: each meter goes on
        // reading its phase, and the total is a reading of its own.
        cfgs.push(energy_cfg("energy_total", "Energy total", "total_increasing"));
        let new = replan(&refs(&cfgs), &old);
        assert_eq!(counted(&new, &objs), before);
        let total = new
            .binds
            .iter()
            .find(|b| b.topic == "meter/energy_total")
            .unwrap();
        assert_eq!(
            (total.capability.as_str(), total.value.as_str()),
            ("reading", "energy_total")
        );
        // Announced so again, it stays so.
        assert_eq!(replan(&refs(&cfgs), &new), new);
        // Added afresh, the total is the meter.
        assert_eq!(counted(&of(cfgs), &objs), [("main".to_owned(), 4500.0)]);
        // A plug's energy, then its total; a meter's tariffs, then theirs.
        for (first, then) in [
            (vec![("energy", "Energy")], ("total_energy", "Total Energy")),
            (
                vec![("t1", "Afname dag"), ("t2", "Afname nacht")],
                ("total", "Afname totaal"),
            ),
        ] {
            let mut cfgs: Vec<(String, Value)> = first
                .iter()
                .map(|(o, n)| energy_cfg(o, n, "total_increasing"))
                .collect();
            let mut objs: Vec<&str> = first.iter().map(|(o, _)| *o).collect();
            objs.push(then.0);
            let old = of(cfgs.clone());
            cfgs.push(energy_cfg(then.0, then.1, "total_increasing"));
            assert_eq!(
                counted(&replan(&refs(&cfgs), &old), &objs),
                counted(&old, &objs),
                "{}",
                then.1
            );
        }
    }

    #[test]
    fn a_total_named_by_its_phases_is_the_whole() {
        for whole in ["Energy L1-L3", "Energy L1+L2+L3", "Summe L1-L3"] {
            let p = of(vec![
                energy_cfg("energy_l1", "Energy L1", "total_increasing"),
                energy_cfg("energy_l2", "Energy L2", "total_increasing"),
                energy_cfg("energy_l3", "Energy L3", "total_increasing"),
                energy_cfg("energy_all", whole, "total_increasing"),
            ]);
            let objs = ["energy_l1", "energy_l2", "energy_l3", "energy_all"];
            assert_eq!(wh(&p, &objs), [4500.0], "{whole}");
        }
    }

    #[test]
    fn phases_beside_another_circuit_are_each_counted() {
        let p = of(vec![
            energy_cfg("energy_l1", "Energy L1", "total_increasing"),
            energy_cfg("energy_l2", "Energy L2", "total_increasing"),
            energy_cfg("energy_l3", "Energy L3", "total_increasing"),
            energy_cfg("dryer", "Dryer energy", "total_increasing"),
        ]);
        let objs = ["energy_l1", "energy_l2", "energy_l3", "dryer"];
        assert_eq!(wh(&p, &objs), [1500.0, 2500.0, 3500.0, 4500.0]);
    }

    #[test]
    fn day_and_night_tariffs_are_each_counted() {
        let mut cfgs = vec![
            energy_cfg("t1", "Afname dag", "total_increasing"),
            energy_cfg("t2", "Afname nacht", "total_increasing"),
        ];
        let objs = ["t1", "t2", "total"];
        assert_eq!(wh(&of(cfgs.clone()), &objs), [1500.0, 2500.0]);
        // Beside a total of both: the total alone.
        cfgs.push(energy_cfg("total", "Afname totaal", "total_increasing"));
        assert_eq!(wh(&of(cfgs), &objs), [3500.0]);
    }

    #[test]
    fn names_of_rooms_count_and_energy_made_does_not() {
        let objs = ["e"];
        for name in [
            "Energia soggiorno",
            "Energi dagligstue",
            "Watt hour meter",
            "Refrigerador",
            "Refrigeração",
        ] {
            let p = of(vec![energy_cfg("e", name, "total_increasing")]);
            assert_eq!(wh(&p, &objs), [1500.0], "{name}");
        }
        for name in [
            "Energia gerada total",
            "Énergie générée",
            "Consumo diário",
            "Energia hoje",
        ] {
            let p = of(vec![energy_cfg("e", name, "total_increasing")]);
            assert_eq!(wh(&p, &objs), [0.0; 0], "{name}");
        }
    }

    #[test]
    fn one_energy_with_two_totals_is_counted_once() {
        let objs = ["energy", "total_energy", "battery_charge", "battery_discharge"];
        let p = of(vec![
            energy_cfg("energy", "Energy", "total_increasing"),
            energy_cfg("total_energy", "Total Energy", "total_increasing"),
            energy_cfg("battery_charge", "Battery charge", "total_increasing"),
            energy_cfg("battery_discharge", "Battery discharge", "total_increasing"),
        ]);
        assert_eq!(counted(&p, &objs), [("main".to_owned(), 2500.0)]);
    }

    #[test]
    fn a_json_light_reads_and_commands() {
        let devices = seen_with(&[(
            "homeassistant/light/esp_lamp/config",
            json!({"name": "Lamp", "schema": "json", "stat_t": "esp/lamp/state", "cmd_t": "esp/lamp/set",
                "sup_clrm": ["color_temp", "xy"], "uniq_id": "lamp1", "dev": {"ids": "esp1", "name": "Desk lamp"},
                "avty_t": "esp/status"}),
        )]);
        let p = plan(&devices["esp1"]);
        assert_eq!(p.kind.as_deref(), Some("light"));
        let s = seen(
            &p,
            "esp/lamp/state",
            br#"{"state":"ON","brightness":128,"color_temp":370,"color":{"x":0.4,"y":0.3}}"#,
        );
        let get = |cap: &str| s.readings.iter().find(|r| r.1 == cap).map(|r| r.3.clone());
        assert_eq!(get("onoff"), Some(Data::Bool(true)));
        assert_eq!(get("level").and_then(|d| d.as_f64()).map(f64::round), Some(50.0));
        assert_eq!(get("color_temperature"), Some(Data::Number(2703.0)));
        assert!(matches!(get("color"), Some(Data::Color(c)) if c.xy == Some([0.4, 0.3])));
        let level = p.commands.iter().find(|c| c.capability == "level").unwrap();
        let (topic, body) = payload(level, &Data::Number(100.0)).unwrap();
        assert_eq!(
            (topic.as_str(), String::from_utf8(body).unwrap()),
            ("esp/lamp/set", r#"{"brightness":255}"#.to_owned())
        );
        let on = p.commands.iter().find(|c| c.capability == "onoff").unwrap();
        assert_eq!(payload(on, &Data::Bool(false)).unwrap().1, br#"{"state":"OFF"}"#);
        assert_eq!(seen(&p, "esp/status", b"offline").available, Some(false));
    }

    #[test]
    fn a_thermostat_a_cover_and_a_lock() {
        let dev = json!({"ids": "zw_7", "name": "Hall"});
        let devices = seen_with(&[
            (
                "homeassistant/climate/zw7/th/config",
                json!({"name": "Heating", "mode_stat_t": "zw/7/mode", "mode_cmd_t": "zw/7/mode/set",
                "modes": ["off", "heat", "auto"], "temp_stat_t": "zw/7/setpoint", "temp_cmd_t": "zw/7/setpoint/set",
                "curr_temp_t": "zw/7/temp", "act_t": "zw/7/action", "min_temp": 5, "max_temp": 28, "uniq_id": "zw7th", "dev": dev}),
            ),
            (
                "homeassistant/cover/zw7/blind/config",
                json!({"name": "Blind", "cmd_t": "zw/7/cover/set", "pos_t": "zw/7/pos",
                "set_pos_t": "zw/7/pos/set", "pos_open": 99, "uniq_id": "zw7cv", "dev": dev}),
            ),
            (
                "homeassistant/lock/zw7/lock/config",
                json!({"name": "Door", "cmd_t": "zw/7/lock/set", "stat_t": "zw/7/lock",
                "uniq_id": "zw7lk", "dev": dev}),
            ),
        ]);
        let p = plan(&devices["zw7/zw_7"]);
        assert_eq!(
            seen(&p, "zw/7/action", b"defrosting").readings[0].3,
            Data::Text("defrosting".into())
        );
        assert_eq!(
            seen(&p, "zw/7/mode", b"heat").readings[0].3,
            Data::Text("heat".into())
        );
        let set_mode = p.commands.iter().find(|c| c.command == "set_mode").unwrap();
        assert_eq!(payload(set_mode, &Data::Text("auto".into())).unwrap().1, b"auto");
        let th = p.parts[0]
            .capabilities
            .iter()
            .find(|c| c.capability == "thermostat")
            .unwrap();
        assert_eq!(
            (th.limits["setpoint"].min, th.limits["setpoint"].max),
            (Some(5.0), Some(28.0))
        );
        let pos = p.binds.iter().find(|b| b.value == "position").unwrap();
        assert!(
            convert(&pos.conv, "99")
                .and_then(|d| d.as_f64())
                .is_some_and(|v| (v - 100.0).abs() < 1e-9)
        );
        let set = p.commands.iter().find(|c| c.command == "set_position").unwrap();
        assert_eq!(payload(set, &Data::Number(50.0)).unwrap().1, b"50");
        let lock = p.commands.iter().find(|c| c.command == "lock").unwrap();
        assert_eq!(payload(lock, &Data::Null).unwrap().1, b"LOCK");
        assert_eq!(
            seen(&p, "zw/7/lock", b"UNLOCKED").readings[0].3,
            Data::Text("unlocked".into())
        );
    }

    #[test]
    fn triggers_and_events_are_button_presses() {
        let dev = json!({"ids": ["remote1"], "name": "Remote"});
        let devices = seen_with(&[
            (
                "homeassistant/device_automation/remote1/a/config",
                json!({"atype": "trigger", "t": "remote/1/action",
                "pl": "button_1_double", "type": "button_double_press", "stype": "button_1", "dev": dev}),
            ),
            (
                "homeassistant/device_automation/remote1/b/config",
                json!({"atype": "trigger", "t": "remote/1/action",
                "pl": "button_1_single", "type": "button_short_press", "stype": "button_1", "dev": dev}),
            ),
            (
                "homeassistant/event/remote1/e/config",
                json!({"name": "Button 2", "stat_t": "remote/1/event",
                "evt_typ": ["press", "long_press"], "uniq_id": "r1e", "dev": dev}),
            ),
        ]);
        let p = plan(&devices["remote1"]);
        assert_eq!(p.kind.as_deref(), Some("remote"));
        let s = seen(&p, "remote/1/action", b"button_1_double");
        assert_eq!(
            s.events,
            [("button_1".to_owned(), "multi_pressed".to_owned(), Some(2))]
        );
        let s = seen(&p, "remote/1/event", br#"{"event_type":"long_press"}"#);
        assert_eq!(s.events[0].1, "long_pressed");
    }

    #[test]
    fn a_device_based_config_and_what_is_skipped() {
        let devices = seen_with(&[
            (
                "homeassistant/device/plug9/config",
                json!({"dev": {"ids": "plug9", "name": "Plug 9", "mf": "Tasmota"},
                "o": {"name": "ESPHome"}, "stat_t": "plug9/state",
                "cmps": {"sw": {"p": "switch", "cmd_t": "plug9/set", "val_tpl": "{{ value_json.POWER }}", "uniq_id": "p9sw"},
                         "pw": {"p": "sensor", "dev_cla": "power", "unit_of_meas": "W", "val_tpl": "{{ value_json.Power }}", "uniq_id": "p9pw"}}}),
            ),
            (
                "homeassistant/sensor/0x00158d/temperature/config",
                json!({"stat_t": "zigbee2mqtt/x", "dev_cla": "temperature",
                "unit_of_meas": "°C", "dev": {"ids": ["zigbee2mqtt_0x00158d"]}, "o": {"name": "Zigbee2MQTT"}}),
            ),
        ]);
        assert_eq!(devices.len(), 1, "{:?}", devices.keys());
        let p = plan(&devices["plug9"]);
        let s = seen(&p, "plug9/state", br#"{"POWER":"ON","Power":42.5}"#);
        assert!(
            s.readings
                .iter()
                .any(|r| r.1 == "onoff" && r.3 == Data::Bool(true))
        );
        assert!(
            s.readings
                .iter()
                .any(|r| r.1 == "power_measurement" && r.3 == Data::Number(42.5))
        );
        assert_eq!(p.origin.as_deref(), Some("ESPHome"));
        // A config cleared with an empty payload goes.
        let mut s2 = Configs::default();
        s2.config(
            "homeassistant/device/plug9/config",
            b"{\"dev\":{\"ids\":\"plug9\"},\"cmps\":{\"a\":{\"p\":\"switch\",\"stat_t\":\"x\"}}}",
        );
        assert_eq!(s2.devices().len(), 1);
        s2.config("homeassistant/device/plug9/config", b"");
        assert!(s2.devices().is_empty());
    }

    fn cap<'a>(p: &'a HaPlan, part: &str, capability: &str) -> &'a PartCapability {
        p.parts
            .iter()
            .find(|x| x.part == part)
            .and_then(|x| x.capabilities.iter().find(|c| c.capability == capability))
            .unwrap_or_else(|| panic!("{part} has no {capability}: {:?}", p.parts))
    }

    #[test]
    fn a_number_a_select_a_text_and_a_button() {
        let devices = seen_with(&[(
            "homeassistant/device/gh/config",
            json!({"dev": {"ids": ["gh"], "name": "Greenhouse"}, "o": {"name": "greenhouse.py"},
                "cmps": {
                    "target": {"p": "number", "name": "Target", "min": 5, "max": 35, "step": 0.5,
                        "stat_t": "gh/target", "cmd_t": "gh/target/set", "uniq_id": "gh_target"},
                    "plain": {"p": "number", "name": "Plain", "cmd_t": "gh/plain/set", "uniq_id": "gh_plain"},
                    "mode": {"p": "select", "name": "Mode", "ops": ["auto", "manual", "off"],
                        "stat_t": "gh/mode", "cmd_t": "gh/mode/set", "uniq_id": "gh_mode"},
                    "note": {"p": "text", "name": "Note", "max": 1000, "ptrn": "[a-z]*",
                        "stat_t": "gh/note", "cmd_t": "gh/note/set", "uniq_id": "gh_note"},
                    "water": {"p": "button", "name": "Water", "cmd_t": "gh/water/press", "uniq_id": "gh_water"},
                    "reboot": {"p": "button", "name": "Restart", "dev_cla": "restart", "cmd_t": "gh/restart",
                        "pl_prs": "now", "uniq_id": "gh_reboot"}}}),
        )]);
        let p = plan(&devices["gh"]);
        assert!(p.left_out.is_empty(), "{:?}", p.left_out);
        // A number: its range and step, and 1, 100 and 1 where left out.
        let n = &cap(&p, "gh_target", "number").limits["value"];
        assert_eq!((n.min, n.max, n.step), (Some(5.0), Some(35.0), Some(0.5)));
        let n = &cap(&p, "gh_plain", "number").limits["value"];
        assert_eq!((n.min, n.max, n.step), (Some(1.0), Some(100.0), Some(1.0)));
        assert_eq!(seen(&p, "gh/target", b"21.5").readings[0].3, Data::Number(21.5));
        let set = p.commands.iter().find(|c| c.part == "gh_target").unwrap();
        assert_eq!(
            payload(set, &Data::Number(21.5)).unwrap(),
            ("gh/target/set".to_owned(), b"21.5".to_vec())
        );
        assert_eq!(payload(set, &Data::Number(22.0)).unwrap().1, b"22");
        assert_eq!(payload(set, &Data::Number(0.1 + 0.2)).unwrap().1, b"0.3");
        // A select: its options; a state not among them is not read.
        let c = cap(&p, "gh_mode", "choice");
        assert_eq!(
            c.limits["option"].options.as_deref(),
            Some(&["auto".to_owned(), "manual".to_owned(), "off".to_owned()][..])
        );
        assert_eq!(
            seen(&p, "gh/mode", b"manual").readings[0].3,
            Data::Text("manual".into())
        );
        assert!(seen(&p, "gh/mode", b"turbo").readings.is_empty());
        let choose = p.commands.iter().find(|c| c.part == "gh_mode").unwrap();
        assert_eq!(payload(choose, &Data::Text("off".into())).unwrap().1, b"off");
        // A text: 255 at most, whatever it announces.
        assert_eq!(cap(&p, "gh_note", "text").limits["text"].max, Some(255.0));
        let note = p.commands.iter().find(|c| c.part == "gh_note").unwrap();
        assert_eq!(
            payload(note, &Data::Text("Tomatoes".into())).unwrap().1,
            b"Tomatoes"
        );
        // A button: PRESS unless set, a restart the same, last_pressed listed.
        let water = p.commands.iter().find(|c| c.part == "gh_water").unwrap();
        assert_eq!(
            payload(water, &Data::Null).unwrap(),
            ("gh/water/press".to_owned(), b"PRESS".to_vec())
        );
        let reboot = p.commands.iter().find(|c| c.part == "gh_reboot").unwrap();
        assert_eq!(
            (
                reboot.capability.as_str(),
                payload(reboot, &Data::Null).unwrap().1
            ),
            ("push_button", b"now".to_vec())
        );
        assert_eq!(cap(&p, "gh_water", "push_button").values, ["last_pressed"]);
        // Only such components: the device is still offered, with no kind.
        assert_eq!(p.kind, None);
        assert_eq!(p.command_topics()[0], "gh/target/set");
    }

    #[test]
    fn what_cannot_be_served_is_left_out_with_its_reason() {
        let many: Vec<String> = (0..65).map(|i| format!("o{i}")).collect();
        let devices = seen_with(&[(
            "homeassistant/device/bad/config",
            json!({"dev": {"ids": ["bad"], "name": "Bad"},
                "cmps": {
                    "a": {"p": "number", "name": "Upside down", "min": 10, "max": 5, "cmd_t": "b/a"},
                    "b": {"p": "number", "name": "No step", "step": 0, "cmd_t": "b/b"},
                    "c": {"p": "number", "name": "Words", "min": "low", "cmd_t": "b/c"},
                    "d": {"p": "select", "name": "Many", "options": many, "cmd_t": "b/d"},
                    "e": {"p": "select", "name": "Long", "options": ["x".repeat(65)], "cmd_t": "b/e"},
                    "f": {"p": "text", "name": "Secret", "mode": "password", "cmd_t": "b/f"},
                    "g": {"p": "button", "name": "Nowhere"},
                    "h": {"p": "update", "name": "Firmware"},
                    "i": {"p": "switch", "name": "Relay", "cmd_t": "b/i", "stat_t": "b/i/state"}}}),
        )]);
        let p = plan(&devices["bad"]);
        let said = p.left_out.join("; ");
        for want in [
            "Upside down (a number whose lowest is not below its highest",
            "No step (a number whose lowest is not below its highest, or whose step is not above zero)",
            "Words (a number whose range is not a number)",
            "Many (a choice of 65 options; at most 64 are taken)",
            "Long (a choice with an option empty or longer than 64 characters)",
            "Secret (a password: it would be shown and kept in the history)",
            "Nowhere (no command topic)",
            "Firmware (update)",
        ] {
            assert!(said.contains(want), "{want} in {said}");
        }
        assert_eq!(p.parts.len(), 1, "only the switch: {:?}", p.parts);
    }

    #[test]
    fn more_that_is_left_out_or_cut() {
        let devices = seen_with(&[(
            "homeassistant/device/odd/config",
            json!({"dev": {"ids": ["odd"], "name": "Odd"},
                "cmps": {
                    "a": {"p": "select", "name": "Empty", "options": ["", "x"], "cmd_t": "o/a"},
                    "b": {"p": "text", "name": "Zero", "max": 0, "cmd_t": "o/b"},
                    "c": {"p": "text", "name": "Word", "max": "x", "cmd_t": "o/c"},
                    "d": {"p": "number", "name": "Target", "unit_of_measurement": "°C", "cmd_t": "o/d", "stat_t": "o/d/s"},
                    "e": {"p": "select", "name": "Spaced", "options": [" auto", "off"], "cmd_t": "o/e", "stat_t": "o/e/s"},
                    "f": {"p": "text", "name": "Short", "max": 5, "cmd_t": "o/f", "stat_t": "o/f/s"},
                    "g": {"p": "number", "name": "Huge", "min": -1e303, "max": 1e303, "cmd_t": "o/g", "stat_t": "o/g/s"}}}),
        )]);
        let p = plan(&devices["odd"]);
        let said = p.left_out.join("; ");
        for want in [
            "Empty (a choice with an option empty or longer than 64 characters)",
            "Zero (a text whose longest is under one character)",
            "Word (a text whose longest is not a number)",
            "Target (its unit °C is not shown: a number has none)",
        ] {
            assert!(said.contains(want), "{want} in {said}");
        }
        // A number that is not finite is not read.
        for bad in [&b"nan"[..], b"inf", b"-inf", b"1e999"] {
            assert!(seen(&p, "o/d/s", bad).readings.is_empty(), "{bad:?}");
        }
        assert_eq!(seen(&p, "o/d/s", b"20").readings[0].3, Data::Number(20.0));
        // An option with a space before it is read as it came.
        assert_eq!(
            seen(&p, "o/e/s", b" auto").readings[0].3,
            Data::Text(" auto".into())
        );
        assert_eq!(
            seen(&p, "o/e/s", b"off\n").readings[0].3,
            Data::Text("off".into())
        );
        // A text keeps its spaces and is cut at its own longest.
        assert_eq!(
            seen(&p, "o/f/s", b"  ab\n").readings[0].3,
            Data::Text("  ab".into())
        );
        assert_eq!(
            seen(&p, "o/f/s", b"abcdefgh").readings[0].3,
            Data::Text("abcde".into())
        );
        let short = p.commands.iter().find(|c| c.topic == "o/f").unwrap();
        assert_eq!(payload(short, &Data::Text(" a b ".into())).unwrap().1, b" a b ");
        // A huge number is sent as it is; one that is not finite never.
        let huge = p.commands.iter().find(|c| c.topic == "o/g").unwrap();
        assert_eq!(payload(huge, &Data::Number(1e303)).unwrap().1, b"1e+303");
        assert_eq!(payload(huge, &Data::Number(-5e302)).unwrap().1, b"-5e+302");
        assert_eq!(payload(huge, &Data::Number(f64::NAN)), None);
        assert_eq!(payload(huge, &Data::Number(f64::INFINITY)), None);
    }

    #[test]
    fn two_keys_that_are_one_id_once_shortened_get_two_parts() {
        let devices = seen_with(&[(
            "homeassistant/device/gh/config",
            json!({"dev": {"ids": ["gh"]},
                "cmps": {
                    "greenhouse_target_temperature_north_bed": {"p": "number", "name": "North", "cmd_t": "gh/n", "stat_t": "gh/n/s"},
                    "greenhouse_target_temperature_south_bed": {"p": "number", "name": "South", "cmd_t": "gh/s", "stat_t": "gh/s/s"},
                    "a-b": {"p": "button", "name": "Dash", "cmd_t": "gh/d"},
                    "a_b": {"p": "select", "name": "Under", "options": ["x"], "cmd_t": "gh/u"}}}),
        )]);
        assert_eq!(
            homesm_base::ids::slug("gh_greenhouse_target_temperature_north_bed", 32),
            homesm_base::ids::slug("gh_greenhouse_target_temperature_south_bed", 32)
        );
        let p = plan(&devices["gh"]);
        let ids: Vec<&str> = p.parts.iter().map(|x| x.part.as_str()).collect();
        assert_eq!(ids.len(), 4, "{ids:?}");
        let mut unique = ids.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), 4, "{ids:?}");
        assert!(ids.iter().all(|i| i.len() <= 32), "{ids:?}");
        // Each part has its own command and its own reading.
        for t in ["gh/n", "gh/s", "gh/d", "gh/u"] {
            assert_eq!(p.commands.iter().filter(|c| c.topic == t).count(), 1, "{t}");
        }
        let north = p.binds.iter().find(|b| b.topic == "gh/n/s").unwrap();
        let south = p.binds.iter().find(|b| b.topic == "gh/s/s").unwrap();
        assert_ne!(north.part, south.part);
        assert!(ids.contains(&"gh_a_b") && ids.contains(&"gh_a_b_2"), "{ids:?}");
    }

    #[test]
    fn configs_under_one_node_never_join_a_device_of_another() {
        let devices = seen_with(&[
            (
                "homeassistant/device/plug9/config",
                json!({"dev": {"ids": "plug9", "name": "Desk plug"},
                    "cmps": {"sw": {"p": "switch", "cmd_t": "plug9/set", "stat_t": "plug9/state"}}}),
            ),
            // Another program names the plug's identifier, under its own node.
            (
                "homeassistant/device/intruder/config",
                json!({"dev": {"ids": "plug9", "name": "Not the plug"},
                    "cmps": {"b": {"p": "button", "cmd_t": "zigbee2mqtt/front_door/set", "pl_prs": "{\"state\":\"UNLOCK\"}"}}}),
            ),
            (
                "homeassistant/button/intruder/x/config",
                json!({"dev": {"ids": ["plug9"]}, "cmd_t": "zigbee2mqtt/garage/set"}),
            ),
            // A node with an identifier of its own name, and one without a node.
            (
                "homeassistant/sensor/A4C1/t/config",
                json!({"dev": {"ids": ["A4C1"]}, "dev_cla": "temperature", "stat_t": "omg/A4C1"}),
            ),
            (
                "homeassistant/sensor/esp1/config",
                json!({"dev": {"ids": ["esp1"]}, "dev_cla": "temperature", "stat_t": "esp1/t"}),
            ),
        ]);
        let keys: Vec<&str> = devices.keys().map(String::as_str).collect();
        assert_eq!(keys, ["A4C1", "esp1", "intruder/plug9", "plug9"]);
        let plug = plan(&devices["plug9"]);
        assert_eq!(plug.command_topics(), ["plug9/set"]);
        assert_eq!(about(&devices["plug9"]).0, "Desk plug");
        assert_eq!(
            plan(&devices["intruder/plug9"]).command_topics(),
            ["zigbee2mqtt/garage/set", "zigbee2mqtt/front_door/set"]
        );
        assert_eq!(device_id("intruder/plug9"), "mqtt_intruder_plug9");
        assert_eq!(owner("homeassistant/device/a/b/config"), "a");
        assert_eq!(owner("homeassistant/switch/x/config"), "");
        assert_eq!(owner("homeassistant/switch/n/x/config"), "n");
    }

    /// A source's words are no direction: a monitor's two channels stay two
    /// parts; words of use and of export still pair.
    #[test]
    fn a_source_beside_energy_drawn_is_a_part_of_its_own() {
        for (drawn, returned) in [
            ("Energy", "Solar Energy"),
            ("Total Power", "Solar Power"),
            ("Energy", "Solar yield"),
            ("Energy", "PV"),
            ("Energy", "Generation"),
        ] {
            let (class, unit, state) = if drawn.contains("Power") {
                ("power", "W", "measurement")
            } else {
                ("energy", "kWh", "total_increasing")
            };
            let p = of(vec![
                sensor_cfg("drawn", drawn, class, unit, state),
                sensor_cfg("returned", returned, class, unit, state),
            ]);
            let part = |obj: &str| {
                p.binds
                    .iter()
                    .find(|b| b.topic == format!("meter/{obj}"))
                    .unwrap()
                    .part
                    .clone()
            };
            assert_ne!(part("drawn"), part("returned"), "{drawn} / {returned}");
        }
        for (drawn, returned) in [
            ("Energy Consumed", "Energy Produced"),
            ("Grid import", "Grid export"),
        ] {
            let p = of(vec![
                energy_cfg("drawn", drawn, "total_increasing"),
                energy_cfg("returned", returned, "total_increasing"),
            ]);
            assert_eq!(
                flows(&p, &["drawn", "returned"]),
                [
                    ("main".to_owned(), "imported".to_owned(), 1500.0),
                    ("main".to_owned(), "exported".to_owned(), 2500.0)
                ],
                "{drawn} / {returned}"
            );
        }
    }

    /// A battery with one power of one way says that way while it flows,
    /// and no state otherwise.
    #[test]
    fn a_battery_s_lone_power_says_only_its_own_way() {
        for (name, w, state) in [
            ("Battery charge power", "500", Some("charging")),
            ("Battery charge power", "0", None),
            ("Battery discharge power", "500", Some("discharging")),
            ("Battery discharge power", "0", None),
        ] {
            let p = of(vec![
                sensor_cfg("soc", "Battery SOC", "battery", "%", "measurement"),
                sensor_cfg("power", name, "power", "W", "measurement"),
                energy_cfg("charge", "Battery energy in", "total_increasing"),
            ]);
            let s = seen_held(&p, "meter/power", w.as_bytes(), &mut HashMap::new());
            let got = s.readings.iter().find(|r| r.2 == "state").map(|r| r.3.clone());
            assert_eq!(got, state.map(|s| Data::Text(s.into())), "{name} {w}");
        }
    }

    /// On a home battery, a battery's energy out and power out are its
    /// discharge.
    #[test]
    fn a_battery_s_energy_out_is_its_discharge() {
        let p = of(vec![
            sensor_cfg("soc", "Battery SOC", "battery", "%", "measurement"),
            energy_cfg("energy_in", "Battery Energy In", "total_increasing"),
            energy_cfg("energy_out", "Battery Energy Out", "total_increasing"),
            sensor_cfg("power_out", "Battery Power Out", "power", "W", "measurement"),
        ]);
        let part = "meter1_soc";
        assert_eq!(
            flows(&p, &["soc", "energy_in", "energy_out"]),
            [
                (part.to_owned(), "imported".to_owned(), 2500.0),
                (part.to_owned(), "exported".to_owned(), 3500.0)
            ]
        );
        let s = seen_held(&p, "meter/power_out", b"700", &mut HashMap::new());
        assert_eq!(
            s.readings
                .iter()
                .map(|r| (r.0.as_str(), r.1.as_str(), r.3.clone()))
                .collect::<Vec<_>>(),
            [
                (part, "power_measurement", Data::Number(-700.0)),
                (part, "energy_storage", Data::Text("discharging".into()))
            ]
        );
    }

    /// A sum's term with no state topic is no term, and marks no other
    /// value as one.
    #[test]
    fn a_term_without_a_topic_marks_no_other_value() {
        let mut power = sensor_cfg(
            "charge_power",
            "Battery charge power",
            "power",
            "W",
            "measurement",
        );
        power.1.as_object_mut().unwrap().remove("stat_t");
        let p = of(vec![
            sensor_cfg("soc", "Battery SOC", "battery", "%", "measurement"),
            energy_cfg("charge", "Battery charge", "total_increasing"),
            power,
        ]);
        let charge = p.binds.iter().find(|b| b.topic == "meter/charge").unwrap();
        assert_eq!(charge.sum, None);
        assert_eq!(
            seen_held(&p, "meter/charge", b"1.5", &mut HashMap::new()).readings,
            [(
                "meter1_soc".to_owned(),
                "energy_meter".to_owned(),
                "imported".to_owned(),
                Data::Number(1500.0)
            )]
        );
    }

    /// A sensor's config as OpenDTU announces it for one of its inverters
    /// (an HM-800, serial 116180000001, behind the DTU `opendtu_1a2b3c`):
    /// its config topic `sensor/dtu_<serial>/ch<N>_<field>/config`, its
    /// state topic `solar/<serial>/<N>/<field>`.
    fn dtu_cfg(obj: &str, class: Option<&str>, unit: &str, state: Option<&str>) -> (String, Value) {
        let (ch, field) = obj.split_once('_').unwrap();
        let n = ch.trim_start_matches("ch");
        let name = if n == "0" {
            field.to_owned()
        } else {
            format!("CH{n} {field}")
        };
        let mut v = json!({"name": name,
            "stat_t": format!("solar/116180000001/{n}/{}", field.to_lowercase()),
            "uniq_id": format!("116180000001_{obj}"), "unit_of_meas": unit,
            "dev": {"name": "Balkon", "ids": "116180000001", "cu": "http://192.0.2.10", "mf": "OpenDTU",
                "mdl": "HM-800", "sw": "abc1234", "via_device": "opendtu_1a2b3c"}});
        if let Some(c) = class {
            v["dev_cla"] = json!(c);
        }
        if let Some(s) = state {
            v["stat_cla"] = json!(s);
        }
        (format!("homeassistant/sensor/dtu_116180000001/{obj}/config"), v)
    }

    #[test]
    fn an_inverter_opendtu_announces_is_a_solar_inverter() {
        let cfgs = vec![
            dtu_cfg("ch0_Power", Some("power"), "W", Some("measurement")),
            dtu_cfg("ch0_PowerDC", Some("power"), "W", Some("measurement")),
            dtu_cfg("ch0_YieldTotal", Some("energy"), "kWh", Some("total_increasing")),
            dtu_cfg("ch0_YieldDay", Some("energy"), "Wh", Some("total_increasing")),
            dtu_cfg("ch0_Voltage", Some("voltage"), "V", Some("measurement")),
            dtu_cfg("ch0_Temperature", Some("temperature"), "°C", Some("measurement")),
            dtu_cfg("ch0_Efficiency", None, "%", None),
            dtu_cfg("ch1_Power", Some("power"), "W", Some("measurement")),
            dtu_cfg("ch1_Voltage", Some("voltage"), "V", Some("measurement")),
            dtu_cfg("ch1_YieldTotal", Some("energy"), "kWh", Some("total_increasing")),
            dtu_cfg("ch2_Power", Some("power"), "W", Some("measurement")),
            dtu_cfg("ch2_YieldDay", Some("energy"), "Wh", Some("total_increasing")),
        ];
        let refs: Vec<(&str, Value)> = cfgs.iter().map(|(t, v)| (t.as_str(), v.clone())).collect();
        let devices = seen_with(&refs);
        let p = plan(&devices["dtu_116180000001/116180000001"]);
        assert_eq!(p.kind.as_deref(), Some("solar_inverter"));
        let read = |topic: &str, payload: &str| -> Vec<(String, String, String, Data)> {
            seen(&p, &format!("solar/116180000001/{topic}"), payload.as_bytes()).readings
        };
        let one = |r: Vec<(String, String, String, Data)>| -> (String, String, String, Data) {
            assert_eq!(r.len(), 1, "{r:?}");
            r.into_iter().next().unwrap()
        };
        // The AC power, below zero while it produces; the lifetime yield
        // the main part's energy out, with no `imported`.
        assert_eq!(
            one(read("0/power", "230")),
            (
                "main".into(),
                "power_measurement".into(),
                "power".into(),
                Data::Number(-230.0)
            )
        );
        assert_eq!(
            one(read("0/yieldtotal", "12.5")),
            (
                "main".into(),
                "energy_meter".into(),
                "exported".into(),
                Data::Number(12_500.0)
            )
        );
        assert_eq!(meter_values(&p, "main"), ["exported"]);
        assert!(
            p.binds
                .iter()
                .all(|b| !(b.capability == "energy_meter" && b.value == "imported"))
        );
        assert_eq!(
            one(read("0/voltage", "231.5")),
            (
                "main".into(),
                "power_measurement".into(),
                "voltage".into(),
                Data::Number(231.5)
            )
        );
        // Each DC input a part of its own, a panel string's readings.
        assert_eq!(
            one(read("1/power", "120")),
            (
                "pv1".into(),
                "reading".into(),
                "power".into(),
                Data::Number(120.0)
            )
        );
        assert_eq!(
            one(read("1/voltage", "33.2")),
            (
                "pv1".into(),
                "reading".into(),
                "voltage".into(),
                Data::Number(33.2)
            )
        );
        assert_eq!(one(read("2/power", "115")).0, "pv2");
        let pv1 = p.parts.iter().find(|x| x.part == "pv1").unwrap();
        assert_eq!(pv1.label.as_deref(), Some("CH1"));
        assert!(pv1.capabilities.iter().all(|c| c.capability != "energy_meter"));
        // The day's yield and the DC power are readings; the inputs' totals
        // are not mapped.
        for (topic, value) in [("0/yieldday", "energy_total"), ("0/powerdc", "power")] {
            let r = one(read(topic, "10"));
            assert_eq!((r.1.as_str(), r.2.as_str()), ("reading", value), "{topic}");
        }
        for topic in ["1/yieldtotal", "2/yieldday"] {
            assert!(read(topic, "10").is_empty(), "{topic}");
        }
        // Nothing of it is the home's use.
        let objs: Vec<String> = ["0/power", "0/yieldtotal", "0/yieldday", "1/yieldtotal"]
            .iter()
            .map(|t| (*t).to_owned())
            .collect();
        for t in &objs {
            assert!(
                read(t, "1")
                    .iter()
                    .all(|r| !(r.1 == "energy_meter" && r.2 == "imported"))
            );
        }
        // The DTU's own device is no inverter.
        let dtu = json!({"name": "OpenDTU", "ids": "opendtu_1a2b3c", "mf": "OpenDTU", "mdl": "OpenDTU"});
        let devices = seen_with(&[(
            "homeassistant/sensor/opendtu_1a2b3c/ac_power/config",
            json!({"name": "AC Power", "stat_t": "solar/dtu/ac/power", "uniq_id": "opendtu_1a2b3c_ac_power",
                "unit_of_meas": "W", "dev_cla": "power", "stat_cla": "measurement", "dev": dtu}),
        )]);
        let p = plan(&devices["opendtu_1a2b3c"]);
        assert_ne!(p.kind.as_deref(), Some("solar_inverter"));
        assert_eq!(
            seen(&p, "solar/dtu/ac/power", b"300").readings[0].3,
            Data::Number(300.0)
        );
    }

    /// The DTU's own device sums its inverters: its totals and powers are
    /// readings, so the energy produced and its power are counted once, at
    /// the inverters; its health values stay as they are.
    #[test]
    fn the_dtu_s_sums_are_readings_and_its_inverter_counts() {
        let dtu = json!({"name": "OpenDTU", "ids": "opendtu_1a2b3c", "cu": "http://192.0.2.10",
            "mf": "OpenDTU", "mdl": "OpenDTU", "sw": "abc1234"});
        let own = |id: &str, name: &str, topic: &str, class: &str, unit: &str, state: &str| {
            (
                format!("homeassistant/sensor/opendtu_1a2b3c/{id}/config"),
                json!({"name": name, "stat_t": format!("solar/{topic}"), "uniq_id": format!("opendtu_1a2b3c_{id}"),
                    "unit_of_meas": unit, "dev_cla": class, "stat_cla": state, "dev": dtu}),
            )
        };
        let mut cfgs = vec![
            own(
                "yield_total",
                "Yield Total",
                "ac/yieldtotal",
                "energy",
                "kWh",
                "total_increasing",
            ),
            own(
                "yield_day",
                "Yield Day",
                "ac/yieldday",
                "energy",
                "Wh",
                "total_increasing",
            ),
            own("ac_power", "AC Power", "ac/power", "power", "W", "measurement"),
            own("dc_power", "DC Power", "dc/power", "power", "W", "measurement"),
            own(
                "temperature",
                "Temperature",
                "dtu/temperature",
                "temperature",
                "°C",
                "measurement",
            ),
            own(
                "wifi_signal",
                "WiFi Signal",
                "dtu/rssi",
                "signal_strength",
                "dBm",
                "measurement",
            ),
        ];
        cfgs.push(dtu_cfg("ch0_Power", Some("power"), "W", Some("measurement")));
        cfgs.push(dtu_cfg(
            "ch0_YieldTotal",
            Some("energy"),
            "kWh",
            Some("total_increasing"),
        ));
        // The DTU's temperature and Wi-Fi signal are diagnostic, as OpenDTU
        // announces them.
        for (t, v) in cfgs.iter_mut() {
            if t.ends_with("/temperature/config") || t.ends_with("/wifi_signal/config") {
                v["ent_cat"] = json!("diagnostic");
            }
        }
        let refs: Vec<(&str, Value)> = cfgs.iter().map(|(t, v)| (t.as_str(), v.clone())).collect();
        let devices = seen_with(&refs);
        let p = plan(&devices["opendtu_1a2b3c"]);
        // A diagnostic value gives the DTU no kind.
        assert_eq!(p.kind, None);
        let bind = |topic: &str| {
            let b = p
                .binds
                .iter()
                .find(|b| b.topic == format!("solar/{topic}"))
                .unwrap();
            (b.capability.clone(), b.value.clone())
        };
        for (topic, value) in [
            ("ac/yieldtotal", "energy_total"),
            ("ac/yieldday", "energy_total"),
            ("ac/power", "power"),
            ("dc/power", "power"),
        ] {
            assert_eq!(bind(topic), ("reading".to_owned(), value.to_owned()), "{topic}");
        }
        assert!(p.parts.iter().all(|x| {
            x.capabilities
                .iter()
                .all(|c| c.capability != "energy_meter" && c.capability != "power_measurement")
        }));
        // Its health values as before.
        assert_eq!(
            bind("dtu/temperature"),
            ("temperature_measurement".to_owned(), "temperature".to_owned())
        );
        assert_eq!(bind("dtu/rssi"), ("signal".to_owned(), "strength".to_owned()));
        // The inverter's energy out and power, once.
        let inv = plan(&devices["dtu_116180000001/116180000001"]);
        let at = |topic: &str| {
            let r = seen(&inv, &format!("solar/116180000001/{topic}"), b"2").readings;
            (r[0].1.clone(), r[0].2.clone())
        };
        assert_eq!(
            at("0/yieldtotal"),
            ("energy_meter".to_owned(), "exported".to_owned())
        );
        assert_eq!(
            at("0/power"),
            ("power_measurement".to_owned(), "power".to_owned())
        );
    }

    /// What a state reaches: each reading of `meter/<obj>` carrying the
    /// payload, as its part, capability, value and number.
    fn reached(p: &HaPlan, obj: &str, payload: &str) -> Vec<(String, String, String, f64)> {
        seen(p, &format!("meter/{obj}"), payload.as_bytes())
            .readings
            .into_iter()
            .map(|(part, cap, value, d)| {
                assert!(
                    p.parts
                        .iter()
                        .any(|x| x.part == part && x.capabilities.iter().any(|c| c.capability == cap)),
                    "{part} {cap}"
                );
                (part, cap, value, (d.as_f64().unwrap() * 1e4).round() / 1e4)
            })
            .collect()
    }

    fn to(part: &str, cap: &str, value: &str, n: f64) -> Vec<(String, String, String, f64)> {
        vec![(part.to_owned(), cap.to_owned(), value.to_owned(), n)]
    }

    /// No part of a plan has an energy meter, and no bind reads one.
    fn no_energy_meter(p: &HaPlan) {
        assert!(p.binds.iter().all(|b| b.capability != "energy_meter"));
        for x in &p.parts {
            assert!(
                x.capabilities.iter().all(|c| c.capability != "energy_meter"),
                "{}",
                x.part
            );
        }
    }

    /// A gas total in m³, ft³ or CCF is a gas meter's volume in litres on a
    /// part `gas`, its flow beside it; the device a gas meter.
    #[test]
    fn a_gas_meter_in_its_units() {
        for (unit, payload, litres) in [
            ("m³", "1.5", 1500.0),
            ("ft³", "100", 2831.6847),
            ("CCF", "2", 5663.3693),
        ] {
            let p = of(vec![
                sensor_cfg("gas", "Gas meter", "gas", unit, "total_increasing"),
                sensor_cfg("gas_flow", "Gas flow", "volume_flow_rate", "m³/h", "measurement"),
            ]);
            assert_eq!(p.kind.as_deref(), Some("gas_meter"), "{unit}");
            let gas = p.parts.iter().find(|x| x.part == "gas").unwrap();
            assert_eq!(gas.kind.as_deref(), Some("gas_meter"));
            assert_eq!(gas.capabilities[0].capability, "gas_meter");
            assert_eq!(gas.capabilities[0].values, ["flow"]);
            assert_eq!(p.parts.len(), 1, "{unit}");
            assert_eq!(
                reached(&p, "gas", payload),
                to("gas", "gas_meter", "volume", litres),
                "{unit}"
            );
            assert_eq!(
                reached(&p, "gas_flow", "0.6"),
                to("gas", "gas_meter", "flow", 10.0)
            );
            no_energy_meter(&p);
        }
    }

    /// Water in litres and in US gallons: two water meters, `water` and
    /// `water_2`, the water's temperature on the first.
    #[test]
    fn water_meters_in_litres_and_gallons() {
        let p = of(vec![
            sensor_cfg("cold", "Cold water", "water", "L", "total_increasing"),
            sensor_cfg("garden", "Garden water", "water", "gal", "total_increasing"),
            sensor_cfg(
                "water_temp",
                "Water temperature",
                "temperature",
                "°C",
                "measurement",
            ),
        ]);
        assert_eq!(p.kind.as_deref(), Some("water_meter"));
        let ids: Vec<&str> = p.parts.iter().map(|x| x.part.as_str()).collect();
        assert_eq!(ids, ["water", "water_2"]);
        assert_eq!(
            reached(&p, "cold", "120.5"),
            to("water", "water_meter", "volume", 120.5)
        );
        assert_eq!(
            reached(&p, "garden", "10"),
            to("water_2", "water_meter", "volume", 37.8541)
        );
        assert_eq!(
            reached(&p, "water_temp", "9.5"),
            to("water", "water_meter", "temperature", 9.5)
        );
        assert_eq!(p.parts[0].label.as_deref(), Some("Cold water"));
        assert_eq!(p.parts[0].capabilities[0].values, ["temperature"]);
        no_energy_meter(&p);
    }

    /// Energy in MJ named as heat is a heat meter's, with its power and
    /// its supply and return temperatures; named as gas a gas meter's;
    /// the electricity beside them alone counted.
    #[test]
    fn heat_and_gas_in_mj_are_their_meters() {
        let p = of(vec![
            sensor_cfg("heat", "Heat energy", "energy", "MJ", "total_increasing"),
            sensor_cfg("heat_power", "Heat power", "power", "kW", "measurement"),
            sensor_cfg("supply", "Supply temperature", "temperature", "°C", "measurement"),
            sensor_cfg("return", "Return temperature", "temperature", "°C", "measurement"),
            sensor_cfg("gas", "Gas consumption", "energy", "MJ", "total_increasing"),
            energy_cfg("energy", "Energy", "total_increasing"),
        ]);
        assert_eq!(p.kind.as_deref(), Some("power_meter"));
        assert_eq!(
            reached(&p, "heat", "36"),
            to("heat", "heat_meter", "energy", 10_000.0)
        );
        assert_eq!(
            reached(&p, "heat_power", "2.5"),
            to("heat", "heat_meter", "power", 2500.0)
        );
        assert_eq!(
            reached(&p, "supply", "55.5"),
            to("heat", "heat_meter", "supply_temperature", 55.5)
        );
        assert_eq!(
            reached(&p, "return", "35"),
            to("heat", "heat_meter", "return_temperature", 35.0)
        );
        assert_eq!(
            reached(&p, "gas", "3.6"),
            to("gas", "gas_meter", "energy", 1000.0)
        );
        let heat = p.parts.iter().find(|x| x.part == "heat").unwrap();
        assert_eq!(heat.kind.as_deref(), Some("heat_meter"));
        assert_eq!(
            heat.capabilities[0].values,
            ["power", "return_temperature", "supply_temperature"]
        );
        assert_eq!(
            counted(&p, &["heat", "heat_power", "supply", "return", "gas", "energy"]).len(),
            1
        );
        assert_eq!(counted(&p, &["energy"]), [("main".to_owned(), 1500.0)]);
        // Each alone: a heat meter, a gas meter.
        for (obj, name, kind) in [
            ("heat", "Heat energy", "heat_meter"),
            ("gas", "Gas consumption", "gas_meter"),
        ] {
            let p = of(vec![sensor_cfg(obj, name, "energy", "MJ", "total_increasing")]);
            assert_eq!(p.kind.as_deref(), Some(kind), "{name}");
            no_energy_meter(&p);
        }
    }

    /// What is no meter of gas, water or heat becomes none: a gas total
    /// that may go down, a day's count, a flow beside a gas and a water
    /// meter whose words name neither, a heat pump's power.
    #[test]
    fn what_is_no_meter_of_gas_water_or_heat_stays_a_reading() {
        let p = of(vec![
            sensor_cfg("gas_net", "Gas net", "gas", "m³", "total"),
            sensor_cfg("gas_today", "Gas today", "gas", "m³", "total_increasing"),
            sensor_cfg("gas", "Gas", "gas", "m³", "total_increasing"),
            sensor_cfg("water", "Water", "water", "m³", "total_increasing"),
            sensor_cfg("flow", "Flow", "volume_flow_rate", "m³/h", "measurement"),
            sensor_cfg("hp_power", "Heat pump power", "power", "W", "measurement"),
            sensor_cfg(
                "hp_heat",
                "Heat pump heat energy",
                "energy",
                "kWh",
                "total_increasing",
            ),
        ]);
        for obj in ["gas_net", "gas_today"] {
            let b = p
                .binds
                .iter()
                .find(|b| b.topic == format!("meter/{obj}"))
                .unwrap();
            assert_eq!(
                (b.capability.as_str(), b.value.as_str()),
                ("reading", "volume_total"),
                "{obj}"
            );
        }
        let flow = p.binds.iter().find(|b| b.topic == "meter/flow").unwrap();
        assert_eq!(
            (flow.capability.as_str(), flow.value.as_str()),
            ("reading", "volume_flow")
        );
        let power = p.binds.iter().find(|b| b.topic == "meter/hp_power").unwrap();
        assert_eq!(
            (power.capability.as_str(), power.value.as_str()),
            ("power_measurement", "power")
        );
        assert_eq!(reached(&p, "gas", "1"), to("gas", "gas_meter", "volume", 1000.0));
        assert_eq!(
            reached(&p, "water", "1"),
            to("water", "water_meter", "volume", 1000.0)
        );
        assert_eq!(
            reached(&p, "hp_heat", "2"),
            to("heat", "heat_meter", "energy", 2000.0)
        );
        assert_eq!(p.kind.as_deref(), Some("power_meter"));
    }

    /// The part, capability and value a topic's bind fills.
    fn bound(p: &HaPlan, obj: &str) -> (String, String, String) {
        let b = p
            .binds
            .iter()
            .find(|b| b.topic == format!("meter/{obj}"))
            .unwrap();
        (b.part.clone(), b.capability.clone(), b.value.clone())
    }

    fn fills(part: &str, cap: &str, value: &str) -> (String, String, String) {
        (part.to_owned(), cap.to_owned(), value.to_owned())
    }

    /// Beside a heat total, a volume whose name names no water is the heat
    /// meter's, never the home's water; one named as a water meter's stays
    /// water.
    #[test]
    fn a_volume_beside_heat_is_the_heat_meter_s_unless_named_water() {
        for (name, class) in [("Volume", "water"), ("Total volume", "volume")] {
            let p = of(vec![
                energy_cfg("heat", "Heat energy", "total_increasing"),
                sensor_cfg("vol", name, class, "m³", "total_increasing"),
            ]);
            assert_eq!(
                reached(&p, "vol", "1.5"),
                to("heat", "heat_meter", "volume", 1500.0),
                "{name}"
            );
            assert_eq!(p.kind.as_deref(), Some("heat_meter"), "{name}");
        }
        let p = of(vec![
            energy_cfg("heat", "Heat energy", "total_increasing"),
            sensor_cfg("vol", "Water meter", "water", "m³", "total_increasing"),
        ]);
        assert_eq!(
            reached(&p, "vol", "1.5"),
            to("water", "water_meter", "volume", 1500.0)
        );
    }

    /// HeishaMon's heat pump power consumption, announced before its heat
    /// power production, stays the pump's power; only the heat is the heat
    /// meter's.
    #[test]
    fn a_heat_pump_s_power_consumption_is_no_heat_power() {
        let p = of(vec![
            sensor_cfg(
                "heat_power_consumption",
                "Heat_Power_Consumption",
                "power",
                "W",
                "measurement",
            ),
            sensor_cfg(
                "heat_power_production",
                "Heat_Power_Production",
                "power",
                "W",
                "measurement",
            ),
            sensor_cfg(
                "heat_energy_production",
                "Heat_Energy_Production",
                "energy",
                "kWh",
                "total_increasing",
            ),
        ]);
        assert_eq!(
            bound(&p, "heat_power_consumption"),
            fills("main", "power_measurement", "power")
        );
        assert_eq!(
            bound(&p, "heat_power_production"),
            fills("heat", "heat_meter", "power")
        );
        assert_eq!(
            bound(&p, "heat_energy_production"),
            fills("heat", "heat_meter", "energy")
        );
    }

    /// Two totals of one meter, one with a word of the whole, are one meter
    /// (the whole's) and a reading; two named apart are two meters.
    #[test]
    fn a_second_total_of_one_meter_is_a_reading() {
        let p = of(vec![
            sensor_cfg("water", "Water", "water", "m³", "total_increasing"),
            sensor_cfg("water_total", "Water total", "water", "m³", "total_increasing"),
            sensor_cfg("heat", "Heat energy", "energy", "MJ", "total_increasing"),
            sensor_cfg(
                "heat_total",
                "Heat energy total",
                "energy",
                "MJ",
                "total_increasing",
            ),
        ]);
        assert_eq!(bound(&p, "water_total"), fills("water", "water_meter", "volume"));
        assert_eq!(bound(&p, "heat_total"), fills("heat", "heat_meter", "energy"));
        for obj in ["water", "heat"] {
            let (_, cap, value) = bound(&p, obj);
            assert_eq!(cap, "reading", "{obj}");
            assert!(value.ends_with("_total"), "{obj}");
        }
        assert_eq!(reached(&p, "water", "1")[0].3, 1000.0);
        assert_eq!(reached(&p, "heat", "3.6")[0].3, 1000.0);
        for cap in ["water_meter", "heat_meter"] {
            let n = p
                .parts
                .iter()
                .filter(|x| x.capabilities.iter().any(|c| c.capability == cap))
                .count();
            assert_eq!(n, 1, "{cap}");
        }
    }

    /// A flow named for water on a gas meter is none of its; a flow that
    /// names nothing is the one meter's.
    #[test]
    fn a_flow_named_for_another_medium_stays_a_reading() {
        let gas = sensor_cfg("gas", "Gas meter", "gas", "m³", "total_increasing");
        let p = of(vec![
            gas.clone(),
            sensor_cfg(
                "water_flow",
                "Water flow",
                "volume_flow_rate",
                "L/min",
                "measurement",
            ),
        ]);
        assert_eq!(bound(&p, "water_flow").1, "reading");
        let p = of(vec![
            gas,
            sensor_cfg("flow", "Flow", "volume_flow_rate", "L/min", "measurement"),
        ]);
        assert_eq!(bound(&p, "flow"), fills("gas", "gas_meter", "flow"));
    }

    /// A meter keeps its part when the device announces another meter of
    /// its kind before it later.
    #[test]
    fn a_meter_keeps_its_part_when_another_comes_before_it() {
        let main = sensor_cfg("water_main", "Main water", "water", "m³", "total_increasing");
        let old = of(vec![main.clone()]);
        assert_eq!(bound(&old, "water_main").0, "water");
        let cfgs = [
            sensor_cfg("water_garden", "Garden water", "water", "m³", "total_increasing"),
            main,
        ];
        let refs: Vec<(&str, Value)> = cfgs.iter().map(|(t, v)| (t.as_str(), v.clone())).collect();
        let p = replan(&seen_with(&refs)["meter1"], &old);
        assert_eq!(bound(&p, "water_main").0, "water");
        assert_eq!(bound(&p, "water_garden").0, "water_2");
    }

    /// A device with a control and a meter of water is what it controls.
    #[test]
    fn a_switch_with_a_water_meter_is_a_switch() {
        let p = of(vec![
            sensor_cfg("water", "Water", "water", "m³", "total_increasing"),
            (
                "homeassistant/switch/meter1/valve/config".to_owned(),
                json!({"name": "Valve", "stat_t": "meter/valve", "cmd_t": "meter/valve/set",
                    "uniq_id": "m1_valve", "dev": {"ids": ["meter1"], "name": "Mains"}}),
            ),
        ]);
        assert_eq!(bound(&p, "water").0, "water");
        assert_eq!(p.kind.as_deref(), Some("switch"));
    }

    /// A second volume of a heat meter that has one opens no heat meter of
    /// its own: it is a reading.
    #[test]
    fn a_volume_alone_opens_no_heat_meter() {
        let p = of(vec![
            energy_cfg("heat", "Heat energy", "total_increasing"),
            sensor_cfg("vol_1", "Volume 1", "water", "m³", "total_increasing"),
            sensor_cfg("vol_2", "Volume 2", "water", "m³", "total_increasing"),
        ]);
        assert_eq!(bound(&p, "vol_1"), fills("heat", "heat_meter", "volume"));
        assert_eq!(bound(&p, "vol_2").1, "reading");
        assert!(p.parts.iter().all(|x| x.part != "heat_2"));
    }

    /// OpenDTU's full set of configs for one inverter, as its discovery
    /// code publishes them: the AC side's fields, each DC input's (its
    /// setting for individual panels on), the buttons, the limit numbers,
    /// the two binary sensors and the radio's statistics.
    fn opendtu_full(serial: &str, model: &str, inputs: u32) -> Vec<(String, Value)> {
        let dev = json!({"name": "Dach", "ids": serial, "cu": "http://192.0.2.10", "mf": "OpenDTU",
            "mdl": model, "sw": "abc1234", "via_device": "opendtu_1a2b3c"});
        let mut out = Vec::new();
        let mut field = |n: u32, f: &str, class: Option<&str>, unit: &str, state: Option<&str>| {
            let name = if n == 0 {
                f.to_owned()
            } else {
                format!("CH{n} {f}")
            };
            let mut v = json!({"name": name, "stat_t": format!("solar/{serial}/{n}/{}", f.to_lowercase()),
                "uniq_id": format!("{serial}_ch{n}_{f}"), "unit_of_meas": unit, "dev": dev});
            if let Some(c) = class {
                v["dev_cla"] = json!(c);
            }
            if let Some(s) = state {
                v["stat_cla"] = json!(s);
            }
            out.push((format!("homeassistant/sensor/dtu_{serial}/ch{n}_{f}/config"), v));
        };
        let m = Some("measurement");
        for (f, class, unit, state) in [
            ("Power", Some("power"), "W", m),
            ("Voltage", Some("voltage"), "V", m),
            ("Current", Some("current"), "A", m),
            ("Frequency", Some("frequency"), "Hz", m),
            ("PowerFactor", Some("power_factor"), "", m),
            ("ReactivePower", Some("reactive_power"), "var", m),
            ("Temperature", Some("temperature"), "°C", m),
            ("MaxTemperature", Some("temperature"), "°C", m),
            ("MaxDailyPower", Some("power"), "W", m),
            ("YieldTotal", Some("energy"), "kWh", Some("total_increasing")),
            ("YieldDay", Some("energy"), "Wh", Some("total_increasing")),
            ("PowerDC", Some("power"), "W", m),
            ("Efficiency", None, "%", None),
        ] {
            field(0, f, class, unit, state);
        }
        for n in 1..=inputs {
            for (f, class, unit, state) in [
                ("Power", Some("power"), "W", m),
                ("Voltage", Some("voltage"), "V", m),
                ("Current", Some("current"), "A", m),
                ("YieldDay", Some("energy"), "Wh", Some("total_increasing")),
                ("YieldTotal", Some("energy"), "kWh", Some("total_increasing")),
                ("Irradiation", None, "%", None),
            ] {
                field(n, f, class, unit, state);
            }
        }
        for (id, name, topic, payload) in [
            ("turn_inverter_off", "Turn Inverter Off", "cmd/power", "0"),
            ("turn_inverter_on", "Turn Inverter On", "cmd/power", "1"),
            ("restart_inverter", "Restart Inverter", "cmd/restart", "1"),
            (
                "reset_radio_statistics",
                "Reset Radio Statistics",
                "cmd/reset_rf_stats",
                "1",
            ),
        ] {
            out.push((
                format!("homeassistant/button/dtu_{serial}/{id}/config"),
                json!({"name": name, "uniq_id": format!("{serial}_{id}"), "cmd_t": format!("solar/{serial}/{topic}"),
                    "payload_press": payload, "ent_cat": "config", "dev": dev}),
            ));
        }
        for (id, name, cmd, state, unit, max, step) in [
            (
                "limit_nonpersistent_relative",
                "Limit NonPersistent Relative",
                "limit_nonpersistent_relative",
                "limit_relative",
                "%",
                100.0,
                0.1,
            ),
            (
                "limit_persistent_relative",
                "Limit Persistent Relative",
                "limit_persistent_relative",
                "limit_relative",
                "%",
                100.0,
                0.1,
            ),
            (
                "limit_nonpersistent_absolute",
                "Limit NonPersistent Absolute",
                "limit_nonpersistent_absolute",
                "limit_absolute",
                "W",
                2250.0,
                1.0,
            ),
            (
                "limit_persistent_absolute",
                "Limit Persistent Absolute",
                "limit_persistent_absolute",
                "limit_absolute",
                "W",
                2250.0,
                1.0,
            ),
        ] {
            out.push((
                format!("homeassistant/number/dtu_{serial}/{id}/config"),
                json!({"name": name, "uniq_id": format!("{serial}_{id}"), "cmd_t": format!("solar/{serial}/cmd/{cmd}"),
                    "stat_t": format!("solar/{serial}/status/{state}"), "unit_of_meas": unit, "min": 0,
                    "max": max, "step": step, "ent_cat": "config", "dev": dev}),
            ));
        }
        for (id, name, topic, class) in [
            ("reachable", "Reachable", "status/reachable", Some("connectivity")),
            ("producing", "Producing", "status/producing", None),
        ] {
            let mut v = json!({"name": name, "uniq_id": format!("{serial}_{id}"),
                "stat_t": format!("solar/{serial}/{topic}"), "pl_on": "1", "pl_off": "0", "dev": dev});
            if let Some(c) = class {
                v["dev_cla"] = json!(c);
                v["ent_cat"] = json!("diagnostic");
            }
            out.push((format!("homeassistant/binary_sensor/dtu_{serial}/{id}/config"), v));
        }
        for (id, name) in [
            ("tx_requests", "TX Requests"),
            ("rx_success", "RX Success"),
            ("rx_fail_receive_nothing", "RX Fail Receive Nothing"),
            ("rx_fail_receive_partial", "RX Fail Receive Partial"),
            ("rx_fail_receive_corrupt", "RX Fail Receive Corrupt"),
            ("tx_re-request_fragment", "TX Re-Request Fragment"),
        ] {
            out.push((
                format!("homeassistant/sensor/dtu_{serial}/{id}/config"),
                json!({"name": name, "uniq_id": format!("{serial}_{id}"), "stat_t": format!("solar/{serial}/radio/{id}"),
                    "ent_cat": "diagnostic", "dev": dev}),
            ));
        }
        out.push((
            format!("homeassistant/sensor/dtu_{serial}/rssi/config"),
            json!({"name": "RSSI", "uniq_id": format!("{serial}_rssi"), "stat_t": format!("solar/{serial}/radio/rssi"),
                "unit_of_meas": "dBm", "dev_cla": "signal_strength", "ent_cat": "diagnostic", "dev": dev}),
        ));
        out
    }

    #[test]
    fn every_input_of_a_four_and_a_six_input_inverter_is_kept_with_its_controls() {
        for (serial, model, inputs) in [
            ("116491000001", "HMS-2000-4T", 4),
            ("138290000001", "HMT-2250-6T", 6),
        ] {
            let cfgs = opendtu_full(serial, model, inputs);
            let refs: Vec<(&str, Value)> = cfgs.iter().map(|(t, v)| (t.as_str(), v.clone())).collect();
            let devices = seen_with(&refs);
            let p = plan(&devices[&format!("dtu_{serial}/{serial}")]);
            assert_eq!(p.kind.as_deref(), Some("solar_inverter"), "{model}");
            for n in 1..=inputs {
                let pv = p
                    .parts
                    .iter()
                    .find(|x| x.part == format!("pv{n}"))
                    .unwrap_or_else(|| panic!("{model} pv{n}: {:?}", p.left_out));
                // A panel string: readings of its power, voltage and current.
                let reading = pv
                    .capabilities
                    .iter()
                    .find(|c| c.capability == "reading")
                    .unwrap();
                let mut values = reading.values.clone();
                values.sort_unstable();
                assert_eq!(values, ["current", "power", "voltage"], "{model} pv{n}");
                assert_eq!(pv.capabilities.len(), 1, "{model} pv{n}");
                assert!(
                    p.binds
                        .iter()
                        .any(|b| b.topic == format!("solar/{serial}/{n}/power")
                            && b.part == format!("pv{n}")
                            && (b.capability.as_str(), b.value.as_str()) == ("reading", "power")),
                    "{model} pv{n}'s power"
                );
            }
            // Each input's day's yield, its total and its irradiation are not
            // mapped.
            for n in 1..=inputs {
                for f in ["yieldday", "yieldtotal", "irradiation"] {
                    let topic = format!("solar/{serial}/{n}/{f}");
                    assert!(p.binds.iter().all(|b| b.topic != topic), "{topic}");
                }
            }
            // The controls are kept.
            let count = |cap: &str| {
                p.parts
                    .iter()
                    .filter(|x| x.capabilities.iter().any(|c| c.capability == cap))
                    .count()
            };
            assert_eq!(count("push_button"), 4, "{model}: {:?}", p.left_out);
            assert_eq!(count("number"), 4, "{model}: {:?}", p.left_out);
            assert!(
                p.binds
                    .iter()
                    .any(|b| b.topic == format!("solar/{serial}/status/producing")),
                "{model}"
            );
            // The main part's temperature is the inverter's own, its day's
            // highest a reading.
            let t = p
                .binds
                .iter()
                .find(|b| b.topic == format!("solar/{serial}/0/temperature"))
                .unwrap();
            assert_eq!(
                (t.part.as_str(), t.capability.as_str()),
                ("main", "temperature_measurement")
            );
            let max = p
                .binds
                .iter()
                .find(|b| b.topic == format!("solar/{serial}/0/maxtemperature"))
                .unwrap();
            assert_eq!(
                (max.capability.as_str(), max.value.as_str()),
                ("reading", "temperature")
            );
        }
    }

    /// OpenDTU before 24 announced its inverters with no `via_device`, their
    /// names after the inverter's: still an inverter, by its configs' shape.
    #[test]
    fn an_older_opendtu_s_inverter_is_an_inverter() {
        let dev = json!({"name": "Balkon", "ids": "116180000002", "mf": "OpenDTU", "mdl": "HM-600", "sw": "v23.10.4"});
        let cfg = |f: &str, class: &str, unit: &str, state: &str| {
            (
                format!("homeassistant/sensor/dtu_116180000002/ch0_{f}/config"),
                json!({"name": format!("Balkon {f}"), "stat_t": format!("solar/116180000002/0/{}", f.to_lowercase()),
                    "uniq_id": format!("116180000002_ch0_{f}"), "unit_of_meas": unit, "dev_cla": class,
                    "stat_cla": state, "dev": dev}),
            )
        };
        let cfgs = [
            cfg("Power", "power", "W", "measurement"),
            cfg("YieldTotal", "energy", "kWh", "total_increasing"),
        ];
        let refs: Vec<(&str, Value)> = cfgs.iter().map(|(t, v)| (t.as_str(), v.clone())).collect();
        let devices = seen_with(&refs);
        let p = plan(&devices["dtu_116180000002/116180000002"]);
        assert_eq!(p.kind.as_deref(), Some("solar_inverter"));
        let r = seen(&p, "solar/116180000002/0/yieldtotal", b"3.5").readings;
        assert_eq!(
            (r[0].0.as_str(), r[0].1.as_str(), r[0].2.as_str(), r[0].3.clone()),
            ("main", "energy_meter", "exported", Data::Number(3500.0))
        );
        let r = seen(&p, "solar/116180000002/0/power", b"300").readings;
        assert_eq!(r[0].3, Data::Number(-300.0));
    }

    /// OpenDTU-OnBattery's own devices (a battery, a solar charger, the
    /// power limiter) sit behind the inverters, whose AC yield counts their
    /// energy once: none is an inverter, and their totals and powers are
    /// readings.
    #[test]
    fn opendtu_onbattery_s_devices_are_no_inverters() {
        let device = |ids: &str, mdl: &str| {
            json!({"name": mdl, "ids": ids, "mf": "OpenDTU", "mdl": mdl, "sw": "abc1234",
                "via_device": "opendtu_1a2b3c"})
        };
        // A sensor under its device's node, as OnBattery announces them:
        // `dtu_battery_<prefix>` and `dtu_victron_<serial>`, which hold no
        // inverter's `ch<N>_<field>`.
        let sensor = |node: &str, dev: &Value, id: &str, name: &str, class: &str, unit: &str, state: &str| {
            (
                format!("homeassistant/sensor/{node}/{id}/config"),
                json!({"name": name, "stat_t": format!("solar/{node}/{id}"), "uniq_id": format!("{node}_{id}"),
                    "unit_of_meas": unit, "dev_cla": class, "stat_cla": state, "dev": dev}),
            )
        };
        let (bn, cn) = ("dtu_battery_opendtu_1a2b3c", "dtu_victron_HQ2201ABCDE");
        let battery = device(bn, "Pytes");
        let charger = device(cn, "SmartSolar MPPT 100/30");
        let limiter = device("dpl", "Dynamic Power Limiter");
        let m = "measurement";
        let t = "total_increasing";
        let cfgs = [
            sensor(
                bn,
                &battery,
                "stateOfCharge",
                "State of Charge",
                "battery",
                "%",
                m,
            ),
            sensor(
                bn,
                &battery,
                "chargedEnergy",
                "Charged Energy",
                "energy",
                "kWh",
                t,
            ),
            sensor(
                bn,
                &battery,
                "dischargedEnergy",
                "Discharged Energy",
                "energy",
                "kWh",
                t,
            ),
            sensor(bn, &battery, "power", "Power", "power", "W", m),
            sensor(bn, &battery, "voltage", "Voltage", "voltage", "V", m),
            sensor(bn, &battery, "current", "Current", "current", "A", m),
            sensor(bn, &battery, "temperature", "Temperature", "temperature", "°C", m),
            sensor(cn, &charger, "H19", "Panel yield total", "energy", "kWh", t),
            sensor(cn, &charger, "PPV", "Panel power", "power", "W", m),
            sensor(
                cn,
                &charger,
                "MpptTemperature",
                "MPPT temperature",
                "temperature",
                "°C",
                m,
            ),
            (
                "homeassistant/select/dpl/mode/config".to_owned(),
                json!({"name": "Mode", "cmd_t": "solar/dpl/cmd/mode", "stat_t": "solar/dpl/status/mode",
                    "options": ["0", "1", "2"], "uniq_id": "dpl_mode", "dev": limiter}),
            ),
            (
                "homeassistant/number/dpl/upper/config".to_owned(),
                json!({"name": "Upper power limit", "cmd_t": "solar/dpl/cmd/upper", "stat_t": "solar/dpl/status/upper",
                    "min": 0, "max": 2000, "step": 1, "uniq_id": "dpl_upper", "dev": limiter}),
            ),
        ];
        let refs: Vec<(&str, Value)> = cfgs.iter().map(|(t, v)| (t.as_str(), v.clone())).collect();
        let devices = seen_with(&refs);
        for key in [bn, cn, "dpl"] {
            let p = plan(&devices[key]);
            // No kind at all, whatever its sensors are.
            assert_eq!(p.kind, None, "{key}");
            // Neither a meter nor a power: what it moves is counted at the
            // inverters.
            assert!(
                p.binds.iter().all(|b| b.capability != "energy_meter"
                    && b.capability != "energy_storage"
                    && (b.capability.as_str(), b.value.as_str()) != ("power_measurement", "power")),
                "{key}: {:?}",
                p.binds
            );
        }
        // The battery's level is shown.
        let p = plan(&devices[bn]);
        assert_eq!(
            seen(&p, &format!("solar/{bn}/stateOfCharge"), b"64").readings[0].1,
            "battery"
        );
    }

    /// Energy of the state class `total`, which can go down, counts both
    /// ways in one register: its part's `energy_meter` `net`, with no
    /// `imported` or `exported` of it; it pairs with no total. A day's
    /// count, a total with a last reset and heat stay readings.
    #[test]
    fn a_total_that_can_go_down_is_a_net_register() {
        let mut legacy = energy_cfg("legacy", "Legacy energy", "total");
        legacy.1["lrst_val_tpl"] = json!("{{ value_json.last_reset }}");
        let p = of(vec![
            energy_cfg("net", "Energy", "total"),
            sensor_cfg("power", "Power", "power", "W", "measurement"),
            energy_cfg("returned", "Energy returned", "total_increasing"),
            energy_cfg("today", "Energy today", "total"),
            legacy,
            energy_cfg("heat", "Heat energy", "total"),
        ]);
        assert_eq!(bound(&p, "net"), fills("main", "energy_meter", "net"));
        assert_eq!(bound(&p, "power"), fills("main", "power_measurement", "power"));
        let main = p.parts.iter().find(|x| x.part == "main").unwrap();
        let meter = main
            .capabilities
            .iter()
            .find(|c| c.capability == "energy_meter")
            .unwrap();
        assert_eq!(meter.values, ["net"]);
        assert!(
            p.binds
                .iter()
                .all(|b| b.part != "main" || !matches!(b.value.as_str(), "imported" | "exported"))
        );
        assert_eq!(
            reached(&p, "net", "-2.5"),
            to("main", "energy_meter", "net", -2500.0)
        );
        // Energy out beside it pairs with none.
        let (part, cap, value) = bound(&p, "returned");
        assert_ne!(part, "main");
        assert_eq!((cap.as_str(), value.as_str()), ("energy_meter", "exported"));
        for obj in ["today", "legacy", "heat"] {
            assert_eq!(bound(&p, obj).1, "reading", "{obj}");
        }
        // A net meter stays one on a new plan.
        let again = replan(
            &seen_with(&[(
                "homeassistant/sensor/meter1/net/config",
                json!({"name": "Energy", "stat_t": "meter/net", "dev_cla": "energy", "unit_of_meas": "kWh",
                "stat_cla": "total", "uniq_id": "m1_net", "dev": {"ids": ["meter1"], "name": "Mains"}}),
            )])["meter1"],
            &p,
        );
        assert_eq!(bound(&again, "net"), fills("main", "energy_meter", "net"));
    }

    /// An OpenDTU inverter's DC inputs are its panel strings: each a part
    /// of its own with readings of its power (above zero while it
    /// produces), voltage and current, never a power measured nor an
    /// energy meter; the panels' energy is the inverter's own.
    #[test]
    fn opendtu_s_dc_inputs_are_readings() {
        let cfgs = [
            dtu_cfg("ch0_Power", Some("power"), "W", Some("measurement")),
            dtu_cfg("ch0_YieldTotal", Some("energy"), "kWh", Some("total_increasing")),
            dtu_cfg("ch1_Power", Some("power"), "W", Some("measurement")),
            dtu_cfg("ch1_Voltage", Some("voltage"), "V", Some("measurement")),
            dtu_cfg("ch1_Current", Some("current"), "A", Some("measurement")),
            dtu_cfg("ch2_Power", Some("power"), "W", Some("measurement")),
        ];
        let refs: Vec<(&str, Value)> = cfgs.iter().map(|(t, v)| (t.as_str(), v.clone())).collect();
        let p = plan(&seen_with(&refs)["dtu_116180000001/116180000001"]);
        let read = |topic: &str, payload: &str| -> Vec<(String, String, String, Data)> {
            seen(&p, &format!("solar/116180000001/{topic}"), payload.as_bytes()).readings
        };
        assert_eq!(
            read("1/power", "120"),
            [(
                "pv1".into(),
                "reading".into(),
                "power".into(),
                Data::Number(120.0)
            )]
        );
        assert_eq!(
            read("1/voltage", "33.2"),
            [(
                "pv1".into(),
                "reading".into(),
                "voltage".into(),
                Data::Number(33.2)
            )]
        );
        assert_eq!(read("1/current", "3.6")[0].1, "reading");
        assert_eq!(read("2/power", "115")[0].0, "pv2");
        for n in [1, 2] {
            let x = p.parts.iter().find(|x| x.part == format!("pv{n}")).unwrap();
            let caps: Vec<&str> = x.capabilities.iter().map(|c| c.capability.as_str()).collect();
            assert_eq!(caps, ["reading"], "pv{n}");
            assert_eq!(x.label.as_deref(), Some(format!("CH{n}").as_str()));
        }
        let pv1 = p.parts.iter().find(|x| x.part == "pv1").unwrap();
        let mut values = pv1.capabilities[0].values.clone();
        values.sort_unstable();
        assert_eq!(values, ["current", "power", "voltage"]);
    }

    /// A net register the name gives as energy out ("Energy export",
    /// "Solar yield") counts out as it rises: it is sent turned.
    #[test]
    fn a_net_register_of_energy_out_is_turned() {
        for name in ["Energy export", "Solar yield"] {
            let p = of(vec![energy_cfg("total", name, "total")]);
            assert_eq!(
                reached(&p, "total", "1.5"),
                to("main", "energy_meter", "net", -1500.0),
                "{name}"
            );
        }
    }

    /// A battery's total that can go down is a reading, with the battery's
    /// level beside it or not.
    #[test]
    fn a_battery_s_total_that_can_go_down_is_a_reading() {
        for with_level in [true, false] {
            let mut cfgs = vec![energy_cfg("out", "Battery Energy Out", "total")];
            if with_level {
                cfgs.push(sensor_cfg("soc", "Battery SOC", "battery", "%", "measurement"));
            }
            let p = of(cfgs);
            assert_eq!(bound(&p, "out").1, "reading", "level {with_level}");
            assert!(p.binds.iter().all(|b| b.capability != "energy_meter"));
        }
    }

    /// A power out that pairs with none never goes to `main` while it holds
    /// a meter of energy drawn or a net register: a part of its own.
    #[test]
    fn a_lone_power_out_never_joins_energy_drawn() {
        for (class, name) in [("total_increasing", "Energy import"), ("total", "Energy")] {
            let p = of(vec![
                energy_cfg("energy", name, class),
                sensor_cfg("solar_power", "Solar power", "power", "W", "measurement"),
            ]);
            assert_eq!(bound(&p, "energy").0, "main", "{name}");
            assert_ne!(bound(&p, "solar_power").0, "main", "{name}");
        }
    }

    /// A net register beside a pair of meters drawn and returned of its own
    /// words is the same energy: a reading.
    #[test]
    fn a_net_register_beside_its_pair_is_a_reading() {
        let p = of(vec![
            energy_cfg("import", "Energy import", "total_increasing"),
            energy_cfg("export", "Energy exported", "total_increasing"),
            energy_cfg("net", "Net energy", "total"),
        ]);
        assert_eq!(bound(&p, "net").1, "reading");
        assert_eq!(bound(&p, "export"), fills("main", "energy_meter", "exported"));
    }

    /// Among parts that give energy out alone, a power out that pairs with
    /// none goes to the one whose total shares its words.
    #[test]
    fn a_lone_power_out_goes_to_the_total_of_its_words() {
        let p = of(vec![
            energy_cfg("a_grid_buy", "Total Grid Buy", "total_increasing"),
            energy_cfg("b_grid_sell", "Total Grid Sell", "total_increasing"),
            energy_cfg("c_pv_generation", "Total PV Generation", "total_increasing"),
            sensor_cfg("d_pv1_power", "PV1 Power", "power", "W", "measurement"),
            sensor_cfg("e_pv2_power", "PV2 Power", "power", "W", "measurement"),
        ]);
        let pv = bound(&p, "c_pv_generation").0;
        assert_eq!(bound(&p, "d_pv1_power").0, pv);
        // A power out that shares no word with a free part of energy out
        // alone is a part of its own, never the grid's energy out.
        let pv2 = bound(&p, "e_pv2_power").0;
        for obj in ["a_grid_buy", "b_grid_sell", "c_pv_generation"] {
            assert_ne!(pv2, bound(&p, obj).0, "{obj}");
        }
        assert!(
            p.binds
                .iter()
                .filter(|b| b.part == pv2)
                .all(|b| b.capability == "power_measurement")
        );
    }
}
