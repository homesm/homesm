//! Commands: checked against the catalogue and the part's own limits, then
//! turned into the changes the simulated device makes.

use std::collections::BTreeMap;

use homesm_base::catalogue::{ArgDef, ArgMax, Capability, Catalogue, ValueType};
use homesm_base::{Data, time};
use homesm_protocol::{CommandParams, Limits, Part, RpcError, code};
use serde_json::json;

/// Checks a command against the catalogue and the part. Errors carry the
/// protocol's codes: 1002 for a command the part does not have, 1003 for
/// arguments that are missing, unknown, of the wrong type or out of range.
pub fn check(parts: &[Part], p: &CommandParams) -> Result<(), RpcError> {
    let part = parts.iter().find(|x| x.part == p.part).ok_or_else(|| {
        RpcError::new(
            code::UNSUPPORTED_COMMAND,
            format!("the device has no part {}", p.part),
        )
    })?;
    let pc = part
        .capabilities
        .iter()
        .find(|c| c.capability == p.capability)
        .ok_or_else(|| {
            RpcError::new(
                code::UNSUPPORTED_COMMAND,
                format!("part {} has no capability {}", p.part, p.capability),
            )
        })?;
    let cap = Catalogue::get().capability(&p.capability).ok_or_else(|| {
        RpcError::new(
            code::UNSUPPORTED_COMMAND,
            format!("{} is not in the catalogue", p.capability),
        )
    })?;
    if let Some(f) = cap.lacks_feature(&p.command, &pc.features) {
        return Err(RpcError::new(
            code::UNSUPPORTED_COMMAND,
            format!(
                "part {} does not have the feature {f} that {} needs",
                p.part, p.command
            ),
        ));
    }
    check_args(cap, &pc.limits, &p.command, &p.args)
}

/// The part limit that bounds an argument: the value of the same id, or
/// for a scene the list of stored scenes.
fn limit_for<'a>(capability: &str, arg: &str, limits: &'a BTreeMap<String, Limits>) -> Option<&'a Limits> {
    let key = match (capability, arg) {
        ("stored_scenes", "scene") => "current",
        _ => arg,
    };
    limits.get(key)
}

pub fn check_args(
    cap: &Capability,
    limits: &BTreeMap<String, Limits>,
    command: &str,
    args: &BTreeMap<String, Data>,
) -> Result<(), RpcError> {
    let def = cap.command(command).ok_or_else(|| {
        RpcError::new(
            code::UNSUPPORTED_COMMAND,
            format!("{} has no command {command}", cap.id),
        )
    })?;
    for name in args.keys() {
        if !def.args.iter().any(|a| &a.id == name) {
            return Err(invalid(name, format!("{command} has no argument {name}")));
        }
    }
    for a in &def.args {
        match args.get(&a.id) {
            None | Some(Data::Null) if a.required => {
                return Err(invalid(&a.id, format!("{command} needs the argument {}", a.id)));
            }
            None | Some(Data::Null) => {}
            Some(v) => check_arg(a, v, limit_for(&cap.id, &a.id, limits))?,
        }
    }
    Ok(())
}

fn invalid(arg: &str, message: String) -> RpcError {
    RpcError::new(code::INVALID_ARGUMENTS, message).with_data(json!({ "argument": arg }))
}

fn check_arg(a: &ArgDef, v: &Data, limits: Option<&Limits>) -> Result<(), RpcError> {
    let id = a.id.as_str();
    match a.kind {
        ValueType::Number | ValueType::Integer => {
            let Some(n) = v.as_f64().filter(|n| n.is_finite()) else {
                return Err(invalid(id, format!("{id} is a number")));
            };
            if a.kind == ValueType::Integer && n.fract() != 0.0 {
                return Err(invalid(id, format!("{id} is a whole number")));
            }
            let min = [a.min, limits.and_then(|l| l.min)]
                .into_iter()
                .flatten()
                .fold(f64::NEG_INFINITY, f64::max);
            let max_arg = match &a.max {
                Some(ArgMax::Number(m)) => Some(*m),
                _ => None,
            };
            let max = [max_arg, limits.and_then(|l| l.max)]
                .into_iter()
                .flatten()
                .fold(f64::INFINITY, f64::min);
            if n < min {
                return Err(RpcError::new(
                    code::INVALID_ARGUMENTS,
                    format!("{id} {n} is below the limit of {min}"),
                )
                .with_data(json!({ "argument": id, "min": min })));
            }
            if n > max {
                return Err(RpcError::new(
                    code::INVALID_ARGUMENTS,
                    format!("{id} {n} is above the limit of {max}"),
                )
                .with_data(json!({ "argument": id, "max": max })));
            }
        }
        ValueType::Boolean => {
            if v.as_bool().is_none() {
                return Err(invalid(id, format!("{id} is true or false")));
            }
        }
        ValueType::Enum => {
            let Some(s) = v.as_str() else {
                return Err(invalid(id, format!("{id} is one of a list")));
            };
            // Both the catalogue's list and the device's own must hold it: a
            // radiator valve offers only some of a thermostat's modes.
            let lists = [
                (!a.options.is_empty()).then_some(&a.options),
                limits.and_then(|l| l.options.as_ref()),
            ];
            if let Some(options) = lists
                .into_iter()
                .flatten()
                .find(|options| !options.iter().any(|o| o == s))
            {
                return Err(RpcError::new(
                    code::INVALID_ARGUMENTS,
                    format!("{id} {s:?} is not one of this device's"),
                )
                .with_data(json!({ "argument": id, "options": options })));
            }
        }
        ValueType::Text => {
            if v.as_str().is_none() {
                return Err(invalid(id, format!("{id} is text")));
            }
        }
        ValueType::Color => {
            let ok = matches!(v, Data::Color(c) if c.is_valid());
            if !ok {
                return Err(invalid(
                    id,
                    format!("{id} is a colour: one of xy, hs or rgb, in range"),
                ));
            }
        }
        ValueType::Duration => {
            let Some(ms) = v.as_str().and_then(time::parse_duration) else {
                return Err(invalid(id, format!("{id} is a duration such as PT2S")));
            };
            if let Some(ArgMax::Duration(max)) = &a.max
                && let Some(max_ms) = time::parse_duration(max)
                && ms > max_ms
            {
                return Err(
                    RpcError::new(code::INVALID_ARGUMENTS, format!("{id} is longer than {max}"))
                        .with_data(json!({ "argument": id, "max": max })),
                );
            }
        }
        ValueType::Instant => {
            if v.as_str().and_then(time::parse_rfc3339).is_none() {
                return Err(invalid(id, format!("{id} is an instant")));
            }
        }
        ValueType::TimeOfDay => {
            if v.as_str().and_then(time::parse_time_of_day).is_none() {
                return Err(invalid(id, format!("{id} is a time of day such as 07:30")));
            }
        }
    }
    Ok(())
}

