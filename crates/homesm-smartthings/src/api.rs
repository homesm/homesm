//! SmartThings' API (`https://api.smartthings.com`): the requests this
//! module makes, as SmartThings publishes them, and its event stream
//! (server-sent events). Every request carries the access token as a
//! bearer token and asks for the API version that has the event stream.

use homesm_modkit::https::{Client, Method, Request};
use homesm_oauth::oauth::{App, TokenError, Tokens, token_error};
use homesm_oauth::{Secret, form};
use serde_json::{Value as Json, json};

pub const API: &str = "https://api.smartthings.com";
pub const AUTHORIZE: &str = "https://api.smartthings.com/oauth/authorize";
pub const TOKEN: &str = "https://auth-global.api.smartthings.com/oauth/token";
/// The API version with the event stream.
pub const ACCEPT: &str = "application/vnd.smartthings+json;v=20250122";
/// What the sign-in asks the person to allow: their devices (read, control,
/// run), their locations and the event stream.
pub const SCOPES: &[&str] = &[
    "r:devices:*",
    "w:devices:*",
    "x:devices:*",
    "r:locations:*",
    "r:installedapps",
    "sse",
];
/// The largest answer taken: a page of the device list.
pub const ANSWER_LIMIT: usize = 2 * 1024 * 1024;
/// Devices read at most.
pub const MAX_DEVICES: usize = 300;
/// Pages of the device list read at most.
const MAX_PAGES: usize = 20;
/// The longest event of the stream.
pub const MAX_EVENT: usize = 64 * 1024;

/// Why a request did not give what was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiError {
    /// 401: the token is not taken; renew it, or sign in again.
    Auth(String),
    /// 403, 409, 422: SmartThings refused it, with its reason.
    Refused(String),
    /// 429: too many requests.
    Busy(String),
    /// No answer, a server error, an answer that cannot be read.
    Failed(String),
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ApiError::Auth(s) | ApiError::Refused(s) | ApiError::Busy(s) | ApiError::Failed(s) => {
                f.write_str(s)
            }
        }
    }
}

/// SmartThings' own words for a refusal: `{"error": {"message": …}}`.
fn said(body: &[u8]) -> Option<String> {
    let v: Json = serde_json::from_slice(body).ok()?;
    let e = v.get("error")?;
    let m = e
        .get("details")
        .and_then(Json::as_array)
        .and_then(|d| d.first())
        .and_then(|d| d.get("message"))
        .or_else(|| e.get("message"))?
        .as_str()?;
    Some(m.chars().take(200).collect())
}

async fn send(c: &Client, req: Request) -> Result<Json, ApiError> {
    let shown = req.shown();
    let r = c
        .send(&req)
        .await
        .map_err(|e| ApiError::Failed(format!("SmartThings could not be reached: {e}")))?;
    match r.status {
        200..=299 => {
            if r.body.is_empty() {
                Ok(Json::Null)
            } else {
                r.json()
                    .ok_or_else(|| ApiError::Failed(format!("SmartThings' answer to {shown} cannot be read")))
            }
        }
        401 => Err(ApiError::Auth("SmartThings did not take the sign-in".into())),
        403 | 409 | 422 => {
            Err(ApiError::Refused(said(&r.body).unwrap_or_else(|| {
                format!("SmartThings refused it ({})", r.status)
            })))
        }
        429 => Err(ApiError::Busy("SmartThings asks for fewer requests".into())),
        s => Err(ApiError::Failed(format!("SmartThings answered {s} to {shown}"))),
    }
}

fn request(method: Method, url: String, token: &Secret) -> Request {
    let mut r =
        Request::new(method, url, ANSWER_LIMIT).header("Authorization", format!("Bearer {}", token.expose()));
    r.accept = ACCEPT;
    r
}

/// Trades the code from SmartThings' sign-in page for tokens, and the
/// installed app SmartThings made for the sign-in (`installed_app_id`).
pub async fn exchange(
    c: &Client,
    app: &App,
    code: &str,
    verifier: &Secret,
) -> Result<(Tokens, Option<String>), TokenError> {
    let mut req = Request::post(app.token_url.clone(), 64 * 1024);
    let mut pairs = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", app.redirect_uri.as_str()),
        ("code_verifier", verifier.expose()),
    ];
    match &app.client_secret {
        Some(s) => {
            use base64::Engine;
            let b =
                base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", app.client_id, s.expose()));
            req = req.header("Authorization", format!("Basic {b}"));
        }
        None => pairs.push(("client_id", app.client_id.as_str())),
    }
    let req = req.body("application/x-www-form-urlencoded", form(&pairs));
    let r = c
        .send(&req)
        .await
        .map_err(|e| TokenError::Failed(format!("SmartThings could not be reached: {e}")))?;
    let body = r.json();
    if r.status != 200 {
        return Err(token_error("SmartThings", r.status, body.as_ref()));
    }
    let now = homesm_base::time::now_ms();
    let v = body.ok_or_else(|| TokenError::Failed("SmartThings' answer cannot be read".into()))?;
    let t = Tokens::from_answer(&v, now, None)
        .ok_or_else(|| TokenError::Failed("SmartThings gave no token".into()))?;
    let app_id = v
        .get("installed_app_id")
        .and_then(Json::as_str)
        .map(str::to_owned);
    Ok((t, app_id))
}

