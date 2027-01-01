//! A Network UPS Tools server (`upsd`) and the UPSes it serves, over NUT's
//! network protocol on TCP port 3493: one line per request, `LIST UPS` once
//! when it is added, then `LIST VAR <ups>` for each UPS followed, every 10 s
//! on one kept connection, as the server pushes nothing. Reading needs no
//! account on most servers; when the server asks for one, the module sends
//! `USERNAME` and `PASSWORD` once per connection. It never sends a command
//! to a UPS.
//!
//! The UPS's status flags (`ups.status`: `OL`, `OB`, `LB`, `RB`, `BYPASS`,
//! `OFF`…) make its state; a change to on battery, back on mains or to a
//! low battery is also an event, so that a rule starts on it.

use std::collections::BTreeMap;
use std::io;
use std::time::Duration;

use homesm_base::Data;
use homesm_modkit::Notifier;
use homesm_protocol::{
    Availability, CommandParams, Device, Identifier, OpState, Operation, Part, PartCapability, Versions,
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

use crate::store::{Login, Ups, UpsSeen};
use crate::util::{cut, device_id, num, text};
use crate::work::{FromServer, Next, OFFLINE_AFTER, Work};

pub const PORT: u16 = 3493;
/// How often each UPS is read.
pub const INTERVAL: Duration = Duration::from_secs(10);
/// The time a server has to accept a connection, and to answer a request.
const TIMEOUT: Duration = Duration::from_secs(5);
/// The longest line read: NUT's values are at most 256 bytes, its names 64.
const MAX_LINE: usize = 512;
/// The most lines of one list (a UPS's variables, a server's UPSes).
const MAX_LINES: usize = 1024;
/// UPSes followed per server, at most.
pub const MAX_UPS: usize = 8;
/// A user name and a password are at most this long (NUT's own limit).
pub const MAX_LOGIN: usize = 64;

/// Splits a line into its words: words are separated by spaces, a word in
/// double quotes may hold spaces, and a backslash keeps the next character
/// as it is. `None` for a quote that is not closed.
pub fn words(line: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut chars = line.trim_end_matches(['\r', '\n']).chars().peekable();
    loop {
        while chars.peek() == Some(&' ') {
            chars.next();
        }
        let Some(&c) = chars.peek() else {
            return Some(out);
        };
        let mut w = String::new();
        if c == '"' {
            chars.next();
            loop {
                match chars.next()? {
                    '\\' => w.push(chars.next()?),
                    '"' => break,
                    c => w.push(c),
                }
            }
        } else {
            while let Some(&c) = chars.peek() {
                if c == ' ' {
                    break;
                }
                chars.next();
                if c == '\\' {
                    w.push(chars.next()?);
                } else {
                    w.push(c);
                }
            }
        }
        out.push(w);
    }
}

/// One word as NUT reads it: in quotes, with `"` and `\` escaped, where it
/// holds anything but letters, digits and `-_.`.
pub fn word(s: &str) -> String {
    if !s.is_empty()
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
    {
        return s.to_owned();
    }
    let mut out = String::from("\"");
    for c in s.chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// Why a request failed.
#[derive(Debug)]
pub enum Failure {
    Io(io::Error),
    /// The server answered `ERR` with this word: `ACCESS-DENIED`,
    /// `UNKNOWN-UPS`, `DATA-STALE`…
    Err(String),
    Bad(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::Io(e) => write!(f, "{e}"),
            Failure::Err(w) => write!(f, "the server answered ERR {w}"),
            Failure::Bad(why) => f.write_str(why),
        }
    }
}

impl Failure {
    /// The server refuses this client or its account.
    pub fn refused(&self) -> bool {
        matches!(self, Failure::Err(w) if matches!(w.as_str(),
            "ACCESS-DENIED" | "USERNAME-REQUIRED" | "PASSWORD-REQUIRED" | "INVALID-USERNAME"
            | "INVALID-PASSWORD" | "INVALID-ARGUMENT"))
    }
}

/// What a refused server means, in plain words.
pub fn refused_words(f: &Failure) -> String {
    match f {
        Failure::Err(w) if w == "ACCESS-DENIED" => {
            "The server does not let this machine read it: allow its address in upsd.conf (LISTEN) and its ACLs, or give a user of upsd.users.".into()
        }
        Failure::Err(w) if w.starts_with("USERNAME") || w.starts_with("PASSWORD") => {
            "The server asks for a user name and password (one of upsd.users).".into()
        }
        Failure::Err(w) if w.starts_with("INVALID") => "The server refused the user name or password.".into(),
        other => other.to_string(),
    }
}

/// One kept connection to a server.
pub struct Conn {
    stream: BufReader<TcpStream>,
}

impl Conn {
    /// Connects, and signs in when a user is given.
    pub async fn open(host: &str, port: u16, login: Option<&Login>) -> Result<Conn, Failure> {
        let addr = homesm_modkit::local::Target::plain(host, port).authority();
        let tcp = tokio::time::timeout(TIMEOUT, TcpStream::connect(&addr))
            .await
            .map_err(|_| {
                Failure::Io(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("{addr} did not answer"),
                ))
            })?
            .map_err(Failure::Io)?;
        let _ = tcp.set_nodelay(true);
        let mut c = Conn {
            stream: BufReader::new(tcp),
        };
        if let Some(l) = login.filter(|l| !l.user.is_empty()) {
            c.simple(&format!("USERNAME {}", word(&l.user))).await?;
            c.simple(&format!("PASSWORD {}", word(&l.password))).await?;
        }
        Ok(c)
    }

    async fn send(&mut self, line: &str) -> Result<(), Failure> {
        let mut bytes = line.as_bytes().to_vec();
        bytes.push(b'\n');
        tokio::time::timeout(TIMEOUT, self.stream.get_mut().write_all(&bytes))
            .await
            .map_err(|_| {
                Failure::Io(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the server did not take the request",
                ))
            })?
            .map_err(Failure::Io)
    }

    async fn line(&mut self) -> Result<String, Failure> {
        let mut buf = Vec::new();
        let n = tokio::time::timeout(
            TIMEOUT,
            (&mut self.stream)
                .take(MAX_LINE as u64 + 1)
                .read_until(b'\n', &mut buf),
        )
        .await
        .map_err(|_| {
            Failure::Io(io::Error::new(
                io::ErrorKind::TimedOut,
                "the server did not answer in time",
            ))
        })?
        .map_err(Failure::Io)?;
        if n == 0 {
            return Err(Failure::Io(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the server closed the connection",
            )));
        }
        if !buf.ends_with(b"\n") {
            return Err(Failure::Bad(format!("a line longer than {MAX_LINE} bytes")));
        }
        Ok(String::from_utf8_lossy(&buf)
            .trim_end_matches(['\r', '\n'])
            .to_owned())
    }

    /// A request answered with `OK`.
    async fn simple(&mut self, request: &str) -> Result<(), Failure> {
        self.send(request).await?;
        let l = self.line().await?;
        if l.starts_with("OK") {
            return Ok(());
        }
        Err(err(&l))
    }

    /// A `LIST` request: its lines between `BEGIN LIST` and `END LIST`,
    /// each as words.
    pub async fn list(&mut self, what: &str) -> Result<Vec<Vec<String>>, Failure> {
        self.send(&format!("LIST {what}")).await?;
        let first = self.line().await?;
        if !first.starts_with("BEGIN LIST") {
            return Err(err(&first));
        }
        let mut out = Vec::new();
        loop {
            let l = self.line().await?;
            if l.starts_with("END LIST") {
                return Ok(out);
            }
            if out.len() >= MAX_LINES {
                return Err(Failure::Bad(format!("a list longer than {MAX_LINES} lines")));
            }
            out.push(words(&l).ok_or_else(|| Failure::Bad("a line with an open quote".into()))?);
        }
    }

    /// The UPSes the server serves: name and description.
    pub async fn ups(&mut self) -> Result<Vec<(String, String)>, Failure> {
        Ok(self
            .list("UPS")
            .await?
            .into_iter()
            .filter(|w| w.len() >= 2 && w[0] == "UPS")
            .map(|w| (cut(&w[1], 64), w.get(2).map(|d| cut(d, 60)).unwrap_or_default()))
            .take(MAX_UPS * 4)
            .collect())
    }

    /// A UPS's variables.
    pub async fn vars(&mut self, ups: &str) -> Result<BTreeMap<String, String>, Failure> {
        Ok(self
            .list(&format!("VAR {}", word(ups)))
            .await?
            .into_iter()
            .filter(|w| w.len() >= 4 && w[0] == "VAR")
            .map(|mut w| (std::mem::take(&mut w[2]), std::mem::take(&mut w[3])))
            .collect())
    }

    /// Says goodbye, so that the server does not log a lost client.
    pub async fn close(mut self) {
        let _ = self.simple("LOGOUT").await;
    }
}

