//! The providers' update requests, each as the provider's own documents
//! describe it, and their answers read into the module's answer table:
//!
//! - DuckDNS (duckdns.org/spec.jsp): `GET /update?domains=<sub>&token=<t>&ip=<v4>[&ipv6=<v6>]`;
//!   `OK` or `KO`. The token travels in the address: the request is shown
//!   by its host alone.
//! - Cloudflare (the DNS API v4, `Authorization: Bearer`): the zone found
//!   by the name's suffixes (`GET /zones?name=`), the record by type and
//!   exact name (`GET /zones/<z>/dns_records?type=&name.exact=`), changed
//!   (`PATCH .../dns_records/<id>` `{"content"}`) or, when missing, made
//!   (`POST .../dns_records`, TTL 60, not proxied); `proxied` of an
//!   existing record is never sent. A and AAAA apart; a record that holds
//!   the address already is left as it is. Only a record whose name is the
//!   name is changed, and a name with two records of one type is refused.
//! - deSEC (dyndns update API): `GET /?hostname=&myipv4=&myipv6=`, HTTP
//!   Basic with the name and the token; `myipv6=preserve` when IPv6 is not
//!   published, so that the AAAA record is left as it is.
//! - No-IP, Dynu and any dyndns2 service: `GET /nic/update?hostname=&myip=`,
//!   HTTP Basic; No-IP and any other dyndns2 service take IPv6 in `myip`
//!   after a comma (dyndns2's own list), Dynu in `myipv6` (`myipv6=no` when
//!   it is not published). An answer of No-IP that is none of dyndns2's is
//!   a refusal: No-IP asks a client to stop after any error.
//! - An address template ([`crate::template`]).
//!
//! Every request names the client `HomeSM/<version> (+https://home-sm.com)`,
//! follows a redirect only to its own host, and takes at most [`TIMEOUT`];
//! an answer is read up to [`MAX_ANSWER`]
//! bytes ([`MAX_API_ANSWER`] for Cloudflare's).

use std::net::{Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use base64::Engine;
use homesm_modkit::https::{Client, Method, Request, Response, encode_component};
use serde_json::{Value, json};

use crate::store::{Provider, Settings};
use crate::template;

/// The longest one request takes, its connection included.
pub const TIMEOUT: Duration = Duration::from_secs(20);
/// The largest answer of a dyndns2 service, DuckDNS or a template.
pub const MAX_ANSWER: usize = 4 * 1024;
/// The largest answer of Cloudflare's API.
pub const MAX_API_ANSWER: usize = 256 * 1024;
/// Characters of a service's answer shown to the person.
pub const SHOWN: usize = 47;
/// Zones asked for, at most, from the name's suffixes.
const MAX_ZONE_TRIES: usize = 8;

/// What the client calls itself.
pub fn client_name() -> String {
    format!("HomeSM/{} (+https://home-sm.com)", env!("CARGO_PKG_VERSION"))
}

/// Where each provider is reached: its own addresses, or a stand-in's.
#[derive(Debug, Clone)]
pub struct Endpoints {
    pub duckdns: String,
    pub cloudflare: String,
    pub desec: String,
    pub noip: String,
    pub dynu: String,
    /// The scheme a dyndns2 service's host is reached with.
    pub dyndns2_scheme: &'static str,
    /// The echo service asked when the one set fails.
    pub echo_fallback: String,
    /// The echo service new settings start with, and an empty one stands
    /// for.
    pub echo_default: String,
}

impl Default for Endpoints {
    fn default() -> Endpoints {
        Endpoints {
            duckdns: "https://www.duckdns.org".into(),
            cloudflare: "https://api.cloudflare.com".into(),
            desec: "https://update.dedyn.io".into(),
            noip: "https://dynupdate.no-ip.com".into(),
            dynu: "https://api.dynu.com".into(),
            dyndns2_scheme: "https",
            echo_fallback: crate::address::ECHO_FALLBACK.into(),
            echo_default: crate::store::ECHO_DEFAULT.into(),
        }
    }
}

/// A host as a secret's record keeps it ([`crate::store::Secret`]): the
/// host, and its port when it is not the scheme's own.
fn host_of(url: &str) -> Option<String> {
    let u = homesm_modkit::https::parse_url(url).ok()?;
    let own = if u.tls { 443 } else { 80 };
    Some(if u.port == own {
        u.host
    } else {
        format!("{}:{}", u.host, u.port)
    })
}

/// Where the secret of settings `s` is sent: the provider's fixed host, a
/// dyndns2 service's server, or the host of the address template
/// `template`; none when it cannot be read. Cloudflare's zone and record
/// are asked of its one host, and a request follows a redirect only to its
/// own host ([`request`]): nothing else changes where a secret goes.
pub fn destination(ep: &Endpoints, s: &Settings, template: &str) -> Option<String> {
    match s.provider {
        Provider::Duckdns => host_of(&ep.duckdns),
        Provider::Cloudflare => host_of(&ep.cloudflare),
        Provider::Desec => host_of(&ep.desec),
        Provider::Noip => host_of(&ep.noip),
        Provider::Dynu => host_of(&ep.dynu),
        Provider::Dyndns2 => (!s.server.is_empty()).then(|| s.server.to_ascii_lowercase()),
        Provider::Template => template_host(template),
    }
}

/// The host an address template is sent to, as a secret's record keeps
/// it; none when it cannot be read: a placeholder in the host is no host.
pub fn template_host(template: &str) -> Option<String> {
    host_of(&template::split_user(template).0)
}

/// What an update came to: the module's answer table.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// `good`, `nochg`, `OK`, a success of the API.
    Accepted,
    /// Only the person can mend it: no further call until the settings
    /// change or "Update now". The cause in plain words.
    Refused(String),
    /// The provider's own trouble: a pause of at least 30 minutes.
    Trouble(String),
    /// HTTP 429: a pause as `Retry-After` says (ms), and the cause.
    Busy(Option<i64>, String),
    /// No connection, or no answer in time.
    Unreachable(String),
    /// An address template's answer read as a refusal: three in a row are
    /// a refusal of the person's to mend.
    TemplateRefused(String),
}

