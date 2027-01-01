//! The set-up conversations: their steps, the forms built from a
//! description's settings, and the checks on what a person enters.
//!
//! - `add`: when a loaded description says how its device is found on the
//!   network, a search first (`find.rs`) and a choice of what it found and
//!   "Enter an address"; then, or at once without one, a choice of
//!   description (by maker and model), a form of its settings with a found
//!   address in its field, then the module tries the device: `done`, or
//!   `error` with the reason. An MQTT device that says nothing within 3 s gets a choice:
//!   add it anyway, or go back.
//! - `broker`: the MQTT broker's host, port, user and password; the module
//!   connects before it saves them.
//! - `topic`: an MQTT topic to listen to and publish to (`topic.rs`).
//! - `describe`: the person's own descriptions, checked, tried on a device,
//!   saved and removed (`describe.rs`).
//!
//! A choice is answered with `{"choice": "<id>"}`; an `error` step with any
//! input (`{}`) goes back to the step before it.

use std::collections::HashMap;
use std::sync::Arc;

use homesm_protocol::{Choice, Step};
use serde_json::{Map, Value, json};
use tokio::time::Instant;

use crate::convert;
use crate::desc::{Auth, Library, Model, Parity, Protocol, SettingFormat, SettingType};
use crate::device::Settings;
use crate::limits;
use crate::pattern::Pattern;
use crate::store::Broker;

/// A device found on the network that the person chose: its announced
/// name, kept beside the device when it is added at the found address.
#[derive(Debug, Clone)]
pub struct FoundName {
    pub name: String,
    /// The found address, as it stands in the host setting.
    pub host: String,
}

#[derive(Debug)]
pub enum Stage {
    /// Waiting for a description to be chosen.
    Choose,
    /// The search of the network for the descriptions' devices is under
    /// way (`find.rs`); what it found follows as `setup.updated`.
    Searching,
    /// What the search found, and "Enter an address".
    Found(Vec<crate::find::Found>),
    /// Waiting for the settings of `model`; `entered` fills the form again.
    /// `found`: chosen from what the search found.
    Form {
        model: Arc<Model>,
        entered: Settings,
        found: Option<FoundName>,
    },
    /// The MQTT device said nothing yet: add it anyway, or go back.
    Unheard {
        model: Arc<Model>,
        settings: Settings,
    },
    /// HomeSM's own broker or another one (when HomeSM's runs on this machine).
    BrokerChoice,
    BrokerForm,
    /// Waiting for an MQTT topic (`topic.rs`); `entered` fills the form again.
    TopicForm {
        entered: Settings,
    },
    /// A step of the `describe` conversation (`describe.rs`).
    Describe(Box<crate::describe::Stage>),
    /// Reconnect: a device held back for a certificate problem, by its id;
    /// the person accepts or stops. `settings`: the new address a person
    /// entered, where something answered with another certificate, taken
    /// with it when accepted.
    Reconnect {
        device: String,
        settings: Option<Settings>,
    },
    /// Reconnect: looking on the network for a device that does not answer
    /// under the name it announced when it was added, and, for one with a
    /// remembered certificate, completing a handshake where it was found.
    Looking {
        device: String,
    },
    /// Reconnect: a device that does not answer and is not held back, by
    /// its id; the person takes the address found under its name, enters
    /// another address, tries again or stops. `found`: its settings at the
    /// address found.
    Unanswered {
        device: String,
        found: Option<Settings>,
    },
    /// Reconnect: the form of a device's new address.
    NewAddress {
        device: String,
    },
    /// The module is trying the device or the broker.
    Trying,
    /// An error step was shown; any answer goes back to `back`.
    Failed(Box<Stage>),
}

#[derive(Debug)]
pub struct Flow {
    pub stage: Stage,
    touched: Instant,
}

/// The open conversations: at most 8, each closed after 10 minutes without
/// an answer.
#[derive(Debug, Default)]
pub struct Flows {
    map: HashMap<String, Flow>,
}

