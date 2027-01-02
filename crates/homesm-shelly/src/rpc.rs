//! Shelly's JSON-RPC on the WebSocket `ws://<host>/rpc`: its frames, the
//! digest authentication of devices protected by a password, and a session
//! that sends requests and reads what comes back.
//!
//! Authentication follows Shelly's documentation: the user is always
//! `admin`; `ha1 = SHA-256("admin:<realm>:<password>")`, `ha2 =
//! SHA-256("dummy_method:dummy_uri")` on a WebSocket, and the response is
//! `SHA-256("<ha1>:<nonce>:<nc>:<cnonce>:auth:<ha2>")`. A device answers a
//! request without (or with stale) authentication with error 401 and a
//! challenge in the message; firmware 2.0 and later gives a text nonce that
//! serves many requests with a counter `nc` (eight hexadecimal digits) that
//! grows with each, older firmware a numeric nonce with `nc` 1.

use std::fmt;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio::time::Instant;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::http;

pub type Ws = WebSocketStream<TcpStream>;

/// The user name of every Shelly.
pub const USER: &str = "admin";
const HA2_INPUT: &str = "dummy_method:dummy_uri";
/// The largest message read from a device: a Pro 4PM's whole configuration
/// is about 10 KiB.
pub const MAX_MESSAGE: usize = 128 * 1024;
/// The read buffer of one connection (tungstenite's own default is 128 KiB,
/// held by every connection).
const READ_BUFFER: usize = 4 * 1024;
/// How long a device has for one answer while a connection starts.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(5);
/// Input events kept while a connection starts, at most.
const MAX_EARLY: usize = 16;
/// Answers of 401 a request may get before the password counts as refused
/// (one challenge, and one stale nonce).
pub const MAX_AUTH_TRIES: u8 = 2;

/// Whether a request that got 401 is sent again: after the first challenge,
/// or when the device says the nonce went stale. A refused password is not
/// tried again, as the device counts failures against guessing.
pub fn may_retry(tries: u8, message: &str) -> bool {
    if tries >= MAX_AUTH_TRIES {
        return false;
    }
    tries == 0 || serde_json::from_str::<Value>(message).is_ok_and(|c| c["stale"].as_bool() == Some(true))
}

pub fn ws_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .read_buffer_size(READ_BUFFER)
        .write_buffer_size(0)
        .max_write_buffer_size(MAX_MESSAGE)
        .max_message_size(Some(MAX_MESSAGE))
        .max_frame_size(Some(MAX_MESSAGE))
}

pub fn sha256_hex(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// What is kept of a password: Shelly's `ha1` for the device's realm, from
/// which the password cannot be read back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Secret {
    pub realm: String,
    pub ha1: String,
}

impl Secret {
    pub fn new(realm: &str, password: &str) -> Secret {
        Secret {
            realm: realm.to_owned(),
            ha1: sha256_hex(&format!("{USER}:{realm}:{password}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Nonce {
    /// Firmware 2.0 and later.
    Text(String),
    /// Older firmware.
    Number(u64),
}

/// The authentication of one connection, from the device's last challenge.
#[derive(Debug, Clone)]
pub struct Auth {
    realm: String,
    ha1: String,
    nonce: Nonce,
    /// The last counter used with a text nonce; the counter of an older
    /// firmware's challenge.
    nc: u64,
}

/// Why a request did not get its answer.
#[derive(Debug, Clone, PartialEq)]
pub enum Fail {
    /// The device asks for a password this module does not have, or refused
    /// the one it has.
    Auth(String),
    /// The device answered with an error.
    Device { code: i64, message: String },
    /// The connection failed, or the answer did not come in time.
    Link(String),
}

impl fmt::Display for Fail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Fail::Auth(m) | Fail::Link(m) => write!(f, "{m}"),
            Fail::Device { code, message } => write!(f, "{message} ({code})"),
        }
    }
}

pub fn no_password() -> Fail {
    Fail::Auth("the device asks for a password".into())
}

pub fn refused() -> Fail {
    Fail::Auth("the device did not accept the password".into())
}

impl Auth {
    /// Reads the challenge in a 401 error's message.
    pub fn from_challenge(message: &str, secret: &Secret) -> Result<Auth, Fail> {
        let c: Value = serde_json::from_str(message).map_err(|_| refused())?;
        if c["auth_type"].as_str().is_some_and(|t| t != "digest")
            || c["algorithm"].as_str().is_some_and(|a| a != "SHA-256")
        {
            return Err(Fail::Auth(
                "the device asks for an authentication this module does not know".into(),
            ));
        }
        if c["realm"].as_str().is_some_and(|r| r != secret.realm) {
            return Err(refused());
        }
        let (nonce, nc) = match &c["nonce"] {
            Value::String(s) if !s.is_empty() && s.len() <= 256 => (Nonce::Text(s.clone()), 0),
            Value::Number(n) => match n.as_u64() {
                Some(n) => (Nonce::Number(n), c["nc"].as_u64().unwrap_or(1)),
                None => return Err(refused()),
            },
            _ => return Err(refused()),
        };
        Ok(Auth {
            realm: secret.realm.clone(),
            ha1: secret.ha1.clone(),
            nonce,
            nc,
        })
    }

