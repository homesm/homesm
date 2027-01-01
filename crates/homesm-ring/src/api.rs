//! Ring's cloud: signing in, the account's devices, a camera's light and
//! siren, a still picture, and a ticket for the Ring Alarm's real-time
//! connection (`docs/modules/ring.md`, "Ring's cloud").
//!
//! The requests are those Ring's own app sends, as Ring's answers show
//! them; Ring publishes no developer interface. HTTPS through the module
//! kit's client, JSON, one connection per request.

use std::time::Duration;

use homesm_modkit::https::{Client, Method, Request};
use homesm_oauth::Secret;
use homesm_oauth::oauth::{TokenError, Tokens};
use serde_json::{Value, json};

/// The largest answer taken: a device list, a ticket.
pub const LIMIT: usize = 2 * 1024 * 1024;
/// The largest still picture taken.
pub const PICTURE_LIMIT: usize = 2 * 1024 * 1024;
/// The time a still picture may take: a camera on a battery wakes first.
pub const PICTURE_TIMEOUT: Duration = Duration::from_secs(30);

pub const OAUTH_URL: &str = "https://oauth.ring.com";
pub const API_URL: &str = "https://api.ring.com";
pub const APP_URL: &str = "https://app.ring.com";
pub const SNAPS_URL: &str = "https://app-snaps.ring.com";

/// Where the module reaches Ring: the defaults, or the tests' fakes.
#[derive(Debug, Clone)]
pub struct Hosts {
    pub oauth: String,
    pub api: String,
    pub app: String,
    pub snaps: String,
}

impl Default for Hosts {
    fn default() -> Hosts {
        Hosts {
            oauth: OAUTH_URL.into(),
            api: API_URL.into(),
            app: APP_URL.into(),
            snaps: SNAPS_URL.into(),
        }
    }
}

/// What a sign-in with the password gave.
#[derive(Debug)]
pub enum SignIn {
    Tokens(Tokens),
    /// Ring sent a code (or asks for the authenticator's): where to.
    Code(String),
    /// The code was not taken.
    BadCode,
    /// The e-mail address or the password was refused.
    Refused(String),
    /// Ring asks to wait, in milliseconds.
    Wait(i64),
    Failed(String),
}

/// A request to Ring's API that did not work.
#[derive(Debug, Clone, PartialEq)]
pub enum ApiError {
    /// The access token was refused: renew it.
    Unauthorized,
    /// Ring answered 429.
    TooMany(i64),
    Failed(String),
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ApiError::Unauthorized => f.write_str("Ring refused the sign-in"),
            ApiError::TooMany(_) => f.write_str("Ring asked to wait"),
            ApiError::Failed(s) => f.write_str(s),
        }
    }
}

/// A ticket for the Ring Alarm's connection.
#[derive(Debug, Clone, PartialEq)]
pub struct Ticket {
    pub host: String,
    pub ticket: Secret,
    /// The base stations and bridges the connection reaches, by their
    /// uuid, with their kind.
    pub assets: Vec<(String, String)>,
}

/// One account's way to Ring.
#[derive(Debug, Clone)]
pub struct Ring {
    pub hosts: Hosts,
    pub client_id: String,
    /// This installation's id with Ring, made at the first sign-in.
    pub hardware_id: String,
}

impl Ring {
    fn token_request(&self, body: Value) -> Request {
        Request::post(format!("{}/oauth/token", self.hosts.oauth), LIMIT)
            .header("hardware_id", self.hardware_id.clone())
            .header("2fa-support", "true")
            .json(&body)
    }

