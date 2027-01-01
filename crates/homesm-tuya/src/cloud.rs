//! Tuya's device-sharing API (`docs/modules/tuya.md`, "Signing in" and
//! "Tuya's cloud"), as Tuya's own `tuya-device-sharing-sdk` (MIT) uses it:
//!
//! - **Signing in** on Tuya's login host: a QR code token for the user code
//!   the Smart Life app shows, then, once the app has scanned it, the
//!   tokens, the terminal id and the API host of the person's region.
//! - **Every other request** goes to that host, signed and encrypted: a
//!   request id, a key from it and the refresh token (MD5), a secret from
//!   both (HMAC-SHA256); the query and the body as AES-GCM with the secret;
//!   an HMAC-SHA256 of the headers and both over all. The answer's `result`
//!   is AES-GCM with the same secret.
//! - **The access token** lasts as long as Tuya says (about two hours) and
//!   is renewed with the refresh token a minute before it ends.

use std::collections::BTreeMap;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::crypto;
use crate::https::{Client, encode_query};
use crate::model::{Spec, Specs};

/// Tuya's login host for device sharing.
pub const LOGIN_URL: &str = "https://apigw.iotbing.com";
/// The app's own scheme in the QR code: the Smart Life and Tuya Smart apps
/// sign the person in when they scan it.
pub const QR_PREFIX: &str = "tuyaSmart--qrLogin?token=";

/// What failed, in words a person can act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloudError {
    /// No connection or no answer: tried again later.
    Network(String),
    /// Tuya refused the request: its code and message.
    Refused { code: String, msg: String },
    /// The tokens are no longer valid: the person must sign in again.
    SignedOut(String),
    /// An answer this module cannot read.
    Answer(String),
}

impl std::fmt::Display for CloudError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CloudError::Network(s) | CloudError::Answer(s) | CloudError::SignedOut(s) => f.write_str(s),
            CloudError::Refused { code, msg } => write!(f, "Tuya refused it: {msg} ({code})"),
        }
    }
}

/// Tuya's codes that mean the tokens are gone (the person signed HomeSM
/// out in the app, or the refresh token expired).
fn signed_out(code: &str) -> bool {
    matches!(code, "1010" | "1011" | "1012")
}

fn refused(v: &Value) -> CloudError {
    let code = match &v["code"] {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    };
    let msg = v["msg"]
        .as_str()
        .unwrap_or("no reason given")
        .chars()
        .take(200)
        .collect();
    if signed_out(&code) {
        CloudError::SignedOut(format!("Tuya no longer accepts this sign-in: {msg} ({code})"))
    } else {
        CloudError::Refused { code, msg }
    }
}

/// The tokens and where they are used. Kept only in the module's secrets
/// file; never logged (`Debug` shows none of them).
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tokens {
    pub uid: String,
    pub access: String,
    pub refresh: String,
    /// When the access token ends, in milliseconds.
    pub expires: i64,
    /// The API host of the person's region (`https://apigw.tuyaeu.com`).
    pub endpoint: String,
    pub terminal: String,
    pub user_code: String,
}

impl std::fmt::Debug for Tokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tokens")
            .field("endpoint", &self.endpoint)
            .field("expires", &self.expires)
            .finish_non_exhaustive()
    }
}

/// Signing in.
#[derive(Debug, Clone)]
pub struct Login {
    pub url: String,
    pub client_id: String,
    pub schema: String,
}

impl Login {
    /// A QR code token for the person's user code.
    pub async fn qr_token(&self, http: &mut Client, user_code: &str) -> Result<String, CloudError> {
        let url = format!(
            "{}/v1.0/m/life/home-assistant/qrcode/tokens?clientid={}&usercode={}&schema={}",
            self.url,
            encode_query(&self.client_id),
            encode_query(user_code),
            encode_query(&self.schema)
        );
        let v = plain(http, "POST", &url).await?;
        v["result"]["qrcode"]
            .as_str()
            .filter(|t| !t.is_empty() && t.len() <= 256)
            .map(str::to_owned)
            .ok_or_else(|| CloudError::Answer("Tuya gave no QR code".into()))
    }

