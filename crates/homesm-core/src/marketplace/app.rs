//! Apps in the marketplace (docs/contracts/apps.md, "Installing an app"):
//! what an app's record keeps, its install and its update from the list, and
//! the link of a repository, whose newest release is looked at and installed
//! without a catalogue.
//!
//! - The permanent numbers GitHub gives an app's repository and its owner
//!   are kept: when either is another one, no version is taken from there
//!   ([`same_owner`]).
//! - A withdrawn version and a blocked item or repository stop the app, one
//!   from a link too ([`look_again`]).

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use homesm_base::time::{MINUTE, now_ms};
use homesm_lists::{
    Catalogue, Item, ItemKind, ItemVersion, Level, Manifest, Repository, Version, is_repository,
};
use homesm_modkit::https::{Client, Request};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use super::{
    INSTALLED_MAX, ITEM_GONE, ITEM_TIMEOUT, Label, Record, RecordFile, Seen, St, Wanted, administers,
    fetch_item, in_demo, installable, item_json, label, listed_as, not_installed, package, put_record,
    reason_json, record_of, records, refresh_brands, refused, rewrite_record, shorten_to, shown_is,
    to_the_end, with_state,
};
use crate::api::{ApiError, Auth, Body, Limit, Principal, R, ok};
use crate::apps::{self, AppConf, AppInfo, Placed};
use crate::core::{Core, lock};

/// Links looked at in a minute: GitHub answers an address that did not sign
/// in 60 times an hour.
pub(super) const LOOKS: usize = 10;
/// The largest `homesm-app.json` read, and what GitHub says of a repository.
const RELEASE_BYTES: usize = 128 * 1024;
const REPOSITORY_BYTES: usize = 256 * 1024;
/// The files of an app's release.
const RELEASE_FILE: &str = "homesm-app.json";
const APP_FILE: &str = "homesm-app.tar";
/// What a record keeps of an app.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct RecordApp {
    /// The module it runs as.
    pub module: String,
    /// The repository its versions come from, with the numbers it and its
    /// owner had when the app was installed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    repository: Option<Repository>,
    /// Its memory cap.
    memory_mib: f64,
    /// The repository or its owner is another one now.
    #[serde(default, skip_serializing_if = "is_false")]
    pub new_owner: bool,
    /// The catalogue blocks the item or its repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    blocked: Option<BlockSeen>,
}

fn is_false(b: &bool) -> bool {
    !b
}

/// A block as the home saw it. It holds until a catalogue made later than
/// this one leaves it out: an old one served again does not end it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct BlockSeen {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    issued: u64,
}

impl RecordApp {
    /// What the page of an app says that is in no list.
    pub(super) fn shown(&self, record: &Record, catalogue: Option<&Catalogue>, v: &mut Json) {
        v["memory_mib"] = json!(self.memory_mib);
        let repository = self.repository.as_ref().map(|r| r.name.as_str());
        if let Some(name) = repository {
            v["repository"] = json!(name);
        }
        let now = catalogue.and_then(|c| c.block(&record.id, repository));
        let kept = self.blocked.as_ref().map(|b| b.reason.as_deref());
        if let Some(reason) = now.map(|b| b.reason.as_deref()).or(kept) {
            v["blocked"] = reason_json(reason);
        }
    }

    /// What the installed app's part of an item says of it now.
    pub(super) fn state(&self, core: &Core, installed: &mut Json) {
        installed["module"] = json!(self.module);
        if self.new_owner {
            installed["new_owner"] = json!(true);
        }
        let stopped = lock(&core.host.mods)
            .get(&self.module)
            .and_then(|m| m.app.as_ref())
            .is_some_and(|a| a.stopped.is_some());
        if stopped {
            installed["stopped"] = json!(true);
        }
    }
}

/// Why the home does not run an installed app: the catalogue withdrew its
/// version, or blocks it. The reason, when it gives one.
fn held_back(record: &Record) -> Option<Option<String>> {
    let withdrawn = record.withdrawn.as_ref().map(|w: &Seen| w.reason.clone());
    let blocked = || {
        let app = record.app.as_ref()?;
        app.blocked.as_ref().map(|b| b.reason.clone())
    };
    withdrawn.or_else(blocked)
}

