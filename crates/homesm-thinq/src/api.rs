//! LG's ThinQ Connect API (`https://api-<region>.lgthinq.com`): the
//! requests this module makes, as LG publishes them, with the person's own
//! access token (a personal access token from LG's page) and LG's published
//! API key. Every answer is `{"messageId", "timestamp", "response": …}`, or
//! `{"error": {"code", "message"}}` with LG's code.

use base64::Engine;
use homesm_modkit::https::{Client, Method, Request};
use homesm_oauth::Secret;
use serde_json::{Value as Json, json};

/// LG's page where a person makes a personal access token.
pub const PAT_PAGE: &str = "https://connect-pat.lgthinq.com";
/// The API key LG publishes for clients of ThinQ Connect, in its own
/// client library (`thinqconnect`, Apache-2.0).
pub const API_KEY: &str = "v6GFvkweNo7DK7yD3ylIZ9w52aKBU0eJ7wLXkSR3";
/// What LG's push service registers a client as.
const CLIENT_BODY: &str =
    r#"{"type": "MQTT", "service-code": "SVC202", "device-type": "607", "allowExist": true}"#;
/// How long an event subscription lasts, in hours, the longest LG takes.
pub const EVENT_HOURS: i64 = 4464;
/// The largest answer taken.
pub const ANSWER_LIMIT: usize = 1024 * 1024;
/// Devices read at most.
pub const MAX_DEVICES: usize = 100;

/// LG's region for a country, as its client library lists them: `kic`
/// (Asia and Oceania), `aic` (the Americas), `eic` (Europe, Africa and the
/// Middle East).
pub fn region(country: &str) -> Option<&'static str> {
    const KIC: &[&str] = &[
        "AU", "BD", "CN", "HK", "ID", "IN", "JP", "KH", "KR", "LA", "LK", "MM", "MY", "NP", "NZ", "PH", "SG",
        "TH", "TW", "VN",
    ];
    const AIC: &[&str] = &[
        "AG", "AR", "AW", "BB", "BO", "BR", "BS", "BZ", "CA", "CL", "CO", "CR", "CU", "DM", "DO", "EC", "GD",
        "GT", "GY", "HN", "HT", "JM", "KN", "LC", "MX", "NI", "PA", "PE", "PR", "PY", "SR", "SV", "TT", "US",
        "UY", "VC", "VE",
    ];
    const EIC: &[&str] = &[
        "AE", "AF", "AL", "AM", "AO", "AT", "AZ", "BA", "BE", "BF", "BG", "BH", "BJ", "BY", "CD", "CF", "CG",
        "CH", "CI", "CM", "CV", "CY", "CZ", "DE", "DJ", "DK", "DZ", "EE", "EG", "ES", "ET", "FI", "FR", "GA",
        "GB", "GE", "GH", "GM", "GN", "GQ", "GR", "HR", "HU", "IE", "IL", "IQ", "IR", "IS", "IT", "JO", "KE",
        "KG", "KW", "KZ", "LB", "LR", "LT", "LU", "LV", "LY", "MA", "MD", "ME", "MK", "ML", "MR", "MT", "MU",
        "MW", "NE", "NG", "NL", "NO", "OM", "PK", "PL", "PS", "PT", "QA", "RO", "RS", "RU", "RW", "SA", "SD",
        "SE", "SI", "SK", "SL", "SN", "SO", "ST", "SY", "TD", "TG", "TN", "TR", "TZ", "UA", "UG", "UZ", "XK",
        "YE", "ZA", "ZM",
    ];
    let c = country.trim().to_ascii_uppercase();
    if KIC.contains(&c.as_str()) {
        Some("kic")
    } else if AIC.contains(&c.as_str()) {
        Some("aic")
    } else if EIC.contains(&c.as_str()) {
        Some("eic")
    } else {
        None
    }
}

/// Why a request did not give what was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiError {
    /// LG did not take the access token: the person makes a new one.
    Token(String),
    /// Too many requests.
    Busy(String),
    /// LG refused it, with its code and its reason in plain words.
    Refused(String, String),
    /// No answer, a server error, an answer that cannot be read.
    Failed(String),
}