    /// Whether the app scanned the code: the tokens when it did.
    pub async fn result(
        &self,
        http: &mut Client,
        token: &str,
        user_code: &str,
    ) -> Result<Tokens, CloudError> {
        let url = format!(
            "{}/v1.0/m/life/home-assistant/qrcode/tokens/{}?clientid={}&usercode={}",
            self.url,
            encode_query(token),
            encode_query(&self.client_id),
            encode_query(user_code)
        );
        let v = plain(http, "GET", &url).await?;
        let r = &v["result"];
        let s = |k: &str| {
            r[k].as_str()
                .map(str::to_owned)
                .filter(|x| !x.is_empty() && x.len() <= 512)
        };
        let t = v["t"].as_i64().unwrap_or_else(homesm_base::time::now_ms);
        let missing = || CloudError::Answer("Tuya's answer to the sign-in lacks the tokens".into());
        Ok(Tokens {
            uid: s("uid").ok_or_else(missing)?,
            access: s("access_token").ok_or_else(missing)?,
            refresh: s("refresh_token").ok_or_else(missing)?,
            expires: t.saturating_add(r["expire_time"].as_i64().unwrap_or(7200).saturating_mul(1000)),
            endpoint: s("endpoint")
                .ok_or_else(missing)?
                .trim_end_matches('/')
                .to_owned(),
            terminal: s("terminal_id").ok_or_else(missing)?,
            user_code: user_code.to_owned(),
        })
    }
}

/// A request to the login host: plain JSON.
async fn plain(http: &mut Client, method: &str, url: &str) -> Result<Value, CloudError> {
    let res = http
        .send(method, url, &[], None)
        .await
        .map_err(CloudError::Network)?;
    let v: Value = serde_json::from_slice(&res.body).map_err(|_| {
        CloudError::Answer(format!(
            "Tuya's login answered with status {} and no JSON",
            res.status
        ))
    })?;
    if v["success"].as_bool() != Some(true) {
        return Err(refused(&v));
    }
    Ok(v)
}