/// The person's locations (their SmartThings homes): id and name.
pub async fn locations(c: &Client, base: &str, token: &Secret) -> Result<Vec<(String, String)>, ApiError> {
    let v = send(c, request(Method::GET, format!("{base}/v1/locations"), token)).await?;
    Ok(v.get("items")
        .and_then(Json::as_array)
        .map(|items| {
            items
                .iter()
                .take(20)
                .filter_map(|l| {
                    Some((
                        l.get("locationId")?.as_str()?.to_owned(),
                        l.get("name")
                            .and_then(Json::as_str)
                            .unwrap_or("Home")
                            .chars()
                            .take(60)
                            .collect(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default())
}

/// The location's devices, page by page.
pub async fn devices(c: &Client, base: &str, token: &Secret, location: &str) -> Result<Vec<Json>, ApiError> {
    let mut url = format!(
        "{base}/v1/devices?locationId={}",
        homesm_modkit::https::encode_component(location)
    );
    let mut out = Vec::new();
    for _ in 0..MAX_PAGES {
        let v = send(c, request(Method::GET, url.clone(), token)).await?;
        if let Some(items) = v.get("items").and_then(Json::as_array) {
            out.extend(items.iter().cloned());
        }
        if out.len() >= MAX_DEVICES {
            out.truncate(MAX_DEVICES);
            break;
        }
        // The next page is followed only on SmartThings' own host.
        match v.pointer("/_links/next/href").and_then(Json::as_str) {
            Some(next) if next.starts_with(base) => url = next.to_owned(),
            _ => break,
        }
    }
    Ok(out)
}

pub async fn device(c: &Client, base: &str, token: &Secret, id: &str) -> Result<Json, ApiError> {
    send(
        c,
        request(
            Method::GET,
            format!("{base}/v1/devices/{}", homesm_modkit::https::encode_component(id)),
            token,
        ),
    )
    .await
}

pub async fn status(c: &Client, base: &str, token: &Secret, id: &str) -> Result<Json, ApiError> {
    send(
        c,
        request(
            Method::GET,
            format!(
                "{base}/v1/devices/{}/status",
                homesm_modkit::https::encode_component(id)
            ),
            token,
        ),
    )
    .await
}

/// Whether SmartThings says the device is online.
pub async fn online(c: &Client, base: &str, token: &Secret, id: &str) -> Result<bool, ApiError> {
    let v = send(
        c,
        request(
            Method::GET,
            format!(
                "{base}/v1/devices/{}/health",
                homesm_modkit::https::encode_component(id)
            ),
            token,
        ),
    )
    .await?;
    Ok(v.get("state").and_then(Json::as_str) != Some("OFFLINE"))
}

/// Sends commands to a device: what SmartThings says of each (`ACCEPTED`,
/// `COMPLETED`, `FAILED`).
pub async fn command(
    c: &Client,
    base: &str,
    token: &Secret,
    id: &str,
    commands: &[Json],
) -> Result<Vec<String>, ApiError> {
    let req = request(
        Method::POST,
        format!(
            "{base}/v1/devices/{}/commands",
            homesm_modkit::https::encode_component(id)
        ),
        token,
    )
    .json(&json!({ "commands": commands }));
    let v = send(c, req).await?;
    Ok(v.get("results")
        .and_then(Json::as_array)
        .map(|r| {
            r.iter()
                .filter_map(|x| x.get("status").and_then(Json::as_str).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default())
}

/// Makes an event subscription for the location's device events, their
/// lifecycle and health: its id and the address of its stream.
pub async fn subscribe(
    c: &Client,
    base: &str,
    token: &Secret,
    location: &str,
    installed_app: &str,
) -> Result<(String, String), ApiError> {
    let req = request(Method::POST, format!("{base}/subscriptions"), token).json(&json!({
        "name": "homesm",
        "version": 20250122,
        "clientDeviceId": format!("iapp_{installed_app}"),
        "subscriptionFilters": [{
            "type": "LOCATIONIDS",
            "value": [location],
            "eventType": ["DEVICE_EVENT", "DEVICE_LIFECYCLE_EVENT", "DEVICE_HEALTH_EVENT"]
        }]
    }));
    let v = send(c, req).await?;
    match (
        v.get("subscriptionId").and_then(Json::as_str),
        v.get("registrationUrl").and_then(Json::as_str),
    ) {
        (Some(id), Some(url)) => Ok((id.to_owned(), url.to_owned())),
        _ => Err(ApiError::Failed("SmartThings gave no event subscription".into())),
    }
}

pub async fn unsubscribe(c: &Client, base: &str, token: &Secret, id: &str) -> Result<(), ApiError> {
    send(
        c,
        request(
            Method::DELETE,
            format!(
                "{base}/subscriptions/{}",
                homesm_modkit::https::encode_component(id)
            ),
            token,
        ),
    )
    .await
    .map(|_| ())
}

/// Opens the event stream of a subscription.
pub async fn open_stream(
    c: &Client,
    url: &str,
    token: &Secret,
) -> Result<homesm_modkit::https::Streaming, ApiError> {
    let mut req = Request::get(url, MAX_EVENT).header("Authorization", format!("Bearer {}", token.expose()));
    req.accept = "text/event-stream";
    let s = c
        .stream(&req)
        .await
        .map_err(|e| ApiError::Failed(format!("SmartThings' event stream could not be opened: {e}")))?;
    match s.status {
        200 => Ok(s),
        401 => Err(ApiError::Auth(
            "SmartThings did not take the sign-in for its event stream".into(),
        )),
        st => Err(ApiError::Failed(format!(
            "SmartThings' event stream answered {st}"
        ))),
    }
}

/// Reads server-sent events (the WHATWG's EventSource format): `event:`
/// and `data:` lines, an empty line ending each event, `:` lines kept for
/// liveness only.
#[derive(Debug, Default)]
pub struct Sse {
    buf: Vec<u8>,
    event: String,
    data: String,
    /// The current event became too long and is skipped.
    skipping: bool,
}

impl Sse {
    /// Takes bytes as they come; gives the events they complete.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<(String, String)> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        while let Some(i) = self.buf.iter().position(|&b| b == b'\n') {
            let mut line: Vec<u8> = self.buf.drain(..=i).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            let line = String::from_utf8_lossy(&line).into_owned();
            if line.is_empty() {
                if !self.skipping && !self.data.is_empty() {
                    let ev = if self.event.is_empty() {
                        "message".to_owned()
                    } else {
                        std::mem::take(&mut self.event)
                    };
                    out.push((ev, std::mem::take(&mut self.data)));
                }
                self.event.clear();
                self.data.clear();
                self.skipping = false;
                continue;
            }
            if line.starts_with(':') {
                continue;
            }
            let (field, value) = line.split_once(':').unwrap_or((line.as_str(), ""));
            let value = value.strip_prefix(' ').unwrap_or(value);
            match field {
                "event" => self.event = value.chars().take(64).collect(),
                "data" => {
                    if self.data.len() + value.len() >= MAX_EVENT {
                        self.skipping = true;
                        self.data.clear();
                    } else if !self.skipping {
                        if !self.data.is_empty() {
                            self.data.push('\n');
                        }
                        self.data.push_str(value);
                    }
                }
                _ => {}
            }
        }
        if self.buf.len() > MAX_EVENT {
            self.buf.clear();
            self.skipping = true;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn server_sent_events_are_read() {
        let mut s = Sse::default();
        assert!(
            s.feed(b": keepalive\n\nevent: DEVICE_EVENT\ndata: {\"a\":")
                .is_empty()
        );
        let out = s.feed(b"1}\r\n\r\nevent: CONTROL_EVENT\ndata: welcome\n\ndata: x\ndata: y\n\n");
        assert_eq!(
            out,
            vec![
                ("DEVICE_EVENT".into(), "{\"a\":1}".into()),
                ("CONTROL_EVENT".into(), "welcome".into()),
                ("message".into(), "x\ny".into())
            ]
        );
        let big = format!("data: {}\n", "x".repeat(MAX_EVENT));
        assert!(s.feed(big.as_bytes()).is_empty());
        assert!(s.feed(b"\nevent: E\ndata: ok\n\n") == vec![("E".to_owned(), "ok".to_owned())]);
    }

    #[test]
    fn refusals_are_read() {
        assert_eq!(
            said(br#"{"requestId":"1","error":{"code":"ConstraintViolationError","message":"m","details":[{"code":"x","message":"Not allowed while running"}]}}"#),
            Some("Not allowed while running".into())
        );
        assert_eq!(said(b"nope"), None);
    }
}
