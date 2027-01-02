//! The marketplace in the app (architecture.md, A80 and A81;
//! docs/contracts/api.md, "The marketplace").
//!
//! - The core reads the catalogue itself, from the address built into the
//!   program or the one it was given (`--catalogue`), because a browser of
//!   the home loads nothing from the internet: when the page is opened, when
//!   an administrator asks, and once a day (looks.rs).
//! - The newest catalogue fetched is the one held. It is kept in the data
//!   folder as it was fetched and read again (its kind, its limits, its time
//!   against this machine's clock) every time it is used: nothing of the
//!   catalogue is held in memory between requests. It is never compared with
//!   the one held before. Beside it stands the address it was fetched from:
//!   a catalogue kept from another address than the one the program reads now
//!   is dropped, never shown under this address's labels.
//! - The label of an item is made here, never taken from a catalogue's
//!   text: an item is Official only in the catalogue of the address built
//!   into the program, a community item is named by what a label may show,
//!   and every item of another address is marked as from another source.
//! - A description from the marketplace is held to rules of its own by the
//!   module for described devices; what it reaches is shown before it is
//!   installed, kept in the record, and an update that changes it is
//!   installed only when the request says so. A request names the file that
//!   was shown (its SHA-256), and no other is installed in its place.
//! - Only an Official item's description takes the place of a description
//!   built into the program, which the devices added with it use.
//! - Looking at an item leaves the module for described devices as it was:
//!   one that was off is started for the look and stopped after it.
//! - An app (apps.rs, [`app`]) is a program from someone else, with the
//!   rights of HomeSM's own user. It is installed from the list or from the link of its
//!   repository, and stopped when the catalogue withdraws or blocks it. HomeSM's own
//!   catalogue lists an app only with files from the releases of the repository it names, and
//!   any other item only with files that lie beside the catalogue itself.
//! - Everything else it installs is data: device descriptions, through the conversation of
//!   the module for described devices that the description editor's import
//!   uses, and a recipe, through the path `POST /automation/recipes` takes.
//!   Every other kind is listed and marked as not installable.
//! - An item's file is fetched from the address the catalogue gives and
//!   nothing of it is used unless it has the catalogue's SHA-256 and size and
//!   is an item's file ([`package`]).
//! - What was installed is recorded (`home.db`, `marketplace_item`), with
//!   the label and the address it came under, so that it can be updated and
//!   removed and an installed version that the catalogue withdraws is warned
//!   about. A withdrawal that was seen is kept in the record: the warning
//!   stays until the version is replaced, whatever a later catalogue says. The record keeps a checksum of
//!   what the home kept of each file: a description or a recipe is replaced
//!   or removed only while it is still what the item put there.
//! - A demo fetches and installs nothing: it lists the catalogue its story
//!   brought ([`Market::show`]), and one without says that it shows no
//!   marketplace.

mod app;
pub mod package;
mod share;
#[cfg(test)]
mod tests;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::Router;
use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use homesm_base::time::{HOUR, MINUTE, format_rfc3339, now_ms};
use homesm_lists::{
    CATALOGUE_MAX_BYTES, Catalogue, Item, ItemKind, ItemVersion, Level, Manifest, Refused, Sources, Version,
};
use homesm_modkit::https::{Client, Request, parse_url};
use homesm_protocol::method;
use homesm_rules::DocKind;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Body, Limit, Principal, R, no_content, ok};
use crate::core::{Core, lock};
use crate::events::Topic;
use crate::looks;
use crate::model::Right;

/// Where the catalogue is read from when the program is given no address: the branch
/// `published` of the marketplace's repository, where the data items' files lie too.
pub const DEFAULT_CATALOGUE: &str =
    "https://raw.githubusercontent.com/homesm/homesm-marketplace/published/catalogue.json";
/// The marketplace's repository on GitHub, where Share opens the form that
/// shares an item (docs/contracts/marketplace.md, "Sharing from the app").
pub const MARKETPLACE_REPOSITORY: &str = "https://github.com/homesm/homesm-marketplace";
/// The form of that repository with which an author shares an app.
pub const SHARE_APP_ADDRESS: &str =
    "https://github.com/homesm/homesm-marketplace/issues/new?template=app.yml";
/// Where the repositories of apps are, and what tells their permanent
/// numbers.
const GITHUB: &str = "https://github.com";
const GITHUB_API: &str = "https://api.github.com";
/// The hosts GitHub sends the download of a release's file on to.
const GITHUB_FILES: [&str; 2] = [
    "release-assets.githubusercontent.com",
    "objects.githubusercontent.com",
];
/// The module that reads device descriptions.
pub const DESCRIBED: &str = "described";

/// The longest the catalogue's host has to answer, and an item's host.
const CATALOGUE_TIMEOUT: Duration = Duration::from_secs(20);
const ITEM_TIMEOUT: Duration = Duration::from_secs(30);
/// The largest file of an item of data this version installs (an app's is at
/// most [`crate::apps::FILE_BYTES`]): a description is at most 256 KiB, and a recipe is smaller.
pub const ITEM_BYTES: u64 = 1024 * 1024;
/// A device description's file ends with this, and is at most this long.
const DESCRIPTION_SUFFIX: &str = ".device.yaml";
const DESCRIPTION_BYTES: usize = 256 * 1024;
/// The catalogue is read again at most this often when an administrator asks.
pub const READ_GAP_MS: i64 = MINUTE;
/// Opening the page reads the catalogue when the last try is older than this.
pub const FRESH_MS: i64 = HOUR;
/// An address of a manifest that the page shows as a link, at most.
const LINK_MAX: usize = 500;
/// A name and a summary as the API gives them, at most.
const NAME_MAX: usize = 60;
const SUMMARY_MAX: usize = 200;
/// A maker and model of an installed description as "Add a device" lists
/// them, at most: the length of a module's brand.
const BRAND_MAX: usize = homesm_protocol::MAX_BRAND;
/// The most makers and models of installed descriptions that are listed.
const BRANDS_MAX: usize = 200;
/// The lines of what one description reaches that are kept and answered,
/// and the longest name of one.
const REACH_MAX: usize = 48;
const REACH_NAME_MAX: usize = 300;
/// How long the module for described devices has to start.
const MODULE_WAIT: Duration = Duration::from_secs(20);
/// The longest text of a failure kept and answered.
const DETAIL_MAX: usize = 500;
/// The format of a record of an installed item: 2 since a record keeps the
/// item's label and what its descriptions reach.
const RECORD_FORMAT: u32 = 2;
/// The format of an app's record, which a version that runs no apps leaves
/// alone.
const APP_RECORD_FORMAT: u32 = 3;
/// The most items an installation keeps a record of, all its homes together.
pub const INSTALLED_MAX: usize = 500;

// ------------------------------------------------------------------ the program's options

/// Where the catalogue is read from, and the root certificates its
/// connections trust besides the machine's own (DER).
#[derive(Debug, Clone)]
pub struct Source {
    pub catalogue: String,
    pub roots: Vec<Vec<u8>>,
    /// The address is the one built into the program: only its catalogue
    /// shows an item as Official. A test sets it for a catalogue of its own.
    pub official: bool,
    /// GitHub, its API, and the hosts it sends a download on to.
    pub github: String,
    pub github_api: String,
    pub github_files: Vec<String>,
}

impl Default for Source {
    fn default() -> Source {
        Source {
            catalogue: DEFAULT_CATALOGUE.to_owned(),
            roots: Vec::new(),
            official: true,
            github: GITHUB.to_owned(),
            github_api: GITHUB_API.to_owned(),
            github_files: GITHUB_FILES.map(str::to_owned).to_vec(),
        }
    }
}

/// The program's options (`--catalogue`, `--extra-roots`), given once before
/// the core is opened and never changed while it runs.
static OPTIONS: OnceLock<Source> = OnceLock::new();

/// Takes the program's options for the marketplace: the catalogue's address
/// (`--catalogue`, `HOMESM_CATALOGUE`) and the root certificates that
/// connections to it also trust (`--extra-roots`, as [`crate::roots::read`]
/// read them).
///
/// # Errors
/// An address that is not an `https` address: the program does not start
/// with an option it cannot honour.
pub fn configure(catalogue: Option<String>, roots: Vec<Vec<u8>>) -> Result<(), String> {
    let catalogue = catalogue.unwrap_or_else(|| DEFAULT_CATALOGUE.to_owned());
    if !parse_url(&catalogue).is_ok_and(|u| u.tls) || catalogue.len() > 500 {
        return Err(format!(
            "--catalogue takes an https address of at most 500 characters, not {catalogue:?}"
        ));
    }
    let official = catalogue == DEFAULT_CATALOGUE;
    OPTIONS
        .set(Source {
            catalogue,
            roots,
            official,
            ..Source::default()
        })
        .map_err(|_| "the marketplace's options were given twice".to_owned())
}

// ------------------------------------------------------------------ what the core keeps

/// How the last read of the catalogue failed.
#[derive(Debug, Clone)]
struct Failure {
    at: i64,
    /// The catalogue reader's word when the file was fetched and refused;
    /// none when it could not be fetched.
    refused: Option<&'static str>,
    /// The HTTP status the catalogue's host answered with, when it answered
    /// and gave no catalogue: this machine reaches the internet, and the
    /// host has no list.
    status: Option<u16>,
    detail: String,
}

impl Failure {
    /// `refused`, `answered` or `unreachable`, as the API says it.
    fn why(&self) -> &'static str {
        match (self.refused, self.status) {
            (Some(_), _) => "refused",
            (None, Some(_)) => "answered",
            (None, None) => "unreachable",
        }
    }
}

#[derive(Debug, Default)]
struct Reads {
    /// When the kept catalogue was fetched.
    read: Option<i64>,
    failure: Option<Failure>,
}

/// The marketplace as a core keeps it: where the catalogue comes from and
/// when it was read. The catalogue itself is a file in the folder
/// `<data>/marketplace`, as it was fetched: `catalogue.json`.
pub struct Market {
    dir: PathBuf,
    /// A demo: nothing is fetched or installed, and the marketplace shows
    /// what the demo's story brought, if anything.
    closed: bool,
    settings: Mutex<Source>,
    state: Mutex<Reads>,
    /// One read of the catalogue, install or removal at a time.
    busy: tokio::sync::Mutex<()>,
    /// A conversation with the module for described devices that waits at
    /// its form, for the next description to be checked without being
    /// saved: one is kept, so that looking at items does not use up the
    /// module's conversations.
    checker: Mutex<Option<String>>,
    /// A conversation with that module that waits at its list, for the next
    /// description to be checked for sharing: one is kept, for the same
    /// reason.
    sharer: Mutex<Option<String>>,
    /// The makers and models of the descriptions that are installed, for
    /// "Add a device"; none before the records were first read.
    brands: Mutex<Vec<Brand>>,
    /// The makers and models of the home's own descriptions, as the module
    /// for described devices last listed them, for "Add a device"; none
    /// before it was first asked, and kept while it does not run.
    own: Mutex<Vec<OwnBrand>>,
    /// When the last links were looked at ([`app::LOOKS`] a minute).
    looks: Mutex<std::collections::VecDeque<i64>>,
}

/// The maker and model of one of the home's own descriptions, as "Add a
/// device" lists it with the label "Yours": with the description's id, the
/// choice of the module's conversation that adds a device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OwnBrand {
    pub brand: String,
    pub description: String,
}

/// The maker and model of an installed description as "Add a device" lists
/// it: with the description's id, which the module's conversation that adds
/// a device takes as its choice, and the label of the item it came with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Brand {
    pub brand: String,
    pub description: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// For an item of another source: the host of its catalogue.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

/// The file beside the kept catalogue that holds the address it was fetched
/// from.
const SOURCE_FILE: &str = "catalogue.source";
/// The kept catalogue.
const KEPT_FILE: &str = "catalogue.json";

/// The catalogue a demo's story brought, beside the place of a fetched one.
const SHOWN_FILE: &str = "shown.json";

/// Reads the catalogue a demo shows, of whatever time it was made.
pub fn shown(file: &[u8]) -> Result<Catalogue, String> {
    Catalogue::read(file, u64::MAX).map_err(|e| e.to_string())
}

fn shorten(text: &str) -> String {
    match text.char_indices().nth(DETAIL_MAX) {
        Some((i, _)) => text[..i].to_owned(),
        None => text.to_owned(),
    }
}

fn seconds(ms: i64) -> u64 {
    u64::try_from(ms / 1000).unwrap_or(0)
}

/// A catalogue's time (seconds) as the API writes times.
fn time(s: u64) -> String {
    format_rfc3339(i64::try_from(s).unwrap_or(i64::MAX / 1000).saturating_mul(1000))
}

