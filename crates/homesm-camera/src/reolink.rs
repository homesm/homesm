//! Reolink's HTTP API: JSON commands posted to `/cgi-bin/api.cgi`, each a
//! list of `{"cmd", "action", "param"}` answered by a list of `{"cmd",
//! "code", "value"}` or `{"cmd", "code", "error": {"rspCode", "detail"}}`
//! in the same order.
//!
//! - **The login** (`Login` with the user name and password) gives a token
//!   that later commands carry as `token=` in the query, for its lease
//!   (usually an hour). The module logs in when it needs the camera and
//!   its token has less than five minutes left, keeps one token per camera
//!   (a camera allows only a few sessions), and logs out with it when it
//!   stops. A camera that says "please login first" (`rspCode` -6) is
//!   logged in to again, once.
//! - **What it is and can do:** `GetDevInfo`, `GetLocalLink` (its MAC
//!   address), `GetNetPort` (whether RTSP and ONVIF are on, and their
//!   ports), `GetAbility`, `GetMdState`, `GetAiState` and `GetEvents` (what
//!   it detects now, and which detections it has), in one request.
//! - **Its spotlight:** `GetWhiteLed`, `SetWhiteLed` (`state`, `bright`
//!   0–100). **Its siren:** `AudioAlarmPlay`, sounding by hand
//!   (`alarm_mode` "manul", `manual_switch` 1) until switched off (0).
//! - **A still picture:** `GET` with `cmd=Snap&channel=0`, answered with the
//!   JPEG itself.

use std::time::Duration;

use bytes::Bytes;
use serde_json::{Value, json};
use tokio::time::Instant;

use crate::http::{self, Call};
use crate::onvif::Detection;
use crate::tls::Expect;
use crate::url::{self, Url};

/// The largest answer read (`GetAbility` is the largest).
pub const MAX_ANSWER: usize = 256 * 1024;
/// A token is renewed when less than this is left of its lease.
const LEASE_MARGIN: Duration = Duration::from_secs(300);

#[derive(Debug)]
pub enum ReoError {
    /// The camera could not be reached, or did not answer in time.
    Net(std::io::Error),
    /// The camera refused the user name or password, or locked the account.
    Login(String),
    /// The camera refused a command.
    Refused { cmd: String, code: i64, detail: String },
    /// Not an answer of Reolink's API.
    Bad(String),
}

impl std::fmt::Display for ReoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReoError::Net(e) => write!(f, "{e}"),
            ReoError::Login(d) => write!(f, "the camera refused the login ({d})"),
            ReoError::Refused { cmd, code, detail } => {
                write!(f, "the camera refused {cmd}: {detail} ({code})")
            }
            ReoError::Bad(s) => write!(f, "{s}"),
        }
    }
}

/// One camera's API, with its token.
pub struct Reolink {
    pub base: Url,
    pub expect: Option<Expect>,
    user: String,
    password: String,
    token: Option<(String, Instant)>,
}

impl std::fmt::Debug for Reolink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Neither the password nor the token is written anywhere.
        f.debug_struct("Reolink")
            .field("base", &self.base)
            .field("user", &self.user)
            .finish_non_exhaustive()
    }
}

/// Ports and whether they are on, from `GetNetPort`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ports {
    pub rtsp: u16,
    pub rtsp_on: bool,
    pub onvif: u16,
    pub onvif_on: bool,
    /// The whole `NetPort` object, sent back with ports turned on.
    pub raw: Value,
}

/// What a camera is and can do.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct About {
    pub model: String,
    pub name: String,
    pub serial: String,
    pub software: String,
    pub hardware: String,
    pub mac: Option<String>,
    /// A recorder or a hub with cameras behind it, not a camera.
    pub recorder: bool,
    pub ports: Ports,
    pub spotlight: bool,
    pub siren: bool,
    pub doorbell: bool,
    /// The detections it reports, and the state of each now.
    pub detects: Vec<(Detection, Option<bool>)>,
    /// The main stream is H.265.
    pub h265: bool,
    /// The camera tells its own stream addresses (`GetRtspUrl`).
    pub tells_streams: bool,
}

