//! Which build this program is: its number, the commit it was made from, whether its tree had
//! changes not committed, and when it was made (Settings › About, `System.version` and
//! `System.build`; the update's `installed`).
//!
//! The program's own crate builds them in (`crates/homesm/build.rs`, from `HOMESM_VERSION`,
//! `HOMESM_COMMIT` and `HOMESM_MODIFIED`, which `packaging/run.sh` passes) and hands them over
//! first thing at its start ([`set`]). The core reads neither while it is compiled: a new commit
//! or number recompiles that small crate alone, not the core and everything built on it. A
//! program that was never told (a test, which runs right after its build) has the version in
//! `Cargo.toml` and no commit, and counts as built a minute before it first asked.
//!
//! The number is for people and for updates. What an item of the marketplace or a module works
//! with is held against `CARGO_PKG_VERSION`, the version this build is on its way to:
//! `1.0.0-beta.1` can do what `1.0.0` can, though it is the lower number.

use std::sync::OnceLock;

/// This build, as the program's crate knows it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Build {
    /// The build's number: `1.0.0`, `1.0.0-beta.1`, `1.0.0-dev.1`.
    pub version: String,
    /// The commit, up to 12 hexadecimal digits; empty when the build did not know it.
    pub commit: String,
    /// The tree had changes not committed.
    pub modified: bool,
    /// When the build was made, in seconds since 1970.
    pub built: u64,
}

static BUILD: OnceLock<Build> = OnceLock::new();

/// Tells the core which build it is; only the first call holds.
pub fn set(build: Build) {
    let _ = BUILD.set(build);
}

/// This build; when [`set`] was not called first, one with no commit, made a minute before.
pub fn get() -> &'static Build {
    BUILD.get_or_init(|| Build {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        built: u64::try_from(homesm_base::time::now_ms() / 1000)
            .unwrap_or(0)
            .saturating_sub(60),
        ..Build::default()
    })
}

/// The build's number.
pub fn version() -> &'static str {
    &get().version
}

/// The commit, when the build knew it.
pub fn commit() -> Option<&'static str> {
    Some(get().commit.as_str()).filter(|c| !c.is_empty())
}
