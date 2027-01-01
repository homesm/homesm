//! HomeSM's own update (architecture.md, A66, A78, A79; docs/contracts/api.md, "Updates of
//! HomeSM itself").
//!
//! The core reads the file of its channel over HTTPS once a day (looks.rs), unless an
//! administrator turned that off, and when one asks (`homesm-lists`;
//! docs/contracts/update-files.md), and tells administrators what it offers. It takes a release from HomeSM's one repository only
//! ([`RELEASES`]) and never an older version than its own. Nothing is downloaded until one of
//! them confirms. Then (install.rs) the release's file for this machine is fetched, never more
//! bytes than the channel file states, and held against its SHA-512 and length; it is unpacked
//! into the data folder; the home is backed up; HomeSM restarts. The program the machine starts
//! stays the one a person installed: it gives way to the version in the data folder (state.rs).
//!
//! That is the same for every way HomeSM is installed that lets it start a program from its
//! data folder ([`InstalledAs::installs_itself`]). An SMHUB runs the RISC-V program of the Linux
//! archive and takes that archive's entry in the channel file; the container image and Android's
//! Termux take the archive of their machine as well. The Android app may start no such program:
//! a person downloads the new app. A developer's build only tells.
//!
//! Limits: one look or install at a time; each channel's file read at most once a minute
//! when a person asks, and once a day by itself; what the last look at each of the three
//! channels found, with its file, kept in memory; a channel file of at most 128 KiB
//! (`homesm_lists::CHANNEL_MAX_BYTES`); a release file of at most the size its channel
//! document states, itself at most 1 GiB; an archive of at most 8192 entries that unpacks to
//! at most 1 GiB (unpack.rs); one version kept beside the program a person installed.

mod fetch;
mod install;
pub mod state;
#[cfg(test)]
mod tests;
mod unpack;

use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::routing::{get, post};
use homesm_base::time::{MINUTE, format_rfc3339, now_ms};
use homesm_lists::{Channel, ChannelName, Compared, Installed, Sources};
use homesm_modkit::https::{Client, Request, parse_url};
use serde::Deserialize;
use serde_json::{Value as Json, json};
use tokio::sync::watch;

use crate::api::{ApiError, Auth, Body, Principal, R, ok};
use crate::core::{Core, lock};
use crate::events::Topic;
use crate::looks;
use state::Stored;

/// Where the channel files are read from, unless `--updates` names another address: the
/// branch `updates` of HomeSM's repository.
pub const UPDATES: &str = "https://raw.githubusercontent.com/homesm/homesm/updates";
/// The releases of HomeSM's one repository: a home takes a release's file from below this
/// address only, whatever a channel file says. With another address for the channel files
/// (`--updates`), files below that one are taken as well ([`release_files`]).
const RELEASES: &str = "https://github.com/homesm/homesm/releases/download/";

/// The file beside the program that says how HomeSM was installed, written by the package
/// or the image: one word (docs/running.md, "Updates of HomeSM").
pub const MARKER: &str = "installed-as";
/// The same word, told by what starts the program: by the program the machine started, for the
/// version it starts from the data folder, which was unpacked from an archive and has the
/// archive's marker beside it (an SMHUB stays an SMHUB after its first update); and by the
/// Android app, whose program has no place for a file beside it.
pub const INSTALLED_AS_ENV: &str = "HOMESM_INSTALLED_AS";
/// Set for a version in the data folder: its folder's name in `versions/`.
pub const LAUNCHED_ENV: &str = "HOMESM_LAUNCHED";
/// Set by the program the machine started for the one it starts: its own file, which a restart
/// starts again.
pub const ENTRY_ENV: &str = "HOMESM_ENTRY";
/// They are for the core alone: the core starts its modules without them (host.rs), so that no
/// module takes itself for a version an update installed.
pub const LAUNCH_ENV: [&str; 3] = [LAUNCHED_ENV, ENTRY_ENV, INSTALLED_AS_ENV];
/// A channel's file is read at most this often when a person asks.
const LOOK_EVERY: i64 = MINUTE;
/// The time the channel's file may take to arrive.
const LOOK_TIMEOUT: Duration = Duration::from_secs(30);
/// The channel file an earlier look accepted, kept to be read again at the next start.
const KEPT: &str = "channel.json";
/// The key of the channel in `home.db`'s `meta`.
const CHANNEL_KEY: &str = "update_channel";
/// The key beside it that says whether HomeSM looks by itself: `on` or `off`, `on` when it is
/// missing.
const AUTOMATIC_KEY: &str = "update_automatic";

