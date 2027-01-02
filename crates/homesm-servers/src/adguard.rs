//! AdGuard Home over its REST API (`/control/…`), with HTTP basic
//! authentication: every 60 s its status (protection), its figures
//! (`/control/stats`), and whether filtering, safe browsing, parental
//! control and safe search are on; each of the five is switched by a
//! command, after which it is read again at once.

use std::time::Duration;

use base64::Engine;
use homesm_base::Data;
use homesm_modkit::Notifier;
use homesm_modkit::local::{self, Call, Method, Target, Trust};
use homesm_protocol::{
    Availability, CommandParams, Device, Identifier, OpState, Operation, Part, PartCapability, Versions,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::store::{Login, Seen};
use crate::util::{num, text};
use crate::work::{FromServer, Next, OFFLINE_AFTER, Work};

/// How often AdGuard Home is read.
pub const INTERVAL: Duration = Duration::from_secs(60);
pub const PORT_PLAIN: u16 = 80;
pub const PORT_TLS: u16 = 443;
/// The largest answer read: the figures carry lists of the most asked and
/// most blocked names.
const MAX_ANSWER: usize = 256 * 1024;

/// The switches: part, label.
pub const SWITCHES: [(&str, &str); 5] = [
    ("protection", "Protection"),
    ("filtering", "Filtering"),
    ("safe_browsing", "Safe browsing"),
    ("parental", "Parental control"),
    ("safe_search", "Safe search"),
];

/// Why a request failed.
#[derive(Debug)]
pub enum Failure {
    Io(std::io::Error),
    /// HTTP 401 or 403: the user name or password is not AdGuard Home's.
    Refused,
    /// Another HTTP status.
    Status(u16),
    Bad(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::Io(e) => write!(f, "{e}"),
            Failure::Refused => f.write_str("AdGuard Home refused the user name or password."),
            Failure::Status(s) => write!(f, "AdGuard Home answered HTTP {s}"),
            Failure::Bad(why) => f.write_str(why),
        }
    }
}

/// Where AdGuard Home answers and its account.
#[derive(Clone)]
pub struct Client {
    pub target: Target,
    authorization: Option<String>,
}

