//! Tapo's JSON, on KLAP and on the secure passthrough alike: one method per
//! request (`{"method":"get_device_info","params":null}`), each answer with
//! its `error_code`, texts such as the name in base64.
//!
//! - **What it is:** `get_device_info`: `type` (`SMART.TAPOPLUG`,
//!   `SMART.TAPOBULB`, `SMART.TAPOSWITCH`, `SMART.KASAPLUG`…), `model`,
//!   `mac`, `nickname`, `device_on`, a light's `brightness`, `hue`,
//!   `saturation`, `color_temp` (0 while it shows a colour) and
//!   `color_temp_range`, the Wi-Fi signal (`rssi`).
//! - **Energy:** `get_energy_usage`: `current_power` in milliwatts and
//!   `month_energy` in watt-hours, the energy counted since the month began.
//! - **Power strips:** `get_child_device_list` (from `start_index`, a page
//!   at a time): each outlet's `device_id`, `position`, `nickname` and
//!   `device_on`; an outlet's own requests go inside `control_child` as a
//!   `multipleRequest` of one.
//! - **Commands:** `set_device_info` with `device_on`, `brightness`, `hue`
//!   and `saturation` (with `color_temp` 0), or `color_temp`.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use homesm_base::Data;
use homesm_protocol::{CommandParams, RpcError, code};
use serde_json::{Value, json};

use crate::api::{self, Expect, Family, Kind, Light, Meter, Outlet, Profile, Shown, Snapshot, cut, hex12};
use crate::link::{Fail, Link};

/// Pages of a power strip's outlets read, at most.
const MAX_PAGES: usize = 4;
/// Models that are power strips.
const STRIPS: &[&str] = &["P300", "P304M", "P306", "P316M"];
/// A light's white when it does not say its range.
const KELVIN: [u16; 2] = [2500, 6500];

/// A command as the device takes it, and the state that confirms it.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub request: Value,
    pub expect: Expect,
}

/// A request without parameters.
pub fn method(m: &str) -> Value {
    json!({"method": m, "params": null})
}

/// An outlet's request, inside `control_child`.
pub fn to_child(id: &str, request: Value) -> Value {
    json!({
        "method": "control_child",
        "params": {
            "device_id": id,
            "requestData": {"method": "multipleRequest", "params": {"requests": [request]}}
        }
    })
}

/// What an outlet answered inside `control_child`.
pub fn from_child(v: &Value) -> &Value {
    &v["result"]["responseData"]["result"]["responses"][0]
}

pub fn code_of(v: &Value) -> i64 {
    v["error_code"].as_i64().unwrap_or(-1)
}

/// The device refused a request: why, in plain words.
pub fn error(v: &Value) -> Option<String> {
    let c = code_of(v);
    if c != 0 {
        return Some(format!("the device answered code {c}"));
    }
    if v["method"].as_str() == Some("control_child") || v["result"]["responseData"].is_object() {
        let inner = from_child(v);
        let c = code_of(inner);
        if c != 0 {
            return Some(format!("the outlet answered code {c}"));
        }
    }
    None
}

/// A text in base64, as Tapo writes names; as it is when it is not.
fn b64_text(v: &Value) -> Option<String> {
    let s = v.as_str()?;
    let t = STANDARD
        .decode(s)
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
        .unwrap_or_else(|| s.to_owned());
    Some(cut(&t)).filter(|t| !t.is_empty())
}

fn text(v: &Value) -> Option<String> {
    v.as_str().map(cut).filter(|s| !s.is_empty())
}

fn result(v: &Value) -> Result<&Value, Fail> {
    if code_of(v) != 0 || !v["result"].is_object() {
        return Err(Fail::Unsupported(format!(
            "it does not answer as a Tapo device (code {})",
            code_of(v)
        )));
    }
    Ok(&v["result"])
}