/// When this program was built, in seconds since 1970.
pub fn built() -> u64 {
    crate::this_build::get().built
}

/// The program as [`state::newer`] asks of it.
pub fn me() -> state::Me<'static> {
    state::Me {
        version: crate::this_build::version(),
        build: crate::this_build::commit(),
        built: built(),
    }
}

/// How this HomeSM was installed, which decides what an update is here.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum InstalledAs {
    /// An archive for Linux, macOS or Android's Termux.
    Archive,
    /// The container image.
    Image,
    /// The SMHUB package.
    SmhubPackage,
    /// The Windows archive.
    Windows,
    /// The app HomeSM Server: Android starts no program from an app's data, so a person
    /// downloads the new app.
    AndroidApp,
    /// A program with no marker: a developer's build, or one copied by hand.
    #[default]
    Unknown,
}

impl InstalledAs {
    /// The kind a marker's word names.
    pub fn from_marker(word: &str) -> InstalledAs {
        match word.trim() {
            "archive" => InstalledAs::Archive,
            "image" => InstalledAs::Image,
            "smhub_package" => InstalledAs::SmhubPackage,
            "windows" => InstalledAs::Windows,
            "android_app" => InstalledAs::AndroidApp,
            _ => InstalledAs::Unknown,
        }
    }

    /// The word of the marker, as the API names the kind (`Update.installed_as`).
    pub fn as_str(self) -> &'static str {
        match self {
            InstalledAs::Archive => "archive",
            InstalledAs::Image => "image",
            InstalledAs::SmhubPackage => "smhub_package",
            InstalledAs::Windows => "windows",
            InstalledAs::AndroidApp => "android_app",
            InstalledAs::Unknown => "unknown",
        }
    }

    /// Whether HomeSM installs its own updates when installed this way: wherever it may start
    /// a program from its data folder, and is no developer's build.
    pub fn installs_itself(self) -> bool {
        !matches!(self, InstalledAs::AndroidApp | InstalledAs::Unknown)
    }

    /// The platform of a channel document whose file updates this installation.
    fn platform(self) -> &'static str {
        match self {
            InstalledAs::AndroidApp => "android-app",
            _ => crate::api::target(),
        }
    }

    /// How the program in `program_dir` was installed: what the one that started it says
    /// (`told`, [`INSTALLED_AS_ENV`]), else the marker beside it, its first 64 bytes.
    pub fn of_program(program_dir: &Path, told: Option<&str>) -> InstalledAs {
        use std::io::Read as _;
        if let Some(word) = told {
            return InstalledAs::from_marker(word);
        }
        let mut word = String::new();
        if let Ok(f) = std::fs::File::open(program_dir.join(MARKER)) {
            let _ = f.take(64).read_to_string(&mut word);
        }
        InstalledAs::from_marker(&word)
    }
}

/// What the program was started with, for its own update.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Where the channel files are read from (`--updates`): `<address>/<channel>.json`.
    /// Empty: HomeSM never looks for updates.
    pub updates: String,
    /// Further root certificates (DER) for the connections to that address and to a
    /// release's files (`--extra-roots`, as [`crate::roots::read`] read them).
    pub extra_roots: Vec<Vec<u8>>,
    pub installed_as: InstalledAs,
    /// The folder in `versions/` this program was started from ([`LAUNCHED_ENV`]).
    pub launched: Option<String>,
}