impl Reolink {
    pub fn new(base: Url, expect: Option<Expect>, user: &str, password: &str) -> Reolink {
        Reolink {
            base,
            expect,
            user: user.to_owned(),
            password: password.to_owned(),
            token: None,
        }
    }

    fn url(&self, cmd: &str, token: &str) -> Url {
        Url {
            path: format!("/cgi-bin/api.cgi?cmd={cmd}&token={token}"),
            ..self.base.clone()
        }
    }

    async fn post(&self, url: &Url, body: &Value) -> Result<Value, ReoError> {
        let call = Call {
            method: "POST",
            url,
            expect: self.expect.as_ref(),
            headers: vec![("content-type", "application/json".into())],
            body: Bytes::from(body.to_string()),
            limit: MAX_ANSWER,
            total: http::TOTAL,
        };
        let a = http::exchange(&call, None).await.map_err(ReoError::Net)?;
        let text = a.text();
        if text.contains("please login first") {
            return Err(ReoError::Refused {
                cmd: String::new(),
                code: -6,
                detail: "please login first".into(),
            });
        }
        if !(200..300).contains(&a.status) {
            return Err(ReoError::Bad(format!("HTTP {}", a.status)));
        }
        serde_json::from_str(&text).map_err(|_| ReoError::Bad("not an answer of Reolink's API".into()))
    }

    /// Logs in, keeping the token.
    pub async fn login(&mut self) -> Result<(), ReoError> {
        let body = json!([{ "cmd": "Login", "action": 0, "param": { "User": {
            "Version": "0", "userName": self.user, "password": self.password } } }]);
        let v = self.post(&self.url("Login", "null"), &body).await?;
        let first = v
            .get(0)
            .ok_or_else(|| ReoError::Bad("not an answer of Reolink's API".into()))?;
        if first["cmd"] != "Login" {
            return Err(ReoError::Bad("not an answer of Reolink's API".into()));
        }
        if first["code"].as_i64() != Some(0) {
            let detail = first["error"]["detail"].as_str().unwrap_or("refused").to_owned();
            return Err(ReoError::Login(cut(&detail)));
        }
        let t = &first["value"]["Token"];
        let name = t["name"]
            .as_str()
            .filter(|n| !n.is_empty() && n.len() <= 64 && n.chars().all(|c| c.is_ascii_alphanumeric()))
            .ok_or_else(|| ReoError::Bad("the login gave no token".into()))?;
        let lease = t["leaseTime"].as_f64().unwrap_or(3600.0).clamp(60.0, 86_400.0);
        self.token = Some((name.to_owned(), Instant::now() + Duration::from_secs_f64(lease)));
        Ok(())
    }

    async fn token(&mut self) -> Result<String, ReoError> {
        match &self.token {
            Some((t, until)) if *until > Instant::now() + LEASE_MARGIN => Ok(t.clone()),
            _ => {
                self.login().await?;
                self.token
                    .as_ref()
                    .map(|(t, _)| t.clone())
                    .ok_or_else(|| ReoError::Bad("no token".into()))
            }
        }
    }

