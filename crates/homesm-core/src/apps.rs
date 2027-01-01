//! Apps: programs from someone else, installed from the Marketplace
//! (docs/contracts/apps.md).
//!
//! - An app is a module like any other that has a program of its own: a
//!   process apart from the core, under the core's user, which the module
//!   host starts, speaks the module protocol to and starts again when it
//!   fails (host.rs). Nothing holds it to less than that user may do: the
//!   install question says so. What it says of itself is bounded as a
//!   developer module's is.
//! - An app's files lie in its module's data folder, `modules/<id>/app/`,
//!   with the program for this machine alone, so a backup holds them.
//! - An app the catalogue withdrew or blocks is stopped and not started
//!   ([`hold`]); its devices and settings stay.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use homesm_lists::{Manifest, ManifestFile, Runs, Version};
use serde_json::{Value as Json, json};

use crate::api::ApiError;
use crate::core::{Core, lock};
use crate::events::Topic;
use crate::host::{Host, ModRt};
use crate::marketplace::package::{File, MANIFEST, Package, hex, sha256};

/// Apps of one installation.
pub const MAX: usize = 32;
/// The largest file of an app: `homesm-app.tar`, with its program for every
/// machine it is made for.
pub const FILE_BYTES: u64 = 16 * 1024 * 1024;
/// The machine this program runs on, as a manifest names it for a program
/// file; none where no app is made for it.
pub const TARGET: Option<&str> = if !cfg!(target_os = "linux") {
    None
} else if cfg!(target_arch = "riscv64") {
    Some("riscv64-linux-musl")
} else if cfg!(target_arch = "x86_64") {
    Some("x86_64-linux-musl")
} else if cfg!(target_arch = "aarch64") {
    Some("aarch64-linux-musl")
} else {
    None
};
/// The folder of an app's files inside its module's data folder, and what
/// stands beside it while a version is put in place of another.
const DIR: &str = "app";
const NEW: &str = "app.new";
const OLD: &str = "app.old";
/// How long an app that is stopping has to end, and a new version to run.
const STOP_WAIT_MS: u64 = 10_000;

/// Which app a module is, as its page says it (`Module.app`).
#[derive(Debug, Clone, Default)]
pub struct AppInfo {
    /// The item's id.
    pub item: String,
    /// The label it was installed under, with the author's name of a
    /// community item, or the source of any other.
    pub label: String,
    pub author: Option<String>,
    pub from: Option<String>,
    /// The home stopped it: the catalogue withdrew the version or blocks
    /// the item. The reason, when the catalogue gives one.
    pub stopped: Option<Option<String>>,
    /// A version is being put in the place of another: it is not started
    /// until that is done.
    pub changing: bool,
}

impl AppInfo {
    /// `Module.app`, as the API answers it.
    pub fn json(&self) -> Json {
        let mut v = json!({ "item": self.item, "label": self.label });
        if let Some(author) = &self.author {
            v["author"] = json!(author);
        }
        if let Some(from) = &self.from {
            v["from"] = json!(from);
        }
        if let Some(reason) = &self.stopped {
            v["stopped"] = match reason {
                Some(reason) => json!({ "reason": reason }),
                None => json!({}),
            };
        }
        v
    }
}

/// An app as it is put among the modules.
#[derive(Debug, Clone)]
pub struct AppConf {
    pub module: String,
    pub name: String,
    pub version: String,
    pub enabled: bool,
    pub memory_mib: u64,
    /// Its program for this machine, when it has one.
    pub program: Option<PathBuf>,
    pub info: AppInfo,
}

/// The id of the module an item's app runs as: `app_` and the first ten
/// hexadecimal digits of the SHA-256 of the item's id.
pub fn module_id(item: &str) -> String {
    let digest = hex(&sha256(item.as_bytes()));
    format!("app_{}", digest.get(..10).unwrap_or_default())
}

/// Why an app is not run here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotRun {
    /// It is no app: a module without a program of its own.
    Kind,
    /// It speaks another version of the module protocol.
    Protocol,
    /// It has no program for this machine.
    Machine,
}

impl NotRun {
    /// The word of `MarketItem.not_installable`.
    pub fn word(&self) -> &'static str {
        match self {
            NotRun::Kind => "kind",
            NotRun::Protocol => "version",
            NotRun::Machine => "machine",
        }
    }
}

impl std::fmt::Display for NotRun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            NotRun::Kind => "it is no app: it has no program of its own",
            NotRun::Protocol => "it speaks another version of the module protocol than this HomeSM",
            NotRun::Machine => "it has no program for this kind of machine",
        })
    }
}