/// The address `--updates` names, as [`Options::updates`] holds it: [`UPDATES`] when none is
/// given, an empty one as it is, any other only over HTTPS.
pub fn address(given: Option<String>) -> Result<String, String> {
    let Some(given) = given else {
        return Ok(UPDATES.to_owned());
    };
    let address = given.trim().trim_end_matches('/');
    let usable =
        parse_url(address).is_ok_and(|u| u.tls) && address.len() <= 400 && !address.contains(['?', '#']);
    if address.is_empty() || usable {
        Ok(address.to_owned())
    } else {
        Err(format!(
            "--updates takes an https address of at most 400 characters, or an empty one to look for no updates, not {given:?}"
        ))
    }
}

static OPTIONS: OnceLock<Options> = OnceLock::new();

/// Set once by the program, before the core starts. A core opened without it (a test of
/// another part) reads nothing and installs nothing.
pub fn set_options(options: Options) {
    let _ = OPTIONS.set(options);
}

fn started_with() -> Options {
    OPTIONS.get().cloned().unwrap_or_default()
}

/// Why a look gave nothing (`Update.problem`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Problem {
    code: &'static str,
    word: Option<&'static str>,
    message: String,
}

impl Problem {
    fn unreachable(message: impl Into<String>) -> Problem {
        Problem {
            code: "unreachable",
            word: None,
            message: message.into(),
        }
    }
    fn refused(e: &homesm_lists::Error) -> Problem {
        Problem {
            code: "refused",
            word: Some(e.code()),
            message: e.to_string(),
        }
    }
}

/// An install in progress (`Update.install`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Progress {
    version: String,
    build: String,
    state: &'static str,
    done: u64,
    total: u64,
}

/// What the last look at one channel's file found, kept so that each channel's file is read
/// at most once a minute, also when the channel is changed there and back.
#[derive(Debug, Clone)]
struct Seen {
    at: i64,
    problem: Option<Problem>,
    /// The file as it came, when it was accepted: at most 128 KiB.
    file: Option<Vec<u8>>,
}

/// The place of a channel in [`Status::seen`].
fn slot(channel: ChannelName) -> usize {
    match channel {
        ChannelName::Stable => 0,
        ChannelName::Beta => 1,
        ChannelName::Dev => 2,
    }
}

struct Status {
    channel: ChannelName,
    stored: Stored,
    /// The channel's release, when it is newer than what runs.
    offered: Option<Channel>,
    problem: Option<Problem>,
    install: Option<Progress>,
    /// What this run's last look at each channel found, for the limit of once a minute.
    seen: [Option<Seen>; 3],
    /// When progress was last pushed.
    pushed: i64,
}

/// The core's part of the update (`Core::update`).
pub struct Updates {
    options: Mutex<Options>,
    status: Mutex<Status>,
    /// Whether HomeSM looks by itself (`Update.automatic`).
    automatic: watch::Sender<bool>,
    /// One look or install at a time.
    working: tokio::sync::Mutex<()>,
}

impl Updates {
    pub fn new(data: &Path) -> Updates {
        Updates {
            options: Mutex::new(started_with()),
            status: Mutex::new(Status {
                channel: ChannelName::Stable,
                stored: state::read(data).unwrap_or_default(),
                offered: None,
                problem: None,
                install: None,
                seen: [None, None, None],
                pushed: 0,
            }),
            automatic: watch::Sender::new(true),
            working: tokio::sync::Mutex::new(()),
        }
    }

    fn options(&self) -> Options {
        lock(&self.options).clone()
    }
}

