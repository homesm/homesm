//! Commands checked against the catalogue and the part's own limits before
//! anything is sent (the same check as the Tasmota, WLED and Shelly modules make).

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
            Some(v) => check_arg(a, v, limits.get(&a.id))?,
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
            let known = if !a.options.is_empty() {
                Some(&a.options)
            } else {
                limits.and_then(|l| l.options.as_ref())
            };
            if let Some(options) = known
                && !options.iter().any(|o| o == s)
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

#[cfg(test)]
mod tests {
    use super::*;

    use homesm_protocol::PartCapability;

    fn cct_part() -> Vec<Part> {
        vec![
            Part::new(
                "cct_0",
                vec![
                    PartCapability::new("onoff"),
                    PartCapability::new("level").with_features(&["transition"]),
                    PartCapability::new("color_temperature")
                        .with_limit("kelvin", Limits::range(2700.0, 6500.0)),
                ],
            )
            .kind("light"),
        ]
    }

    fn c(cap: &str, cmd: &str, args: serde_json::Value) -> CommandParams {
        CommandParams::new("op", "d", "cct_0", cap, cmd)
            .args(serde_json::from_value(args).unwrap())
            .deadline_ms(1000)
    }

    #[test]
    fn commands_are_checked_against_the_part() {
        let parts = cct_part();
        assert!(check(&parts, &c("onoff", "turn_on", json!({}))).is_ok());
        assert!(
            check(
                &parts,
                &c("level", "set_level", json!({"level": 50, "transition": "PT1S"}))
            )
            .is_ok()
        );
        let code_of = |p: CommandParams| check(&parts, &p).unwrap_err().code;
        assert_eq!(
            code_of(c("onoff", "explode", json!({}))),
            code::UNSUPPORTED_COMMAND
        );
        assert_eq!(
            code_of(c("color", "set_color", json!({}))),
            code::UNSUPPORTED_COMMAND
        );
        assert_eq!(
            code_of(c("onoff", "turn_on", json!({"x": 1}))),
            code::INVALID_ARGUMENTS
        );
        assert_eq!(
            code_of(c("level", "set_level", json!({"level": 120}))),
            code::INVALID_ARGUMENTS
        );
        assert_eq!(
            code_of(c("level", "set_level", json!({}))),
            code::INVALID_ARGUMENTS
        );
        assert_eq!(
            code_of(c(
                "color_temperature",
                "set_color_temperature",
                json!({"kelvin": 2000})
            )),
            code::INVALID_ARGUMENTS,
            "below the device's own range"
        );
        assert_eq!(
            code_of(c(
                "level",
                "set_level",
                json!({"level": 5, "transition": "PT11M"})
            )),
            code::INVALID_ARGUMENTS
        );
    }
}
