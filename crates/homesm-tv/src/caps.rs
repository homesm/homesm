//! What a TV is to the core: its device, its one part `main` with its
//! capabilities and limits, and the check of every command against them.

use homesm_base::Data;
use homesm_protocol::{
    Availability, CommandParams, Device, Identifier, Limits, Part, PartCapability, RpcError, Versions, code,
};
use serde_json::json;

use crate::keys;
use crate::store::{App, Family, Stored};

/// The apps a TV offers to open, by the names they are shown with; a name
/// that two apps share is offered once, for the first.
pub fn app_options(rec: &Stored) -> Vec<(String, &App)> {
    let mut out: Vec<(String, &App)> = Vec::new();
    for a in &rec.apps {
        if !a.name.is_empty() && !out.iter().any(|(n, _)| *n == a.name) {
            out.push((a.name.clone(), a));
        }
    }
    out
}

pub fn app_named<'a>(rec: &'a Stored, name: &str) -> Option<&'a App> {
    app_options(rec)
        .into_iter()
        .find(|(n, _)| n == name)
        .map(|(_, a)| a)
}

/// The part's capabilities.
pub fn part(rec: &Stored) -> Part {
    let mut caps = vec![PartCapability::new("onoff")];
    if matches!(rec.family, Family::WebOs | Family::Android) {
        caps.push(PartCapability::new("volume").with_values(&["muted"]));
    }
    if rec.family == Family::WebOs {
        caps.push(PartCapability::new("media_playback"));
    }
    let apps: Vec<String> = app_options(rec).into_iter().map(|(n, _)| n).collect();
    let mut features = Vec::new();
    let mut values = Vec::new();
    if !apps.is_empty() {
        features.push("apps");
    }
    if rec.family == Family::WebOs {
        features.push("inputs");
        values.extend(["app", "input"]);
    } else if rec.family == Family::Android {
        values.push("app");
    }
    let options = |o: Vec<String>| Limits::new().options(o);
    let mut remote = PartCapability::new("tv_remote")
        .with_features(&features)
        .with_values(&values)
        .with_limit("key", options(keys::of(rec.family)));
    if !apps.is_empty() {
        remote = remote.with_limit("app", options(apps));
    }
    if rec.family == Family::WebOs {
        let inputs = rec.inputs.iter().map(|i| i.label.clone()).collect();
        remote = remote.with_limit("input", options(inputs));
    }
    caps.push(remote);
    Part::new("main", caps)
}

/// The device, with the name the TV has as its suggested name when it is
/// first announced.
pub fn device(rec: &Stored, availability: Availability, suggested_name: Option<String>) -> Device {
    let mut identifiers: Vec<Identifier> = rec
        .macs
        .iter()
        .map(|m| Identifier::new("mac", m.clone()))
        .collect();
    if let Some(u) = &rec.udn {
        identifiers.push(Identifier::new("vendor", format!("upnp:{u}")));
    }
    if identifiers.is_empty() {
        identifiers.push(Identifier::new("vendor", format!("tv:{}", rec.id)));
    }
    let opt = |s: &str| (!s.is_empty()).then(|| s.to_owned());
    Device::new(rec.id.clone(), identifiers, availability, vec![part(rec)])
        .maker(opt(&rec.maker))
        .model(opt(&rec.model).or_else(|| Some(rec.family.title().to_owned())))
        .versions(opt(&rec.software).map(|s| Versions::new().software(s)))
        .kind("tv")
        .suggested_name(suggested_name.filter(|n| !n.trim().is_empty()))
}