/// The addresses a release's file may lie below: HomeSM's one repository, and with another
/// address for the channel files than its own, that address as well. A home that reads them
/// from [`UPDATES`] takes files from the repository alone.
fn release_files(options: &Options) -> Vec<String> {
    let mut files = vec![RELEASES.to_owned()];
    if !options.updates.is_empty() && options.updates != UPDATES {
        files.push(format!("{}/", options.updates));
    }
    files
}

/// Reads a channel file with every check (docs/contracts/update-files.md).
fn read_file(options: &Options, file: &[u8], channel: ChannelName) -> Result<Channel, homesm_lists::Error> {
    let files = release_files(options);
    let files: Vec<&str> = files.iter().map(String::as_str).collect();
    Channel::read(file, channel, &Sources { files: &files })
}

/// Whether HomeSM installs an update itself here ([`InstalledAs::installs_itself`]), never in a
/// demo.
fn installs_itself(core: &Core, options: &Options) -> bool {
    options.installed_as.installs_itself() && !core.is_demo()
}

/// About how many minutes an update takes here, for a file of `bytes`: said before a person
/// confirms, and rounded up, so that it is rather ready early. It assumes, for every machine:
///
/// - 2 MB a second of download, a line of 16 Mbit/s;
/// - 2 MB of the file a second to unpack it, as a small hub writes to its flash (a PC takes a
///   second or two for all of it);
/// - one minute for the backup, the stop and the start.
///
/// A slower line, or a home with years of history on a small hub, takes longer.
fn minutes(bytes: u64) -> u64 {
    // Half a second of each for one MB.
    const DOWNLOAD_AND_UNPACK: u64 = 1_000_000;
    const RESTART: u64 = 60;
    let seconds = bytes / DOWNLOAD_AND_UNPACK + RESTART;
    seconds.div_ceil(60).min(60)
}

/// This program's `made`, for the rule of which release is newer: the `made` of the channel
/// document it was installed from, else the time it was built.
fn my_made(stored: &Stored, options: &Options) -> u64 {
    stored
        .installed
        .as_ref()
        .filter(|r| options.launched.as_deref() == Some(r.dir.as_str()))
        .map_or_else(built, |r| r.made)
}

/// The channel's release beside this program.
fn compared(channel: &Channel, stored: &Stored, options: &Options) -> Compared {
    let Ok(version) = crate::this_build::version().parse::<homesm_lists::Version>() else {
        return Compared::Same;
    };
    channel.compared_with(&Installed {
        version: &version,
        build: crate::this_build::commit(),
        made: my_made(stored, options),
    })
}

/// `Update`, as `GET /system/update` and the topic `update` give it.
pub fn json(core: &Core) -> Json {
    let options = core.update.options();
    let automatic = *core.update.automatic.borrow();
    let s = lock(&core.update.status);
    let mut v = json!({
        "installed": { "version": crate::this_build::version() },
        "installed_as": options.installed_as.as_str(),
        "installs_itself": installs_itself(core, &options),
        "channel": s.channel.as_str(),
        "automatic": automatic,
    });
    if let Some(commit) = crate::this_build::commit() {
        v["installed"]["build"] = json!(commit);
    }
    if let Some(at) = core.looks.last(looks::For::Updates) {
        v["checked"] = json!(format_rfc3339(at));
    }
    let off = options.updates.is_empty();
    let never_looks = core.is_demo() || off;
    if automatic && !never_looks {
        v["next_check"] = json!(format_rfc3339(looks::next(core, looks::For::Updates)));
    }
    if let Some(c) = s.offered.as_ref().filter(|_| !never_looks) {
        v["available"] = json!({
            "version": c.version.to_string(), "build": c.build,
            "released": format_rfc3339((c.released as i64).saturating_mul(1000)),
            "notes": c.notes,
        });
        if let Some(changes) = &c.changes {
            v["available"]["changes"] = json!(changes);
        }
        if let Some(file) = c.file_for(options.installed_as.platform()) {
            v["available"]["bytes"] = json!(file.size);
            v["available"]["minutes"] = json!(minutes(file.size));
            if options.installed_as == InstalledAs::AndroidApp {
                v["available"]["download"] = json!(file.url);
            }
        }
    }
    if core.is_demo() {
        v["problem"] = json!({ "code": "demo", "message": "a demo reaches no service" });
    } else if off {
        v["problem"] =
            json!({ "code": "off", "message": "HomeSM was started with no address for its updates" });
    } else if let Some(p) = &s.problem {
        v["problem"] = json!({ "code": p.code, "message": p.message });
        if let Some(word) = p.word {
            v["problem"]["word"] = json!(word);
        }
    }
    if let Some(p) = &s.install {
        v["install"] = json!({ "version": p.version, "build": p.build, "state": p.state });
        if p.state == "downloading" {
            v["install"]["bytes_done"] = json!(p.done);
            v["install"]["bytes_total"] = json!(p.total);
        }
    }
    if let Some(l) = &s.stored.last {
        let mut last = json!({ "version": l.version, "build": l.build, "outcome": l.outcome, "at": format_rfc3339(l.at) });
        for (key, value) in [("reason", &l.reason), ("detail", &l.detail)] {
            if let Some(value) = value {
                last[key] = json!(value);
            }
        }
        v["last"] = last;
    }
    v
}

