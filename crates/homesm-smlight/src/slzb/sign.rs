//! Asking an SLZB device what it is and signing in to it
//! (`docs/modules/smlight.md`, "Reading an SLZB's firmware" and "Signing
//! in"):
//!
//! - `GET /api/v3/health` (public) tells API v3, and its firmware.
//! - A device without API v3 is read the old ways, newest first: `/ha_info`
//!   (SLZB-OS from v2.3.6), `/api2?action=0&page=0` where that is not found,
//!   `/api?action=0&page=0` where it answers `URL NOT FOUND`.
//! - `GET /api/v3/auth` says whether a web password is set; with one the
//!   module signs in as the device's own page does: a challenge, then a
//!   Digest response (MD5, `qop=auth`) to `POST /api/v3/auth/login`, which
//!   sets the session cookie `SLZB_SID3`. The module keeps the Digest key
//!   (MD5 of `user:slzb:password`), never the password.

use std::io;

use hyper::Method;
use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::http::{self, Call, Target};

/// The largest answer read for these questions.
const SMALL: usize = 16 * 1024;
/// The session cookie of SLZB-OS's API v3.
pub const COOKIE: &str = "SLZB_SID3";
/// SLZB-OS's realm.
pub const REALM: &str = "slzb";
/// Characters of a user name, at most.
pub const MAX_USER: usize = 32;

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn md5(s: &str) -> String {
    hex(&Md5::digest(s.as_bytes()))
}

/// What the module keeps to sign in to a device with a web password.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Key {
    pub user: String,
    /// MD5 of `user:slzb:password`, in hexadecimal.
    pub ha1: String,
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The key opens the device: never written anywhere, logs included.
        f.debug_struct("Key")
            .field("user", &self.user)
            .finish_non_exhaustive()
    }
}

impl Key {
    pub fn new(user: &str, password: &str) -> Key {
        Key {
            user: user.to_owned(),
            ha1: md5(&format!("{user}:{REALM}:{password}")),
        }
    }

    /// The Digest response to `POST /api/v3/auth/login` for a challenge.
    pub fn response(&self, nonce: &str, nc: &str, cnonce: &str, qop: &str) -> String {
        let ha2 = md5("POST:/api/v3/auth/login");
        md5(&format!("{}:{nonce}:{nc}:{cnonce}:{qop}:{ha2}", self.ha1))
    }
}

/// What a device answered to `GET /api/v3/health`.
pub enum Health {
    /// API v3, with the firmware it runs.
    V3(String),
    /// An HTTP server without API v3.
    Not,
}

/// Asks for API v3. An error is a device that does not answer.
pub async fn health(target: &Target) -> io::Result<Health> {
    let a = http::send(target, &Call::get("/api/v3/health", SMALL)).await?;
    let v = a.json().filter(|_| a.ok());
    Ok(
        match v
            .filter(|v| v["ok"] == true)
            .and_then(|v| v["fw"].as_str().map(str::to_owned))
        {
            Some(fw) => Health::V3(fw),
            None => Health::Not,
        },
    )
}

/// `GET /api/v3/auth`: whether a web password is set and whether this
/// client is signed in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Auth {
    pub enabled: bool,
    pub signed_in: bool,
}

pub async fn auth(target: &Target, cookie: Option<&str>) -> io::Result<Auth> {
    let mut call = Call::get("/api/v3/auth", SMALL);
    if let Some(c) = cookie {
        call = call.header("cookie", format!("{COOKIE}={c}"));
    }
    let a = http::send(target, &call).await?;
    let v = a
        .json()
        .filter(|_| a.ok())
        .ok_or_else(|| io::Error::other("/api/v3/auth gave no answer"))?;
    Ok(Auth {
        enabled: v["enabled"].as_bool().unwrap_or(false),
        signed_in: v["signedIn"].as_bool().unwrap_or(true),
    })
}

/// Why a sign-in did not work.
#[derive(Debug, Clone, PartialEq)]
pub enum Refused {
    /// The user name or password is wrong.
    Wrong,
    /// The device locked this address for a minute after five wrong tries.
    Locked,
    /// The device did not answer, or not as expected.
    Failed(String),
}

impl Refused {
    pub fn words(&self) -> String {
        match self {
            Refused::Wrong => "the device refused the user name or password".into(),
            Refused::Locked => "the device takes no more tries from this address for a minute".into(),
            Refused::Failed(e) => e.clone(),
        }
    }
}

fn cnonce() -> String {
    homesm_base::ids::random(16)
}