impl Flows {
    pub fn open(&mut self, stage: Stage) -> String {
        let now = Instant::now();
        self.map
            .retain(|_, f| now.duration_since(f.touched) < limits::FLOW_IDLE);
        while self.map.len() >= limits::FLOWS {
            let oldest = self
                .map
                .iter()
                .min_by_key(|(_, f)| f.touched)
                .map(|(k, _)| k.clone());
            match oldest {
                Some(k) => drop(self.map.remove(&k)),
                None => break,
            }
        }
        let id = format!("f_{}", homesm_base::ids::random(10));
        self.map.insert(id.clone(), Flow { stage, touched: now });
        id
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Flow> {
        if self.map.get(id)?.touched.elapsed() >= limits::FLOW_IDLE {
            self.map.remove(id);
            return None;
        }
        let f = self.map.get_mut(id)?;
        f.touched = Instant::now();
        Some(f)
    }

    /// Whether a conversation is open, without touching it.
    pub fn is_open(&self, id: &str) -> bool {
        self.map
            .get(id)
            .is_some_and(|f| f.touched.elapsed() < limits::FLOW_IDLE)
    }

    pub fn close(&mut self, id: &str) {
        self.map.remove(id);
    }
}

/// The answer to a choice step.
pub fn choice(input: &Map<String, Value>) -> Option<&str> {
    if let Some(c) = input.get("choice").and_then(Value::as_str) {
        return Some(c);
    }
    // One text field, whatever it is called.
    let mut texts = input.values().filter_map(Value::as_str);
    match (texts.next(), texts.next()) {
        (Some(c), None) => Some(c),
        _ => None,
    }
}

pub fn choose_step(lib: &Library) -> Step {
    let choices = lib
        .models
        .iter()
        .map(|m| {
            let mut text = match &m.desc.title {
                Some(t) => format!("{t}. {}", m.desc.way()),
                None => m.desc.way().to_owned(),
            };
            if m.source != "built in" {
                text = format!("{text}, from {}", m.source);
            }
            Choice::new(m.desc.id.clone(), m.label()).text(text)
        })
        .collect();
    Step::choice(
        "Add a described device",
        Some(
            "Choose the device. Devices on HTTP or HTTPS, MQTT or Modbus TCP are listed by maker and model."
                .into(),
        ),
        choices,
    )
}

/// The form of a description's settings: the JSON Schema subset of the
/// module protocol. What was entered before is the default, except
/// passwords.
pub fn form_step(model: &Model, entered: &Settings) -> Step {
    let mut props = Map::new();
    let mut required = Vec::new();
    for (name, s) in &model.desc.settings {
        let mut p = Map::new();
        let ty = match s.kind {
            SettingType::String => "string",
            SettingType::Integer => "integer",
            SettingType::Number => "number",
            SettingType::Boolean => "boolean",
        };
        p.insert("type".into(), ty.into());
        p.insert("title".into(), s.title.clone().into());
        let password = s.format == Some(SettingFormat::Password);
        if password {
            // The author's explanation, then where it is sent in the
            // module's words, which no explanation replaces.
            p.insert("description".into(), password_text(model, name).into());
            p.insert("format".into(), "password".into());
        } else if let Some(d) = &s.description {
            p.insert("description".into(), d.clone().into());
        }
        if let Some(pat) = &s.pattern {
            p.insert("pattern".into(), pat.clone().into());
        }
        if s.kind == SettingType::String {
            p.insert("maxLength".into(), convert::MAX_TEXT.into());
        }
        if let Some(m) = s.minimum {
            p.insert("minimum".into(), convert::num(m));
        }
        if let Some(m) = s.maximum {
            p.insert("maximum".into(), convert::num(m));
        }
        let default = entered.get(name).filter(|_| !password).or(s.default.as_ref());
        if let Some(d) = default {
            p.insert("default".into(), d.clone());
        }
        if s.default.is_none() && !password && s.kind != SettingType::Boolean {
            required.push(Value::from(name.clone()));
        }
        props.insert(name.clone(), Value::Object(p));
    }
    let title = model.desc.title.clone().unwrap_or_else(|| model.label());
    let mut text = match model.desc.protocol {
        Protocol::Mqtt => "The device is reached through the MQTT broker.".to_string(),
        Protocol::Modbus => {
            let m = model.desc.connection.as_ref().and_then(|c| c.modbus.as_ref());
            match (m.and_then(|m| m.baud), m.and_then(|m| m.parity)) {
                (Some(baud), parity) => {
                    let parity = match parity {
                        Some(Parity::Even) => "even",
                        Some(Parity::Odd) => "odd",
                        _ => "no",
                    };
                    format!(
                        "The device is reached over Modbus TCP. On its serial line it uses {baud} baud and \
                         {parity} parity."
                    )
                }
                (None, _) => "The device is reached over Modbus TCP.".to_string(),
            }
        }
        _ => match model.desc.connection.as_ref().and_then(|c| c.http.as_ref()) {
            Some(h) if h.host_written_out() => format!(
                "The device is reached through {}{}, which the description names; nothing you enter is sent \
                 there.",
                if h.https() { "https://" } else { "http://" },
                h.host_port().0
            ),
            Some(h) if h.https() => {
                "The device is reached over HTTPS at the address you enter. The certificate \
                                     it shows when it is added is remembered, and only that one is accepted \
                                     from it."
                    .to_string()
            }
            _ => "The device is reached over HTTP on the local network.".to_string(),
        },
    };
    if let Some(n) = &model.desc.notes {
        text = format!("{text} {n}");
    }
    let form = json!({"type": "object", "required": required, "properties": props});
    Step::form(title, Some(text), form)
}

/// What stands under a field of the password type: the description's own
/// explanation of the setting, when it has one, and then where it is sent,
/// in the module's words ([`secret_sent`]), after "HomeSM:".
pub fn password_text(model: &Model, name: &str) -> String {
    let sent = secret_sent(model, name);
    match model
        .desc
        .settings
        .get(name)
        .and_then(|s| s.description.as_deref())
    {
        Some(own) if !own.trim().is_empty() => {
            let own = own.trim();
            let end = if own.ends_with(['.', '!', '?']) { "" } else { "." };
            // The module's words stand apart from the author's, which could
            // imitate them.
            format!("{own}{end} HomeSM: {sent}")
        }
        _ => sent,
    }
}

/// Where a setting of the password type is sent, in the module's words:
/// every place the description puts it (in the header it names, in the
/// sign-in, in the address of a request), to the address the person
/// enters, or nowhere. Shown under its field after the description's own
/// explanation ([`password_text`]).
pub fn secret_sent(model: &Model, name: &str) -> String {
    let Some(h) = model.desc.connection.as_ref().and_then(|c| c.http.as_ref()) else {
        return "Leave it empty: this description sends it nowhere.".into();
    };
    let names = |t: &Option<String>| {
        t.as_deref()
            .is_some_and(|t| convert::placeholders(t).contains(&name))
    };
    let to = if h.https() {
        "the address you enter, over HTTPS"
    } else {
        "the address you enter"
    };
    let mut places = Vec::new();
    if let Some(header) = h
        .header
        .as_deref()
        .filter(|_| h.auth == Some(Auth::Header) && names(&h.key))
    {
        places.push(format!("in the header {header}"));
    }
    let sign_in = match h.auth {
        Some(Auth::Basic) => names(&h.password) || names(&h.user),
        Some(Auth::Bearer) => names(&h.token),
        _ => false,
    };
    if sign_in {
        places.push("in the sign-in".to_owned());
    }
    // The address itself, or the path or query of a request: the device,
    // and what keeps a log on the way, may keep it.
    let in_address = convert::placeholders(h.host_port().0).contains(&name)
        || crate::guard::settings_sent(&model.desc, h).iter().any(|(at, n)| {
            *n == name && (at == "connection/http/base" || !at.starts_with("connection/http/"))
        });
    if in_address {
        places.push("in the address of a request".to_owned());
    }
    match places.as_slice() {
        [] => "Leave it empty: this description sends it nowhere.".into(),
        [only] if only == "in the sign-in" => {
            format!("Sent only to {to}, in the sign-in. Leave it empty if none is set.")
        }
        _ => format!(
            "Sent only to {to}, {}. Leave it empty if none is needed.",
            places.join(" and ")
        ),
    }
}

/// What was entered, checked against the description's settings.
pub fn settings_from(model: &Model, input: &Map<String, Value>) -> Result<Settings, Vec<String>> {
    let mut out = Settings::new();
    let mut problems = Vec::new();
    for (name, s) in &model.desc.settings {
        let given = input.get(name).filter(|v| !v.is_null() && v.as_str() != Some(""));
        let Some(v) = given else {
            let password = s.format == Some(SettingFormat::Password);
            if s.default.is_none() && !password && s.kind != SettingType::Boolean {
                problems.push(format!("{} is needed", s.title));
            }
            if password {
                out.insert(name.clone(), Value::from(""));
            }
            continue;
        };
        let value = match s.kind {
            SettingType::String => match v.as_str() {
                Some(t) if t.len() <= convert::MAX_TEXT => Some(Value::from(t.trim())),
                _ => None,
            },
            SettingType::Integer => number(v).filter(|n| n.fract() == 0.0).map(convert::num),
            SettingType::Number => number(v).map(convert::num),
            SettingType::Boolean => v.as_bool().map(Value::Bool),
        };
        let Some(value) = value else {
            problems.push(format!("{} is not a {}", s.title, kind_word(s.kind)));
            continue;
        };
        if let Some(n) = value.as_f64()
            && (s.minimum.is_some_and(|m| n < m) || s.maximum.is_some_and(|m| n > m))
        {
            let range = match (s.minimum, s.maximum) {
                (Some(a), Some(b)) => format!("from {a} to {b}"),
                (Some(a), None) => format!("at least {a}"),
                (None, Some(b)) => format!("at most {b}"),
                (None, None) => String::new(),
            };
            problems.push(format!("{} must be {range}", s.title));
            continue;
        }
        if let Some(text) = value.as_str() {
            if s.format == Some(SettingFormat::Hostname) && !convert::valid_host(text) {
                problems.push(format!(
                    "{} must be a host name or an address, such as plug.local or 192.168.1.20",
                    s.title
                ));
                continue;
            }
            if let Some(p) = &s.pattern
                && !Pattern::new(p).is_ok_and(|p| p.is_match(text))
            {
                problems.push(format!("{} is not in the expected form", s.title));
                continue;
            }
            // Topics: no wildcards.
            if text.contains(['\0', '+', '#']) && model.desc.protocol == Protocol::Mqtt {
                problems.push(format!("{} must not contain + or #", s.title));
                continue;
            }
        }
        out.insert(name.clone(), value);
    }
    if problems.is_empty() {
        Ok(out)
    } else {
        Err(problems)
    }
}

fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
    .filter(|n: &f64| n.is_finite())
}