impl Client {
    pub fn new(target: Target, login: Option<&Login>) -> Client {
        let authorization = login.filter(|l| !l.user.is_empty()).map(|l| {
            let pair = format!("{}:{}", l.user, l.password);
            format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(pair))
        });
        Client {
            target,
            authorization,
        }
    }

    async fn send(&self, mut call: Call) -> Result<local::Answer, Failure> {
        if let Some(a) = &self.authorization {
            call = call.header("authorization", a.clone());
        }
        let a = local::send(&self.target, &call).await.map_err(Failure::Io)?;
        match a.status {
            200..=299 => Ok(a),
            401 | 403 => Err(Failure::Refused),
            s => Err(Failure::Status(s)),
        }
    }

    async fn get(&self, path: &str) -> Result<Value, Failure> {
        let a = self.send(Call::get(path, MAX_ANSWER)).await?;
        a.json()
            .ok_or_else(|| Failure::Bad(format!("{path} did not answer JSON")))
    }

    /// A request that may be missing in an older AdGuard Home.
    async fn maybe(&self, path: &str) -> Result<Option<Value>, Failure> {
        match self.get(path).await {
            Ok(v) => Ok(Some(v)),
            Err(Failure::Status(404 | 405)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn post(&self, method: Method, path: &str, body: Option<&Value>) -> Result<(), Failure> {
        let call = Call::new(method, path, MAX_ANSWER);
        let call = match body {
            Some(b) => call.json(b),
            None => call,
        };
        self.send(call).await.map(|_| ())
    }
}

/// What one read gives.
#[derive(Debug, Clone, Default)]
pub struct Read {
    pub status: Value,
    pub stats: Option<Value>,
    pub filtering: Option<Value>,
    pub safebrowsing: Option<Value>,
    pub parental: Option<Value>,
    pub safesearch: Option<Value>,
}

impl Read {
    /// Whether a switch is on, where this AdGuard Home tells.
    pub fn on(&self, part: &str) -> Option<bool> {
        let enabled = |v: &Option<Value>| v.as_ref()?.get("enabled")?.as_bool();
        match part {
            "protection" => self.status.get("protection_enabled")?.as_bool(),
            "filtering" => enabled(&self.filtering),
            "safe_browsing" => enabled(&self.safebrowsing),
            "parental" => enabled(&self.parental),
            "safe_search" => enabled(&self.safesearch),
            _ => None,
        }
    }
}

/// Reads AdGuard Home whole.
pub async fn read(c: &Client) -> Result<Read, Failure> {
    let status = c.get("/control/status").await?;
    if status.get("protection_enabled").is_none() {
        return Err(Failure::Bad("the answer is not AdGuard Home's status".into()));
    }
    Ok(Read {
        status,
        stats: c.maybe("/control/stats").await?,
        filtering: c.maybe("/control/filtering/status").await?,
        safebrowsing: c.maybe("/control/safebrowsing/status").await?,
        parental: c.maybe("/control/parental/status").await?,
        safesearch: c.maybe("/control/safesearch/status").await?,
    })
}

/// What it is, from one read.
pub fn seen(r: &Read) -> Seen {
    Seen {
        version: r.status.get("version").and_then(text).unwrap_or_default(),
        ..Seen::default()
    }
}

/// The device as the protocol describes it.
pub fn describe(id: &str, host: &str, s: &Seen, availability: Availability) -> Device {
    let mut parts = vec![Part::new(
        "main",
        vec![PartCapability::new("dns_queries").with_values(&["blocked_share", "response_time"])],
    )];
    for (part, label) in SWITCHES {
        parts.push(Part::new(part, vec![PartCapability::new("onoff")]).label(label));
    }
    Device::new(id, vec![Identifier::new("ip", host)], availability, parts)
        .maker("AdGuard")
        .model("AdGuard Home")
        .versions((!s.version.is_empty()).then(|| Versions::new().software(s.version.clone())))
        .kind("dns_filter")
        .suggested_name("AdGuard Home")
        .local(true)
}

/// The readings of one read: part, capability, value, data.
pub fn readings(r: &Read) -> Vec<(&'static str, &'static str, &'static str, Data)> {
    let mut out = Vec::new();
    if let Some(st) = &r.stats {
        let queries = st.get("num_dns_queries").and_then(num);
        let blocked = st.get("num_blocked_filtering").and_then(num);
        if let Some(q) = queries {
            out.push(("main", "dns_queries", "queries", Data::Number(q.max(0.0).round())));
        }
        if let Some(b) = blocked {
            out.push(("main", "dns_queries", "blocked", Data::Number(b.max(0.0).round())));
        }
        if let (Some(q), Some(b)) = (queries, blocked)
            && q > 0.0
        {
            let share = (b / q * 1000.0).round() / 10.0;
            out.push((
                "main",
                "dns_queries",
                "blocked_share",
                Data::Number(share.clamp(0.0, 100.0)),
            ));
        }
        if let Some(t) = st.get("avg_processing_time").and_then(num) {
            out.push((
                "main",
                "dns_queries",
                "response_time",
                Data::Number((t.max(0.0) * 1_000_000.0).round() / 1_000_000.0),
            ));
        }
    }
    for (part, _) in SWITCHES {
        if let Some(on) = r.on(part) {
            out.push((part, "onoff", "on", Data::Bool(on)));
        }
    }
    out
}

/// Switches one of the five.
pub async fn switch(c: &Client, last: &Read, part: &str, on: bool) -> Result<(), Failure> {
    let verb = if on { "enable" } else { "disable" };
    match part {
        "protection" => match c
            .post(
                Method::POST,
                "/control/protection",
                Some(&json!({ "enabled": on })),
            )
            .await
        {
            // Before 0.107 protection was part of the DNS settings.
            Err(Failure::Status(404 | 405)) => {
                c.post(
                    Method::POST,
                    "/control/dns_config",
                    Some(&json!({ "protection_enabled": on })),
                )
                .await
            }
            other => other,
        },
        "filtering" => {
            let interval = last
                .filtering
                .as_ref()
                .and_then(|f| f.get("interval"))
                .and_then(num)
                .map_or(24, |n| n as i64);
            c.post(
                Method::POST,
                "/control/filtering/config",
                Some(&json!({ "enabled": on, "interval": interval })),
            )
            .await
        }
        "safe_browsing" => {
            c.post(Method::POST, &format!("/control/safebrowsing/{verb}"), None)
                .await
        }
        "parental" => {
            c.post(Method::POST, &format!("/control/parental/{verb}"), None)
                .await
        }
        "safe_search" => {
            let mut settings = last
                .safesearch
                .clone()
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({}));
            if let Some(o) = settings.as_object_mut() {
                o.insert("enabled".into(), Value::Bool(on));
            }
            match c
                .post(Method::PUT, "/control/safesearch/settings", Some(&settings))
                .await
            {
                // Before 0.107.27 safe search was switched on its own.
                Err(Failure::Status(404 | 405)) => {
                    c.post(Method::POST, &format!("/control/safesearch/{verb}"), None)
                        .await
                }
                other => other,
            }
        }
        _ => Err(Failure::Bad("no such switch".into())),
    }
}

/// AdGuard Home's task.
pub struct Adguard {
    pub id: String,
    pub client: Client,
    pub seen: Seen,
    pub notifier: Notifier,
    pub events: mpsc::Sender<FromServer>,
    pub device: Device,
    pub last: Read,
    pub failures: u32,
    pub problem: Option<String>,
    pub interval: Duration,
}

impl Adguard {
    pub fn new(
        id: String,
        client: Client,
        seen: Seen,
        notifier: Notifier,
        events: mpsc::Sender<FromServer>,
        interval: Duration,
    ) -> Adguard {
        let device = describe(&id, &client.target.host, &seen, Availability::Unknown);
        notifier.device(device.clone());
        Adguard {
            id,
            client,
            seen,
            notifier,
            events,
            device,
            last: Read::default(),
            failures: 0,
            problem: None,
            interval,
        }
    }

    fn set_availability(&mut self, a: Availability) {
        if self.device.availability != a {
            self.device.availability = a;
            self.notifier.availability(&self.id, a);
        }
    }

    fn set_problem(&mut self, problem: Option<String>) {
        if self.problem != problem {
            self.problem = problem.clone();
            let _ = self.events.try_send(FromServer::Problem {
                id: self.id.clone(),
                problem,
            });
        }
    }

    fn done(&mut self, r: Result<Read, Failure>) -> Next {
        match r {
            Ok(r) => {
                self.failures = 0;
                self.set_problem(None);
                let seen = seen(&r);
                if seen != self.seen {
                    self.seen = seen;
                    self.device = describe(
                        &self.id,
                        &self.client.target.host,
                        &self.seen,
                        self.device.availability,
                    );
                    self.notifier.device(self.device.clone());
                    let _ = self.events.try_send(FromServer::Seen {
                        id: self.id.clone(),
                        seen: Box::new(self.seen.clone()),
                    });
                }
                self.set_availability(Availability::Online);
                for (part, cap, value, data) in readings(&r) {
                    self.notifier.value(&self.id, part, cap, value, data);
                }
                self.last = r;
                Next::Interval
            }
            Err(e) => {
                self.failures += 1;
                let problem = match &e {
                    Failure::Refused => Some("AdGuard Home refused the user name or password.".to_owned()),
                    Failure::Io(io) if local::is_other_certificate(io) => Some(
                        "It shows another certificate than when it was added; add it again if that is expected."
                            .to_owned(),
                    ),
                    _ => None,
                };
                let hard = problem.is_some();
                if hard {
                    self.set_problem(problem);
                }
                if self.failures == OFFLINE_AFTER || (hard && self.failures == 1) {
                    tracing::warn!("{} at {}: {e}", self.id, self.client.target.authority());
                }
                if self.failures >= OFFLINE_AFTER || hard {
                    self.set_availability(Availability::Offline);
                }
                if self.failures == 1 && !hard {
                    Next::Retry
                } else {
                    Next::Interval
                }
            }
        }
    }
}

impl Work for Adguard {
    fn interval(&self) -> Duration {
        self.interval
    }

    async fn read(mut self) -> (Self, Next) {
        let r = read(&self.client).await;
        let next = self.done(r);
        (self, next)
    }

    async fn command(mut self, p: CommandParams) -> (Self, Next) {
        let known = SWITCHES.iter().any(|(part, _)| *part == p.part) && p.capability == "onoff";
        let wanted = match p.command.as_str() {
            "turn_on" => Some(true),
            "turn_off" => Some(false),
            "toggle" => self.last.on(&p.part).map(|on| !on),
            _ => None,
        };
        let (true, Some(on)) = (known, wanted) else {
            let why = if known && p.command == "toggle" {
                "Its state is not known yet, so it cannot be toggled."
            } else {
                "AdGuard Home takes no such command."
            };
            self.notifier
                .operation(Operation::new(&p.op, OpState::Failed).error(why));
            return (self, Next::Interval);
        };
        if let Err(e) = switch(&self.client, &self.last, &p.part, on).await {
            self.notifier
                .operation(Operation::new(&p.op, OpState::Failed).error(e.to_string()));
            return (self, Next::Now);
        }
        // Read again at once: the new state confirms it.
        let r = read(&self.client).await;
        let now = r.as_ref().ok().and_then(|r| r.on(&p.part));
        let _ = self.done(r);
        let word = if on { "on" } else { "off" };
        let update = if now == Some(on) {
            Operation::new(&p.op, OpState::Confirmed).evidence(format!("AdGuard Home reports it {word}."))
        } else {
            Operation::new(&p.op, OpState::Sent)
                .evidence("AdGuard Home took the change but does not report it yet.")
        };
        self.notifier.operation(update);
        (self, Next::Interval)
    }
}

/// AdGuard Home ready to be added.
#[derive(Debug, Clone)]
pub struct Probed {
    pub host: String,
    pub port: u16,
    pub pin: Option<String>,
    pub seen: Seen,
}

/// Reaches AdGuard Home and reads it once, for the set-up conversation.
pub async fn probe(host: String, port: u16, tls: bool, login: Option<Login>) -> Result<Probed, String> {
    let (target, slot) = if tls {
        let (trust, slot) = Trust::learn();
        (Target::secure(host.clone(), port, trust), Some(slot))
    } else {
        (Target::plain(host.clone(), port), None)
    };
    let shown = target.authority();
    let c = Client::new(target, login.as_ref());
    let r = read(&c).await.map_err(|e| match e {
        Failure::Io(e) => format!("Nothing answered at {shown} ({e})."),
        Failure::Refused => "AdGuard Home refused the user name or password.".to_owned(),
        Failure::Status(s) => {
            format!("The address {shown} answered HTTP {s}: it is not AdGuard Home's web interface.")
        }
        Failure::Bad(why) => format!("The address {shown} did not answer as AdGuard Home does: {why}."),
    })?;
    let pin = slot.and_then(|s| s.lock().ok().and_then(|g| g.clone()));
    if tls && pin.is_none() {
        return Err(format!("{shown} showed no certificate."));
    }
    Ok(Probed {
        host,
        port,
        pin,
        seen: seen(&r),
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn sample() -> Read {
        Read {
            status: json!({"version": "v0.107.50", "running": true, "language": "en",
                           "dns_addresses": ["127.0.0.1"], "dns_port": 53, "http_port": 3000,
                           "protection_enabled": true}),
            stats: Some(json!({"num_dns_queries": 666, "num_blocked_filtering": 1337,
                               "num_replaced_safebrowsing": 42, "num_replaced_parental": 13,
                               "num_replaced_safesearch": 18, "avg_processing_time": 0.03141})),
            filtering: Some(json!({"enabled": true, "interval": 72, "filters": []})),
            safebrowsing: Some(json!({"enabled": false})),
            parental: Some(json!({"enabled": true})),
            safesearch: None,
        }
    }

    #[test]
    fn adguard_home_is_described_and_read() {
        let r = sample();
        let s = seen(&r);
        assert_eq!(s.version, "v0.107.50");
        let d = describe("adguard_x", "192.168.1.2", &s, Availability::Online);
        let parts: Vec<&str> = d.parts.iter().map(|p| p.part.as_str()).collect();
        assert_eq!(
            parts,
            [
                "main",
                "protection",
                "filtering",
                "safe_browsing",
                "parental",
                "safe_search"
            ]
        );
        assert_eq!(d.kind.as_deref(), Some("dns_filter"));
        let v = readings(&r);
        let get = |part: &str, value: &str| {
            v.iter()
                .find(|x| x.0 == part && x.2 == value)
                .map(|x| x.3.clone())
        };
        assert_eq!(get("main", "queries"), Some(Data::Number(666.0)));
        // Home Assistant's tests record more blocked than asked: kept within 100 %.
        assert_eq!(get("main", "blocked_share"), Some(Data::Number(100.0)));
        assert_eq!(get("main", "response_time"), Some(Data::Number(0.03141)));
        assert_eq!(get("protection", "on"), Some(Data::Bool(true)));
        assert_eq!(get("safe_browsing", "on"), Some(Data::Bool(false)));
        // An AdGuard Home that does not tell its safe search reports nothing of it.
        assert_eq!(get("safe_search", "on"), None);
        assert_eq!(r.on("filtering"), Some(true));
    }

    #[test]
    fn the_account_goes_in_one_header() {
        let c = Client::new(
            Target::plain("127.0.0.1", 3000),
            Some(&Login {
                user: "user".into(),
                password: "pass".into(),
            }),
        );
        assert_eq!(c.authorization.as_deref(), Some("Basic dXNlcjpwYXNz"));
        assert!(Client::new(Target::plain("h", 80), None).authorization.is_none());
    }
}
