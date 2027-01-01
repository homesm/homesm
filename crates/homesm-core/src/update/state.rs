//! What HomeSM keeps of its own update in the data folder, and the choice of the program
//! that runs (architecture.md, A78).
//!
//! - `<data>/update/state.json`: this record.
//! - `<data>/versions/<name>/`: the version an update installed: its program, `ui/` and the
//!   rest of its archive.
//!
//! The program the machine starts is always the one a person installed: the archive's, the
//! package's, the image's. Before it opens anything it reads this record ([`newer`]) and
//! starts the version in `versions/`, when that is newer than itself, in its own place. When
//! the machine cannot start that version's program, it forgets the version and runs itself
//! ([`not_started`]).
//!
//! The program that reads this record at a start may be older than the one that wrote it: a
//! reader passes over fields it does not know, and a later version only adds some.

use std::path::{Path, PathBuf};

use homesm_base::time::now_ms;
use homesm_lists::{Channel, ChannelName, Compared, Installed};
use serde::{Deserialize, Serialize};

use super::InstalledAs;

/// The folder of the record, of the kept channel file and of a download in progress.
pub const DIR: &str = "update";
/// The folder of the version an update installed.
pub const VERSIONS: &str = "versions";
const FILE: &str = "state.json";
/// The file a release is fetched into, in the record's folder.
pub const DOWNLOAD: &str = "download.part";
/// The largest record read: it is a few hundred bytes.
const MAX_BYTES: u64 = 64 * 1024;
/// HomeSM's program in an archive.
pub const PROGRAM: &str = if cfg!(windows) { "homesm.exe" } else { "homesm" };

/// `last.outcome`.
pub const INSTALLED: &str = "installed";
pub const FAILED: &str = "failed";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stored {
    /// The version in `versions/` that runs in place of the program the machine starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed: Option<Release>,
    /// How the last install ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<Last>,
}

/// A version in `versions/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    pub version: String,
    /// The commit it was built from.
    pub build: String,
    /// The `made` of the channel document it was installed from (seconds since 1970).
    pub made: u64,
    /// Its folder's name in `versions/`.
    pub dir: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Last {
    pub version: String,
    pub build: String,
    /// [`INSTALLED`] or [`FAILED`].
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub at: i64,
}

impl Last {
    pub fn installed(release: &Release) -> Last {
        Last {
            version: release.version.clone(),
            build: release.build.clone(),
            outcome: INSTALLED.to_owned(),
            reason: None,
            detail: None,
            at: now_ms(),
        }
    }

    pub fn failed(release: &Release, reason: &str, detail: String) -> Last {
        Last {
            outcome: FAILED.to_owned(),
            reason: Some(reason.to_owned()),
            detail: Some(detail),
            ..Last::installed(release)
        }
    }
}

/// A folder's name in `versions/` for a release: its version and the first digits of its
/// commit, of characters that are safe in a path.
pub fn dir_name(version: &str, build: &str) -> String {
    let safe = |s: &str, most: usize| -> String {
        s.chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
            .take(most)
            .collect()
    };
    format!("{}-{}", safe(version, 64), safe(build, 12))
        .trim_start_matches('.')
        .to_owned()
}

/// Whether a name read from the record is one folder's name and nothing else.
fn is_dir_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 80
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
}

pub fn folder(data: &Path) -> PathBuf {
    data.join(DIR)
}

pub fn versions(data: &Path) -> PathBuf {
    data.join(VERSIONS)
}

/// The program of a version in `versions/`.
pub fn program(data: &Path, dir: &str) -> PathBuf {
    versions(data).join(dir).join(PROGRAM)
}

/// Reads the record; none when there is none or it cannot be read.
pub fn read(data: &Path) -> Option<Stored> {
    let path = folder(data).join(FILE);
    let size = std::fs::metadata(&path).ok()?.len();
    if size > MAX_BYTES {
        tracing::warn!(
            "{} is larger than a record of the update is; it is not read",
            path.display()
        );
        return None;
    }
    let bytes = std::fs::read(&path).ok()?;
    match serde_json::from_slice::<Stored>(&bytes) {
        Ok(stored) => Some(stored),
        Err(e) => {
            tracing::warn!("{} cannot be read: {e}", path.display());
            None
        }
    }
}