impl Market {
    /// The marketplace of a core with its data in `data_dir`, with the
    /// program's options.
    pub fn new(data_dir: &Path, demo: bool) -> Market {
        let dir = data_dir.join("marketplace");
        let settings = OPTIONS.get().cloned().unwrap_or_default();
        // The kept catalogue was fetched when its file was written; one
        // that was fetched from another address is not this start's.
        let read = (demo || kept_from(&dir, &settings.catalogue))
            .then(|| {
                let file = if demo { SHOWN_FILE } else { KEPT_FILE };
                std::fs::metadata(dir.join(file)).and_then(|m| m.modified()).ok()
            })
            .flatten()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .and_then(|d| i64::try_from(d.as_millis()).ok());
        Market {
            dir,
            closed: demo,
            settings: Mutex::new(settings),
            state: Mutex::new(Reads {
                read,
                ..Reads::default()
            }),
            busy: tokio::sync::Mutex::new(()),
            checker: Mutex::new(None),
            sharer: Mutex::new(None),
            brands: Mutex::new(Vec::new()),
            own: Mutex::new(Vec::new()),
            looks: Mutex::default(),
        }
    }

    /// Points the marketplace at another catalogue: for tests, which serve
    /// a catalogue of their own and say whether it stands for the address
    /// built into the program. Only a build with the feature `testing` has
    /// it, which no program that is shipped is built with: where a program
    /// reads its catalogue is never changed while it runs.
    #[cfg(feature = "testing")]
    pub fn point_at(&self, source: Source) {
        *lock(&self.settings) = source;
        *lock(&self.state) = Reads::default();
    }

    fn settings(&self) -> Source {
        lock(&self.settings).clone()
    }

    /// The makers and models of the installed descriptions, as "Add a
    /// device" lists them beside the brands of the module for described
    /// devices.
    pub fn brands(&self) -> Vec<Brand> {
        lock(&self.brands).clone()
    }

    /// The makers and models of the home's own descriptions, as "Add a
    /// device" lists them before the installed ones.
    pub fn own_brands(&self) -> Vec<OwnBrand> {
        lock(&self.own).clone()
    }

    /// Keeps the catalogue a demo's story brought, which a demo lists.
    pub async fn show(&self, file: Vec<u8>) -> Result<(), String> {
        let dir = self.dir.clone();
        tokio::task::spawn_blocking(move || {
            std::fs::create_dir_all(&dir)
                .and_then(|()| std::fs::write(dir.join(SHOWN_FILE), file))
                .map_err(|e| format!("the marketplace's list: {}: {e}", dir.display()))
        })
        .await
        .map_err(|e| e.to_string())??;
        lock(&self.state).read = Some(now_ms());
        Ok(())
    }

    /// The catalogue a demo shows, if its story brought one.
    async fn brought(&self) -> Option<Arc<Catalogue>> {
        let path = self.dir.join(SHOWN_FILE);
        tokio::task::spawn_blocking(move || shown(&std::fs::read(path).ok()?).ok())
            .await
            .ok()
            .flatten()
            .map(Arc::new)
    }

    /// How long ago the core tried to read the catalogue, when it still knows
    /// what came of it: one that holds none, and started since, does not.
    fn tried_ago(core: &Core) -> Option<i64> {
        let s = lock(&core.market.state);
        core.looks
            .last(looks::For::Catalogue)
            .filter(|_| s.read.is_some() || s.failure.is_some())
            .map(|at| now_ms() - at)
    }

    /// The kept catalogue, read as a fetched one is: `Err(None)` when none
    /// is kept, and why when the kept one no longer holds (it is then
    /// deleted). The caller holds `busy`: the file is deleted only where no
    /// read can have put a fresh one in its place meanwhile.
    async fn held(&self) -> Result<Arc<Catalogue>, Option<Refused>> {
        let (dir, source) = (self.dir.clone(), self.settings());
        let opened = tokio::task::spawn_blocking(move || {
            // A catalogue kept from another address, or from none that is
            // written down, is not this address's: it goes, and nothing of
            // it is shown under the labels this address gives.
            let path = dir.join(KEPT_FILE);
            if !kept_from(&dir, &source.catalogue) {
                let _ = std::fs::remove_file(&path);
                return Err(None);
            }
            let bytes = std::fs::read(&path).map_err(|_| None)?;
            Catalogue::read(&bytes, seconds(now_ms()))
                .map(Arc::new)
                .map_err(|e| {
                    let _ = std::fs::remove_file(&path);
                    Some(e)
                })
        })
        .await
        .unwrap_or(Err(None));
        if let Err(Some(e)) = &opened {
            // Why the kept one went is what the page says, unless a read
            // failed since: that failure is the later news.
            let mut s = lock(&self.state);
            s.read = None;
            if s.failure.is_none() {
                s.failure = Some(Failure {
                    at: now_ms(),
                    refused: Some(e.code()),
                    status: None,
                    detail: shorten(&e.to_string()),
                });
            }
        }
        if matches!(opened, Err(None)) {
            lock(&self.state).read = None;
        }
        opened
    }

    /// Fetches the catalogue and keeps it when it holds. The newest one
    /// fetched is the one held, whatever the one held before said of its own
    /// time. The caller holds `busy`.
    async fn fetch(core: &Core) {
        looks::made(core, looks::For::Catalogue).await;
        let market = &core.market;
        let source = market.settings();
        let now = now_ms();
        let failed = |refused: Option<&'static str>, status: Option<u16>, detail: &str| {
            tracing::warn!("the marketplace catalogue was not read: {detail}");
            lock(&market.state).failure = Some(Failure {
                at: now,
                refused,
                status,
                detail: shorten(detail),
            });
        };
        let client = Client::with_extra_roots(Vec::new(), source.roots.clone());
        let address = source.catalogue.clone();
        let request = Request::get(source.catalogue, CATALOGUE_MAX_BYTES).timeout(CATALOGUE_TIMEOUT);
        let answer = client.send(&request).await;
        let body = match answer {
            Ok(answer) if answer.status == 200 => answer.body,
            Ok(answer) => {
                failed(
                    None,
                    Some(answer.status),
                    &format!("the catalogue's host answered HTTP {}", answer.status),
                );
                return;
            }
            Err(e) => {
                failed(None, None, &e);
                return;
            }
        };
        let dir = market.dir.clone();
        let kept = tokio::task::spawn_blocking(move || -> Result<(), (Option<&'static str>, String)> {
            // Not compared with the one held: nothing proves which of two is
            // the later, and a rule that kept the later one would let one
            // false catalogue, dated ahead, shut out every true one after it.
            // Its time is held to this machine's clock alone.
            Catalogue::read(&body, seconds(now)).map_err(|e| (Some(e.code()), e.to_string()))?;
            // In the order that never leaves one address's catalogue under
            // another's name: a kept one from another address goes first,
            // then the address is written down, then the catalogue.
            let write = || {
                std::fs::create_dir_all(&dir)?;
                let tmp = dir.join("catalogue.json.new");
                std::fs::write(&tmp, &body)?;
                if !kept_from(&dir, &address) {
                    match std::fs::remove_file(dir.join(KEPT_FILE)) {
                        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                        _ => {}
                    }
                    let stamp = dir.join(format!("{SOURCE_FILE}.new"));
                    std::fs::write(&stamp, address.as_bytes())?;
                    std::fs::rename(&stamp, dir.join(SOURCE_FILE))?;
                }
                std::fs::rename(&tmp, dir.join(KEPT_FILE))
            };
            write().map_err(|e| {
                (
                    None,
                    format!("the catalogue could not be kept in the data folder: {e}"),
                )
            })
        })
        .await
        .unwrap_or_else(|e| Err((None, e.to_string())));
        match kept {
            Ok(()) => {
                let mut s = lock(&market.state);
                s.read = Some(now);
                s.failure = None;
            }
            Err((refused, detail)) => failed(refused, None, &detail),
        }
    }
}

/// Whether the catalogue kept in `dir` was fetched from `address`: the
/// address written down beside it is that one. None written down is no.
fn kept_from(dir: &Path, address: &str) -> bool {
    std::fs::read(dir.join(SOURCE_FILE)).is_ok_and(|kept| kept == address.as_bytes())
}

/// The host of an address, as a label names another source.
fn host_of(address: &str) -> String {
    let rest = address.split_once("://").map_or(address, |(_, rest)| rest);
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    shorten_to(host, 255)
}

/// Reads the catalogue once a day (looks.rs), for the life of the core. A demo reads nothing.
pub async fn daily(core: Arc<Core>) {
    if core.market.closed {
        return;
    }
    // What "Add a device" lists of the installed descriptions, from the
    // records as the core starts.
    refresh_brands(&core).await;
    looks::every_day(&core, looks::For::Catalogue, async || {
        let _busy = core.market.busy.lock().await;
        Market::fetch(&core).await;
        warn_withdrawn(&core).await;
    })
    .await;
}

/// Keeps in each installed item's record that the catalogue withdrew its
/// version, and says so in the log, once: the warning then stays until the
/// version is replaced or removed, whatever a later catalogue says. A
/// catalogue that leaves the entry out, an old one served again among them,
/// does not end it.
async fn warn_withdrawn(core: &Arc<Core>) {
    let Ok(catalogue) = core.market.held().await else {
        return;
    };
    for mut record in records(core).await.unwrap_or_default() {
        if record.withdrawn.is_none()
            && let Ok(version) = record.version.parse::<Version>()
            && let Some(w) = catalogue.withdrawal(&record.id, &version)
        {
            tracing::warn!(
                "the marketplace withdrew {} {}, which is installed: {}",
                record.id,
                record.version,
                w.reason.as_deref().unwrap_or("no reason given")
            );
            record.withdrawn = Some(Seen {
                reason: w.reason.clone(),
            });
            if let Err(e) = rewrite_record(core, &record).await {
                tracing::warn!("the withdrawal of {} could not be kept: {e}", record.id);
            }
        }
        // An app is stopped as well.
        if record.app.is_some() {
            app::look_again(core, &catalogue, &mut record).await;
        }
    }
}

/// A withdrawal of an installed version, as the home saw it in a catalogue.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Seen {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

/// Writes a record again in place, with no line in the record of changes.
async fn rewrite_record(core: &Arc<Core>, record: &Record) -> Result<(), String> {
    let record = record.clone();
    let text = serde_json::to_string(&record).map_err(|e| e.to_string())?;
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "UPDATE marketplace_item SET document = ?3 WHERE id = ?1 AND home = ?2",
                    params![record.id, record.home, text],
                )
                .map(drop)
                .map_err(|e| e.to_string())
        })
        .await
}

// ------------------------------------------------------------------ what was installed

/// One file of an installed item, and what it became.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct RecordFile {
    /// Its path inside the item.
    path: String,
    /// The file's SHA-256, as the item's manifest names it.
    sha256: String,
    /// The SHA-256 of what the home kept of it ([`description_digest`],
    /// [`recipe_digest`]): what stands under the id is the item's only
    /// while it still has this checksum.
    kept: String,
    /// The id of the device description, or of the recipe.
    #[serde(rename = "as")]
    became: String,
    /// For a device description: its maker and model, as "Add a device"
    /// lists it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    brand: Option<String>,
    /// For a device description: what it reaches, as the module for
    /// described devices said when it checked it. An update whose
    /// description reaches something else is installed only when the
    /// request says so.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    reach: Vec<ReachLine>,
}

/// One line of what a description reaches: `what` is a word of the module's
/// (`entered_address`, `fixed_address`, `entered_topics`, `fixed_topics`,
/// `secret`, `secret_header`; a word of a later module is kept as it is),
/// `name` the setting, the host, the topic or the service type it names,
/// `header` the name of the header a `secret_header` goes in, `detail` what
/// else a `looks_for` entry asks of an instance.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
struct ReachLine {
    what: String,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    header: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
}

/// What stands under the id an item's file would take, or took.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standing {
    /// Nothing.
    Free,
    /// What the item put there, as it put it.
    Installed,
    /// Something the item did not put there.
    Own,
    /// What the item put there, changed since, or another thing saved in
    /// its place: the person's from then on.
    Changed,
}

/// Compares what stands under an id now (its checksum) with the record of
/// the file that the item installed under that id.
fn standing(now: Option<&str>, recorded: Option<&RecordFile>) -> Standing {
    match (now, recorded) {
        (None, _) => Standing::Free,
        (Some(_), None) => Standing::Own,
        (Some(now), Some(file)) if now == file.kept => Standing::Installed,
        (Some(_), Some(_)) => Standing::Changed,
    }
}

