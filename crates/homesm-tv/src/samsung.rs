//! Samsung Tizen TVs (2016 on): the remote-control WebSocket, and the
//! device information on port 8001.
//!
//! - **Device information:** `GET http://<tv>:8001/api/v2/` answers its
//!   name, model, network address, whether it takes a token
//!   (`TokenAuthSupport`) and, on newer models, its `PowerState` (`on` or
//!   `standby`).
//! - **Pairing:** a TV that takes tokens is opened at
//!   `wss://<tv>:8002/api/v2/channels/samsung.remote.control?name=<base64>`;
//!   it asks the person to allow the remote, and answers
//!   `ms.channel.connect` with a token, which the module keeps and sends
//!   (`&token=`) each time after. One without tokens is opened on port 8001
//!   without TLS.
//! - **Keys** are `ms.remote.control` messages (`Click`, or `Press` and
//!   `Release`); **apps** are listed (`ed.installedApp.get`) and opened
//!   (`ed.apps.launch`) through `ms.channel.emit`.
//!
//! The TV pushes nothing about its own state on this socket: its power
//! state is read from the device information on a timer (`tv.rs`).

use std::collections::VecDeque;
use std::time::Duration;

use base64::Engine;
use serde_json::{Value, json};

use crate::http;
use crate::keys;
use crate::link::{Action, Update};
use crate::store::{self, App, Key, MAX_APPS};
use crate::tls::Expect;
use crate::ws::{self, Fail, Ws};

/// The name the TV shows for this remote.
pub const NAME: &str = "HomeSM";
/// The largest message read (the list of apps).
const MAX_MESSAGE: usize = 256 * 1024;
/// The largest device information read.
const MAX_INFO: usize = 16 * 1024;
/// How long the power key is held to switch a Frame TV off (a short press
/// puts it in art mode).
pub const FRAME_HOLD: Duration = Duration::from_secs(3);
/// Opened apps waiting for the TV's answer, at most.
const LAUNCHES: usize = 8;

#[derive(Debug, Clone, Copy)]
pub struct Ports {
    /// The device information, and the remote without TLS.
    pub rest: u16,
    pub tls: u16,
}

impl Default for Ports {
    fn default() -> Self {
        Ports {
            rest: 8001,
            tls: 8002,
        }
    }
}

/// What the device information says.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Info {
    pub name: String,
    pub model: String,
    pub mac: Option<String>,
    /// From `PowerState`, on models that have it.
    pub power: Option<bool>,
    pub token_auth: bool,
    pub udn: Option<String>,
    pub frame: bool,
}

/// Reads the device information.
pub async fn info(host: &str, ports: Ports) -> Result<Info, String> {
    let body = http::get(host, ports.rest, "/api/v2/", MAX_INFO)
        .await
        .map_err(|e| format!("its device information cannot be read: {e}"))?;
    let v: Value =
        serde_json::from_slice(&body).map_err(|_| "it answered, but not as a Samsung TV".to_owned())?;
    parse_info(&v).ok_or_else(|| "it answered, but not as a Samsung TV".into())
}

fn parse_info(v: &Value) -> Option<Info> {
    let d = v.get("device").filter(|d| d.is_object())?;
    let s = |k: &str| d[k].as_str().unwrap_or_default();
    let name = store::name(s("name").trim_start_matches("[TV]"));
    Some(Info {
        name: if name.is_empty() {
            store::name(v["name"].as_str().unwrap_or("Samsung TV"))
        } else {
            name
        },
        model: store::name(s("modelName")),
        mac: store::mac(s("wifiMac")),
        power: match s("PowerState") {
            "on" => Some(true),
            "" => None,
            _ => Some(false),
        },
        token_auth: s("TokenAuthSupport") == "true",
        udn: [s("udn"), s("id"), v["id"].as_str().unwrap_or_default()]
            .into_iter()
            .find(|u| u.starts_with("uuid:") && u.len() <= 64)
            .map(str::to_owned),
        frame: s("FrameTVSupport") == "true",
    })
}

/// Why opening the remote failed.
#[derive(Debug)]
pub enum OpenError {
    Fail(Fail),
    /// The person declined on the TV, or the TV refused the token.
    Denied,
    /// The TV asked the person, who did not answer in time.
    NoAnswer,
}

