//! Tapo's secure passthrough, the protocol of older Tapo firmware: JSON
//! over HTTP, `POST /app`.
//!
//! 1. `handshake` with an RSA public key (1024 bits, made for this
//!    handshake and let go after it); the device answers an AES-128 key and
//!    IV, 32 bytes encrypted to that key (PKCS#1 v1.5) in base64, and sets
//!    the session's cookie.
//! 2. `login_device` with the account: the e-mail as the hexadecimal SHA-1
//!    of it, and the password, each in base64. The device answers a token.
//! 3. Every request, `login_device` too, travels inside `securePassthrough`:
//!    `{"method":"securePassthrough","params":{"request":"…"}}`, the request
//!    in AES-128-CBC with that key and IV in base64, and the answer's
//!    `result.response` the same way; after the login on `/app?token=…`.
//!
//! The RSA key decrypts one message, the device's answer to the handshake
//! it was made for: there is no second message to measure its timing with.

use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use rsa::pkcs8::EncodePublicKey;
use rsa::{Pkcs1v15Encrypt, PrivateKey};
use serde_json::{Value, json};

use crate::crypto::{cbc_decrypt, cbc_encrypt, hex, sha1};
use crate::http;
use crate::link::{Account, Fail};

const JSON: &str = "application/json";
const RSA_BITS: usize = 1024;
/// A session is made again after this long, as the device's token ends.
const LIFE: Duration = Duration::from_secs(60 * 60);
/// The device's codes: a refused account; a session it no longer knows.
pub const REFUSED: i64 = -1501;
const SESSION_GONE: [i64; 2] = [9999, -1012];

/// A PEM public key.
pub fn pem(key: &PrivateKey) -> Result<String, String> {
    let der = key
        .to_public_key()
        .to_public_key_der()
        .map_err(|e| e.to_string())?;
    let b64 = STANDARD.encode(der.as_bytes());
    let mut out = String::from("-----BEGIN PUBLIC KEY-----\n");
    for line in b64.as_bytes().chunks(64) {
        out.push_str(&String::from_utf8_lossy(line));
        out.push('\n');
    }
    out.push_str("-----END PUBLIC KEY-----\n");
    Ok(out)
}

/// A new RSA key, made off the module's own thread (it takes a moment on
/// an SMHUB).
pub async fn new_key() -> Result<PrivateKey, Fail> {
    tokio::task::spawn_blocking(|| {
        PrivateKey::new(&mut rsa::rand_core::UnwrapErr(getrandom::SysRng), RSA_BITS)
    })
    .await
    .map_err(|e| Fail::Protocol(e.to_string()))?
    .map_err(|e| Fail::Protocol(format!("no RSA key could be made: {e}")))
}

/// The login's parameters.
pub fn login_params(a: &Account) -> Value {
    json!({
        "username": STANDARD.encode(hex(&sha1(a.email.as_bytes()))),
        "password": STANDARD.encode(a.password.as_bytes()),
    })
}

fn now_ms() -> i64 {
    homesm_base::time::now_ms()
}

/// The device's `error_code` in an answer.
pub fn code(v: &Value) -> i64 {
    v["error_code"].as_i64().unwrap_or(-1)
}

/// An open session: the AES key and IV, the cookie and the token.
pub struct Session {
    key: [u8; 16],
    iv: [u8; 16],
    cookie: Option<String>,
    token: Option<String>,
    until: Instant,
}

fn unreachable(e: std::io::Error) -> Fail {
    Fail::Unreachable(e.to_string())
}

impl Session {
    /// The handshake and the login.
    pub async fn open(host: &str, port: u16, account: Option<&Account>) -> Result<Session, Fail> {
        let rsa = new_key().await?;
        let request = json!({
            "method": "handshake",
            "params": {"key": pem(&rsa).map_err(Fail::Protocol)?},
            "requestTimeMils": now_ms(),
        });
        let a = http::post(host, port, "/app", JSON, request.to_string().into_bytes(), None)
            .await
            .map_err(unreachable)?;
        let v: Value = serde_json::from_slice(&a.body).unwrap_or(Value::Null);
        if a.status != 200 || code(&v) != 0 {
            return Err(Fail::Unsupported(format!(
                "it does not answer the passthrough's handshake (HTTP {}, code {})",
                a.status,
                code(&v)
            )));
        }
        let sealed = v["result"]["key"]
            .as_str()
            .and_then(|k| STANDARD.decode(k).ok())
            .ok_or_else(|| Fail::Protocol("the handshake's answer has no key".into()))?;
        let plain = rsa
            .decrypt(Pkcs1v15Encrypt, &sealed)
            .map_err(|_| Fail::Protocol("the handshake's key cannot be read".into()))?;
        drop(rsa);
        if plain.len() != 32 {
            return Err(Fail::Protocol("the handshake's key is not 32 bytes".into()));
        }
        let mut key = [0u8; 16];
        let mut iv = [0u8; 16];
        key.copy_from_slice(&plain[..16]);
        iv.copy_from_slice(&plain[16..]);
        let mut s = Session {
            key,
            iv,
            cookie: a.cookie,
            token: None,
            until: Instant::now() + LIFE,
        };
        let account = account.ok_or(Fail::NeedsAccount)?;
        let answer = s
            .request(
                host,
                port,
                &json!({"method": "login_device", "params": login_params(account), "requestTimeMils": now_ms()}),
            )
            .await?;
        match code(&answer) {
            0 => {}
            REFUSED => return Err(Fail::Refused),
            c => return Err(Fail::Protocol(format!("the login was refused with code {c}"))),
        }
        s.token = Some(
            answer["result"]["token"]
                .as_str()
                .filter(|t| !t.is_empty() && t.len() <= 256)
                .ok_or_else(|| Fail::Protocol("the login's answer has no token".into()))?
                .to_owned(),
        );
        Ok(s)
    }

