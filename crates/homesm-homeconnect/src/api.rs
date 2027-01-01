//! Home Connect's API: signing in with the device flow, renewing the
//! tokens, the appliances, their status, settings, programs and commands,
//! and the event stream; within Home Connect's published rate limits.
//!
//! Every request carries `Accept: application/vnd.bsh.sdk.v1+json` and
//! `Accept-Language: en-GB`, so that the programs' names come in English; a
//! body is `{"data": …}` of the same type, an error `{"error": {"key",
//! "description"}}`.

use std::collections::VecDeque;

use homesm_modkit::https::{Client, Method, Request, Response, Streaming};
use homesm_oauth::Secret;
use homesm_oauth::oauth::{DeviceAnswer, DeviceCode, TokenError, Tokens, token_error};
use serde_json::{Value as Json, json};

use crate::store::Program;

pub const API_URL: &str = "https://api.home-connect.com";
/// What the module asks to do: know the appliances, read them, start and
/// stop their programs, change their settings.
pub const SCOPES: &str = "IdentifyAppliance Monitor Control Settings";
const TYPE: &str = "application/vnd.bsh.sdk.v1+json";
/// The largest answer taken.
const LIMIT: usize = 512 * 1024;

/// Home Connect's limits per client and account: 50 requests a minute,
/// 1,000 a day, 5 program starts and 5 stops a minute.
pub const PER_MINUTE: usize = 50;
pub const PER_DAY: usize = 1000;
pub const STARTS_PER_MINUTE: usize = 5;
pub const STOPS_PER_MINUTE: usize = 5;
const MINUTE_MS: i64 = 60_000;
const DAY_MS: i64 = 24 * 3600 * 1000;
/// How long a 429 without `Retry-After` holds requests off.
const DEFAULT_RETRY_MS: i64 = 60_000;

/// What the project registered with Home Connect.
#[derive(Debug, Clone)]
pub struct Registration {
    pub client_id: String,
    pub client_secret: Option<Secret>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ApiError {
    /// The sign-in has ended: the person signs in again.
    SignedOut(String),
    /// Too many requests: none is sent for this long.
    Limited { wait_ms: i64, text: String },
    /// Home Connect refused this request, in its own words.
    Refused { status: u16, key: String, text: String },
    /// Not reached, a server error, an answer that cannot be read.
    Failed(String),
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ApiError::SignedOut(t) | ApiError::Failed(t) => f.write_str(t),
            ApiError::Limited { text, .. } | ApiError::Refused { text, .. } => f.write_str(text),
        }
    }
}

/// What a request counts against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Plain,
    Start,
    Stop,
}

/// The requests sent in the last minute and day, and a hold from a 429.
#[derive(Debug, Default)]
pub struct Budget {
    minute: VecDeque<i64>,
    day: VecDeque<i64>,
    starts: VecDeque<i64>,
    stops: VecDeque<i64>,
    held_until: i64,
}

fn wait_in(q: &mut VecDeque<i64>, now: i64, window: i64, max: usize) -> i64 {
    while q.front().is_some_and(|t| now - t >= window) {
        q.pop_front();
    }
    if q.len() < max {
        0
    } else {
        q.front().map_or(0, |t| t + window - now)
    }
}

impl Budget {
    /// How long until a request of this kind may be sent: 0 for now.
    pub fn wait_ms(&mut self, now: i64, kind: Kind) -> i64 {
        let mut w = (self.held_until - now).max(0);
        w = w.max(wait_in(&mut self.minute, now, MINUTE_MS, PER_MINUTE));
        w = w.max(wait_in(&mut self.day, now, DAY_MS, PER_DAY));
        match kind {
            Kind::Start => w = w.max(wait_in(&mut self.starts, now, MINUTE_MS, STARTS_PER_MINUTE)),
            Kind::Stop => w = w.max(wait_in(&mut self.stops, now, MINUTE_MS, STOPS_PER_MINUTE)),
            Kind::Plain => {}
        }
        w
    }
    pub fn spend(&mut self, now: i64, kind: Kind) {
        self.minute.push_back(now);
        self.day.push_back(now);
        match kind {
            Kind::Start => self.starts.push_back(now),
            Kind::Stop => self.stops.push_back(now),
            Kind::Plain => {}
        }
    }
    pub fn hold(&mut self, until: i64) {
        self.held_until = self.held_until.max(until);
    }
}

