//! A Synology NAS over the DSM Web API: `SYNO.API.Info` for where each API
//! answers, a session from `SYNO.API.Auth` (format `sid`), then every 60 s
//! `SYNO.DSM.Info` (model, version, temperature, uptime),
//! `SYNO.Core.System.Utilization` (processor and memory) and
//! `SYNO.Storage.CGI.Storage` (volumes and disks). `SYNO.Core.System`
//! restarts it and shuts it down.
//!
//! The password goes only in the body of the sign-in request, never in an
//! address; the session id goes in the query of each request, which errors
//! and logs never show.

use std::io;
use std::time::Duration;

use homesm_base::Data;
use homesm_base::time::{format_rfc3339, now_ms};
use homesm_modkit::Notifier;
use homesm_modkit::local::{self, Call, Target, Trust};
use homesm_protocol::{
    Availability, CommandParams, Device, Identifier, OpState, Operation, Part, PartCapability, Versions,
};
use serde_json::Value;
use tokio::sync::mpsc;

use crate::store::{Disk, Login, Seen, Volume};
use crate::util::{cut, num, part_id, text};
use crate::work::{FromServer, Next, OFFLINE_AFTER, Work};

/// How often a NAS is read.
pub const INTERVAL: Duration = Duration::from_secs(60);
pub const PORT_TLS: u16 = 5001;
pub const PORT_PLAIN: u16 = 5000;
/// The largest answer read: a NAS with many disks describes each at length.
const MAX_ANSWER: usize = 512 * 1024;
/// Volumes and disks kept per NAS, at most.
pub const MAX_VOLUMES: usize = 16;
pub const MAX_DISKS: usize = 32;
/// The name of the session HomeSM opens.
const SESSION: &str = "homesm";
/// A start time that moved by less than this is the same start.
const SAME_START_MS: i64 = 10_000;

pub const AUTH: &str = "SYNO.API.Auth";
pub const INFO: &str = "SYNO.DSM.Info";
pub const SYSTEM: &str = "SYNO.Core.System";
pub const UTILIZATION: &str = "SYNO.Core.System.Utilization";
pub const STORAGE: &str = "SYNO.Storage.CGI.Storage";
/// The APIs used, and the newest version of each this module speaks.
const WANTED: [(&str, u32); 5] = [(AUTH, 6), (INFO, 2), (SYSTEM, 1), (UTILIZATION, 1), (STORAGE, 1)];

/// Why a request failed.
#[derive(Debug)]
pub enum Failure {
    /// The NAS cannot be reached, or broke off.
    Io(io::Error),
    /// The NAS refused the account (an error of `SYNO.API.Auth`'s login).
    Refused(i64),
    /// Another error code of the DSM Web API.
    Code(i64),
    /// An answer that is not what the API describes.
    Bad(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::Io(e) => write!(f, "{e}"),
            Failure::Refused(c) => f.write_str(refused(*c)),
            Failure::Code(c) => write!(f, "the NAS answered with error {c}"),
            Failure::Bad(why) => f.write_str(why),
        }
    }
}

/// What a refused sign-in means, in plain words.
pub fn refused(code: i64) -> &'static str {
    match code {
        400 => "The NAS refused the user name or password.",
        401 => "This account is disabled on the NAS.",
        402 => "This account may not sign in to DSM.",
        403 | 404 | 406 => {
            "This account signs in with a second step (2-step verification). Make an account for HomeSM without it, and add the NAS with that."
        }
        407 => {
            "The NAS blocked this machine's address after failed sign-ins: unblock it in DSM (Control Panel › Security › Protection), or wait."
        }
        408..=410 => "The account's password has expired or must be changed: change it in DSM first.",
        _ => "The NAS refused the account.",
    }
}

/// A session has ended: sign in again.
fn expired(code: i64) -> bool {
    matches!(code, 106 | 107 | 119)
}

/// Where an API answers and the version spoken with it.
#[derive(Debug, Clone, PartialEq)]
pub struct Api {
    pub path: String,
    pub version: u32,
}

/// The APIs of `WANTED` this NAS has.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Apis {
    pub auth: Option<Api>,
    pub info: Option<Api>,
    pub system: Option<Api>,
    pub utilization: Option<Api>,
    pub storage: Option<Api>,
}

