//! Roborock's cloud: finding the account's region, the e-mailed code,
//! signing in with it, and the home's robots, products and rooms.
//!
//! The account's server (`…iot.roborock.com`) answers `{"code": 200,
//! "msg", "data"}`; every request there carries `header_clientid`, the
//! Base64 of the MD5 of the e-mail address and this installation's own
//! random id. The home's robots come from Roborock's IoT API (`rriot.r.a`),
//! each request signed with Hawk: an HMAC-SHA256 with the account's key `h`
//! over its id `u`, `s`, a nonce, the time and the MD5 of the path.

use base64::Engine;
use homesm_modkit::https::{Client, Method, Request, encode_component};
use homesm_oauth::Secret;
use serde_json::Value as Json;

use crate::frame::md5_hex;
use crate::store::{Account, Rriot};

/// The regions' servers, asked in this order for the account's.
pub const BASE_URLS: &[&str] = &[
    "https://euiot.roborock.com",
    "https://usiot.roborock.com",
    "https://cniot.roborock.com",
    "https://ruiot.roborock.com",
];
const LIMIT: usize = 512 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub enum CloudError {
    /// The sign-in has ended: the person signs in again.
    SignedOut(String),
    /// Roborock answered with an error code of its own.
    Said(i64, String),
    /// Not reached, an answer that cannot be read.
    Failed(String),
}

impl std::fmt::Display for CloudError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CloudError::SignedOut(t) | CloudError::Failed(t) => f.write_str(t),
            CloudError::Said(c, t) => write!(f, "Roborock said: {t} ({c})"),
        }
    }
}

/// The header that names this installation to the account's server.
pub fn client_header(email: &str, client_id: &str) -> String {
    base64::engine::general_purpose::STANDARD
        .encode(crate::frame::md5(format!("{email}{client_id}").as_bytes()))
}

fn query(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{k}={}", encode_component(v)))
        .collect::<Vec<_>>()
        .join("&")
}

async fn call(client: &Client, req: Request) -> Result<Json, CloudError> {
    let r = client
        .send(&req)
        .await
        .map_err(|e| CloudError::Failed(format!("Roborock could not be reached: {e}")))?;
    if r.status == 401 {
        return Err(CloudError::SignedOut("Roborock did not take the sign-in".into()));
    }
    let v = r
        .json()
        .ok_or_else(|| CloudError::Failed(format!("Roborock's answer ({}) cannot be read", r.status)))?;
    match v.get("code").and_then(Json::as_i64) {
        Some(200) => Ok(v.get("data").cloned().unwrap_or(Json::Null)),
        Some(2010) => Err(CloudError::SignedOut(
            v.get("msg")
                .and_then(Json::as_str)
                .unwrap_or("the sign-in is not valid")
                .to_owned(),
        )),
        Some(c) => Err(CloudError::Said(
            c,
            v.get("msg").and_then(Json::as_str).unwrap_or_default().to_owned(),
        )),
        None if r.status == 200 => Ok(v),
        None => Err(CloudError::Failed(format!("Roborock answered {}", r.status))),
    }
}

fn post(base: &str, path: &str, q: &[(&str, &str)], header: &str) -> Request {
    Request::post(format!("{base}{path}?{}", query(q)), LIMIT)
        .header("header_clientid", header)
        .private()
}