/// An appliance in the account's list.
#[derive(Debug, Clone, PartialEq)]
pub struct Listed {
    pub id: String,
    pub name: String,
    pub brand: String,
    pub vib: String,
    pub enumber: String,
    pub kind: String,
    pub connected: bool,
}

/// A value an appliance reports: a status, a setting or an option.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub key: String,
    pub value: Json,
    pub unit: Option<String>,
}

/// The token endpoint's requests.
fn token_request(base: &str, pairs: &[(&str, &str)]) -> Request {
    Request::post(format!("{base}/security/oauth/token"), 64 * 1024)
        .body("application/x-www-form-urlencoded", homesm_oauth::form(pairs))
}

async fn token_answer(client: &Client, req: Request, old: Option<&Secret>) -> Result<Tokens, TokenError> {
    let now = homesm_base::time::now_ms();
    let r = client
        .send(&req)
        .await
        .map_err(|e| TokenError::Failed(format!("Home Connect could not be reached: {e}")))?;
    let body = r.json();
    if r.status == 200 {
        return body
            .as_ref()
            .and_then(|v| Tokens::from_answer(v, now, old))
            .ok_or_else(|| TokenError::Failed("Home Connect's answer gave no token".into()));
    }
    Err(token_error("Home Connect", r.status, body.as_ref()))
}

/// Asks for a device code (the device flow's first request).
pub async fn device_start(client: &Client, base: &str, reg: &Registration) -> Result<DeviceCode, TokenError> {
    let req = Request::post(format!("{base}/security/oauth/device_authorization"), 64 * 1024).body(
        "application/x-www-form-urlencoded",
        homesm_oauth::form(&[("client_id", &reg.client_id), ("scope", SCOPES)]),
    );
    let r = client
        .send(&req)
        .await
        .map_err(|e| TokenError::Failed(format!("Home Connect could not be reached: {e}")))?;
    let v = r.json();
    if r.status != 200 {
        return Err(token_error("Home Connect", r.status, v.as_ref()));
    }
    let v = v.ok_or_else(|| TokenError::Failed("Home Connect's answer cannot be read".into()))?;
    let s = |k: &str| v.get(k).and_then(Json::as_str).map(str::to_owned);
    let now = homesm_base::time::now_ms();
    match (s("device_code"), s("user_code"), s("verification_uri")) {
        (Some(d), Some(u), Some(uri)) => Ok(DeviceCode {
            device_code: Secret::new(d),
            user_code: u,
            verification_uri: uri,
            verification_uri_complete: s("verification_uri_complete"),
            expires_at: now
                + v.get("expires_in")
                    .and_then(Json::as_i64)
                    .unwrap_or(300)
                    .clamp(60, 3600)
                    * 1000,
            interval_ms: v.get("interval").and_then(Json::as_i64).unwrap_or(5).clamp(1, 60) * 1000,
        }),
        _ => Err(TokenError::Failed("Home Connect's answer gave no code".into())),
    }
}

/// Asks once whether the person entered the code. Home Connect's grant
/// type is `device_code`, as its documentation writes it.
pub async fn device_ask(
    client: &Client,
    base: &str,
    reg: &Registration,
    code: &DeviceCode,
) -> Result<DeviceAnswer, TokenError> {
    let req = token_request(
        base,
        &[
            ("grant_type", "device_code"),
            ("device_code", code.device_code.expose()),
            ("client_id", &reg.client_id),
        ],
    );
    let now = homesm_base::time::now_ms();
    let r = client
        .send(&req)
        .await
        .map_err(|e| TokenError::Failed(format!("Home Connect could not be reached: {e}")))?;
    let body = r.json();
    if r.status == 200 {
        return body
            .as_ref()
            .and_then(|v| Tokens::from_answer(v, now, None))
            .map(DeviceAnswer::Done)
            .ok_or_else(|| TokenError::Failed("Home Connect's answer gave no token".into()));
    }
    match body.as_ref().and_then(|v| v.get("error")).and_then(Json::as_str) {
        Some("authorization_pending") => Ok(DeviceAnswer::Pending),
        Some("slow_down") => Ok(DeviceAnswer::SlowDown),
        Some("expired_token") => Ok(DeviceAnswer::Expired),
        Some("access_denied") => Ok(DeviceAnswer::Denied),
        _ => Err(token_error("Home Connect", r.status, body.as_ref())),
    }
}