/// Reads `SYNO.API.Info`'s answer: each API's path and the newest version
/// both sides speak.
pub fn apis(data: &Value) -> Apis {
    let one = |name: &str, wanted: u32| -> Option<Api> {
        let a = data.get(name)?;
        let path = a.get("path")?.as_str()?.trim_start_matches('/').to_owned();
        let valid = !path.is_empty()
            && path
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-' | b'/'));
        let max = num(a.get("maxVersion")?)? as u32;
        let min = a.get("minVersion").and_then(num).map_or(1, |n| n as u32);
        let version = max.min(wanted);
        (valid && version >= min).then_some(Api { path, version })
    };
    let w = |n: &str| WANTED.iter().find(|(a, _)| *a == n).map_or(1, |(_, v)| *v);
    Apis {
        auth: one(AUTH, w(AUTH)),
        info: one(INFO, w(INFO)),
        system: one(SYSTEM, w(SYSTEM)),
        utilization: one(UTILIZATION, w(UTILIZATION)),
        storage: one(STORAGE, w(STORAGE)),
    }
}

/// The answer of one request: its data, or its error code.
pub fn answer(body: &Value) -> Result<Value, Failure> {
    match body.get("success").and_then(Value::as_bool) {
        Some(true) => Ok(body.get("data").cloned().unwrap_or(Value::Null)),
        Some(false) => Err(Failure::Code(
            body.pointer("/error/code")
                .and_then(num)
                .map_or(100, |c| c as i64),
        )),
        None => Err(Failure::Bad("the answer is not the DSM Web API's".into())),
    }
}

/// A conversation with one NAS: where it answers, its account, its APIs
/// and the session.
pub struct Session {
    pub target: Target,
    login: Login,
    apis: Option<Apis>,
    sid: Option<String>,
}

impl Session {
    pub fn new(target: Target, login: Login) -> Session {
        Session {
            target,
            login,
            apis: None,
            sid: None,
        }
    }

    async fn get(&self, target: String) -> Result<Value, Failure> {
        let a = local::send(&self.target, &Call::get(target, MAX_ANSWER))
            .await
            .map_err(Failure::Io)?;
        if a.status != 200 {
            return Err(Failure::Bad(format!("the NAS answered HTTP {}", a.status)));
        }
        a.json()
            .ok_or_else(|| Failure::Bad("the answer is not JSON".into()))
    }

    /// Asks where the APIs answer.
    async fn discover(&mut self) -> Result<Apis, Failure> {
        let names: Vec<&str> = WANTED.iter().map(|(n, _)| *n).collect();
        let body = self
            .get(format!(
                "/webapi/query.cgi?api=SYNO.API.Info&version=1&method=query&query={}",
                names.join(",")
            ))
            .await?;
        let found = apis(&answer(&body)?);
        if found.auth.is_none() || found.info.is_none() {
            return Err(Failure::Bad(
                "this NAS does not offer the DSM Web API's sign-in".into(),
            ));
        }
        Ok(found)
    }

