//! Amazon's sign-in and the Alexa web service, as Amazon's own Alexa app
//! and its web pages use them (`docs/modules/alexa.md`, "Amazon"). Amazon
//! publishes no developer interface for an account's Echo devices: what is
//! sent and read here is the shape of Amazon's own answers.
//!
//! - **Signing in:** Amazon's own sign-in page, with PKCE, as the app
//!   opens it ([`sign_in_url`]); the page Amazon ends on carries the code
//!   ([`code_from`]). [`Amazon::register`] trades it, with the verifier,
//!   for a refresh token and the web service's cookies.
//! - **The cookies** are renewed from the refresh token
//!   ([`Amazon::cookies`]); every request to the web service carries them
//!   with a `csrf` header of the same value as the `csrf` cookie.

use homesm_modkit::https::{Client, Method, Request, Response};
use homesm_oauth::Secret;
use serde_json::{Value, json};

/// The largest answer taken. The smart-home list (`/api/phoenix`) of a home
/// with many devices is the largest.
pub const LIMIT: usize = 4 * 1024 * 1024;

/// The identity of the program that signs in: the device type Amazon
/// knows for it, its name and version.
#[derive(Debug, Clone)]
pub struct App {
    pub device_type: String,
    pub name: String,
    pub version: String,
}

/// Where the module reaches Amazon: built from the country's domain, or
/// the tests' fakes.
#[derive(Debug, Clone)]
pub struct Hosts {
    /// `https://www.amazon.<domain>`: the sign-in page, the cookies.
    pub www: String,
    /// `https://api.amazon.<domain>`: registering.
    pub api: String,
    /// `https://alexa.amazon.<domain>`: the web service.
    pub alexa: String,
}

impl Hosts {
    pub fn for_domain(domain: &str) -> Hosts {
        Hosts {
            www: format!("https://www.amazon.{domain}"),
            api: format!("https://api.amazon.{domain}"),
            alexa: format!("https://alexa.amazon.{domain}"),
        }
    }
}

/// The countries offered at sign-in: (code, name, Amazon's domain, the
/// language Alexa speaks announcements in). Where Amazon serves a country
/// from another country's domain, as Home Assistant's table has it.
pub const COUNTRIES: &[(&str, &str, &str, &str)] = &[
    ("us", "United States", "com", "en-US"),
    ("gb", "United Kingdom", "co.uk", "en-GB"),
    ("de", "Germany", "de", "de-DE"),
    ("at", "Austria", "com", "de-DE"),
    ("fr", "France", "fr", "fr-FR"),
    ("it", "Italy", "it", "it-IT"),
    ("es", "Spain", "es", "es-ES"),
    ("nl", "Netherlands", "nl", "nl-NL"),
    ("be", "Belgium", "com.be", "nl-NL"),
    ("pl", "Poland", "com", "en-US"),
    ("ca", "Canada", "ca", "en-CA"),
    ("mx", "Mexico", "com.mx", "es-MX"),
    ("br", "Brazil", "com", "pt-BR"),
    ("in", "India", "in", "en-IN"),
    ("jp", "Japan", "co.jp", "ja-JP"),
    ("au", "Australia", "com.au", "en-AU"),
    ("nz", "New Zealand", "com.au", "en-AU"),
    ("tr", "Turkey", "com.tr", "tr-TR"),
    ("za", "South Africa", "co.za", "en-ZA"),
];

pub fn country(code: &str) -> Option<(&'static str, &'static str, &'static str, &'static str)> {
    COUNTRIES.iter().copied().find(|c| c.0 == code)
}

/// The app's client id for a device serial: `device:` and the hexadecimal
/// of `<serial>#<device type>`.
pub fn client_id(serial: &str, device_type: &str) -> String {
    let raw = format!("{serial}#{device_type}");
    format!(
        "device:{}",
        raw.bytes().map(|b| format!("{b:02x}")).collect::<String>()
    )
}

/// Amazon's handle for the app's sign-in page in a country.
fn assoc_handle(domain: &str) -> String {
    let base = "amzn_dp_project_dee_ios";
    let tail = match domain {
        "com" => return base.into(),
        "co.uk" => "uk",
        d => d.rsplit('.').next().unwrap_or(d),
    };
    format!("{base}_{tail}")
}

