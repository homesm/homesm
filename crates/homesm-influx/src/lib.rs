//! homesm-influx: the InfluxDB export module (id `influxdb`), readings and
//! statistics copied to a database of one's own (docs/modules/influxdb.md).
//! A person sets up an export: the database's address and version (1, 2
//! or 3), where the data goes and its secret, a HomeSM token the export
//! reads the home with, and which devices and capabilities it sends. Each
//! export is a device whose state says whether it writes, catches up,
//! waits or was refused.
//!
//! The export is a consumer of the core's API, as architecture.md's
//! "An external database" says: it reads what its token may see, and the
//! home does not depend on it. The built-in history stays as it is.

mod export;
pub mod line;
mod store;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use homesm_base::Data;
use homesm_modkit::https::{Client, parse_url};
use homesm_modkit::{Args, Notifier, Request};
use homesm_protocol::{
    Availability, Device, Health, HealthState, Identifier, ModuleInfo, Part, PartCapability, RpcError,
    SetupFlow, SetupStartParams, SetupStep, SetupStepParams, Step, code, connects, purpose,
};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use line::Target;
use store::{Export, Secret, Store};

/// The capability of an export's device.
pub const CAPABILITY: &str = "data_export";
/// Exports at most.
pub const MAX_EXPORTS: usize = 8;
/// Devices and capabilities an export may name.
pub const MAX_CHOSEN: usize = 200;
/// Open set-up conversations.
const MAX_FLOWS: usize = 8;

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("influxdb", "InfluxDB export", env!("CARGO_PKG_VERSION"))
        .offers(&["setup", "remove"])
        .setup(vec![
            SetupFlow::new("influxdb", "Send readings to InfluxDB").purpose(purpose::ADD),
        ])
        .connects(&[connects::LAN, connects::SERVICE])
        .brands(&["InfluxDB"])
}

/// The core's API from the address it listens on: `0.0.0.0:8080` is
/// reached at `127.0.0.1:8080`, `[::]:8080` at `[::1]:8080`.
pub fn core_address(listen: &str) -> String {
    let listen = listen.trim();
    let local = if let Some(port) = listen.strip_prefix("0.0.0.0:") {
        format!("127.0.0.1:{port}")
    } else if let Some(port) = listen.strip_prefix("[::]:") {
        format!("[::1]:{port}")
    } else {
        listen.to_owned()
    };
    format!("http://{local}")
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("influxdb");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let arg = |name: &str| {
        args.rest
            .iter()
            .position(|a| a == name)
            .and_then(|i| args.rest.get(i + 1))
            .cloned()
    };
    let core = arg("--core-http").map(|l| core_address(&l));
    // Shorter waits, for the tests.
    let ms = |name: &str, d: Duration| {
        arg(name)
            .and_then(|v| v.parse().ok())
            .map_or(d, Duration::from_millis)
    };
    let waits = (
        ms("--batch-wait-ms", export::WAIT),
        ms("--retry-ms", export::RETRY.0),
    );
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let mut m = Module::new(dir, core, waits, notifier);
        m.start();
        m.run(requests).await;
    });
    let result = runner.run(&args).await;
    task.abort();
    let _ = task.await;
    result
}

struct Module {
    dir: PathBuf,
    notifier: Notifier,
    store: Store,
    broken: Option<String>,
    shared: Option<Arc<export::Shared>>,
    tasks: HashMap<String, JoinHandle<()>>,
    flows: HashMap<String, ()>,
    names: HashMap<String, String>,
    problems_rx: mpsc::Receiver<(String, Option<String>)>,
    failing: BTreeMap<String, String>,
}

impl Module {
    fn new(
        dir: PathBuf,
        core: Option<String>,
        (wait, retry): (Duration, Duration),
        notifier: Notifier,
    ) -> Module {
        let (store, broken) = match store::load(&dir) {
            Ok(s) => (s, None),
            Err(e) => (Store::default(), Some(e)),
        };
        let (problems, problems_rx) = mpsc::channel(64);
        let shared = core.map(|core| {
            Arc::new(export::Shared {
                core,
                client: Arc::new(Client::new(Vec::new())),
                notifier: notifier.clone(),
                dir: dir.clone(),
                kept: Arc::new(Mutex::new(store::load_state(&dir))),
                unsaved: Mutex::default(),
                named: Arc::new(Mutex::new(store::load_names(&dir))),
                problems,
                wait,
                retry,
            })
        });
        Module {
            dir,
            notifier,
            store,
            broken,
            shared,
            tasks: HashMap::new(),
            flows: HashMap::new(),
            names: HashMap::new(),
            problems_rx,
            failing: BTreeMap::new(),
        }
    }