/// A random request id in the form of a UUID (version 4).
fn request_id() -> String {
    let mut b: [u8; 16] = crypto::random();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = crypto::hex(&b);
    format!(
        "{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    )
}

/// The keys of one request: from its id and the refresh token.
pub struct Keys {
    pub hash_key: String,
    pub secret: String,
}

pub fn keys(rid: &str, refresh: &str) -> Keys {
    let hash_key = crypto::md5_hex(format!("{rid}{refresh}").as_bytes());
    let secret = crypto::hex(&crypto::hmac_sha256(rid.as_bytes(), hash_key.as_bytes()))[..16].to_owned();
    Keys { hash_key, secret }
}

/// AES-GCM with the secret: base64 of the nonce, then base64 of the
/// ciphertext and its tag.
pub fn seal(secret: &str, nonce: &[u8; 12], text: &[u8]) -> String {
    let c = crypto::gcm_seal(secret.as_bytes(), nonce, &[], text).unwrap_or_default();
    format!("{}{}", B64.encode(nonce), B64.encode(c))
}

/// Opens an answer's `result`: base64 of the nonce, the ciphertext and the
/// tag.
pub fn open(secret: &str, text: &str) -> Result<Vec<u8>, CloudError> {
    let raw = B64
        .decode(text.trim())
        .map_err(|_| CloudError::Answer("Tuya's answer is not readable".into()))?;
    if raw.len() < 28 {
        return Err(CloudError::Answer("Tuya's answer is too short".into()));
    }
    let mut iv = [0u8; 12];
    iv.copy_from_slice(&raw[..12]);
    crypto::gcm_open(secret.as_bytes(), &iv, &[], &raw[12..])
        .map_err(|_| CloudError::Answer("Tuya's answer cannot be opened".into()))
}

/// The nonce alphabet Tuya's SDK draws from.
fn nonce() -> [u8; 12] {
    const A: &[u8] = b"ABCDEFGHJKMNPQRSTWXYZabcdefhijkmnprstwxyz2345678";
    let r: [u8; 12] = crypto::random();
    r.map(|b| A[b as usize % A.len()])
}

/// The signature over the headers that have a value, joined by `||`, then
/// the encrypted query and body.
pub fn sign(hash_key: &str, headers: &[(&str, &str)], query: &str, body: &str) -> String {
    let mut s = headers
        .iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("||");
    s.push_str(query);
    s.push_str(body);
    crypto::hex(&crypto::hmac_sha256(hash_key.as_bytes(), s.as_bytes()))
}

/// Requests the module makes at most in a burst, and how many it may make
/// again each second after one: 200 at once (a first sign-in with 50
/// devices), then one a second.
pub const BURST: f64 = 200.0;
pub const PER_SECOND: f64 = 1.0;

/// The signed-in account's API.
pub struct Api {
    pub client_id: String,
    pub tokens: Tokens,
    /// Set when the tokens were renewed and must be saved.
    pub renewed: bool,
    /// Requests that may be made now ([`BURST`], refilled at [`PER_SECOND`]).
    room: f64,
    filled: tokio::time::Instant,
}

impl Api {
    pub fn new(client_id: String, tokens: Tokens) -> Api {
        Api {
            client_id,
            tokens,
            renewed: false,
            room: BURST,
            filled: tokio::time::Instant::now(),
        }
    }

    /// Waits until a request may be made.
    async fn pace(&mut self) {
        let now = tokio::time::Instant::now();
        self.room = (self.room + now.duration_since(self.filled).as_secs_f64() * PER_SECOND).min(BURST);
        self.filled = now;
        if self.room < 1.0 {
            let wait = (1.0 - self.room) / PER_SECOND;
            tokio::time::sleep(std::time::Duration::from_secs_f64(wait)).await;
            self.room = 1.0;
            self.filled = tokio::time::Instant::now();
        }
        self.room -= 1.0;
    }

    /// One request; `params` go into the query, `body` into the body, both
    /// encrypted. Gives the answer's `result`, opened.
    pub async fn call(
        &mut self,
        http: &mut Client,
        method: &str,
        path: &str,
        params: Option<Value>,
        body: Option<Value>,
    ) -> Result<Value, CloudError> {
        if !path.starts_with("/v1.0/m/token/") {
            self.renew_if_due(http).await?;
        }
        self.raw(http, method, path, params, body).await.map(|(r, _)| r)
    }

    async fn raw(
        &mut self,
        http: &mut Client,
        method: &str,
        path: &str,
        params: Option<Value>,
        body: Option<Value>,
    ) -> Result<(Value, i64), CloudError> {
        self.pace().await;
        let rid = request_id();
        let k = keys(&rid, &self.tokens.refresh);
        let enc = |v: Option<Value>| -> String {
            match v {
                Some(Value::Object(m)) if !m.is_empty() => seal(
                    &k.secret,
                    &nonce(),
                    serde_json::to_string(&m).unwrap_or_default().as_bytes(),
                ),
                _ => String::new(),
            }
        };
        let query = enc(params);
        let body = enc(body);
        let t = homesm_base::time::now_ms().to_string();
        let headers = [
            ("X-appKey", self.client_id.as_str()),
            ("X-requestId", rid.as_str()),
            ("X-sid", ""),
            ("X-time", t.as_str()),
            ("X-token", self.tokens.access.as_str()),
        ];
        let signature = sign(&k.hash_key, &headers, &query, &body);
        let mut url = format!("{}{}", self.tokens.endpoint, path);
        if !query.is_empty() {
            url.push_str("?encdata=");
            url.push_str(&encode_query(&query));
        }
        let mut hs: Vec<(&str, String)> = headers.iter().map(|(n, v)| (*n, (*v).to_owned())).collect();
        hs.push(("X-sign", signature));
        let payload = (!body.is_empty()).then(|| json!({ "encdata": body }).to_string());
        let res = http
            .send(method, &url, &hs, payload.as_deref().map(str::as_bytes))
            .await
            .map_err(CloudError::Network)?;
        if res.status >= 500 {
            return Err(CloudError::Network(format!(
                "Tuya answered with status {}",
                res.status
            )));
        }
        let v: Value = serde_json::from_slice(&res.body).map_err(|_| {
            CloudError::Answer(format!("Tuya answered with status {} and no JSON", res.status))
        })?;
        if v["success"].as_bool() != Some(true) {
            return Err(refused(&v));
        }
        let t = v["t"].as_i64().unwrap_or_else(homesm_base::time::now_ms);
        let result = match &v["result"] {
            Value::String(s) if !s.is_empty() => {
                let plain = open(&k.secret, s)?;
                serde_json::from_slice(&plain)
                    .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&plain).into_owned()))
            }
            other => other.clone(),
        };
        Ok((result, t))
    }

    /// Renews the access token a minute before it ends.
    pub async fn renew_if_due(&mut self, http: &mut Client) -> Result<(), CloudError> {
        if self.tokens.expires - 60_000 > homesm_base::time::now_ms() {
            return Ok(());
        }
        let path = format!("/v1.0/m/token/{}", encode_query(&self.tokens.refresh));
        let (r, t) = self.raw(http, "GET", &path, None, None).await?;
        let s = |k: &str| {
            r[k].as_str()
                .map(str::to_owned)
                .filter(|x| !x.is_empty() && x.len() <= 512)
        };
        match (s("accessToken"), s("refreshToken")) {
            (Some(a), Some(rt)) => {
                self.tokens.access = a;
                self.tokens.refresh = rt;
                self.tokens.expires =
                    t.saturating_add(r["expireTime"].as_i64().unwrap_or(7200).saturating_mul(1000));
                if let Some(u) = s("uid") {
                    self.tokens.uid = u;
                }
                self.renewed = true;
                Ok(())
            }
            _ => Err(CloudError::Answer("Tuya renewed no token".into())),
        }
    }

    /// The person's homes (their owner ids).
    pub async fn homes(&mut self, http: &mut Client) -> Result<Vec<String>, CloudError> {
        let r = self
            .call(http, "GET", "/v1.0/m/life/users/homes", None, None)
            .await?;
        Ok(list(&r)
            .iter()
            .filter_map(|h| match &h["ownerId"] {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .take(MAX_HOMES)
            .collect())
    }

    /// A home's devices.
    pub async fn devices(&mut self, http: &mut Client, home: &str) -> Result<Vec<Listed>, CloudError> {
        let r = self
            .call(
                http,
                "GET",
                "/v1.0/m/life/ha/home/devices",
                Some(json!({ "homeId": home })),
                None,
            )
            .await?;
        Ok(list(&r).iter().filter_map(|d| Listed::parse(d, home)).collect())
    }

    /// Some devices by id (one that was just added in the app).
    pub async fn devices_by_id(
        &mut self,
        http: &mut Client,
        ids: &[String],
        home: &str,
    ) -> Result<Vec<Listed>, CloudError> {
        let r = self
            .call(
                http,
                "GET",
                "/v1.0/m/life/ha/devices/detail",
                Some(json!({ "devIds": ids.join(",") })),
                None,
            )
            .await?;
        Ok(list(&r).iter().filter_map(|d| Listed::parse(d, home)).collect())
    }

    /// What a device's data points are, how they map to the local
    /// protocol's numbers, and which are reported as increments: four
    /// requests.
    pub async fn details(&mut self, http: &mut Client, id: &str) -> Result<Details, CloudError> {
        let spec = self
            .call(
                http,
                "GET",
                &format!("/v1.1/m/life/{id}/specifications"),
                None,
                None,
            )
            .await?;
        let status = self
            .call(
                http,
                "GET",
                &format!("/v1.0/m/life/devices/{id}/status"),
                None,
                None,
            )
            .await?;
        let custom = self
            .call(
                http,
                "GET",
                &format!("/v1.0/m/life/ha/{id}/code/custom-type"),
                None,
                None,
            )
            .await
            .unwrap_or(Value::Null);
        let types = self
            .call(
                http,
                "GET",
                &format!("/v1.0/m/life/ha/{id}/dp-report-types"),
                None,
                None,
            )
            .await
            .unwrap_or(Value::Null);
        Ok(Details::parse(&spec, &status, &custom, &types))
    }

    /// Sends data point values by code.
    pub async fn command(
        &mut self,
        http: &mut Client,
        id: &str,
        values: &[(String, Value)],
    ) -> Result<(), CloudError> {
        let commands: Vec<Value> = values
            .iter()
            .map(|(c, v)| json!({ "code": c, "value": v }))
            .collect();
        self.call(
            http,
            "POST",
            &format!("/v1.1/m/thing/{id}/commands"),
            None,
            Some(json!({ "commands": commands })),
        )
        .await
        .map(|_| ())
    }

    /// Where and how to reach Tuya's push service: about two hours each.
    pub async fn push_config(&mut self, http: &mut Client) -> Result<PushConfig, CloudError> {
        let link = format!("homesm.{}", request_id());
        let r = self
            .call(
                http,
                "POST",
                "/v1.0/m/life/ha/access/config",
                None,
                Some(json!({ "linkId": link })),
            )
            .await?;
        PushConfig::parse(&r)
            .ok_or_else(|| CloudError::Answer("Tuya's push service settings are not readable".into()))
    }

    /// Ends this sign-in at Tuya.
    pub async fn sign_out(&mut self, http: &mut Client) -> Result<(), CloudError> {
        let body = json!({ "accessToken": self.tokens.access, "terminalId": self.tokens.terminal });
        self.call(http, "POST", "/v1.0/m/token/terminal/expire", None, Some(body))
            .await
            .map(|_| ())
    }
}

/// Homes read at most.
pub const MAX_HOMES: usize = 20;

fn list(v: &Value) -> Vec<Value> {
    match v {
        Value::Array(a) => a.clone(),
        Value::Object(o) => o
            .get("list")
            .or_else(|| o.get("devices"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// A device as a home's list gives it. The name is passed on once as a
/// suggestion and never kept.
#[derive(Clone, PartialEq)]
pub struct Listed {
    pub id: String,
    pub name: String,
    pub local_key: String,
    pub category: String,
    pub product_id: String,
    pub product_name: String,
    pub sub: bool,
    pub online: bool,
    pub home: String,
    pub status: BTreeMap<String, Value>,
}

impl std::fmt::Debug for Listed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Listed")
            .field("id", &self.id)
            .field("category", &self.category)
            .field("online", &self.online)
            .finish_non_exhaustive()
    }
}

/// Whether a device id is one this module takes: Tuya's ids are letters
/// and digits.
pub fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

impl Listed {
    pub fn parse(d: &Value, home: &str) -> Option<Listed> {
        let s = |k: &str| d[k].as_str().unwrap_or_default().to_owned();
        let id = s("id");
        if !valid_id(&id) {
            return None;
        }
        let mut status = BTreeMap::new();
        if let Some(a) = d["status"].as_array() {
            for x in a.iter().take(128) {
                if let Some(c) = x["code"].as_str() {
                    status.insert(c.to_owned(), x["value"].clone());
                }
            }
        }
        Some(Listed {
            id,
            name: s("name"),
            local_key: s("local_key"),
            category: s("category"),
            product_id: s("product_id"),
            product_name: s("product_name"),
            sub: d["sub"].as_bool().unwrap_or(false),
            online: d["online"].as_bool().unwrap_or(false),
            home: home.to_owned(),
            status,
        })
    }
}

/// How a local data point number maps to a code: as it is, or through a
/// table of enumeration values.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DpMap {
    pub dp: u32,
    pub code: String,
    /// For `enum`: the device's value → the code's value.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub values: BTreeMap<String, Value>,
}

/// What [`Api::details`] gives.
#[derive(Debug, Clone, PartialEq)]
pub struct Details {
    pub specs: Specs,
    pub dps: Vec<DpMap>,
    /// Every data point converts plainly (no product's own conversion),
    /// so the device can be read and told at home.
    pub local: bool,
    pub sum: Vec<String>,
}

impl Details {
    pub fn parse(spec: &Value, status: &Value, custom: &Value, types: &Value) -> Details {
        let mut specs = Specs::new();
        for (key, write) in [("status", false), ("functions", true)] {
            if let Some(a) = spec[key].as_array() {
                for f in a.iter().take(128) {
                    let Some(code) = f["code"].as_str().filter(|c| !c.is_empty() && c.len() <= 64) else {
                        continue;
                    };
                    let ty = f["type"].as_str().unwrap_or_default();
                    let values = match &f["values"] {
                        Value::String(s) => s.clone(),
                        Value::Object(o) => Value::Object(o.clone()).to_string(),
                        _ => "{}".into(),
                    };
                    let parsed = Spec::parse(ty, &values, write);
                    specs
                        .entry(code.to_owned())
                        .and_modify(|s: &mut Spec| s.write |= write)
                        .or_insert(parsed);
                }
            }
        }
        let mut dps = Vec::new();
        let mut local = true;
        if let Some(a) = status["dpStatusRelationDTOS"].as_array() {
            for r in a.iter().take(128) {
                let (Some(dp), Some(code)) = (r["dpId"].as_u64(), r["statusCode"].as_str()) else {
                    continue;
                };
                let convert = r["valueConvert"].as_str().unwrap_or("default");
                if r["supportLocal"].as_bool() != Some(true) || !matches!(convert, "default" | "enum") {
                    local = false;
                }
                let mut values = BTreeMap::new();
                if convert == "enum"
                    && let Some(m) = r["enumMappingMap"].as_object()
                {
                    for (k, v) in m.iter().take(64) {
                        if let Some(x) = v.get("value") {
                            values.insert(k.clone(), x.clone());
                        }
                    }
                }
                dps.push(DpMap {
                    dp: dp as u32,
                    code: code.to_owned(),
                    values,
                });
            }
        } else {
            local = false;
        }
        let custom = match custom {
            Value::Bool(b) => *b,
            Value::String(s) => s.eq_ignore_ascii_case("true"),
            _ => false,
        };
        if custom || dps.is_empty() {
            local = false;
        }
        let sum = types
            .as_array()
            .map(|a| {
                a.iter()
                    .filter(|t| t["report_type"].as_str() == Some("sum"))
                    .filter_map(|t| t["dp_code"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        Details {
            specs,
            dps,
            local,
            sum,
        }
    }
}

/// The push service's address and login, and the topics to subscribe.
#[derive(Clone, PartialEq)]
pub struct PushConfig {
    pub url: String,
    pub client_id: String,
    pub username: String,
    pub password: String,
    /// Seconds the login lasts.
    pub expire_s: u64,
    /// With `{ownerId}`.
    pub home_topic: String,
    /// With `{devId}`.
    pub device_topic: String,
}

impl std::fmt::Debug for PushConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PushConfig")
            .field("url", &self.url)
            .field("expire_s", &self.expire_s)
            .finish_non_exhaustive()
    }
}

impl PushConfig {
    pub fn parse(r: &Value) -> Option<PushConfig> {
        let s = |v: &Value| {
            v.as_str()
                .map(str::to_owned)
                .filter(|x| !x.is_empty() && x.len() <= 512)
        };
        Some(PushConfig {
            url: s(&r["url"])?,
            client_id: s(&r["clientId"])?,
            username: s(&r["username"])?,
            password: s(&r["password"])?,
            expire_s: r["expireTime"].as_u64().unwrap_or(7200).clamp(120, 86_400),
            home_topic: s(&r["topic"]["ownerId"]["sub"])?,
            device_topic: s(&r["topic"]["devId"]["sub"])?,
        })
    }
}

/// A message from the push service, as far as this module uses it.
#[derive(Debug, Clone, PartialEq)]
pub enum Push {
    /// Values by code (`/sta` topics).
    Codes {
        device: String,
        values: Vec<(String, Value)>,
    },
    /// Values by local number (`/pen` topics).
    Dps {
        device: String,
        values: Vec<(u32, Value)>,
    },
    Online {
        device: String,
        online: bool,
    },
    Added {
        device: String,
    },
    Removed {
        device: String,
    },
}

impl Push {
    pub fn parse(payload: &[u8]) -> Option<Push> {
        let v: Value = serde_json::from_slice(payload).ok()?;
        let data = &v["data"];
        match v["protocol"].as_i64()? {
            4 => {
                let device = data["devId"].as_str()?.to_owned();
                let st = data["status"].as_array()?;
                if st.iter().any(|x| x.get("dpId").is_some()) {
                    let values = st
                        .iter()
                        .take(128)
                        .filter_map(|x| Some((x["dpId"].as_u64()? as u32, x.get("value")?.clone())))
                        .collect();
                    Some(Push::Dps { device, values })
                } else {
                    let values = st
                        .iter()
                        .take(128)
                        .filter_map(|x| Some((x["code"].as_str()?.to_owned(), x.get("value")?.clone())))
                        .collect();
                    Some(Push::Codes { device, values })
                }
            }
            20 => {
                let device = data["bizData"]["devId"].as_str()?.to_owned();
                match data["bizCode"].as_str()? {
                    "online" => Some(Push::Online { device, online: true }),
                    "offline" => Some(Push::Online {
                        device,
                        online: false,
                    }),
                    "bindUser" => Some(Push::Added { device }),
                    "delete" => Some(Push::Removed { device }),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

/// Values by local number, as codes with their values (for `enum`
/// through the table).
pub fn dps_to_codes(dps: &[DpMap], values: &[(u32, Value)]) -> Vec<(String, Value)> {
    values
        .iter()
        .filter_map(|(n, v)| {
            let m = dps.iter().find(|m| m.dp == *n)?;
            let key = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            let value = if m.values.is_empty() {
                v.clone()
            } else {
                m.values.get(&key).cloned().unwrap_or_else(|| v.clone())
            };
            Some((m.code.clone(), value))
        })
        .collect()
}

/// Codes with their values as local numbers.
pub fn codes_to_dps(dps: &[DpMap], values: &[(String, Value)]) -> Option<Map<String, Value>> {
    let mut out = Map::new();
    for (c, v) in values {
        let m = dps.iter().find(|m| &m.code == c)?;
        let value = if m.values.is_empty() {
            v.clone()
        } else {
            let (k, _) = m.values.iter().find(|(_, x)| *x == v)?;
            if v.is_string() {
                Value::String(k.clone())
            } else {
                serde_json::from_str(k).unwrap_or(Value::String(k.clone()))
            }
        };
        out.insert(m.dp.to_string(), value);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn the_signature_is_as_an_independent_implementation_gives_it() {
        // tests/vectors/cloud.json, from tests/vectors.mjs (Node's crypto).
        let v: Value = serde_json::from_str(include_str!("../tests/vectors/cloud.json")).unwrap();
        let k = keys(v["rid"].as_str().unwrap(), v["rt"].as_str().unwrap());
        assert_eq!(k.hash_key, v["hashKey"].as_str().unwrap());
        assert_eq!(k.secret, v["secret"].as_str().unwrap());
        let n: [u8; 12] = v["nonce"].as_str().unwrap().as_bytes().try_into().unwrap();
        let enc = seal(&k.secret, &n, v["body"].as_str().unwrap().as_bytes());
        assert_eq!(enc, v["enc"].as_str().unwrap());
        let rid = v["rid"].as_str().unwrap();
        let s = sign(
            &k.hash_key,
            &[
                ("X-appKey", "client-1"),
                ("X-requestId", rid),
                ("X-sid", ""),
                ("X-time", "1700000000000"),
                ("X-token", "access-1"),
            ],
            "",
            &enc,
        );
        assert_eq!(s, v["sign"].as_str().unwrap());
        // An answer's result: base64 of nonce, ciphertext and tag together.
        assert_eq!(
            open(&k.secret, &enc).unwrap(),
            v["body"].as_str().unwrap().as_bytes()
        );
        assert!(open("0000000000000000", &enc).is_err());
        let id = request_id();
        assert_eq!((id.len(), &id[14..15]), (36, "4"));
    }

    #[test]
    fn details_and_local_numbers() {
        let spec = json!({
            "category": "cz",
            "functions": [{"code": "switch_1", "type": "Boolean", "values": "{}"}],
            "status": [
                {"code": "switch_1", "type": "Boolean", "values": "{}"},
                {"code": "add_ele", "type": "Integer", "values": "{\"unit\":\"kW·h\",\"min\":0,\"max\":50000,\"scale\":3,\"step\":100}"},
                {"code": "relay_status", "type": "Enum", "values": "{\"range\":[\"power_off\",\"power_on\",\"last\"]}"}
            ]
        });
        let status = json!({"productKey": "p1", "dpStatusRelationDTOS": [
            {"dpId": 1, "statusCode": "switch_1", "supportLocal": true, "valueConvert": "default", "valueType": "Boolean"},
            {"dpId": 17, "statusCode": "add_ele", "supportLocal": true, "valueConvert": "default", "valueType": "Integer"},
            {"dpId": 38, "statusCode": "relay_status", "supportLocal": true, "valueConvert": "enum", "valueType": "Enum",
             "enumMappingMap": {"0": {"code": "relay_status", "value": "power_off"}, "1": {"code": "relay_status", "value": "power_on"}, "2": {"code": "relay_status", "value": "last"}}}
        ]});
        let d = Details::parse(
            &spec,
            &status,
            &json!(false),
            &json!([{"dp_code": "add_ele", "report_type": "sum"}]),
        );
        assert!(d.local);
        assert!(d.specs["switch_1"].write && !d.specs["add_ele"].write);
        assert_eq!(d.sum, ["add_ele"]);
        let codes = dps_to_codes(&d.dps, &[(1, json!(true)), (38, json!("1")), (99, json!(5))]);
        assert_eq!(
            codes,
            vec![
                ("switch_1".into(), json!(true)),
                ("relay_status".into(), json!("power_on"))
            ]
        );
        let back = codes_to_dps(
            &d.dps,
            &[
                ("switch_1".into(), json!(false)),
                ("relay_status".into(), json!("last")),
            ],
        )
        .unwrap();
        assert_eq!(Value::Object(back), json!({"1": false, "38": "2"}));
        assert!(codes_to_dps(&d.dps, &[("countdown_1".into(), json!(5))]).is_none());
        // A product's own conversion, or a custom type: not at home.
        let mut s2 = status.clone();
        s2["dpStatusRelationDTOS"][0]["valueConvert"] = json!("dj_v2_color_alg");
        assert!(!Details::parse(&spec, &s2, &Value::Null, &Value::Null).local);
        assert!(!Details::parse(&spec, &status, &json!("true"), &Value::Null).local);
    }

    #[test]
    fn push_messages() {
        let m = br#"{"protocol":4,"pv":"2.0","t":1700000000,"data":{"devId":"bf01","status":[{"code":"switch_1","value":true,"t":1700000000}]}}"#;
        assert_eq!(
            Push::parse(m),
            Some(Push::Codes {
                device: "bf01".into(),
                values: vec![("switch_1".into(), json!(true))]
            })
        );
        let m = br#"{"protocol":4,"data":{"devId":"bf01","status":[{"dpId":1,"value":false,"t":1}]}}"#;
        assert_eq!(
            Push::parse(m),
            Some(Push::Dps {
                device: "bf01".into(),
                values: vec![(1, json!(false))]
            })
        );
        let m = br#"{"protocol":20,"data":{"bizCode":"offline","bizData":{"devId":"bf01"}}}"#;
        assert_eq!(
            Push::parse(m),
            Some(Push::Online {
                device: "bf01".into(),
                online: false
            })
        );
        let m = br#"{"protocol":20,"data":{"bizCode":"bindUser","bizData":{"devId":"bf02"}}}"#;
        assert_eq!(
            Push::parse(m),
            Some(Push::Added {
                device: "bf02".into()
            })
        );
        assert_eq!(Push::parse(b"not json"), None);
        let c = PushConfig::parse(&json!({"url": "ssl://m1.tuyaeu.com:8883", "clientId": "c", "username": "u", "password": "p", "expireTime": 7200,
            "topic": {"ownerId": {"sub": "cloud/token/in/{ownerId}"}, "devId": {"sub": "cloud/token/in/{devId}"}}})).unwrap();
        assert_eq!(c.expire_s, 7200);
        assert!(!format!("{c:?}").contains("\"p\""));
        let t = Tokens {
            uid: "u".into(),
            access: "SECRET-A".into(),
            refresh: "SECRET-R".into(),
            expires: 0,
            endpoint: "e".into(),
            terminal: "t".into(),
            user_code: "c".into(),
        };
        assert!(!format!("{t:?}").contains("SECRET"));
    }
}