/// The program file of a manifest's app for this machine.
///
/// # Errors
/// Why this machine or this version does not run it.
pub fn program_of(manifest: &Manifest) -> Result<&ManifestFile, NotRun> {
    let Some(module) = &manifest.module else {
        return Err(NotRun::Kind);
    };
    let Runs::Program { program } = &module.runs else {
        return Err(NotRun::Kind);
    };
    if !module.protocol.contains(&homesm_protocol::PROTOCOL) {
        return Err(NotRun::Protocol);
    }
    let is_it = |f: &&ManifestFile| {
        let ending = f
            .path
            .strip_prefix(program.as_str())
            .and_then(|e| e.strip_prefix('.'));
        f.target.is_some() && f.target.as_deref() == TARGET && ending.is_some_and(|e| !e.contains('/'))
    };
    manifest.files.iter().find(is_it).ok_or(NotRun::Machine)
}

/// Where the program of an app lies that is kept as the module `id`.
pub fn program_at(core: &Core, id: &str, manifest: &Manifest) -> Option<PathBuf> {
    let file = program_of(manifest).ok()?;
    Some(data_of(core, id).join(DIR).join(&file.path))
}

fn data_of(core: &Core, id: &str) -> PathBuf {
    core.cfg.data_dir.join("modules").join(id)
}

// ------------------------------------------------------------------ installing

/// Puts the apps that are installed among the modules, before any module
/// starts, and mends what a stop in the middle of an update left.
pub fn load(core: &Arc<Core>, apps: Vec<AppConf>) {
    for conf in apps {
        let data = data_of(core, &conf.module);
        mend(&data, &conf.version);
        let program = std::fs::read(data.join(DIR).join(MANIFEST))
            .ok()
            .and_then(|text| serde_json::from_slice::<Manifest>(&text).ok())
            .and_then(|manifest| program_at(core, &conf.module, &manifest))
            .filter(|program| program.is_file());
        // A restored backup may have lost that it is a program.
        if let Some(program) = &program
            && let Err(e) = runnable(program)
        {
            tracing::warn!("{} could not be made a program: {e}", program.display());
        }
        lock(&core.host.mods).insert(conf.module.clone(), ModRt::app(AppConf { program, ..conf }));
    }
}

/// An update that was cut off before the record named the new version: the
/// version of the record, `version`, is put back. What else it left goes.
fn mend(data: &Path, version: &str) {
    let is = |dir: &str| {
        #[derive(serde::Deserialize)]
        struct Named {
            version: String,
        }
        let text = std::fs::read(data.join(dir).join(MANIFEST)).ok()?;
        let named: Named = serde_json::from_slice(&text).ok()?;
        Some(named.version.parse::<Version>().ok()? == version.parse::<Version>().ok()?)
    };
    let put_back = is(OLD) == Some(true) && is(DIR) != Some(true);
    if put_back || (!data.join(DIR).is_dir() && data.join(OLD).is_dir()) {
        let _ = std::fs::remove_dir_all(data.join(DIR));
        let _ = std::fs::rename(data.join(OLD), data.join(DIR));
    }
    for left in [NEW, OLD] {
        let _ = std::fs::remove_dir_all(data.join(left));
    }
}