    async fn sign_in(&mut self) -> Result<(), Failure> {
        let apis = match &self.apis {
            Some(a) => a.clone(),
            None => {
                let a = self.discover().await?;
                self.apis = Some(a.clone());
                a
            }
        };
        let Some(auth) = apis.auth else {
            return Err(Failure::Bad(
                "this NAS does not offer the DSM Web API's sign-in".into(),
            ));
        };
        let form = format!(
            "api={AUTH}&version={}&method=login&account={}&passwd={}&session={SESSION}&format=sid",
            auth.version,
            crate::util::encode(&self.login.user),
            crate::util::encode(&self.login.password),
        );
        let call = Call::post(format!("/webapi/{}", auth.path), MAX_ANSWER)
            .body("application/x-www-form-urlencoded", form.into_bytes());
        let a = local::send(&self.target, &call).await.map_err(Failure::Io)?;
        if a.status != 200 {
            return Err(Failure::Bad(format!("the NAS answered HTTP {}", a.status)));
        }
        let body = a
            .json()
            .ok_or_else(|| Failure::Bad("the answer is not JSON".into()))?;
        let data = answer(&body).map_err(|e| match e {
            Failure::Code(c) => Failure::Refused(c),
            other => other,
        })?;
        let sid = data
            .get("sid")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && s.len() <= 512)
            .ok_or_else(|| Failure::Bad("the sign-in gave no session".into()))?;
        self.sid = Some(sid.to_owned());
        Ok(())
    }

    /// One request of an API with the present session.
    async fn once(&self, api: &Api, name: &str, method: &str, extra: &str) -> Result<Value, Failure> {
        let sid = self.sid.as_deref().unwrap_or_default();
        let body = self
            .get(format!(
                "/webapi/{}?api={name}&version={}&method={method}{extra}&_sid={}",
                api.path,
                api.version,
                crate::util::encode(sid)
            ))
            .await?;
        answer(&body)
    }

    /// One request of an API, signed in first when there is no session,
    /// and again once when the session has ended.
    pub async fn call(&mut self, name: &str, method: &str, extra: &str) -> Result<Value, Failure> {
        if self.sid.is_none() {
            self.sign_in().await?;
        }
        let api = self
            .apis
            .as_ref()
            .and_then(|a| match name {
                INFO => a.info.clone(),
                SYSTEM => a.system.clone(),
                UTILIZATION => a.utilization.clone(),
                STORAGE => a.storage.clone(),
                _ => None,
            })
            .ok_or(Failure::Code(102))?;
        match self.once(&api, name, method, extra).await {
            Err(Failure::Code(c)) if expired(c) => {
                tracing::debug!("the session ended (error {c}); signing in again");
                self.sid = None;
                self.sign_in().await?;
                self.once(&api, name, method, extra).await
            }
            other => other,
        }
    }

    /// Ends the session.
    pub async fn sign_out(&mut self) {
        let (Some(sid), Some(auth)) = (self.sid.take(), self.apis.as_ref().and_then(|a| a.auth.clone()))
        else {
            return;
        };
        let target = format!(
            "/webapi/{}?api={AUTH}&version={}&method=logout&session={SESSION}&_sid={}",
            auth.path,
            auth.version,
            crate::util::encode(&sid)
        );
        let _ = local::send(&self.target, &Call::get(target, MAX_ANSWER)).await;
    }
}

/// What one read gives.
#[derive(Debug, Clone, Default)]
pub struct Read {
    pub info: Value,
    pub utilization: Option<Value>,
    pub storage: Option<Value>,
    /// The account may not read the volumes and disks (not an
    /// administrator).
    pub storage_refused: bool,
}

/// Reads a NAS whole.
pub async fn read(s: &mut Session) -> Result<Read, Failure> {
    let info = s.call(INFO, "getinfo", "").await?;
    let optional = |r: Result<Value, Failure>| match r {
        Ok(v) => Ok((Some(v), false)),
        // Not allowed for this account, or not on this NAS.
        Err(Failure::Code(102..=105)) => Ok((None, true)),
        Err(e) => Err(e),
    };
    let (utilization, _) = optional(s.call(UTILIZATION, "get", "").await)?;
    let (storage, storage_refused) = optional(s.call(STORAGE, "load_info", "").await)?;
    Ok(Read {
        info,
        utilization,
        storage,
        storage_refused,
    })
}

/// A volume's health from its status.
pub fn volume_health(status: &str) -> &'static str {
    match status.trim().to_ascii_lowercase().as_str() {
        "normal" | "optimizing" | "data_scrubbing" | "expanding" | "migrating" | "background" => "healthy",
        "degraded" => "degraded",
        "repairing" | "rebuilding" | "raid_syncing" | "resyncing" | "parity_checking" => "repairing",
        "crashed" | "failed" | "deleting" | "missing" => "failed",
        _ => "attention",
    }
}

/// A disk's health from its status, its SMART status and what DSM says of
/// its bad sectors and remaining life.
pub fn disk_health(d: &Value) -> &'static str {
    let word = |k: &str| {
        d.get(k)
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_default()
    };
    let status = word("status");
    let smart = word("smart_status");
    let overview = word("overview_status");
    let failed = [
        "crashed",
        "failing",
        "failed",
        "damage",
        "critical",
        "system_partition_failed",
    ];
    if failed
        .iter()
        .any(|f| *f == status || *f == smart || *f == overview)
    {
        return "failed";
    }
    let flagged = |k: &str| d.get(k).and_then(Value::as_bool).unwrap_or(false);
    let attention = ["warning", "abnormal", "attention"];
    if attention
        .iter()
        .any(|f| *f == status || *f == smart || *f == overview)
        || flagged("exceed_bad_sector_thr")
        || flagged("below_remain_life_thr")
    {
        return "attention";
    }
    "healthy"
}