    /// Sends `cmds` in one request and returns each answer's `value`, or the
    /// command's error. A refusal of the token is answered by one new login.
    pub async fn call(&mut self, cmds: &[Value]) -> Result<Vec<Result<Value, ReoError>>, ReoError> {
        let first = cmds
            .first()
            .and_then(|c| c["cmd"].as_str())
            .unwrap_or("GetDevInfo")
            .to_owned();
        let body = Value::Array(cmds.to_vec());
        let mut again = true;
        loop {
            let token = self.token().await?;
            let r = self.post(&self.url(&first, &token), &body).await;
            let expired = match &r {
                Err(ReoError::Refused { code: -6, .. }) => true,
                Ok(v) => v
                    .as_array()
                    .is_some_and(|a| a.iter().any(|x| x["error"]["rspCode"].as_i64() == Some(-6))),
                Err(_) => false,
            };
            if expired && again {
                again = false;
                self.token = None;
                continue;
            }
            let v = r?;
            let list = v
                .as_array()
                .ok_or_else(|| ReoError::Bad("not an answer of Reolink's API".into()))?;
            return Ok(cmds
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    let cmd = c["cmd"].as_str().unwrap_or_default().to_owned();
                    match list.get(i) {
                        Some(a) if a["code"].as_i64() == Some(0) => Ok(a["value"].clone()),
                        Some(a) => Err(ReoError::Refused {
                            cmd,
                            code: a["error"]["rspCode"].as_i64().unwrap_or(0),
                            detail: cut(a["error"]["detail"].as_str().unwrap_or("refused")),
                        }),
                        None => Err(ReoError::Bad(format!("no answer to {cmd}"))),
                    }
                })
                .collect());
        }
    }

    /// One command; a setting must also answer `rspCode` 200.
    pub async fn one(&mut self, cmd: Value) -> Result<Value, ReoError> {
        let name = cmd["cmd"].as_str().unwrap_or_default().to_owned();
        let v = self
            .call(&[cmd])
            .await?
            .pop()
            .ok_or_else(|| ReoError::Bad(format!("no answer to {name}")))??;
        if name.starts_with("Set") || name == "AudioAlarmPlay" {
            match v["rspCode"].as_i64() {
                Some(200) | None => {}
                Some(code) => {
                    return Err(ReoError::Refused {
                        cmd: name,
                        code,
                        detail: "not set".into(),
                    });
                }
            }
        }
        Ok(v)
    }

    pub async fn logout(&mut self) {
        let Some((token, _)) = self.token.take() else {
            return;
        };
        let body = json!([{ "cmd": "Logout", "action": 0, "param": {} }]);
        if let Err(e) = self.post(&self.url("Logout", &token), &body).await {
            tracing::debug!("logging out of {}: {e}", self.base.host);
        }
    }

    /// What the camera is and can do, and what it detects now.
    pub async fn about(&mut self) -> Result<About, ReoError> {
        let ch = json!({ "channel": 0 });
        let cmds = [
            json!({ "cmd": "GetDevInfo", "action": 0, "param": {} }),
            json!({ "cmd": "GetLocalLink", "action": 0, "param": {} }),
            json!({ "cmd": "GetNetPort", "action": 0, "param": {} }),
            json!({ "cmd": "GetAbility", "action": 0, "param": { "User": { "userName": self.user } } }),
            json!({ "cmd": "GetMdState", "action": 0, "param": ch }),
            json!({ "cmd": "GetAiState", "action": 0, "param": ch }),
            json!({ "cmd": "GetEvents", "action": 0, "param": ch }),
        ];
        let mut r = self.call(&cmds).await?.into_iter();
        let mut next = || r.next().unwrap_or_else(|| Err(ReoError::Bad("missing".into())));
        let dev = next()?;
        let link = next().ok();
        let port = next().ok();
        let ability = next().ok();
        let md = next().ok();
        let ai = next().ok();
        let events = next().ok();
        Ok(about(
            &dev,
            link.as_ref(),
            port.as_ref(),
            ability.as_ref(),
            md.as_ref(),
            ai.as_ref(),
            events.as_ref(),
        ))
    }

    /// The camera's own stream addresses, without the login, on the host it
    /// was added with.
    pub async fn rtsp_urls(&mut self) -> Result<(Option<String>, Option<String>), ReoError> {
        let v = self
            .one(json!({ "cmd": "GetRtspUrl", "action": 0, "param": { "channel": 0 } }))
            .await?;
        let get = |k: &str| {
            v["rtspUrl"][k]
                .as_str()
                .and_then(url::rtsp_without_login)
                .map(|u| url::rtsp_on_host(&u, &self.base.host))
        };
        Ok((get("mainStream"), get("subStream")))
    }

    /// The spotlight: on, and its brightness.
    pub async fn white_led(&mut self) -> Result<(bool, Option<f64>), ReoError> {
        let v = self
            .one(json!({ "cmd": "GetWhiteLed", "action": 0, "param": { "channel": 0 } }))
            .await?;
        let w = &v["WhiteLed"];
        let on = w["state"]
            .as_i64()
            .ok_or_else(|| ReoError::Bad("GetWhiteLed has no state".into()))?
            == 1;
        Ok((on, w["bright"].as_f64().filter(|b| (0.0..=100.0).contains(b))))
    }

    pub async fn set_white_led(&mut self, on: bool, bright: Option<u8>) -> Result<(), ReoError> {
        let mut w = json!({ "channel": 0, "state": u8::from(on) });
        if let Some(b) = bright {
            w["bright"] = json!(b);
        }
        self.one(json!({ "cmd": "SetWhiteLed", "param": { "WhiteLed": w } }))
            .await
            .map(|_| ())
    }

    pub async fn siren(&mut self, on: bool) -> Result<(), ReoError> {
        self.one(json!({ "cmd": "AudioAlarmPlay", "action": 0, "param": {
            "alarm_mode": "manul", "manual_switch": u8::from(on), "channel": 0 } }))
            .await
            .map(|_| ())
    }

    /// A still picture of the main stream (`Snap`): the JPEG the camera
    /// answers. A refusal of the token is answered by one new login.
    pub async fn snap(&mut self) -> Result<Bytes, ReoError> {
        let mut again = true;
        loop {
            let token = self.token().await?;
            let url = Url {
                path: format!(
                    "/cgi-bin/api.cgi?cmd=Snap&channel=0&rs={}&token={token}",
                    homesm_base::ids::random(16)
                ),
                ..self.base.clone()
            };
            let call = Call {
                method: "GET",
                url: &url,
                expect: self.expect.as_ref(),
                headers: Vec::new(),
                body: Bytes::new(),
                limit: homesm_modkit::pictures::MAX_PICTURE,
                total: http::TOTAL,
            };
            let a = http::exchange(&call, None).await.map_err(too_large)?;
            if a.status == 200 && homesm_modkit::pictures::is_jpeg(&a.body) {
                return Ok(a.body);
            }
            let text = a.text();
            if text.contains("please login first") && again {
                again = false;
                self.token = None;
                continue;
            }
            let v: Option<Value> = serde_json::from_str(&text).ok();
            if let Some(e) = v.as_ref().and_then(|v| v.get(0)).map(|x| &x["error"])
                && e.is_object()
            {
                return Err(ReoError::Refused {
                    cmd: "Snap".into(),
                    code: e["rspCode"].as_i64().unwrap_or(0),
                    detail: cut(e["detail"].as_str().unwrap_or("refused")),
                });
            }
            return Err(ReoError::Bad(format!(
                "the camera answered no JPEG picture (HTTP {})",
                a.status
            )));
        }
    }

    /// Turns RTSP and ONVIF on, keeping every other port as it is.
    pub async fn turn_on_ports(&mut self, raw: &Value) -> Result<(), ReoError> {
        let mut p = raw.clone();
        if !p.is_object() {
            return Err(ReoError::Bad("the camera's ports are not known".into()));
        }
        p["rtspEnable"] = json!(1);
        p["onvifEnable"] = json!(1);
        self.one(json!({ "cmd": "SetNetPort", "action": 0, "param": { "NetPort": p } }))
            .await
            .map(|_| ())
    }
}

