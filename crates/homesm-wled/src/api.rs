//! WLED's JSON API, as HomeSM sees it: what `/json/info`, `/json/state`,
//! `/json/eff` and `/presets.json` say, turned into a device with its
//! capabilities and readings, and commands turned into the JSON that
//! `POST /json/state` and the WebSocket accept.

use homesm_base::{Color, Data};
use homesm_protocol::{
    Availability, CommandParams, Device, Identifier, Limits, Part, PartCapability, RpcError, Versions, code,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// The coolest and warmest white WLED accepts in kelvin, within the
/// catalogue's range.
pub const KELVIN_MIN: f64 = 1900.0;
pub const KELVIN_MAX: f64 = 10_000.0;
/// Effects and presets kept per light, at most.
pub const MAX_EFFECTS: usize = 400;
pub const MAX_PRESETS: usize = 250;

/// What `/json/info` says about a light.
#[derive(Debug, Clone, PartialEq)]
pub struct Info {
    /// Twelve hexadecimal digits, lower case, as WLED gives it.
    pub mac: String,
    pub name: String,
    pub ver: String,
    pub arch: String,
    pub brand: String,
    pub ip: Option<String>,
    pub led_count: u64,
    /// Colour (RGB), and adjustable white (CCT), on any segment.
    pub rgb: bool,
    pub cct: bool,
    pub rssi: Option<f64>,
    pub signal: Option<f64>,
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        _ => false,
    }
}

impl Info {
    pub fn parse(v: &Value) -> Option<Info> {
        let mac: String = v["mac"]
            .as_str()?
            .chars()
            .filter(|c| c.is_ascii_hexdigit())
            .collect::<String>()
            .to_ascii_lowercase();
        if mac.len() != 12 {
            return None;
        }
        let leds = &v["leds"];
        // `lc` is the light capabilities of all segments: 1 colour, 2 white,
        // 4 adjustable white. Older versions only have `rgbw` and `cct`.
        let (rgb, cct) = match leds["lc"].as_u64() {
            Some(lc) => (lc & 1 != 0, lc & 4 != 0),
            None => (true, truthy(&leds["cct"])),
        };
        let text = |k: &str| v[k].as_str().unwrap_or_default().to_owned();
        Some(Info {
            mac,
            name: v["name"].as_str().unwrap_or("WLED").chars().take(60).collect(),
            ver: text("ver"),
            arch: text("arch"),
            brand: v["brand"].as_str().unwrap_or("WLED").to_owned(),
            ip: v["ip"].as_str().map(str::to_owned),
            led_count: leds["count"].as_u64().unwrap_or(0),
            rgb,
            cct,
            rssi: v["wifi"]["rssi"].as_f64(),
            signal: v["wifi"]["signal"].as_f64(),
        })
    }
}

/// `a8:42:e3:c3:a1:b2` from `a842e3c3a1b2`.
pub fn mac_colons(mac: &str) -> String {
    mac.as_bytes()
        .chunks(2)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect::<Vec<_>>()
        .join(":")
}

/// The device id of a light: stable, from its MAC address.
pub fn device_id(mac: &str) -> String {
    format!("wled_{mac}")
}

/// A preset stored in the light.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preset {
    pub id: i64,
    pub name: String,
}

/// What a light can do, kept so that it is described the same while it
/// cannot be reached.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    /// The light's own name, as set in WLED.
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub ver: String,
    #[serde(default)]
    pub arch: String,
    #[serde(default)]
    pub rgb: bool,
    #[serde(default)]
    pub cct: bool,
    /// Effect names by WLED's effect number; reserved slots are empty.
    #[serde(default)]
    pub effects: Vec<String>,
    #[serde(default)]
    pub presets: Vec<Preset>,
}

impl Profile {
    pub fn from_info(info: &Info) -> Profile {
        Profile {
            name: info.name.clone(),
            ver: info.ver.clone(),
            arch: info.arch.clone(),
            rgb: info.rgb,
            cct: info.cct,
            effects: Vec::new(),
            presets: Vec::new(),
        }
    }

    /// Takes what a newer `/json/info` says, keeping effects and presets.
    pub fn update(&mut self, info: &Info) {
        self.name = info.name.clone();
        self.ver = info.ver.clone();
        self.arch = info.arch.clone();
        self.rgb = info.rgb;
        self.cct = info.cct;
    }

    /// The effect names a person can pick, without reserved slots.
    pub fn effect_options(&self) -> Vec<String> {
        let mut seen = std::collections::HashSet::new();
        self.effects
            .iter()
            .filter(|e| !e.is_empty())
            .filter(|e| seen.insert(e.as_str()))
            .cloned()
            .collect()
    }