/// What is sent: the settings, the secret, the addresses.
pub struct Update<'a> {
    pub settings: &'a Settings,
    pub secret: &'a str,
    pub template: &'a str,
    pub v4: Option<Ipv4Addr>,
    pub v6: Option<Ipv6Addr>,
}

fn basic(user: &str, password: &str) -> String {
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"))
    )
}

/// A request to a provider: its secret, in a header or the address, never
/// follows a redirect to another host, though it be under the same domain
/// (another customer's name under dedyn.io or duckdns.org).
fn request(method: Method, url: String, limit: usize) -> Request {
    Request::new(method, url, limit)
        .timeout(TIMEOUT)
        .accept("*/*")
        .header("User-Agent", client_name())
        .no_siblings()
}

/// The first characters of an answer, for the person, with anything
/// secret taken out.
fn shown(body: &[u8], secrets: &[String]) -> String {
    let mut t: String = String::from_utf8_lossy(body)
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    for s in secrets.iter().filter(|s| s.len() >= 3) {
        t = t.replace(s.as_str(), template::MASK);
    }
    t.trim().chars().take(SHOWN).collect()
}

/// The requests of a dyndns2 service, DuckDNS, deSEC or a template: one
/// each. Cloudflare's are made as it answers ([`cloudflare`]).
pub fn plain_request(ep: &Endpoints, u: &Update) -> Request {
    let s = u.settings;
    let host = encode_component(&s.name);
    let v4 = u.v4.map(|a| a.to_string()).unwrap_or_default();
    match s.provider {
        Provider::Duckdns => {
            let sub = s.name.strip_suffix(".duckdns.org").unwrap_or(&s.name);
            let mut url = format!(
                "{}/update?domains={}&token={}&ip={v4}",
                ep.duckdns,
                encode_component(sub),
                encode_component(u.secret)
            );
            if let Some(v6) = u.v6 {
                url.push_str(&format!("&ipv6={}", encode_component(&v6.to_string())));
            }
            request(Method::GET, url, MAX_ANSWER).private()
        }
        Provider::Desec => {
            let v6 =
                u.v6.map(|a| encode_component(&a.to_string()))
                    .unwrap_or_else(|| "preserve".into());
            request(
                Method::GET,
                format!("{}/?hostname={host}&myipv4={v4}&myipv6={v6}", ep.desec),
                MAX_ANSWER,
            )
            .header("Authorization", basic(&s.name, u.secret))
        }
        Provider::Noip => {
            let mut ip = v4;
            if let Some(v6) = u.v6 {
                ip.push(',');
                ip.push_str(&v6.to_string());
            }
            request(
                Method::GET,
                format!(
                    "{}/nic/update?hostname={host}&myip={}",
                    ep.noip,
                    encode_component(&ip)
                ),
                MAX_ANSWER,
            )
            .header("Authorization", basic(&s.user, u.secret))
        }
        Provider::Dynu => {
            let v6 =
                u.v6.map(|a| encode_component(&a.to_string()))
                    .unwrap_or_else(|| "no".into());
            request(
                Method::GET,
                format!("{}/nic/update?hostname={host}&myip={v4}&myipv6={v6}", ep.dynu),
                MAX_ANSWER,
            )
            .header("Authorization", basic(&s.user, u.secret))
        }
        Provider::Dyndns2 => {
            let mut ip = v4;
            if let Some(v6) = u.v6 {
                ip.push(',');
                ip.push_str(&v6.to_string());
            }
            let url = format!(
                "{}://{}/nic/update?hostname={host}&myip={}",
                ep.dyndns2_scheme,
                s.server,
                encode_component(&ip)
            );
            request(Method::GET, url, MAX_ANSWER).header("Authorization", basic(&s.user, u.secret))
        }
        Provider::Template | Provider::Cloudflare => {
            let (url, user) = template::split_user(&template::fill(u.template, u.v4, u.v6));
            let mut r = request(Method::GET, url, MAX_ANSWER).private();
            if let Some((name, pw)) = user {
                r = r.header("Authorization", basic(&name, &pw));
            }
            r
        }
    }
}

