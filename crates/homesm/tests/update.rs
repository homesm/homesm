//! The program the machine starts gives way to the version an update
//! installed in the data folder (docs/running.md, "Updates of HomeSM"): the
//! same process goes on as that version, with the command line as it came;
//! and when the machine cannot start the version's program, the program runs
//! itself, forgets the version and says so. Linux only: on Windows the
//! program starts the version and waits for it.

#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use homesm_core::update::state::{self, Release, Stored};

/// A data folder, its path with a space in it, in which an update installed `program` as the
/// version 99.0.0.
fn updated(name: &str, program: &[u8], mode: u32) -> (PathBuf, PathBuf) {
    let data = std::env::temp_dir().join(format!("homesm update {name} {}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    let release = Release {
        version: "99.0.0".into(),
        build: "abcdef0".into(),
        made: 1,
        dir: state::dir_name("99.0.0", "abcdef0"),
    };
    let file = state::program(&data, &release.dir);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, program).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
    let stored = Stored {
        installed: Some(release),
        last: None,
    };
    state::write(&data, &stored).unwrap();
    (data, file)
}

fn start(data: &Path, listen: &str) -> Child {
    Command::new(env!("CARGO_BIN_EXE_homesm"))
        .args(["core", "--listen", listen, "--an-option", "of a later version"])
        // As a program started without --data, which keeps its folder.
        .env("HOMESM_DATA", data)
        .env("HOMESM_INSTALLED_AS", "image")
        .env("HOMESM_UPDATES", "")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

/// What the program said, once it ended by itself: at most a minute.
fn ended(mut core: Child) -> (Option<i32>, String) {
    let since = Instant::now();
    while core.try_wait().unwrap().is_none() {
        if since.elapsed() > Duration::from_secs(60) {
            core.kill().unwrap();
            panic!("the program did not end by itself");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = core.wait_with_output().unwrap();
    let said = [out.stdout, out.stderr].concat();
    (out.status.code(), String::from_utf8_lossy(&said).into_owned())
}

#[test]
fn the_installed_version_goes_on_in_the_same_process() {
    let script = b"#!/bin/sh\necho \"pid $$\"\nprintf '<%s>' \"$@\"\necho\necho \"$HOMESM_LAUNCHED|$HOMESM_INSTALLED_AS|$HOMESM_DATA|$HOMESM_ENTRY\"\nexit 7\n";
    let (data, _) = updated("runs", script, 0o755);
    let core = start(&data, "127.0.0.1:1");
    let pid = core.id();
    let (code, said) = ended(core);
    assert_eq!(code, Some(7), "{said}");
    for line in [
        format!("pid {pid}\n"),
        "<core><--listen><127.0.0.1:1><--an-option><of a later version>\n".into(),
        format!(
            "99.0.0-abcdef0|image|{}|{}\n",
            data.display(),
            env!("CARGO_BIN_EXE_homesm")
        ),
    ] {
        assert!(said.contains(&line), "{line}: {said}");
    }
    let _ = std::fs::remove_dir_all(&data);
}

/// The installed version hears beside the command line that the browser is to open, and its
/// command line, with which HomeSM starts itself again, does not ask for it.
#[test]
fn the_installed_version_is_told_to_open_the_browser_once() {
    let script = b"#!/bin/sh\nprintf '<%s>' \"$@\"\necho \"|$HOMESM_BROWSER\"\n";
    let (data, _) = updated("browser", script, 0o755);
    let out = Command::new(env!("CARGO_BIN_EXE_homesm"))
        .args(["--browser", "--listen", "127.0.0.1:1"])
        .env("HOMESM_DATA", &data)
        .env("HOMESM_INSTALLED_AS", "archive")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(said.contains("<core><--listen><127.0.0.1:1>|1\n"), "{said}");
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn a_version_the_machine_cannot_start_is_forgotten_and_said() {
    let (data, file) = updated("broken", b"no program", 0o644);
    let (code, said) = ended(start(&data, "127.0.0.1:1"));
    // This program reads the command line then, and refuses what it does not know.
    assert_eq!(code, Some(2), "{said}");
    assert!(said.contains("unknown option '--an-option'"), "{said}");
    assert!(!file.exists());
    let stored = state::read(&data).unwrap();
    assert!(stored.installed.is_none());
    let last = stored.last.unwrap();
    assert_eq!(
        (
            last.version.as_str(),
            last.outcome.as_str(),
            last.reason.as_deref()
        ),
        ("99.0.0", state::FAILED, Some("not_started"))
    );
    let _ = std::fs::remove_dir_all(&data);
}
