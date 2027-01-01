//! Which build this program is, for Settings › About and its updates: its number, the commit
//! it was made from and when (`homesm_core::this_build`, handed over first thing in `main`).
//!
//! A release's jobs give the number (`HOMESM_VERSION`, such as `1.0.0-beta.1`;
//! `packaging/version.sh` refuses one that does not belong to the version in `Cargo.toml`); a
//! build without it has that version. So one commit is built as a dev build, as a beta and as
//! the stable release, and nothing but this crate is compiled for the number.
//!
//! `packaging/run.sh` passes the commit (`HOMESM_COMMIT`, and `HOMESM_MODIFIED` for a tree with
//! changes not committed); the time is when this script last ran, which is when the commit or
//! that mark changed. A build without them has no commit and the time of its first build.
//!
//! This script is the program's crate's, not the core's: a new commit recompiles this small
//! crate alone, not the core and everything built on it (a check of every commit otherwise
//! compiled the core three times over again).
//!
//! The program for Windows also takes its icon, its name in the Task Manager and its manifest
//! from here (`windows`).

use std::time::{SystemTime, UNIX_EPOCH};

fn main() {
    println!("cargo:rerun-if-env-changed=HOMESM_VERSION");
    println!("cargo:rerun-if-env-changed=HOMESM_COMMIT");
    println!("cargo:rerun-if-env-changed=HOMESM_MODIFIED");
    let version = std::env::var("HOMESM_VERSION")
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var("CARGO_PKG_VERSION").ok())
        .unwrap_or_default();
    let commit = std::env::var("HOMESM_COMMIT").unwrap_or_default();
    let commit: String = commit.chars().filter(char::is_ascii_hexdigit).take(12).collect();
    let modified = std::env::var("HOMESM_MODIFIED").is_ok_and(|m| !m.is_empty());
    let built = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    println!("cargo:rustc-env=HOMESM_BUILD_VERSION={version}");
    println!("cargo:rustc-env=HOMESM_BUILD_COMMIT={commit}");
    println!(
        "cargo:rustc-env=HOMESM_BUILD_MODIFIED={}",
        if modified { "1" } else { "" }
    );
    println!("cargo:rustc-env=HOMESM_BUILD_TIME={built}");
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows")
        && let Err(e) = windows(&version)
    {
        println!("cargo::error=the icon and the manifest of homesm.exe: {e}");
    }
}

/// Functions of Windows (from version 1803 on) that winsafe names and zig's list of user32.dll
/// does not have yet.
const USER32: &str = "LIBRARY user32.dll
EXPORTS
GetDialogDpiChangeBehavior
GetThreadDpiHostingBehavior
GetWindowDpiHostingBehavior
SetDialogDpiChangeBehavior
SetThreadDpiHostingBehavior
";

/// Runs one of MinGW's tools, which the builder has.
fn mingw(tool: &str, args: &[&std::ffi::OsStr]) -> Result<(), String> {
    let tool = format!("x86_64-w64-mingw32-{tool}");
    let ended = std::process::Command::new(&tool).args(args).status();
    match ended {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!("{tool}: {status}")),
        Err(e) => Err(format!("{tool}: {e}")),
    }
}

/// What Windows shows of `homesm.exe` and reads of it, from `packaging/windows/`, made into an
/// object file, and the functions of [`USER32`] for the linker.
fn windows(version: &str) -> Result<(), String> {
    let var = |name: &str| std::env::var(name).map_err(|e| format!("{name}: {e}"));
    let out = std::path::PathBuf::from(var("OUT_DIR")?);
    let files = std::path::Path::new(&var("CARGO_MANIFEST_DIR")?).join("../../packaging/windows");
    let named = |file: &str| {
        let path = files.join(file);
        println!("cargo:rerun-if-changed={}", path.display());
        path.display().to_string().replace('\\', "/")
    };
    let (icon, manifest) = (named("homesm.ico"), named("homesm.exe.manifest"));
    // Windows' own form of a version is four numbers; the words beside it are ours.
    let mut numbers = version.split(['.', '-']).map(|n| n.parse::<u16>().unwrap_or(0));
    let mut number = || numbers.next().unwrap_or(0);
    let numbers = format!("{},{},{},0", number(), number(), number());
    let script = format!(
        r#"1 ICON "{icon}"
1 24 "{manifest}"
1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "FileDescription", "HomeSM"
      VALUE "ProductName", "HomeSM"
      VALUE "FileVersion", "{version}"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x0409, 1200
  END
END
"#
    );
    let (script_file, object) = (out.join("homesm.rc"), out.join("homesm.res.o"));
    std::fs::write(&script_file, script).map_err(|e| e.to_string())?;
    // `cat`: the script is whole, and the builder has no C preprocessor for Windows.
    let options = ["--preprocessor", "cat", "--codepage", "65001", "-O", "coff"];
    let mut args: Vec<&std::ffi::OsStr> = options.iter().map(AsRef::as_ref).collect();
    args.extend([script_file.as_os_str(), object.as_os_str()]);
    mingw("windres", &args)?;
    println!("cargo:rustc-link-arg-bins={}", object.display());

    let (names, library) = (out.join("user32.def"), out.join("libuser32_more.a"));
    std::fs::write(&names, USER32).map_err(|e| e.to_string())?;
    mingw(
        "dlltool",
        &["-d".as_ref(), names.as_ref(), "-l".as_ref(), library.as_ref()],
    )?;
    println!("cargo:rustc-link-arg={}", library.display());
    Ok(())
}