/// A volume's name for people: its description, else "Volume" and its
/// number.
fn volume_label(v: &Value, id: &str) -> String {
    if let Some(d) = v
        .get("desc")
        .and_then(text)
        .or_else(|| v.get("display_name").and_then(text))
    {
        return d;
    }
    let n = v
        .get("num_id")
        .and_then(num)
        .map(|n| (n as i64).to_string())
        .or_else(|| {
            let digits: String = id.chars().filter(char::is_ascii_digit).collect();
            (!digits.is_empty()).then_some(digits)
        });
    match n {
        Some(n) => format!("Volume {n}"),
        None => v.get("vol_path").and_then(text).unwrap_or_else(|| cut(id, 60)),
    }
}

fn disk_label(d: &Value, id: &str) -> String {
    let name = d.get("name").and_then(text).unwrap_or_else(|| cut(id, 30));
    let model = [d.get("vendor").and_then(text), d.get("model").and_then(text)]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    if model.is_empty() {
        name
    } else {
        cut(&format!("{name} ({model})"), 60)
    }
}

/// What a NAS is, from one read.
pub fn seen(r: &Read) -> Seen {
    let i = &r.info;
    let mut volumes = Vec::new();
    let mut disks = Vec::new();
    if let Some(st) = &r.storage {
        for v in st.get("volumes").and_then(Value::as_array).into_iter().flatten() {
            if volumes.len() >= MAX_VOLUMES {
                break;
            }
            let Some(id) = v
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let part = if id.starts_with("volume_") {
                part_id("", id)
            } else {
                part_id("volume_", id)
            };
            if volumes.iter().any(|x: &Volume| x.part == part) {
                continue;
            }
            volumes.push(Volume {
                id: cut(id, 64),
                part,
                label: volume_label(v, id),
            });
        }
        for d in st.get("disks").and_then(Value::as_array).into_iter().flatten() {
            if disks.len() >= MAX_DISKS {
                break;
            }
            let Some(id) = d
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let part = part_id("disk_", id);
            if disks.iter().any(|x: &Disk| x.part == part) {
                continue;
            }
            disks.push(Disk {
                id: cut(id, 64),
                part,
                label: disk_label(d, id),
                temperature: d.get("temp").and_then(num).is_some(),
            });
        }
    }
    Seen {
        model: i.get("model").and_then(text).unwrap_or_default(),
        serial: i.get("serial").and_then(text).unwrap_or_default(),
        version: i
            .get("version_string")
            .and_then(text)
            .or_else(|| i.get("version").and_then(text))
            .unwrap_or_default(),
        temperature: i.get("temperature").and_then(num).is_some(),
        volumes,
        disks,
    }
}

/// The device as the protocol describes it.
pub fn describe(id: &str, host: &str, s: &Seen, availability: Availability) -> Device {
    let mut main = vec![
        PartCapability::new("processor").with_values(&["load_1", "load_5", "load_15"]),
        PartCapability::new("memory").with_values(&["total", "usage"]),
        PartCapability::new("uptime"),
    ];
    if s.temperature {
        main.push(PartCapability::new("temperature_measurement"));
    }
    main.push(PartCapability::new("restart"));
    main.push(PartCapability::new("shutdown"));
    let mut parts = vec![Part::new("main", main)];
    for v in &s.volumes {
        parts.push(
            Part::new(
                v.part.clone(),
                vec![
                    PartCapability::new("storage").with_values(&["used", "total", "usage"]),
                    PartCapability::new("storage_health"),
                ],
            )
            .label(v.label.clone()),
        );
    }
    for d in &s.disks {
        let mut caps = vec![PartCapability::new("storage_health")];
        if d.temperature {
            caps.push(PartCapability::new("temperature_measurement"));
        }
        parts.push(Part::new(d.part.clone(), caps).label(d.label.clone()));
    }
    let identifier = if s.serial.is_empty() {
        Identifier::new("ip", host)
    } else {
        Identifier::new("serial", s.serial.clone())
    };
    let model = (!s.model.is_empty()).then(|| s.model.clone());
    Device::new(id, vec![identifier], availability, parts)
        .maker("Synology")
        .model(model.clone())
        .versions((!s.version.is_empty()).then(|| Versions::new().software(s.version.clone())))
        .kind("nas")
        .suggested_name(model.map(|m| format!("Synology {m}")))
        .local(true)
}