/// Writes the record whole: into a file beside it, synced, then renamed over it.
pub fn write(data: &Path, stored: &Stored) -> Result<(), String> {
    use std::io::Write as _;
    let dir = folder(data);
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let bytes = serde_json::to_vec_pretty(stored).map_err(|e| e.to_string())?;
    let part = dir.join(format!("{FILE}.part"));
    let path = dir.join(FILE);
    let written = (|| {
        let mut f = std::fs::File::create(&part)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&part, &path)
    })();
    written.map_err(|e| format!("{}: {e}", path.display()))
}

/// The program that asks which program is to run: the one the machine started.
#[derive(Debug, Clone, Copy)]
pub struct Me<'a> {
    pub version: &'a str,
    /// The commit it was built from, when it knows it.
    pub build: Option<&'a str>,
    /// When it was built (seconds since 1970).
    pub built: u64,
}

/// Whether a release is newer than a program, by the rule of the channel files
/// (docs/contracts/update-files.md, "Which release is newer"), which `homesm-lists` applies.
fn is_newer(release: &Release, me: &Me<'_>) -> bool {
    let (Ok(version), Ok(mine)) = (release.version.parse(), me.version.parse()) else {
        return false;
    };
    // The rule reads the version, the build and `made` only.
    let offered = Channel {
        channel: ChannelName::Stable,
        version,
        build: release.build.clone(),
        made: release.made,
        released: release.made,
        issued: release.made,
        notes: String::new(),
        changes: None,
        files: Vec::new(),
    };
    let installed = Installed {
        version: &mine,
        build: me.build,
        made: me.built,
    };
    offered.compared_with(&installed) == Compared::Newer
}

/// The version that runs in place of the program the machine started, if one does: the one an
/// update installed in the data folder, while it is newer than that program. Asked before
/// anything else in the data folder is read.
///
/// When that program is the newer one (a newer archive was unpacked, a newer image pulled), or
/// the version's program is not there (a person went back), the record starts anew and the folder
/// goes.
/// A program that installs no updates runs itself, and leaves the record as it is.
pub fn newer(data: &Path, installed_as: InstalledAs, me: &Me<'_>) -> Option<Release> {
    if !installed_as.installs_itself() {
        return None;
    }
    let release = read(data)?.installed?;
    if is_dir_name(&release.dir) && is_newer(&release, me) {
        if program(data, &release.dir).is_file() {
            return Some(release);
        }
        tracing::warn!(
            "version {} is not in {}: the program that was installed first runs",
            release.version,
            versions(data).display()
        );
    }
    forget(data, &Stored::default());
    None
}

/// The machine could not start the program of the version [`newer`] named: the version is
/// forgotten, and `Update.last` says so.
pub fn not_started(data: &Path, release: &Release, error: &str) {
    tracing::error!(
        "version {} could not be started ({error}): the program that was installed first runs",
        release.version
    );
    let last = Last::failed(
        release,
        "not_started",
        format!("the new version's program could not be started: {error}"),
    );
    forget(
        data,
        &Stored {
            installed: None,
            last: Some(last),
        },
    );
}

/// Writes a record that names no version, and removes what lies in `versions/`.
fn forget(data: &Path, stored: &Stored) {
    if let Err(e) = write(data, stored) {
        tracing::error!("the update's record cannot be written: {e}");
    }
    let _ = std::fs::remove_dir_all(versions(data));
}

/// Removes what is left in the data folder: of an install that was cut off (HomeSM was
/// stopped, the power went), the release's file as far as it was fetched and the version as
/// far as it was unpacked; and the version that ran before the installed one.
pub fn sweep(data: &Path, stored: &Stored) {
    let _ = std::fs::remove_file(folder(data).join(DOWNLOAD));
    let Ok(found) = std::fs::read_dir(versions(data)) else {
        return;
    };
    for entry in found.flatten() {
        let name = entry.file_name();
        if stored
            .installed
            .as_ref()
            .is_some_and(|i| name.to_str() == Some(&i.dir))
        {
            continue;
        }
        tracing::info!("{} is not the installed version: it goes", entry.path().display());
        if std::fs::remove_dir_all(entry.path()).is_err() {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}