/// An app's label as its module shows it.
fn info(record_label: &str, item: &str, author: Option<String>, from: Option<String>) -> AppInfo {
    AppInfo {
        item: item.to_owned(),
        label: record_label.to_owned(),
        author: author.filter(|_| record_label == "community"),
        from: from.filter(|_| ["other_source", "unlisted"].contains(&record_label)),
        ..AppInfo::default()
    }
}

/// What an app's label says where it came from: the catalogue's host, or for
/// one from a link its repository.
fn from_of(record: &Record) -> Option<String> {
    let repository = record.app.as_ref().and_then(|a| a.repository.as_ref());
    if record.label == "unlisted" {
        repository.map(|r| r.name.clone())
    } else {
        record.source.clone()
    }
}

/// Mebibytes of a manifest as the module page's cap: whole, and no more than
/// a manifest may name.
fn cap(memory_mib: f64) -> u64 {
    // A float to integer cast holds at the type's ends, and NaN is 0.
    memory_mib.min(512.0).ceil().max(1.0) as u64
}

/// Puts the installed apps among the modules, as the core opens.
pub(crate) async fn load(core: &Arc<Core>) {
    let confs: Vec<Record> = records(core)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.app.is_some())
        .take(apps::MAX)
        .collect();
    if confs.is_empty() {
        return;
    }
    let on: Vec<String> = core
        .db
        .call(|dbs| {
            let mut stmt = dbs
                .home
                .prepare("SELECT id FROM module WHERE enabled = 1")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?;
            rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
        })
        .await
        .unwrap_or_default();
    let confs = confs
        .iter()
        .filter_map(|r| {
            let app = r.app.as_ref()?;
            Some(AppConf {
                module: app.module.clone(),
                name: r.name.clone(),
                version: r.version.clone(),
                enabled: on.contains(&app.module),
                memory_mib: cap(app.memory_mib),
                program: None,
                info: AppInfo {
                    stopped: held_back(r),
                    ..info(&r.label, &r.id, r.author.clone(), from_of(r))
                },
            })
        })
        .collect();
    apps::load(core, confs);
}

/// Takes what the catalogue held says of an installed app into its record,
/// and stops the app when it says so, or lets it go.
pub(super) async fn look_again(core: &Arc<Core>, catalogue: &Catalogue, record: &mut Record) {
    let was = record.clone();
    let id = record.id.clone();
    let Some(app) = record.app.as_mut() else {
        return;
    };
    let name = app.repository.as_ref().map(|r| r.name.clone());
    match catalogue.block(&id, name.as_deref()) {
        Some(b) => {
            if app.blocked.is_none() {
                tracing::warn!(
                    "the marketplace blocks {id}, which is installed: {}",
                    b.reason.as_deref().unwrap_or("no reason given")
                );
            }
            app.blocked = Some(BlockSeen {
                reason: b.reason.clone(),
                issued: catalogue.issued,
            });
        }
        None => {
            if app.blocked.as_ref().is_some_and(|b| catalogue.issued > b.issued) {
                app.blocked = None;
            }
        }
    }
    if let Some(listed) = catalogue.item(&id).and_then(|i| i.repository.as_ref())
        && another(app.repository.as_ref(), listed)
    {
        app.new_owner = true;
    }
    let module = app.module.clone();
    let changed = was
        .app
        .as_ref()
        .is_some_and(|w| w.new_owner != app.new_owner || w.blocked != app.blocked);
    if changed && let Err(e) = rewrite_record(core, record).await {
        tracing::warn!("what the marketplace says of {id} could not be kept: {e}");
    }
    apps::hold(core, &module, held_back(record)).await;
}

/// Whether GitHub gives a repository, or its owner, another number than the
/// one that is kept.
fn another(kept: Option<&Repository>, now: &Repository) -> bool {
    kept.is_some_and(|k| k.id != now.id || k.owner != now.owner)
}

