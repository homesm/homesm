//! Kasa's JSON, on the legacy protocol and on KLAP alike: modules and
//! methods (`{"system":{"get_sysinfo":{}}}`), each answer with its
//! `err_code`.
//!
//! - **What it is:** `system.get_sysinfo`: the model, `mic_type` or
//!   `type` (`IOT.SMARTPLUGSWITCH`, `IOT.SMARTBULB`), the MAC address, the
//!   name (`alias`), a relay's `relay_state`, a dimmer's `brightness`, a
//!   bulb's `light_state` (and while it is off its `dft_on_state`), a power
//!   strip's `children`, the Wi-Fi signal (`rssi`), and `feature` with
//!   `ENE` where it measures energy.
//! - **Energy:** `emeter.get_realtime` (a bulb's
//!   `smartlife.iot.common.emeter`): `power_mw`, `voltage_mv`, `current_ma`,
//!   `total_wh`, or in the first hardware's form `power`, `voltage`,
//!   `current` and `total` in watts, volts, amperes and kilowatt-hours. An
//!   outlet's with `"context":{"child_ids":[…]}`.
//! - **Commands:** `system.set_relay_state`, an outlet's with its context;
//!   `smartlife.iot.dimmer.set_brightness`; a bulb's
//!   `smartlife.iot.smartbulb.lightingservice.transition_light_state`, a
//!   light strip's `smartlife.iot.lightStrip.set_light_state`.

use homesm_base::Data;
use homesm_protocol::{CommandParams, RpcError, code};
use serde_json::{Map, Value, json};

use crate::api::{self, Expect, Family, Kind, Light, Meter, Outlet, Profile, Shown, Snapshot, cut, hex12};
use crate::link::{Fail, Link};

const BULB_METER: &str = "smartlife.iot.common.emeter";
const PLUG_METER: &str = "emeter";
const BULB: &str = "smartlife.iot.smartbulb.lightingservice";
const STRIP_LIGHT: &str = "smartlife.iot.lightStrip";

/// A command as the device takes it, and the state that confirms it.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub request: Value,
    pub expect: Expect,
}

fn sysinfo() -> Value {
    json!({"system": {"get_sysinfo": {}}})
}

/// The first error a Kasa answer carries, in its modules' methods.
pub fn error(v: &Value) -> Option<String> {
    let modules = v.as_object()?;
    for (module, methods) in modules {
        let Some(methods) = methods.as_object() else {
            continue;
        };
        if let Some(c) = methods
            .get("err_code")
            .and_then(Value::as_i64)
            .filter(|c| *c != 0)
        {
            return Some(format!("{module}: code {c}"));
        }
        for (method, answer) in methods {
            if let Some(c) = answer["err_code"].as_i64().filter(|c| *c != 0) {
                let msg = answer["err_msg"].as_str().unwrap_or("refused");
                return Some(format!("{module}.{method}: {} (code {c})", cut(msg)));
            }
        }
    }
    None
}

fn info_of(v: &Value) -> Result<&Value, Fail> {
    let si = &v["system"]["get_sysinfo"];
    if !si.is_object() || si["err_code"].as_i64().is_some_and(|c| c != 0) {
        return Err(Fail::Unsupported("it does not answer as a Kasa device".into()));
    }
    Ok(si)
}

fn text(v: &Value) -> Option<String> {
    v.as_str().map(cut).filter(|s| !s.is_empty())
}

/// The range of a bulb's white, by model, as TP-Link gives it for each.
pub fn kelvin_range(model: &str) -> [u16; 2] {
    let m = model.to_ascii_uppercase();
    if ["KL130", "LB130", "KL430"].iter().any(|x| m.starts_with(x)) {
        [2500, 9000]
    } else if m.starts_with("KL120") {
        [2700, 5000]
    } else if m.starts_with("LB120") {
        [2700, 6500]
    } else {
        [2500, 6500]
    }
}