/// What the device is, from `get_device_info`; a power strip's outlets
/// come from its list.
pub fn profile(info: &Value) -> Result<Profile, Fail> {
    let t = info["type"].as_str().unwrap_or_default().to_ascii_uppercase();
    let model = text(&info["model"]).unwrap_or_default();
    let code = model
        .split('(')
        .next()
        .unwrap_or(&model)
        .trim()
        .to_ascii_uppercase();
    let kind = if t.ends_with("BULB") {
        Kind::Light
    } else if t.ends_with("SWITCH") {
        Kind::Switch
    } else if t.ends_with("PLUG") {
        if STRIPS.contains(&code.as_str()) || info.get("device_on").is_none() {
            Kind::Strip
        } else {
            Kind::Plug
        }
    } else {
        return Err(Fail::Unsupported(format!(
            "it is a {} ({}), which this module does not cover",
            if model.is_empty() { "Tapo device" } else { &model },
            if t.is_empty() { "of no known type" } else { &t }
        )));
    };
    let light = (kind == Kind::Light).then(|| {
        let range = info["color_temp_range"].as_array().and_then(|r| {
            let lo = r.first()?.as_u64()?;
            let hi = r.get(1)?.as_u64()?;
            (lo > 0 && hi > lo && hi <= 10_000).then_some([lo as u16, hi as u16])
        });
        Light {
            color: info["hue"].is_number(),
            kelvin: range.or(info["color_temp"].is_number().then_some(KELVIN)),
            transition: false,
            strip: false,
        }
    });
    Ok(Profile {
        family: Family::Tapo,
        brand: if t.contains("KASA") { "Kasa" } else { "Tapo" }.into(),
        kind,
        name: b64_text(&info["nickname"]),
        hardware: text(&info["hw_ver"]).unwrap_or_default(),
        software: text(&info["fw_ver"])
            .map(|s| s.split_whitespace().next().unwrap_or(&s).to_owned())
            .unwrap_or_default(),
        tp_id: text(&info["device_id"]).unwrap_or_default(),
        dimmable: kind != Kind::Strip && info["brightness"].is_number(),
        light,
        meter: Meter::default(),
        outlets: Vec::new(),
        signal: info["rssi"].is_number(),
        model,
    })
}

fn meter_of(e: &Value) -> Meter {
    Meter {
        power: e["current_power"].is_number(),
        voltage: false,
        current: false,
        energy: e["month_energy"].is_number(),
    }
}

fn apply_meter(s: &mut Shown, e: &Value) {
    s.power = e["current_power"].as_f64().map(|mw| mw / 1000.0);
    s.energy = e["month_energy"].as_f64();
}

/// What `get_device_info` shows.
pub fn snapshot(p: &Profile, info: &Value) -> Snapshot {
    let mut s = Snapshot {
        mac: info["mac"].as_str().and_then(hex12).unwrap_or_default(),
        rssi: info["rssi"].as_f64(),
        ..Snapshot::default()
    };
    if p.kind != Kind::Strip {
        s.main.on = info["device_on"].as_bool();
        if p.dimmable {
            s.main.level = info["brightness"].as_f64();
        }
        if let Some(l) = p.light {
            match info["color_temp"].as_f64() {
                Some(k) if k > 0.0 && l.kelvin.is_some() => s.main.kelvin = Some(k),
                _ => {
                    if l.color
                        && let (Some(h), Some(sat)) = (info["hue"].as_f64(), info["saturation"].as_f64())
                    {
                        s.main.hs = Some([h, sat]);
                    }
                }
            }
        }
    }
    s
}