    fn start(&mut self) {
        for e in self.store.exports.clone() {
            self.spawn(&e);
            self.notifier.device(self.device(&e));
        }
        tracing::info!("{} exports", self.store.exports.len());
        self.report_health();
    }

    fn spawn(&mut self, e: &Export) {
        if let Some(t) = self.tasks.remove(&e.id) {
            t.abort();
        }
        if let Some(sh) = &self.shared {
            let ex = export::Exporter::new(sh.clone(), e.clone());
            self.tasks.insert(e.id.clone(), tokio::spawn(ex.run()));
        }
    }

    fn report_health(&self) {
        let mut problems = Vec::new();
        if let Some(why) = &self.broken {
            problems.push(format!("{why}; fix or remove the file, then restart the module"));
        }
        if self.shared.is_none() {
            problems.push("the core did not say where its API is (--core-http)".to_owned());
        }
        for (id, why) in &self.failing {
            problems.push(format!("{id}: {why}"));
        }
        self.notifier.health(if problems.is_empty() {
            Health::ok()
        } else {
            Health::new(HealthState::Degraded).detail(problems.join("; "))
        });
    }

    /// How far the exports have written, on disk now.
    fn save_kept(&self) {
        if let Some(sh) = &self.shared {
            sh.save_kept();
        }
    }

    fn save(&self) {
        if self.broken.is_some() {
            return;
        }
        if let Err(e) = store::save(&self.dir, &self.store) {
            tracing::warn!("writing {} failed: {e}", store::FILE);
        }
    }

    fn device(&self, e: &Export) -> Device {
        let (version, place) = match &e.target {
            Target::V1 { database, .. } => (1, format!("the database {database}")),
            Target::V2 { org, bucket } => (2, format!("the bucket {bucket} of {org}")),
            Target::V3 { database } => (3, format!("the database {database}")),
        };
        let host = parse_url(&e.url)
            .map(|u| u.host)
            .unwrap_or_else(|_| e.url.clone());
        let what = match (e.devices.len(), e.capabilities.len()) {
            (0, 0) => "every value its token may read".to_owned(),
            (0, c) => format!("the values of {c} capabilities"),
            (d, 0) => format!("the values of {d} devices"),
            (d, c) => format!("{c} capabilities of {d} devices"),
        };
        Device::new(
            e.id.clone(),
            vec![Identifier::new("vendor", format!("influxdb:{}", e.id))],
            Availability::Online,
            vec![Part::new("main", vec![PartCapability::new(CAPABILITY)])],
        )
        .maker("InfluxDB")
        .model(format!("Export to InfluxDB {version}"))
        .kind("data_export")
        .service(true)
        .suggested_name(self.names.get(&e.id).cloned())
        .description(format!(
            "Sends {what} to {place} at {host}{}",
            if e.statistics {
                ", and each hour's statistics"
            } else {
                ""
            }
        ))
    }

    async fn run(&mut self, mut requests: mpsc::Receiver<Request>) {
        loop {
            tokio::select! {
                r = requests.recv() => match r {
                    Some(r) => {
                        if self.handle(r) {
                            break;
                        }
                    }
                    None => break,
                },
                Some((id, why)) = self.problems_rx.recv() => {
                    let changed = match why {
                        Some(w) => self.failing.insert(id, w.clone()).as_ref() != Some(&w),
                        None => self.failing.remove(&id).is_some(),
                    };
                    if changed {
                        self.report_health();
                    }
                }
            }
        }
        for (_, t) in self.tasks.drain() {
            t.abort();
        }
        self.save_kept();
        tracing::info!("stopped");
    }