/// Tells the connections that follow the topic `update`.
fn changed(core: &Core) {
    core.bus.send(Topic::Update, Json::Null);
}

// ------------------------------------------------------------------ looking

/// Fetches the channel's file and reads it: the document, with the file as it came.
async fn read_channel(options: &Options, channel: ChannelName) -> Result<(Channel, Vec<u8>), Problem> {
    let url = format!("{}/{channel}.json", options.updates);
    let client = Client::with_extra_roots(Vec::new(), options.extra_roots.clone());
    // One byte more than a channel file may have, so that a longer one is refused as too
    // large by the check every channel file gets.
    let request = Request::get(url, homesm_lists::CHANNEL_MAX_BYTES + 1)
        .timeout(LOOK_TIMEOUT)
        .accept("application/json");
    let answer = client.send(&request).await.map_err(Problem::unreachable)?;
    if answer.status != 200 {
        return Err(Problem::unreachable(format!(
            "the channel's file was answered with HTTP {}",
            answer.status
        )));
    }
    match read_file(options, &answer.body, channel) {
        Ok(document) => Ok((document, answer.body)),
        Err(e) => Err(Problem::refused(&e)),
    }
}

/// Looks for a new version: reads the channel's file, at most once a minute. It waits for a
/// look or an install that is in progress.
async fn look(core: &Core) {
    let _one = core.update.working.lock().await;
    look_held(core).await;
}

/// [`look`], for the one who holds `working`.
async fn look_held(core: &Core) {
    let options = core.update.options();
    if core.is_demo() || options.updates.is_empty() {
        return;
    }
    let channel = {
        let s = lock(&core.update.status);
        let recent = s.seen[slot(s.channel)]
            .as_ref()
            .is_some_and(|seen| now_ms() - seen.at < LOOK_EVERY);
        // An install that waits for its restart is not looked under.
        if s.install.is_some() || recent {
            return;
        }
        s.channel
    };
    looks::made(core, looks::For::Updates).await;
    let read = read_channel(&options, channel).await;
    took(core, &options, read, channel);
    changed(core);
}