/// A power strip's outlets, a page at a time.
async fn children(link: &mut Link) -> Result<Vec<Value>, Fail> {
    let mut out: Vec<Value> = Vec::new();
    for _ in 0..MAX_PAGES {
        let v = link
            .call(&json!({"method": "get_child_device_list", "params": {"start_index": out.len()}}))
            .await?;
        let r = result(&v)?;
        let page = r["child_device_list"].as_array().cloned().unwrap_or_default();
        let sum = r["sum"].as_u64().unwrap_or(0) as usize;
        let empty = page.is_empty();
        out.extend(page);
        if empty || out.len() >= sum || out.len() >= api::MAX_OUTLETS {
            break;
        }
    }
    out.truncate(api::MAX_OUTLETS);
    Ok(out)
}

fn outlets_of(list: &[Value]) -> Vec<Outlet> {
    list.iter()
        .enumerate()
        .filter_map(|(i, c)| {
            let id = c["device_id"].as_str()?.to_owned();
            let index = c["position"]
                .as_u64()
                .filter(|p| (1..=api::MAX_OUTLETS as u64).contains(p))
                .map_or((i + 1) as u8, |p| p as u8);
            Some(Outlet {
                index,
                id,
                label: b64_text(&c["nickname"]),
                meter: Meter::default(),
            })
        })
        .collect()
}

/// Reads a device the first time a task reaches it: what it is, its meter
/// asked once, its outlets, and what it shows.
pub async fn probe(link: &mut Link) -> Result<(Profile, Snapshot), Fail> {
    let v = link.call(&method("get_device_info")).await?;
    let mut p = profile(result(&v)?)?;
    if p.kind == Kind::Strip {
        let list = children(link).await?;
        p.outlets = outlets_of(&list);
        if let Some(first) = p.outlets.first() {
            let e = link
                .call(&to_child(&first.id, method("get_energy_usage")))
                .await?;
            if error(&e).is_none() {
                let m = meter_of(&from_child(&e)["result"]);
                for o in &mut p.outlets {
                    o.meter = m;
                }
            }
        }
    } else {
        let e = link.call(&method("get_energy_usage")).await?;
        if code_of(&e) == 0 {
            p.meter = meter_of(&e["result"]);
        }
    }
    let s = read(link, &p).await?;
    Ok((p, s))
}

/// One read: `get_device_info`, the meter's `get_energy_usage`, a power
/// strip's outlets and each outlet's meter.
pub async fn read(link: &mut Link, p: &Profile) -> Result<Snapshot, Fail> {
    let v = link.call(&method("get_device_info")).await?;
    let mut s = snapshot(p, result(&v)?);
    if p.meter.any() {
        let e = link.call(&method("get_energy_usage")).await?;
        if code_of(&e) == 0 {
            apply_meter(&mut s.main, &e["result"]);
        }
    }
    if p.kind == Kind::Strip {
        let list = children(link).await?;
        for c in &list {
            let Some(o) = c["device_id"]
                .as_str()
                .and_then(|id| p.outlets.iter().find(|o| o.id == id))
            else {
                continue;
            };
            s.outlets.insert(
                o.index,
                Shown {
                    on: c["device_on"].as_bool(),
                    ..Shown::default()
                },
            );
        }
        for o in &p.outlets {
            if !o.meter.any() {
                continue;
            }
            let e = link.call(&to_child(&o.id, method("get_energy_usage"))).await?;
            if error(&e).is_none()
                && let Some(x) = s.outlets.get_mut(&o.index)
            {
                apply_meter(x, &from_child(&e)["result"]);
            }
        }
    }
    Ok(s)
}

fn number(c: &CommandParams, k: &str) -> Option<f64> {
    c.args.get(k).and_then(Data::as_f64)
}

