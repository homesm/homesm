//! Commands checked against the catalogue and the device's parts before
//! anything is sent. The module's commands take no arguments (restart,
//! turn on, turn off, toggle, start, stop), so an argument is refused.

use homesm_base::catalogue::Catalogue;
use homesm_protocol::{CommandParams, Part, RpcError, code};
use serde_json::json;

/// 1002 for a command the part does not have, 1003 for an argument.
pub fn check(parts: &[Part], p: &CommandParams) -> Result<(), RpcError> {
    let part = parts.iter().find(|x| x.part == p.part).ok_or_else(|| {
        RpcError::new(
            code::UNSUPPORTED_COMMAND,
            format!("the device has no part {}", p.part),
        )
    })?;
    let Some(pc) = part.capabilities.iter().find(|c| c.capability == p.capability) else {
        return Err(RpcError::new(
            code::UNSUPPORTED_COMMAND,
            format!("part {} has no capability {}", p.part, p.capability),
        ));
    };
    let cap = Catalogue::get()
        .capability(&p.capability)
        .filter(|c| c.command(&p.command).is_some());
    let Some(cap) = cap else {
        return Err(RpcError::new(
            code::UNSUPPORTED_COMMAND,
            format!("{} has no command {}", p.capability, p.command),
        ));
    };
    if let Some(f) = cap.lacks_feature(&p.command, &pc.features) {
        return Err(RpcError::new(
            code::UNSUPPORTED_COMMAND,
            format!(
                "part {} does not have the feature {f} that {} needs",
                p.part, p.command
            ),
        ));
    }
    if let Some(name) = p.args.keys().next() {
        return Err(RpcError::new(
            code::INVALID_ARGUMENTS,
            format!("{} has no argument {name}", p.command),
        )
        .with_data(json!({ "argument": name })));
    }
    if p.deadline_ms == 0 {
        return Err(RpcError::new(code::DEADLINE_PASSED, "the deadline has passed"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;
    use homesm_base::Data;
    use homesm_protocol::PartCapability;

    #[test]
    fn commands_are_checked() {
        let parts = vec![
            Part::new("main", vec![PartCapability::new("restart")]),
            Part::new("leds", vec![PartCapability::new("onoff")]),
        ];
        let c = |part: &str, cap: &str, cmd: &str| {
            CommandParams::new("op", "d", part, cap, cmd).deadline_ms(1000)
        };
        assert!(check(&parts, &c("main", "restart", "restart")).is_ok());
        assert!(check(&parts, &c("leds", "onoff", "toggle")).is_ok());
        let e = |p: CommandParams| check(&parts, &p).unwrap_err().code;
        assert_eq!(e(c("leds", "onoff", "set_level")), code::UNSUPPORTED_COMMAND);
        assert_eq!(e(c("leds", "level", "set_level")), code::UNSUPPORTED_COMMAND);
        assert_eq!(e(c("night_mode", "onoff", "turn_on")), code::UNSUPPORTED_COMMAND);
        assert_eq!(
            e(c("leds", "onoff", "turn_on").arg("x", Data::Bool(true))),
            code::INVALID_ARGUMENTS
        );
        assert_eq!(
            e(c("main", "restart", "restart").deadline_ms(0)),
            code::DEADLINE_PASSED
        );
    }
}