/// One reading: part, capability, value, data.
pub type Value4 = (String, &'static str, &'static str, Data);

/// The readings of one read. `since` is the start time reported before,
/// kept when the new one is within a few seconds of it.
pub fn readings(r: &Read, s: &Seen, since: &mut Option<i64>, now: i64) -> Vec<Value4> {
    let mut out: Vec<Value4> = Vec::new();
    let main = || "main".to_owned();
    let i = &r.info;
    if let Some(t) = i.get("temperature").and_then(num) {
        out.push((main(), "temperature_measurement", "temperature", Data::Number(t)));
    }
    if let Some(up) = i.get("uptime").and_then(num).filter(|u| *u >= 0.0) {
        let candidate = now.saturating_sub((up * 1000.0) as i64);
        let start = match *since {
            Some(s) if candidate.saturating_sub(s).saturating_abs() < SAME_START_MS => s,
            _ => candidate / 1000 * 1000,
        };
        *since = Some(start);
        out.push((main(), "uptime", "since", Data::Text(format_rfc3339(start))));
    }
    if let Some(u) = &r.utilization {
        if let Some(cpu) = u.get("cpu") {
            let parts: Vec<f64> = ["user_load", "system_load", "other_load"]
                .iter()
                .filter_map(|k| cpu.get(*k).and_then(num))
                .collect();
            if !parts.is_empty() {
                let total: f64 = parts.iter().sum();
                out.push((
                    main(),
                    "processor",
                    "usage",
                    Data::Number(total.clamp(0.0, 100.0)),
                ));
            }
            for (k, v) in [
                ("1min_load", "load_1"),
                ("5min_load", "load_5"),
                ("15min_load", "load_15"),
            ] {
                // DSM gives the load average times 100.
                if let Some(l) = cpu.get(k).and_then(num) {
                    out.push((main(), "processor", v, Data::Number(l.round() / 100.0)));
                }
            }
        }
        if let Some(m) = u.get("memory") {
            let total = m.get("total_real").and_then(num);
            let avail = m.get("avail_real").and_then(num);
            if let (Some(t), Some(a)) = (total, avail) {
                out.push((
                    main(),
                    "memory",
                    "used",
                    Data::Number(((t - a).max(0.0)) * 1024.0),
                ));
                out.push((main(), "memory", "total", Data::Number(t * 1024.0)));
            }
            if let Some(p) = m.get("real_usage").and_then(num) {
                out.push((main(), "memory", "usage", Data::Number(p.clamp(0.0, 100.0))));
            }
        }
    }
    if let Some(st) = &r.storage {
        let list = |k: &str| st.get(k).and_then(Value::as_array).cloned().unwrap_or_default();
        let volumes = list("volumes");
        for v in &s.volumes {
            let Some(found) = volumes
                .iter()
                .find(|x| x.get("id").and_then(Value::as_str).map(str::trim) == Some(v.id.as_str()))
            else {
                continue;
            };
            let status = found.get("status").and_then(Value::as_str).unwrap_or_default();
            out.push((
                v.part.clone(),
                "storage_health",
                "state",
                Data::Text(volume_health(status).into()),
            ));
            let total = found.pointer("/size/total").and_then(num);
            let used = found.pointer("/size/used").and_then(num);
            if let (Some(t), Some(u)) = (total, used) {
                out.push((v.part.clone(), "storage", "free", Data::Number((t - u).max(0.0))));
                out.push((v.part.clone(), "storage", "used", Data::Number(u)));
                out.push((v.part.clone(), "storage", "total", Data::Number(t)));
                if t > 0.0 {
                    let p = (u / t * 1000.0).round() / 10.0;
                    out.push((
                        v.part.clone(),
                        "storage",
                        "usage",
                        Data::Number(p.clamp(0.0, 100.0)),
                    ));
                }
            }
        }
        let disks = list("disks");
        for d in &s.disks {
            let Some(found) = disks
                .iter()
                .find(|x| x.get("id").and_then(Value::as_str).map(str::trim) == Some(d.id.as_str()))
            else {
                continue;
            };
            out.push((
                d.part.clone(),
                "storage_health",
                "state",
                Data::Text(disk_health(found).into()),
            ));
            if d.temperature
                && let Some(t) = found.get("temp").and_then(num)
            {
                out.push((
                    d.part.clone(),
                    "temperature_measurement",
                    "temperature",
                    Data::Number(t),
                ));
            }
        }
    }
    out
}