/// Reads the answers every provider shares: 401 and 403, 429, 5xx;
/// `check` is what the person checks after a refused sign-in.
fn by_status(r: &Response, who: &str, check: &str, now: i64) -> Option<Outcome> {
    match r.status {
        401 | 403 => Some(Outcome::Refused(format!(
            "{who} refused the sign-in (HTTP {}): check {check}",
            r.status
        ))),
        429 => Some(Outcome::Busy(
            r.retry_after_ms(now),
            format!("{who} asks for fewer requests (HTTP 429)"),
        )),
        s if s >= 500 => Some(Outcome::Trouble(format!(
            "{who} has trouble of its own (HTTP {s})"
        ))),
        _ => None,
    }
}

/// How a dyndns2 service's answer that is none of dyndns2's is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unknown {
    /// The provider's own trouble: tried again after the pause.
    Trouble,
    /// A refusal: No-IP asks a client to stop after any error until the
    /// person acts.
    Refused,
}

/// A dyndns2 service's answer, by its first word (dyndns2's return codes,
/// with Dynu's `servererror` and `unknown`); `secrets` are taken out of
/// what is shown of it.
pub fn read_dyndns2(r: &Response, who: &str, unknown: Unknown, secrets: &[String], now: i64) -> Outcome {
    if let Some(o) = by_status(r, who, "the user name and the password", now) {
        return o;
    }
    let text = String::from_utf8_lossy(&r.body);
    let mut words = text.split_whitespace();
    let code = words.next().unwrap_or_default().to_ascii_lowercase();
    let refused = |what: &str| Outcome::Refused(format!("{who}: {what} ({code})"));
    match code.as_str() {
        "good" if words.next() == Some("127.0.0.1") => Outcome::Refused(format!(
            "{who} did not take the request (it answered good 127.0.0.1)"
        )),
        "good" | "nochg" if (200..300).contains(&r.status) => Outcome::Accepted,
        "badauth" => refused("the user name or password is wrong"),
        "!donator" => refused("this needs a paid account at the provider"),
        "notfqdn" => refused("the name is not a full host name"),
        "nohost" => refused("the name is not in this account"),
        "numhost" => refused("too many names, or the name has more than one address record"),
        "abuse" => refused("the provider blocked the name for too many updates; unblock it there"),
        "badagent" => refused("the provider does not take requests from this client"),
        "dnserr" | "911" | "servererror" | "unknown" => {
            Outcome::Trouble(format!("{who} has trouble of its own ({code})"))
        }
        _ => {
            let said = format!(
                "{who} answered what a dyndns2 service does not (HTTP {}: {})",
                r.status,
                shown(&r.body, secrets)
            );
            match unknown {
                Unknown::Trouble => Outcome::Trouble(said),
                Unknown::Refused => Outcome::Refused(said),
            }
        }
    }
}