fn url(host: &str, ports: Ports, secure: bool, token: Option<&Key>) -> String {
    let name = base64::engine::general_purpose::STANDARD.encode(NAME);
    let path = format!("/api/v2/channels/samsung.remote.control?name={name}");
    match (secure, token) {
        (true, Some(t)) => format!("wss://{host}:{}{path}&token={}", ports.tls, t.expose()),
        (true, None) => format!("wss://{host}:{}{path}", ports.tls),
        (false, _) => format!("ws://{host}:{}{path}", ports.rest),
    }
}

/// An open remote.
pub struct Link {
    ws: Ws,
    launches: VecDeque<u64>,
}

/// Opens the remote, waiting up to `wait` for the TV (and the person) to
/// allow it; a new token when the TV gave one.
pub async fn open(
    host: &str,
    ports: Ports,
    secure: bool,
    token: Option<&Key>,
    expect: Expect,
    wait: Duration,
) -> Result<(Link, Option<Key>), OpenError> {
    let u = url(host, ports, secure, token);
    let mut ws = ws::connect(&u, secure.then_some(expect), MAX_MESSAGE)
        .await
        .map_err(OpenError::Fail)?;
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let v = match tokio::time::timeout_at(deadline, ws::next_json(&mut ws)).await {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => return Err(OpenError::Fail(Fail::Protocol(e))),
            Err(_) => return Err(OpenError::NoAnswer),
        };
        match v["event"].as_str() {
            Some("ms.channel.connect") => {
                let key = match &v["data"]["token"] {
                    Value::String(s) => Some(s.clone()),
                    Value::Number(n) => Some(n.to_string()),
                    _ => None,
                }
                .filter(|t| !t.is_empty() && t.len() <= 64 && t.bytes().all(|b| b.is_ascii_alphanumeric()))
                .map(Key::new);
                return Ok((
                    Link {
                        ws,
                        launches: VecDeque::new(),
                    },
                    key,
                ));
            }
            Some("ms.channel.unauthorized") => return Err(OpenError::Denied),
            Some("ms.channel.timeOut") => return Err(OpenError::NoAnswer),
            _ => {}
        }
    }
}

impl Link {
    /// Asks for the list of apps; it arrives through [`Link::next`].
    pub async fn ask_apps(&mut self) -> Result<(), String> {
        ws::send_json(
            &mut self.ws,
            &json!({"method": "ms.channel.emit", "params": {"event": "ed.installedApp.get", "to": "host"}}),
        )
        .await
    }