/// New tokens for the refresh token: `grant_type`, `refresh_token` and the
/// client's secret, as Home Connect's documentation writes it.
pub async fn refresh(
    client: &Client,
    base: &str,
    reg: &Registration,
    refresh: &Secret,
) -> Result<Tokens, TokenError> {
    let mut pairs = vec![
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh.expose()),
    ];
    match &reg.client_secret {
        Some(s) => pairs.push(("client_secret", s.expose())),
        None => pairs.push(("client_id", &reg.client_id)),
    }
    token_answer(client, token_request(base, &pairs), Some(refresh)).await
}

/// The API with the person's tokens.
pub struct Api {
    pub base: String,
    reg: Registration,
    pub tokens: Tokens,
    /// When the tokens were given.
    pub issued_at: i64,
    /// The tokens were renewed since the module last kept them.
    pub renewed: bool,
    pub budget: Budget,
}

fn error_of(r: &Response) -> (String, String) {
    let v = r.json();
    let e = v.as_ref().and_then(|v| v.get("error"));
    let key = e
        .and_then(|e| e.get("key"))
        .and_then(Json::as_str)
        .unwrap_or_default()
        .to_owned();
    let text = e
        .and_then(|e| e.get("description"))
        .and_then(Json::as_str)
        .map(|s| s.chars().take(200).collect::<String>())
        .unwrap_or_else(|| format!("Home Connect answered {}", r.status));
    (key, text)
}