/// Refuses a version from a repository that is another one, or another
/// owner's, than when the app was installed, and keeps that it is.
pub(super) async fn same_owner(
    core: &Arc<Core>,
    before: Option<&Record>,
    now: Option<&Repository>,
) -> Result<(), ApiError> {
    let (Some(before), Some(now)) = (before, now) else {
        return Ok(());
    };
    let Some(app) = &before.app else {
        return Ok(());
    };
    if !another(app.repository.as_ref(), now) && !app.new_owner {
        return Ok(());
    }
    if !app.new_owner {
        let mut record = before.clone();
        if let Some(app) = record.app.as_mut() {
            app.new_owner = true;
        }
        rewrite_record(core, &record).await?;
    }
    Err(ApiError::new(
        StatusCode::CONFLICT,
        "owner_changed",
        format!(
            "{} on GitHub, or its owner, is another one than when {} was installed: no version is taken from there",
            now.name, before.id
        ),
    ))
}

/// Refuses the app of a file that this machine or this version does not run.
fn runs(manifest: &Manifest) -> Result<(), ApiError> {
    match not_installed(manifest) {
        None => Ok(()),
        Some(why) => Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "not_installable",
            format!("{} {} cannot be installed: {why}", manifest.id, manifest.version),
        )),
    }
}

/// An app's version before it is installed: its file, which was fetched and
/// is the one named, runs here.
pub(super) fn preview(
    entry: &ItemVersion,
    opened: &package::Package,
    before: Option<&Record>,
) -> Result<Json, ApiError> {
    runs(&opened.manifest)?;
    let mut v = json!({
        "version": entry.version.as_str(),
        "sha256": entry.sha256,
        "descriptions": [],
        "reach_changed": false,
    });
    if let Some(before) = before {
        v["installed"] = json!(before.version);
    }
    Ok(v)
}

/// Puts an app's version in place of the installed one, when there is one,
/// and answers what its record keeps. The caller writes the
/// record, and says whether it could ([`Placed::settle`]).
pub(super) async fn install(
    core: &Arc<Core>,
    p: &Principal,
    w: &Wanted<'_>,
    opened: &package::Package,
    before: Option<&Record>,
    all: &[Record],
) -> Result<(Vec<RecordFile>, RecordApp, Placed), ApiError> {
    let manifest = &opened.manifest;
    runs(manifest)?;
    let id = manifest.id.as_str();
    if before.is_none() && all.iter().filter(|r| r.app.is_some()).count() >= apps::MAX {
        return Err(ApiError::limit_reached(
            Limit::InstalledItems,
            format!("at most {} apps are installed", apps::MAX),
        ));
    }
    let was = before.and_then(|r| r.app.as_ref());
    // A block ends with a later list that lacks it, and with nothing else:
    // not with an update from the link either.
    if let Some(blocked) = was.and_then(|a| a.blocked.as_ref()) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "withdrawn",
            format!(
                "{id} is blocked: {}",
                blocked.reason.as_deref().unwrap_or("no reason given")
            ),
        ));
    }
    let module = was.map_or_else(|| apps::module_id(id), |a| a.module.clone());
    // The module's id is a short form of the item's: another item's app
    // keeps its devices and its state.
    if let Some(other) = all
        .iter()
        .find(|r| r.id != id && r.app.as_ref().is_some_and(|a| a.module == module))
    {
        return Err(ApiError::conflict(format!(
            "{id} cannot be installed beside {}: both would run as {module}",
            other.id
        )));
    }
    let app = RecordApp {
        module,
        repository: w.item.repository.clone(),
        memory_mib: manifest.module.as_ref().map_or(0.0, |m| m.memory_mib),
        new_owner: false,
        blocked: None,
    };
    let author = match &w.label {
        Label::Community { name, .. } => Some(name.clone()),
        _ => None,
    };
    let from = match &w.label {
        Label::Unlisted => app.repository.as_ref().map(|r| r.name.clone()),
        _ => Some(super::host_of(&core.market.settings().catalogue)),
    };
    let conf = AppConf {
        module: app.module.clone(),
        name: shorten_to(&manifest.name, super::NAME_MAX),
        version: manifest.version.as_str().to_owned(),
        enabled: true,
        memory_mib: cap(app.memory_mib),
        program: None,
        info: info(w.label.as_str(), id, author, from),
    };
    let placed = apps::install(core, conf, opened, &p.person).await?;
    let files = opened
        .files
        .iter()
        .map(|f| RecordFile {
            path: f.path.clone(),
            sha256: f.sha256.clone(),
            kept: f.sha256.clone(),
            became: app.module.clone(),
            brand: None,
            reach: Vec::new(),
        })
        .collect();
    Ok((files, app, placed))
}