/// A NAS's task.
pub struct Nas {
    pub id: String,
    pub session: Session,
    pub seen: Seen,
    pub notifier: Notifier,
    pub events: mpsc::Sender<FromServer>,
    pub device: Device,
    pub failures: u32,
    pub since: Option<i64>,
    pub problem: Option<String>,
    pub interval: Duration,
}

impl Nas {
    pub fn new(
        id: String,
        session: Session,
        seen: Seen,
        notifier: Notifier,
        events: mpsc::Sender<FromServer>,
        interval: Duration,
    ) -> Nas {
        let host = session.target.authority();
        let device = describe(&id, &host, &seen, Availability::Unknown);
        notifier.device(device.clone());
        Nas {
            id,
            session,
            seen,
            notifier,
            events,
            device,
            failures: 0,
            since: None,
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
                // A NAS whose account may not read the storage this time
                // keeps the volumes and disks it had.
                let seen = if r.storage.is_none() {
                    Seen {
                        volumes: self.seen.volumes.clone(),
                        disks: self.seen.disks.clone(),
                        ..seen
                    }
                } else {
                    seen
                };
                if seen != self.seen {
                    self.seen = seen;
                    let host = self.session.target.authority();
                    self.device = describe(&self.id, &host, &self.seen, self.device.availability);
                    self.notifier.device(self.device.clone());
                    let _ = self.events.try_send(FromServer::Seen {
                        id: self.id.clone(),
                        seen: Box::new(self.seen.clone()),
                    });
                }
                self.set_availability(Availability::Online);
                for (part, cap, value, data) in readings(&r, &self.seen, &mut self.since, now_ms()) {
                    self.notifier.value(&self.id, &part, cap, value, data);
                }
                Next::Interval
            }
            Err(e) => {
                self.failures += 1;
                let problem = match &e {
                    Failure::Refused(c) => Some(refused(*c).to_owned()),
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
                    tracing::warn!("{} at {}: {e}", self.id, self.session.target.authority());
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

impl Work for Nas {
    fn interval(&self) -> Duration {
        self.interval
    }

    async fn read(mut self) -> (Self, Next) {
        let r = read(&mut self.session).await;
        let next = self.done(r);
        (self, next)
    }

    async fn command(mut self, p: CommandParams) -> (Self, Next) {
        let (method, what) = match (p.part.as_str(), p.capability.as_str(), p.command.as_str()) {
            ("main", "restart", "restart") => ("reboot", "restart"),
            ("main", "shutdown", "shut_down") => ("shutdown", "shut down"),
            _ => {
                self.notifier
                    .operation(Operation::new(&p.op, OpState::Failed).error("A NAS takes no such command."));
                return (self, Next::Interval);
            }
        };
        let update = match self.session.call(SYSTEM, method, "").await {
            Ok(_) => Operation::new(&p.op, OpState::Confirmed).evidence(format!(
                "The NAS accepted it and will {what}; it does not answer until it is back."
            )),
            Err(Failure::Code(105)) => Operation::new(&p.op, OpState::Failed).error(format!(
                "This account may not {what} the NAS: it must be in the administrators group."
            )),
            Err(Failure::Io(e)) if e.kind() != io::ErrorKind::ConnectionRefused => {
                // It may have gone down before its answer arrived.
                Operation::new(&p.op, OpState::Unknown).evidence(format!("The NAS did not answer: {e}."))
            }
            Err(e) => Operation::new(&p.op, OpState::Failed).error(e.to_string()),
        };
        self.notifier.operation(update);
        (self, Next::Interval)
    }

    async fn stop(mut self) {
        self.session.sign_out().await;
    }
}

/// A NAS ready to be added.
#[derive(Debug, Clone)]
pub struct Probed {
    pub host: String,
    pub port: u16,
    pub pin: Option<String>,
    pub seen: Seen,
    pub storage_refused: bool,
}

/// Reaches a NAS, signs in and reads it once, for the set-up conversation.
pub async fn probe(host: String, port: u16, tls: bool, login: Login) -> Result<Probed, String> {
    let (target, slot) = if tls {
        let (trust, slot) = Trust::learn();
        (Target::secure(host.clone(), port, trust), Some(slot))
    } else {
        (Target::plain(host.clone(), port), None)
    };
    let shown = target.authority();
    let mut s = Session::new(target, login);
    let r = read(&mut s).await;
    s.sign_out().await;
    let r = r.map_err(|e| match e {
        Failure::Io(e) => format!(
            "Nothing answered the DSM Web API at {shown} ({e}). DSM answers at port {PORT_TLS} over HTTPS and at {PORT_PLAIN} over HTTP."
        ),
        Failure::Refused(c) => refused(c).to_owned(),
        Failure::Code(c) => format!("The NAS at {shown} answered with error {c}."),
        Failure::Bad(why) => format!("The NAS at {shown} did not answer as DSM does: {why}."),
    })?;
    let pin = slot.and_then(|s| s.lock().ok().and_then(|g| g.clone()));
    if tls && pin.is_none() {
        return Err(format!("The NAS at {shown} showed no certificate."));
    }
    Ok(Probed {
        host,
        port,
        pin,
        seen: seen(&r),
        storage_refused: r.storage_refused,
    })
}

/// The data of a `SYNO.Storage.CGI.Storage` answer with these volumes and
/// disks, for tests.
#[cfg(test)]
pub fn storage_json(volumes: Value, disks: Value) -> Value {
    serde_json::json!({"volumes": volumes, "disks": disks, "storagePools": []})
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use serde_json::json;

    fn info() -> Value {
        json!({
            "model": "DS1821+", "ram": 32768, "serial": "2150ABC123",
            "temperature": 58, "temperature_warn": false, "uptime": 123456,
            "version": "72806", "version_string": "DSM 7.2.2-72806 Update 3"
        })
    }

    /// Volumes and disks as Home Assistant's synology_dsm tests record them
    /// (tests/components/synology_dsm/common.py, Apache-2.0), with the
    /// status fields DSM adds.
    fn storage() -> Value {
        storage_json(
            json!([{
                "id": "volume_1", "device_type": "btrfs", "num_id": 1, "vol_path": "/volume1",
                "size": {"free_inode": "1000000", "total": "24000277250048", "total_device": "24000277250048",
                         "total_inode": "2000000", "used": "12000138625024"},
                "status": "normal", "fs_type": "btrfs"
            }]),
            json!([
                {"id": "sata1", "name": "Drive 1", "vendor": "Seagate", "model": "ST24000NT002-3N1101",
                 "device": "/dev/sata1", "temp": 32, "size_total": "24000277250048", "firm": "EN01",
                 "diskType": "SATA", "status": "normal", "smart_status": "normal"},
                {"id": "sata2", "name": "Drive 2", "vendor": "Seagate", "model": "ST24000NT002-3N1101",
                 "device": "/dev/sata2", "temp": 33, "status": "normal", "smart_status": "warning"}
            ]),
        )
    }

    #[test]
    fn apis_are_read_with_their_versions() {
        let data = json!({
            "SYNO.API.Auth": {"maxVersion": 7, "minVersion": 1, "path": "entry.cgi"},
            "SYNO.DSM.Info": {"maxVersion": 2, "minVersion": 1, "path": "entry.cgi"},
            "SYNO.Core.System": {"maxVersion": 3, "minVersion": 1, "path": "entry.cgi"},
            "SYNO.Storage.CGI.Storage": {"maxVersion": 1, "minVersion": 1, "path": "entry.cgi"},
            "SYNO.Core.System.Utilization": {"maxVersion": 1, "minVersion": 2, "path": "entry.cgi"}
        });
        let a = apis(&data);
        assert_eq!(
            a.auth,
            Some(Api {
                path: "entry.cgi".into(),
                version: 6
            })
        );
        assert_eq!(a.system.unwrap().version, 1);
        // A version range this module does not speak.
        assert_eq!(a.utilization, None);
        let odd = apis(&json!({"SYNO.API.Auth": {"maxVersion": 3, "path": "../x?y"}}));
        assert_eq!(odd.auth, None);
    }

    #[test]
    fn answers_and_errors_are_told_apart() {
        assert_eq!(
            answer(&json!({"success": true, "data": {"sid": "x"}})).unwrap()["sid"],
            "x"
        );
        assert!(matches!(
            answer(&json!({"success": false, "error": {"code": 119}})),
            Err(Failure::Code(119))
        ));
        assert!(matches!(answer(&json!({"x": 1})), Err(Failure::Bad(_))));
        assert!(expired(106) && expired(107) && expired(119) && !expired(105));
        assert!(refused(403).contains("second step"));
    }

    #[test]
    fn health_comes_from_status_words() {
        assert_eq!(volume_health("normal"), "healthy");
        assert_eq!(volume_health("degraded"), "degraded");
        assert_eq!(volume_health("repairing"), "repairing");
        assert_eq!(volume_health("crashed"), "failed");
        assert_eq!(volume_health("something_new"), "attention");
        assert_eq!(
            disk_health(&json!({"status": "normal", "smart_status": "normal"})),
            "healthy"
        );
        assert_eq!(
            disk_health(&json!({"status": "normal", "smart_status": "warning"})),
            "attention"
        );
        assert_eq!(
            disk_health(&json!({"status": "normal", "exceed_bad_sector_thr": true})),
            "attention"
        );
        assert_eq!(disk_health(&json!({"status": "crashed"})), "failed");
        assert_eq!(
            disk_health(&json!({"status": "normal", "overview_status": "critical"})),
            "failed"
        );
    }

    #[test]
    fn a_nas_is_described_and_read() {
        let r = Read {
            info: info(),
            utilization: Some(json!({
                "cpu": {"user_load": 7, "system_load": 3, "other_load": 1,
                        "1min_load": 52, "5min_load": 40, "15min_load": 38},
                "memory": {"total_real": 4000000, "avail_real": 3000000, "real_usage": 25, "memory_size": 4194304}
            })),
            storage: Some(storage()),
            storage_refused: false,
        };
        let s = seen(&r);
        assert_eq!(s.model, "DS1821+");
        assert_eq!(s.serial, "2150ABC123");
        assert_eq!(s.version, "DSM 7.2.2-72806 Update 3");
        assert_eq!(s.volumes[0].part, "volume_1");
        assert_eq!(s.volumes[0].label, "Volume 1");
        assert_eq!(s.disks[1].part, "disk_sata2");
        assert_eq!(s.disks[1].label, "Drive 2 (Seagate ST24000NT002-3N1101)");
        let d = describe("nas_2150abc123", "192.168.1.20:5001", &s, Availability::Online);
        assert_eq!(d.kind.as_deref(), Some("nas"));
        assert_eq!(d.suggested_name.as_deref(), Some("Synology DS1821+"));
        let parts: Vec<&str> = d.parts.iter().map(|p| p.part.as_str()).collect();
        assert_eq!(parts, ["main", "volume_1", "disk_sata1", "disk_sata2"]);
        let mut since = None;
        let now = 1_800_000_000_000;
        let v = readings(&r, &s, &mut since, now);
        let get = |part: &str, value: &str| {
            v.iter()
                .find(|(p, _, val, _)| p == part && *val == value)
                .map(|(_, _, _, d)| d.clone())
        };
        assert_eq!(get("main", "usage"), Some(Data::Number(11.0)));
        assert_eq!(get("main", "load_1"), Some(Data::Number(0.52)));
        assert_eq!(get("main", "used"), Some(Data::Number(1_024_000_000.0)));
        assert_eq!(get("main", "temperature"), Some(Data::Number(58.0)));
        assert_eq!(
            get("main", "since"),
            Some(Data::Text(format_rfc3339(now - 123_456_000)))
        );
        assert_eq!(get("volume_1", "free"), Some(Data::Number(12000138625024.0)));
        assert_eq!(get("volume_1", "usage"), Some(Data::Number(50.0)));
        assert_eq!(get("disk_sata2", "state"), Some(Data::Text("attention".into())));
        assert_eq!(get("disk_sata1", "temperature"), Some(Data::Number(32.0)));
        // A start time a few seconds off is the same start.
        let first = since;
        let _ = readings(&r, &s, &mut since, now + 3_000 + 1);
        assert_eq!(since, first);
    }
}