/// Amazon's sign-in page, as the app opens it.
pub fn sign_in_url(hosts: &Hosts, domain: &str, client_id: &str, challenge: &str, language: &str) -> String {
    let handle = assoc_handle(domain);
    let lang = language.replace('-', "_");
    let landing = format!("{}/ap/maplanding", hosts.www);
    let pairs: [(&str, &str); 17] = [
        ("openid.return_to", &landing),
        ("openid.assoc_handle", &handle),
        (
            "openid.identity",
            "http://specs.openid.net/auth/2.0/identifier_select",
        ),
        ("pageId", "amzn_dp_project_dee_ios"),
        ("accountStatusPolicy", "P1"),
        (
            "openid.claimed_id",
            "http://specs.openid.net/auth/2.0/identifier_select",
        ),
        ("openid.mode", "checkid_setup"),
        ("openid.ns.oa2", "http://www.amazon.com/ap/ext/oauth/2"),
        ("openid.oa2.client_id", client_id),
        ("openid.ns.pape", "http://specs.openid.net/extensions/pape/1.0"),
        ("openid.oa2.code_challenge_method", "S256"),
        ("openid.oa2.code_challenge", challenge),
        ("openid.oa2.scope", "device_auth_access"),
        ("openid.oa2.response_type", "code"),
        ("openid.ns", "http://specs.openid.net/auth/2.0"),
        ("openid.pape.max_auth_age", "0"),
        ("language", &lang),
    ];
    homesm_oauth::oauth::with_query(&format!("{}/ap/signin", hosts.www), &pairs)
}

/// The code from the address of the page Amazon ends the sign-in on
/// (`…/ap/maplanding?…&openid.oa2.authorization_code=…`). The error says
/// what to do, in plain words.
pub fn code_from(answer: &str) -> Result<String, String> {
    let a = answer.trim();
    if a.is_empty() {
        return Err("Paste the address of the page Amazon ended on.".into());
    }
    let q = a.split_once('?').map(|(_, q)| q).unwrap_or(a);
    let q = q.split('#').next().unwrap_or_default();
    let pairs = homesm_oauth::parse_query(q);
    let get = |k: &str| pairs.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    if get("openid.mode") == Some("cancel") {
        return Err("The sign-in was cancelled at Amazon. Start again.".into());
    }
    match get("openid.oa2.authorization_code") {
        Some(c) if !c.is_empty() && c.len() <= 512 => Ok(c.to_owned()),
        _ => Err(
            "That address has no code from Amazon. Copy the whole address of the page Amazon shows once you \
             are signed in (it has maplanding in it)."
                .into(),
        ),
    }
}

/// What registering gave.
#[derive(Debug, Clone)]
pub struct Registered {
    pub refresh: Secret,
    pub cookies: Vec<(String, Secret)>,
    pub customer_id: String,
}

/// Why a request to Amazon did not work.
#[derive(Debug, Clone, PartialEq)]
pub enum AmazonError {
    /// Amazon refused the sign-in or the cookies.
    Refused(String),
    /// Too many requests: wait this long, in milliseconds.
    TooMany(i64),
    Failed(String),
}

impl std::fmt::Display for AmazonError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AmazonError::Refused(s) | AmazonError::Failed(s) => f.write_str(s),
            AmazonError::TooMany(_) => f.write_str("Amazon asked to wait"),
        }
    }
}

/// The cookies of an answer's list of `{"Name", "Value"}`.
fn cookie_list(v: Option<&Value>) -> Vec<(String, Secret)> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|c| {
                    let n = c.get("Name")?.as_str()?;
                    let v = c.get("Value")?.as_str()?;
                    let ok = !n.is_empty()
                        && n.bytes().all(|b| b.is_ascii_graphic() && b != b'=' && b != b';')
                        && v.bytes().all(|b| b.is_ascii_graphic() && b != b';');
                    ok.then(|| (n.to_owned(), Secret::new(v.trim_matches('"'))))
                })
                .take(64)
                .collect()
        })
        .unwrap_or_default()
}