/// Takes a look's result into the status.
fn took(core: &Core, options: &Options, read: Result<(Channel, Vec<u8>), Problem>, channel: ChannelName) {
    let kept = state::folder(&core.cfg.data_dir).join(KEPT);
    let at = now_ms();
    let mut s = lock(&core.update.status);
    if s.channel != channel {
        // The channel was changed while its file was read: the answer is the old one's.
        return;
    }
    // The file an offer on display stems from stays with the channel while its address is
    // out of reach.
    let mut seen = s.seen[slot(channel)].take().and_then(|seen| seen.file);
    match read {
        Ok((document, file)) => {
            s.problem = None;
            let _ = std::fs::create_dir_all(state::folder(&core.cfg.data_dir));
            if let Err(e) = std::fs::write(&kept, &file) {
                tracing::debug!("{} cannot be written: {e}", kept.display());
            }
            seen = Some(file);
            if compared(&document, &s.stored, options) == Compared::Newer {
                tracing::info!(
                    "version {} ({}) is available on the {channel} channel",
                    document.version,
                    document.build
                );
                s.offered = Some(document);
            } else {
                s.offered = None;
            }
        }
        // What an earlier look offered stays: the file may only be out of reach.
        Err(p) if p.code == "unreachable" => {
            tracing::info!("the {channel} channel's file cannot be read: {}", p.message);
            s.problem = Some(p);
        }
        Err(p) => {
            tracing::warn!("the {channel} channel's file is refused: {}", p.message);
            s.problem = Some(p);
            s.offered = None;
            let _ = std::fs::remove_file(&kept);
            seen = None;
        }
    }
    s.seen[slot(channel)] = Some(Seen {
        at,
        problem: s.problem.clone(),
        file: seen,
    });
}

/// Reads the channel file an earlier look accepted again, with every check, so that an offer
/// outlives a restart without a request.
fn reopen(core: &Core) {
    let options = core.update.options();
    if core.is_demo() || options.updates.is_empty() {
        return;
    }
    let kept = state::folder(&core.cfg.data_dir).join(KEPT);
    let size = std::fs::metadata(&kept).map(|m| m.len()).unwrap_or(u64::MAX);
    if size > homesm_lists::CHANNEL_MAX_BYTES as u64 {
        return;
    }
    let Ok(file) = std::fs::read(&kept) else {
        return;
    };
    let mut s = lock(&core.update.status);
    match read_file(&options, &file, s.channel) {
        Ok(document) if compared(&document, &s.stored, &options) == Compared::Newer => {
            s.offered = Some(document);
        }
        Ok(_) => {}
        Err(_) => {
            let _ = std::fs::remove_file(&kept);
        }
    }
}

/// The channel and whether HomeSM looks by itself, from the installation's own settings
/// (`meta` in `home.db`).
async fn load_settings(core: &Core) {
    let read = core
        .db
        .call(|dbs| {
            Ok([CHANNEL_KEY, AUTOMATIC_KEY].map(|key| {
                dbs.home
                    .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| {
                        r.get::<_, String>(0)
                    })
                    .ok()
            }))
        })
        .await;
    if let Ok([channel, automatic]) = read {
        lock(&core.update.status).channel = channel
            .and_then(|c| c.parse().ok())
            .unwrap_or(ChannelName::Stable);
        core.update
            .automatic
            .send_replace(automatic.as_deref() != Some("off"));
    }
}

/// Keeps one of the settings [`load_settings`] reads.
async fn keep(core: &Core, key: &'static str, value: &'static str) -> Result<(), ApiError> {
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                    [key, value],
                )
                .map(drop)
                .map_err(|e| e.to_string())
        })
        .await?;
    Ok(())
}

/// Starts the core's part of the update: its settings, what an earlier look accepted, and the
/// daily look.
pub async fn start(core: &Arc<Core>) {
    load_settings(core).await;
    reopen(core);
    let options = core.update.options();
    if installs_itself(core, &options) {
        // What is left of earlier versions goes, before an install can begin.
        let core = core.clone();
        tokio::spawn(async move {
            let _one = core.update.working.lock().await;
            let stored = lock(&core.update.status).stored.clone();
            let data = core.cfg.data_dir.clone();
            let _ = tokio::task::spawn_blocking(move || state::sweep(&data, &stored)).await;
        });
    }
    if core.is_demo() || options.updates.is_empty() {
        return;
    }
    let core = core.clone();
    tokio::spawn(async move {
        looks::while_on(core.update.automatic.subscribe(), || {
            looks::every_day(&core, looks::For::Updates, async || look(&core).await)
        })
        .await;
    });
}