fn err(line: &str) -> Failure {
    match line.strip_prefix("ERR ") {
        Some(rest) => Failure::Err(rest.split_whitespace().next().unwrap_or_default().to_owned()),
        None => Failure::Bad("the answer is not NUT's".into()),
    }
}

/// The status flags of `ups.status`.
fn flags(vars: &BTreeMap<String, String>) -> Vec<&str> {
    vars.get("ups.status")
        .map(|s| s.split_whitespace().collect())
        .unwrap_or_default()
}

/// The UPS's state from its status flags.
pub fn state(vars: &BTreeMap<String, String>) -> Option<&'static str> {
    let f = flags(vars);
    let has = |x: &str| f.contains(&x);
    if has("OFF") {
        Some("off")
    } else if has("BYPASS") {
        Some("bypass")
    } else if has("LB") {
        Some("low_battery")
    } else if has("OB") {
        Some("on_battery")
    } else if has("OL") {
        Some("on_mains")
    } else {
        None
    }
}

/// The events a change of state brings: none at the first read.
pub fn events(before: Option<&str>, now: &str) -> Vec<&'static str> {
    let Some(before) = before else {
        return Vec::new();
    };
    let on_battery = |s: &str| s == "on_battery" || s == "low_battery";
    let mut out = Vec::new();
    if on_battery(now) && !on_battery(before) {
        out.push("on_battery");
    }
    if now == "low_battery" && before != "low_battery" {
        out.push("battery_low");
    }
    if now == "on_mains" && on_battery(before) {
        out.push("on_mains");
    }
    out
}