/// The server of the account's region: the first of `bases` that knows the
/// address.
pub async fn find_region(client: &Client, bases: &[String], email: &str) -> Result<String, CloudError> {
    let mut last = CloudError::Failed("no region's server was asked".into());
    for b in bases {
        let req = Request::post(
            format!(
                "{b}/api/v1/getUrlByEmail?{}",
                query(&[("email", email), ("needtwostepauth", "false")])
            ),
            LIMIT,
        )
        .private();
        match call(client, req).await {
            Ok(d) => {
                if let Some(u) = d.get("url").and_then(Json::as_str).filter(|u| !u.is_empty()) {
                    return Ok(u.trim_end_matches('/').to_owned());
                }
                last = CloudError::Said(0, "no account with this address in this region".into());
            }
            Err(e @ CloudError::Said(2003 | 1001, _)) => return Err(e),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Asks Roborock to e-mail a code.
pub async fn send_code(client: &Client, base: &str, header: &str, email: &str) -> Result<(), CloudError> {
    call(
        client,
        post(
            base,
            "/api/v1/sendEmailCode",
            &[("username", email), ("type", "auth")],
            header,
        ),
    )
    .await
    .map(|_| ())
}

/// Signs in with the e-mailed code; the account's token and IoT keys.
pub async fn login(
    client: &Client,
    base: &str,
    header: &str,
    email: &str,
    code: &str,
    client_id: &str,
) -> Result<Account, CloudError> {
    let d = call(
        client,
        post(
            base,
            "/api/v1/loginWithCode",
            &[
                ("username", email),
                ("verifycode", code),
                ("verifycodetype", "AUTH_EMAIL_CODE"),
            ],
            header,
        ),
    )
    .await?;
    let s = |v: &Json, k: &str| v.get(k).and_then(Json::as_str).unwrap_or_default().to_owned();
    let rr = d.get("rriot").cloned().unwrap_or(Json::Null);
    let r = rr.get("r").cloned().unwrap_or(Json::Null);
    let token = s(&d, "token");
    if token.is_empty() || s(&rr, "u").is_empty() || s(&r, "a").is_empty() || s(&r, "m").is_empty() {
        return Err(CloudError::Failed("Roborock's answer gave no sign-in".into()));
    }
    Ok(Account {
        email: email.to_owned(),
        base_url: base.to_owned(),
        client_id: client_id.to_owned(),
        token: Secret::new(token),
        rriot: Rriot {
            u: s(&rr, "u"),
            s: Secret::new(s(&rr, "s")),
            h: Secret::new(s(&rr, "h")),
            k: Secret::new(s(&rr, "k")),
            region: s(&r, "r"),
            api: s(&r, "a").trim_end_matches('/').to_owned(),
            mqtt: s(&r, "m"),
        },
        home_id: 0,
    })
}

/// The account's home.
pub async fn home_id(client: &Client, a: &Account) -> Result<i64, CloudError> {
    let req = Request::get(format!("{}/api/v1/getHomeDetail", a.base_url), LIMIT)
        .header("header_clientid", client_header(&a.email, &a.client_id))
        .header("Authorization", a.token.expose());
    let d = call(client, req).await?;
    d.get("rrHomeId")
        .and_then(Json::as_i64)
        .ok_or_else(|| CloudError::Failed("Roborock's answer gave no home".into()))
}

/// Hawk's `Authorization` for a path, at a time and with a nonce.
pub fn hawk(rr: &Rriot, path: &str, ts: i64, nonce: &str) -> String {
    let pre = format!("{}:{}:{nonce}:{ts}:{}::", rr.u, rr.s.expose(), md5_hex(path));
    let key = aws_lc_rs::hmac::Key::new(aws_lc_rs::hmac::HMAC_SHA256, rr.h.expose().as_bytes());
    let mac = base64::engine::general_purpose::STANDARD
        .encode(aws_lc_rs::hmac::sign(&key, pre.as_bytes()).as_ref());
    format!(
        r#"Hawk id="{}",s="{}",ts="{ts}",nonce="{nonce}",mac="{mac}""#,
        rr.u,
        rr.s.expose()
    )
}

/// A robot of the home, as Roborock lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct Listed {
    pub duid: String,
    pub name: String,
    pub local_key: Secret,
    pub product: String,
    pub model: String,
    pub category: String,
    pub firmware: String,
    pub pv: String,
    pub online: bool,
}

/// The home's robots and the names of its rooms by their ids.
#[derive(Debug, Clone, Default)]
pub struct Home {
    pub robots: Vec<Listed>,
    pub rooms: Vec<(String, String)>,
}

/// The home's robots, products and rooms.
pub async fn home(client: &Client, a: &Account) -> Result<Home, CloudError> {
    let path = format!("/user/homes/{}", a.home_id);
    let nonce = homesm_base::ids::secret(8);
    let ts = homesm_base::time::now_ms() / 1000;
    let req = Request::new(Method::GET, format!("{}{path}", a.rriot.api), LIMIT)
        .header("Authorization", hawk(&a.rriot, &path, ts, &nonce));
    let r = client
        .send(&req)
        .await
        .map_err(|e| CloudError::Failed(format!("Roborock could not be reached: {e}")))?;
    if r.status == 401 {
        return Err(CloudError::SignedOut("Roborock did not take the sign-in".into()));
    }
    let v = r
        .json()
        .ok_or_else(|| CloudError::Failed("Roborock's answer cannot be read".into()))?;
    if v.get("success").and_then(Json::as_bool) != Some(true) {
        return Err(CloudError::Failed(format!(
            "Roborock did not give the home: {}",
            v.get("msg").and_then(Json::as_str).unwrap_or("no reason given")
        )));
    }
    let res = v.get("result").cloned().unwrap_or(Json::Null);
    let s = |v: &Json, k: &str| match v.get(k) {
        Some(Json::String(s)) => s.clone(),
        Some(Json::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    let products: Vec<Json> = res
        .get("products")
        .and_then(Json::as_array)
        .cloned()
        .unwrap_or_default();
    let mut robots = Vec::new();
    for list in ["devices", "receivedDevices"] {
        for d in res
            .get(list)
            .and_then(Json::as_array)
            .cloned()
            .unwrap_or_default()
        {
            let pid = s(&d, "productId");
            let p = products.iter().find(|p| s(p, "id") == pid);
            let duid = s(&d, "duid");
            if duid.is_empty() || robots.iter().any(|r: &Listed| r.duid == duid) {
                continue;
            }
            robots.push(Listed {
                duid,
                name: s(&d, "name"),
                local_key: Secret::new(s(&d, "localKey")),
                product: p.map(|p| s(p, "name")).unwrap_or_default(),
                model: p.map(|p| s(p, "model")).unwrap_or_default(),
                category: p.map(|p| s(p, "category")).unwrap_or_default(),
                firmware: s(&d, "fv"),
                pv: s(&d, "pv"),
                online: d.get("online").and_then(Json::as_bool).unwrap_or(false),
            });
        }
    }
    let rooms = res
        .get("rooms")
        .and_then(Json::as_array)
        .map(|a| a.iter().map(|r| (s(r, "id"), s(r, "name"))).collect())
        .unwrap_or_default();
    Ok(Home { robots, rooms })
}

/// The broker's login for the account: parts of MD5s of its keys.
pub fn mqtt_login(rr: &Rriot) -> (String, String) {
    let user = md5_hex(&format!("{}:{}", rr.u, rr.k.expose()));
    let pass = md5_hex(&format!("{}:{}", rr.s.expose(), rr.k.expose()));
    (user[2..10].to_owned(), pass[16..].to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rriot() -> Rriot {
        Rriot {
            u: "2Gh4AbCdEfGh".into(),
            s: Secret::new("Xy12Zw"),
            h: Secret::new("hhhhKey"),
            k: Secret::new("kKey9"),
            region: "eu".into(),
            api: "https://api-eu.roborock.com".into(),
            mqtt: "ssl://mqtt-eu-3.roborock.com:8883".into(),
        }
    }

    #[test]
    fn hawk_signs_as_described() {
        let h = hawk(&rriot(), "/user/homes/1234", 1_800_000_000, "abc_DEF1");
        // MAC by Node: createHmac('sha256','hhhhKey').update('2Gh4AbCdEfGh:Xy12Zw:abc_DEF1:1800000000:'
        //   + md5('/user/homes/1234') + '::').digest('base64')
        let want = include_str!("../tests/vectors/hawk.txt").trim();
        assert_eq!(h, want);
    }

    #[test]
    fn the_brokers_login_and_the_client_header() {
        let (u, p) = mqtt_login(&rriot());
        assert_eq!(u.len(), 8);
        assert_eq!(p.len(), 16);
        assert_eq!(u, md5_hex("2Gh4AbCdEfGh:kKey9")[2..10]);
        assert_eq!(client_header("a@b.c", "x").len(), 24);
        assert_eq!(query(&[("email", "a+b@c.d")]), "email=a%2Bb%40c.d");
    }
}