/// One account's way to Amazon.
#[derive(Debug, Clone)]
pub struct Amazon {
    pub hosts: Hosts,
    pub app: App,
    pub domain: String,
    pub serial: String,
}

impl Amazon {
    fn failed(&self, e: String) -> AmazonError {
        AmazonError::Failed(format!("Amazon could not be reached: {e}"))
    }

    /// Registers this installation with the code and the verifier.
    pub async fn register(
        &self,
        client: &Client,
        code: &str,
        verifier: &Secret,
    ) -> Result<Registered, AmazonError> {
        let body = json!({
            "requested_extensions": ["device_info", "customer_info"],
            "cookies": {"website_cookies": [], "domain": format!(".amazon.{}", self.domain)},
            "registration_data": {
                "domain": "Device",
                "app_version": self.app.version,
                "device_type": self.app.device_type,
                "device_name": "%FIRST_NAME%'s%DUPE_STRATEGY_1ST%HomeSM",
                "os_version": "16.6",
                "device_serial": self.serial,
                "device_model": "iPhone",
                "app_name": self.app.name,
                "software_version": "1"
            },
            "auth_data": {
                "use_global_authentication": "true",
                "client_id": client_id(&self.serial, &self.app.device_type),
                "authorization_code": code,
                "code_verifier": verifier.expose(),
                "code_algorithm": "SHA-256",
                "client_domain": "DeviceLegacy"
            },
            "user_context_map": {},
            "requested_token_type": ["bearer", "mac_dms", "website_cookies"]
        });
        let req = Request::post(format!("{}/auth/register", self.hosts.api), LIMIT).json(&body);
        let r = client.send(&req).await.map_err(|e| self.failed(e))?;
        let v = r.json().unwrap_or(Value::Null);
        let ok = v.pointer("/response/success");
        match (r.status, ok) {
            (200, Some(s)) => {
                let refresh = s
                    .pointer("/tokens/bearer/refresh_token")
                    .and_then(Value::as_str)
                    .filter(|t| !t.is_empty())
                    .ok_or_else(|| AmazonError::Failed("Amazon's answer gave no token".into()))?;
                Ok(Registered {
                    refresh: Secret::new(refresh),
                    cookies: cookie_list(s.pointer("/tokens/website_cookies")),
                    customer_id: s
                        .get("customer_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .chars()
                        .take(64)
                        .collect(),
                })
            }
            (429, _) => Err(AmazonError::TooMany(60_000)),
            (s, _) if s >= 500 => Err(AmazonError::Failed(format!("Amazon answered {s}"))),
            _ => Err(AmazonError::Refused(
                v.pointer("/response/error/message")
                    .and_then(Value::as_str)
                    .unwrap_or("Amazon did not take the sign-in")
                    .chars()
                    .take(200)
                    .collect(),
            )),
        }
    }

    /// The web service's cookies, new, for the refresh token.
    pub async fn cookies(
        &self,
        client: &Client,
        refresh: &Secret,
    ) -> Result<Vec<(String, Secret)>, AmazonError> {
        let www = format!("www.amazon.{}", self.domain);
        let body = homesm_oauth::form(&[
            ("app_name", &self.app.name),
            ("requested_token_type", "auth_cookies"),
            ("domain", &www),
            ("source_token_type", "refresh_token"),
            ("source_token", refresh.expose()),
        ]);
        let req = Request::post(format!("{}/ap/exchangetoken/cookies", self.hosts.www), LIMIT)
            .header(
                "x-amzn-identity-auth-domain",
                format!("api.amazon.{}", self.domain),
            )
            .body("application/x-www-form-urlencoded", body);
        let r = client.send(&req).await.map_err(|e| self.failed(e))?;
        let v = r.json().unwrap_or(Value::Null);
        match r.status {
            200 => {
                let list = v.pointer("/response/tokens/cookies").and_then(Value::as_object);
                let cookies: Vec<(String, Secret)> = list
                    .map(|m| m.values().flat_map(|l| cookie_list(Some(l))).collect())
                    .unwrap_or_default();
                if cookies.is_empty() {
                    Err(AmazonError::Failed("Amazon's answer gave no cookies".into()))
                } else {
                    Ok(cookies)
                }
            }
            400 | 401 | 403 => Err(AmazonError::Refused(
                v.pointer("/response/error/message")
                    .and_then(Value::as_str)
                    .unwrap_or("Amazon no longer accepts the sign-in")
                    .chars()
                    .take(200)
                    .collect(),
            )),
            429 => Err(AmazonError::TooMany(
                r.retry_after_ms(homesm_base::time::now_ms()).unwrap_or(60_000),
            )),
            s => Err(AmazonError::Failed(format!("Amazon answered {s}"))),
        }
    }
}

/// A `csrf` value as Amazon sets it: letters, digits and a few signs, at
/// most 64.
pub fn valid_csrf(c: &str) -> bool {
    !c.is_empty()
        && c.len() <= 64
        && c.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'=' | b'+' | b'/'))
}