    /// The `auth` object of the next request.
    pub fn next(&mut self, cnonce: u32) -> Value {
        let ha2 = sha256_hex(HA2_INPUT);
        match &self.nonce {
            Nonce::Text(nonce) => {
                self.nc += 1;
                let nc = format!("{:08x}", self.nc);
                let response = sha256_hex(&format!("{}:{nonce}:{nc}:{cnonce}:auth:{ha2}", self.ha1));
                json!({
                    "realm": self.realm, "username": USER, "nonce": nonce, "cnonce": cnonce,
                    "nc": nc, "response": response, "algorithm": "SHA-256"
                })
            }
            Nonce::Number(nonce) => {
                let response = sha256_hex(&format!("{}:{nonce}:{}:{cnonce}:auth:{ha2}", self.ha1, self.nc));
                json!({
                    "realm": self.realm, "username": USER, "nonce": nonce, "cnonce": cnonce,
                    "response": response, "algorithm": "SHA-256"
                })
            }
        }
    }
}

/// A frame from a device.
#[derive(Debug, Clone, PartialEq)]
pub enum Frame {
    Result {
        id: u64,
        result: Value,
    },
    Error {
        id: Option<u64>,
        code: i64,
        message: String,
    },
    Notify {
        method: String,
        params: Value,
    },
}

pub fn parse(text: &str) -> Option<Frame> {
    let mut v: Value = serde_json::from_str(text).ok()?;
    let obj = v.as_object_mut()?;
    if let Some(method) = obj.get("method").and_then(Value::as_str) {
        let method = method.to_owned();
        let params = obj.remove("params").unwrap_or(Value::Null);
        return Some(Frame::Notify { method, params });
    }
    let id = obj.get("id").and_then(Value::as_u64);
    if let Some(e) = obj.get("error") {
        return Some(Frame::Error {
            id,
            code: e["code"].as_i64().unwrap_or(0),
            message: e["message"].as_str().unwrap_or_default().to_owned(),
        });
    }
    Some(Frame::Result {
        id: id?,
        result: obj.remove("result").unwrap_or(Value::Null),
    })
}

fn cnonce() -> u32 {
    let mut b = [0u8; 4];
    if homesm_base::ids::fill(&mut b).is_err() {
        b = (homesm_base::time::now_ms() as u32).to_le_bytes();
    }
    u32::from_le_bytes(b)
}

/// One WebSocket to a device.
pub struct Session {
    pub ws: Ws,
    src: String,
    next: u64,
    secret: Option<Secret>,
    auth: Option<Auth>,
}

impl Session {
    /// Opens `ws://<host>/rpc`.
    pub async fn open(host: &str, src: String, secret: Option<Secret>) -> Result<Session, Fail> {
        let stream = http::connect(host).await.map_err(|e| Fail::Link(e.to_string()))?;
        let url = format!("ws://{}/rpc", http::authority(host));
        let (ws, _) = tokio::time::timeout(
            http::TIMEOUT,
            tokio_tungstenite::client_async_with_config(url, stream, Some(ws_config())),
        )
        .await
        .map_err(|_| Fail::Link("the RPC WebSocket did not open".into()))?
        .map_err(|e| Fail::Link(format!("the RPC WebSocket did not open: {e}")))?;
        Ok(Session {
            ws,
            src,
            next: 0,
            secret,
            auth: None,
        })
    }