/// The checksum of a device description as the module keeps it: of its text
/// without the line ends at its end, which the module adds one of.
fn description_digest(text: &str) -> String {
    package::hex(&package::sha256(text.trim_end_matches(['\n', '\r']).as_bytes()))
}

/// The checksum of a recipe as the home stores it: of the stored document's
/// text.
fn recipe_digest(stored: &str) -> String {
    package::hex(&package::sha256(stored.as_bytes()))
}

/// A recipe of a home as `home.db` stores it, or none.
async fn stored_recipe(core: &Arc<Core>, home: &str, id: &str) -> Result<Option<String>, String> {
    let (home, id) = (home.to_owned(), id.to_owned());
    core.db
        .call(move |dbs| {
            use rusqlite::OptionalExtension as _;
            dbs.home
                .query_row(
                    "SELECT document FROM automation WHERE home = ?1 AND type = ?2 AND id = ?3",
                    params![home, DocKind::Recipe.as_str(), id],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(|e| e.to_string())
        })
        .await
}

fn changed_since(what: &str, id: &str) -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "changed_since",
        format!(
            "the {what} {id} was changed after this item installed it: it stays as it is, as the home's own, \
             and the item's record no longer holds it"
        ),
    )
}

/// The record of an installed item (`home.db`, `marketplace_item`).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Record {
    format: u32,
    id: String,
    /// The home a recipe is installed in; empty for what is the
    /// installation's (device descriptions).
    #[serde(default)]
    home: String,
    kind: String,
    name: String,
    /// The label the item had when it was installed: `official`,
    /// `community` or `other_source`.
    label: String,
    /// The name the label of a community item showed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    author: Option<String>,
    /// The host of the catalogue it was installed from. An installed item
    /// is shown under the label it came with, never under the one a
    /// catalogue read later gives its id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    /// The catalogue withdrew this version, as the home saw it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    withdrawn: Option<Seen>,
    licence: String,
    version: String,
    at: i64,
    #[serde(default)]
    by: Option<String>,
    files: Vec<RecordFile>,
    /// For an app: its module, its repository and what it asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    app: Option<app::RecordApp>,
}

impl Record {
    /// The format a record of its kind is written in.
    fn written_as(&self) -> u32 {
        if self.app.is_some() {
            APP_RECORD_FORMAT
        } else {
            RECORD_FORMAT
        }
    }
}

/// An installed item as the record of changes names it: its name and version.
fn label(record: &Record) -> String {
    format!("{} {}", record.name, record.version)
}

async fn records(core: &Arc<Core>) -> Result<Vec<Record>, String> {
    core.db
        .call(|dbs| {
            let mut stmt = dbs
                .home
                .prepare("SELECT document FROM marketplace_item ORDER BY id, home")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            for row in rows {
                let text = row.map_err(|e| e.to_string())?;
                // A record of a later format is left alone, not misread.
                if let Ok(record) = serde_json::from_str::<Record>(&text)
                    && record.format == record.written_as()
                {
                    out.push(record);
                }
            }
            Ok(out)
        })
        .await
}

async fn put_record(
    core: &Arc<Core>,
    record: &Record,
    what: &'static str,
    before: Option<String>,
) -> Result<(), String> {
    let record = record.clone();
    let text = serde_json::to_string(&record).map_err(|e| e.to_string())?;
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT OR REPLACE INTO marketplace_item (id, home, document) VALUES (?1, ?2, ?3)",
                    params![record.id, record.home, text],
                )
                .map_err(|e| e.to_string())?;
            crate::db::record_change(
                &dbs.home,
                record.by.as_deref(),
                what,
                Some(&record.id),
                before.as_deref(),
                Some(&label(&record)),
            )
        })
        .await
}

async fn delete_record(core: &Arc<Core>, record: &Record, by: &str) -> Result<(), String> {
    let (record, by) = (record.clone(), by.to_owned());
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "DELETE FROM marketplace_item WHERE id = ?1 AND home = ?2",
                    params![record.id, record.home],
                )
                .map_err(|e| e.to_string())?;
            crate::db::record_change(
                &dbs.home,
                Some(&by),
                "marketplace_item.removed",
                Some(&record.id),
                Some(&label(&record)),
                None,
            )
        })
        .await
}

/// Takes files out of an item's record by what they became: what stands
/// under those ids is the person's own from now on, and the item neither
/// replaces nor removes it. A record with no file left goes.
async fn disown(core: &Arc<Core>, record: &Record, ids: &[&str], by: &str) -> Result<(), String> {
    let mut left = record.clone();
    left.files.retain(|f| !ids.contains(&f.became.as_str()));
    if left.files.is_empty() {
        return delete_record(core, record, by).await;
    }
    let text = serde_json::to_string(&left).map_err(|e| e.to_string())?;
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "UPDATE marketplace_item SET document = ?3 WHERE id = ?1 AND home = ?2",
                    params![left.id, left.home, text],
                )
                .map(drop)
                .map_err(|e| e.to_string())
        })
        .await
}

/// The home an item of this kind is installed in: a recipe in the request's
/// home, everything else in the installation.
fn home_of(kind: &str, p: &Principal) -> String {
    if kind == "recipe" {
        p.home.clone()
    } else {
        String::new()
    }
}

// ------------------------------------------------------------------ the list

fn kind_name(kind: ItemKind) -> &'static str {
    match kind {
        ItemKind::DeviceDescriptions => "device_descriptions",
        ItemKind::Recipe => "recipe",
        ItemKind::Look => "look",
        ItemKind::Card => "card",
        ItemKind::Page => "page",
        ItemKind::Module => "module",
        ItemKind::Unknown => "other",
    }
}

/// The label an item is shown under, and for a community item the name it
/// shows and the address of the author's page.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Label {
    Official,
    Community {
        name: String,
        url: Option<String>,
    },
    OtherSource,
    /// An app from its repository's link, in no list.
    Unlisted,
}

impl Label {
    fn as_str(&self) -> &'static str {
        match self {
            Label::Official => "official",
            Label::Community { .. } => "community",
            Label::OtherSource => "other_source",
            Label::Unlisted => "unlisted",
        }
    }
}

/// The label of an item of the catalogue, or none for an item this home
/// cannot label: one of a level it does not know, and a community item whose
/// catalogue names nobody a label may show. Such an item is passed over.
///
/// The catalogue's word alone makes nothing Official: an item is Official
/// only in the catalogue of the address built into the program. In a
/// catalogue of any other address every item is marked as from another
/// source, and no name of that catalogue's is shown in a label.
fn label_of(item: &Item, official_source: bool) -> Option<Label> {
    match item.level {
        Level::Unknown => None,
        _ if !official_source => Some(Label::OtherSource),
        Level::Official => Some(Label::Official),
        Level::Community => item.shown_author().map(|(name, login)| Label::Community {
            name: name.to_owned(),
            url: login.map(|login| format!("https://github.com/{login}")),
        }),
    }
}

/// The label of an item of the catalogue held, or none for one that is not
/// listed: one this home cannot label ([`label_of`]), and an item of HomeSM's
/// own catalogue with a file elsewhere than where such an item's files lie: an
/// app's among the releases of the repository the catalogue names for it, any
/// other's in the folder of the catalogue itself.
fn listed_as(item: &Item, source: &Source) -> Option<Label> {
    let in_place = if item.manifest.item == ItemKind::Module {
        item.files_are_its_releases(&source.github)
    } else {
        let folder = source.catalogue.trim_end_matches(|c| c != '/');
        let beside = Sources { files: &[folder] };
        item.versions.iter().all(|v| beside.takes_file(&v.url))
    };
    if source.official && !in_place {
        return None;
    }
    label_of(item, source.official)
}

/// Why this version of HomeSM installs no version of an item, as its
/// manifest is: it installs data that something in the program reads, and
/// apps this machine runs. Looks (themes, icon sets, languages) are data
/// too, and nothing reads one at run time yet.
fn not_installed(manifest: &Manifest) -> Option<crate::apps::NotRun> {
    match manifest.item {
        ItemKind::DeviceDescriptions | ItemKind::Recipe | ItemKind::Page => None,
        ItemKind::Card => match &manifest.card {
            Some(card) if card.card_interface == crate::cards::INTERFACE => None,
            Some(_) => Some(crate::apps::NotRun::Protocol),
            None => Some(crate::apps::NotRun::Kind),
        },
        ItemKind::Module => crate::apps::program_of(manifest).err(),
        _ => Some(crate::apps::NotRun::Kind),
    }
}

/// The version items are held against: the one this build is on its way to, so that a beta of
/// 1.0.0 takes what works with 1.0.0 ([`crate::this_build`]).
fn this_version() -> Option<Version> {
    env!("CARGO_PKG_VERSION").parse().ok()
}

fn shorten_to(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((i, _)) => text[..i].to_owned(),
        None => text.to_owned(),
    }
}

fn installed_json(record: &Record, catalogue: Option<&Catalogue>, offered: Option<&Version>) -> Json {
    let files: Vec<Json> = record
        .files
        .iter()
        .map(|f| json!({ "path": f.path, "sha256": f.sha256, "as": f.became }))
        .collect();
    let mut v = json!({
        "version": record.version,
        "at": format_rfc3339(record.at),
        "files": files,
        "label": record.label,
    });
    if record.label == "other_source"
        && let Some(source) = &record.source
    {
        v["from"] = json!(source);
    }
    if record.label == "community"
        && let Some(author) = &record.author
    {
        v["author"] = json!(author);
    }
    if let Some(by) = &record.by {
        v["by"] = json!(by);
    }
    if !record.home.is_empty() {
        v["home"] = json!(record.home);
    }
    let version = record.version.parse::<Version>().ok();
    // The catalogue's word now, or the one the home saw and kept.
    let now = match (catalogue, &version) {
        (Some(catalogue), Some(version)) => catalogue
            .withdrawal(&record.id, version)
            .map(|w| w.reason.clone()),
        _ => None,
    };
    if let Some(reason) = now.or_else(|| record.withdrawn.as_ref().map(|seen| seen.reason.clone())) {
        v["withdrawn"] = match reason {
            Some(reason) => json!({ "reason": reason }),
            None => json!({}),
        };
    }
    if let (Some(offered), Some(version)) = (offered, &version)
        && offered > version
        && record.app.as_ref().is_none_or(|a| !a.new_owner)
    {
        v["update"] = json!(offered.as_str());
    }
    v
}

/// An address of a manifest as the page may show it, as a link: an `https`
/// address of at most 500 characters with no blank or control character in
/// it. Nothing checks a manifest's fields but the marketplace's own build, so
/// the home gives the page no other.
fn link(url: &str) -> Option<&str> {
    let ok = url.starts_with("https://")
        && url.len() <= LINK_MAX
        && !url.chars().any(|c| c.is_whitespace() || c.is_control());
    ok.then_some(url)
}

/// A reason as an object: `{"reason": ...}`, empty when there is none.
fn reason_json(reason: Option<&str>) -> Json {
    reason.map_or_else(|| json!({}), |reason| json!({ "reason": reason }))
}

/// An item of the catalogue, or of a link, as this version of HomeSM can use
/// it, under its label.
fn item_json(catalogue: &Catalogue, item: &Item, label: &Label, record: Option<&Record>) -> Json {
    let m = &item.manifest;
    let me = this_version();
    let fits = |v: &ItemVersion| me.as_ref().is_some_and(|me| v.homesm.matches(me));
    let repository = item.repository.as_ref().map(|r| r.name.as_str());
    let block = catalogue.block(&m.id, repository);
    let offered = me
        .as_ref()
        .filter(|_| block.is_none())
        .and_then(|me| catalogue.newest_for(item, me))
        .map(|v| &v.version);
    let versions: Vec<Json> = item
        .versions
        .iter()
        .map(|v| {
            let mut j = json!({
                "version": v.version.as_str(), "homesm": v.homesm.as_str(), "size": v.size, "fits": fits(v),
            });
            if let Some(w) = catalogue.withdrawal(&m.id, &v.version) {
                j["withdrawn"] = reason_json(w.reason.as_deref());
            }
            j
        })
        .collect();
    let why_not = if let Some(why) = not_installed(m) {
        Some(why.word())
    } else if block.is_some() {
        Some("blocked")
    } else if offered.is_none() {
        Some("version")
    } else {
        None
    };
    let mut v = json!({
        "id": m.id,
        "kind": kind_name(m.item),
        "name": shorten_to(&m.name, NAME_MAX),
        "label": label.as_str(),
        "licence": m.licence,
        "versions": versions,
        "installable": why_not.is_none(),
    });
    if let Some(summary) = &m.summary {
        v["summary"] = json!(shorten_to(summary, SUMMARY_MAX));
    }
    match label {
        Label::Community { name, url } => {
            v["author"] = match url {
                Some(url) => json!({ "name": name, "url": url }),
                None => json!({ "name": name }),
            };
        }
        Label::Official => {
            let tested = item.shown_tested_with();
            if !tested.is_empty() {
                v["tested_with"] = json!(tested);
            }
        }
        Label::OtherSource | Label::Unlisted => {}
    }
    if let Some(repository) = repository {
        v["repository"] = json!(repository);
    }
    if let Some(block) = block {
        v["blocked"] = reason_json(block.reason.as_deref());
    }
    if let Some(source) = m.source.as_deref().and_then(link) {
        v["source"] = json!(source);
    }
    if let Some(support) = m.publisher.support.as_deref().and_then(link) {
        v["support"] = json!(support);
    }
    if !m.languages.is_empty() {
        v["languages"] = json!(m.languages);
    }
    if let Some(offered) = offered {
        v["offered"] = json!(offered.as_str());
    }
    if let Some(why) = why_not {
        v["not_installable"] = json!(why);
    }
    if let Some(module) = &m.module {
        v["memory_mib"] = json!(module.memory_mib);
        if let Some(fits) = module.runs_on_smhub {
            v["runs_on_smhub"] = json!(fits);
        }
    }
    if let Some(record) = record {
        v["installed"] = installed_json(record, Some(catalogue), offered);
    }
    v
}