/// A duration argument in milliseconds; 0 when absent.
pub fn duration_ms(args: &BTreeMap<String, Data>, id: &str) -> i64 {
    args.get(id)
        .and_then(Data::as_str)
        .and_then(time::parse_duration)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::home::DeviceSpec;
    use crate::types::{DeviceType, parts};
    use homesm_base::Color;

    fn cmd(capability: &str, command: &str, args: &[(&str, Data)]) -> CommandParams {
        CommandParams::new("op_1", "d", "main", capability, command)
            .args(args.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect())
            .deadline_ms(10_000)
    }

    #[test]
    fn commands_are_checked() {
        let lamp = parts(&DeviceSpec::new(DeviceType::ColorLamp, "d", "D", None));
        let n = |x: f64| Data::Number(x);
        assert!(check(&lamp, &cmd("onoff", "turn_on", &[])).is_ok());
        assert_eq!(
            check(&lamp, &cmd("onoff", "explode", &[])).unwrap_err().code,
            code::UNSUPPORTED_COMMAND
        );
        assert_eq!(
            check(&lamp, &cmd("water_leak", "x", &[])).unwrap_err().code,
            code::UNSUPPORTED_COMMAND
        );
        assert!(check(&lamp, &cmd("level", "set_level", &[("level", n(60.0))])).is_ok());
        let bad = [
            cmd("level", "set_level", &[]),
            cmd("level", "set_level", &[("level", n(101.0))]),
            cmd("level", "set_level", &[("level", Data::Text("x".into()))]),
            cmd("level", "set_level", &[("level", n(5.0)), ("speed", n(1.0))]),
            cmd(
                "level",
                "set_level",
                &[("level", n(5.0)), ("transition", Data::Text("PT11M".into()))],
            ),
            cmd(
                "color_temperature",
                "set_color_temperature",
                &[("kelvin", n(9000.0))],
            ),
            cmd(
                "color",
                "set_color",
                &[(
                    "color",
                    Data::Color(Color {
                        xy: None,
                        hs: Some([400.0, 10.0]),
                        rgb: None,
                    }),
                )],
            ),
        ];
        for c in bad {
            let e = check(&lamp, &c).unwrap_err();
            assert_eq!(e.code, code::INVALID_ARGUMENTS, "{c:?}");
        }
        let kelvin = check(
            &lamp,
            &cmd(
                "color_temperature",
                "set_color_temperature",
                &[("kelvin", n(6600.0))],
            ),
        )
        .unwrap_err();
        assert_eq!(kelvin.data.unwrap()["max"], 6500.0);
        assert!(
            check(
                &lamp,
                &cmd(
                    "level",
                    "set_level",
                    &[("level", n(5.0)), ("transition", Data::Text("PT2S".into()))]
                )
            )
            .is_ok()
        );
    }

    #[test]
    fn effects_and_scenes_come_from_the_part() {
        let strip = parts(&DeviceSpec::new(DeviceType::LedStrip, "d", "D", None));
        let t = |s: &str| Data::Text(s.into());
        assert!(
            check(
                &strip,
                &cmd("light_effect", "set_effect", &[("effect", t("Rainbow"))])
            )
            .is_ok()
        );
        assert!(
            check(
                &strip,
                &cmd("light_effect", "set_effect", &[("effect", t("Disco"))])
            )
            .is_err()
        );
        assert!(check(&strip, &cmd("stored_scenes", "recall", &[("scene", t("Party"))])).is_ok());
        assert!(check(&strip, &cmd("stored_scenes", "recall", &[("scene", t("Nope"))])).is_err());
    }
}
