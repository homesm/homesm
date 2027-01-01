//! LG webOS TVs: the Second Screen Application Protocol (SSAP), JSON over a
//! WebSocket on port 3001 (TLS) or 3000.
//!
//! - **Registering.** After `hello`, the module registers with the
//!   permissions it uses. A TV that does not know the module shows a prompt;
//!   when the person accepts, it answers with a client key, which the module
//!   keeps and sends each time after. A TV that shows the prompt again for a
//!   kept key has forgotten it: the module then stops and asks to add the TV
//!   again, rather than prompting at every connection.
//! - **Pushed changes.** The module subscribes to the power state, the
//!   volume and mute, the app in front, the apps, the inputs and what the
//!   app in front plays; the TV sends each change by itself.
//! - **Requests** (`ssap://…`) answer with `returnValue`.
//! - **Keys** go to the pointer input socket, a second WebSocket whose
//!   address the TV gives (`getPointerInputSocket`), opened at the first key.

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use futures_util::SinkExt;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

use crate::keys;
use crate::link::{Action, Info, Update};
use crate::store::{self, App, Input, Key, MAX_APPS, MAX_INPUTS};
use crate::tls::Expect;
use crate::ws::{self, Fail, Ws};

/// The largest message read from the TV (a list of apps with their icons'
/// addresses); and from the pointer socket.
const MAX_MESSAGE: usize = 1024 * 1024;
const MAX_POINTER: usize = 8 * 1024;
/// The time the TV has to answer one request.
const REQUEST: Duration = Duration::from_secs(5);
/// Messages kept while waiting for an answer, at most.
const STASH: usize = 64;
/// The app that shows the TV's own tuner, and the input this module names after it.
pub const LIVE_TV: &str = "com.webos.app.livetv";
pub const TV_INPUT: &str = "TV";

/// What the module asks the TV to allow.
const PERMISSIONS: &[&str] = &[
    "CONTROL_AUDIO",
    "CONTROL_DISPLAY",
    "CONTROL_INPUT_JOYSTICK",
    "CONTROL_INPUT_MEDIA_PLAYBACK",
    "CONTROL_INPUT_TV",
    "CONTROL_MOUSE_AND_KEYBOARD",
    "CONTROL_POWER",
    "CONTROL_TV_SCREEN",
    "LAUNCH",
    "READ_APP_STATUS",
    "READ_CURRENT_CHANNEL",
    "READ_INPUT_DEVICE_LIST",
    "READ_INSTALLED_APPS",
    "READ_NETWORK_STATE",
    "READ_POWER_STATE",
    "READ_RUNNING_APPS",
    "READ_TV_CHANNEL_LIST",
    "READ_UPDATE_INFO",
];

/// The TV's ports: plain and TLS.
#[derive(Debug, Clone, Copy)]
pub struct Ports {
    pub plain: u16,
    pub tls: u16,
}

impl Default for Ports {
    fn default() -> Self {
        Ports {
            plain: 3000,
            tls: 3001,
        }
    }
}

/// Opens the main socket. A TV added over TLS is reached only over TLS,
/// with its pinned certificate; one added on port 3000 is tried there
/// first, then over TLS (newer software closes port 3000), whose
/// certificate it then learns.
pub async fn open(
    host: &str,
    ports: Ports,
    secure: Option<bool>,
    expect: Expect,
) -> Result<(Ws, bool), Fail> {
    let tls = format!("wss://{host}:{}/", ports.tls);
    let plain = format!("ws://{host}:{}/", ports.plain);
    match secure {
        Some(true) => ws::connect(&tls, Some(expect), MAX_MESSAGE)
            .await
            .map(|w| (w, true)),
        Some(false) => match ws::connect(&plain, None, MAX_MESSAGE).await {
            Ok(w) => Ok((w, false)),
            Err(Fail::Net(_)) => ws::connect(&tls, Some(expect), MAX_MESSAGE)
                .await
                .map(|w| (w, true)),
            Err(e) => Err(e),
        },
        None => match ws::connect(&tls, Some(expect), MAX_MESSAGE).await {
            Ok(w) => Ok((w, true)),
            Err(Fail::Certificate) => Err(Fail::Certificate),
            Err(_) => ws::connect(&plain, None, MAX_MESSAGE).await.map(|w| (w, false)),
        },
    }
}