fn var<'a>(vars: &'a BTreeMap<String, String>, names: &[&str]) -> Option<&'a str> {
    names
        .iter()
        .find_map(|n| vars.get(*n))
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
}

fn number(vars: &BTreeMap<String, String>, name: &str) -> Option<f64> {
    vars.get(name)
        .and_then(|s| num(&serde_json::Value::String(s.clone())))
}

/// The power it gives: `ups.realpower`, else its load and its nominal power.
fn power(vars: &BTreeMap<String, String>) -> Option<f64> {
    number(vars, "ups.realpower").or_else(|| {
        let load = number(vars, "ups.load")?;
        let nominal = number(vars, "ups.realpower.nominal")?;
        Some((load * nominal / 100.0 * 10.0).round() / 10.0)
    })
}

/// What a UPS is and reports, from its variables.
pub fn seen(vars: &BTreeMap<String, String>) -> UpsSeen {
    let t = |names: &[&str]| var(vars, names).map(|s| cut(s, 60)).unwrap_or_default();
    let serial = var(vars, &["ups.serial", "device.serial"]).unwrap_or_default();
    UpsSeen {
        maker: t(&["ups.mfr", "device.mfr"]),
        model: t(&["ups.model", "device.model"]),
        serial: if device_id("", serial).is_some() {
            cut(serial, 60)
        } else {
            String::new()
        },
        firmware: t(&["ups.firmware", "ups.firmware.aux"]),
        runtime: number(vars, "battery.runtime").is_some(),
        load: number(vars, "ups.load").is_some(),
        charge: number(vars, "battery.charge").is_some(),
        battery_voltage: number(vars, "battery.voltage").is_some(),
        power: power(vars).is_some(),
        input_voltage: number(vars, "input.voltage").is_some(),
    }
}