/// Checks a command against what the TV can do: 1002 for a command it does
/// not have, 1003 for arguments that are missing, unknown, of the wrong
/// type or not among the part's options.
pub fn check(rec: &Stored, c: &CommandParams) -> Result<(), RpcError> {
    let unsupported = |m: String| Err(RpcError::new(code::UNSUPPORTED_COMMAND, m));
    let invalid = |arg: &str, m: String| {
        Err(RpcError::new(code::INVALID_ARGUMENTS, m).with_data(json!({ "argument": arg })))
    };
    if c.part != "main" {
        return unsupported(format!("the TV has no part {}", c.part));
    }
    let p = part(rec);
    let Some(pc) = p.capabilities.iter().find(|x| x.capability == c.capability) else {
        return unsupported(format!("the TV has no capability {}", c.capability));
    };
    let has = |f: &str| pc.features.iter().any(|x| x == f);
    let needs: &[&str] = match (c.capability.as_str(), c.command.as_str()) {
        ("onoff", "turn_on" | "turn_off" | "toggle") => &[],
        ("volume", "set_volume") => &["volume"],
        ("volume", "mute") => &["muted"],
        ("media_playback", "play" | "pause" | "stop") => &[],
        ("tv_remote", "press") => &["key"],
        ("tv_remote", "launch") if has("apps") => &["app"],
        ("tv_remote", "choose_input") if has("inputs") => &["input"],
        ("tv_remote", "launch") => return unsupported("the TV has no apps to open".into()),
        ("tv_remote", "choose_input") => return unsupported("the TV's inputs cannot be chosen".into()),
        (cap, cmd) => return unsupported(format!("{cap} has no command {cmd} on this TV")),
    };
    for name in c.args.keys() {
        if !needs.contains(&name.as_str()) {
            return invalid(name, format!("{} has no argument {name}", c.command));
        }
    }
    for name in needs {
        let v = c.args.get(*name).filter(|v| !v.is_null());
        let options = |limit: &str| {
            pc.limits
                .get(limit)
                .and_then(|l| l.options.clone())
                .unwrap_or_default()
        };
        match (*name, v) {
            (n, None) => return invalid(n, format!("{} needs the argument {n}", c.command)),
            ("volume", Some(Data::Number(n))) if n.is_finite() && (0.0..=100.0).contains(n) => {}
            ("volume", Some(_)) => return invalid("volume", "volume is a number from 0 to 100".into()),
            ("muted", Some(Data::Bool(_))) => {}
            (n @ ("key" | "app" | "input"), Some(Data::Text(t))) => {
                if !options(n).iter().any(|o| o == t) {
                    return invalid(n, format!("{t} is not one of the TV's options for {n}"));
                }
            }
            (n, Some(_)) => return invalid(n, format!("{n} has the wrong type")),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;
    use crate::store::Input;
    use std::collections::BTreeMap;

    fn lg() -> Stored {
        Stored {
            id: "lg_a8237f123456".into(),
            family: Family::WebOs,
            host: "192.168.1.30".into(),
            udn: Some("uuid:6c1a5d6e".into()),
            macs: vec!["a8:23:7f:12:34:56".into()],
            maker: "LG Electronics".into(),
            model: "OLED55C9PLA".into(),
            software: "webOSTV 4.5 (05.30)".into(),
            pin: None,
            secure: true,
            frame: false,
            apps: vec![
                App {
                    id: "netflix".into(),
                    name: "Netflix".into(),
                    kind: None,
                },
                App {
                    id: "netflix.beta".into(),
                    name: "Netflix".into(),
                    kind: None,
                },
            ],
            inputs: vec![Input {
                id: "HDMI_1".into(),
                label: "HDMI 1".into(),
                app: "com.webos.app.hdmi1".into(),
            }],
            refused: None,
        }
    }

    fn cmd(cap: &str, command: &str, args: &[(&str, Data)]) -> CommandParams {
        CommandParams::new("op", "lg_a8237f123456", "main", cap, command)
            .args(
                args.iter()
                    .map(|(k, v)| ((*k).to_owned(), v.clone()))
                    .collect::<BTreeMap<_, _>>(),
            )
            .cause(homesm_base::Cause::new(homesm_base::CauseBy::Person, "p"))
    }

    #[test]
    fn an_lg_tv_is_described() {
        let d = device(&lg(), Availability::Online, Some("Living room TV".into()));
        assert_eq!(d.kind.as_deref(), Some("tv"));
        assert_eq!(d.identifiers[0].value, "a8:23:7f:12:34:56");
        let caps: Vec<&str> = d.parts[0]
            .capabilities
            .iter()
            .map(|c| c.capability.as_str())
            .collect();
        assert_eq!(caps, ["onoff", "volume", "media_playback", "tv_remote"]);
        let r = &d.parts[0].capabilities[3];
        assert_eq!(r.features, ["apps", "inputs"]);
        assert_eq!(
            r.limits["app"].options.as_deref(),
            Some(&["Netflix".to_owned()][..])
        );
        assert_eq!(
            r.limits["input"].options.as_deref(),
            Some(&["HDMI 1".to_owned()][..])
        );
        let mut s = lg();
        s.family = Family::Samsung;
        s.apps.clear();
        let p = part(&s);
        assert_eq!(p.capabilities.len(), 2);
        assert!(p.capabilities[1].features.is_empty() && !p.capabilities[1].limits.contains_key("app"));
    }

    #[test]
    fn commands_are_checked() {
        let r = lg();
        let text = |s: &str| Data::Text(s.into());
        assert!(check(&r, &cmd("tv_remote", "press", &[("key", text("ok"))])).is_ok());
        assert!(check(&r, &cmd("tv_remote", "launch", &[("app", text("Netflix"))])).is_ok());
        assert!(
            check(
                &r,
                &cmd("tv_remote", "choose_input", &[("input", text("HDMI 1"))])
            )
            .is_ok()
        );
        assert!(
            check(
                &r,
                &cmd("volume", "set_volume", &[("volume", Data::Number(12.0))])
            )
            .is_ok()
        );
        assert!(check(&r, &cmd("onoff", "toggle", &[])).is_ok());
        let code_of = |c: CommandParams| check(&r, &c).unwrap_err().code;
        assert_eq!(
            code_of(cmd("tv_remote", "press", &[("key", text("next"))])),
            1003,
            "LG has no next key"
        );
        assert_eq!(code_of(cmd("tv_remote", "press", &[])), 1003);
        assert_eq!(
            code_of(cmd("tv_remote", "launch", &[("app", text("Kodi"))])),
            1003
        );
        assert_eq!(
            code_of(cmd("tv_remote", "press", &[("key", Data::Number(1.0))])),
            1003
        );
        assert_eq!(code_of(cmd("media_playback", "next", &[])), 1002);
        assert_eq!(code_of(cmd("level", "set_level", &[])), 1002);
        assert_eq!(
            code_of(cmd("volume", "set_volume", &[("volume", Data::Number(101.0))])),
            1003
        );
        let mut s = r.clone();
        s.family = Family::Android;
        assert_eq!(
            check(
                &s,
                &cmd("tv_remote", "choose_input", &[("input", text("HDMI 1"))])
            )
            .unwrap_err()
            .code,
            1002
        );
    }
}