// ------------------------------------------------------------------ the link of a repository

/// The repository an address names, `<owner>/<name>` in lower case: an
/// address of github.com, with or without its scheme, a path below the
/// repository, `.git` or a slash at the end.
fn repository_of(address: &str) -> Option<String> {
    let rest = address.trim();
    let rest = rest
        .strip_prefix("https://")
        .or_else(|| rest.strip_prefix("http://"))
        .unwrap_or(rest);
    let (host, path) = rest.split_once('/')?;
    if !["github.com", "www.github.com"].contains(&host.to_ascii_lowercase().as_str()) {
        return None;
    }
    let path = path.split(['?', '#']).next()?;
    let mut parts = path.split('/').filter(|part| !part.is_empty());
    let (owner, name) = (parts.next()?, parts.next()?);
    let name = name.strip_suffix(".git").unwrap_or(name);
    let name = format!("{owner}/{name}").to_ascii_lowercase();
    is_repository(&name).then_some(name)
}

/// What the release of an app says of itself (`homesm-app.json`).
#[derive(Deserialize)]
struct Release {
    format: u32,
    kind: String,
    manifest: Manifest,
    file: ReleaseFile,
}

#[derive(Deserialize)]
struct ReleaseFile {
    sha256: String,
    size: u64,
}

fn no_release(name: &str) -> ApiError {
    let mut e = ApiError::not_found("release");
    e.message = format!("{name} has no release with an app: its newest one holds no {RELEASE_FILE}");
    e
}

fn no_github(why: impl std::fmt::Display) -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "service_unavailable",
        format!("GitHub did not answer: {why}"),
    )
}

/// What GitHub says of a repository: its name now, and its numbers.
async fn repository(client: &Client, api: &str, name: &str) -> Result<Repository, ApiError> {
    #[derive(Deserialize)]
    struct Answer {
        id: u64,
        full_name: String,
        owner: Owner,
    }
    #[derive(Deserialize)]
    struct Owner {
        id: u64,
    }
    let mut request = Request::get(format!("{api}/repos/{name}"), REPOSITORY_BYTES).timeout(ITEM_TIMEOUT);
    request.accept = "application/vnd.github+json";
    let answer = client.send(&request).await.map_err(no_github)?;
    match answer.status {
        200 => {}
        404 | 410 | 451 => {
            let mut e = ApiError::not_found("repository");
            e.message = format!("GitHub has no public repository {name}");
            return Err(e);
        }
        403 | 429 => {
            return Err(no_github(
                "it was asked too often from this address; it answers again within an hour",
            ));
        }
        other => return Err(no_github(format!("HTTP {other}"))),
    }
    let a: Answer = serde_json::from_slice(&answer.body).map_err(no_github)?;
    let name = a.full_name.to_ascii_lowercase();
    if !is_repository(&name) {
        return Err(no_github("it gives the repository a name that is none"));
    }
    Ok(Repository {
        name,
        id: a.id,
        owner: a.owner.id,
    })
}