impl ApiError {
    pub fn code(&self) -> Option<&str> {
        match self {
            ApiError::Refused(c, _) => Some(c),
            _ => None,
        }
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ApiError::Token(s) | ApiError::Busy(s) | ApiError::Refused(_, s) | ApiError::Failed(s) => {
                f.write_str(s)
            }
        }
    }
}

/// LG's codes in plain words, where a person can do something about them.
fn words(code: &str, message: &str) -> String {
    match code {
        "1222" => "The appliance is not connected to LG's cloud".into(),
        "2208" => "The appliance did not carry it out".into(),
        "2209" => "The appliance answered too late".into(),
        "2301" => "The appliance's remote control is off: turn it on at the appliance first".into(),
        "2302" => "The appliance cannot do that in its present state".into(),
        "2303" => "The appliance cannot do that while it shows an error".into(),
        "2304" => "The appliance cannot do that while it is off".into(),
        "2305" => "The appliance cannot do that in its present mode".into(),
        "1307" => "LG ThinQ does not serve this country".into(),
        "1304" => "The LG account has not accepted ThinQ's terms: accept them in the LG ThinQ app".into(),
        _ if !message.is_empty() => format!("LG said: {}", message.chars().take(200).collect::<String>()),
        _ => format!("LG refused it ({code})"),
    }
}

/// Where and as whom the module reaches LG.
#[derive(Clone)]
pub struct Api {
    /// `https://api-eic.lgthinq.com`, or the tests' fake.
    pub base: String,
    pub token: Secret,
    pub country: String,
    pub client_id: String,
    pub api_key: String,
}

impl std::fmt::Debug for Api {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Api")
            .field("base", &self.base)
            .field("country", &self.country)
            .finish()
    }
}