/// A picture over the size limit is no sign that the camera went away.
fn too_large(e: std::io::Error) -> ReoError {
    if e.kind() == std::io::ErrorKind::InvalidData {
        ReoError::Bad(format!(
            "the picture is larger than {} MiB",
            homesm_modkit::pictures::MAX_PICTURE >> 20
        ))
    } else {
        ReoError::Net(e)
    }
}

fn cut(s: &str) -> String {
    s.chars().take(120).collect()
}

/// An ability's version, at the camera's level or its first channel's.
fn ability(ab: Option<&Value>, name: &str) -> u64 {
    let Some(a) = ab.map(|a| &a["Ability"]) else {
        return 0;
    };
    let top = a[name]["ver"].as_u64().unwrap_or(0);
    let chn = a["abilityChn"][0][name]["ver"].as_u64().unwrap_or(0);
    top.max(chn)
}

/// Reads the answers of [`Reolink::about`].
pub fn about(
    dev: &Value,
    link: Option<&Value>,
    port: Option<&Value>,
    ab: Option<&Value>,
    md: Option<&Value>,
    ai: Option<&Value>,
    events: Option<&Value>,
) -> About {
    let d = &dev["DevInfo"];
    let text = |v: &Value| {
        v.as_str()
            .map(|s| s.trim().chars().take(100).collect::<String>())
            .unwrap_or_default()
    };
    let model = text(&d["model"]);
    let kind = format!("{} {}", text(&d["exactType"]), text(&d["type"])).to_ascii_uppercase();
    let recorder =
        ["NVR", "HOMEHUB"].iter().any(|k| kind.contains(k)) || d["channelNum"].as_u64().unwrap_or(1) > 1;
    let mac = link
        .and_then(|l| l["LocalLink"]["mac"].as_str())
        .and_then(crate::store::mac);
    let np = port.map(|p| p["NetPort"].clone()).unwrap_or(Value::Null);
    let flag = |k: &str| np[k].as_i64().is_none_or(|v| v == 1);
    let ports = Ports {
        rtsp: np["rtspPort"]
            .as_u64()
            .and_then(|p| u16::try_from(p).ok())
            .filter(|p| *p != 0)
            .unwrap_or(554),
        rtsp_on: flag("rtspEnable"),
        onvif: np["onvifPort"]
            .as_u64()
            .and_then(|p| u16::try_from(p).ok())
            .filter(|p| *p != 0)
            .unwrap_or(8000),
        onvif_on: flag("onvifEnable"),
        raw: np,
    };
    // AI states: `{"people": {"alarm_state": 0, "support": 1}}`, or a plain
    // number from older firmware.
    let mut detects = vec![(
        Detection::Motion,
        md.and_then(|m| m["state"].as_i64()).map(|s| s == 1),
    )];
    let ai_src = ai.or_else(|| events.map(|e| &e["ai"]));
    for (key, what) in [
        ("people", Detection::Person),
        ("vehicle", Detection::Vehicle),
        ("dog_cat", Detection::Animal),
    ] {
        let Some(x) = ai_src.map(|a| &a[key]) else {
            continue;
        };
        let (supported, state) = match x {
            Value::Object(_) => (
                x["support"].as_i64() == Some(1),
                x["alarm_state"].as_i64().map(|s| s == 1),
            ),
            Value::Number(n) => (true, n.as_i64().map(|s| s == 1)),
            _ => (false, None),
        };
        if supported {
            detects.push((what, state));
        }
    }
    let visitor = events.is_some_and(|e| e["visitor"]["support"].as_i64() == Some(1));
    About {
        name: text(&d["name"]),
        serial: text(&d["serial"]),
        software: text(&d["firmVer"]),
        hardware: text(&d["hardVer"]),
        doorbell: visitor || model.to_ascii_lowercase().contains("doorbell"),
        model,
        mac,
        recorder,
        ports,
        spotlight: ability(ab, "floodLight") > 0 || ability(ab, "supportFLswitch") > 0,
        siren: ability(ab, "supportAudioAlarm") > 0 || ability(ab, "alarmAudio") > 0,
        detects,
        h265: ability(ab, "mainEncType") > 0,
        tells_streams: ability(ab, "rtsp") >= 3,
    }
}