/// Lets the core's user, and nobody else, run a file.
#[cfg_attr(not(unix), allow(clippy::unnecessary_wraps, unused_variables))]
fn runnable(program: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(program, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Writes an app's files: of its programs, the one for this machine alone.
fn write_app(dir: &Path, manifest: &[u8], files: &[File], program: &str) -> std::io::Result<()> {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir)?;
    for file in files {
        // Its path was checked when the item's file was opened: it stays
        // inside the folder.
        let path = dir.join(&file.path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, &file.data)?;
        if file.path == program {
            runnable(&path)?;
        }
    }
    // Last: the manifest that was checked is the one that holds, whatever a
    // file system takes for the same name.
    std::fs::write(dir.join(MANIFEST), manifest)
}

fn refused(why: impl std::fmt::Display) -> ApiError {
    ApiError::new(
        axum::http::StatusCode::UNPROCESSABLE_ENTITY,
        "item_refused",
        why.to_string(),
    )
}

/// An app's version that was put in place, while the one before still lies
/// beside it: until the record names the new one ([`Placed::keep`]), a stop
/// of the machine leaves the one before ([`mend`]).
#[must_use]
pub struct Placed {
    id: String,
    before: Option<AppConf>,
}

impl Placed {
    /// The record was written, or could not be.
    pub async fn settle(self, core: &Arc<Core>, recorded: bool) {
        if recorded {
            self.keep(core);
        } else {
            self.undo(core).await;
        }
    }

    /// The record names the version: the one before goes.
    fn keep(self, core: &Arc<Core>) {
        let _ = std::fs::remove_dir_all(data_of(core, &self.id).join(OLD));
        tell(core, &self.id);
    }

    /// The version did not start, or could not be recorded: the one before
    /// is as it was, or nothing is installed.
    async fn undo(self, core: &Arc<Core>) {
        let Placed { id, before } = self;
        let Some(before) = before else {
            stopped(core, &id).await;
            return forget(core, &id).await;
        };
        changing(core, &id);
        stopped(core, &id).await;
        let data = data_of(core, &id);
        if data.join(OLD).is_dir() {
            let _ = std::fs::remove_dir_all(data.join(DIR));
            let _ = std::fs::rename(data.join(OLD), data.join(DIR));
        }
        if put(core, before) {
            Host::start(core, &id);
        }
        tell(core, &id);
    }
}

/// Keeps an app from being started while its files change, until it is
/// [`put`] among the modules again.
fn changing(core: &Core, id: &str) {
    if let Some(app) = lock(&core.host.mods).get_mut(id).and_then(|m| m.app.as_mut()) {
        app.changing = true;
    }
}

/// Puts an app among the modules, in the place of its version before, and
/// answers whether it is on: as the person left it last, also when they
/// turned it on or off while its files changed.
fn put(core: &Core, conf: AppConf) -> bool {
    let mut mods = lock(&core.host.mods);
    let enabled = mods.get(&conf.module).is_some_and(|m| m.enabled);
    mods.insert(conf.module.clone(), ModRt::app(AppConf { enabled, ..conf }));
    enabled
}

/// Installs an app, or puts a version in place of the installed one, and
/// sees that it runs. When it does not start, the version before is as it was,
/// or nothing is installed. An app that was turned off stays off. The caller
/// writes the record and says so ([`Placed`]).
pub async fn install(
    core: &Arc<Core>,
    conf: AppConf,
    opened: &Package,
    by: &str,
) -> Result<Placed, ApiError> {
    let id = conf.module.clone();
    let program = program_of(&opened.manifest).map_err(refused)?.path.clone();
    let conf = AppConf {
        program: program_at(core, &id, &opened.manifest),
        ..conf
    };
    if core.is_safe_mode() {
        return Err(ApiError::new(
            axum::http::StatusCode::CONFLICT,
            "safe_mode",
            "leave the safe mode first",
        ));
    }
    let before = lock(&core.host.mods).get(&id).map(ModRt::app_conf);
    let data = data_of(core, &id);
    let new = data.join(NEW);
    // What another machine's program would take is not kept.
    let files: Vec<File> = opened
        .files
        .iter()
        .filter(|f| {
            let listed = opened.manifest.files.iter().find(|l| l.path == f.path);
            f.path == program || listed.is_some_and(|l| l.target.is_none())
        })
        .cloned()
        .collect();
    let write = {
        let (new, manifest) = (new.clone(), opened.manifest_text.clone());
        tokio::task::spawn_blocking(move || write_app(&new, &manifest, &files, &program)).await
    };
    let kept = |e: String| ApiError::internal(format!("the app could not be kept in the data folder: {e}"));
    if let Err(e) = write.map_err(|e| kept(e.to_string()))? {
        let _ = std::fs::remove_dir_all(if before.is_none() { &data } else { &new });
        return Err(kept(e.to_string()));
    }
    // The version before stops, and this one takes its place.
    if before.is_some() {
        changing(core, &id);
        stopped(core, &id).await;
    }
    let swap = || -> std::io::Result<()> {
        let _ = std::fs::remove_dir_all(data.join(OLD));
        if data.join(DIR).exists() {
            std::fs::rename(data.join(DIR), data.join(OLD))?;
        }
        std::fs::rename(&new, data.join(DIR))
    };
    let mut done = swap().map_err(|e| kept(e.to_string()));
    if done.is_ok() {
        let on = put(core, conf);
        done = if before.is_none() {
            // A new one is turned on, with the change on record.
            match crate::api::turn_module(core, &id, true, by).await {
                Ok(()) => runs_now(core, &id).await,
                Err(e) => Err(e),
            }
        } else if on {
            run(core, &id).await
        } else {
            // Turned off by a person: it stays off.
            Ok(())
        };
    }
    let placed = Placed { id, before };
    if let Err(e) = done {
        let _ = std::fs::remove_dir_all(&new);
        placed.undo(core).await;
        return Err(e);
    }
    Ok(placed)
}

/// Starts an app and waits until it runs.
async fn run(core: &Arc<Core>, id: &str) -> Result<(), ApiError> {
    Host::start(core, id);
    runs_now(core, id).await
}

async fn runs_now(core: &Arc<Core>, id: &str) -> Result<(), ApiError> {
    if Host::wait_started(core, id, crate::host::START_WAIT_MS).await {
        return Ok(());
    }
    let why = lock(&core.host.mods)
        .get(id)
        .and_then(|m| m.detail.clone())
        .unwrap_or_else(|| "it did not answer in time".into());
    // The host's own word on what happens next is not this answer's.
    let why = why
        .split("; starting again in")
        .next()
        .unwrap_or_default()
        .to_owned();
    Err(refused(format!("this app does not start: {why}")))
}

/// Stops an app and waits until it has ended.
async fn stopped(core: &Arc<Core>, id: &str) {
    let mut events = core.bus.subscribe();
    Host::stop(core, id).await;
    let ended = async {
        while lock(&core.host.mods).get(id).is_some_and(ModRt::is_busy) {
            if let Err(tokio::sync::broadcast::error::RecvError::Closed) = events.recv().await {
                return;
            }
        }
    };
    let _ = tokio::time::timeout(Duration::from_millis(STOP_WAIT_MS), ended).await;
}

/// Tells the pages of an app as it is now.
fn tell(core: &Arc<Core>, id: &str) {
    if let Some(j) = core.host.json(core, id) {
        core.bus.send(Topic::Modules, json!([j]));
    }
}

/// Removes an app: its devices, its settings and its file.
pub async fn remove(core: &Arc<Core>, id: &str) {
    stopped(core, id).await;
    let devices: Vec<String> = lock(&core.model)
        .by_module
        .keys()
        .filter(|(module, _)| module == id)
        .map(|(_, device)| device.clone())
        .collect();
    core.module_removed(id, devices);
    forget(core, id).await;
}

/// Takes an app from among the modules, with its folders.
async fn forget(core: &Arc<Core>, id: &str) {
    lock(&core.host.mods).remove(id);
    let (data, row) = (data_of(core, id), id.to_owned());
    let _ = tokio::task::spawn_blocking(move || {
        if let Err(e) = std::fs::remove_dir_all(&data)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!("{} could not be removed: {e}", data.display());
        }
    })
    .await;
    let gone = core
        .db
        .call(move |dbs| {
            dbs.home
                .execute("DELETE FROM module WHERE id = ?1", [&row])
                .map(drop)
                .map_err(|e| e.to_string())
        })
        .await;
    if let Err(e) = gone {
        tracing::warn!("the app {id} could not be forgotten: {e}");
    }
    core.bus
        .send(Topic::Modules, json!([{ "id": id, "removed": true }]));
}

