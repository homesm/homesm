//! Hands the core the list of crawlers the home's pages refuse, `contracts/crawlers.txt`,
//! one name a line, as `$OUT_DIR/crawlers.txt`. A build outside the repository's tree names the
//! list's file in `HOMESM_CRAWLERS`. A build fails when the list is not found or names no
//! crawler: a home always refuses them, so a program that would refuse nobody is not built.
//!
//! The commit and the time of the build are not the core's: the program's own crate builds them
//! in (`crates/homesm/build.rs`, `this_build`), so that a new commit does not recompile the core.

use std::path::PathBuf;

fn main() {
    crawlers();
}

/// Copies `contracts/crawlers.txt` (or the file `HOMESM_CRAWLERS` names) to `$OUT_DIR`; ends the
/// build with an error when there is no such file or it names no crawler.
fn crawlers() {
    println!("cargo:rerun-if-env-changed=HOMESM_CRAWLERS");
    let named = std::env::var_os("HOMESM_CRAWLERS").filter(|p| !p.is_empty());
    let list = match &named {
        Some(path) => PathBuf::from(path),
        None => PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default())
            .join("../../contracts/crawlers.txt"),
    };
    println!("cargo:rerun-if-changed={}", list.display());
    let text = match std::fs::read_to_string(&list) {
        Ok(text) => text,
        Err(e) => fail(&format!(
            "the list of crawlers a home refuses could not be read from {}: {e}. A build \
             outside the repository's tree names the list's file in HOMESM_CRAWLERS \
             (docs/development/release.md, \"One build\").",
            list.display()
        )),
    };
    let names = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .count();
    if names == 0 {
        fail(&format!(
            "the list of crawlers a home refuses, {}, names no crawler.",
            list.display()
        ));
    }
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap_or_default()).join("crawlers.txt");
    if let Err(e) = std::fs::write(&out, text) {
        fail(&format!(
            "the list of crawlers could not be written to {}: {e}",
            out.display()
        ));
    }
}

/// Ends the build script with the reason, which cargo shows with the failed build.
fn fail(why: &str) -> ! {
    eprintln!("error: {why}");
    std::process::exit(1)
}
