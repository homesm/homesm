//! Installing a release, after an administrator confirmed it (architecture.md, A78): it is
//! downloaded, checked, unpacked into the data folder, the home is backed up, and HomeSM
//! restarts into it.
//!
//! Until HomeSM restarts nothing of the running home changes: the release's file and the
//! unpacked version lie in folders of their own in the data folder, and a step that fails
//! removes them and says why (`Update.last`, outcome `failed`).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use homesm_base::time::now_ms;
use homesm_lists::{Channel, ChannelFile, Compared};
use homesm_modkit::https::Client;

use super::state::{self, DOWNLOAD, Last, PROGRAM, Release, Stored};
use super::{Options, Progress, changed, compared, fetch, installs_itself, read_channel, unpack};
use crate::api::ApiError;
use crate::core::{Core, lock};

/// The time the new program has to say its version, before anything is replaced.
const VERSION_TIMEOUT: Duration = Duration::from_secs(20);
/// Progress of a download is pushed at most this often.
const PUSH_EVERY_MS: i64 = 1000;

/// Why an install stopped: `Update.last.reason` and its detail.
type Stopped = (&'static str, String);

/// Begins an install of the release the channel offers: checks that it may be installed here
/// and now, says so in the status, and leaves the work to a task.
pub(super) fn begin(core: &Arc<Core>, version: &str, build: &str) -> Result<(), ApiError> {
    let options = core.update.options();
    if !installs_itself(core, &options) {
        return Err(ApiError::conflict("this HomeSM does not install its own updates"));
    }
    let release = {
        let mut s = lock(&core.update.status);
        if s.install.is_some() {
            return Err(ApiError::conflict("an install is in progress"));
        }
        let Some(offered) = s
            .offered
            .as_ref()
            .filter(|c| c.version.to_string() == version && c.build == build)
        else {
            return Err(ApiError::conflict(
                "the channel does not offer this version: look again",
            ));
        };
        let Some(size) = offered.file_for(options.installed_as.platform()).map(|f| f.size) else {
            return Err(ApiError::conflict("the release holds no file for this machine"));
        };
        let release = Release {
            version: version.to_owned(),
            build: build.to_owned(),
            made: offered.made,
            dir: state::dir_name(version, build),
        };
        s.install = Some(Progress {
            version: release.version.clone(),
            build: release.build.clone(),
            state: "downloading",
            done: 0,
            total: size,
        });
        release
    };
    changed(core);
    tokio::spawn(run(core.clone(), options, release));
    Ok(())
}

async fn run(core: Arc<Core>, options: Options, release: Release) {
    let _one = core.update.working.lock().await;
    tracing::info!("installing version {} ({})", release.version, release.build);
    let data = core.cfg.data_dir.clone();
    match steps(&core, &options, &release).await {
        Ok(()) => {
            step(&core, "restarting");
            core.request_restart();
        }
        Err((reason, detail)) => {
            tracing::warn!(
                "version {} ({}) was not installed: {detail}",
                release.version,
                release.build
            );
            let _ = std::fs::remove_file(state::folder(&data).join(DOWNLOAD));
            let _ = std::fs::remove_dir_all(state::versions(&data).join(&release.dir));
            let stored = {
                let mut s = lock(&core.update.status);
                s.install = None;
                s.stored.last = Some(Last::failed(&release, reason, detail));
                s.stored.clone()
            };
            if let Err(e) = state::write(&data, &stored) {
                tracing::warn!("the update's record cannot be written: {e}");
            }
            changed(&core);
        }
    }
}

/// Says which step the install is at.
fn step(core: &Core, state: &'static str) {
    if let Some(p) = lock(&core.update.status).install.as_mut() {
        p.state = state;
    }
    changed(core);
}

async fn steps(core: &Arc<Core>, options: &Options, release: &Release) -> Result<(), Stopped> {
    let data = core.cfg.data_dir.clone();
    // The channel's file, read again: what is installed is what it offers now.
    let channel = lock(&core.update.status).channel;
    let fresh: Channel = match read_channel(options, channel).await {
        Ok((document, _)) => document,
        Err(p) if p.code == "unreachable" => return Err(("download", p.message)),
        Err(p) => return Err(("changed", p.message)),
    };
    let offers = fresh.version.to_string() == release.version
        && fresh.build == release.build
        && compared(&fresh, &lock(&core.update.status).stored, options) == Compared::Newer;
    let file: ChannelFile = match fresh.file_for(options.installed_as.platform()) {
        Some(f) if offers => f.clone(),
        _ => return Err(("changed", "the channel no longer offers this build".into())),
    };
    if let Some(p) = lock(&core.update.status).install.as_mut() {
        p.total = file.size;
    }

    // The release's file, never more bytes than the channel file states.
    let folder = state::folder(&data);
    std::fs::create_dir_all(&folder).map_err(|e| ("storage", format!("{}: {e}", folder.display())))?;
    let download = folder.join(DOWNLOAD);
    let client = Client::with_extra_roots(Vec::new(), options.extra_roots.clone());
    let fetched = fetch::download(&client, &file.url, &download, file.size, |done| {
        let now = now_ms();
        let push = {
            let mut s = lock(&core.update.status);
            if let Some(p) = s.install.as_mut() {
                p.done = done;
            }
            let due = now - s.pushed >= PUSH_EVERY_MS;
            if due {
                s.pushed = now;
            }
            due
        };
        if push {
            changed(core);
        }
    })
    .await;
    let (sha512, size) = match fetched {
        Ok(found) => found,
        Err(fetch::Refused::TooLarge) => {
            return Err((
                "too_large",
                format!(
                    "more than the {} bytes the channel's file states arrived",
                    file.size
                ),
            ));
        }
        Err(fetch::Refused::Fetch(e)) => return Err(("download", e)),
        Err(fetch::Refused::Storage(e)) => return Err(("storage", e)),
    };
    if !file.is(&sha512, size) {
        return Err((
            "checksum",
            format!(
                "the file is not the release's: {size} bytes arrived, {} are stated, and its SHA-512 must be {}",
                file.size, file.sha512
            ),
        ));
    }

    // Unpacked beside the version that runs. The record names it last, so that what a stop
    // leaves half done is no version (state.rs, `sweep`).
    step(core, "unpacking");
    let dir = state::versions(&data).join(&release.dir);
    let _ = std::fs::remove_dir_all(&dir);
    let (from, into) = (download.clone(), dir.clone());
    let unpacked = tokio::task::spawn_blocking(move || unpack::unpack(&from, &into))
        .await
        .map_err(|e| ("storage", e.to_string()))?;
    let _ = std::fs::remove_file(&download);
    match unpacked {
        Ok(_) => {}
        Err(unpack::Refused::Archive(e)) => return Err(("archive", e)),
        Err(unpack::Refused::Storage(e)) => return Err(("storage", e)),
    }
    if !dir.join(PROGRAM).is_file() || !dir.join("ui").join("index.html").is_file() {
        return Err((
            "archive",
            "the archive holds no HomeSM program with its web UI".into(),
        ));
    }
    said_version(&dir.join(PROGRAM), &release.version).await?;

    // The home as it is before the new version opens it.
    step(core, "backing_up");
    crate::backup::make(core).await.map_err(|e| ("backup", e))?;

    // From here the next start runs the new version (state.rs).
    let stored = Stored {
        installed: Some(release.clone()),
        last: Some(Last::installed(release)),
    };
    state::write(&data, &stored).map_err(|e| ("storage", e))
}

/// Starts the new program once, to say its version: a program that does not run on this
/// machine, or is another version than the release names, is found before HomeSM stops.
async fn said_version(program: &Path, version: &str) -> Result<(), Stopped> {
    let run = tokio::process::Command::new(program)
        .arg("version")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = match tokio::time::timeout(VERSION_TIMEOUT, run).await {
        Ok(Ok(output)) => output,
        Ok(Err(e)) => return Err(("cannot_run", format!("the new program could not be started: {e}"))),
        Err(_) => {
            return Err((
                "cannot_run",
                "the new program did not say its version in time".into(),
            ));
        }
    };
    let said = String::from_utf8_lossy(&output.stdout);
    if output.status.success() && said.trim() == format!("homesm {version}") {
        Ok(())
    } else {
        Err((
            "cannot_run",
            format!(
                "the new program does not say that it is homesm {version} ({}, {:?})",
                output.status,
                said.trim().chars().take(80).collect::<String>()
            ),
        ))
    }
}
