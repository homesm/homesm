//! Finding an SMHUB and signing in to it (`docs/modules/smlight.md`,
//! "Finding devices" and "An SMHUB"): an SMHUB is recognised only by the
//! SMHUB API 2.0's public `GET /api/v2/system`; a hub that asks for sign-in
//! gets the hub's user name and password, with which the module makes a
//! token of its own and signs out, or a token made on the hub's own page.

use hyper::Method;
use serde_json::{Value, json};

use super::model::{self, HubSeen};
use crate::http::{self, Call, Target};
use crate::store::Token;
use crate::tls::{self, Expect};

const SMALL: usize = 64 * 1024;
/// The hub's session cookie.
const COOKIE: &str = "smhub_session";
/// A token's name on the hub, at most.
const MAX_TOKEN_NAME: usize = 40;

/// An SMHUB someone can pick.
#[derive(Debug, Clone)]
pub struct FoundHub {
    /// Its address: an IP address or a host name, with `:port` when not 443
    /// (8000 for the hub HomeSM runs on).
    pub host: String,
    pub this_hub: bool,
    pub seen: HubSeen,
    pub auth_required: bool,
    pub mac: Option<String>,
    /// SHA-256 of the certificate it showed.
    pub pin: Option<String>,
}

impl FoundHub {
    pub fn id(&self) -> String {
        match &self.mac {
            Some(m) => model::device_id(m),
            None => format!("smhub@{}", self.host),
        }
    }
    pub fn title(&self) -> String {
        if self.this_hub {
            return "This hub".into();
        }
        [&self.seen.hostname, &self.seen.product]
            .into_iter()
            .find(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| "SMHUB".into())
    }
    /// "SMHUB Essential · 192.168.1.72 · SMHUB OS 1.0.2"
    pub fn line(&self) -> String {
        let mut parts = Vec::new();
        if !self.seen.product.is_empty() {
            parts.push(self.seen.product.clone());
        }
        if !self.this_hub {
            parts.push(http::host_of(&http::authority(&self.host, 443)).to_owned());
        }
        if !self.seen.os_version.is_empty() {
            parts.push(format!("SMHUB OS {}", self.seen.os_version));
        }
        parts.join(" · ")
    }
    pub fn target(&self) -> Target {
        super::target(&self.host, self.this_hub, self.pin.as_deref())
    }
}

/// Asks `host` for the SMHUB API 2.0. `None`: no SMHUB with it answers there.
pub async fn probe(host: &str, this_hub: bool) -> Option<FoundHub> {
    let (target, slot) = if this_hub {
        (Target::Plain(http::authority(host, 8000)), None)
    } else {
        let (e, slot) = Expect::learn();
        (Target::Tls(http::authority(host, 443), e), Some(slot))
    };
    let a = http::send(&target, &Call::get("/api/v2/system", SMALL))
        .await
        .ok()?;
    let v = a.json().filter(|v| a.ok() && model::is_system(v))?;
    let mut res = model::HubResources::default();
    res.set("system", v.clone());
    let auth_required = v["auth"]["required"] != false;
    let pin = slot.and_then(|s| tls::seen(&s));
    let mut found = FoundHub {
        host: host.to_owned(),
        this_hub,
        seen: res.seen(&HubSeen::default()),
        auth_required,
        mac: None,
        pin,
    };
    if !auth_required {
        found.mac = read_mac(&found.target(), None).await;
    }
    Some(found)
}

/// The hub's id: its cable interface's hardware address in `network`.
async fn read_mac(t: &Target, token: Option<&str>) -> Option<String> {
    let mut call = Call::get("/api/v2/network", SMALL);
    if let Some(tk) = token {
        call = call.header("authorization", format!("Bearer {tk}"));
    }
    let a = http::send(t, &call).await.ok()?;
    model::ethernet_mac(&a.json().filter(|_| a.ok())?)
}

/// This machine's host name, for the token's name.
fn machine_name() -> String {
    let name = std::fs::read_to_string("/etc/hostname")
        .ok()
        .or_else(|| std::env::var("HOSTNAME").ok())
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .unwrap_or_default();
    let name = name.trim();
    if name.is_empty() {
        "this machine".into()
    } else {
        name.to_owned()
    }
}

/// "HomeSM on <host name>", at most 40 characters.
pub fn token_name() -> String {
    format!("HomeSM on {}", machine_name())
        .chars()
        .take(MAX_TOKEN_NAME)
        .collect()
}

/// What the person gave on the form.
pub enum Given {
    Password { user: String, password: String },
    Token(String),
}

/// Signs in once. Returns the hub with its id and the token to keep, or
/// why not, in plain words.
pub async fn sign_in(mut f: FoundHub, given: Given) -> Result<(FoundHub, Token), String> {
    let t = f.target();
    let token = match given {
        Given::Token(token) => Token { id: None, token },
        Given::Password { user, password } => {
            let a = http::send(
                &t,
                &Call::send(
                    Method::POST,
                    "/api/v2/session",
                    json!({"username": user, "password": password}),
                    SMALL,
                ),
            )
            .await
            .map_err(|e| format!("The hub did not answer ({e})."))?;
            match a.status {
                200..=299 => {}
                401 | 403 => return Err("The hub refused the user name or password.".into()),
                429 => {
                    return Err("The hub takes no more sign-in tries for now; try again in a minute.".into());
                }
                s => return Err(format!("The hub's sign-in answered HTTP {s}.")),
            }
            let cookie = a
                .cookie(COOKIE)
                .ok_or_else(|| "The hub signed in but set no session.".to_owned())?;
            let session = format!("{COOKIE}={cookie}");
            let made = http::send(
                &t,
                &Call::send(
                    Method::POST,
                    "/api/v2/tokens",
                    json!({"name": token_name()}),
                    SMALL,
                )
                .header("cookie", session.clone()),
            )
            .await;
            // Signed out whatever came of it: only the token is kept.
            let _ = http::send(
                &t,
                &Call::send(Method::DELETE, "/api/v2/session", json!({}), SMALL).header("cookie", session),
            )
            .await;
            let made = made.map_err(|e| format!("The hub did not answer ({e})."))?;
            let v: Value = made
                .json()
                .filter(|_| made.ok())
                .ok_or_else(|| format!("The hub made no token (HTTP {}).", made.status))?;
            Token {
                id: v["id"].as_str().map(str::to_owned),
                token: v["token"]
                    .as_str()
                    .ok_or_else(|| "The hub made no token.".to_owned())?
                    .to_owned(),
            }
        }
    };
    let mac = read_mac(&t, Some(&token.token))
        .await
        .ok_or_else(|| "The hub refused the token.".to_owned())?;
    f.mac = Some(mac);
    Ok((f, token))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn a_token_is_named_after_this_machine() {
        let n = token_name();
        assert!(n.starts_with("HomeSM on "));
        assert!(n.chars().count() <= MAX_TOKEN_NAME);
    }
}