/// Tapo's request for a command that passed the catalogue's checks.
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
    let params = match (c.capability.as_str(), c.command.as_str()) {
        ("onoff", cmd @ ("turn_on" | "turn_off" | "toggle")) => {
            let on = match cmd {
                "turn_on" => true,
                "turn_off" => false,
                _ => !s.part(&c.part).and_then(|x| x.on).unwrap_or(false),
            };
            expect.on = Some(on);
            json!({"device_on": on})
        }
        ("level", "set_level") if outlet.is_none() && p.dimmable => {
            let level = number(c, "level")
                .ok_or_else(|| RpcError::new(code::INVALID_ARGUMENTS, "set_level needs a level"))?
                .round()
                .clamp(1.0, 100.0);
            expect.level = Some(level);
            json!({"brightness": level as i64})
        }
        ("color", "set_color") if outlet.is_none() && p.light.is_some_and(|l| l.color) => {
            let (h, sat) = match c.args.get("color") {
                Some(Data::Color(col)) => col.to_hs(),
                _ => None,
            }
            .ok_or_else(|| RpcError::new(code::INVALID_ARGUMENTS, "color is a colour"))?;
            let (h, sat) = (h.round().clamp(0.0, 360.0), sat.round().clamp(0.0, 100.0));
            expect.hs = Some([h, sat]);
            json!({"hue": h as i64, "saturation": sat as i64, "color_temp": 0})
        }
        ("color_temperature", "set_color_temperature") if outlet.is_none() => {
            let [lo, hi] = p.light.and_then(|l| l.kelvin).ok_or_else(unsupported)?;
            let k = number(c, "kelvin")
                .ok_or_else(|| RpcError::new(code::INVALID_ARGUMENTS, "set_color_temperature needs kelvin"))?
                .round()
                .clamp(f64::from(lo), f64::from(hi));
            expect.kelvin = Some(k);
            json!({"color_temp": k as i64})
        }
        _ => return Err(unsupported()),
    };
    let set = json!({"method": "set_device_info", "params": params});
    let request = match outlet {
        Some(o) => to_child(&o.id, set),
        None => set,
    };
    Ok(Plan { request, expect })
}

#[cfg(test)]
mod tests {
    use super::*;
    use homesm_protocol::Availability;

    fn b64(s: &str) -> String {
        STANDARD.encode(s)
    }

    fn cmd(part: &str, cap: &str, command: &str, args: Value) -> CommandParams {
        serde_json::from_value(json!({
            "op": "op_1", "device": "tplink_x", "part": part, "capability": cap, "command": command,
            "args": args, "deadline_ms": 5000, "cause": {"by": "person", "id": "p"}
        }))
        .unwrap()
    }

    fn bulb() -> Value {
        json!({
            "device_id": "802D1A", "fw_ver": "1.1.0 Build 230823 Rel.183140", "hw_ver": "3.0",
            "type": "SMART.TAPOBULB", "model": "L530", "mac": "AA-BB-CC-00-00-30",
            "nickname": b64("Desk lamp"), "device_on": true, "brightness": 40,
            "hue": 0, "saturation": 100, "color_temp": 2700, "color_temp_range": [2500, 6500],
            "rssi": -51, "signal_level": 3
        })
    }

    #[test]
    fn a_colour_bulb() {
        let p = profile(&bulb()).unwrap();
        assert_eq!((p.kind, p.dimmable), (Kind::Light, true));
        assert_eq!(p.name.as_deref(), Some("Desk lamp"), "the name in base64");
        assert_eq!(p.software, "1.1.0");
        assert_eq!(p.product(), "Tapo L530");
        assert_eq!(p.light.unwrap().kelvin, Some([2500, 6500]));
        let d = api::describe("tplink_x", "aabbcc000030", &p, Availability::Online);
        crate::api::tests::check(&d);
        let s = snapshot(&p, &bulb());
        assert_eq!(s.mac, "aabbcc000030");
        assert_eq!((s.main.kelvin, s.main.hs), (Some(2700.0), None));
        let mut colour = bulb();
        colour["color_temp"] = json!(0);
        colour["hue"] = json!(240);
        assert_eq!(snapshot(&p, &colour).main.hs, Some([240.0, 100.0]));
        let pl = plan(
            &p,
            &s,
            &cmd("main", "color", "set_color", json!({"color": {"hs": [240, 80]}})),
        )
        .unwrap();
        assert_eq!(
            pl.request,
            json!({"method": "set_device_info", "params": {"hue": 240, "saturation": 80, "color_temp": 0}})
        );
        let pl = plan(&p, &s, &cmd("main", "onoff", "toggle", json!({}))).unwrap();
        assert_eq!(pl.request["params"], json!({"device_on": false}));
    }