    pub fn effect_index(&self, name: &str) -> Option<usize> {
        self.effects.iter().position(|e| e == name)
    }

    pub fn preset_id(&self, name: &str) -> Option<i64> {
        self.presets.iter().find(|p| p.name == name).map(|p| p.id)
    }
}

/// The effect list of `/json/eff`: a name per effect number. WLED fills
/// unused numbers with `RSVD` or `-`; those are kept as empty names so that
/// the numbers stay right.
pub fn parse_effects(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .take(MAX_EFFECTS)
                .map(|e| match e.as_str().map(str::trim) {
                    Some("RSVD") | Some("-") | None => String::new(),
                    Some(s) => s.chars().take(60).collect(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The presets of `/presets.json`, by number, with their names. A preset
/// without a name is called "Preset n"; two with the same name are told
/// apart by their number.
pub fn parse_presets(v: &Value) -> Vec<Preset> {
    let Some(obj) = v.as_object() else {
        return Vec::new();
    };
    let mut out: Vec<Preset> = obj
        .iter()
        .filter_map(|(k, p)| {
            let id: i64 = k.parse().ok()?;
            if id <= 0 || !p.is_object() || p.as_object().is_some_and(Map::is_empty) {
                return None;
            }
            let name = p["n"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.chars().take(50).collect())
                .unwrap_or_else(|| format!("Preset {id}"));
            Some(Preset { id, name })
        })
        .collect();
    out.sort_by_key(|p| p.id);
    out.truncate(MAX_PRESETS);
    let names: Vec<String> = out.iter().map(|p| p.name.clone()).collect();
    for p in out.iter_mut() {
        if names.iter().filter(|n| **n == p.name).count() > 1 {
            p.name = format!("{} ({})", p.name, p.id);
        }
    }
    out
}

/// The device as the protocol describes it.
pub fn describe(id: &str, mac: &str, p: &Profile, availability: Availability) -> Device {
    let mut caps = vec![
        PartCapability::new("onoff"),
        PartCapability::new("level").with_features(&["transition"]),
    ];
    if p.rgb {
        caps.push(PartCapability::new("color"));
    }
    if p.cct {
        caps.push(
            PartCapability::new("color_temperature")
                .with_limit("kelvin", Limits::range(KELVIN_MIN, KELVIN_MAX)),
        );
    }
    let effects = p.effect_options();
    if !effects.is_empty() {
        caps.push(
            PartCapability::new("light_effect")
                .with_values(&["speed"])
                .with_limit("effect", Limits::new().options(effects)),
        );
    }
    if !p.presets.is_empty() {
        caps.push(
            PartCapability::new("stored_scenes")
                .with_values(&["current"])
                .with_limit(
                    "current",
                    Limits::new().options(p.presets.iter().map(|x| x.name.clone()).collect::<Vec<_>>()),
                ),
        );
    }
    caps.push(PartCapability::new("signal").with_values(&["strength", "quality"]));
    let arch = if p.arch.is_empty() {
        String::new()
    } else {
        format!(" on {}", p.arch.to_uppercase())
    };
    Device::new(
        id,
        vec![Identifier::new("mac", mac_colons(mac))],
        availability,
        vec![Part::new("main", caps).label((!p.name.is_empty()).then(|| p.name.clone()))],
    )
    .maker("WLED")
    .model(format!("WLED{arch}"))
    .model_id((!p.arch.is_empty()).then(|| p.arch.clone()))
    .versions(
        Versions::new()
            .hardware((!p.arch.is_empty()).then(|| p.arch.clone()))
            .software((!p.ver.is_empty()).then(|| p.ver.clone())),
    )
    .kind("light")
}

/// WLED brightness 1-255 from a level of 0-100 % (0 % is the lowest the
/// light shows; off is `on`).
pub fn level_to_bri(level: f64) -> u8 {
    (1.0 + (level.clamp(0.0, 100.0) / 100.0 * 254.0)).round() as u8
}

pub fn bri_to_level(bri: f64) -> f64 {
    ((bri.clamp(1.0, 255.0) - 1.0) / 254.0 * 100.0).round()
}

pub fn speed_to_sx(speed: f64) -> u8 {
    (speed.clamp(0.0, 100.0) / 100.0 * 255.0).round() as u8
}

pub fn sx_to_speed(sx: f64) -> f64 {
    (sx.clamp(0.0, 255.0) / 255.0 * 100.0).round()
}

/// A segment's white, 0-255 from warm to cool, in kelvin. Values above 255
/// are kelvin already.
pub fn cct_to_kelvin(cct: f64) -> f64 {
    if cct > 255.0 {
        cct.clamp(KELVIN_MIN, KELVIN_MAX)
    } else {
        (KELVIN_MIN + cct.max(0.0).round() * 32.0).min(KELVIN_MAX)
    }
}

/// The segment HomeSM shows: the main segment, or the first.
fn main_segment(state: &Value) -> Option<&Value> {
    let segs = state["seg"].as_array()?;
    let main = state["mainseg"].as_u64().unwrap_or(0);
    segs.iter()
        .find(|s| s["id"].as_u64() == Some(main))
        .or_else(|| segs.first())
}

pub fn main_segment_id(state: Option<&Value>) -> u64 {
    state.and_then(|s| s["mainseg"].as_u64()).unwrap_or(0)
}

/// The readings in a state, in the catalogue's units.
pub fn readings(state: &Value, p: &Profile) -> Vec<(&'static str, &'static str, Data)> {
    let mut out = Vec::new();
    if let Some(on) = state["on"].as_bool() {
        out.push(("onoff", "on", Data::Bool(on)));
    }
    if let Some(bri) = state["bri"].as_f64() {
        out.push(("level", "level", Data::Number(bri_to_level(bri))));
    }
    if let Some(seg) = main_segment(state) {
        if p.rgb
            && let Some(c) = seg["col"]
                .as_array()
                .and_then(|c| c.first())
                .and_then(Value::as_array)
            && c.len() >= 3
        {
            let ch = |i: usize| c[i].as_u64().unwrap_or(0).min(255) as u8;
            out.push(("color", "color", Data::Color(Color::rgb(ch(0), ch(1), ch(2)))));
        }
        if p.cct
            && let Some(cct) = seg["cct"].as_f64()
        {
            out.push(("color_temperature", "kelvin", Data::Number(cct_to_kelvin(cct))));
        }
        if !p.effects.is_empty() {
            if let Some(name) = seg["fx"]
                .as_u64()
                .and_then(|fx| p.effects.get(fx as usize))
                .filter(|n| !n.is_empty())
            {
                out.push(("light_effect", "effect", Data::Text(name.clone())));
            }
            if let Some(sx) = seg["sx"].as_f64() {
                out.push(("light_effect", "speed", Data::Number(sx_to_speed(sx))));
            }
        }
    }
    if !p.presets.is_empty()
        && let Some(ps) = state["ps"].as_i64()
    {
        let current = p
            .presets
            .iter()
            .find(|x| x.id == ps)
            .map(|x| Data::Text(x.name.clone()))
            .unwrap_or(Data::Null);
        out.push(("stored_scenes", "current", current));
    }
    out
}

/// The signal readings in an info.
pub fn signal(info: &Info) -> Vec<(&'static str, &'static str, Data)> {
    let mut out = Vec::new();
    if let Some(r) = info.rssi {
        out.push(("signal", "strength", Data::Number(r.round())));
    }
    if let Some(q) = info.signal {
        out.push(("signal", "quality", Data::Number(q.clamp(0.0, 100.0).round())));
    }
    out
}

/// The JSON for a checked command. `seg` is the main segment's id.
pub fn command_json(c: &CommandParams, p: &Profile, seg: u64) -> Result<Value, RpcError> {
    let num = |k: &str| c.args.get(k).and_then(Data::as_f64);
    let text = |k: &str| c.args.get(k).and_then(Data::as_str);
    let tt = c
        .args
        .get("transition")
        .and_then(Data::as_str)
        .and_then(homesm_base::time::parse_duration)
        .map(|ms| (ms / 100).clamp(0, 65_535));
    let mut out = match (c.capability.as_str(), c.command.as_str()) {
        ("onoff", "turn_on") => json!({"on": true}),
        ("onoff", "turn_off") => json!({"on": false}),
        ("onoff", "toggle") => json!({"on": "t"}),
        ("level", "set_level") => {
            json!({"on": true, "bri": level_to_bri(num("level").unwrap_or(100.0))})
        }
        ("color", "set_color") => {
            let rgb = c
                .args
                .get("color")
                .and_then(|d| match d {
                    Data::Color(col) => col.to_rgb(),
                    _ => None,
                })
                .ok_or_else(|| RpcError::new(code::INVALID_ARGUMENTS, "color is a colour"))?;
            json!({"seg": [{"id": seg, "col": [[rgb.0, rgb.1, rgb.2]]}]})
        }
        ("color_temperature", "set_color_temperature") => {
            let k = num("kelvin")
                .unwrap_or(4000.0)
                .clamp(KELVIN_MIN, KELVIN_MAX)
                .round();
            json!({"seg": [{"id": seg, "cct": k as u64}]})
        }
        ("light_effect", "set_effect") => {
            let name = text("effect").unwrap_or_default();
            let fx = p.effect_index(name).ok_or_else(|| {
                RpcError::new(
                    code::INVALID_ARGUMENTS,
                    format!("this light has no effect {name:?}"),
                )
            })?;
            let mut s = json!({"id": seg, "fx": fx});
            if let Some(speed) = num("speed") {
                s["sx"] = json!(speed_to_sx(speed));
            }
            json!({"seg": [s]})
        }
        ("light_effect", "stop_effect") => json!({"seg": [{"id": seg, "fx": 0}]}),
        ("stored_scenes", "recall") => {
            let name = text("scene").unwrap_or_default();
            let id = p.preset_id(name).ok_or_else(|| {
                RpcError::new(
                    code::INVALID_ARGUMENTS,
                    format!("this light has no preset {name:?}"),
                )
            })?;
            json!({"ps": id})
        }
        (cap, cmd) => {
            return Err(RpcError::new(
                code::UNSUPPORTED_COMMAND,
                format!("WLED has no {cap}.{cmd}"),
            ));
        }
    };
    if let Some(tt) = tt
        && let Some(o) = out.as_object_mut()
    {
        o.insert("tt".into(), json!(tt));
    }
    Ok(out)
}

/// Plain words for what a light reported, for an outcome's evidence.
pub fn words(readings: &[(&str, &str, Data)]) -> String {
    let mut out = Vec::new();
    for (cap, value, data) in readings {
        let w = match (*cap, *value, data) {
            ("onoff", _, Data::Bool(true)) => "on".to_owned(),
            ("onoff", _, Data::Bool(false)) => "off".to_owned(),
            ("level", _, Data::Number(n)) => format!("level {n} %"),
            ("color", _, Data::Color(c)) => format!("colour {}", c.rgb.clone().unwrap_or_default()),
            ("color_temperature", _, Data::Number(n)) => format!("{n} K"),
            ("light_effect", "effect", Data::Text(t)) => format!("effect {t}"),
            ("stored_scenes", _, Data::Text(t)) => format!("preset {t}"),
            _ => continue,
        };
        out.push(w);
    }
    out.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use homesm_base::catalogue::Catalogue;

    pub const INFO: &str = include_str!("../tests/fixtures/info.json");
    pub const STATE: &str = include_str!("../tests/fixtures/state.json");
    pub const EFF: &str = include_str!("../tests/fixtures/eff.json");
    pub const PRESETS: &str = include_str!("../tests/fixtures/presets.json");

    fn profile() -> (Info, Profile) {
        let info = Info::parse(&serde_json::from_str(INFO).unwrap()).unwrap();
        let mut p = Profile::from_info(&info);
        p.effects = parse_effects(&serde_json::from_str(EFF).unwrap());
        p.presets = parse_presets(&serde_json::from_str(PRESETS).unwrap());
        (info, p)
    }

    #[test]
    fn info_reads() {
        let (info, _) = profile();
        assert_eq!(info.mac, "a842e3c3a1b2");
        assert_eq!(mac_colons(&info.mac), "a8:42:e3:c3:a1:b2");
        assert_eq!(info.name, "Bedroom strip");
        assert!(info.rgb && info.cct);
        assert_eq!(info.rssi, Some(-62.0));
        // An older WLED without `lc`.
        let old = json!({"mac": "AABBCCDDEEFF", "leds": {"count": 30, "rgbw": false, "cct": false}});
        let old = Info::parse(&old).unwrap();
        assert_eq!(old.mac, "aabbccddeeff");
        assert!(old.rgb && !old.cct);
        assert!(Info::parse(&json!({"ver": "0.14"})).is_none());
    }

    #[test]
    fn effects_and_presets_read() {
        let (_, p) = profile();
        assert_eq!(p.effects[0], "Solid");
        assert_eq!(p.effect_index("Rainbow"), Some(9));
        assert!(!p.effect_options().iter().any(|e| e.is_empty() || e == "RSVD"));
        assert_eq!(
            p.presets,
            vec![
                Preset {
                    id: 1,
                    name: "Evening".into()
                },
                Preset {
                    id: 2,
                    name: "Party".into()
                },
                Preset {
                    id: 3,
                    name: "Preset 3".into()
                },
            ]
        );
    }

    #[test]
    fn a_light_is_described_with_the_catalogue() {
        let (info, p) = profile();
        let d = describe(&device_id(&info.mac), &info.mac, &p, Availability::Online);
        assert_eq!(d.device, "wled_a842e3c3a1b2");
        assert_eq!(d.kind.as_deref(), Some("light"));
        assert_eq!(d.parts[0].label.as_deref(), Some("Bedroom strip"));
        let cat = Catalogue::get();
        for pc in &d.parts[0].capabilities {
            let cap = cat.capability(&pc.capability).unwrap();
            for v in &pc.values {
                assert!(cap.value(v).unwrap().optional);
            }
            for (k, l) in &pc.limits {
                let def = cap.value(k).unwrap();
                if let (Some(lo), Some(min)) = (l.min, def.min) {
                    assert!(lo >= min);
                }
                if let (Some(hi), Some(max)) = (l.max, def.max) {
                    assert!(hi <= max);
                }
            }
        }
        let json = serde_json::to_string(&d).unwrap();
        assert!(json.len() < 8_000, "{}", json.len());
    }

    #[test]
    fn state_becomes_readings() {
        let (info, p) = profile();
        let state: Value = serde_json::from_str(STATE).unwrap();
        let r = readings(&state, &p);
        let get = |c: &str, v: &str| r.iter().find(|x| x.0 == c && x.1 == v).map(|x| x.2.clone());
        assert_eq!(get("onoff", "on"), Some(Data::Bool(true)));
        assert_eq!(get("level", "level"), Some(Data::Number(50.0)));
        assert_eq!(get("color", "color"), Some(Data::Color(Color::rgb(255, 160, 0))));
        assert_eq!(
            get("color_temperature", "kelvin"),
            Some(Data::Number(1900.0 + 127.0 * 32.0))
        );
        assert_eq!(get("light_effect", "effect"), Some(Data::Text("Solid".into())));
        assert_eq!(get("light_effect", "speed"), Some(Data::Number(50.0)));
        assert_eq!(get("stored_scenes", "current"), Some(Data::Null));
        assert_eq!(signal(&info).len(), 2);
    }

    #[test]
    fn levels_and_speeds_convert_both_ways() {
        assert_eq!(level_to_bri(0.0), 1);
        assert_eq!(level_to_bri(100.0), 255);
        assert_eq!(bri_to_level(128.0), 50.0);
        for l in [0.0, 1.0, 33.0, 50.0, 99.0, 100.0] {
            assert_eq!(bri_to_level(level_to_bri(l) as f64), l);
        }
        assert_eq!(speed_to_sx(50.0), 128);
        assert_eq!(sx_to_speed(128.0), 50.0);
        assert_eq!(cct_to_kelvin(0.0), 1900.0);
        assert_eq!(cct_to_kelvin(255.0), 10_000.0);
        assert_eq!(cct_to_kelvin(3000.0), 3000.0);
    }

    #[test]
    fn commands_become_json() {
        let (_, p) = profile();
        let cmd = |cap: &str, command: &str, args: Value| {
            CommandParams::new("op", "d", "main", cap, command)
                .args(serde_json::from_value(args).unwrap())
                .deadline_ms(1000)
        };
        assert_eq!(
            command_json(
                &cmd("level", "set_level", json!({"level": 50, "transition": "PT2S"})),
                &p,
                0
            )
            .unwrap(),
            json!({"on": true, "bri": 128, "tt": 20})
        );
        assert_eq!(
            command_json(&cmd("onoff", "toggle", json!({})), &p, 0).unwrap(),
            json!({"on": "t"})
        );
        assert_eq!(
            command_json(
                &cmd("color", "set_color", json!({"color": {"rgb": "#ff0010"}})),
                &p,
                1
            )
            .unwrap(),
            json!({"seg": [{"id": 1, "col": [[255, 0, 16]]}]})
        );
        assert_eq!(
            command_json(
                &cmd(
                    "color_temperature",
                    "set_color_temperature",
                    json!({"kelvin": 2700})
                ),
                &p,
                0
            )
            .unwrap(),
            json!({"seg": [{"id": 0, "cct": 2700}]})
        );
        assert_eq!(
            command_json(
                &cmd(
                    "light_effect",
                    "set_effect",
                    json!({"effect": "Rainbow", "speed": 100})
                ),
                &p,
                0
            )
            .unwrap(),
            json!({"seg": [{"id": 0, "fx": 9, "sx": 255}]})
        );
        assert_eq!(
            command_json(&cmd("stored_scenes", "recall", json!({"scene": "Party"})), &p, 0).unwrap(),
            json!({"ps": 2})
        );
        assert!(command_json(&cmd("stored_scenes", "recall", json!({"scene": "Nope"})), &p, 0).is_err());
    }
}