/// What the device is, from `get_sysinfo`.
pub fn profile(si: &Value) -> Result<Profile, Fail> {
    let model = text(&si["model"]).unwrap_or_default();
    let kind_text = si["mic_type"]
        .as_str()
        .or(si["type"].as_str())
        .unwrap_or_default()
        .to_ascii_uppercase();
    let upper = model.to_ascii_uppercase();
    let children = si["children"].as_array().filter(|c| !c.is_empty());
    let kind = if kind_text.contains("SMARTBULB") {
        Kind::Light
    } else if kind_text.contains("SMARTPLUG") {
        if children.is_some() {
            Kind::Strip
        } else if ["HS2", "KS2", "ES2"].iter().any(|x| upper.starts_with(x)) {
            Kind::Switch
        } else {
            Kind::Plug
        }
    } else {
        return Err(Fail::Unsupported(format!(
            "it is a {} ({}), which this module does not cover",
            if model.is_empty() { "Kasa device" } else { &model },
            if kind_text.is_empty() {
                "of no known type"
            } else {
                &kind_text
            }
        )));
    };
    let tp_id = text(&si["deviceId"]).unwrap_or_default();
    let mut outlets = Vec::new();
    for (i, c) in children.into_iter().flatten().enumerate() {
        if outlets.len() >= api::MAX_OUTLETS {
            break;
        }
        let Some(id) = c["id"].as_str() else {
            continue;
        };
        // Some answer an outlet's number alone, which follows the device's id.
        let id = if id.len() <= 2 {
            format!("{tp_id}{id}")
        } else {
            id.to_owned()
        };
        outlets.push(Outlet {
            index: (i + 1) as u8,
            id,
            label: text(&c["alias"]),
            meter: Meter::default(),
        });
    }
    let light = (kind == Kind::Light).then(|| Light {
        color: si["is_color"].as_i64() == Some(1),
        kelvin: (si["is_variable_color_temp"].as_i64() == Some(1)).then(|| kelvin_range(&model)),
        transition: true,
        strip: upper.starts_with("KL4") || si.get("length").is_some(),
    });
    Ok(Profile {
        family: Family::Kasa,
        brand: "Kasa".into(),
        kind,
        name: text(&si["alias"]),
        hardware: text(&si["hw_ver"]).unwrap_or_default(),
        software: text(&si["sw_ver"])
            .map(|s| s.split_whitespace().next().unwrap_or(&s).to_owned())
            .unwrap_or_default(),
        tp_id,
        dimmable: match kind {
            Kind::Light => si["is_dimmable"].as_i64() != Some(0),
            Kind::Plug | Kind::Switch => si["brightness"].is_number(),
            Kind::Strip => false,
        },
        light,
        meter: Meter::default(),
        outlets,
        signal: si["rssi"].is_number(),
        model,
    })
}

/// What an energy meter's `get_realtime` reports, in either form.
fn meter_of(e: &Value) -> Meter {
    let has = |a: &str, b: &str| e[a].is_number() || e[b].is_number();
    Meter {
        power: has("power_mw", "power"),
        voltage: has("voltage_mv", "voltage"),
        current: has("current_ma", "current"),
        energy: has("total_wh", "total"),
    }
}

fn apply_meter(s: &mut Shown, e: &Value) {
    if e["err_code"].as_i64().is_some_and(|c| c != 0) {
        return;
    }
    let milli = |a: &str, b: &str, f: f64| e[a].as_f64().map(|x| x / 1000.0).or(e[b].as_f64().map(|x| x * f));
    s.power = milli("power_mw", "power", 1.0);
    s.voltage = milli("voltage_mv", "voltage", 1.0);
    s.current = milli("current_ma", "current", 1.0);
    s.energy = e["total_wh"]
        .as_f64()
        .or(e["total"].as_f64().map(|kwh| kwh * 1000.0));
}

fn meter_module(p: &Profile) -> &'static str {
    if p.kind == Kind::Light {
        BULB_METER
    } else {
        PLUG_METER
    }
}

fn measures(si: &Value) -> bool {
    si["feature"].as_str().is_some_and(|f| f.contains("ENE"))
}

