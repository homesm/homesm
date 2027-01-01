//! What HomeSM keeps is its own user's alone (running.md, "The data folder";
//! development/security.md, "A program of the administrator's own").
//!
//! On Unix another user of the machine may pass through the data folder,
//! where the folder's own rights allow it: a program of the administrator's
//! own that runs under a user of its own reaches its socket that way
//! (developer.rs). It must find nothing there to read. So:
//!
//! - the core gives itself, and with it the modules it starts, a file mask
//!   that leaves what they create to HomeSM's user alone ([`close_mask`]);
//! - what is in the data folder already when HomeSM starts, whatever made
//!   it (a service that runs beside it), is closed to the
//!   group and to others ([`close`]). The runtime folder, which holds only
//!   sockets with rights of their own, is left as it is.
//!
//! The programs an administrator defines in the Commands module are not
//! HomeSM's files: that module takes back the mask HomeSM was started with
//! ([`restore_mask`]).

use std::path::Path;
use std::sync::OnceLock;

/// Carries the file mask HomeSM was started with, in octal, from the core
/// to the Commands module's process.
pub const MASK_ENV: &str = "HOMESM_SERVICE_UMASK";

static SERVICE_MASK: OnceLock<u32> = OnceLock::new();

/// From here on, what this process and the processes it starts create is
/// readable and writable by HomeSM's user alone (file mask 077). Called once
/// when the program starts as the core, before it makes its folders. The
/// mask it was started with is kept for [`service_mask`].
#[cfg(unix)]
pub fn close_mask() {
    use nix::sys::stat::{Mode, umask};
    let before = umask(Mode::from_bits_truncate(0o077));
    #[allow(clippy::unnecessary_cast)]
    let _ = SERVICE_MASK.set(before.bits() as u32);
}

/// Windows has no file mask: a data folder there is its account's own.
#[cfg(not(unix))]
pub fn close_mask() {}

/// Takes back the file mask HomeSM was started with, before the program starts itself again
/// in its own place: a mask outlives that.
#[cfg(unix)]
pub fn open_mask() {
    use nix::sys::stat::{Mode, umask};
    if let Some(mask) = service_mask() {
        #[allow(clippy::unnecessary_cast)]
        umask(Mode::from_bits_truncate((mask & 0o777) as nix::libc::mode_t));
    }
}

/// The file mask HomeSM was started with, when [`close_mask`] replaced it.
pub fn service_mask() -> Option<u32> {
    SERVICE_MASK.get().copied()
}

/// For the Commands module's process: takes back the file mask HomeSM was
/// started with, which the core passes in [`MASK_ENV`]. The module's own
/// files are in its data folder, which is closed as a whole.
#[cfg(unix)]
pub fn restore_mask() {
    use nix::sys::stat::{Mode, umask};
    let Some(mask) = std::env::var(MASK_ENV)
        .ok()
        .and_then(|m| u32::from_str_radix(m.trim(), 8).ok())
    else {
        return;
    };
    #[allow(clippy::unnecessary_cast)]
    umask(Mode::from_bits_truncate((mask & 0o777) as nix::libc::mode_t));
}

#[cfg(not(unix))]
pub fn restore_mask() {}

/// Closes what is in the data folder to every user but HomeSM's own: each
/// file and folder of its root that belongs to HomeSM's user loses the
/// group's and the others' rights. The runtime folder is left as it is, and
/// so are links and what belongs to another user (the file
/// `developer-modules`, when the machine's administrator wrote it as root).
/// The data folder's own rights are not touched: whether another user may
/// pass through it is the machine's administrator's to say.
#[cfg(unix)]
pub fn close(data_dir: &Path, runtime_dir: &Path) {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let own = nix::unistd::getuid().as_raw();
    let Ok(entries) = std::fs::read_dir(data_dir) else {
        return;
    };
    for path in entries.flatten().map(|e| e.path()) {
        if path == runtime_dir {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        let mode = meta.permissions().mode() & 0o7777;
        if meta.file_type().is_symlink() || meta.uid() != own || mode & 0o077 == 0 {
            continue;
        }
        if let Err(e) = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode & !0o077)) {
            tracing::warn!("{} cannot be closed to other users: {e}", path.display());
        }
    }
}

#[cfg(not(unix))]
pub fn close(_data_dir: &Path, _runtime_dir: &Path) {}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn mode(path: &Path) -> u32 {
        std::fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
    }

    /// Whatever was left open in the data folder's root is closed to the
    /// group and to others; the runtime folder and links are left alone,
    /// and the data folder itself keeps its rights.
    #[test]
    fn what_is_in_the_data_folder_is_closed_to_other_users() {
        let dir = std::env::temp_dir().join(format!("homesm-private-{}", homesm_base::ids::random(8)));
        let run = dir.join("run");
        std::fs::create_dir_all(run.join("developer")).unwrap();
        std::fs::create_dir_all(dir.join("modules/zigbee")).unwrap();
        std::fs::create_dir_all(dir.join("backups")).unwrap();
        std::fs::write(dir.join("home.db"), b"x").unwrap();
        std::fs::write(dir.join("home.db-wal"), b"x").unwrap();
        std::fs::write(dir.join("modules/zigbee/network.json"), b"x").unwrap();
        std::fs::write(dir.join("elsewhere"), b"x").unwrap();
        std::os::unix::fs::symlink(dir.join("elsewhere"), dir.join("link")).unwrap();
        let open =
            |p: &Path, m: u32| std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
        open(&dir, 0o755);
        open(&run, 0o755);
        open(&dir.join("modules"), 0o755);
        open(&dir.join("backups"), 0o750);
        open(&dir.join("home.db"), 0o644);
        open(&dir.join("home.db-wal"), 0o664);
        open(&dir.join("elsewhere"), 0o640);

        close(&dir, &run);

        assert_eq!(mode(&dir.join("home.db")), 0o600);
        assert_eq!(mode(&dir.join("home.db-wal")), 0o600);
        assert_eq!(mode(&dir.join("elsewhere")), 0o600);
        assert_eq!(mode(&dir.join("modules")), 0o700);
        assert_eq!(mode(&dir.join("backups")), 0o700);
        // What lies deeper is behind its closed folder and is not walked.
        assert_eq!(mode(&dir.join("modules/zigbee")) & 0o700, 0o700);
        // The way to the sockets stays as it was, and so does the folder itself.
        assert_eq!(mode(&run), 0o755);
        assert_eq!(mode(&dir), 0o755);
        let _ = std::fs::remove_dir_all(dir);
    }
}