    fn handle(&mut self, req: Request) -> bool {
        match req {
            Request::Command { reply, .. } => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "an export takes no commands",
                )));
            }
            Request::OperationStart { reply, .. } => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "the InfluxDB export has no long operations",
                )));
            }
            Request::OperationCancel { reply, .. } => {
                let _ = reply.send(Ok(()));
            }
            Request::SetupStart { params, reply } => {
                let _ = reply.send(self.setup_start(params));
            }
            Request::SetupStep { params, reply } => {
                let _ = reply.send(Ok(self.setup_step(params)));
            }
            Request::RemoveDevice { device, reply } => {
                let _ = reply.send(self.remove(&device));
            }
            Request::Backup { folder, reply } => {
                self.save_kept();
                let r = homesm_modkit::copy_for_backup(&self.dir, &folder)
                    .map_err(|e| RpcError::new(code::INTERNAL, format!("backup failed: {e}")));
                let _ = reply.send(r);
            }
            Request::Shutdown { reason } => {
                tracing::info!("shutting down ({reason:?})");
                return true;
            }
            other => other.refuse(),
        }
        false
    }

    fn remove(&mut self, id: &str) -> Result<(), RpcError> {
        let before = self.store.exports.len();
        self.store.exports.retain(|e| e.id != id);
        if self.store.exports.len() == before {
            return Err(RpcError::new(code::UNKNOWN_DEVICE, format!("no device {id}")));
        }
        if let Some(t) = self.tasks.remove(id) {
            t.abort();
        }
        if let Some(sh) = &self.shared {
            let mut g = sh.kept.lock().unwrap_or_else(|e| e.into_inner());
            g.remove(id);
            let _ = store::save_state(&self.dir, &g);
            let mut g = sh.named.lock().unwrap_or_else(|e| e.into_inner());
            if g.remove(id).is_some() {
                let _ = store::save_names(&self.dir, &g);
            }
        }
        self.failing.remove(id);
        self.save();
        self.notifier.removed(id);
        self.report_health();
        tracing::info!("removed {id}");
        Ok(())
    }

    fn setup_start(&mut self, p: SetupStartParams) -> Result<SetupStep, RpcError> {
        if p.flow != "influxdb" {
            return Err(RpcError::new(
                code::INVALID_PARAMS,
                format!("no set-up flow {}: influxdb", p.flow),
            ));
        }
        let id = format!("f_{}", homesm_base::ids::random(10));
        if let Some(why) = &self.broken {
            return Ok(SetupStep::new(
                id,
                Step::error("The exports cannot be read", Some(why.clone())),
            ));
        }
        if self.store.exports.len() >= MAX_EXPORTS {
            return Ok(SetupStep::new(
                id,
                Step::error(
                    "No more exports",
                    Some(format!("At most {MAX_EXPORTS}. Remove one first.")),
                ),
            ));
        }
        if self.flows.len() >= MAX_FLOWS {
            self.flows.clear();
        }
        self.flows.insert(id.clone(), ());
        Ok(SetupStep::new(id, form(&Map::new(), None)))
    }

    fn setup_step(&mut self, p: SetupStepParams) -> SetupStep {
        if !self.flows.contains_key(&p.flow_id) {
            return SetupStep::new(
                p.flow_id,
                Step::error("This conversation has ended", Some("Start it again.".into())),
            );
        }
        match read(&p.input) {
            Err(why) => SetupStep::new(p.flow_id, form(&p.input, Some(why))),
            Ok((name, mut e)) => {
                self.flows.remove(&p.flow_id);
                e.id = format!("ex_{}", homesm_base::ids::random(6));
                self.names.insert(e.id.clone(), name.clone());
                self.store.exports.push(e.clone());
                self.save();
                self.spawn(&e);
                self.notifier.device(self.device(&e));
                self.notifier
                    .value(&e.id, "main", CAPABILITY, "written", Data::Number(0.0));
                SetupStep::new(
                    p.flow_id,
                    Step::done(
                        format!("Added {name}"),
                        Some("It sends what happens from now on, in batches every 10 seconds. Its state shows whether the database takes them; a refusal shows in the module's health with the database's own words.".into()),
                    ),
                )
            }
        }
    }
}

fn text(input: &Map<String, Value>, k: &str) -> String {
    input
        .get(k)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned()
}