/// The device as the protocol describes it.
pub fn describe(u: &Ups, server: &str, availability: Availability) -> Device {
    let s = &u.seen;
    let pick = |pairs: &[(bool, &'static str)]| -> Vec<&'static str> {
        pairs.iter().filter(|(on, _)| *on).map(|(_, v)| *v).collect()
    };
    let mut caps = vec![
        PartCapability::new("ups").with_values(&pick(&[
            (s.runtime, "runtime"),
            (s.load, "load"),
            (true, "replace_battery"),
        ])),
        PartCapability::new("battery").with_values(&pick(&[
            (s.charge, "level"),
            (true, "low"),
            (s.battery_voltage, "voltage"),
        ])),
    ];
    if s.power {
        caps.push(
            PartCapability::new("power_measurement").with_values(&pick(&[(s.input_voltage, "voltage")])),
        );
    }
    let identifier = if s.serial.is_empty() {
        Identifier::new("vendor", cut(&format!("nut:{server}/{}", u.name), 128))
    } else {
        Identifier::new("serial", s.serial.clone())
    };
    let name = text(&serde_json::Value::String(u.description.clone()))
        .filter(|d| {
            !d.eq_ignore_ascii_case("Description unavailable") && !d.eq_ignore_ascii_case("unavailable")
        })
        .or_else(|| {
            let mm = format!("{} {}", s.maker, s.model);
            (!mm.trim().is_empty()).then(|| mm.trim().to_owned())
        });
    Device::new(
        &u.device,
        vec![identifier],
        availability,
        vec![Part::new("main", caps)],
    )
    .maker((!s.maker.is_empty()).then(|| s.maker.clone()))
    .model((!s.model.is_empty()).then(|| s.model.clone()))
    .versions((!s.firmware.is_empty()).then(|| Versions::new().software(s.firmware.clone())))
    .kind("ups")
    .suggested_name(name)
    .local(true)
}

/// The readings of one read of a UPS: capability, value, data.
pub fn readings(vars: &BTreeMap<String, String>) -> Vec<(&'static str, &'static str, Data)> {
    let f = flags(vars);
    let mut out = Vec::new();
    if let Some(s) = state(vars) {
        out.push(("ups", "state", Data::Text(s.into())));
    }
    if let Some(r) = number(vars, "battery.runtime") {
        out.push(("ups", "runtime", Data::Number(r.max(0.0))));
    }
    if let Some(l) = number(vars, "ups.load") {
        out.push(("ups", "load", Data::Number(l.clamp(0.0, 200.0))));
    }
    if !f.is_empty() {
        out.push(("ups", "replace_battery", Data::Bool(f.contains(&"RB"))));
        out.push(("battery", "low", Data::Bool(f.contains(&"LB"))));
    }
    if let Some(c) = number(vars, "battery.charge") {
        out.push(("battery", "level", Data::Number(c.clamp(0.0, 100.0))));
    }
    if let Some(v) = number(vars, "battery.voltage") {
        out.push(("battery", "voltage", Data::Number(v.clamp(0.0, 60.0))));
    }
    if let Some(p) = power(vars) {
        out.push(("power_measurement", "power", Data::Number(p)));
        if let Some(v) = number(vars, "input.voltage") {
            out.push(("power_measurement", "voltage", Data::Number(v.clamp(0.0, 1000.0))));
        }
    }
    out
}

/// One UPS followed.
struct Followed {
    entry: Ups,
    device: Device,
    state: Option<&'static str>,
}

/// A NUT server's task.
pub struct Server {
    id: String,
    host: String,
    port: u16,
    login: Option<Login>,
    conn: Option<Conn>,
    ups: Vec<Followed>,
    notifier: Notifier,
    events: mpsc::Sender<FromServer>,
    failures: u32,
    problem: Option<String>,
    interval: Duration,
}

impl Server {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        host: String,
        port: u16,
        login: Option<Login>,
        ups: Vec<Ups>,
        notifier: Notifier,
        events: mpsc::Sender<FromServer>,
        interval: Duration,
    ) -> Server {
        let addr = homesm_modkit::local::Target::plain(host.clone(), port).authority();
        let ups = ups
            .into_iter()
            .map(|entry| {
                let device = describe(&entry, &addr, Availability::Unknown);
                notifier.device(device.clone());
                Followed {
                    entry,
                    device,
                    state: None,
                }
            })
            .collect();
        Server {
            id,
            host,
            port,
            login,
            conn: None,
            ups,
            notifier,
            events,
            failures: 0,
            problem: None,
            interval,
        }
    }

    fn address(&self) -> String {
        homesm_modkit::local::Target::plain(self.host.clone(), self.port).authority()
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

    fn availability(notifier: &Notifier, f: &mut Followed, a: Availability) {
        if f.device.availability != a {
            f.device.availability = a;
            notifier.availability(&f.device.device, a);
        }
    }

    /// One UPS read: its description, readings and events.
    fn update(&mut self, i: usize, vars: &BTreeMap<String, String>) -> bool {
        let addr = self.address();
        let Some(f) = self.ups.get_mut(i) else {
            return false;
        };
        let mut changed = false;
        let seen = seen(vars);
        if seen != f.entry.seen {
            f.entry.seen = seen;
            f.device = describe(&f.entry, &addr, f.device.availability);
            self.notifier.device(f.device.clone());
            changed = true;
        }
        Self::availability(&self.notifier, f, Availability::Online);
        let id = f.device.device.clone();
        for (cap, value, data) in readings(vars) {
            self.notifier.value(&id, "main", cap, value, data);
        }
        if let Some(now) = state(vars) {
            for e in events(f.state, now) {
                tracing::info!("{id}: {e}");
                self.notifier.event(&id, "main", "ups", e, None);
            }
            f.state = Some(now);
        }
        changed
    }

    async fn read_all(&mut self) -> Result<bool, Failure> {
        if self.conn.is_none() {
            self.conn = Some(Conn::open(&self.host, self.port, self.login.as_ref()).await?);
        }
        let mut changed = false;
        for i in 0..self.ups.len() {
            let name = self.ups[i].entry.name.clone();
            let Some(conn) = self.conn.as_mut() else {
                break;
            };
            match conn.vars(&name).await {
                Ok(vars) => changed |= self.update(i, &vars),
                // The server answers, but has nothing fresh from this UPS.
                Err(Failure::Err(w))
                    if matches!(w.as_str(), "DATA-STALE" | "DRIVER-NOT-CONNECTED" | "UNKNOWN-UPS") =>
                {
                    if let Some(f) = self.ups.get_mut(i) {
                        if f.device.availability == Availability::Online {
                            tracing::warn!("{} ({name}): ERR {w}", f.device.device);
                        }
                        Self::availability(&self.notifier, f, Availability::Offline);
                    }
                }
                Err(e) => return Err(e),
            }
        }
        Ok(changed)
    }
}

impl Work for Server {
    fn interval(&self) -> Duration {
        self.interval
    }

    async fn read(mut self) -> (Self, Next) {
        match self.read_all().await {
            Ok(changed) => {
                self.failures = 0;
                self.set_problem(None);
                if changed {
                    let _ = self.events.try_send(FromServer::Ups {
                        id: self.id.clone(),
                        ups: self.ups.iter().map(|f| f.entry.clone()).collect(),
                    });
                }
                (self, Next::Interval)
            }
            Err(e) => {
                self.conn = None;
                self.failures += 1;
                let hard = e.refused();
                if hard {
                    self.set_problem(Some(refused_words(&e)));
                }
                if self.failures == OFFLINE_AFTER || (hard && self.failures == 1) {
                    tracing::warn!("{} at {}: {e}", self.id, self.address());
                }
                if self.failures >= OFFLINE_AFTER || hard {
                    for f in &mut self.ups {
                        Self::availability(&self.notifier, f, Availability::Offline);
                    }
                }
                let next = if self.failures == 1 && !hard {
                    Next::Retry
                } else {
                    Next::Interval
                };
                (self, next)
            }
        }
    }

    async fn command(self, p: CommandParams) -> (Self, Next) {
        self.notifier
            .operation(Operation::new(&p.op, OpState::Failed).error("A UPS takes no commands here."));
        (self, Next::Interval)
    }

    fn forget(&mut self, device: &str) {
        self.ups.retain(|f| f.device.device != device);
    }

    async fn stop(mut self) {
        if let Some(c) = self.conn.take() {
            c.close().await;
        }
    }
}

/// A server ready to be added: its UPSes, each with its variables.
#[derive(Debug, Clone)]
pub struct Probed {
    pub host: String,
    pub port: u16,
    pub ups: Vec<(String, String, BTreeMap<String, String>)>,
}

/// Reaches a server and reads each of its UPSes once, for the set-up
/// conversation.
pub async fn probe(host: String, port: u16, login: Option<Login>) -> Result<Probed, Failure> {
    let mut c = Conn::open(&host, port, login.as_ref()).await?;
    let list = c.ups().await?;
    let mut ups = Vec::new();
    for (name, description) in list.into_iter().take(MAX_UPS) {
        // A UPS whose driver is not running is added all the same.
        let vars = match c.vars(&name).await {
            Ok(v) => v,
            Err(Failure::Err(_)) => BTreeMap::new(),
            Err(e) => return Err(e),
        };
        ups.push((name, description, vars));
    }
    c.close().await;
    Ok(Probed { host, port, ups })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// A recorded answer of Home Assistant's nut tests (Apache-2.0).
    fn fixture(name: &str) -> BTreeMap<String, String> {
        let path = format!("{}/tests/fixtures/nut/{name}.json", env!("CARGO_MANIFEST_DIR"));
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        v.as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
            .collect()
    }

    #[test]
    fn lines_are_split_into_words() {
        assert_eq!(
            words(r#"VAR ups ups.status "OL CHRG""#).unwrap(),
            ["VAR", "ups", "ups.status", "OL CHRG"]
        );
        assert_eq!(
            words(r#"UPS myups "Back-UPS \"ES\" \\ 600""#).unwrap(),
            ["UPS", "myups", r#"Back-UPS "ES" \ 600"#]
        );
        assert_eq!(words("BEGIN LIST UPS\r\n").unwrap(), ["BEGIN", "LIST", "UPS"]);
        assert_eq!(words(r#"VAR a "open"#), None);
        assert_eq!(word("secret pass\"1"), r#""secret pass\"1""#);
        assert_eq!(word("ups-1"), "ups-1");
        assert!(matches!(err("ERR ACCESS-DENIED"), Failure::Err(w) if w == "ACCESS-DENIED"));
        assert!(err("ERR ACCESS-DENIED").refused());
        assert!(!err("ERR DATA-STALE").refused());
    }

    #[test]
    fn states_and_events_follow_the_status() {
        let s = |status: &str| BTreeMap::from([("ups.status".to_owned(), status.to_owned())]);
        assert_eq!(state(&s("OL CHRG")), Some("on_mains"));
        assert_eq!(state(&s("OB DISCHRG")), Some("on_battery"));
        assert_eq!(state(&s("OB LB")), Some("low_battery"));
        assert_eq!(state(&s("OL BYPASS")), Some("bypass"));
        assert_eq!(state(&s("OFF")), Some("off"));
        assert_eq!(state(&s("CAL")), None);
        assert!(events(None, "on_battery").is_empty());
        assert_eq!(events(Some("on_mains"), "on_battery"), ["on_battery"]);
        assert_eq!(events(Some("on_battery"), "low_battery"), ["battery_low"]);
        assert_eq!(
            events(Some("on_mains"), "low_battery"),
            ["on_battery", "battery_low"]
        );
        assert_eq!(events(Some("low_battery"), "on_mains"), ["on_mains"]);
        assert!(events(Some("on_mains"), "on_mains").is_empty());
    }

    #[test]
    fn recorded_ups_are_read() {
        let v = fixture("CP1500PFCLCD");
        let s = seen(&v);
        assert_eq!(s.maker, "CPS");
        assert_eq!(s.model, "CP1500PFCLCD");
        // A serial number of zeros is none.
        assert_eq!(s.serial, "");
        assert!(s.runtime && s.load && s.charge && s.power && s.input_voltage);
        let r = readings(&v);
        let get = |c: &str, val: &str| {
            r.iter()
                .find(|(cc, vv, _)| *cc == c && *vv == val)
                .map(|x| x.2.clone())
        };
        assert_eq!(get("ups", "state"), Some(Data::Text("on_mains".into())));
        assert_eq!(get("ups", "runtime"), Some(Data::Number(10530.0)));
        assert_eq!(get("battery", "level"), Some(Data::Number(100.0)));
        assert_eq!(get("battery", "low"), Some(Data::Bool(false)));
        // No ups.realpower: its load times its nominal power.
        assert_eq!(get("power_measurement", "power"), Some(Data::Number(0.0)));
        assert_eq!(get("power_measurement", "voltage"), Some(Data::Number(122.0)));
        let u = Ups {
            name: "ups".into(),
            device: "ups_x".into(),
            description: "Description unavailable".into(),
            seen: s,
        };
        let d = describe(&u, "192.168.1.5:3493", Availability::Online);
        assert_eq!(d.kind.as_deref(), Some("ups"));
        assert_eq!(d.suggested_name.as_deref(), Some("CPS CP1500PFCLCD"));
        assert_eq!(d.identifiers[0].value, "nut:192.168.1.5:3493/ups");
        let caps: Vec<&str> = d.parts[0]
            .capabilities
            .iter()
            .map(|c| c.capability.as_str())
            .collect();
        assert_eq!(caps, ["ups", "battery", "power_measurement"]);
        // A power distribution unit tells no UPS status: no state.
        assert_eq!(state(&fixture("EATON-EPDU-G3")), None);
        // Every recorded UPS has a state and a description.
        for f in [
            "5E650I",
            "5E850I",
            "BACKUPSES600M1",
            "CP1350C",
            "DL650ELCD",
            "EATON5P1550",
            "PR3000RT2U",
            "blazer_usb",
        ] {
            let v = fixture(f);
            assert!(state(&v).is_some(), "{f}");
            assert!(!seen(&v).model.is_empty() || f == "blazer_usb", "{f}");
        }
    }
}