/// The stream addresses Reolink's cameras serve when they do not tell their
/// own: `h264Preview_01_main` (`h265…` on a camera whose main stream is
/// H.265) and `h264Preview_01_sub`.
pub fn built_streams(host: &str, a: &About) -> (String, String) {
    let codec = if a.h265 { "h265" } else { "h264" };
    let port = a.ports.rtsp;
    (
        format!("rtsp://{host}:{port}/{codec}Preview_01_main"),
        format!("rtsp://{host}:{port}/h264Preview_01_sub"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_camera_is() {
        let dev = json!({ "DevInfo": { "model": "RLC-811A", "name": "Drive", "serial": "00000000123456",
            "firmVer": "v3.1.0.2368_23062508", "hardVer": "IPC_523128M8MP", "channelNum": 1, "type": "IPC", "exactType": "IPC" } });
        let link = json!({ "LocalLink": { "mac": "EC-71-DB-12-34-56" } });
        let port = json!({ "NetPort": { "httpPort": 80, "httpsPort": 443, "rtspPort": 554, "rtspEnable": 1, "onvifPort": 8000, "onvifEnable": 0 } });
        let ab = json!({ "Ability": { "rtsp": { "ver": 3 }, "abilityChn": [ { "floodLight": { "ver": 1 }, "supportAudioAlarm": { "ver": 1 }, "mainEncType": { "ver": 1 } } ] } });
        let md = json!({ "state": 1 });
        let ai = json!({ "channel": 0, "people": { "alarm_state": 1, "support": 1 }, "vehicle": { "alarm_state": 0, "support": 1 },
            "dog_cat": { "alarm_state": 0, "support": 0 }, "face": { "alarm_state": 0, "support": 0 } });
        let a = about(
            &dev,
            Some(&link),
            Some(&port),
            Some(&ab),
            Some(&md),
            Some(&ai),
            None,
        );
        assert_eq!(a.model, "RLC-811A");
        assert_eq!(a.mac.as_deref(), Some("ec:71:db:12:34:56"));
        assert!(!a.recorder && a.spotlight && a.siren && a.h265 && a.tells_streams && !a.doorbell);
        assert!(a.ports.rtsp_on && !a.ports.onvif_on);
        assert_eq!(a.ports.onvif, 8000);
        assert_eq!(
            a.detects,
            [
                (Detection::Motion, Some(true)),
                (Detection::Person, Some(true)),
                (Detection::Vehicle, Some(false))
            ]
        );
        let (main, sub) = built_streams("192.168.1.21", &a);
        assert_eq!(main, "rtsp://192.168.1.21:554/h265Preview_01_main");
        assert_eq!(sub, "rtsp://192.168.1.21:554/h264Preview_01_sub");
    }

    #[test]
    fn doorbells_and_recorders() {
        let dev = json!({ "DevInfo": { "model": "Reolink Video Doorbell WiFi", "channelNum": 1 } });
        let ev = json!({ "channel": 0, "ai": { "people": { "alarm_state": 0, "support": 1 } }, "md": { "alarm_state": 0 }, "visitor": { "alarm_state": 0, "support": 1 } });
        let a = about(&dev, None, None, None, None, None, Some(&ev));
        assert!(a.doorbell && !a.spotlight && !a.siren);
        assert_eq!(
            a.detects,
            [(Detection::Motion, None), (Detection::Person, Some(false))]
        );
        assert!(
            a.ports.rtsp_on && a.ports.onvif_on,
            "ports count as on when the camera does not say"
        );
        let nvr = json!({ "DevInfo": { "model": "RLN8-410", "channelNum": 8, "type": "NVR" } });
        assert!(about(&nvr, None, None, None, None, None, None).recorder);
        let old = json!({ "people": 0, "vehicle": 1 });
        let a = about(&dev, None, None, None, None, Some(&old), None);
        assert_eq!(a.detects.len(), 3);
    }
}