/// The web service with an account's cookies.
#[derive(Debug, Clone)]
pub struct Alexa {
    pub base: String,
    pub cookies: Vec<(String, Secret)>,
    pub csrf: Secret,
}

impl Alexa {
    fn request(&self, method: Method, path: &str) -> Request {
        let mut cookie: Vec<String> = self
            .cookies
            .iter()
            .filter(|(n, _)| n != "csrf")
            .map(|(n, v)| format!("{n}={}", v.expose()))
            .collect();
        cookie.push(format!("csrf={}", self.csrf.expose()));
        Request::new(method, format!("{}{path}", self.base), LIMIT)
            .header("Cookie", cookie.join("; "))
            .header("csrf", self.csrf.expose().to_owned())
            .header("Referer", format!("{}/spa/index.html", self.base))
            .header("Origin", self.base.clone())
    }

    async fn send(&self, client: &Client, req: Request) -> Result<Response, AmazonError> {
        let shown = req.shown();
        let r = client
            .send(&req)
            .await
            .map_err(|e| AmazonError::Failed(format!("Alexa could not be reached: {e}")))?;
        match r.status {
            200..=299 => Ok(r),
            401 | 403 => Err(AmazonError::Refused("Alexa refused the sign-in".into())),
            429 => Err(AmazonError::TooMany(
                r.retry_after_ms(homesm_base::time::now_ms())
                    .unwrap_or(60_000)
                    .clamp(1000, 3_600_000),
            )),
            s => Err(AmazonError::Failed(format!("Alexa answered {s} to {shown}"))),
        }
    }

    async fn json(&self, client: &Client, req: Request) -> Result<Value, AmazonError> {
        let r = self.send(client, req).await?;
        r.json()
            .ok_or_else(|| AmazonError::Failed("Alexa's answer cannot be read".into()))
    }

    /// The account's devices, and the `csrf` Amazon set with them, when it
    /// set one: the web service gives its pages theirs in a cookie.
    pub async fn devices(&self, client: &Client) -> Result<(Value, Option<String>), AmazonError> {
        let req = self
            .request(Method::GET, "/api/devices-v2/device?cached=true")
            .cookies();
        let r = self.send(client, req).await?;
        let csrf = r.cookie("csrf").filter(|c| valid_csrf(c)).map(str::to_owned);
        let v = r
            .json()
            .ok_or_else(|| AmazonError::Failed("Alexa's answer cannot be read".into()))?;
        Ok((v, csrf))
    }

    pub async fn dnd(&self, client: &Client) -> Result<Value, AmazonError> {
        self.json(client, self.request(Method::GET, "/api/dnd/device-status-list"))
            .await
    }

    pub async fn set_dnd(
        &self,
        client: &Client,
        serial: &str,
        device_type: &str,
        on: bool,
    ) -> Result<(), AmazonError> {
        let req = self
            .request(Method::PUT, "/api/dnd/status")
            .json(&json!({"deviceSerialNumber": serial, "deviceType": device_type, "enabled": on}));
        self.send(client, req).await.map(|_| ())
    }

    fn device_query(serial: &str, device_type: &str) -> String {
        format!(
            "deviceSerialNumber={}&deviceType={}",
            homesm_modkit::https::encode_component(serial),
            homesm_modkit::https::encode_component(device_type)
        )
    }