/// An installed item that no catalogue at hand lists: what its record says,
/// so that it can still be removed.
fn unlisted_json(record: &Record, catalogue: Option<&Catalogue>) -> Json {
    let mut v = json!({
        "id": record.id,
        "kind": record.kind,
        "name": record.name,
        "label": record.label,
        "licence": record.licence,
        "versions": [],
        "installable": false,
        "not_installable": "unlisted",
        "installed": installed_json(record, catalogue, None),
    });
    if let Some(app) = &record.app {
        app.shown(record, catalogue, &mut v);
    }
    if record.label == "community"
        && let Some(author) = &record.author
    {
        v["author"] = json!({ "name": author });
    }
    if record.label == "other_source"
        && let Some(source) = &record.source
    {
        v["from"] = json!(source);
    }
    v
}

/// The record of an item for the request's home.
fn record_of<'a>(records: &'a [Record], id: &str, p: &Principal) -> Option<&'a Record> {
    records
        .iter()
        .find(|r| r.id == id && (r.home.is_empty() || r.home == p.home))
}

/// `GET /marketplace` as it is now, with nothing fetched. The caller holds
/// `busy`.
async fn marketplace_json(core: &Arc<Core>, p: &Principal) -> Result<Json, ApiError> {
    let market = &core.market;
    if market.closed {
        let Some(catalogue) = market.brought().await else {
            return Ok(json!({ "state": "demo", "items": [] }));
        };
        let records = records(core).await?;
        let mut v = json!({
            "state": "ready", "issued": time(catalogue.issued),
            "items": listed(core, &catalogue, &market.settings(), &records, p),
        });
        if let Some(read) = lock(&market.state).read {
            v["read"] = json!(format_rfc3339(read));
        }
        return Ok(v);
    }
    let source = market.settings();
    let records = records(core).await?;
    let mine = |r: &&Record| r.home.is_empty() || r.home == p.home;
    let mut v = json!({
        "source": source.catalogue,
        "official_source": source.official,
        "share_app_address": SHARE_APP_ADDRESS,
        "apps": crate::apps::TARGET.is_some(),
    });
    let held = market.held().await;
    let (read, failure) = {
        let s = lock(&market.state);
        (s.read, s.failure.clone())
    };
    v["next_read"] = json!(format_rfc3339(looks::next(core, looks::For::Catalogue)));
    // What the kept catalogue no longer holds is the failure when no read failed since.
    let failure = failure.or_else(|| match &held {
        Err(Some(e)) => Some(Failure {
            at: now_ms(),
            refused: Some(e.code()),
            status: None,
            detail: shorten(&e.to_string()),
        }),
        Err(None) => Some(Failure {
            at: now_ms(),
            refused: None,
            status: None,
            detail: "the catalogue was not read yet".to_owned(),
        }),
        Ok(_) => None,
    });
    if let Some(f) = &failure {
        let mut j = json!({
            "at": format_rfc3339(f.at),
            "why": f.why(),
            "detail": f.detail,
        });
        if let Some(word) = f.refused {
            j["refused"] = json!(word);
        }
        if let Some(status) = f.status {
            j["status"] = json!(status);
        }
        v["failure"] = j;
    }
    match held {
        Ok(catalogue) => {
            v["state"] = json!("ready");
            if let Some(read) = read {
                v["read"] = json!(format_rfc3339(read));
            }
            v["issued"] = json!(time(catalogue.issued));
            v["items"] = json!(listed(core, &catalogue, &source, &records, p));
        }
        Err(_) => {
            v["state"] = json!(if failure.is_some_and(|f| f.refused.is_some()) {
                "refused"
            } else {
                "unreachable"
            });
            v["items"] = records
                .iter()
                .filter(mine)
                .map(|r| with_state(core, unlisted_json(r, None), Some(r)))
                .collect();
        }
    }
    Ok(v)
}

/// The items a catalogue holds, by name, then the installed ones it does not
/// hold (any more).
fn listed(
    core: &Core,
    catalogue: &Catalogue,
    source: &Source,
    records: &[Record],
    p: &Principal,
) -> Vec<Json> {
    // An item this home gives no label is passed over.
    let mut items: Vec<(&Item, Label)> = catalogue
        .items
        .iter()
        .filter_map(|i| listed_as(i, source).map(|label| (i, label)))
        .collect();
    items.sort_by_cached_key(|(i, _)| (i.manifest.name.to_lowercase(), i.manifest.id.clone()));
    let mut list: Vec<Json> = items
        .iter()
        .map(|(i, label)| {
            let record = record_of(records, &i.manifest.id, p);
            with_state(core, item_json(catalogue, i, label, record), record)
        })
        .collect();
    list.extend(
        records
            .iter()
            .filter(|r| r.home.is_empty() || r.home == p.home)
            .filter(|r| !items.iter().any(|(i, _)| i.manifest.id == r.id))
            .map(|r| with_state(core, unlisted_json(r, Some(catalogue)), Some(r))),
    );
    list
}

/// What the home adds to an installed app: its module, and whether the home
/// stopped it.
fn with_state(core: &Core, mut v: Json, record: Option<&Record>) -> Json {
    if let Some(app) = record.and_then(|r| r.app.as_ref()) {
        app.state(core, &mut v["installed"]);
    }
    v
}

// ------------------------------------------------------------------ the described module

fn refused(why: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "item_refused", why)
}

fn in_use(why: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, "in_use", why)
}

fn no_catalogue() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "catalogue_unavailable",
        "no catalogue is held: the last one fetched was refused, or none could be fetched",
    )
}

fn unavailable(why: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "module_unavailable", why)
}

/// What the module for described devices is started for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Runs {
    /// An install or a removal: a module that is off is turned on, and
    /// stays on.
    ForGood,
    /// A look at what an item reaches: a module that is off is started and
    /// not turned on, and [`look_over`] stops it again.
    ForALook,
}

/// Sees that the module for described devices runs, and waits until it has
/// started. Answers whether it was started for this look alone: the caller
/// then stops it when the look is over.
async fn described_runs(core: &Arc<Core>, p: &Principal, runs: Runs) -> Result<bool, ApiError> {
    let enabled = lock(&core.host.mods).get(DESCRIBED).map(|m| m.enabled);
    if core.host.is_running(DESCRIBED) {
        // One that a look started and that is still stopping, or running:
        // an install turns it on for good.
        if runs == Runs::ForGood && enabled == Some(false) {
            crate::api::turn_module(core, DESCRIBED, true, &p.person).await?;
        }
        return Ok(false);
    }
    if core.is_safe_mode() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "safe_mode",
            "leave the safe mode first",
        ));
    }
    // Before it is started: its change of state is then not missed.
    let mut events = core.bus.subscribe();
    match enabled {
        None => return Err(unavailable("this program has no module for described devices")),
        Some(false) if runs == Runs::ForGood => {
            crate::api::turn_module(core, DESCRIBED, true, &p.person).await?;
        }
        // Started, and not turned on: it is off again when the look is over.
        Some(_) => {
            crate::host::Host::start(core, DESCRIBED);
            if let Some(j) = core.host.json(core, DESCRIBED) {
                core.bus.send(Topic::Modules, json!([j]));
            }
        }
    }
    let started = async {
        while !core.host.is_running(DESCRIBED) {
            // Every change of a module's state is told on the bus.
            loop {
                match events.recv().await {
                    Ok(e) if matches!(e.topic, Topic::Modules) => break,
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => break,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                }
            }
        }
    };
    let _ = tokio::time::timeout(MODULE_WAIT, started).await;
    if core.host.is_running(DESCRIBED) {
        Ok(enabled == Some(false) && runs == Runs::ForALook)
    } else {
        Err(unavailable("the module for described devices did not start"))
    }
}

/// Ends a look that started the module for described devices: the module
/// is stopped and waited for, and is as it was before the look, off. The
/// conversation kept for looks went with it.
async fn look_over(core: &Arc<Core>) {
    *lock(&core.market.checker) = None;
    *lock(&core.market.sharer) = None;
    let mut events = core.bus.subscribe();
    crate::host::Host::stop(core, DESCRIBED).await;
    let stopped = async {
        while core.host.is_running(DESCRIBED) {
            match events.recv().await {
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            }
        }
    };
    let _ = tokio::time::timeout(MODULE_WAIT, stopped).await;
    if let Some(j) = core.host.json(core, DESCRIBED) {
        core.bus.send(Topic::Modules, json!([j]));
    }
}

/// A step of the module's `describe` conversation: the conversation's id
/// and the step.
async fn step(core: &Arc<Core>, flow: Option<&str>, input: Json) -> Result<(String, Json), ApiError> {
    let answer = match flow {
        None => {
            core.host
                .setup_call(DESCRIBED, method::SETUP_START, json!({ "flow": "describe" }))
                .await
        }
        Some(flow) => {
            core.host
                .setup_call(
                    DESCRIBED,
                    method::SETUP_STEP,
                    json!({ "flow_id": flow, "input": input }),
                )
                .await
        }
    }
    .map_err(ApiError::module)?;
    let id = answer["flow_id"]
        .as_str()
        .or(flow)
        .ok_or_else(|| unavailable("the module for described devices answered no conversation"))?
        .to_owned();
    Ok((id, answer["step"].clone()))
}

fn has_choice(step: &Json, id: &str) -> bool {
    step["choices"]
        .as_array()
        .is_some_and(|c| c.iter().any(|c| c["id"] == id))
}

/// The module's words of a step, for the log and a technical reader.
fn words(step: &Json) -> String {
    let title = step["title"].as_str().unwrap_or_default();
    match step["text"].as_str() {
        Some(text) if !text.trim().is_empty() => shorten(&format!("{title}: {}", text.trim())),
        _ => shorten(title),
    }
}

/// The conversations one request has with the module for described devices.
///
/// The module keeps 8 conversations, those a person has open in the
/// description editor among them, and drops the oldest for a ninth; a
/// conversation ends only when it saved or removed a description. So a
/// request has one conversation at a time, whatever the number of
/// descriptions, and each ends before the next starts: the one that only
/// read the list is the one the next step goes on in. One stays open, until
/// the module closes it after 10 minutes without an answer, only where a
/// request leaves a description as it found it: when it is refused half-way
/// (a description that is refused, in use, or changed by a person), and for
/// a description a person changed or removed by hand.
struct Talk<'a> {
    core: &'a Arc<Core>,
    /// A conversation at its first step, the list of descriptions, in which
    /// nothing was chosen yet.
    listed: Option<(String, Json)>,
}