// ------------------------------------------------------------------ the API

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/system/update", get(read).patch(settings))
        .route("/system/update/check", post(check))
        .route("/system/update/install", post(install_api))
}

/// Whether the asker may see and run the update: an administrator of the installation.
pub fn administers(p: &Principal) -> bool {
    p.administers_installation()
}

fn admin(p: &Principal) -> Result<(), ApiError> {
    if administers(p) {
        Ok(())
    } else {
        Err(ApiError::forbidden("only an administrator may update HomeSM"))
    }
}

async fn read(State(core): State<Arc<Core>>, Auth(p): Auth) -> R {
    admin(&p)?;
    ok(json(&core))
}

async fn check(State(core): State<Arc<Core>>, Auth(p): Auth) -> R {
    admin(&p)?;
    // While a look or an install is in progress the update as it is answers at once: an
    // install holds `working` for as long as its download takes.
    if let Ok(_one) = core.update.working.try_lock() {
        look_held(&core).await;
    }
    ok(json(&core))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    channel: Option<ChannelName>,
    automatic: Option<bool>,
}

async fn settings(State(core): State<Arc<Core>>, Auth(p): Auth, Body(b): Body<Settings>) -> R {
    admin(&p)?;
    if b.channel.is_none() && b.automatic.is_none() {
        return Err(ApiError::invalid("channel", "name a channel, or say automatic"));
    }
    let now = {
        let s = lock(&core.update.status);
        if s.install.is_some() {
            return Err(ApiError::conflict("an install is in progress"));
        }
        s.channel
    };
    if let Some(automatic) = b.automatic {
        keep(&core, AUTOMATIC_KEY, if automatic { "on" } else { "off" }).await?;
        // The daily look begins again, or stops where it stands (`start`).
        core.update.automatic.send_replace(automatic);
        changed(&core);
    }
    if let Some(channel) = b.channel.filter(|c| *c != now) {
        choose(&core, channel).await?;
    }
    ok(json(&core))
}

/// Takes another channel: an administrator chose it, so its file is read now, also when HomeSM
/// does not look by itself.
async fn choose(core: &Arc<Core>, channel: ChannelName) -> Result<(), ApiError> {
    keep(core, CHANNEL_KEY, channel.as_str()).await?;
    // What the channel before offered is forgotten. The new channel's file is read at
    // once, unless it was read within the last minute: then what that look found stands.
    let kept = state::folder(&core.cfg.data_dir).join(KEPT);
    let recent = {
        let mut s = lock(&core.update.status);
        s.channel = channel;
        s.offered = None;
        s.problem = None;
        let recent = s.seen[slot(channel)]
            .clone()
            .filter(|seen| now_ms() - seen.at < LOOK_EVERY);
        if let Some(seen) = &recent {
            s.problem = seen.problem.clone();
        }
        recent
    };
    let _ = std::fs::remove_file(&kept);
    let read_now = recent.is_none();
    if let Some(file) = recent.and_then(|seen| seen.file) {
        let _ = std::fs::create_dir_all(state::folder(&core.cfg.data_dir));
        if std::fs::write(&kept, file).is_ok() {
            // Read again with every check, as at a start.
            reopen(core);
        }
    }
    changed(core);
    if read_now {
        let core = core.clone();
        tokio::spawn(async move { look(&core).await });
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InstallRequest {
    version: String,
    build: String,
}

async fn install_api(State(core): State<Arc<Core>>, Auth(p): Auth, Body(b): Body<InstallRequest>) -> R {
    admin(&p)?;
    install::begin(&core, &b.version, &b.build)?;
    tracing::info!("{} confirmed the update to {} ({})", p.person, b.version, b.build);
    crate::api::accepted(json(&core))
}