/// DuckDNS's answer: `OK` or `KO`.
pub fn read_duckdns(r: &Response, now: i64) -> Outcome {
    if let Some(o) = by_status(r, "DuckDNS", "the token", now) {
        return o;
    }
    match String::from_utf8_lossy(&r.body).trim() {
        t if t.starts_with("OK") && (200..300).contains(&r.status) => Outcome::Accepted,
        t if t.starts_with("KO") => {
            Outcome::Refused("DuckDNS refused the token or the name (KO): check both at duckdns.org".into())
        }
        _ => Outcome::Trouble(format!("DuckDNS answered what it does not (HTTP {})", r.status)),
    }
}

/// deSEC's answer: 200 `good`; 401, 404, 400.
pub fn read_desec(r: &Response, secrets: &[String], now: i64) -> Outcome {
    match r.status {
        404 => Outcome::Refused("deSEC: the name is not a domain of this account (HTTP 404)".into()),
        400 => Outcome::Refused("deSEC: the name cannot be read as one of the account's (HTTP 400)".into()),
        401 | 403 => Outcome::Refused(format!(
            "deSEC refused the sign-in (HTTP {}): check the name and the token",
            r.status
        )),
        _ => read_dyndns2(r, "deSEC", Unknown::Trouble, secrets, now),
    }
}

/// An address template's answer: accepted when 2xx and not one of the
/// refusal words.
pub fn read_template(r: &Response, secrets: &[String], now: i64) -> Outcome {
    if let Some(o) = by_status(r, "The service", "the token or password in the address", now) {
        return o;
    }
    let body = shown(&r.body, secrets);
    if (200..300).contains(&r.status) && !template::refused(&String::from_utf8_lossy(&r.body)) {
        return Outcome::Accepted;
    }
    Outcome::TemplateRefused(format!("the service answered HTTP {}: {body}", r.status))
}

/// Sends the update and reads its answer.
pub async fn update(client: &Client, ep: &Endpoints, u: &Update<'_>, now: i64) -> Outcome {
    if u.settings.provider == Provider::Cloudflare {
        return cloudflare(client, ep, u, now).await;
    }
    let req = plain_request(ep, u);
    let r = match client.send(&req).await {
        Ok(r) => r,
        Err(e) => return Outcome::Unreachable(e),
    };
    let secrets = [u.secret.to_owned(), u.settings.user.clone()];
    match u.settings.provider {
        Provider::Duckdns => read_duckdns(&r, now),
        Provider::Desec => read_desec(&r, &secrets, now),
        Provider::Noip => read_dyndns2(&r, "No-IP", Unknown::Refused, &secrets, now),
        Provider::Dynu => read_dyndns2(&r, "Dynu", Unknown::Trouble, &secrets, now),
        Provider::Dyndns2 => read_dyndns2(&r, &u.settings.server, Unknown::Trouble, &secrets, now),
        Provider::Template | Provider::Cloudflare => {
            read_template(&r, &template::secret_values(u.template), now)
        }
    }
}

/// The suffixes of a name a zone may be, the longest first, of two labels
/// at least.
pub fn zones_of(name: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = name;
    while rest.contains('.') && out.len() < MAX_ZONE_TRIES {
        out.push(rest);
        match rest.split_once('.') {
            Some((_, r)) => rest = r,
            None => break,
        }
    }
    out
}