/// What a read shows: `get_sysinfo` and what the main meter said.
pub fn snapshot(p: &Profile, si: &Value) -> Snapshot {
    let mac = ["mac", "mic_mac", "ethernet_mac"]
        .iter()
        .find_map(|k| si[*k].as_str().and_then(hex12))
        .unwrap_or_default();
    let mut s = Snapshot {
        mac,
        rssi: si["rssi"].as_f64(),
        ..Snapshot::default()
    };
    match p.kind {
        Kind::Plug | Kind::Switch => {
            s.main.on = si["relay_state"].as_i64().map(|r| r == 1);
            if p.dimmable {
                s.main.level = si["brightness"].as_f64();
            }
        }
        Kind::Light => {
            let ls = &si["light_state"];
            let on = ls["on_off"].as_i64().map(|o| o == 1);
            s.main.on = on;
            // While it is off, what it shows when turned on.
            let src = if on == Some(false) && ls["dft_on_state"].is_object() {
                &ls["dft_on_state"]
            } else {
                ls
            };
            s.main.level = src["brightness"].as_f64();
            match src["color_temp"].as_f64() {
                Some(k) if k > 0.0 => s.main.kelvin = Some(k),
                _ => {
                    if let (Some(h), Some(sat)) = (src["hue"].as_f64(), src["saturation"].as_f64()) {
                        s.main.hs = Some([h, sat]);
                    }
                }
            }
        }
        Kind::Strip => {
            for (i, c) in si["children"].as_array().into_iter().flatten().enumerate() {
                if let (Some(o), Some(state)) = (p.outlets.get(i), c["state"].as_i64()) {
                    s.outlets.insert(
                        o.index,
                        Shown {
                            on: Some(state == 1),
                            ..Shown::default()
                        },
                    );
                }
            }
        }
    }
    s
}

fn outlet_meter(id: &str) -> Value {
    json!({"emeter": {"get_realtime": {}}, "context": {"child_ids": [id]}})
}

/// Reads a device as it is now, the first time a task reaches it: what it
/// is, with its meters asked once, and what it shows.
pub async fn probe(link: &mut Link) -> Result<(Profile, Snapshot), Fail> {
    let v = link.call(&sysinfo()).await?;
    let si = info_of(&v)?;
    let mut p = profile(si)?;
    if p.kind == Kind::Light || measures(si) {
        if p.kind == Kind::Strip {
            if let Some(first) = p.outlets.first() {
                let e = link.call(&outlet_meter(&first.id)).await?;
                let m = meter_of(&e[PLUG_METER]["get_realtime"]);
                if error(&e).is_none() && m.any() {
                    for o in &mut p.outlets {
                        o.meter = m;
                    }
                }
            }
        } else {
            let module = meter_module(&p);
            let e = link.call(&json!({ module: {"get_realtime": {}} })).await?;
            if error(&e).is_none() {
                p.meter = meter_of(&e[module]["get_realtime"]);
            }
        }
    }
    let s = read(link, &p).await?;
    Ok((p, s))
}

/// One read: `get_sysinfo` with the main meter in one request, and each
/// outlet's meter on its own.
pub async fn read(link: &mut Link, p: &Profile) -> Result<Snapshot, Fail> {
    let mut req = sysinfo();
    let module = meter_module(p);
    if p.kind != Kind::Strip
        && p.meter.any()
        && let Some(o) = req.as_object_mut()
    {
        o.insert(module.into(), json!({"get_realtime": {}}));
    }
    let v = link.call(&req).await?;
    let si = info_of(&v)?;
    let mut s = snapshot(p, si);
    if p.kind != Kind::Strip && p.meter.any() {
        apply_meter(&mut s.main, &v[module]["get_realtime"]);
    }
    for o in &p.outlets {
        if !o.meter.any() {
            continue;
        }
        let e = link.call(&outlet_meter(&o.id)).await?;
        if let Some(x) = s.outlets.get_mut(&o.index) {
            apply_meter(x, &e[PLUG_METER]["get_realtime"]);
        }
    }
    Ok(s)
}

fn number(c: &CommandParams, k: &str) -> Option<f64> {
    c.args.get(k).and_then(Data::as_f64)
}

/// A transition's length in milliseconds.
fn transition_ms(c: &CommandParams) -> u64 {
    c.args
        .get("transition")
        .and_then(Data::as_str)
        .and_then(homesm_base::time::parse_duration)
        .map_or(0, |ms| ms.clamp(0, 600_000) as u64)
}

fn light_request(p: &Profile, c: &CommandParams, mut state: Map<String, Value>) -> Value {
    state.insert("transition_period".into(), json!(transition_ms(c)));
    state.insert("ignore_default".into(), json!(1));
    if p.light.is_some_and(|l| l.strip) {
        json!({ STRIP_LIGHT: {"set_light_state": state} })
    } else {
        json!({ BULB: {"transition_light_state": state} })
    }
}