/// A list of ids separated by commas or spaces.
fn ids(input: &Map<String, Value>, k: &str) -> Vec<String> {
    let mut v: Vec<String> = text(input, k)
        .split([',', ' ', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    v.sort();
    v.dedup();
    v
}

fn word_ok(s: &str, max: usize) -> bool {
    !s.is_empty()
        && s.len() <= max
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// A database's, a bucket's or an organisation's name: 1 to 100
/// characters, no line breaks.
fn name_ok(s: &str) -> bool {
    !s.is_empty() && s.chars().count() <= 100 && !s.chars().any(char::is_control)
}

fn secret_ok(s: &str) -> bool {
    s.len() <= 500 && !s.chars().any(|c| c.is_control() || c == ' ')
}

/// What the form gave: the name, and the export to keep (its id is made
/// after).
fn read(input: &Map<String, Value>) -> Result<(String, Export), String> {
    let name = text(input, "name");
    if name.is_empty() || name.chars().count() > 60 {
        return Err("Give it a name of 1 to 60 characters.".into());
    }
    let url = text(input, "url").trim_end_matches('/').to_owned();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err("The address begins with http:// or https://, such as http://192.168.1.20:8086.".into());
    }
    // A path is kept: an InfluxDB behind a proxy at https://host/influx.
    parse_url(&url).map_err(|e| format!("The address cannot be read: {e}."))?;
    let secret = text(input, "secret");
    if !secret_ok(&secret) {
        return Err("Paste the password or token as InfluxDB shows it, with no spaces.".into());
    }
    let target = match text(input, "version").as_str() {
        "v1" | "1" => {
            let database = text(input, "database");
            if !name_ok(&database) {
                return Err("Give the database's name.".into());
            }
            let user = text(input, "user");
            if user.chars().count() > 100 || user.contains(':') {
                return Err("A user name of at most 100 characters, without a colon.".into());
            }
            Target::V1 { database, user }
        }
        "v2" | "2" | "" => {
            let (org, bucket) = (text(input, "org"), text(input, "bucket"));
            if !name_ok(&org) || !name_ok(&bucket) {
                return Err("InfluxDB 2 needs the organisation and the bucket.".into());
            }
            if secret.is_empty() {
                return Err("InfluxDB 2 needs a token that may write to the bucket.".into());
            }
            Target::V2 { org, bucket }
        }
        "v3" | "3" => {
            let database = text(input, "database");
            if !name_ok(&database) {
                return Err("Give the database's name.".into());
            }
            if secret.is_empty() {
                return Err("InfluxDB 3 needs a token that may write to the database.".into());
            }
            Target::V3 { database }
        }
        _ => return Err("Choose the version: v1, v2 or v3.".into()),
    };
    let token = text(input, "homesm_token");
    if token.is_empty() || !secret_ok(&token) {
        return Err("Paste a HomeSM token (Settings, Tokens for tools) that may see what is sent.".into());
    }
    let devices = ids(input, "devices");
    if devices.len() > MAX_CHOSEN
        || devices
            .iter()
            .any(|d| !d.starts_with("d_") || !word_ok(&d[2..], 62))
    {
        return Err("Devices by their ids (d_…), separated by commas.".into());
    }
    let capabilities = ids(input, "capabilities");
    if capabilities.len() > MAX_CHOSEN || capabilities.iter().any(|c| !word_ok(c, 60)) {
        return Err(
            "Capabilities by their ids, such as temperature_measurement, separated by commas.".into(),
        );
    }
    let statistics = input.get("statistics").and_then(Value::as_bool).unwrap_or(true);
    Ok((
        name,
        Export {
            id: String::new(),
            url,
            target,
            secret: Secret(secret),
            token: Secret(token),
            capabilities,
            devices,
            statistics,
        },
    ))
}

fn form(values: &Map<String, Value>, error: Option<String>) -> Step {
    let given = |k: &str, d: Value| values.get(k).cloned().unwrap_or(d);
    let text = |title: &str, description: &str, k: &str| json!({"type": "string", "title": title, "maxLength": 500, "description": description, "default": given(k, json!(""))});
    Step::form(
        "Send readings to InfluxDB",
        Some(error.unwrap_or_else(|| {
            "Readings as they happen, and each hour's statistics, go to an InfluxDB of your own (version 1, 2 or 3), for detail kept for years and tools such as Grafana. HomeSM's own history stays as it is.".into()
        })),
        json!({
            "type": "object",
            "required": ["name", "url", "version", "homesm_token"],
            "order": ["name", "url", "version", "database", "org", "bucket", "user", "secret", "homesm_token", "devices", "capabilities", "statistics"],
            "properties": {
                "name": {"type": "string", "title": "Name", "minLength": 1, "maxLength": 60, "default": given("name", json!("InfluxDB"))},
                "url": {"type": "string", "title": "Address", "maxLength": 500, "default": given("url", json!("http://")),
                        "description": "Where InfluxDB answers, such as http://192.168.1.20:8086 (versions 1 and 2) or http://192.168.1.20:8181 (version 3)."},
                "version": {"type": "string", "title": "Version", "enum": ["v1", "v2", "v3"], "default": given("version", json!("v2")),
                            "description": "v1: InfluxDB 1.x; v2: InfluxDB 2.x and Cloud 2; v3: InfluxDB 3 Core, Enterprise and Cloud."},
                "database": text("Database", "Versions 1 and 3: the database it writes to.", "database"),
                "org": text("Organisation", "Version 2: the organisation, by its name or its id.", "org"),
                "bucket": text("Bucket", "Version 2: the bucket it writes to.", "bucket"),
                "user": text("User", "Version 1 with authentication: the user. Leave it empty when the database asks for none.", "user"),
                "secret": {"type": "string", "title": "Password or token", "format": "password", "maxLength": 500,
                           "description": "Version 1: the user's password. Versions 2 and 3: a token that may write. Kept only in this module's data folder and sent only to this database."},
                "homesm_token": {"type": "string", "title": "HomeSM token", "format": "password", "maxLength": 500,
                                 "description": "A token made under Settings, Tokens for tools, with the right to see what is sent; with 'reads everything' it sends the whole home, else each device it may see (at most 200)."},
                "devices": text("Only these devices", "Their ids (d_…), separated by commas; every device when empty.", "devices"),
                "capabilities": text("Only these capabilities", "Such as temperature_measurement, power_measurement, separated by commas; every one when empty.", "capabilities"),
                "statistics": {"type": "boolean", "title": "Each hour's statistics", "default": given("statistics", json!(true)),
                               "description": "Also the mean, lowest and highest of each measurement and the sum of each total per hour, into homesm_hourly."}
            }
        }),
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn input(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn the_core_is_reached_on_this_machine() {
        assert_eq!(core_address("0.0.0.0:8080"), "http://127.0.0.1:8080");
        assert_eq!(core_address("[::]:8080"), "http://[::1]:8080");
        assert_eq!(core_address("192.168.1.5:80"), "http://192.168.1.5:80");
    }

    #[test]
    fn the_form_is_read_per_version() {
        let (name, e) = read(&input(json!({
            "name": "Influx", "url": "http://influx:8086/", "version": "v2", "org": "home", "bucket": "homesm",
            "secret": "TOKEN", "homesm_token": "t_abc", "capabilities": "temperature_measurement, power_measurement",
            "statistics": false
        })))
        .unwrap();
        assert_eq!(name, "Influx");
        assert_eq!(e.url, "http://influx:8086");
        assert_eq!(
            e.capabilities,
            vec!["power_measurement", "temperature_measurement"]
        );
        assert!(!e.statistics);
        let bad = |v: Value| read(&input(v)).unwrap_err();
        assert!(bad(json!({"name": "I", "url": "influx:8086", "version": "v2", "org": "o", "bucket": "b", "secret": "T", "homesm_token": "t"})).contains("http"));
        assert!(bad(json!({"name": "I", "url": "http://i:8086", "version": "v2", "org": "o", "bucket": "b", "homesm_token": "t"})).contains("token"));
        assert!(
            bad(json!({"name": "I", "url": "http://i:8086", "version": "v1", "homesm_token": "t"}))
                .contains("database")
        );
        assert!(bad(json!({"name": "I", "url": "http://i:8086", "version": "v1", "database": "d", "homesm_token": "t", "devices": "lamp"})).contains("d_"));
        let (_, e) = read(&input(json!({"name": "I", "url": "http://i:8086", "version": "v1", "database": "home", "homesm_token": "t"}))).unwrap();
        assert_eq!(
            e.target,
            Target::V1 {
                database: "home".into(),
                user: String::new()
            }
        );
    }
}