/// The app of a repository's newest release. `known` is the id of the app
/// that is installed from this repository: it stays, also when the owner
/// takes another name on GitHub.
async fn newest(
    client: &Client,
    github: &str,
    of: &Repository,
    known: Option<&str>,
) -> Result<Item, ApiError> {
    let name = &of.name;
    let address = format!("{github}/{name}/releases/latest/download/{RELEASE_FILE}");
    let mut request = Request::get(address, RELEASE_BYTES).timeout(ITEM_TIMEOUT);
    request.accept = "*/*";
    let answer = client.send(&request).await.map_err(no_github)?;
    match answer.status {
        200 => {}
        404 | 410 => return Err(no_release(name)),
        other => return Err(no_github(format!("HTTP {other}"))),
    }
    let release: Release = serde_json::from_slice(&answer.body)
        .map_err(|e| refused(format!("the {RELEASE_FILE} of the release is not an app's: {e}")))?;
    if release.format != 1 || release.kind != "app" || release.manifest.item != ItemKind::Module {
        return Err(refused(format!(
            "the {RELEASE_FILE} of the release is of another kind or a later format"
        )));
    }
    let manifest = release.manifest;
    let owner = name.split('/').next().unwrap_or_default();
    if manifest.id.split('.').next() != Some(owner) && known != Some(manifest.id.as_str()) {
        return Err(refused(format!(
            "the app calls itself {}, and the first half of an app's id is its repository's owner, {owner}",
            shorten_to(&manifest.id, 104)
        )));
    }
    let version = ItemVersion {
        version: manifest.version.clone(),
        homesm: manifest.homesm.clone(),
        url: format!(
            "{github}/{name}/releases/download/v{}/{APP_FILE}",
            manifest.version
        ),
        sha256: release.file.sha256,
        size: release.file.size,
    };
    let item = Item {
        level: Level::Community,
        author: None,
        repository: Some(of.clone()),
        tested_with: Vec::new(),
        manifest,
        versions: vec![version],
    };
    // Held to what an item of a catalogue is held to: its id, its version's
    // address, checksum and size.
    let alone = Catalogue {
        issued: 0,
        items: vec![item],
        withdrawn: Vec::new(),
        blocked: Vec::new(),
    };
    alone.check().map_err(refused)?;
    alone.items.into_iter().next().ok_or_else(|| no_release(name))
}

/// A look at a link: ten in a minute.
fn may_look(core: &Core) -> Result<(), ApiError> {
    let now = now_ms();
    let mut looks = lock(&core.market.looks);
    while looks.front().is_some_and(|t| now - t >= MINUTE || *t > now) {
        looks.pop_front();
    }
    if looks.len() >= LOOKS {
        let mut e = ApiError::limit_reached(
            Limit::CatalogueReads,
            format!("at most {LOOKS} links are looked at in a minute"),
        );
        let first = looks.front().copied().unwrap_or(now);
        e.retry_after_s = Some(((MINUTE - (now - first)) / 1000).max(1));
        return Err(e);
    }
    looks.push_back(now);
    Ok(())
}

/// What a link leads to.
enum Linked {
    /// An app the catalogue lists: the item as the list has it.
    Listed(Json),
    /// The app of the repository's newest release, its file fetched and
    /// checked, and what the catalogue held says of it.
    App {
        catalogue: Arc<Catalogue>,
        item: Box<Item>,
        opened: Box<package::Package>,
        all: Vec<Record>,
    },
}

/// The app of a link as a request may install it.
fn unlisted(item: &Item) -> Result<Wanted<'_>, ApiError> {
    let entry = item
        .versions
        .first()
        .ok_or_else(|| ApiError::not_found("release"))?;
    Ok(Wanted {
        item,
        label: Label::Unlisted,
        entry,
        kind: "module",
        home: String::new(),
    })
}