impl<'a> Talk<'a> {
    fn new(core: &'a Arc<Core>) -> Talk<'a> {
        Talk { core, listed: None }
    }

    /// The conversation at its list: the one that waits there, or a new one.
    async fn at_list(&mut self) -> Result<(String, Json), ApiError> {
        match self.listed.take() {
            Some(listed) => Ok(listed),
            None => step(self.core, None, Json::Null).await,
        }
    }

    /// Whether the module keeps a description with this id in the home.
    async fn keeps(&mut self, id: &str) -> Result<bool, ApiError> {
        let (flow, list) = self.at_list().await?;
        let kept = kept_choice(&list, id).is_some();
        self.listed = Some((flow, list));
        Ok(kept)
    }

    /// A conversation at the form of a description: the one with this id
    /// that the module keeps in the home, else a new one. Answers the
    /// conversation, and the text of the one that is kept.
    async fn open(&mut self, id: &str) -> Result<(String, Option<String>), ApiError> {
        let (flow, list) = self.at_list().await?;
        let kept = kept_choice(&list, id);
        let origin = kept.as_deref().unwrap_or("new");
        let (flow, form) = step(self.core, Some(&flow), json!({ "choice": origin })).await?;
        if form["kind"] != "form" {
            return Err(unavailable(words(&form)));
        }
        if kept.is_none() {
            return Ok((flow, None));
        }
        match form["form"]["properties"]["document"]["default"].as_str() {
            Some(text) => Ok((flow, Some(text.to_owned()))),
            None => Err(unavailable(format!(
                "the module for described devices gave no text of the description {id}"
            ))),
        }
    }
}

/// The choice of the module's list for a description it keeps in the home:
/// `market:<id>` for one the marketplace installed and nobody changed since,
/// `own:<id>` for the home's own.
fn kept_choice(list: &Json, id: &str) -> Option<String> {
    [format!("market:{id}"), format!("own:{id}")]
        .into_iter()
        .find(|choice| has_choice(list, choice))
}

/// The rows of the module's checked step that are no lines of a reach: how
/// many devices use a description with this id now, and that the id is one
/// the program builds in.
const DEVICES_ROW: &str = "devices";
const BUILT_IN_ROW: &str = "built_in";

/// What the module said of a description it checked.
#[derive(Debug, Clone, Default)]
struct Checked {
    /// What it reaches: the rows of the checked step's table, each a `what`
    /// and a `name`, in a fixed order.
    reach: Vec<ReachLine>,
    /// How many devices use a description with its id now: saving it runs
    /// them with it at once.
    devices: u64,
    /// Its id is that of a description built into the program.
    built_in: bool,
}

fn checked_of(step: &Json) -> Checked {
    let rows = || {
        step["table"]["rows"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| {
                let header = row["header"]["text"].as_str().filter(|h| !h.is_empty());
                let detail = row["detail"]["text"].as_str().filter(|d| !d.is_empty());
                Some((
                    row["what"]["text"].as_str()?,
                    row["name"]["text"].as_str()?,
                    header,
                    detail,
                ))
            })
    };
    let mut reach: Vec<ReachLine> = rows()
        .filter(|(what, ..)| ![DEVICES_ROW, BUILT_IN_ROW].contains(what))
        .map(|(what, name, header, detail)| ReachLine {
            what: shorten_to(what, 40),
            name: shorten_to(name, REACH_NAME_MAX),
            header: header
                .filter(|_| what == "secret_header")
                .map(|h| shorten_to(h, 64)),
            detail: detail
                .filter(|_| what == "looks_for")
                .map(|d| shorten_to(d, REACH_NAME_MAX)),
        })
        .take(REACH_MAX)
        .collect();
    reach.sort();
    reach.dedup();
    Checked {
        reach,
        devices: rows()
            .find(|(what, ..)| *what == DEVICES_ROW)
            .and_then(|(_, n, ..)| n.parse().ok())
            .unwrap_or(0),
        built_in: rows().any(|(what, ..)| what == BUILT_IN_ROW),
    }
}

/// Only an item of HomeSM's own takes the place of a description built into
/// the program: the devices a person added with the built-in one would run
/// with the item's at once, with the settings and the password kept for
/// them.
fn built_in_kept(id: &str) -> ApiError {
    ApiError::conflict(format!(
        "the description {id} is built into HomeSM, and devices added with it would use this item's instead: \
         only an Official item replaces a built-in description"
    ))
}

/// Has the module check a description, in a conversation at a form, as it
/// checks one a person imports and by the rules for a description from the
/// marketplace (`marketplace: true`), and answers what the description
/// reaches. The conversation is then at its checked step. A refusal carries
/// the code of the first problem the module found, from the first row of
/// its error step's table, and the item's file (`file`, empty when the text
/// is not an item's).
async fn check(core: &Arc<Core>, flow: &str, file: &str, id: &str, text: &str) -> Result<Checked, ApiError> {
    let (_, answer) = step(core, Some(flow), json!({ "document": text, "marketplace": true })).await?;
    if answer["kind"] == "choice" && has_choice(&answer, "save") {
        Ok(checked_of(&answer))
    } else {
        let mut e = refused(format!(
            "the description {id} was refused by the module for described devices: {}",
            words(&answer)
        ));
        let row = &answer["table"]["rows"][0];
        let cell = |column: &str| row[column]["text"].as_str();
        let code = cell("code").filter(|c| {
            (1..=40).contains(&c.len()) && c.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
        });
        if let Some(code) = code
            && !file.is_empty()
        {
            let mut refusal = json!({ "code": code, "file": shorten_to(file, 255) });
            // A value the rule of how a value is written refuses: its line,
            // field and the name of the rule's sentence.
            if let Some(sentence) =
                cell("sentence").filter(|s| matches!(*s, "quotes" | "digits" | "property" | "text"))
            {
                refusal["sentence"] = json!(sentence);
                if let Some(line) = cell("line")
                    .and_then(|l| l.parse::<u32>().ok())
                    .filter(|l| *l >= 1)
                {
                    refusal["line"] = json!(line);
                }
                if let Some(at) = cell("at").filter(|a| !a.is_empty()) {
                    refusal["at"] = json!(shorten_to(at, 1000));
                }
            }
            e.more().refusal = Some(refusal);
        }
        Err(e)
    }
}

/// Back from the checked step to the form, with nothing saved.
async fn back(core: &Arc<Core>, flow: &str) -> Result<(), ApiError> {
    let (_, answer) = step(core, Some(flow), json!({ "choice": "edit" })).await?;
    if answer["kind"] == "form" {
        Ok(())
    } else {
        Err(unavailable(words(&answer)))
    }
}

/// Checks and saves a description in a conversation at a form, which ends
/// with it; the module keeps it marked as the marketplace's. Refused when
/// devices that use the description could not run with this one (`in_use`),
/// and when the module cannot keep it (`conflict`, with the module's words:
/// its own limit of descriptions, or a file it could not write).
async fn save_in(core: &Arc<Core>, flow: &str, file: &str, id: &str, text: &str) -> Result<(), ApiError> {
    check(core, flow, file, id, text).await?;
    let (_, answer) = step(core, Some(flow), json!({ "choice": "save" })).await?;
    match answer["kind"].as_str() {
        Some("done") => Ok(()),
        Some("choice") => Err(in_use(words(&answer))),
        _ => Err(ApiError::conflict(words(&answer))),
    }
}

/// Removes the description a conversation at a form was opened for, which
/// ends with it. Refused while devices use it and no built-in description
/// stands behind it.
async fn remove_in(core: &Arc<Core>, flow: &str, text: &str) -> Result<(), ApiError> {
    let (_, answer) = step(core, Some(flow), json!({ "document": text, "remove": true })).await?;
    match answer["kind"].as_str() {
        Some("done") => Ok(()),
        Some("choice") => Err(in_use(words(&answer))),
        _ => Err(ApiError::conflict(words(&answer))),
    }
}

/// What became of a description an item installed, when it was to go.
enum Gone {
    /// The module removed it: its text, to put it back with.
    Removed(String),
    /// A person removed it by hand already.
    Already,
    /// A person changed it since it was installed: it is theirs, and stays.
    Changed,
}

/// Removes a description an item installed, while it is still what the item
/// put there.
async fn remove_installed(
    core: &Arc<Core>,
    talk: &mut Talk<'_>,
    file: &RecordFile,
) -> Result<Gone, ApiError> {
    if !talk.keeps(&file.became).await? {
        return Ok(Gone::Already);
    }
    let (flow, now) = talk.open(&file.became).await?;
    let Some(now) = now else {
        return Ok(Gone::Already);
    };
    if description_digest(&now) != file.kept {
        return Ok(Gone::Changed);
    }
    remove_in(core, &flow, &now).await?;
    Ok(Gone::Removed(now))
}

/// Undoes what a request did to descriptions before it was refused: each is
/// as it was before, saved again with its text, or removed when there was
/// none.
async fn take_back(core: &Arc<Core>, talk: &mut Talk<'_>, done: &[(&str, Option<String>)]) {
    for (id, was) in done.iter().rev() {
        let undone: Result<(), ApiError> = async {
            match was {
                Some(text) => {
                    let (flow, _) = talk.open(id).await?;
                    save_in(core, &flow, "", id, text).await
                }
                None if talk.keeps(id).await? => match talk.open(id).await? {
                    (flow, Some(now)) => remove_in(core, &flow, &now).await,
                    (_, None) => Ok(()),
                },
                None => Ok(()),
            }
        }
        .await;
        if let Err(e) = undone {
            tracing::warn!(
                "the description {id} could not be put back as it was: {}",
                e.message
            );
        }
    }
}

/// A description's maker and model as "Add a device" lists them: without
/// control characters, cut to the length of a module's brand. None when the
/// description names neither.
fn description_brand(text: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct Head {
        #[serde(default)]
        maker: String,
        #[serde(default)]
        model: String,
    }
    let head: Head = serde_saphyr::from_str(text).ok()?;
    let brand: String = format!("{} {}", head.maker.trim(), head.model.trim())
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    let brand = shorten_to(brand.trim(), BRAND_MAX);
    (!brand.is_empty()).then_some(brand)
}

/// Reads the makers and models of the installed descriptions from the
/// records, for "Add a device", and tells the UI when the list changed.
///
/// A brand stands in that list beside the program's own, so one of an item
/// that is not Official is passed over when it reads as the project's own
/// or as a promise of testing (`homesm_lists::reads_as_reserved`): the
/// description stays installed and is found in the module's own list.
async fn refresh_brands(core: &Arc<Core>) {
    let mut brands: Vec<Brand> = records(core)
        .await
        .unwrap_or_default()
        .iter()
        .filter(|r| r.kind == "device_descriptions")
        .flat_map(|r| {
            r.files.iter().filter_map(|f| {
                let brand = f.brand.clone()?;
                (r.label == "official" || !homesm_lists::reads_as_reserved(&brand)).then(|| Brand {
                    brand,
                    description: f.became.clone(),
                    label: r.label.clone(),
                    author: r.author.clone().filter(|_| r.label == "community"),
                    from: r.source.clone().filter(|_| r.label == "other_source"),
                })
            })
        })
        .collect();
    brands.sort_by_key(|b| (b.brand.to_lowercase(), b.description.clone()));
    brands.dedup_by(|a, b| a.brand == b.brand);
    brands.truncate(BRANDS_MAX);
    let changed = {
        let mut held = lock(&core.market.brands);
        let changed = *held != brands;
        *held = brands;
        changed
    };
    if changed && let Some(j) = core.host.json(core, DESCRIBED) {
        core.bus.send(Topic::Modules, json!([j]));
    }
}

/// Reads the makers and models of the home's own descriptions from the list
/// of the module's `describe` conversation (its choices `own:<id>`, each
/// titled with the maker and model), for "Add a device", and tells the UI
/// when the list changed. Asked when the module starts and after one of its
/// conversations ended; the conversation kept for sharing is the one asked
/// (`{"list": true}` at its list, which leaves it there), a new one when it
/// is gone. Nothing changes when the module does not run or does not
/// answer.
pub async fn refresh_own_brands(core: Arc<Core>) {
    if !core.host.is_running(DESCRIBED) {
        return;
    }
    let mut kept = lock(&core.market.sharer).take();
    let listed = loop {
        let reused = kept.is_some();
        let flow = match kept.take() {
            Some(flow) => flow,
            None => match step(&core, None, Json::Null).await {
                Ok((flow, _)) => flow,
                Err(_) => return,
            },
        };
        match step(&core, Some(&flow), json!({ "list": true })).await {
            Ok((_, answer)) if answer["kind"] == "choice" => {
                *lock(&core.market.sharer) = Some(flow);
                break answer;
            }
            // The conversation that was kept is gone or elsewhere: once
            // more in a new one.
            _ if reused => {}
            _ => return,
        }
    };
    let mut own: Vec<OwnBrand> = listed["choices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let description = c["id"].as_str()?.strip_prefix("own:")?.to_owned();
            let brand: String = c["title"].as_str()?.chars().filter(|c| !c.is_control()).collect();
            let brand = shorten_to(brand.trim(), BRAND_MAX);
            (!brand.is_empty() && !description.is_empty()).then_some(OwnBrand { brand, description })
        })
        .collect();
    own.sort_by_key(|b| (b.brand.to_lowercase(), b.description.clone()));
    own.dedup_by(|a, b| a.brand == b.brand);
    own.truncate(BRANDS_MAX);
    let changed = {
        let mut held = lock(&core.market.own);
        let changed = *held != own;
        *held = own;
        changed
    };
    if changed && let Some(j) = core.host.json(&core, DESCRIBED) {
        core.bus.send(Topic::Modules, json!([j]));
    }
}