/// Reads one answer of Cloudflare's API: its JSON when it succeeded.
fn cf_read(r: &Response, now: i64) -> Result<Value, Outcome> {
    if r.status == 401 || r.status == 403 {
        return Err(Outcome::Refused(format!(
            "Cloudflare refused the token (HTTP {}): it needs the rights Zone Read and DNS Edit on the name's zone",
            r.status
        )));
    }
    if let Some(o) = by_status(r, "Cloudflare", "the token", now) {
        return Err(o);
    }
    let v = r.json().unwrap_or(Value::Null);
    if (200..300).contains(&r.status) && v["success"] == true {
        return Ok(v);
    }
    let said = v["errors"][0]["message"]
        .as_str()
        .map(|m| {
            m.chars()
                .filter(|c| !c.is_control())
                .take(120)
                .collect::<String>()
        })
        .unwrap_or_else(|| "no reason given".into());
    Err(Outcome::Refused(format!(
        "Cloudflare refused the change (HTTP {}): {said}",
        r.status
    )))
}

async fn cf_send(client: &Client, req: Request, now: i64) -> Result<Value, Outcome> {
    match client.send(&req).await {
        Ok(r) => cf_read(&r, now),
        Err(e) => Err(Outcome::Unreachable(e)),
    }
}

async fn cloudflare(client: &Client, ep: &Endpoints, u: &Update<'_>, now: i64) -> Outcome {
    match cloudflare_steps(client, ep, u, now).await {
        Ok(()) => Outcome::Accepted,
        Err(o) => o,
    }
}

async fn cloudflare_steps(client: &Client, ep: &Endpoints, u: &Update<'_>, now: i64) -> Result<(), Outcome> {
    let base = format!("{}/client/v4", ep.cloudflare);
    let bearer = format!("Bearer {}", u.secret);
    let api = |m: Method, url: String| {
        request(m, url, MAX_API_ANSWER)
            .accept("application/json")
            .header("Authorization", bearer.clone())
    };
    let name = u.settings.name.as_str();
    let mut zone = None;
    for z in zones_of(name) {
        let v = cf_send(
            client,
            api(Method::GET, format!("{base}/zones?name={}", encode_component(z))),
            now,
        )
        .await?;
        let found = v["result"].as_array().and_then(|a| {
            a.iter()
                .find(|x| x["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(z)))
        });
        if let Some(id) = found.and_then(|x| x["id"].as_str()) {
            zone = Some(id.to_owned());
            break;
        }
    }
    let Some(zone) = zone else {
        return Err(Outcome::Refused(format!(
            "Cloudflare: the token sees no zone that holds {name} (a token sees a zone only with the right Zone Read on it, besides DNS Edit)"
        )));
    };
    let zid = encode_component(&zone);
    let records: [(&str, Option<String>); 2] = [
        ("A", u.v4.map(|a| a.to_string())),
        ("AAAA", u.v6.map(|a| a.to_string())),
    ];
    for (ty, ip) in records {
        let Some(ip) = ip else { continue };
        let v = cf_send(
            client,
            api(
                Method::GET,
                format!(
                    "{base}/zones/{zid}/dns_records?type={ty}&name.exact={}",
                    encode_component(name)
                ),
            ),
            now,
        )
        .await?;
        // Only the name's own records count, whatever the filter gave.
        let mine: Vec<&Value> = v["result"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter(|r| {
                        r["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name))
                            && r["type"].as_str().is_none_or(|t| t == ty)
                    })
                    .collect()
            })
            .unwrap_or_default();
        if mine.len() > 1 {
            return Err(Outcome::Refused(format!(
                "Cloudflare: {name} has {} {ty} records: keep one there and remove the others",
                mine.len()
            )));
        }
        let rec = mine.first().copied().unwrap_or(&Value::Null);
        match rec["id"].as_str() {
            Some(_) if rec["content"].as_str() == Some(ip.as_str()) => {}
            Some(id) => {
                let url = format!("{base}/zones/{zid}/dns_records/{}", encode_component(id));
                cf_send(
                    client,
                    api(Method::PATCH, url).json(&json!({ "content": ip })),
                    now,
                )
                .await?;
            }
            None => {
                let body = json!({ "type": ty, "name": name, "content": ip, "ttl": 60, "proxied": false });
                cf_send(
                    client,
                    api(Method::POST, format!("{base}/zones/{zid}/dns_records")).json(&body),
                    now,
                )
                .await?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