/// Follows a link: reads its repository and the newest release there, and
/// fetches and checks the app's file. Nothing is saved but that the
/// repository has another owner. The caller holds `busy`.
async fn follow(core: &Arc<Core>, p: &Principal, address: &str) -> Result<Linked, ApiError> {
    let asked = repository_of(address).ok_or_else(|| {
        ApiError::invalid(
            "/address",
            "the address of a repository on GitHub, such as https://github.com/octo-cat/desk-plug",
        )
    })?;
    may_look(core)?;
    let source = core.market.settings();
    let client = Client::with_extra_roots(source.github_files.clone(), source.roots.clone());
    let all = records(core).await?;
    // Without a catalogue at hand the link is followed all the same.
    let held = core.market.held().await.ok();
    let blocked = |name: &str| {
        let block = held.as_ref().and_then(|c| c.block("", Some(name)));
        block.map(|b| {
            ApiError::new(
                StatusCode::CONFLICT,
                "withdrawn",
                format!(
                    "{name} is blocked: {}",
                    b.reason.as_deref().unwrap_or("no reason given")
                ),
            )
        })
    };
    if let Some(e) = blocked(&asked) {
        return Err(e);
    }
    let now = repository(&client, &source.github_api, &asked).await?;
    if let Some(e) = blocked(&now.name) {
        return Err(e);
    }
    // The app that is installed from this repository, under its name or its number.
    let of_it = |r: &&Record| {
        let kept = r.app.as_ref().and_then(|a| a.repository.as_ref());
        kept.is_some_and(|k| k.name == asked || k.name == now.name || k.id == now.id)
    };
    same_owner(core, all.iter().find(of_it), Some(&now)).await?;
    if let Some(catalogue) = &held {
        let listed = catalogue.items.iter().find_map(|i| {
            i.repository.as_ref().filter(|r| r.id == now.id)?;
            Some((i, listed_as(i, &source)?))
        });
        if let Some((item, label)) = listed {
            let record = record_of(&all, &item.manifest.id, p);
            let json = item_json(catalogue, item, &label, record);
            return Ok(Linked::Listed(with_state(core, json, record)));
        }
    }
    let known = all.iter().find(of_it).map(|r| r.id.as_str());
    let item = newest(&client, &source.github, &now, known).await?;
    let id = item.manifest.id.clone();
    let elsewhere = |what: &str| {
        ApiError::conflict(format!(
            "{what} under the id {id} is from another repository than {}",
            now.name
        ))
    };
    if held
        .as_ref()
        .is_some_and(|c| c.item(&id).is_some_and(|i| listed_as(i, &source).is_some()))
    {
        return Err(elsewhere("the app the Marketplace lists"));
    }
    if let Some(record) = all.iter().find(|r| r.id == id)
        && !of_it(&record)
    {
        return Err(elsewhere("the app that is installed"));
    }
    let catalogue = held.unwrap_or_else(|| {
        Arc::new(Catalogue {
            issued: 0,
            items: Vec::new(),
            withdrawn: Vec::new(),
            blocked: Vec::new(),
        })
    });
    runs(&item.manifest)?;
    let opened = {
        let w = unlisted(&item)?;
        installable(&catalogue, &item, w.entry)?;
        fetch_item(core, &id, &w).await.map_err(|e| {
            if e.code == ITEM_GONE {
                no_release(&now.name)
            } else {
                e
            }
        })?
    };
    Ok(Linked::App {
        catalogue,
        item: Box::new(item),
        opened: Box::new(opened),
        all,
    })
}

async fn look(core: &Arc<Core>, p: &Principal, address: &str) -> Result<Json, ApiError> {
    match follow(core, p, address).await? {
        Linked::Listed(item) => Ok(json!({ "listed": true, "item": item })),
        Linked::App {
            catalogue,
            item,
            opened,
            all,
        } => {
            let w = unlisted(&item)?;
            let record = record_of(&all, &item.manifest.id, p);
            let preview = preview(w.entry, &opened, record)?;
            let json = item_json(&catalogue, &item, &w.label, record);
            Ok(json!({
                "listed": false,
                "item": with_state(core, json, record),
                "preview": preview,
            }))
        }
    }
}