/// Stops an app the catalogue withdrew or blocks, with its reason, and keeps
/// it from starting; or lets one go that is no longer blocked.
pub async fn hold(core: &Arc<Core>, id: &str, why: Option<Option<String>>) {
    let changed = {
        let mut mods = lock(&core.host.mods);
        match mods.get_mut(id).and_then(|m| m.app.as_mut()) {
            Some(app) if app.stopped != why => {
                app.stopped.clone_from(&why);
                true
            }
            _ => false,
        }
    };
    if !changed {
        return;
    }
    if why.is_some() {
        Host::stop(core, id).await;
    } else if core.host.is_enabled(id) && !core.is_safe_mode() {
        Host::start(core, id);
    }
    tell(core, id);
}

/// Refuses to start an app the home stopped.
pub fn may_start(core: &Core, id: &str) -> Result<(), ApiError> {
    let reason = lock(&core.host.mods)
        .get(id)
        .and_then(|m| m.app.as_ref())
        .and_then(|a| a.stopped.clone());
    match reason {
        None => Ok(()),
        Some(reason) => Err(ApiError::new(
            axum::http::StatusCode::CONFLICT,
            "withdrawn",
            format!(
                "this app was taken back in the Marketplace and does not start: {}",
                reason.as_deref().unwrap_or("no reason given")
            ),
        )),
    }
}