fn reach_changed(ids: &[&str]) -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "reach_changed",
        format!(
            "this version changes what the item reaches, or where a password goes, for {}: it is installed \
             only when the request confirms it (confirm_reach)",
            ids.join(", ")
        ),
    )
}

/// The id a device description gives itself.
fn description_id(text: &str) -> Result<String, String> {
    #[derive(Deserialize)]
    struct Head {
        id: String,
    }
    let head: Head = serde_saphyr::from_str(text).map_err(|e| e.to_string())?;
    let ok = !head.id.is_empty()
        && head.id.len() <= 100
        && head
            .id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'.');
    if ok {
        Ok(head.id)
    } else {
        Err(format!("{:?} is not a description's id", head.id))
    }
}

// ------------------------------------------------------------------ installing

/// The descriptions of an item's file, each with its id and its text.
fn description_texts(files: &[package::File]) -> Result<Vec<(&package::File, String, &str)>, ApiError> {
    let mut texts: Vec<(&package::File, String, &str)> = Vec::new();
    for file in files {
        if !file.path.ends_with(DESCRIPTION_SUFFIX) || file.data.len() > DESCRIPTION_BYTES {
            return Err(refused(format!(
                "{:?} is not a device description: such a file ends with .device.yaml and is at most 256 KiB",
                file.path
            )));
        }
        let text =
            std::str::from_utf8(&file.data).map_err(|_| refused(format!("{:?} is not text", file.path)))?;
        let id = description_id(text).map_err(|e| refused(format!("{:?}: {e}", file.path)))?;
        if texts.iter().any(|(_, other, _)| *other == id) {
            return Err(refused(format!("the item describes {id} twice")));
        }
        texts.push((file, id, text));
    }
    if texts.is_empty() {
        return Err(refused("the item holds no device description"));
    }
    Ok(texts)
}

/// Has the module check the descriptions of an item's file without saving
/// one, and answers what each reaches. One conversation is kept at its form
/// between such checks, so that looking at items does not use up the
/// module's conversations; a refused description leaves it at the module's
/// answer, and the next check starts another.
async fn checked_reaches(
    core: &Arc<Core>,
    texts: &[(&package::File, String, &str)],
) -> Result<Vec<Checked>, ApiError> {
    let mut kept = lock(&core.market.checker).take();
    loop {
        let reused = kept.is_some();
        let flow = match kept.take() {
            Some(flow) => flow,
            None => {
                let (flow, _) = step(core, None, Json::Null).await?;
                let (flow, form) = step(core, Some(&flow), json!({ "choice": "new" })).await?;
                if form["kind"] != "form" {
                    return Err(unavailable(words(&form)));
                }
                flow
            }
        };
        let mut reaches = Vec::with_capacity(texts.len());
        let mut failed = None;
        for (file, id, text) in texts {
            let checked = match check(core, &flow, &file.path, id, text).await {
                Ok(reach) => back(core, &flow).await.map(|()| reach),
                Err(e) => Err(e),
            };
            match checked {
                Ok(reach) => reaches.push(reach),
                Err(e) => {
                    failed = Some(e);
                    break;
                }
            }
        }
        match failed {
            None => {
                *lock(&core.market.checker) = Some(flow);
                return Ok(reaches);
            }
            // The conversation that was kept is gone, or not at its form:
            // once more in a new one.
            Some(e) if reused && e.code != "item_refused" => drop(e),
            Some(e) => return Err(e),
        }
    }
}

/// Puts the descriptions of an item in place of those of the version that
/// is installed. When one is refused, those saved before it are taken back.
/// A version whose descriptions reach something else than the installed
/// one's is refused (`reach_changed`) unless `confirm_reach` says that the
/// person was told. A description with the id of a built-in one is refused
/// unless the item is Official.
#[allow(clippy::too_many_arguments)]
async fn install_descriptions(
    core: &Arc<Core>,
    p: &Principal,
    files: &[package::File],
    before: Option<&Record>,
    records: &[Record],
    item: &str,
    confirm_reach: bool,
    official: bool,
) -> Result<Vec<RecordFile>, ApiError> {
    let texts = description_texts(files)?;
    for (_, id, _) in &texts {
        // Another item's description is not replaced.
        if let Some(other) = records.iter().find(|r| {
            r.id != item && r.kind == "device_descriptions" && r.files.iter().any(|f| f.became == *id)
        }) {
            return Err(ApiError::conflict(format!(
                "the description {id} was installed by {}",
                other.id
            )));
        }
    }
    let Some((_, first, _)) = texts.first() else {
        return Err(refused("the item holds no device description"));
    };
    described_runs(core, p, Runs::ForGood).await?;
    let recorded = |id: &str| before.and_then(|r| r.files.iter().find(|f| f.became == id));
    let kept_already = |id: &str| {
        ApiError::conflict(format!(
            "a description {id} is kept already, which this item did not install"
        ))
    };
    let mut talk = Talk::new(core);
    // A description the home keeps as its own under an id this item never
    // installed is not replaced.
    for (_, id, _) in &texts {
        if recorded(id).is_none() && talk.keeps(id).await? {
            return Err(kept_already(id));
        }
    }
    // One conversation checks every description, and nothing is saved.
    let (flow, was) = talk.open(first).await?;
    let mut reaches = Vec::with_capacity(texts.len());
    for (file, id, text) in &texts {
        let checked = check(core, &flow, &file.path, id, text).await?;
        back(core, &flow).await?;
        if checked.built_in && !official {
            return Err(built_in_kept(id));
        }
        reaches.push(checked.reach);
    }
    // An update that changes an address, or where a password goes, says so
    // before it is installed: without the request's word nothing is saved.
    if before.is_some() && !confirm_reach {
        let changed: Vec<&str> = texts
            .iter()
            .zip(&reaches)
            .filter(|((_, id, _), reach)| recorded(id).is_none_or(|f| f.reach != **reach))
            .map(|((_, id, _), _)| id.as_str())
            .collect();
        if !changed.is_empty() {
            return Err(reach_changed(&changed));
        }
    }
    // Then each is saved, the first in the conversation that checked and
    // every other in one of its own, which the save ends. One that a person
    // changed since this item installed it is theirs, and is not replaced.
    let mut opened = Some((flow, was));
    let mut saved: Vec<(&str, Option<String>)> = Vec::new();
    for (file, id, text) in &texts {
        let put: Result<Option<String>, ApiError> = async {
            let (flow, was) = match opened.take() {
                Some(opened) => opened,
                None => talk.open(id).await?,
            };
            let now = was.as_deref().map(description_digest);
            match standing(now.as_deref(), recorded(id)) {
                Standing::Own => return Err(kept_already(id)),
                Standing::Changed => return Err(changed_since("description", id)),
                Standing::Free | Standing::Installed => {}
            }
            save_in(core, &flow, &file.path, id, text).await?;
            Ok(was)
        }
        .await;
        match put {
            Ok(was) => saved.push((id.as_str(), was)),
            Err(e) => {
                take_back(core, &mut talk, &saved).await;
                if e.code == "changed_since"
                    && let Some(before) = before
                {
                    disown(core, before, &[id.as_str()], &p.person).await?;
                }
                return Err(e);
            }
        }
    }
    let mut out: Vec<RecordFile> = texts
        .iter()
        .zip(reaches)
        .map(|((file, id, text), reach)| RecordFile {
            path: file.path.clone(),
            sha256: file.sha256.clone(),
            kept: description_digest(text),
            became: id.clone(),
            brand: description_brand(text),
            reach,
        })
        .collect();
    // What the version before installed and this one no longer holds goes;
    // one that devices still use stays, and stays in the record; one that a
    // person changed stays as the home's own, and leaves the record.
    if let Some(before) = before {
        for old in &before.files {
            if out.iter().any(|f| f.became == old.became) {
                continue;
            }
            match remove_installed(core, &mut talk, old).await {
                Ok(Gone::Removed(_) | Gone::Already) => {}
                Ok(Gone::Changed) => tracing::info!(
                    "the description {} of {item} {} was changed in the home: it stays, as the home's own",
                    old.became,
                    before.version
                ),
                Err(e) => {
                    tracing::info!(
                        "the description {} of {item} {} stays: {}",
                        old.became,
                        before.version,
                        e.message
                    );
                    out.push(old.clone());
                }
            }
        }
    }
    Ok(out)
}

/// Puts an item's recipe in the request's home, as `POST` and `PUT
/// /automation/recipes` do.
async fn install_recipe(
    core: &Arc<Core>,
    p: &Principal,
    files: &[package::File],
    before: Option<&Record>,
) -> Result<Vec<RecordFile>, ApiError> {
    let [file] = files else {
        return Err(refused("a recipe item holds one file, the recipe"));
    };
    let doc: Json = serde_json::from_slice(&file.data)
        .map_err(|e| refused(format!("{:?} is not a recipe: {e}", file.path)))?;
    let Some(id) = doc["id"].as_str().map(str::to_owned) else {
        return Err(refused(format!("{:?} is not a recipe: it has no id", file.path)));
    };
    // What stands under the recipe's id: replaced only while it is what
    // this item put there.
    let recorded = before.and_then(|r| r.files.iter().find(|f| f.became == id));
    let now = stored_recipe(core, &p.home, &id).await?;
    match standing(now.as_deref().map(recipe_digest).as_deref(), recorded) {
        Standing::Own => {
            return Err(ApiError::conflict(format!(
                "a recipe {id} is kept already, which this item did not install"
            )));
        }
        Standing::Changed => {
            if let Some(before) = before {
                disown(core, before, &[id.as_str()], &p.person).await?;
            }
            return Err(changed_since("recipe", &id));
        }
        Standing::Free | Standing::Installed => {}
    }
    crate::automation::save(
        core,
        p,
        DocKind::Recipe,
        doc,
        now.is_some().then_some(id.as_str()),
    )
    .await
    .map_err(|e| match &e.problems {
        // The rules' own check, in the marketplace's words.
        Some(problems) => refused(format!(
            "{:?} is not a recipe this version takes: {problems}",
            file.path
        )),
        None => e,
    })?;
    let kept = stored_recipe(core, &p.home, &id)
        .await?
        .map(|stored| recipe_digest(&stored))
        .ok_or_else(|| ApiError::internal(format!("the recipe {id} was saved and is not stored")))?;
    let mut out = vec![RecordFile {
        path: file.path.clone(),
        sha256: file.sha256.clone(),
        kept,
        became: id.clone(),
        brand: None,
        reach: Vec::new(),
    }];
    // A recipe the version before installed under another id goes; one that
    // rules were made from stays, and stays in the record; one that a person
    // changed stays as the home's own, and leaves the record.
    if let Some(before) = before {
        for old in before.files.iter().filter(|f| f.became != id) {
            let now = stored_recipe(core, &p.home, &old.became).await?;
            match standing(now.as_deref().map(recipe_digest).as_deref(), Some(old)) {
                Standing::Free => {}
                Standing::Installed => {
                    if let Err(e) =
                        crate::automation::delete_document(core, p, DocKind::Recipe, &old.became).await
                    {
                        tracing::info!("the recipe {} stays: {}", old.became, e.message);
                        out.push(old.clone());
                    }
                }
                Standing::Own | Standing::Changed => tracing::info!(
                    "the recipe {} was changed in the home: it stays, as the home's own",
                    old.became
                ),
            }
        }
    }
    Ok(out)
}

/// A version of an item as a request may install it: the catalogue's entry,
/// the label it is shown under, and what is installed of the item.
struct Wanted<'a> {
    item: &'a Item,
    label: Label,
    entry: &'a ItemVersion,
    kind: &'static str,
    home: String,
}

/// Finds the version a request names, and refuses what cannot be installed
/// before anything is fetched.
fn wanted<'a>(
    core: &Arc<Core>,
    p: &Principal,
    catalogue: &'a Catalogue,
    id: &str,
    version: &str,
) -> Result<Wanted<'a>, ApiError> {
    let item = catalogue.item(id).ok_or_else(|| ApiError::not_found("item"))?;
    // An item this home gives no label is not listed, and not installed.
    let label = listed_as(item, &core.market.settings()).ok_or_else(|| ApiError::not_found("item"))?;
    let not_installable =
        |why: String| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "not_installable", why);
    if let Some(why) = not_installed(&item.manifest) {
        return Err(not_installable(match why {
            crate::apps::NotRun::Kind => format!(
                "this version of HomeSM installs no item of the kind {}",
                kind_name(item.manifest.item)
            ),
            why => format!("{id} cannot be installed: {why}"),
        }));
    }
    let wanted: Version = version
        .parse()
        .map_err(|_| ApiError::invalid("/version", "a version such as 1.0.0"))?;
    let entry = item
        .versions
        .iter()
        .find(|v| v.version == wanted)
        .ok_or_else(|| not_installable(format!("{id} lists no version {version}")))?;
    let kind = kind_name(item.manifest.item);
    Ok(Wanted {
        item,
        label,
        entry,
        kind,
        home: home_of(kind, p),
    })
}