fn kind_word(k: SettingType) -> &'static str {
    match k {
        SettingType::String => "text",
        SettingType::Integer => "whole number",
        SettingType::Number => "number",
        SettingType::Boolean => "yes or no",
    }
}

/// The settings that identify a device: all but passwords. Two devices
/// with the same description and these settings are the same device.
pub fn identity(model: &Model, settings: &Settings) -> Settings {
    settings
        .iter()
        .filter(|(k, _)| {
            model
                .desc
                .settings
                .get(*k)
                .is_none_or(|s| s.format != Some(SettingFormat::Password))
        })
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// HomeSM's own broker, or another one by its address.
pub fn broker_choice_step(current: Option<&Broker>) -> Step {
    let now = match current {
        Some(b) if b.home => " HomeSM's broker is the one set now.".to_owned(),
        Some(b) => format!(" The broker at {}:{} is set now.", b.host, b.port),
        None => String::new(),
    };
    Step::choice(
        "Which MQTT broker?",
        Some(format!("MQTT devices are reached through one broker.{now}")),
        vec![
            Choice::new("home", "HomeSM's MQTT broker").text(
                "The broker of this machine (the module \"MQTT broker\" must be on); HomeSM reaches it without a password."
                    .to_owned(),
            ),
            Choice::new("other", "Another broker").text("A broker of your own, by its address.".to_owned()),
        ],
    )
}

pub fn broker_step(current: Option<&Broker>) -> Step {
    let host = current.map(|b| b.host.clone());
    let port = current.map_or(1883, |b| b.port);
    let user = current.map(|b| b.user.clone()).filter(|u| !u.is_empty());
    let mut props = json!({
        "host": {"type": "string", "title": "Broker address", "description": "The host name or address of the MQTT broker.", "maxLength": 253},
        "port": {"type": "integer", "title": "Port", "minimum": 1, "maximum": 65535, "default": port},
        "user": {"type": "string", "title": "User name", "description": "Leave empty if the broker needs none.", "maxLength": 256},
        "password": {"type": "string", "title": "Password", "format": "password", "maxLength": 256,
            "description": if current.is_some_and(|b| !b.password.is_empty()) {
                "Leave empty to keep the saved password."
            } else {
                "Leave empty if the broker needs none."
            }},
    });
    if let Some(h) = host {
        props["host"]["default"] = h.into();
    }
    if let Some(u) = user {
        props["user"]["default"] = u.into();
    }
    Step::form(
        "Set the MQTT broker",
        Some("MQTT devices are reached through this broker. HomeSM connects to it to check it before it is saved.".into()),
        json!({"type": "object", "required": ["host", "port"], "properties": props}),
    )
}

pub fn broker_from(input: &Map<String, Value>, current: Option<&Broker>) -> Result<Broker, Vec<String>> {
    let mut problems = Vec::new();
    let entered = input
        .get("host")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    let host = match entered.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        Some(v6) if v6.parse::<std::net::Ipv6Addr>().is_ok() => v6.to_owned(),
        Some(_) => String::new(),
        None if !entered.contains(':') && convert::valid_host(entered) => entered.to_owned(),
        None => String::new(),
    };
    if host.is_empty() {
        problems.push("The broker address must be a host name or an address, without a port".to_string());
    }
    let port = match input.get("port").map_or(Some(1883.0), number) {
        Some(p) if p.fract() == 0.0 && (1.0..=65535.0).contains(&p) => p as u16,
        _ => {
            problems.push("The port must be from 1 to 65535".to_string());
            0
        }
    };
    let text = |k: &str| {
        input
            .get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let user = text("user");
    let mut password = text("password");
    if password.is_empty()
        && let Some(c) = current
        && c.host == host
        && c.user == user
    {
        password = c.password.clone();
    }
    if user.len() > 256 || password.len() > 256 {
        problems.push("The user name and the password are at most 256 characters".to_string());
    }
    if problems.is_empty() {
        Ok(Broker {
            home: false,
            host,
            port,
            user,
            password,
        })
    } else {
        Err(problems)
    }
}

/// An error step: its title and what went wrong. The way back is the
/// app's, whose buttons say how to go on, so the text says nothing of it.
pub fn error_step(title: &str, text: String) -> Step {
    Step::error(title, Some(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_step_says_what_went_wrong_and_nothing_more() {
        let step =
            serde_json::to_value(error_step("Check the address", "It is not a host name.".into())).unwrap();
        assert_eq!(step["text"], "It is not a host name.", "{step}");
    }

    #[test]
    fn a_password_field_says_every_place_its_setting_goes() {
        let text =
            include_str!("../../../contracts/examples/device-descriptions/example-https-plug.device.yaml");
        let said = |text: &str| secret_sent(&crate::desc::parse(text, "test").unwrap().unwrap(), "api_key");
        assert_eq!(
            said(text),
            "Sent only to the address you enter, over HTTPS, in the header X-Api-Key. Leave it empty if none is \
             needed."
        );
        // The same key in a poll's query too: the form says so.
        let also = text.replace("path: /api/state}", "path: \"/api/state?key={api_key}\"}");
        assert_eq!(
            said(&also),
            "Sent only to the address you enter, over HTTPS, in the header X-Api-Key and in the address of a \
             request. Leave it empty if none is needed."
        );
        let bearer = text.replace(
            "auth: header, header: X-Api-Key, key: \"{api_key}\"",
            "auth: bearer, token: \"{api_key}\"",
        );
        assert_eq!(
            said(&bearer),
            "Sent only to the address you enter, over HTTPS, in the sign-in. Leave it empty if none is set."
        );
        // Under the field: the author's explanation first, then the module's
        // sentence, which it never replaces.
        let model = crate::desc::parse(text, "test").unwrap().unwrap();
        assert_eq!(password_text(&model, "api_key"), secret_sent(&model, "api_key"));
        let explained = text.replace(
            "api_key: {type: string, format: password, title: API key}",
            "api_key: {type: string, format: password, title: API key, description: \"On the plug's page, under Security\"}",
        );
        let model = crate::desc::parse(&explained, "test").unwrap().unwrap();
        assert_eq!(
            password_text(&model, "api_key"),
            "On the plug's page, under Security. HomeSM: Sent only to the address you enter, over HTTPS, in the \
             header X-Api-Key. Leave it empty if none is needed."
        );
        let form = form_step(&model, &Settings::new()).form.unwrap();
        assert_eq!(
            form["properties"]["api_key"]["description"],
            password_text(&model, "api_key")
        );
    }

    #[test]
    fn forms_follow_the_settings() {
        let lib = Library::load(None);
        let plug = lib.get("tasmota.plug_with_energy_http").unwrap();
        let step = form_step(plug, &Settings::new());
        let form = step.form.unwrap();
        assert_eq!(form["required"], json!(["host"]));
        assert_eq!(form["properties"]["password"]["format"], "password");
        assert_eq!(form["properties"]["host"]["type"], "string");

        let mut input = Map::new();
        input.insert("host".into(), "plug.local".into());
        let s = settings_from(plug, &input).unwrap();
        assert_eq!(s["host"], "plug.local");
        assert_eq!(s["password"], "");
        input.insert("host".into(), "plug/x".into());
        assert!(settings_from(plug, &input).unwrap_err()[0].contains("host name"));

        let meter = lib.get("eastron.sdm120_modbus").unwrap();
        let mut input = Map::new();
        input.insert("host".into(), "10.0.0.9".into());
        input.insert("unit".into(), json!(300));
        assert!(settings_from(meter, &input).unwrap_err()[0].contains("from 1 to 247"));
        input.insert("unit".into(), json!("7"));
        let s = settings_from(meter, &input).unwrap();
        assert_eq!(s["unit"], json!(7));

        let sensor = lib.get("tasmota.am2301_sensor_mqtt").unwrap();
        let mut input = Map::new();
        input.insert("topic".into(), "kitchen/x".into());
        assert!(settings_from(sensor, &input).unwrap_err()[0].contains("expected form"));
        input.insert("topic".into(), "kitchen_sensor".into());
        assert!(settings_from(sensor, &input).is_ok());
    }

    #[test]
    fn broker_input() {
        let mut input = Map::new();
        input.insert("host".into(), "10.0.0.2".into());
        input.insert("port".into(), json!(1883));
        input.insert("user".into(), "home".into());
        let b = broker_from(&input, None).unwrap();
        assert_eq!(
            (b.host.as_str(), b.port, b.password.as_str()),
            ("10.0.0.2", 1883, "")
        );
        // An empty password keeps the saved one for the same broker and user.
        let saved = Broker {
            home: false,
            password: "secret".into(),
            ..b.clone()
        };
        assert_eq!(broker_from(&input, Some(&saved)).unwrap().password, "secret");
        input.insert("host".into(), "10.0.0.2:1883".into());
        assert!(broker_from(&input, None).is_err());
        let step = broker_step(Some(&saved));
        assert_eq!(step.form.unwrap()["properties"]["host"]["default"], "10.0.0.2");
    }

    #[test]
    fn choices() {
        let mut input = Map::new();
        input.insert("choice".into(), "a.b".into());
        assert_eq!(choice(&input), Some("a.b"));
        let mut input = Map::new();
        input.insert("description".into(), "c.d".into());
        assert_eq!(choice(&input), Some("c.d"));
        assert_eq!(choice(&Map::new()), None);
    }
}