    /// The sign-in with the e-mail address and the password, and with the
    /// code once Ring asked for one. The password goes in this request
    /// only.
    pub async fn sign_in(
        &self,
        client: &Client,
        email: &str,
        password: &Secret,
        code: Option<&str>,
    ) -> SignIn {
        let mut req = self.token_request(json!({
            "client_id": self.client_id,
            "scope": "client",
            "grant_type": "password",
            "username": email,
            "password": password.expose(),
        }));
        if let Some(c) = code {
            req = req.header("2fa-code", c.to_owned());
        }
        let now = homesm_base::time::now_ms();
        let r = match client.send(&req).await {
            Ok(r) => r,
            Err(e) => return SignIn::Failed(format!("Ring could not be reached: {e}")),
        };
        let body = r.json().unwrap_or(Value::Null);
        match r.status {
            200 => match Tokens::from_answer(&body, now, None) {
                Some(t) => SignIn::Tokens(t),
                None => SignIn::Failed("Ring's answer gave no token".into()),
            },
            412 => SignIn::Code(code_target(&body)),
            400 if code.is_some() => SignIn::BadCode,
            400 | 401 => SignIn::Refused(
                body.get("error_description")
                    .and_then(Value::as_str)
                    .unwrap_or("Ring did not accept the e-mail address or the password")
                    .chars()
                    .take(200)
                    .collect(),
            ),
            429 => SignIn::Wait(r.retry_after_ms(now).unwrap_or(60_000).clamp(1000, 3_600_000)),
            s => SignIn::Failed(format!("Ring answered {s}")),
        }
    }

    /// New tokens for the refresh token.
    pub async fn renew(&self, client: &Client, refresh: &Secret) -> Result<Tokens, TokenError> {
        let req = self.token_request(json!({
            "client_id": self.client_id,
            "scope": "client",
            "grant_type": "refresh_token",
            "refresh_token": refresh.expose(),
        }));
        let now = homesm_base::time::now_ms();
        let r = client
            .send(&req)
            .await
            .map_err(|e| TokenError::Failed(format!("Ring could not be reached: {e}")))?;
        let body = r.json();
        if r.status == 200 {
            return body
                .as_ref()
                .and_then(|v| Tokens::from_answer(v, now, Some(refresh)))
                .ok_or_else(|| TokenError::Failed("Ring's answer gave no token".into()));
        }
        Err(homesm_oauth::oauth::token_error("Ring", r.status, body.as_ref()))
    }

    async fn api(&self, client: &Client, req: Request) -> Result<homesm_modkit::https::Response, ApiError> {
        let r = client.send(&req).await.map_err(ApiError::Failed)?;
        match r.status {
            200..=299 => Ok(r),
            401 => Err(ApiError::Unauthorized),
            429 => Err(ApiError::TooMany(
                r.retry_after_ms(homesm_base::time::now_ms())
                    .unwrap_or(60_000)
                    .clamp(1000, 3_600_000),
            )),
            s => Err(ApiError::Failed(format!("Ring answered {s} to {}", req.shown()))),
        }
    }

    fn authed(req: Request, token: &Secret) -> Request {
        req.header("Authorization", format!("Bearer {}", token.expose()))
    }

    /// Tells Ring of this installation, once after signing in.
    pub async fn session(&self, client: &Client, token: &Secret) -> Result<(), ApiError> {
        let req = Request::post(format!("{}/clients_api/session", self.hosts.api), LIMIT).json(&json!({
            "device": {
                "hardware_id": self.hardware_id,
                "metadata": {"api_version": "11", "device_model": "homesm"},
                "os": "android"
            }
        }));
        self.api(client, Self::authed(req, token)).await.map(|_| ())
    }

    /// The account's devices.
    pub async fn devices(&self, client: &Client, token: &Secret) -> Result<Value, ApiError> {
        let req = Request::get(format!("{}/clients_api/ring_devices", self.hosts.api), LIMIT);
        let r = self.api(client, Self::authed(req, token)).await?;
        r.json()
            .filter(Value::is_object)
            .ok_or_else(|| ApiError::Failed("Ring's device list cannot be read".into()))
    }

    /// A camera's light on or off.
    pub async fn light(&self, client: &Client, token: &Secret, id: u64, on: bool) -> Result<(), ApiError> {
        let what = if on {
            "floodlight_light_on"
        } else {
            "floodlight_light_off"
        };
        let req = Request::new(
            Method::PUT,
            format!("{}/clients_api/doorbots/{id}/{what}", self.hosts.api),
            LIMIT,
        );
        self.api(client, Self::authed(req, token)).await.map(|_| ())
    }