/// Refuses a version that is not installed whatever its file holds: one
/// that was withdrawn, or of an item that is blocked, that does not work with
/// this version of HomeSM, or that is larger than this version installs.
fn installable(catalogue: &Catalogue, item: &Item, entry: &ItemVersion) -> Result<(), ApiError> {
    let id = item.manifest.id.as_str();
    let not_installable =
        |why: String| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "not_installable", why);
    // The version as the catalogue writes it, whatever way the request wrote it.
    let version = entry.version.as_str();
    if let Some(b) = catalogue.block(id, item.repository.as_ref().map(|r| r.name.as_str())) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "withdrawn",
            format!(
                "{id} is blocked: {}",
                b.reason.as_deref().unwrap_or("no reason given")
            ),
        ));
    }
    if let Some(w) = catalogue.withdrawal(id, &entry.version) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "withdrawn",
            format!(
                "{id} {version} was withdrawn: {}",
                w.reason.as_deref().unwrap_or("no reason given")
            ),
        ));
    }
    if !this_version().is_some_and(|me| entry.homesm.matches(&me)) {
        return Err(not_installable(format!(
            "{id} {version} works with homesm {}, and this is {}",
            entry.homesm.as_str(),
            env!("CARGO_PKG_VERSION")
        )));
    }
    let most = if item.manifest.item == ItemKind::Module {
        crate::apps::FILE_BYTES
    } else {
        ITEM_BYTES
    };
    if entry.size > most {
        return Err(not_installable(format!(
            "{id} {version} is larger than the {} MiB this version of HomeSM installs",
            most / (1024 * 1024)
        )));
    }
    Ok(())
}

/// Fetches a version's file from the address the catalogue gives, and
/// answers nothing of it unless it is the file the catalogue names: its
/// SHA-256, its size, an item's file, and the manifest of that item and
/// version.
async fn fetch_item(core: &Arc<Core>, id: &str, w: &Wanted<'_>) -> Result<package::Package, ApiError> {
    let (item, entry) = (w.item, w.entry);
    let version = entry.version.as_str();
    let source = core.market.settings();
    // An app's file is a release on GitHub, which sends the download on to
    // a host of its files.
    let hosts = if item.manifest.item == ItemKind::Module {
        source.github_files
    } else {
        Vec::new()
    };
    let client = Client::with_extra_roots(hosts, source.roots);
    let limit = usize::try_from(entry.size).unwrap_or(usize::MAX);
    let mut request = Request::get(entry.url.clone(), limit).timeout(ITEM_TIMEOUT);
    request.accept = "*/*";
    let fetched = |why: String| ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "service_unavailable", why);
    let body = match client.send(&request).await {
        Ok(answer) if answer.status == 200 => answer.body,
        // The file is gone from its host: the list held is older than what
        // is published. The caller reads it again ([`with_a_fresh_list`]).
        Ok(answer) if answer.status == 404 || answer.status == 410 => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                ITEM_GONE,
                format!("the item's host answered HTTP {}", answer.status),
            ));
        }
        Ok(answer) => {
            return Err(fetched(format!(
                "the item's host answered HTTP {}",
                answer.status
            )));
        }
        Err(e) => return Err(fetched(e)),
    };
    let size = u64::try_from(body.len()).unwrap_or(u64::MAX);
    if !entry.is(&package::sha256(&body), size) {
        return Err(refused(
            "the file fetched is not the one the catalogue names: its SHA-256 or its size differs",
        ));
    }
    let opened = package::open(&body).map_err(refused)?;
    let manifest = &opened.manifest;
    if manifest.id != id || manifest.version != entry.version || manifest.item != item.manifest.item {
        return Err(refused(format!(
            "the file's manifest is of {} {} ({}), not of {id} {version} ({})",
            manifest.id,
            manifest.version,
            kind_name(manifest.item),
            w.kind
        )));
    }
    // The newest version's manifest is in the catalogue: the file's own
    // names the same files. An app's says the same in every member.
    if entry.version == item.manifest.version {
        if item.manifest.item == ItemKind::Module && *manifest != item.manifest {
            return Err(refused(
                "the file's manifest is not the one the list and the release name for this version",
            ));
        }
        let listed = |m: &Manifest| -> Vec<(String, String)> {
            let mut files: Vec<_> = m
                .files
                .iter()
                .map(|f| (f.path.clone(), f.sha256.clone()))
                .collect();
            files.sort();
            files
        };
        if listed(manifest) != listed(&item.manifest) {
            return Err(refused(
                "the file's manifest lists other files than the catalogue's manifest of this version",
            ));
        }
    }
    Ok(opened)
}

/// The code of a refusal inside this file: the item's file is gone from the
/// address the catalogue held gives. No answer carries it.
const ITEM_GONE: &str = "item_gone";

/// Carries an install or a look to its answer. When the item's file is gone
/// from its host, the catalogue held is older than what is published: it is
/// read again, once, and the answer says so (`catalogue_changed`), so that
/// the page shows the list as it is now. The caller holds `busy`.
async fn with_a_fresh_list<T>(
    core: &Arc<Core>,
    work: impl Future<Output = Result<T, ApiError>>,
) -> Result<T, ApiError> {
    match work.await {
        Err(e) if e.code == ITEM_GONE => {
            Market::fetch(core).await;
            warn_withdrawn(core).await;
            Err(ApiError::new(
                StatusCode::CONFLICT,
                "catalogue_changed",
                format!(
                    "{}: the list held was older than what is published, and has been read again",
                    e.message
                ),
            ))
        }
        other => other,
    }
}

/// The file the person was shown is the one the catalogue names now.
fn shown_is(entry: &ItemVersion, shown: Option<&str>) -> Result<(), ApiError> {
    match shown {
        Some(sha256) if !sha256.eq_ignore_ascii_case(&entry.sha256) => Err(ApiError::new(
            StatusCode::CONFLICT,
            "item_changed",
            "the catalogue names another file for this version than the one that was shown: nothing is installed \
             until the item was looked at again",
        )),
        _ => Ok(()),
    }
}

/// Says what a version of an item reaches, before it is installed (`POST
/// /marketplace/items/{id}/preview`): its file is fetched and checked as an
/// install checks it, and nothing is saved. A module for described devices
/// that was off is started for the look and stopped after it. The caller
/// holds `busy`.
async fn preview(core: &Arc<Core>, p: &Principal, id: &str, version: &str) -> Result<Json, ApiError> {
    let catalogue = core.market.held().await.map_err(|_| no_catalogue())?;
    let w = wanted(core, p, &catalogue, id, version)?;
    installable(&catalogue, w.item, w.entry)?;
    let opened = fetch_item(core, id, &w).await?;
    let all = records(core).await?;
    let before = all.iter().find(|r| r.id == id && r.home == w.home);
    if w.item.manifest.item == ItemKind::Module {
        app::same_owner(core, before, w.item.repository.as_ref()).await?;
        return app::preview(w.entry, &opened, before);
    }
    let mut descriptions = Vec::new();
    let mut any_changed = false;
    if w.item.manifest.item == ItemKind::DeviceDescriptions {
        let texts = description_texts(&opened.files)?;
        let for_this_look = described_runs(core, p, Runs::ForALook).await?;
        let checked = checked_reaches(core, &texts).await;
        if for_this_look {
            look_over(core).await;
        }
        for ((_, described, _), checked) in texts.iter().zip(checked?) {
            if checked.built_in && w.label != Label::Official {
                return Err(built_in_kept(described));
            }
            let reach = checked.reach;
            let mut j = json!({ "id": described, "reach": reach });
            // An Official item over a built-in description: the devices
            // added with the built-in one use the item's from then on.
            if checked.built_in {
                j["replaces_built_in"] = json!(true);
            }
            if checked.devices > 0 {
                j["devices"] = json!(checked.devices);
            }
            if let Some(before) = before {
                let was = before.files.iter().find(|f| f.became == *described);
                let changed = was.is_none_or(|f| f.reach != reach);
                any_changed |= changed;
                j["changed"] = json!(changed);
                if let Some(was) = was.filter(|_| changed) {
                    j["was"] = json!(was.reach);
                }
            }
            descriptions.push(j);
        }
    }
    let mut v = json!({
        "version": w.entry.version.as_str(),
        "sha256": w.entry.sha256,
        "descriptions": descriptions,
        "reach_changed": any_changed,
    });
    if let Some(before) = before {
        v["installed"] = json!(before.version);
    }
    // A card: what it is given and whether it switches it, as its file says.
    if w.item.manifest.item == ItemKind::Card {
        let (_, _, doc) = card_of(id, &opened.files)?;
        v["card"] = serde_json::to_value(&doc).map_err(|e| ApiError::internal(e.to_string()))?;
    }
    // A page: what it asks for, shows and needs, as its file says.
    if w.item.manifest.item == ItemKind::Page {
        v["page"] = page_of(id, &opened.files)?.1.json;
    }
    Ok(v)
}

/// Installs a version of an item (`POST /marketplace/items/{id}/install`).
/// The caller holds `busy`.
async fn install(
    core: &Arc<Core>,
    p: &Principal,
    id: &str,
    version: &str,
    confirm_reach: bool,
    shown: Option<&str>,
) -> Result<Json, ApiError> {
    let market = &core.market;
    let catalogue = market.held().await.map_err(|_| no_catalogue())?;
    let w = wanted(core, p, &catalogue, id, version)?;
    let (item, entry, kind) = (w.item, w.entry, w.kind);
    let version = entry.version.as_str();
    let all = records(core).await?;
    let before = all.iter().find(|r| r.id == id && r.home == w.home);
    if before.is_some_and(|r| r.version.parse::<Version>().is_ok_and(|v| v == entry.version)) {
        return Err(ApiError::conflict(format!("{id} {version} is installed already")));
    }
    if before.is_none() && all.len() >= INSTALLED_MAX {
        return Err(ApiError::limit_reached(
            Limit::InstalledItems,
            format!("at most {INSTALLED_MAX} items are installed from the marketplace"),
        ));
    }
    installable(&catalogue, item, entry)?;
    // The catalogue may have been read again since the person looked.
    shown_is(entry, shown)?;
    if item.manifest.item == ItemKind::Module {
        app::same_owner(core, before, item.repository.as_ref()).await?;
    }
    let opened = fetch_item(core, id, &w).await?;
    let mut of_app = None;
    let mut placed = None;
    let files = match item.manifest.item {
        ItemKind::Module => {
            let (files, app, put) = app::install(core, p, &w, &opened, before, &all).await?;
            of_app = Some(app);
            placed = Some(put);
            files
        }
        ItemKind::DeviceDescriptions => {
            let official = w.label == Label::Official;
            install_descriptions(core, p, &opened.files, before, &all, id, confirm_reach, official).await?
        }
        ItemKind::Card => install_card(core, id, &opened.files).await?,
        ItemKind::Page => install_page(core, id, &opened.files).await?,
        _ => install_recipe(core, p, &opened.files, before).await?,
    };
    let mut record = Record {
        format: RECORD_FORMAT,
        id: id.to_owned(),
        home: w.home.clone(),
        kind: kind.to_owned(),
        name: shorten_to(&item.manifest.name, NAME_MAX),
        label: w.label.as_str().to_owned(),
        author: match &w.label {
            Label::Community { name, .. } => Some(name.clone()),
            _ => None,
        },
        source: Some(host_of(&market.settings().catalogue)),
        withdrawn: None,
        licence: item.manifest.licence.clone(),
        version: version.to_owned(),
        at: now_ms(),
        by: Some(p.person.clone()),
        files,
        app: of_app,
    };
    record.format = record.written_as();
    let what = if before.is_some() {
        "marketplace_item.updated"
    } else {
        "marketplace_item.installed"
    };
    let kept = put_record(core, &record, what, before.map(label)).await;
    if let Some(placed) = placed {
        placed.settle(core, kept.is_ok()).await;
    }
    kept?;
    tracing::info!("the marketplace: {id} {version} is installed");
    Ok(with_state(
        core,
        item_json(&catalogue, item, &w.label, Some(&record)),
        Some(&record),
    ))
}