/// Why registering failed.
#[derive(Debug, PartialEq)]
pub enum RegError {
    /// The person declined on the TV, or it refused.
    Denied(String),
    /// The TV asks the person again: it has forgotten the key.
    Prompted,
    /// No answer, or the connection ended.
    Fail(String),
}

/// Says hello (and reads the answer, when there is one).
pub async fn hello(ws: &mut Ws) -> Result<Value, String> {
    ws::send_json(ws, &json!({"id": "hello", "type": "hello", "payload": {}})).await?;
    let v = tokio::time::timeout(REQUEST, ws::next_json(ws))
        .await
        .map_err(|_| "the TV did not answer".to_owned())??;
    Ok(v["payload"].clone())
}

/// Registers: with a kept `key`, at once; without, after the person
/// accepts the prompt on the TV, within `wait`.
pub async fn register(ws: &mut Ws, key: Option<&Key>, wait: Duration) -> Result<Key, RegError> {
    let mut payload = json!({
        "forcePairing": false,
        "pairingType": "PROMPT",
        "manifest": {"manifestVersion": 1, "appVersion": "1.1", "permissions": PERMISSIONS},
    });
    if let Some(k) = key {
        payload["client-key"] = json!(k.expose());
    }
    ws::send_json(
        ws,
        &json!({"type": "register", "id": "register_0", "payload": payload}),
    )
    .await
    .map_err(RegError::Fail)?;
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let v = match tokio::time::timeout_at(deadline, ws::next_json(ws)).await {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => return Err(RegError::Fail(e)),
            Err(_) => return Err(RegError::Fail("no answer from the TV in time".into())),
        };
        if v["id"] != "register_0" {
            continue;
        }
        match v["type"].as_str() {
            Some("registered") => {
                return match v["payload"]["client-key"].as_str() {
                    Some(k) if !k.is_empty() && k.len() <= 256 => Ok(Key::new(k.to_owned())),
                    _ => Err(RegError::Fail("the TV gave no key".into())),
                };
            }
            Some("error") => {
                return Err(RegError::Denied(
                    v["error"]
                        .as_str()
                        .unwrap_or("refused")
                        .chars()
                        .take(120)
                        .collect(),
                ));
            }
            Some("response") if v["payload"]["pairingType"] == "PROMPT" && key.is_some() => {
                return Err(RegError::Prompted);
            }
            _ => {}
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Sub {
    Power,
    Volume,
    Audio,
    App,
    Apps,
    Inputs,
    Media,
}

const SUBSCRIPTIONS: &[(Sub, &str)] = &[
    (Sub::Power, "com.webos.service.tvpower/power/getPowerState"),
    (Sub::Volume, "audio/getVolume"),
    (Sub::Audio, "audio/getStatus"),
    (Sub::App, "com.webos.applicationManager/getForegroundAppInfo"),
    (Sub::Apps, "com.webos.applicationManager/listLaunchPoints"),
    (Sub::Inputs, "tv/getExternalInputList"),
    (Sub::Media, "com.webos.media/getForegroundAppInfo"),
];

/// A registered connection.
pub struct Link {
    ws: Ws,
    pointer: Option<Ws>,
    /// For the pointer socket: TLS with this pin, or plain.
    pin: Option<String>,
    next: u64,
    subs: HashMap<String, Sub>,
    stash: VecDeque<Value>,
    apps: Vec<App>,
}

impl Link {
    /// Reads what the TV is and subscribes to its changes.
    pub async fn start(ws: Ws, pin: Option<String>) -> Result<(Link, Info), String> {
        let mut l = Link {
            ws,
            pointer: None,
            pin,
            next: 0,
            subs: HashMap::new(),
            stash: VecDeque::new(),
            apps: Vec::new(),
        };
        let mut info = Info {
            maker: Some("LG Electronics".into()),
            ..Default::default()
        };
        if let Ok(v) = l.request_now("system/getSystemInfo", json!({})).await {
            info.model = v["modelName"].as_str().map(store::name);
        }
        if let Ok(v) = l
            .request_now("com.webos.service.update/getCurrentSWInformation", json!({}))
            .await
        {
            let product = v["product_name"].as_str().unwrap_or("webOS");
            info.software = match (v["major_ver"].as_str(), v["minor_ver"].as_str()) {
                (Some(a), Some(b)) => Some(store::name(&format!("{product} ({a}.{b})"))),
                _ => Some(store::name(product)),
            };
        }
        if let Ok(v) = l
            .request_now("com.webos.service.connectionmanager/getinfo", json!({}))
            .await
        {
            for k in ["wiredInfo", "wifiInfo"] {
                if let Some(m) = v[k]["macAddress"].as_str().and_then(store::mac)
                    && !info.macs.contains(&m)
                {
                    info.macs.push(m);
                }
            }
        }
        for (sub, uri) in SUBSCRIPTIONS {
            l.next += 1;
            let id = format!("s{}", l.next);
            l.subs.insert(id.clone(), *sub);
            ws::send_json(
                &mut l.ws,
                &json!({"type": "subscribe", "id": id, "uri": format!("ssap://{uri}")}),
            )
            .await?;
        }
        Ok((l, info))
    }

    /// Sends a request and waits for its answer; what arrives meanwhile is
    /// kept for [`Link::next`].
    async fn request_now(&mut self, uri: &str, payload: Value) -> Result<Value, String> {
        self.next += 1;
        let id = format!("q{}", self.next);
        ws::send_json(
            &mut self.ws,
            &json!({"type": "request", "id": id, "uri": format!("ssap://{uri}"), "payload": payload}),
        )
        .await?;
        let deadline = tokio::time::Instant::now() + REQUEST;
        loop {
            let v = tokio::time::timeout_at(deadline, ws::next_json(&mut self.ws))
                .await
                .map_err(|_| format!("{uri}: no answer"))??;
            if v["id"] == id.as_str() {
                return match (v["type"].as_str(), v["payload"]["returnValue"].as_bool()) {
                    (Some("response"), Some(false)) | (Some("error"), _) => Err(error_text(&v)),
                    _ => Ok(v["payload"].clone()),
                };
            }
            if self.stash.len() >= STASH {
                self.stash.pop_front();
            }
            self.stash.push_back(v);
        }
    }

    /// The next things the TV reported. Cancel-safe.
    pub async fn next(&mut self) -> Result<Vec<Update>, String> {
        loop {
            let v = match self.stash.pop_front() {
                Some(v) => v,
                None => ws::next_json(&mut self.ws).await?,
            };
            let u = self.read(&v);
            if !u.is_empty() {
                return Ok(u);
            }
        }
    }

    fn read(&mut self, v: &Value) -> Vec<Update> {
        let id = v["id"].as_str().unwrap_or_default();
        let ok = v["type"] == "response";
        let p = &v["payload"];
        if let Some(n) = id.strip_prefix('c').and_then(|n| n.parse::<u64>().ok()) {
            let r = if ok && p["returnValue"].as_bool() != Some(false) {
                Ok(())
            } else {
                Err(error_text(v))
            };
            return vec![Update::Done(n, r)];
        }
        let Some(sub) = self.subs.get(id).copied() else {
            return Vec::new();
        };
        if !ok {
            tracing::debug!("a subscription is refused: {}", error_text(v));
            return Vec::new();
        }
        match sub {
            Sub::Power => power(p).map(Update::Power).into_iter().collect(),
            Sub::Volume | Sub::Audio => {
                let s = if p["volumeStatus"].is_object() {
                    &p["volumeStatus"]
                } else {
                    p
                };
                let mut out = Vec::new();
                if let Some(v) = s["volume"].as_f64().filter(|v| (0.0..=100.0).contains(v)) {
                    out.push(Update::Volume(v));
                }
                if let Some(m) = ["muteStatus", "muted", "mute"]
                    .iter()
                    .find_map(|k| s[*k].as_bool())
                {
                    out.push(Update::Muted(m));
                }
                out
            }
            Sub::App => vec![Update::App(
                p["appId"].as_str().filter(|a| !a.is_empty()).map(str::to_owned),
            )],
            Sub::Apps => {
                if let Some(list) = p["launchPoints"].as_array() {
                    self.apps = list.iter().filter_map(app).take(MAX_APPS).collect();
                } else if let Some(change) = p["change"].as_str() {
                    let id = p["id"].as_str().unwrap_or_default();
                    self.apps.retain(|a| a.id != id);
                    if change != "removed"
                        && let Some(a) = app(p)
                        && self.apps.len() < MAX_APPS
                    {
                        self.apps.push(a);
                    }
                } else {
                    return Vec::new();
                }
                vec![Update::Apps(self.apps.clone())]
            }
            Sub::Inputs => {
                let mut inputs = vec![Input {
                    id: TV_INPUT.into(),
                    label: TV_INPUT.into(),
                    app: LIVE_TV.into(),
                }];
                for d in p["devices"].as_array().into_iter().flatten() {
                    let (Some(id), Some(app)) = (d["id"].as_str(), d["appId"].as_str()) else {
                        continue;
                    };
                    let label = store::name(d["label"].as_str().unwrap_or(id));
                    if inputs.len() < MAX_INPUTS && !inputs.iter().any(|i| i.label == label) {
                        inputs.push(Input {
                            id: id.to_owned(),
                            label,
                            app: app.to_owned(),
                        });
                    }
                }
                vec![Update::Inputs(inputs)]
            }
            Sub::Media => {
                let list = p["foregroundAppInfo"].as_array().cloned().unwrap_or_default();
                let any = |s: &str| list.iter().any(|x| x["playState"] == s);
                vec![Update::Media(if any("playing") {
                    "playing"
                } else if any("paused") {
                    "paused"
                } else {
                    "stopped"
                })]
            }
        }
    }

    /// Sends an action; the number its answer will carry, when the TV answers.
    pub async fn send(&mut self, n: u64, a: &Action) -> Result<Option<u64>, String> {
        let (uri, payload) = match a {
            Action::Key(k) => {
                let name = keys::webos(k).ok_or_else(|| format!("the TV has no key {k}"))?;
                self.button(name).await?;
                return Ok(None);
            }
            Action::PowerOff => ("system/turnOff", json!({})),
            Action::PowerOn => ("system/turnOn", json!({})),
            Action::SetVolume(v) => ("audio/setVolume", json!({"volume": v.round() as i64})),
            Action::Mute(m) => ("audio/setMute", json!({"mute": m})),
            Action::Launch(app) => ("system.launcher/launch", json!({"id": app.id})),
            Action::Input(i) if i.app == LIVE_TV => ("system.launcher/launch", json!({"id": LIVE_TV})),
            Action::Input(i) => ("tv/switchInput", json!({"inputId": i.id})),
            Action::Play => ("media.controls/play", json!({})),
            Action::Pause => ("media.controls/pause", json!({})),
            Action::Stop => ("media.controls/stop", json!({})),
            Action::VolumeSteps(_) => return Err("not on this TV".into()),
        };
        ws::send_json(
            &mut self.ws,
            &json!({"type": "request", "id": format!("c{n}"), "uri": format!("ssap://{uri}"), "payload": payload}),
        )
        .await?;
        Ok(Some(n))
    }

    /// Presses a button on the pointer socket, opened when needed; once
    /// more on a new socket when sending fails.
    async fn button(&mut self, name: &str) -> Result<(), String> {
        let text = format!("type:button\nname:{name}\n\n");
        for _ in 0..2 {
            if self.pointer.is_none() {
                let v = self
                    .request_now("com.webos.service.networkinput/getPointerInputSocket", json!({}))
                    .await?;
                let path = v["socketPath"]
                    .as_str()
                    .filter(|p| p.len() <= 512)
                    .ok_or("the TV gave no pointer socket")?;
                let expect = self.pin.clone().map(Expect::Pin);
                let p = ws::connect(path, expect, MAX_POINTER)
                    .await
                    .map_err(|e| format!("the pointer socket: {e}"))?;
                self.pointer = Some(p);
            }
            if let Some(p) = self.pointer.as_mut()
                && p.send(Message::text(text.clone())).await.is_ok()
            {
                return Ok(());
            }
            self.pointer = None;
        }
        Err("the pointer socket failed".into())
    }

    pub async fn close(mut self) {
        let _ = self.ws.close(None).await;
        if let Some(mut p) = self.pointer.take() {
            let _ = p.close(None).await;
        }
    }
}

/// On or in standby, from the power state. Off: `Active Standby`,
/// `Suspend`, `Power Off`, and a request to go there; on: `Active`,
/// `Screen Off` and anything else.
fn power(p: &Value) -> Option<bool> {
    let state = p["state"].as_str()?;
    let processing = p["processing"].as_str().unwrap_or_default();
    let off = matches!(state, "Active Standby" | "Suspend" | "Power Off")
        || processing.contains("Power Off")
        || processing.contains("Suspend");
    Some(!off)
}

fn app(v: &Value) -> Option<App> {
    let id = v["id"].as_str().filter(|i| !i.is_empty() && i.len() <= 128)?;
    let title = store::name(v["title"].as_str().unwrap_or(id));
    Some(App {
        id: id.to_owned(),
        name: if title.is_empty() { id.to_owned() } else { title },
        kind: None,
    })
}

fn error_text(v: &Value) -> String {
    v["error"]
        .as_str()
        .or_else(|| v["payload"]["errorText"].as_str())
        .unwrap_or("the TV refused it")
        .chars()
        .take(160)
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn broken_answers_end_nothing() {
        let seeds = [
            r#"{"type":"error","id":"c1","error":"404 no such service","payload":{"state":"Active Standby","processing":"Request Power Off"}}"#,
            r#"{"id":"com.webos.app.hdmi1","title":"HDMI €","payload":{"errorText":"denied"}}"#,
        ];
        crate::broken_tests::broken::json("webOS answer", &seeds, 20_000, |t| {
            let v: Value = serde_json::from_str(t).unwrap();
            power(&v["payload"]);
            app(&v);
            error_text(&v);
        });
    }

    #[test]
    fn power_states() {
        assert_eq!(power(&json!({"state": "Active"})), Some(true));
        assert_eq!(power(&json!({"state": "Screen Off"})), Some(true));
        assert_eq!(power(&json!({"state": "Active Standby"})), Some(false));
        assert_eq!(
            power(&json!({"state": "Active", "processing": "Request Power Off"})),
            Some(false)
        );
        assert_eq!(power(&json!({"returnValue": true})), None);
    }

    #[test]
    fn apps_are_read() {
        let a = app(&json!({"id": "netflix", "title": "Netflix", "icon": "http://x"})).unwrap();
        assert_eq!((a.id.as_str(), a.name.as_str()), ("netflix", "Netflix"));
        assert_eq!(app(&json!({"id": "x.y"})).unwrap().name, "x.y");
        assert!(app(&json!({"title": "No id"})).is_none());
        assert_eq!(
            error_text(&json!({"type": "error", "error": "404 no such service or method"})),
            "404 no such service or method"
        );
    }
}