/// Signs in once: a challenge, then the Digest response. Returns the
/// session cookie's value. A nonce the device calls stale is answered once
/// more with a new challenge: that is not a wrong try.
pub async fn login(target: &Target, key: &Key) -> Result<String, Refused> {
    for _ in 0..2 {
        let ch = http::send(target, &Call::get("/api/v3/auth/challenge", SMALL))
            .await
            .map_err(|e| Refused::Failed(e.to_string()))?;
        let ch = ch
            .json()
            .filter(|_| ch.ok())
            .ok_or_else(|| Refused::Failed("the device gave no sign-in challenge".into()))?;
        let nonce = ch["nonce"].as_str().unwrap_or_default();
        let qop = ch["qop"].as_str().unwrap_or("auth");
        let nc = "00000001";
        let cn = cnonce();
        let body = json!({
            "user": key.user,
            "nonce": nonce,
            "cnonce": cn,
            "nc": nc,
            "response": key.response(nonce, nc, &cn, qop),
        });
        let a = http::send(
            target,
            &Call::send(Method::POST, "/api/v3/auth/login", body, SMALL),
        )
        .await
        .map_err(|e| Refused::Failed(e.to_string()))?;
        if a.ok() {
            return a
                .cookie(COOKIE)
                .ok_or_else(|| Refused::Failed("the device signed in but set no session".into()));
        }
        match (a.status, a.error_code().as_deref()) {
            (401, Some("stale_nonce")) => continue,
            (401, _) => return Err(Refused::Wrong),
            (429, _) => return Err(Refused::Locked),
            (s, c) => {
                return Err(Refused::Failed(format!(
                    "the sign-in answered HTTP {s}{}",
                    c.map(|c| format!(" ({c})")).unwrap_or_default()
                )));
            }
        }
    }
    Err(Refused::Failed(
        "the device kept calling its challenge stale".into(),
    ))
}

/// Signs out of a session.
pub async fn logout(target: &Target, cookie: &str) {
    let call = Call::send(Method::POST, "/api/v3/auth/logout", json!({}), SMALL)
        .header("cookie", format!("{COOKIE}={cookie}"));
    let _ = http::send(target, &call).await;
}

/// What an SLZB-OS without API v3 says of itself.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Legacy {
    pub installed: Option<String>,
    pub model: Option<String>,
    pub name: Option<String>,
    pub mac: Option<String>,
}

fn s(v: &Value) -> Option<String> {
    v.as_str()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(|t| t.chars().take(60).collect())
}

/// Reads an old SLZB-OS's version the old ways. `None`: the host is not an
/// SLZB device.
pub async fn legacy(target: &Target) -> Option<Legacy> {
    let a = http::send(target, &Call::get("/ha_info", SMALL)).await.ok()?;
    if a.status == 401 {
        // A web password is set: it is an SLZB device whose version is not known.
        return Some(Legacy::default());
    }
    if a.ok()
        && let Some(v) = a.json()
        && v["Info"].is_object()
    {
        let i = &v["Info"];
        return Some(Legacy {
            installed: s(&i["sw_version"]),
            model: s(&i["model"]),
            name: s(&i["hostname"]),
            mac: i["MAC"].as_str().and_then(crate::slzb::model::mac12),
        });
    }
    let not_found_text = String::from_utf8_lossy(&a.body).contains("URL NOT FOUND");
    let path = if a.status == 404 {
        "/api2?action=0&page=0"
    } else if not_found_text {
        "/api?action=0&page=0"
    } else {
        return None;
    };
    let b = http::send(target, &Call::get(path, SMALL)).await.ok()?;
    let v: Value = serde_json::from_str(b.resp_values.as_deref()?).ok()?;
    let build = s(&v["BUILD"]).or_else(|| {
        v["VERSION"]
            .as_str()
            .and_then(|t| t.split_whitespace().next())
            .map(str::to_owned)
    });
    Some(Legacy {
        installed: build,
        model: s(&v["DEVICE"]).or_else(|| s(&v["hwRev"])),
        name: s(&v["hostname"]),
        mac: None,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn the_digest_is_the_one_slzb_os_checks() {
        // RFC 2617's example, with SLZB-OS's realm and its sign-in's path.
        let k = Key::new("admin", "secret");
        assert_eq!(k.ha1, md5("admin:slzb:secret"));
        let ha2 = md5("POST:/api/v3/auth/login");
        assert_eq!(
            k.response("n0", "00000001", "c0", "auth"),
            md5(&format!("{}:n0:00000001:c0:auth:{ha2}", k.ha1))
        );
        assert_eq!(md5(""), "d41d8cd98f00b204e9800998ecf8427e");
        assert!(!format!("{k:?}").contains(&k.ha1), "the key is never printed");
    }
}