/// Kasa's request for a command that passed the catalogue's checks.
pub fn plan(p: &Profile, s: &Snapshot, c: &CommandParams) -> Result<Plan, RpcError> {
    let unsupported = || {
        RpcError::new(
            code::UNSUPPORTED_COMMAND,
            format!("{} has no {}.{}", c.part, c.capability, c.command),
        )
    };
    let outlet = if p.kind == Kind::Strip {
        Some(p.outlet(&c.part).ok_or_else(unsupported)?)
    } else if c.part == api::MAIN {
        None
    } else {
        return Err(unsupported());
    };
    let mut expect = Expect::new(&c.part);
    let request = match (c.capability.as_str(), c.command.as_str()) {
        ("onoff", cmd @ ("turn_on" | "turn_off" | "toggle")) => {
            let on = match cmd {
                "turn_on" => true,
                "turn_off" => false,
                _ => !s.part(&c.part).and_then(|x| x.on).unwrap_or(false),
            };
            expect.on = Some(on);
            let state = i64::from(on);
            match (outlet, p.kind) {
                (Some(o), _) => json!({
                    "system": {"set_relay_state": {"state": state}},
                    "context": {"child_ids": [o.id]}
                }),
                (None, Kind::Light) => {
                    let mut m = Map::new();
                    m.insert("on_off".into(), json!(state));
                    light_request(p, c, m)
                }
                (None, _) => json!({"system": {"set_relay_state": {"state": state}}}),
            }
        }
        ("level", "set_level") if outlet.is_none() && p.dimmable => {
            let level = number(c, "level")
                .ok_or_else(|| RpcError::new(code::INVALID_ARGUMENTS, "set_level needs a level"))?
                .round()
                .clamp(1.0, 100.0);
            expect.level = Some(level);
            if p.kind == Kind::Light {
                let mut m = Map::new();
                m.insert("brightness".into(), json!(level as i64));
                light_request(p, c, m)
            } else {
                json!({"smartlife.iot.dimmer": {"set_brightness": {"brightness": level as i64}}})
            }
        }
        ("color", "set_color") if p.light.is_some_and(|l| l.color) && outlet.is_none() => {
            let (h, sat) = match c.args.get("color") {
                Some(Data::Color(col)) => col.to_hs(),
                _ => None,
            }
            .ok_or_else(|| RpcError::new(code::INVALID_ARGUMENTS, "color is a colour"))?;
            let (h, sat) = (h.round().clamp(0.0, 360.0), sat.round().clamp(0.0, 100.0));
            expect.hs = Some([h, sat]);
            let mut m = Map::new();
            m.insert("hue".into(), json!(h as i64));
            m.insert("saturation".into(), json!(sat as i64));
            m.insert("color_temp".into(), json!(0));
            light_request(p, c, m)
        }
        ("color_temperature", "set_color_temperature") if outlet.is_none() => {
            let [lo, hi] = p.light.and_then(|l| l.kelvin).ok_or_else(unsupported)?;
            let k = number(c, "kelvin")
                .ok_or_else(|| RpcError::new(code::INVALID_ARGUMENTS, "set_color_temperature needs kelvin"))?
                .round()
                .clamp(f64::from(lo), f64::from(hi));
            expect.kelvin = Some(k);
            let mut m = Map::new();
            m.insert("color_temp".into(), json!(k as i64));
            light_request(p, c, m)
        }
        _ => return Err(unsupported()),
    };
    Ok(Plan { request, expect })
}

#[cfg(test)]
mod tests {
    use super::*;
    use homesm_protocol::Availability;

    const HS110: &str = include_str!("../tests/fixtures/hs110.json");
    const KL130: &str = include_str!("../tests/fixtures/kl130.json");
    const HS300: &str = include_str!("../tests/fixtures/hs300.json");
    const HS220: &str = include_str!("../tests/fixtures/hs220.json");