    #[test]
    fn a_plug_with_energy_and_a_switch() {
        let info = json!({
            "type": "SMART.TAPOPLUG", "model": "P110", "mac": "AA-BB-CC-00-00-10",
            "nickname": b64("Washing machine"), "device_on": false, "rssi": -60, "fw_ver": "1.3.0 Build x"
        });
        let mut p = profile(&info).unwrap();
        assert_eq!(p.kind, Kind::Plug);
        p.meter = meter_of(&json!({"current_power": 12345, "month_energy": 4321, "today_energy": 10}));
        let d = api::describe("tplink_x", "aabbcc000010", &p, Availability::Online);
        crate::api::tests::check(&d);
        let caps: Vec<&str> = d.parts[0]
            .capabilities
            .iter()
            .map(|c| c.capability.as_str())
            .collect();
        assert_eq!(caps, vec!["onoff", "power_measurement", "energy_meter"]);
        let mut s = snapshot(&p, &info);
        apply_meter(
            &mut s.main,
            &json!({"current_power": 12345, "month_energy": 4321}),
        );
        assert_eq!((s.main.power, s.main.energy), (Some(12.345), Some(4321.0)));
        assert!(plan(&p, &s, &cmd("main", "level", "set_level", json!({"level": 5}))).is_err());
        let sw = json!({"type": "SMART.TAPOSWITCH", "model": "S500D", "device_on": true, "brightness": 30});
        let p = profile(&sw).unwrap();
        assert_eq!((p.kind, p.dimmable), (Kind::Switch, true));
        let kasa = json!({"type": "SMART.KASAPLUG", "model": "KP125M", "device_on": true});
        assert_eq!(profile(&kasa).unwrap().product(), "Kasa KP125M");
        let hub = json!({"type": "SMART.TAPOHUB", "model": "H100"});
        assert!(matches!(profile(&hub), Err(Fail::Unsupported(_))));
    }

    #[test]
    fn a_power_strip_and_its_outlets() {
        let info = json!({"type": "SMART.TAPOPLUG", "model": "P304M", "mac": "AA-BB-CC-00-00-40", "nickname": b64("Desk")});
        let mut p = profile(&info).unwrap();
        assert_eq!(p.kind, Kind::Strip);
        let list = vec![
            json!({"device_id": "80AA01", "position": 1, "nickname": b64("Monitor"), "device_on": true}),
            json!({"device_id": "80AA02", "position": 2, "nickname": b64("Speaker"), "device_on": false}),
        ];
        p.outlets = outlets_of(&list);
        assert_eq!(p.outlets[1].label.as_deref(), Some("Speaker"));
        let s = Snapshot::default();
        let pl = plan(&p, &s, &cmd("outlet_2", "onoff", "turn_on", json!({}))).unwrap();
        assert_eq!(
            pl.request,
            json!({"method": "control_child", "params": {"device_id": "80AA02", "requestData": {
                "method": "multipleRequest",
                "params": {"requests": [{"method": "set_device_info", "params": {"device_on": true}}]}
            }}})
        );
        let answer = json!({"error_code": 0, "result": {"responseData": {"result": {"responses": [
            {"method": "set_device_info", "result": {}, "error_code": -1008}
        ]}}}});
        assert_eq!(error(&answer).as_deref(), Some("the outlet answered code -1008"));
        assert_eq!(error(&json!({"error_code": 0, "result": {}})), None);
        let d = api::describe("tplink_x", "aabbcc000040", &p, Availability::Online);
        crate::api::tests::check(&d);
    }
}
