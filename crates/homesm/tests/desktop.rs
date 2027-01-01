//! HomeSM on the computer a person sits at (docs/running.md, "On a Linux machine"): started by a
//! file manager it opens a terminal window and the browser, once; a second double-click only
//! shows the page; closing the window stops it in order. And with no one at the machine, the
//! program with no arguments prints its help. Linux only: the terminal and the browser are
//! stand-ins on the PATH.

#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;

const PROGRAM: &str = env!("CARGO_BIN_EXE_homesm");

/// A computer of the test: its data folder, its port, and what stands in for the desktop.
struct Desk {
    dir: PathBuf,
    port: u16,
}

impl Desk {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("homesm-desktop-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let desk = Self { dir, port };
        let told = desk.dir.display().to_string();
        desk.stand_in("xdg-open", &format!("echo \"$@\" >> '{told}/browser'"));
        desk
    }

    fn stand_in(&self, name: &str, does: &str) {
        let file = self.dir.join("bin").join(name);
        std::fs::write(&file, format!("#!/bin/sh\n{does}\n")).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// HomeSM with these arguments in a desktop session, as a file manager starts it: with no
    /// input.
    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(PROGRAM);
        c.args(args)
            .env("PATH", self.dir.join("bin"))
            .env("DISPLAY", ":0")
            .env("HOMESM_DATA", self.dir.join("data"))
            .env("HOMESM_LISTEN", format!("127.0.0.1:{}", self.port))
            .env("HOMESM_LINK_LISTEN", "127.0.0.1:0")
            .env("HOMESM_UPDATES", "")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for name in ["WAYLAND_DISPLAY", "SSH_CONNECTION", "SSH_TTY", "XDG_RUNTIME_DIR"] {
            c.env_remove(name);
        }
        c
    }

    fn answers(&self) -> bool {
        let ask = || -> std::io::Result<String> {
            let mut to = std::net::TcpStream::connect(("127.0.0.1", self.port))?;
            to.write_all(b"GET /api/v1/health HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n")?;
            let mut answer = String::new();
            to.read_to_string(&mut answer)?;
            Ok(answer)
        };
        ask().is_ok_and(|a| a.starts_with("HTTP/1.1 200"))
    }