async fn install_linked(core: &Arc<Core>, p: &Principal, b: &LinkInstall) -> Result<Json, ApiError> {
    let Linked::App {
        catalogue,
        item,
        opened,
        all,
    } = follow(core, p, &b.address).await?
    else {
        return Err(ApiError::conflict(
            "the Marketplace lists this app: install it from the list",
        ));
    };
    let w = unlisted(&item)?;
    let id = item.manifest.id.as_str();
    let version = w.entry.version.as_str();
    let before = all.iter().find(|r| r.id == id);
    if let Some(before) = before
        && before.label != "unlisted"
    {
        return Err(ApiError::conflict(format!(
            "{id} was installed from the Marketplace: its updates come from there"
        )));
    }
    if b.version.parse::<Version>().ok().as_ref() != Some(&w.entry.version) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "item_changed",
            format!("the newest release is {version} by now: nothing is installed until it was looked at"),
        ));
    }
    shown_is(w.entry, Some(&b.sha256))?;
    if before.is_some_and(|r| r.version == version) {
        return Err(ApiError::conflict(format!("{id} {version} is installed already")));
    }
    if before.is_none() && all.len() >= INSTALLED_MAX {
        return Err(ApiError::limit_reached(
            Limit::InstalledItems,
            format!("at most {INSTALLED_MAX} items are installed from the marketplace"),
        ));
    }
    let (files, app, placed) = install(core, p, &w, &opened, before, &all).await?;
    let mut record = Record {
        format: 0,
        id: id.to_owned(),
        home: String::new(),
        kind: w.kind.to_owned(),
        name: shorten_to(&item.manifest.name, super::NAME_MAX),
        label: w.label.as_str().to_owned(),
        author: None,
        source: Some("github.com".to_owned()),
        withdrawn: None,
        licence: item.manifest.licence.clone(),
        version: version.to_owned(),
        at: now_ms(),
        by: Some(p.person.clone()),
        files,
        app: Some(app),
    };
    record.format = record.written_as();
    let what = if before.is_some() {
        "marketplace_item.updated"
    } else {
        "marketplace_item.installed"
    };
    let kept = put_record(core, &record, what, before.map(label)).await;
    placed.settle(core, kept.is_ok()).await;
    kept?;
    tracing::info!("the marketplace: {id} {version} is installed from its repository's link");
    let json = item_json(&catalogue, &item, &w.label, Some(&record));
    Ok(with_state(core, json, Some(&record)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Link {
    address: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LinkInstall {
    address: String,
    version: String,
    sha256: String,
}

/// `POST /marketplace/link`.
pub(super) async fn link_api(State(core): St, Auth(p): Auth, Body(b): Body<Link>) -> R {
    administers(&p)?;
    in_demo(&core)?;
    let found = to_the_end(async move {
        let _busy = core.market.busy.lock().await;
        look(&core, &p, &b.address).await
    })
    .await?;
    ok(found)
}

/// `POST /marketplace/link/install`.
pub(super) async fn link_install_api(State(core): St, Auth(p): Auth, Body(b): Body<LinkInstall>) -> R {
    administers(&p)?;
    in_demo(&core)?;
    let item = to_the_end(async move {
        let _busy = core.market.busy.lock().await;
        let done = install_linked(&core, &p, &b).await;
        refresh_brands(&core).await;
        done
    })
    .await?;
    ok(item)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_names_its_repository() {
        for address in [
            "https://github.com/Octo-Cat/Desk-Plug",
            "github.com/octo-cat/desk-plug/",
            "https://github.com/octo-cat/desk-plug.git",
            " https://www.github.com/octo-cat/desk-plug/releases/tag/v1.0.0 ",
            "http://github.com/octo-cat/desk-plug?tab=readme#top",
        ] {
            assert_eq!(
                repository_of(address).as_deref(),
                Some("octo-cat/desk-plug"),
                "{address}"
            );
        }
        for address in [
            "",
            "octo-cat/desk-plug",
            "https://github.com/octo-cat",
            "https://github.com.example.com/octo-cat/desk-plug",
            "https://example.com/github.com/octo-cat/desk-plug",
            "https://github.com/octo-cat/..",
            "https://github.com/octo cat/desk-plug",
            "https://user@github.com/octo-cat/desk-plug",
        ] {
            assert_eq!(repository_of(address), None, "{address}");
        }
    }

    #[test]
    fn a_number_that_moved_is_another_owner() {
        let kept = Repository {
            name: "octo-cat/desk-plug".into(),
            id: 7,
            owner: 3,
        };
        let renamed = Repository {
            name: "octo-cat/plug".into(),
            ..kept.clone()
        };
        assert!(!another(Some(&kept), &renamed) && !another(None, &kept));
        for moved in [(8, 3), (7, 4)] {
            let now = Repository {
                id: moved.0,
                owner: moved.1,
                ..kept.clone()
            };
            assert!(another(Some(&kept), &now));
        }
    }
}