fn items(v: &Json, list: &str) -> Vec<Item> {
    v.pointer(&format!("/data/{list}"))
        .and_then(Json::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|i| {
                    Some(Item {
                        key: i.get("key")?.as_str()?.to_owned(),
                        value: i.get("value").cloned().unwrap_or(Json::Null),
                        unit: i.get("unit").and_then(Json::as_str).map(str::to_owned),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

impl Api {
    pub fn new(base: String, reg: Registration, tokens: Tokens, issued_at: i64) -> Api {
        Api {
            base,
            reg,
            tokens,
            issued_at,
            renewed: false,
            budget: Budget::default(),
        }
    }

    /// Renews the tokens now.
    pub async fn renew(&mut self, client: &Client) -> Result<(), ApiError> {
        let Some(r) = self.tokens.refresh.clone() else {
            return Err(ApiError::SignedOut("Home Connect gave no refresh token".into()));
        };
        let now = homesm_base::time::now_ms();
        match refresh(client, &self.base, &self.reg, &r).await {
            Ok(t) => {
                self.tokens = t;
                self.issued_at = now;
                self.renewed = true;
                Ok(())
            }
            Err(TokenError::Refused(t)) => Err(ApiError::SignedOut(t)),
            Err(TokenError::Failed(t)) => Err(ApiError::Failed(t)),
        }
    }

    /// Sends one request: a 401 renews the tokens once and sends it again.
    pub async fn send(
        &mut self,
        client: &Client,
        method: Method,
        path: &str,
        body: Option<Json>,
        kind: Kind,
    ) -> Result<Response, ApiError> {
        for attempt in 0..2 {
            let now = homesm_base::time::now_ms();
            let wait = self.budget.wait_ms(now, kind);
            if wait > 0 {
                return Err(ApiError::Limited {
                    wait_ms: wait,
                    text: format!(
                        "Home Connect's request limit was reached; try again in {} s",
                        (wait + 999) / 1000
                    ),
                });
            }
            self.budget.spend(now, kind);
            let mut req = Request::new(method.clone(), format!("{}/api{path}", self.base), LIMIT)
                .accept(TYPE)
                .header("Authorization", self.tokens.bearer())
                .header("Accept-Language", "en-GB");
            if let Some(b) = &body {
                req = req.body(TYPE, json!({ "data": b }).to_string().into_bytes());
            }
            let r = client
                .send(&req)
                .await
                .map_err(|e| ApiError::Failed(format!("Home Connect could not be reached: {e}")))?;
            match r.status {
                200..=299 => return Ok(r),
                401 if attempt == 0 => self.renew(client).await?,
                401 => return Err(ApiError::SignedOut(error_of(&r).1)),
                429 => {
                    let wait = r
                        .retry_after_ms(now)
                        .unwrap_or(DEFAULT_RETRY_MS)
                        .clamp(1000, 24 * 3600 * 1000);
                    self.budget.hold(now + wait);
                    return Err(ApiError::Limited {
                        wait_ms: wait,
                        text: error_of(&r).1,
                    });
                }
                400..=499 => {
                    let (key, text) = error_of(&r);
                    return Err(ApiError::Refused {
                        status: r.status,
                        key,
                        text,
                    });
                }
                _ => return Err(ApiError::Failed(format!("Home Connect answered {}", r.status))),
            }
        }
        Err(ApiError::Failed(
            "Home Connect did not take the renewed token".into(),
        ))
    }

    async fn get(&mut self, client: &Client, path: &str) -> Result<Json, ApiError> {
        let r = self.send(client, Method::GET, path, None, Kind::Plain).await?;
        r.json()
            .ok_or_else(|| ApiError::Failed("Home Connect's answer cannot be read".into()))
    }

    pub async fn appliances(&mut self, client: &Client) -> Result<Vec<Listed>, ApiError> {
        let v = self.get(client, "/homeappliances").await?;
        let list = v
            .pointer("/data/homeappliances")
            .and_then(Json::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(list
            .iter()
            .filter_map(|a| {
                let s = |k: &str| a.get(k).and_then(Json::as_str).unwrap_or_default().to_owned();
                let id = s("haId");
                (!id.is_empty()).then(|| Listed {
                    id,
                    name: s("name"),
                    brand: s("brand"),
                    vib: s("vib"),
                    enumber: s("enumber"),
                    kind: s("type"),
                    connected: a.get("connected").and_then(Json::as_bool).unwrap_or(false),
                })
            })
            .collect())
    }

    pub async fn status(&mut self, client: &Client, id: &str) -> Result<Vec<Item>, ApiError> {
        Ok(items(
            &self.get(client, &format!("/homeappliances/{id}/status")).await?,
            "status",
        ))
    }

    pub async fn settings(&mut self, client: &Client, id: &str) -> Result<Vec<Item>, ApiError> {
        Ok(items(
            &self
                .get(client, &format!("/homeappliances/{id}/settings"))
                .await?,
            "settings",
        ))
    }

    /// The programs it offers now; none while it cannot say (409: switched
    /// off, a door open).
    pub async fn programs(&mut self, client: &Client, id: &str) -> Result<Option<Vec<Program>>, ApiError> {
        match self
            .get(client, &format!("/homeappliances/{id}/programs/available"))
            .await
        {
            Ok(v) => Ok(Some(
                v.pointer("/data/programs")
                    .and_then(Json::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|p| {
                                let key = p.get("key")?.as_str()?.to_owned();
                                let name = p
                                    .get("name")
                                    .and_then(Json::as_str)
                                    .map(str::to_owned)
                                    .unwrap_or_else(|| key.rsplit('.').next().unwrap_or(&key).to_owned());
                                Some(Program { key, name })
                            })
                            .take(64)
                            .collect()
                    })
                    .unwrap_or_default(),
            )),
            Err(ApiError::Refused {
                status: 409 | 404, ..
            }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// The program that runs, with its options (the time left, the
    /// progress); none when none runs.
    pub async fn active(
        &mut self,
        client: &Client,
        id: &str,
    ) -> Result<Option<(String, Vec<Item>)>, ApiError> {
        match self
            .get(client, &format!("/homeappliances/{id}/programs/active"))
            .await
        {
            Ok(v) => Ok(v
                .pointer("/data/key")
                .and_then(Json::as_str)
                .map(|k| (k.to_owned(), items(&v, "options")))),
            Err(ApiError::Refused {
                status: 404 | 409, ..
            }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub async fn selected(&mut self, client: &Client, id: &str) -> Result<Option<String>, ApiError> {
        match self
            .get(client, &format!("/homeappliances/{id}/programs/selected"))
            .await
        {
            Ok(v) => Ok(v.pointer("/data/key").and_then(Json::as_str).map(str::to_owned)),
            Err(ApiError::Refused {
                status: 404 | 409, ..
            }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub async fn commands(&mut self, client: &Client, id: &str) -> Result<Vec<String>, ApiError> {
        match self.get(client, &format!("/homeappliances/{id}/commands")).await {
            Ok(v) => Ok(v
                .pointer("/data/commands")
                .and_then(Json::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|c| c.get("key").and_then(Json::as_str).map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()),
            Err(ApiError::Refused {
                status: 404 | 409, ..
            }) => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    /// The power state that turns it off: `Off` where it has one, else
    /// `Standby`.
    pub async fn power_off(&mut self, client: &Client, id: &str) -> Result<String, ApiError> {
        let v = self
            .get(
                client,
                &format!("/homeappliances/{id}/settings/{}", crate::model::POWER),
            )
            .await?;
        let allowed: Vec<String> = v
            .pointer("/data/constraints/allowedvalues")
            .and_then(Json::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|x| crate::model::tail(x).map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        Ok(if allowed.iter().any(|a| a == "Off") || allowed.is_empty() {
            "Off".into()
        } else {
            "Standby".into()
        })
    }

    pub async fn start(&mut self, client: &Client, id: &str, program: &str) -> Result<(), ApiError> {
        self.send(
            client,
            Method::PUT,
            &format!("/homeappliances/{id}/programs/active"),
            Some(json!({ "key": program })),
            Kind::Start,
        )
        .await
        .map(|_| ())
    }

    pub async fn stop(&mut self, client: &Client, id: &str) -> Result<(), ApiError> {
        self.send(
            client,
            Method::DELETE,
            &format!("/homeappliances/{id}/programs/active"),
            None,
            Kind::Stop,
        )
        .await
        .map(|_| ())
    }

    pub async fn command(&mut self, client: &Client, id: &str, key: &str) -> Result<(), ApiError> {
        self.send(
            client,
            Method::PUT,
            &format!("/homeappliances/{id}/commands/{key}"),
            Some(json!({ "key": key, "value": true })),
            Kind::Plain,
        )
        .await
        .map(|_| ())
    }

    pub async fn set(&mut self, client: &Client, id: &str, key: &str, value: Json) -> Result<(), ApiError> {
        self.send(
            client,
            Method::PUT,
            &format!("/homeappliances/{id}/settings/{key}"),
            Some(json!({ "key": key, "value": value })),
            Kind::Plain,
        )
        .await
        .map(|_| ())
    }

    /// Opens the event stream of every appliance (one request).
    pub async fn events(&mut self, client: &Client) -> Result<Streaming, ApiError> {
        let now = homesm_base::time::now_ms();
        let wait = self.budget.wait_ms(now, Kind::Plain);
        if wait > 0 {
            return Err(ApiError::Limited {
                wait_ms: wait,
                text: "Home Connect's request limit was reached".into(),
            });
        }
        self.budget.spend(now, Kind::Plain);
        let req = Request::get(format!("{}/api/homeappliances/events", self.base), LIMIT)
            .accept("text/event-stream")
            .header("Authorization", self.tokens.bearer())
            .header("Accept-Language", "en-GB");
        let s = client.stream(&req).await.map_err(|e| {
            ApiError::Failed(format!("Home Connect's event stream could not be reached: {e}"))
        })?;
        match s.status {
            200 => Ok(s),
            401 => Err(ApiError::SignedOut(
                "Home Connect did not take the token for the event stream".into(),
            )),
            429 => {
                let wait = s.head().retry_after_ms(now).unwrap_or(DEFAULT_RETRY_MS);
                self.budget.hold(now + wait);
                Err(ApiError::Limited {
                    wait_ms: wait,
                    text: "too many event streams are open".into(),
                })
            }
            st => Err(ApiError::Failed(format!(
                "Home Connect's event stream answered {st}"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_budget_keeps_home_connects_limits() {
        let mut b = Budget::default();
        let t0 = 1_000_000;
        for i in 0..PER_MINUTE {
            assert_eq!(b.wait_ms(t0 + i as i64, Kind::Plain), 0);
            b.spend(t0 + i as i64, Kind::Plain);
        }
        assert_eq!(b.wait_ms(t0 + 100, Kind::Plain), 60_000 - 100);
        assert_eq!(
            b.wait_ms(t0 + 60_000, Kind::Plain),
            0,
            "the first one left the minute"
        );
        let mut b = Budget::default();
        for i in 0..STARTS_PER_MINUTE {
            b.spend(t0 + i as i64, Kind::Start);
        }
        assert!(b.wait_ms(t0 + 10, Kind::Start) > 0);
        assert_eq!(b.wait_ms(t0 + 10, Kind::Stop), 0);
        assert_eq!(b.wait_ms(t0 + 10, Kind::Plain), 0);
        b.hold(t0 + 5000);
        assert_eq!(b.wait_ms(t0 + 10, Kind::Plain), 4990);
        assert_eq!(b.day.len(), STARTS_PER_MINUTE);
    }

    #[test]
    fn items_are_read() {
        let v = serde_json::json!({"data": {"status": [
            {"key": "BSH.Common.Status.DoorState", "value": "BSH.Common.EnumType.DoorState.Closed"},
            {"key": "Cooking.Oven.Status.CurrentCavityTemperature", "value": 21.5, "unit": "°C"},
            {"value": 1}
        ]}});
        let i = items(&v, "status");
        assert_eq!(i.len(), 2);
        assert_eq!(i[1].unit.as_deref(), Some("°C"));
    }
}