    /// The next things the TV said. Cancel-safe.
    pub async fn next(&mut self) -> Result<Vec<Update>, String> {
        loop {
            let v = ws::next_json(&mut self.ws).await?;
            match v["event"].as_str() {
                Some("ed.installedApp.get") => {
                    let apps: Vec<App> = v["data"]["data"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(app)
                        .take(MAX_APPS)
                        .collect();
                    return Ok(vec![Update::Apps(apps)]);
                }
                Some("ed.apps.launch") => {
                    if let Some(n) = self.launches.pop_front() {
                        let ok = v["data"] == 200 || v["data"] == true || v["data"].is_null();
                        let r = if ok {
                            Ok(())
                        } else {
                            Err("the TV did not open it".into())
                        };
                        return Ok(vec![Update::Done(n, r)]);
                    }
                }
                Some("ms.error") => {
                    if let Some(n) = self.launches.pop_front() {
                        let why = v["data"]["message"].as_str().unwrap_or("the TV refused it");
                        return Ok(vec![Update::Done(n, Err(why.chars().take(120).collect()))]);
                    }
                }
                _ => {}
            }
        }
    }

    async fn key(&mut self, cmd: &str, name: &str) -> Result<(), String> {
        ws::send_json(
            &mut self.ws,
            &json!({"method": "ms.remote.control", "params": {
                "Cmd": cmd, "DataOfCmd": name, "Option": "false", "TypeOfRemote": "SendRemoteKey"
            }}),
        )
        .await
    }

    /// Sends an action; the number its answer will carry, when the TV answers.
    pub async fn send(&mut self, n: u64, a: &Action, frame: bool) -> Result<Option<u64>, String> {
        match a {
            Action::Key(k) => {
                let name = keys::samsung(k).ok_or_else(|| format!("the TV has no key {k}"))?;
                self.key("Click", name).await?;
            }
            Action::PowerOff if frame => {
                self.key("Press", "KEY_POWER").await?;
                tokio::time::sleep(FRAME_HOLD).await;
                self.key("Release", "KEY_POWER").await?;
            }
            Action::PowerOff | Action::PowerOn => self.key("Click", "KEY_POWER").await?,
            Action::Launch(app) => {
                if self.launches.len() >= LAUNCHES {
                    self.launches.pop_front();
                }
                let action = if app.kind == Some(4) {
                    "NATIVE_LAUNCH"
                } else {
                    "DEEP_LINK"
                };
                ws::send_json(
                    &mut self.ws,
                    &json!({"method": "ms.channel.emit", "params": {
                        "event": "ed.apps.launch", "to": "host",
                        "data": {"appId": app.id, "action_type": action}
                    }}),
                )
                .await?;
                self.launches.push_back(n);
                return Ok(Some(n));
            }
            _ => return Err("not on this TV".into()),
        }
        Ok(None)
    }

    pub async fn close(mut self) {
        let _ = self.ws.close(None).await;
    }
}

fn app(v: &Value) -> Option<App> {
    let id = v["appId"].as_str().filter(|i| !i.is_empty() && i.len() <= 128)?;
    let name = store::name(v["name"].as_str().unwrap_or(id));
    Some(App {
        id: id.to_owned(),
        name: if name.is_empty() { id.to_owned() } else { name },
        kind: v["app_type"].as_u64().and_then(|t| u8::try_from(t).ok()),
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn broken_answers_end_nothing() {
        let seed = r#"{"device":{"FrameTVSupport":"true","TokenAuthSupport":"true","modelName":"UE55","name":"[TV] Büro €",
            "wifiMac":"aa:bb:cc:dd:ee:ff","PowerState":"on"},"appId":"111299001912","app_type":2,"name":"YouTube"}"#;
        crate::broken_tests::broken::json("Samsung's answer", &[seed], 20_000, |t| {
            let v: Value = serde_json::from_str(t).unwrap();
            parse_info(&v);
            app(&v);
        });
    }

    #[test]
    fn device_information() {
        let v = json!({
            "device": {
                "FrameTVSupport": "false", "PowerState": "on", "TokenAuthSupport": "true",
                "id": "uuid:2b0d1c3a-0f52-4c8e-9d1e-6a4b2e7f9c10", "modelName": "QE55Q80TATXZG",
                "name": "[TV] Samsung Q80 Series (55)", "wifiMac": "64:1C:B0:12:34:56", "type": "Samsung SmartTV"
            },
            "id": "uuid:2b0d1c3a-0f52-4c8e-9d1e-6a4b2e7f9c10", "name": "[TV] Samsung Q80 Series (55)",
            "type": "Samsung SmartTV", "version": "2.0.25"
        });
        let i = parse_info(&v).unwrap();
        assert_eq!(i.name, "Samsung Q80 Series (55)");
        assert_eq!(i.model, "QE55Q80TATXZG");
        assert_eq!(i.mac.as_deref(), Some("64:1c:b0:12:34:56"));
        assert_eq!(i.power, Some(true));
        assert!(i.token_auth && !i.frame);
        assert_eq!(
            i.udn.as_deref(),
            Some("uuid:2b0d1c3a-0f52-4c8e-9d1e-6a4b2e7f9c10")
        );
        assert!(parse_info(&json!({"name": "x"})).is_none());
        let mut v = v;
        v["device"]["PowerState"] = json!("standby");
        assert_eq!(parse_info(&v).unwrap().power, Some(false));
    }

    #[test]
    fn addresses_and_apps() {
        let p = Ports::default();
        assert_eq!(
            url("10.0.0.5", p, true, Some(&Key::new("12345678".into()))),
            "wss://10.0.0.5:8002/api/v2/channels/samsung.remote.control?name=SG9tZVNN&token=12345678"
        );
        assert!(url("10.0.0.5", p, false, None).starts_with("ws://10.0.0.5:8001/"));
        let a = app(&json!({"appId": "3201907018807", "app_type": 2, "name": "Netflix"})).unwrap();
        assert_eq!((a.name.as_str(), a.kind), ("Netflix", Some(2)));
    }
}