    fn load(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    fn cmd(part: &str, cap: &str, command: &str, args: Value) -> CommandParams {
        serde_json::from_value(json!({
            "op": "op_1", "device": "tplink_x", "part": part, "capability": cap, "command": command,
            "args": args, "deadline_ms": 5000, "cause": {"by": "person", "id": "p"}
        }))
        .unwrap()
    }

    #[test]
    fn a_plug_with_an_energy_meter() {
        // Home Assistant's recorded HS110 (tests/components/tplink/fixtures).
        let v = load(HS110);
        let si = &v["system"]["get_sysinfo"];
        let mut p = profile(si).unwrap();
        assert_eq!(p.kind, Kind::Plug);
        assert!(measures(si));
        p.meter = meter_of(&v["emeter"]["get_realtime"]);
        assert_eq!(
            p.meter,
            Meter {
                power: true,
                voltage: true,
                current: true,
                energy: true
            }
        );
        assert_eq!(p.name.as_deref(), Some("some plug"));
        assert_eq!(p.software, "1.0.4");
        assert_eq!(p.product(), "Kasa HS110");
        let d = api::describe("tplink_aabbccddeeff", "aabbccddeeff", &p, Availability::Online);
        crate::api::tests::check(&d);
        let caps: Vec<&str> = d.parts[0]
            .capabilities
            .iter()
            .map(|c| c.capability.as_str())
            .collect();
        assert_eq!(caps, vec!["onoff", "power_measurement", "energy_meter"]);
        let mut s = snapshot(&p, si);
        apply_meter(&mut s.main, &v["emeter"]["get_realtime"]);
        assert_eq!(s.mac, "aabbccddeeff");
        assert_eq!(s.main.on, Some(true));
        assert_eq!(s.main.power, Some(28.825));
        assert_eq!(s.main.voltage, Some(230.118));
        assert_eq!(s.main.current, Some(0.303));
        assert_eq!(s.main.energy, Some(18313.0));
        assert_eq!(s.rssi, Some(-57.0));
        let r = api::readings(&p, &s);
        assert_eq!(r.len(), 6, "{r:?}");
        // The first hardware's form: watts, volts, amperes, kilowatt-hours.
        let mut x = Shown::default();
        apply_meter(
            &mut x,
            &json!({"power": 2.5, "voltage": 231.0, "current": 0.02, "total": 1.5, "err_code": 0}),
        );
        assert_eq!((x.power, x.energy), (Some(2.5), Some(1500.0)));
        let pl = plan(&p, &s, &cmd("main", "onoff", "toggle", json!({}))).unwrap();
        assert_eq!(pl.request, json!({"system": {"set_relay_state": {"state": 0}}}));
        assert_eq!(pl.expect.on, Some(false));
        assert!(plan(&p, &s, &cmd("main", "level", "set_level", json!({"level": 5}))).is_err());
        assert!(plan(&p, &s, &cmd("outlet_1", "onoff", "turn_on", json!({}))).is_err());
    }

    #[test]
    fn a_colour_bulb_and_its_commands() {
        // Home Assistant's recorded KL130.
        let v = load(KL130);
        let si = &v["system"]["get_sysinfo"];
        let mut p = profile(si).unwrap();
        assert_eq!(p.kind, Kind::Light);
        assert!(p.dimmable);
        assert_eq!(
            p.light,
            Some(Light {
                color: true,
                kelvin: Some([2500, 9000]),
                transition: true,
                strip: false
            })
        );
        p.meter = meter_of(&v[BULB_METER]["get_realtime"]);
        assert_eq!(
            p.meter,
            Meter {
                power: true,
                ..Meter::default()
            }
        );
        let d = api::describe("tplink_x", "aabbccddeeff", &p, Availability::Online);
        crate::api::tests::check(&d);
        assert_eq!(d.parts[0].label.as_deref(), Some("bedroom light"));
        let s = snapshot(&p, si);
        assert_eq!(s.main.on, Some(true));
        assert_eq!(s.main.level, Some(58.0));
        assert_eq!(s.main.kelvin, Some(2500.0));
        assert_eq!(s.main.hs, None, "white, not a colour");
        let pl = plan(
            &p,
            &s,
            &cmd("main", "color", "set_color", json!({"color": {"hs": [240, 75]}})),
        )
        .unwrap();
        assert_eq!(
            pl.request,
            json!({BULB: {"transition_light_state": {
                "hue": 240, "saturation": 75, "color_temp": 0, "transition_period": 0, "ignore_default": 1
            }}})
        );
        let pl = plan(
            &p,
            &s,
            &cmd(
                "main",
                "level",
                "set_level",
                json!({"level": 0, "transition": "PT1.5S"}),
            ),
        )
        .unwrap();
        assert_eq!(pl.request[BULB]["transition_light_state"]["brightness"], 1);
        assert_eq!(
            pl.request[BULB]["transition_light_state"]["transition_period"],
            1500
        );
        let pl = plan(
            &p,
            &s,
            &cmd(
                "main",
                "color_temperature",
                "set_color_temperature",
                json!({"kelvin": 9500}),
            ),
        )
        .unwrap();
        assert_eq!(pl.expect.kelvin, Some(9000.0));
        // Off: what it shows when turned on.
        let mut off = si.clone();
        off["light_state"] = json!({"on_off": 0, "dft_on_state": {"mode": "normal", "hue": 120, "saturation": 75, "color_temp": 0, "brightness": 30}});
        let s = snapshot(&p, &off);
        assert_eq!(
            (s.main.on, s.main.level, s.main.hs),
            (Some(false), Some(30.0), Some([120.0, 75.0]))
        );
        // A light strip is commanded through its own module.
        let mut strip = si.clone();
        strip["model"] = json!("KL430(US)");
        strip["length"] = json!(16);
        let p = profile(&strip).unwrap();
        let pl = plan(&p, &s, &cmd("main", "onoff", "turn_on", json!({}))).unwrap();
        assert_eq!(pl.request[STRIP_LIGHT]["set_light_state"]["on_off"], 1);
    }

    #[test]
    fn a_power_strip_has_its_outlets() {
        let v = load(HS300);
        let si = &v["system"]["get_sysinfo"];
        let p = profile(si).unwrap();
        assert_eq!(p.kind, Kind::Strip);
        assert_eq!(p.outlets.len(), 6);
        assert_eq!(p.outlets[1].id, "8006A1B2C3D4E5F6A7B8C9D0E1F2A3B4C5D6E7F801");
        assert_eq!(p.outlets[1].label.as_deref(), Some("Kettle"));
        let s = snapshot(&p, si);
        assert_eq!(s.outlets[&1].on, Some(true));
        assert_eq!(s.outlets[&2].on, Some(false));
        let pl = plan(&p, &s, &cmd("outlet_2", "onoff", "turn_on", json!({}))).unwrap();
        assert_eq!(
            pl.request,
            json!({
                "system": {"set_relay_state": {"state": 1}},
                "context": {"child_ids": ["8006A1B2C3D4E5F6A7B8C9D0E1F2A3B4C5D6E7F801"]}
            })
        );
        assert!(plan(&p, &s, &cmd("outlet_7", "onoff", "turn_on", json!({}))).is_err());
        assert!(plan(&p, &s, &cmd("main", "onoff", "turn_on", json!({}))).is_err());
        let d = api::describe("tplink_x", "aabbccddeeff", &p, Availability::Online);
        crate::api::tests::check(&d);
        // Outlets answered with their number alone follow the device's id.
        let mut short = si.clone();
        short["children"][0]["id"] = json!("00");
        assert_eq!(
            profile(&short).unwrap().outlets[0].id,
            "8006A1B2C3D4E5F6A7B8C9D0E1F2A3B4C5D6E7F800"
        );
    }

    #[test]
    fn a_dimmer_switch() {
        let v = load(HS220);
        let si = &v["system"]["get_sysinfo"];
        let p = profile(si).unwrap();
        assert_eq!((p.kind, p.dimmable), (Kind::Switch, true));
        let d = api::describe("tplink_x", "aabbccddeeff", &p, Availability::Online);
        crate::api::tests::check(&d);
        assert_eq!(d.kind.as_deref(), Some("switch"));
        let s = snapshot(&p, si);
        assert_eq!(s.main.level, Some(70.0));
        let pl = plan(&p, &s, &cmd("main", "level", "set_level", json!({"level": 42.4}))).unwrap();
        assert_eq!(
            pl.request,
            json!({"smartlife.iot.dimmer": {"set_brightness": {"brightness": 42}}})
        );
        assert_eq!(pl.expect.words(), "level 42 %");
    }

    #[test]
    fn errors_and_what_is_not_covered() {
        assert_eq!(
            error(&json!({"system": {"set_relay_state": {"err_code": 0}}})),
            None
        );
        let e =
            error(&json!({"system": {"set_relay_state": {"err_code": -2, "err_msg": "member not support"}}}));
        assert_eq!(
            e.as_deref(),
            Some("system.set_relay_state: member not support (code -2)")
        );
        let e = error(&json!({"emeter": {"err_code": -1, "err_msg": "module not support"}}));
        assert_eq!(e.as_deref(), Some("emeter: code -1"));
        let camera =
            json!({"system": {"get_sysinfo": {"model": "KC100(US)", "type": "IOT.IPCAMERA", "err_code": 0}}});
        assert!(matches!(
            profile(&camera["system"]["get_sysinfo"]),
            Err(Fail::Unsupported(_))
        ));
        assert!(info_of(&json!({"error_code": -1})).is_err());
    }
}