    fn told(&self, what: &str) -> Vec<String> {
        std::fs::read_to_string(self.dir.join(what))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// 1 from a start on, 0 after a minute and after a stop in order (homesm_core).
    fn starts(&self) -> String {
        std::fs::read_to_string(self.dir.join("data/starts")).unwrap()
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn until(what: &str, mut is: impl FnMut() -> bool) {
    let since = Instant::now();
    while !is() {
        assert!(
            since.elapsed() < Duration::from_secs(60),
            "not within a minute: {what}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn ended(child: &mut Child) -> ExitStatus {
    let since = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        if since.elapsed() > Duration::from_secs(60) {
            let _ = child.kill();
            panic!("the program did not end within a minute");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn signal(child: &Child, which: Signal) {
    kill(Pid::from_raw(i32::try_from(child.id()).unwrap()), which).unwrap();
}

/// The desktop's launcher finds no terminal, and the next one opens the window.
#[test]
fn a_double_click_opens_a_window_and_the_browser() {
    let desk = Desk::new("double-click");
    let told = desk.dir.display().to_string();
    desk.stand_in("xdg-terminal-exec", "exit 3");
    desk.stand_in(
        "x-terminal-emulator",
        &format!("echo \"$@\" >> '{told}/terminal'\necho $$ > '{told}/pid'\nshift\nexec \"$@\""),
    );
    let page = format!("http://localhost:{}/", desk.port);
    let mut click = desk.command(&[]).spawn().unwrap();
    until("the browser", || !desk.told("browser").is_empty());
    assert!(desk.answers(), "the browser opened before HomeSM answered");
    assert_eq!(desk.told("terminal"), [format!("-e {PROGRAM} core --browser")]);
    assert_eq!(desk.told("browser"), [page.as_str()]);
    // The window is HomeSM's home; the program that opened it is not needed any more.
    assert!(ended(&mut click).success());
    assert!(desk.answers());

    // Once more: the page is shown, and no second window or HomeSM starts.
    assert!(ended(&mut desk.command(&[]).spawn().unwrap()).success());
    until("the browser again", || desk.told("browser").len() == 2);
    assert_eq!(desk.told("browser"), [page.as_str(), page.as_str()]);
    assert_eq!(desk.told("terminal").len(), 1);

    assert_eq!(desk.starts(), "1");
    let home = Pid::from_raw(desk.told("pid")[0].parse().unwrap());
    kill(home, Signal::SIGTERM).unwrap();
    until("the stop", || desk.starts() == "0");
}

#[test]
fn with_no_terminal_program_homesm_runs_without_a_window() {
    let desk = Desk::new("no-terminal");
    let mut home = desk.command(&[]).spawn().unwrap();
    until("the browser", || !desk.told("browser").is_empty());
    assert!(desk.answers());
    signal(&home, Signal::SIGTERM);
    assert!(ended(&mut home).success());
}

/// Where one click already opens a file, a double-click starts HomeSM twice: one of the two
/// runs, and the other shows its page.
#[test]
fn two_starts_within_a_moment_are_one_homesm() {
    let desk = Desk::new("twice");
    let mut both = [(); 2].map(|()| {
        desk.command(&["--browser"])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    });
    until("one of them to end", || {
        both.iter_mut().any(|c| c.try_wait().unwrap().is_some())
    });
    let second = usize::from(both[1].try_wait().unwrap().is_some());
    let status = ended(&mut both[second]);
    let mut said = String::new();
    both[second]
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut said)
        .unwrap();
    assert!(status.success(), "{status}: {said}");
    assert!(said.contains("HomeSM already runs on this computer"), "{said}");
    assert!(desk.answers());
    until("the browser for both", || desk.told("browser").len() == 2);
    assert_eq!(desk.starts(), "1", "the second never touched the home");
    signal(&both[1 - second], Signal::SIGTERM);
    assert!(ended(&mut both[1 - second]).success());
}

/// The terminal is gone when HomeSM hears that its window was closed, and with it the place of
/// the log: HomeSM still stops in order.
#[test]
fn closing_the_window_stops_homesm_in_order() {
    let desk = Desk::new("window");
    let window = nix::pty::openpty(None, None).unwrap();
    let mut home = desk
        .command(&["core"])
        .stdin(window.slave.try_clone().unwrap())
        .stderr(window.slave)
        .spawn()
        .unwrap();
    until("HomeSM", || desk.answers());
    assert_eq!(desk.starts(), "1");
    drop(window.master);
    signal(&home, Signal::SIGHUP);
    let status = ended(&mut home);
    assert!(status.success(), "{status}");
    assert_eq!(desk.starts(), "0");
    assert!(desk.told("browser").is_empty(), "`homesm core` opens no browser");
}

/// Another program has the port: HomeSM says so, and its page is not shown as HomeSM's.
#[test]
fn another_programs_page_is_not_opened() {
    let desk = Desk::new("port");
    let _other = std::net::TcpListener::bind(("127.0.0.1", desk.port)).unwrap();
    let home = desk
        .command(&["--browser"])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let out = home.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(said.contains("cannot listen on"), "{said}");
    assert!(said.contains("Another program uses this port."), "{said}");
    assert!(desk.told("browser").is_empty());
}

#[test]
fn with_no_one_at_the_machine_the_help_is_printed() {
    let desk = Desk::new("help");
    let far = |c: &mut Command| {
        c.env("SSH_CONNECTION", "192.0.2.1 50000 192.0.2.2 22");
    };
    let none = |c: &mut Command| {
        c.env_remove("DISPLAY");
    };
    for around in [&far as &dyn Fn(&mut Command), &none] {
        let mut c = desk.command(&[]);
        around(&mut c);
        let out = c.stdout(Stdio::piped()).stderr(Stdio::piped()).output().unwrap();
        let said = String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned();
        assert!(said.contains("usage: homesm <role>"), "{said}");
    }
    assert!(!Path::new(&desk.dir.join("data")).exists());
    assert!(desk.told("terminal").is_empty());
}