    pub async fn player(
        &self,
        client: &Client,
        serial: &str,
        device_type: &str,
    ) -> Result<Value, AmazonError> {
        let path = format!(
            "/api/np/player?{}&screenWidth=1440",
            Self::device_query(serial, device_type)
        );
        self.json(client, self.request(Method::GET, &path)).await
    }

    pub async fn media(
        &self,
        client: &Client,
        serial: &str,
        device_type: &str,
        command: &str,
    ) -> Result<(), AmazonError> {
        let path = format!("/api/np/command?{}", Self::device_query(serial, device_type));
        let req = self.request(Method::POST, &path).json(&json!({"type": command}));
        self.send(client, req).await.map(|_| ())
    }

    /// Runs a sequence (speaking, an announcement, the volume) at once.
    pub async fn sequence(&self, client: &Client, sequence: &Value) -> Result<(), AmazonError> {
        let req = self.request(Method::POST, "/api/behaviors/preview").json(&json!({
            "behaviorId": "PREVIEW",
            "sequenceJson": sequence.to_string(),
            "status": "ENABLED"
        }));
        self.send(client, req).await.map(|_| ())
    }

    /// The account's smart-home list, with the Echo devices' own sensors.
    pub async fn smart_home(&self, client: &Client) -> Result<Value, AmazonError> {
        self.json(client, self.request(Method::GET, "/api/phoenix")).await
    }

    pub async fn states(&self, client: &Client, entities: &[String]) -> Result<Value, AmazonError> {
        let requests: Vec<Value> = entities
            .iter()
            .map(|e| json!({"entityId": e, "entityType": "APPLIANCE"}))
            .collect();
        let req = self
            .request(Method::POST, "/api/phoenix/state")
            .json(&json!({"stateRequests": requests}));
        self.json(client, req).await
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn the_sign_in_page_and_its_code() {
        let h = Hosts::for_domain("de");
        assert_eq!(h.alexa, "https://alexa.amazon.de");
        let cid = client_id("ABC", "A2X");
        assert_eq!(cid, "device:41424323413258");
        let u = sign_in_url(&h, "de", &cid, "chal", "de-DE");
        assert!(u.starts_with(
            "https://www.amazon.de/ap/signin?openid.return_to=https%3A%2F%2Fwww.amazon.de%2Fap%2Fmaplanding"
        ));
        assert!(u.contains("openid.assoc_handle=amzn_dp_project_dee_ios_de"));
        assert!(u.contains("openid.oa2.code_challenge=chal&"));
        assert!(u.contains("language=de_DE"));
        assert!(u.len() < 2000);
        assert_eq!(assoc_handle("com"), "amzn_dp_project_dee_ios");
        assert_eq!(assoc_handle("co.uk"), "amzn_dp_project_dee_ios_uk");
        assert_eq!(assoc_handle("com.au"), "amzn_dp_project_dee_ios_au");
        let landed = "https://www.amazon.de/ap/maplanding?openid.assoc_handle=x&openid.oa2.authorization_code=ANcode%2B1&openid.mode=id_res";
        assert_eq!(code_from(landed).unwrap(), "ANcode+1");
        assert!(
            code_from("https://www.amazon.de/ap/maplanding?openid.mode=cancel")
                .unwrap_err()
                .contains("cancelled")
        );
        assert!(code_from("https://www.amazon.de/").is_err());
        assert!(code_from("").is_err());
    }

    #[test]
    fn cookies_from_answers() {
        let c = cookie_list(Some(&json!([
            {"Name": "session-id", "Value": "1-2"},
            {"Name": "at-main", "Value": "\"Atza|x\""},
            {"Name": "bad;name", "Value": "x"},
            {"Name": "ok", "Value": "has;semicolon"}
        ])));
        assert_eq!(c.len(), 2);
        assert_eq!(c[1].1.expose(), "Atza|x");
        let a = Alexa {
            base: "https://alexa.amazon.de".into(),
            cookies: c,
            csrf: Secret::new("123"),
        };
        let r = a.request(Method::GET, "/api/x");
        let cookie = &r.headers.iter().find(|(n, _)| n == "Cookie").unwrap().1;
        assert_eq!(cookie, "session-id=1-2; at-main=Atza|x; csrf=123");
        assert!(r.headers.iter().any(|(n, v)| n == "csrf" && v == "123"));
    }
}