    /// A camera's siren on for `seconds`, or off.
    pub async fn siren(
        &self,
        client: &Client,
        token: &Secret,
        id: u64,
        seconds: Option<u64>,
    ) -> Result<(), ApiError> {
        let url = match seconds {
            Some(s) => format!(
                "{}/clients_api/doorbots/{id}/siren_on?duration={s}",
                self.hosts.api
            ),
            None => format!("{}/clients_api/doorbots/{id}/siren_off", self.hosts.api),
        };
        let req = Request::new(Method::PUT, url, LIMIT);
        self.api(client, Self::authed(req, token)).await.map(|_| ())
    }

    /// A still picture the camera takes now.
    pub async fn snapshot(&self, client: &Client, token: &Secret, id: u64) -> Result<Vec<u8>, ApiError> {
        let req = Request::get(
            format!("{}/snapshots/next/{id}?extras=force", self.hosts.snaps),
            PICTURE_LIMIT,
        )
        .accept("image/jpeg")
        .timeout(PICTURE_TIMEOUT);
        let r = self.api(client, Self::authed(req, token)).await?;
        Ok(r.body)
    }

    /// A ticket for the alarm's connection at a location.
    pub async fn ticket(&self, client: &Client, token: &Secret, location: &str) -> Result<Ticket, ApiError> {
        let req = Request::post(
            format!(
                "{}/api/v1/clap/tickets?locationID={}",
                self.hosts.app,
                homesm_modkit::https::encode_component(location)
            ),
            LIMIT,
        );
        let r = self.api(client, Self::authed(req, token)).await?;
        let v = r.json().unwrap_or(Value::Null);
        let host = v.get("host").and_then(Value::as_str).filter(|h| valid_host(h));
        let ticket = v.get("ticket").and_then(Value::as_str).filter(|t| !t.is_empty());
        let assets = v
            .get("assets")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|x| {
                        let uuid = x.get("uuid")?.as_str()?;
                        let kind = x.get("kind").and_then(Value::as_str).unwrap_or_default();
                        Some((uuid.to_owned(), kind.to_owned()))
                    })
                    .take(8)
                    .collect()
            })
            .unwrap_or_default();
        match (host, ticket) {
            (Some(h), Some(t)) => Ok(Ticket {
                host: h.to_owned(),
                ticket: Secret::new(t),
                assets,
            }),
            _ => Err(ApiError::Failed(
                "Ring's ticket for the alarm cannot be read".into(),
            )),
        }
    }
}

/// A host name or `host:port` Ring named: letters, digits, dots, hyphens.
fn valid_host(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 253
        && h.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'))
}

/// Where Ring sent the code, in words: "+1•••••0123", "your e-mail".
fn code_target(body: &Value) -> String {
    let state = body.get("tsv_state").and_then(Value::as_str).unwrap_or_default();
    let phone = body
        .get("phone")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty());
    match (state, phone) {
        ("totp", _) => "your authenticator app".into(),
        ("email", Some(p)) => format!("your e-mail ({})", p.chars().take(80).collect::<String>()),
        ("email", None) => "your e-mail".into(),
        (_, Some(p)) => p.chars().take(40).collect(),
        _ => "your phone".into(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn where_the_code_went() {
        assert_eq!(
            code_target(&json!({"tsv_state": "sms", "phone": "+xxxxxxxxx12"})),
            "+xxxxxxxxx12"
        );
        assert_eq!(
            code_target(&json!({"tsv_state": "totp"})),
            "your authenticator app"
        );
        assert_eq!(
            code_target(&json!({"tsv_state": "email", "phone": "a***@b.c"})),
            "your e-mail (a***@b.c)"
        );
        assert_eq!(code_target(&json!({})), "your phone");
    }

    #[test]
    fn hosts_ring_names_are_checked() {
        assert!(valid_host("prd-alarm-us.ring.com"));
        assert!(valid_host("127.0.0.1:4000"));
        assert!(!valid_host("evil.com/path"));
        assert!(!valid_host(""));
    }
}