    /// A request with a new id, with authentication once the device asked
    /// for it.
    pub fn frame(&mut self, method: &str, params: &Value) -> (u64, String) {
        self.next += 1;
        let mut f = json!({"id": self.next, "src": self.src, "method": method, "params": params});
        if let Some(a) = self.auth.as_mut() {
            f["auth"] = a.next(cnonce());
        }
        (self.next, f.to_string())
    }

    /// Sends a request; returns its id.
    pub async fn send(&mut self, method: &str, params: &Value) -> Result<u64, Fail> {
        let (id, text) = self.frame(method, params);
        tracing::debug!("-> {method} {params}");
        self.ws
            .send(Message::text(text))
            .await
            .map_err(|e| Fail::Link(format!("sending failed: {e}")))?;
        Ok(id)
    }

    /// Takes the challenge of a 401 answer, for the requests that follow.
    pub fn challenge(&mut self, message: &str) -> Result<(), Fail> {
        let secret = self.secret.as_ref().ok_or_else(no_password)?;
        self.auth = Some(Auth::from_challenge(message, secret)?);
        Ok(())
    }

    /// One request and its answer, while a connection starts. Input events
    /// that come meanwhile are kept in `early`; status changes are not,
    /// as the status asked for next holds them.
    pub async fn call(&mut self, method: &str, params: Value, early: &mut Vec<Value>) -> Result<Value, Fail> {
        let deadline = Instant::now() + CALL_TIMEOUT;
        let mut id = self.send(method, &params).await?;
        let mut tries = 0;
        loop {
            let msg = tokio::time::timeout_at(deadline, self.ws.next())
                .await
                .map_err(|_| Fail::Link(format!("{method} got no answer in time")))?;
            match msg {
                Some(Ok(Message::Text(t))) => match parse(t.as_str()) {
                    Some(Frame::Result { id: got, result }) if got == id => return Ok(result),
                    Some(Frame::Error {
                        id: Some(got),
                        code,
                        message,
                    }) if got == id => {
                        if code != 401 {
                            return Err(Fail::Device { code, message });
                        }
                        if !may_retry(tries, &message) {
                            return Err(refused());
                        }
                        tries += 1;
                        self.challenge(&message)?;
                        id = self.send(method, &params).await?;
                    }
                    Some(Frame::Notify { method, params })
                        if method == "NotifyEvent" && early.len() < MAX_EARLY =>
                    {
                        early.push(params)
                    }
                    _ => {}
                },
                Some(Ok(Message::Close(_))) | None => {
                    return Err(Fail::Link("the device closed the connection".into()));
                }
                Some(Err(e)) => return Err(Fail::Link(e.to_string())),
                Some(Ok(_)) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_read() {
        assert_eq!(
            parse(r#"{"id":3,"src":"shellyplus1-a8032ab636ec","dst":"homesm","result":{"was_on":false}}"#),
            Some(Frame::Result {
                id: 3,
                result: json!({"was_on": false})
            })
        );
        assert_eq!(
            parse(
                r#"{"id":4,"src":"x","dst":"homesm","error":{"code":-103,"message":"Invalid argument 'id': no instance exists"}}"#
            ),
            Some(Frame::Error {
                id: Some(4),
                code: -103,
                message: "Invalid argument 'id': no instance exists".into()
            })
        );
        let n = parse(
            r#"{"src":"x","dst":"homesm","method":"NotifyStatus","params":{"ts":1.5,"switch:0":{"id":0,"output":true}}}"#,
        );
        assert!(
            matches!(n, Some(Frame::Notify { method, params }) if method == "NotifyStatus" && params["switch:0"]["output"] == true)
        );
        // A light's Set answers null.
        assert_eq!(
            parse(r#"{"id":5,"src":"x","result":null}"#),
            Some(Frame::Result {
                id: 5,
                result: Value::Null
            })
        );
        assert_eq!(parse("[1]"), None);
        assert_eq!(parse(r#"{"result":1}"#), None);
    }

    /// The formulas of Shelly's documentation, computed step by step: with
    /// a text nonce and its counter (firmware 2.0 and later), and with a
    /// numeric nonce (older firmware).
    #[test]
    fn digest_answers_follow_the_documentation() {
        let secret = Secret::new("shellypro4pm-f008d1d8b8b8", "test1234");
        assert_eq!(secret.ha1, sha256_hex("admin:shellypro4pm-f008d1d8b8b8:test1234"));
        assert_eq!(secret.ha1.len(), 64);
        assert!(!secret.ha1.contains("test1234"));
        let ha2 = sha256_hex("dummy_method:dummy_uri");

        // Firmware 2.0: a text nonce, a counter that grows.
        let mut a = Auth::from_challenge(
            r#"{"auth_type": "digest", "nonce": "AAAAAABnTestNonce", "realm": "shellypro4pm-f008d1d8b8b8", "algorithm": "SHA-256"}"#,
            &secret,
        )
        .unwrap();
        let first = a.next(313273957);
        assert_eq!(first["nc"], "00000001");
        assert_eq!(first["username"], "admin");
        assert_eq!(first["nonce"], "AAAAAABnTestNonce");
        assert_eq!(
            first["response"],
            sha256_hex(&format!(
                "{}:AAAAAABnTestNonce:00000001:313273957:auth:{ha2}",
                secret.ha1
            ))
        );
        assert_eq!(a.next(1)["nc"], "00000002");

        // Older firmware: a numeric nonce, nc from the challenge.
        let mut old = Auth::from_challenge(
            r#"{"auth_type": "digest", "nonce": 1625038762, "nc": 1, "realm": "shellypro4pm-f008d1d8b8b8", "algorithm": "SHA-256"}"#,
            &secret,
        )
        .unwrap();
        let o = old.next(313273957);
        assert_eq!(o["nonce"], 1625038762);
        assert!(o.get("nc").is_none());
        assert_eq!(
            o["response"],
            sha256_hex(&format!("{}:1625038762:1:313273957:auth:{ha2}", secret.ha1))
        );

        // Another realm, or no challenge at all, is a refused password.
        assert_eq!(
            Auth::from_challenge(
                r#"{"auth_type": "digest", "nonce": "n", "realm": "shellyplus1-other"}"#,
                &secret
            )
            .unwrap_err(),
            refused()
        );
        assert!(Auth::from_challenge("not json", &secret).is_err());
    }

    #[test]
    fn a_refused_password_is_not_tried_again() {
        let c = r#"{"auth_type": "digest", "nonce": "n2", "realm": "r"}"#;
        assert!(may_retry(0, c), "the first challenge");
        assert!(!may_retry(1, c), "a refusal");
        assert!(may_retry(
            1,
            r#"{"auth_type": "digest", "nonce": "n3", "realm": "r", "stale": true}"#
        ));
        assert!(!may_retry(
            2,
            r#"{"auth_type": "digest", "nonce": "n4", "realm": "r", "stale": true}"#
        ));
    }

    #[test]
    fn an_auth_object_has_every_field() {
        let secret = Secret::new("r", "p");
        let mut a = Auth::from_challenge(r#"{"nonce": "abc", "realm": "r"}"#, &secret).unwrap();
        let v = a.next(7);
        for k in [
            "realm",
            "username",
            "nonce",
            "cnonce",
            "nc",
            "response",
            "algorithm",
        ] {
            assert!(v.get(k).is_some(), "{k}");
        }
        assert_eq!(v["cnonce"], 7);
    }
}