fn message_id() -> String {
    let mut b = [0u8; 16];
    let _ = homesm_base::ids::fill(&mut b);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

impl Api {
    async fn call(
        &self,
        c: &Client,
        method: Method,
        path: &str,
        body: Option<Json>,
        control: bool,
    ) -> Result<Json, ApiError> {
        let mut req = Request::new(method, format!("{}/{path}", self.base), ANSWER_LIMIT)
            .header("Authorization", format!("Bearer {}", self.token.expose()))
            .header("x-country", self.country.clone())
            .header("x-message-id", message_id())
            .header("x-client-id", self.client_id.clone())
            .header("x-api-key", self.api_key.clone())
            .header("x-service-phase", "OP");
        if control {
            req = req.header("x-conditional-control", "true");
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        let shown = req.shown();
        let r = c
            .send(&req)
            .await
            .map_err(|e| ApiError::Failed(format!("LG ThinQ could not be reached: {e}")))?;
        let v = r.json().unwrap_or(Json::Null);
        if (200..300).contains(&r.status) {
            return Ok(v.get("response").cloned().unwrap_or(Json::Null));
        }
        let code = v
            .pointer("/error/code")
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_owned();
        let message = v
            .pointer("/error/message")
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_owned();
        Err(match (r.status, code.as_str()) {
            (_, "1103" | "1218" | "1302" | "1303") | (401, _) => {
                ApiError::Token("LG did not take the access token".into())
            }
            (_, "1306") | (429, _) => ApiError::Busy("LG asks for fewer requests".into()),
            (_, c) if !c.is_empty() => ApiError::Refused(code.clone(), words(&code, &message)),
            (s, _) if s >= 500 => ApiError::Failed(format!("LG ThinQ answered {s} to {shown}")),
            (s, _) => ApiError::Refused(String::new(), format!("LG ThinQ answered {s}")),
        })
    }

    pub async fn devices(&self, c: &Client) -> Result<Vec<Json>, ApiError> {
        let v = self.call(c, Method::GET, "devices", None, false).await?;
        Ok(v.as_array()
            .map(|a| a.iter().take(MAX_DEVICES).cloned().collect())
            .unwrap_or_default())
    }

    pub async fn profile(&self, c: &Client, id: &str) -> Result<Json, ApiError> {
        self.call(
            c,
            Method::GET,
            &format!("devices/{}/profile", enc(id)),
            None,
            false,
        )
        .await
    }

    pub async fn state(&self, c: &Client, id: &str) -> Result<Json, ApiError> {
        self.call(c, Method::GET, &format!("devices/{}/state", enc(id)), None, false)
            .await
    }

    pub async fn control(&self, c: &Client, id: &str, payload: &Json) -> Result<(), ApiError> {
        self.call(
            c,
            Method::POST,
            &format!("devices/{}/control", enc(id)),
            Some(payload.clone()),
            true,
        )
        .await
        .map(|_| ())
    }

    /// Registers this client with LG's push service.
    pub async fn register(&self, c: &Client) -> Result<(), ApiError> {
        let body: Json = serde_json::from_str(CLIENT_BODY).unwrap_or(Json::Null);
        self.call(c, Method::POST, "client", Some(body), false)
            .await
            .map(|_| ())
    }

    pub async fn unregister(&self, c: &Client) -> Result<(), ApiError> {
        let body: Json = serde_json::from_str(CLIENT_BODY).unwrap_or(Json::Null);
        self.call(c, Method::DELETE, "client", Some(body), false)
            .await
            .map(|_| ())
    }

    /// Has LG sign the client's certificate: the certificate (PEM) and the
    /// topic its messages come on.
    pub async fn certificate(&self, c: &Client, csr: &str) -> Result<(String, String), ApiError> {
        let v = self
            .call(
                c,
                Method::POST,
                "client/certificate",
                Some(json!({"service-code": "SVC202", "csr": csr})),
                false,
            )
            .await?;
        let r = v.get("result").unwrap_or(&v);
        match (
            r.get("certificatePem").and_then(Json::as_str),
            r.get("subscriptions")
                .and_then(Json::as_array)
                .and_then(|s| s.first())
                .and_then(Json::as_str),
        ) {
            (Some(pem), Some(topic)) => Ok((pem.to_owned(), topic.to_owned())),
            _ => Err(ApiError::Failed("LG gave no client certificate".into())),
        }
    }

    /// LG's push server for this person: `mqtts://host:port`.
    pub async fn route(&self, c: &Client) -> Result<String, ApiError> {
        let v = self.call(c, Method::GET, "route", None, false).await?;
        v.get("mqttServer")
            .and_then(Json::as_str)
            .map(str::to_owned)
            .ok_or_else(|| ApiError::Failed("LG named no push server".into()))
    }

    /// Asks for the device's status changes (push) and its notifications
    /// (events); one already asked for counts as done.
    pub async fn subscribe(&self, c: &Client, id: &str) -> Result<(), ApiError> {
        let ok = |r: Result<Json, ApiError>| match r {
            Ok(_) => Ok(()),
            Err(e) if e.code() == Some("1207") => Ok(()),
            Err(e) => Err(e),
        };
        ok(self
            .call(
                c,
                Method::POST,
                &format!("push/{}/subscribe", enc(id)),
                None,
                false,
            )
            .await)?;
        ok(self
            .call(
                c,
                Method::POST,
                &format!("event/{}/subscribe", enc(id)),
                Some(json!({"expire": {"unit": "HOUR", "timer": EVENT_HOURS}})),
                false,
            )
            .await)
    }

    pub async fn unsubscribe(&self, c: &Client, id: &str) {
        let _ = self
            .call(
                c,
                Method::DELETE,
                &format!("push/{}/unsubscribe", enc(id)),
                None,
                false,
            )
            .await;
        let _ = self
            .call(
                c,
                Method::DELETE,
                &format!("event/{}/unsubscribe", enc(id)),
                None,
                false,
            )
            .await;
    }

    /// Asks for word of devices added, removed and renamed in the app.
    pub async fn subscribe_devices(&self, c: &Client) -> Result<(), ApiError> {
        match self.call(c, Method::POST, "push/devices", None, false).await {
            Ok(_) => Ok(()),
            Err(e) if e.code() == Some("1207") => Ok(()),
            Err(e) => Err(e),
        }
    }

    pub async fn unsubscribe_devices(&self, c: &Client) {
        let _ = self.call(c, Method::DELETE, "push/devices", None, false).await;
    }
}

fn enc(s: &str) -> String {
    homesm_modkit::https::encode_component(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regions_by_country() {
        assert_eq!(region("si"), Some("eic"));
        assert_eq!(region("US"), Some("aic"));
        assert_eq!(region("KR"), Some("kic"));
        assert_eq!(region("XX"), None);
        assert_eq!(message_id().len(), 22);
        assert!(words("2301", "").contains("remote control"));
        assert_eq!(words("9999", "Nope"), "LG said: Nope");
    }
}