    pub fn expired(&self) -> bool {
        Instant::now() >= self.until
    }

    /// The request inside `securePassthrough`, and the device's answer to
    /// it (with its own `error_code`).
    pub async fn request(&mut self, host: &str, port: u16, inner: &Value) -> Result<Value, Fail> {
        let sealed = STANDARD.encode(cbc_encrypt(&self.key, &self.iv, inner.to_string().as_bytes()));
        let outer = json!({"method": "securePassthrough", "params": {"request": sealed}});
        let path = match &self.token {
            Some(t) => format!("/app?token={t}"),
            None => "/app".to_owned(),
        };
        let a = http::post(
            host,
            port,
            &path,
            JSON,
            outer.to_string().into_bytes(),
            self.cookie.as_deref(),
        )
        .await
        .map_err(unreachable)?;
        if a.status != 200 {
            return Err(Fail::Expired);
        }
        let v: Value =
            serde_json::from_slice(&a.body).map_err(|_| Fail::Protocol("the answer is not JSON".into()))?;
        let c = code(&v);
        if SESSION_GONE.contains(&c) {
            return Err(Fail::Expired);
        }
        if c != 0 {
            return Err(Fail::Protocol(format!("the device answered code {c}")));
        }
        let ct = v["result"]["response"]
            .as_str()
            .and_then(|r| STANDARD.decode(r).ok())
            .ok_or_else(|| Fail::Protocol("the answer has no response".into()))?;
        let plain = cbc_decrypt(&self.key, &self.iv, &ct).map_err(|e| Fail::Protocol(e.to_owned()))?;
        let inner: Value =
            serde_json::from_slice(&plain).map_err(|_| Fail::Protocol("the response is not JSON".into()))?;
        if SESSION_GONE.contains(&code(&inner)) {
            return Err(Fail::Expired);
        }
        Ok(inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsa::PublicKey;
    use rsa::pkcs8::DecodePublicKey;

    #[test]
    fn the_login_hides_the_account_as_the_device_expects() {
        let a = Account {
            email: "person@example.com".into(),
            password: "not-a-real-password".into(),
        };
        // base64 of the hexadecimal SHA-1 of the e-mail; base64 of the
        // password (worked out with Node.js).
        assert_eq!(
            login_params(&a),
            json!({
                "username": "MzcxYWI5YWMwYjFhYjZkODcxZjdhNGM2ZTg4MjM1NzllOTc5ZWI5MA==",
                "password": "bm90LWEtcmVhbC1wYXNzd29yZA=="
            })
        );
    }

    #[tokio::test]
    async fn a_key_for_one_handshake() {
        let k = new_key().await.unwrap();
        let p = pem(&k).unwrap();
        assert!(p.starts_with("-----BEGIN PUBLIC KEY-----\n") && p.ends_with("-----END PUBLIC KEY-----\n"));
        assert!(p.lines().all(|l| l.len() <= 64));
        // What the device does: the key and IV encrypted to the public key.
        let body: String = p.lines().filter(|l| !l.starts_with("-----")).collect();
        let public = PublicKey::from_public_key_der(&STANDARD.decode(body).unwrap()).unwrap();
        let secret: Vec<u8> = (0..32).collect();
        let sealed = public
            .encrypt(
                &mut rsa::rand_core::UnwrapErr(getrandom::SysRng),
                Pkcs1v15Encrypt,
                &secret,
            )
            .unwrap();
        assert_eq!(sealed.len(), 128);
        assert_eq!(k.decrypt(Pkcs1v15Encrypt, &sealed).unwrap(), secret);
    }
}