/// Installs the version on offer in place of an older installed one (`POST
/// /marketplace/items/{id}/update`), unless it changes what the item
/// reaches: such a version is installed by `install` with the request's
/// word. The caller holds `busy`.
async fn update(core: &Arc<Core>, p: &Principal, id: &str) -> Result<Json, ApiError> {
    let all = records(core).await?;
    let installed = record_of(&all, id, p)
        .ok_or_else(|| ApiError::conflict(format!("{id} is not installed")))?
        .version
        .parse::<Version>()
        .ok();
    let catalogue = core.market.held().await.map_err(|_| no_catalogue())?;
    // The version on offer, when it is newer than the installed one.
    let offered = catalogue
        .item(id)
        .and_then(|item| this_version().and_then(|me| catalogue.newest_for(item, &me)))
        .map(|v| v.version.clone());
    match (offered, installed) {
        (Some(offered), Some(installed)) if offered > installed => {
            install(core, p, id, offered.as_str(), false, None).await
        }
        _ => Err(ApiError::conflict(format!(
            "no newer version of {id} is on offer"
        ))),
    }
}

/// The one file of a card's item and its document, checked: the item is
/// the card its file says it is.
fn card_of<'a>(
    id: &str,
    files: &'a [package::File],
) -> Result<(&'a package::File, &'a str, crate::cards::Document), ApiError> {
    let [file] = files else {
        return Err(refused("a card item holds one file, the card"));
    };
    if id
        .strip_prefix(crate::cards::OWN)
        .is_some_and(|rest| rest.starts_with('.'))
    {
        return Err(refused(format!(
            "{} is the installation's own cards' publisher",
            crate::cards::OWN
        )));
    }
    if file.data.len() > crate::cards::MAX_BYTES {
        return Err(refused(format!(
            "{:?} is larger than the {} KiB of a card",
            file.path,
            crate::cards::MAX_BYTES / 1024
        )));
    }
    let html =
        std::str::from_utf8(&file.data).map_err(|_| refused(format!("{:?} is not text", file.path)))?;
    let doc = crate::cards::Document::of(html)
        .map_err(|e| refused(format!("{:?} is not a card this version takes: {e}", file.path)))?;
    if id.split_once('.').map(|(_, name)| name) != Some(doc.id.as_str()) {
        return Err(refused(format!(
            "{:?} says it is {}, not {id}",
            file.path, doc.id
        )));
    }
    Ok((file, html, doc))
}

/// Installs a card (docs/contracts/cards.md): its file, kept for the whole
/// installation, in the place of the version before.
async fn install_card(
    core: &Arc<Core>,
    id: &str,
    files: &[package::File],
) -> Result<Vec<RecordFile>, ApiError> {
    let (file, html, doc) = card_of(id, files)?;
    let (id2, html) = (id.to_owned(), html.to_owned());
    if !core
        .db
        .call(move |dbs| crate::cards::put(&dbs.home, &id2, &doc, &html, false))
        .await?
    {
        return Err(crate::cards::too_many());
    }
    crate::cards::changed(core);
    Ok(vec![RecordFile {
        path: file.path.clone(),
        sha256: file.sha256.clone(),
        kept: file.sha256.clone(),
        became: id.to_owned(),
        brand: None,
        reach: Vec::new(),
    }])
}

/// The one file of a page's item and its document, checked: the item is the
/// page its file says it is.
fn page_of<'a>(
    id: &str,
    files: &'a [package::File],
) -> Result<(&'a package::File, crate::shared_pages::Document), ApiError> {
    let [file] = files else {
        return Err(refused("a page item holds one file, the page"));
    };
    let text =
        std::str::from_utf8(&file.data).map_err(|_| refused(format!("{:?} is not text", file.path)))?;
    let doc = crate::shared_pages::Document::of(text)
        .map_err(|e| refused(format!("{:?} is not a page this version takes: {e}", file.path)))?;
    if id.split_once('.').map(|(_, name)| name) != Some(doc.id.as_str()) {
        return Err(refused(format!(
            "{:?} says it is {}, not {id}",
            file.path, doc.id
        )));
    }
    Ok((file, doc))
}

/// Installs a page made by others (docs/contracts/pages.md): its document,
/// kept for the whole installation, in the place of the version before. The
/// pages people made of it on their screens stay as they are.
async fn install_page(
    core: &Arc<Core>,
    id: &str,
    files: &[package::File],
) -> Result<Vec<RecordFile>, ApiError> {
    let (file, doc) = page_of(id, files)?;
    let item = id.to_owned();
    if !core
        .db
        .call(move |dbs| crate::shared_pages::put(&dbs.home, &item, &doc))
        .await?
    {
        return Err(crate::shared_pages::too_many());
    }
    crate::shared_pages::changed(core);
    Ok(vec![RecordFile {
        path: file.path.clone(),
        sha256: file.sha256.clone(),
        kept: file.sha256.clone(),
        became: id.to_owned(),
        brand: None,
        reach: Vec::new(),
    }])
}

/// Removes what an item installed, and its record (`DELETE
/// /marketplace/items/{id}`). The caller holds `busy`.
async fn remove(core: &Arc<Core>, p: &Principal, id: &str) -> Result<(), ApiError> {
    let all = records(core).await?;
    let record = record_of(&all, id, p).ok_or_else(|| ApiError::not_found("installed item"))?;
    if let Some(app) = &record.app {
        crate::apps::remove(core, &app.module).await;
    } else if record.kind == "card" {
        // The screens that show it say so while they are arranged.
        let id = id.to_owned();
        core.db
            .call(move |dbs| crate::cards::take(&dbs.home, &id, false))
            .await?;
        crate::cards::changed(core);
    } else if record.kind == "page" {
        // A page a person made of it is theirs, and stays.
        let id = id.to_owned();
        core.db
            .call(move |dbs| crate::shared_pages::take(&dbs.home, &id))
            .await?;
        crate::shared_pages::changed(core);
    } else if record.kind == "recipe" {
        // Every recipe is looked at before one goes: one that a person
        // changed, or saved anew under the id, is theirs.
        let mut installed = Vec::new();
        for file in &record.files {
            let now = stored_recipe(core, &p.home, &file.became).await?;
            match standing(now.as_deref().map(recipe_digest).as_deref(), Some(file)) {
                // Removed by hand already.
                Standing::Free => {}
                Standing::Installed => installed.push(file),
                Standing::Own | Standing::Changed => {
                    disown(core, record, &[file.became.as_str()], &p.person).await?;
                    return Err(changed_since("recipe", &file.became));
                }
            }
        }
        for file in installed {
            match crate::automation::delete_document(core, p, DocKind::Recipe, &file.became).await {
                Err(e) if e.status == StatusCode::NOT_FOUND => {}
                Err(e) if e.status == StatusCode::CONFLICT => {
                    return Err(in_use(format!("the recipe {}: {}", file.became, e.message)));
                }
                other => other?,
            }
        }
    } else if !record.files.is_empty() {
        described_runs(core, p, Runs::ForGood).await?;
        let mut talk = Talk::new(core);
        let mut removed: Vec<(&str, Option<String>)> = Vec::new();
        for file in &record.files {
            let gone = match remove_installed(core, &mut talk, file).await {
                Ok(Gone::Changed) => Err(changed_since("description", &file.became)),
                other => other,
            };
            match gone {
                Ok(Gone::Removed(text)) => removed.push((file.became.as_str(), Some(text))),
                // Removed by hand already.
                Ok(_) => {}
                Err(e) => {
                    // Nothing of the item goes while a part of it is in use
                    // or has become the person's own.
                    take_back(core, &mut talk, &removed).await;
                    if e.code == "changed_since" {
                        disown(core, record, &[file.became.as_str()], &p.person).await?;
                    }
                    return Err(e);
                }
            }
        }
    }
    delete_record(core, record, &p.person).await?;
    tracing::info!("the marketplace: {id} {} is removed", record.version);
    Ok(())
}

/// Puts the installed apps among the modules (apps.rs), as the core opens.
pub async fn load_apps(core: &Arc<Core>) {
    app::load(core).await;
}

// ------------------------------------------------------------------ the API

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/marketplace", get(list_api))
        .route("/marketplace/refresh", post(refresh_api))
        .route("/marketplace/items/{id}/preview", post(preview_api))
        .route("/marketplace/items/{id}/install", post(install_api))
        .route("/marketplace/items/{id}/update", post(update_api))
        .route("/marketplace/items/{id}", delete(remove_api))
        .route("/marketplace/link", post(app::link_api))
        .route("/marketplace/link/install", post(app::link_install_api))
        .route("/marketplace/share", post(share::share_api))
}

type St = State<Arc<Core>>;

/// The marketplace is the installation's: its administrators'.
fn administers(p: &Principal) -> Result<(), ApiError> {
    p.need_installation(Right::Administer)
}

fn in_demo(core: &Core) -> Result<(), ApiError> {
    if core.market.closed {
        Err(crate::demo::not_in_demo())
    } else {
        Ok(())
    }
}

/// Runs a change to its end, whatever becomes of the request that asked for
/// it: an install that stopped where the browser gave up would leave
/// descriptions saved and no record of them.
async fn to_the_end<T, F>(work: F) -> Result<T, ApiError>
where
    T: Send + 'static,
    F: Future<Output = Result<T, ApiError>> + Send + 'static,
{
    match tokio::spawn(work).await {
        Ok(done) => done,
        Err(e) => Err(ApiError::internal(format!(
            "the marketplace's work ended early: {e}"
        ))),
    }
}

async fn list_api(State(core): St, Auth(p): Auth) -> R {
    administers(&p)?;
    let market = &core.market;
    // The answer is made where no read, install or removal runs: the kept
    // catalogue is opened, and deleted when it no longer holds, only there.
    let _busy = market.busy.lock().await;
    if !market.closed {
        // Opening the page reads the catalogue, unless it was tried lately.
        if Market::tried_ago(&core).is_none_or(|ago| ago > FRESH_MS) {
            Market::fetch(&core).await;
            warn_withdrawn(&core).await;
        }
    }
    ok(marketplace_json(&core, &p).await?)
}

async fn refresh_api(State(core): St, Auth(p): Auth) -> R {
    administers(&p)?;
    in_demo(&core)?;
    let _busy = core.market.busy.lock().await;
    if let Some(since) = Market::tried_ago(&core)
        && since < READ_GAP_MS
    {
        let mut e = ApiError::limit_reached(
            Limit::CatalogueReads,
            "the catalogue is read again at most once a minute",
        );
        e.retry_after_s = Some(((READ_GAP_MS - since.max(0)) / 1000).max(1));
        return Err(e);
    }
    Market::fetch(&core).await;
    warn_withdrawn(&core).await;
    ok(marketplace_json(&core, &p).await?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Install {
    version: String,
    /// The person was told that this version changes what the item reaches.
    #[serde(default)]
    confirm_reach: bool,
    /// The SHA-256 of the version's file as the person was shown it (`POST
    /// /marketplace/items/{id}/preview`): no other file is installed.
    #[serde(default)]
    sha256: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preview {
    version: String,
}

async fn preview_api(
    State(core): St,
    Auth(p): Auth,
    UrlPath(id): UrlPath<String>,
    Body(b): Body<Preview>,
) -> R {
    administers(&p)?;
    in_demo(&core)?;
    let reach = to_the_end(async move {
        let _busy = core.market.busy.lock().await;
        with_a_fresh_list(&core, preview(&core, &p, &id, &b.version)).await
    })
    .await?;
    ok(reach)
}

async fn install_api(
    State(core): St,
    Auth(p): Auth,
    UrlPath(id): UrlPath<String>,
    Body(b): Body<Install>,
) -> R {
    administers(&p)?;
    in_demo(&core)?;
    let item = to_the_end(async move {
        let _busy = core.market.busy.lock().await;
        let done = with_a_fresh_list(
            &core,
            install(&core, &p, &id, &b.version, b.confirm_reach, b.sha256.as_deref()),
        )
        .await;
        // Whatever became of it: a refusal can take a file out of a record.
        refresh_brands(&core).await;
        done
    })
    .await?;
    ok(item)
}

async fn update_api(State(core): St, Auth(p): Auth, UrlPath(id): UrlPath<String>) -> R {
    administers(&p)?;
    in_demo(&core)?;
    let item = to_the_end(async move {
        let _busy = core.market.busy.lock().await;
        let done = with_a_fresh_list(&core, update(&core, &p, &id)).await;
        refresh_brands(&core).await;
        done
    })
    .await?;
    ok(item)
}

async fn remove_api(State(core): St, Auth(p): Auth, UrlPath(id): UrlPath<String>) -> R {
    administers(&p)?;
    in_demo(&core)?;
    to_the_end(async move {
        let _busy = core.market.busy.lock().await;
        let done = remove(&core, &p, &id).await;
        refresh_brands(&core).await;
        done
    })
    .await?;
    no_content()
}
