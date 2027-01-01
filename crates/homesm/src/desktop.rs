//! HomeSM on the computer a person sits at: started by a double-click, it opens the browser at
//! its own address (`--browser`).
//!
//! A file manager starts a program with no arguments, so a start with none is taken for a
//! double-click where a person sits at the machine ([`no_arguments`]): on Windows always, where
//! HomeSM then has no window but an icon next to the clock (tray/mod.rs), on
//! macOS in Terminal, where Finder opens it, and on Linux in a desktop session. A Linux file
//! manager gives the program no window; it opens one itself, a terminal with HomeSM in it
//! ([`open_window`]), so that the log is seen and closing the window stops HomeSM. Over ssh,
//! from a service manager and in a container no one sits there, and the help is printed.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

/// The option of the core that opens the browser once HomeSM answers.
pub const BROWSER: &str = "--browser";

/// Tells the version an update installed that it was started with [`BROWSER`]. Not on its
/// command line: HomeSM starts itself again with that one, and the browser opens once.
#[cfg(unix)]
pub const BROWSER_ENV: &str = "HOMESM_BROWSER";

/// What a start with no arguments does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoArguments {
    /// The core runs here, and the browser opens.
    Run,
    /// A terminal window opens, and the core runs in it.
    Window,
    /// The help is printed.
    Help,
}

/// What [`no_arguments`] looks at, apart from the system.
#[derive(Debug, Clone, Copy, Default)]
struct Around {
    /// Standard input is a terminal.
    terminal: bool,
    /// There is a graphical session (`DISPLAY`, `WAYLAND_DISPLAY`).
    session: bool,
    /// The person sits at another machine (ssh).
    far: bool,
}

pub fn no_arguments() -> NoArguments {
    let set = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    decide(
        std::env::consts::OS,
        Around {
            terminal: std::io::IsTerminal::is_terminal(&std::io::stdin()),
            session: set("WAYLAND_DISPLAY") || set("DISPLAY"),
            far: set("SSH_CONNECTION") || set("SSH_TTY"),
        },
    )
}

fn decide(os: &str, around: Around) -> NoArguments {
    match (os, around) {
        ("windows", _) => NoArguments::Run,
        (_, Around { far: true, .. }) => NoArguments::Help,
        ("macos", Around { terminal: true, .. }) => NoArguments::Run,
        (
            "linux",
            Around {
                session: true,
                terminal,
                ..
            },
        ) if terminal => NoArguments::Run,
        ("linux", Around { session: true, .. }) => NoArguments::Window,
        _ => NoArguments::Help,
    }
}

/// The command line without `option`, and whether it was there.
pub fn without(args: Vec<String>, option: &str) -> (Vec<String>, bool) {
    let all = args.len();
    let rest: Vec<String> = args.into_iter().filter(|a| a != option).collect();
    let asked = rest.len() < all;
    (rest, asked)
}

/// Where this machine reaches HomeSM, from the address it is told to answer on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    /// What a connection is made to.
    at: SocketAddr,
    /// What the browser opens.
    pub url: String,
}

/// The page of a HomeSM with this command line. None where its address says too little: a name
/// in place of a number, or port 0, which leaves the port to the machine.
pub fn page(args: &[String]) -> Option<Page> {
    let told = args
        .iter()
        .rposition(|a| a == "--listen")
        .and_then(|i| args.get(i + 1));
    let listen = told.cloned().or_else(|| std::env::var("HOMESM_LISTEN").ok());
    page_of(listen.as_deref().unwrap_or("0.0.0.0:8080"))
}

fn page_of(listen: &str) -> Option<Page> {
    let listen: SocketAddr = listen.parse().ok()?;
    let port = Some(listen.port()).filter(|p| *p != 0)?;
    let ip = match listen.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        ip => ip,
    };
    let at = SocketAddr::new(ip, port);
    let url = if ip.is_loopback() {
        format!("http://localhost:{port}/")
    } else {
        format!("http://{at}/")
    };
    Some(Page { at, url })
}

/// Whether a HomeSM answers at `page`: another one of this machine, which a second
/// double-click then shows.
pub fn runs_already(page: &Page) -> bool {
    let wait = Duration::from_secs(2);
    // This machine answers itself at once; Windows tries 2 s where nothing listens.
    let reach = if page.at.ip().is_loopback() {
        Duration::from_millis(300)
    } else {
        wait
    };
    let ask = || -> std::io::Result<String> {
        let mut to = TcpStream::connect_timeout(&page.at, reach)?;
        to.set_read_timeout(Some(wait))?;
        to.set_write_timeout(Some(wait))?;
        let host = page.at;
        write!(
            to,
            "GET /api/v1/health HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
        )?;
        let mut answer = String::new();
        to.take(4096).read_to_string(&mut answer)?;
        Ok(answer)
    };
    ask().is_ok_and(|answer| is_homesm(&answer))
}

/// The answer of HomeSM's health: its body, and a header that is on every answer of
/// HomeSM (homesm_core::web::headers).
fn is_homesm(answer: &str) -> bool {
    answer.split_once("\r\n\r\n").is_some_and(|(head, body)| {
        let head = head.to_ascii_lowercase();
        head.starts_with("http/1.1 200") && head.contains("\r\nx-robots-tag:") && body.contains("\"status\":")
    })
}

/// Opens the browser at `page`. On Unix in a process group of its own: what closes HomeSM's
/// window, or Ctrl+C in it, does not reach a browser that was started here.
pub fn show(page: &Page) -> std::io::Result<Child> {
    let mut open = if cfg!(windows) {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "start", ""]);
        cmd
    } else if cfg!(target_os = "macos") {
        Command::new("/usr/bin/open")
    } else {
        Command::new("xdg-open")
    };
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut open, 0);
    open.arg(&page.url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}

#[cfg(unix)]
pub use unix::{Turn, browse_when_it_answers, hold_window, open_window, take_turn};

#[cfg(unix)]
mod unix {
    use super::*;
    use std::fs::{File, TryLockError};
    use std::io::IsTerminal;
    use std::os::unix::process::CommandExt;
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// The terminal programs a window is opened with, each with what stands before the command
    /// it runs: the desktop's own choice first (the freedesktop launcher, Debian's alternative),
    /// then those of the desktops.
    const TERMINALS: &[(&str, &[&str])] = &[
        ("xdg-terminal-exec", &[]),
        ("x-terminal-emulator", &["-e"]),
        ("ptyxis", &["--new-window", "--"]),
        ("kgx", &["--"]),
        ("gnome-terminal", &["--"]),
        ("konsole", &["-e"]),
        ("xfce4-terminal", &["-x"]),
        ("mate-terminal", &["-x"]),
        ("qterminal", &["-e"]),
        ("xterm", &["-e"]),
    ];

    /// Opens a terminal window in which this program runs the core and opens the browser, and
    /// says whether there is one. A terminal program that cannot open its window ends at once
    /// with an error, as the freedesktop launcher does where it finds no terminal: then the next
    /// one is asked. One that can goes on, or ends well once its own server has the window.
    pub fn open_window(program: &Path) -> bool {
        TERMINALS.iter().any(|(terminal, before)| {
            let window = Command::new(terminal)
                .args(*before)
                .arg(program)
                .args(["core", BROWSER])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .process_group(0)
                .spawn();
            let Ok(mut window) = window else { return false };
            for _ in 0..30 {
                match window.try_wait() {
                    Ok(Some(ended)) => return ended.success(),
                    Ok(None) => std::thread::sleep(Duration::from_millis(100)),
                    Err(_) => break,
                }
            }
            true
        })
    }

    /// Whose start it is ([`take_turn`]).
    pub enum Turn {
        /// This one's, for as long as it keeps the file.
        Mine(Option<File>),
        /// Another HomeSM, started a moment before, answers at the page by now.
        Theirs,
    }

    /// Two starts within a moment, as by a double-click where one click already opens a file,
    /// are one: the second waits here, before it touches the home, until the first answers, or
    /// has ended without. Where the file cannot be locked, every start goes on.
    pub fn take_turn(runtime_dir: &Path, page: &Page) -> Turn {
        let name = format!("page-{}.lock", page.at.port());
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(runtime_dir.join(name));
        let Ok(file) = file else { return Turn::Mine(None) };
        loop {
            match file.try_lock() {
                Ok(()) => return Turn::Mine(Some(file)),
                Err(TryLockError::Error(_)) => return Turn::Mine(None),
                Err(TryLockError::WouldBlock) => {}
            }
            if runs_already(page) {
                return Turn::Theirs;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Ends the wait of [`browse_when_it_answers`] when it goes out of scope: a HomeSM that
    /// could not start opens no browser.
    pub struct Waiting(Arc<AtomicBool>);

    impl Drop for Waiting {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    /// Opens the browser once this HomeSM answers at `page`, and says in the window where it is
    /// and how it is stopped. Not when something answers there before HomeSM does: then it is
    /// another program's page, and HomeSM says that it cannot have the address.
    pub fn browse_when_it_answers(page: Page) -> Waiting {
        let over = Arc::new(AtomicBool::new(false));
        let waiting = Waiting(over.clone());
        if TcpStream::connect_timeout(&page.at, Duration::from_secs(1)).is_ok() {
            return waiting;
        }
        std::thread::spawn(move || {
            while TcpStream::connect_timeout(&page.at, Duration::from_secs(1)).is_err() {
                std::thread::sleep(Duration::from_millis(100));
                if over.load(Ordering::Relaxed) {
                    return;
                }
            }
            let mut told = format!(
                "\nHomeSM runs, and its page opens in your browser. If it does not, open {}\n",
                page.url
            );
            if std::io::stderr().is_terminal() {
                told.push_str("To stop HomeSM, close this window or press Ctrl+C in it.\n");
            }
            let _ = writeln!(std::io::stderr(), "{told}");
            if let Ok(mut browser) = show(&page) {
                let _ = browser.wait();
            }
        });
        waiting
    }

    /// A Linux terminal window closes with its program: after a start that failed, what went
    /// wrong stays readable until Enter is pressed. macOS's Terminal keeps its window.
    pub fn hold_window() {
        if cfg!(target_os = "linux") && std::io::stdin().is_terminal() {
            eprintln!("\nPress Enter to close this window.");
            let _ = std::io::stdin().read_line(&mut String::new());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A start with no arguments runs HomeSM where a person sits at the machine, and prints
    /// the help everywhere else.
    #[test]
    fn a_start_with_no_arguments() {
        let nothing = Around::default();
        let terminal = Around {
            terminal: true,
            ..nothing
        };
        let session = Around {
            session: true,
            ..nothing
        };
        let both = Around {
            terminal: true,
            session: true,
            far: false,
        };
        let ssh = |around: Around| Around { far: true, ..around };
        for (os, around, does) in [
            ("windows", nothing, NoArguments::Run),
            // Finder opens Terminal; a launch agent has none.
            ("macos", terminal, NoArguments::Run),
            ("macos", nothing, NoArguments::Help),
            ("macos", ssh(terminal), NoArguments::Help),
            // A file manager, a terminal of the desktop, a console, a service manager.
            ("linux", session, NoArguments::Window),
            ("linux", both, NoArguments::Run),
            ("linux", terminal, NoArguments::Help),
            ("linux", nothing, NoArguments::Help),
            // ssh with the far machine's screen passed on.
            ("linux", ssh(both), NoArguments::Help),
            ("android", terminal, NoArguments::Help),
        ] {
            assert_eq!(decide(os, around), does, "{os} {around:?}");
        }
    }

    #[test]
    fn the_browser_option_is_taken_off_the_command_line() {
        let args = |v: &[&str]| v.iter().map(ToString::to_string).collect::<Vec<_>>();
        assert_eq!(
            without(args(&["--safe-mode", BROWSER, "--data", "x"]), BROWSER),
            (args(&["--safe-mode", "--data", "x"]), true)
        );
        assert_eq!(
            without(args(&["--safe-mode"]), BROWSER),
            (args(&["--safe-mode"]), false)
        );
    }

    /// The browser is sent to this machine where HomeSM answers on every address of it, and to
    /// the one address it answers on else.
    #[test]
    fn the_page_of_an_address() {
        let of = |listen: &str| page_of(listen).map(|p| (p.at.to_string(), p.url));
        let is = |at: &str, url: &str| Some((at.to_owned(), url.to_owned()));
        assert_eq!(of("0.0.0.0:8080"), is("127.0.0.1:8080", "http://localhost:8080/"));
        assert_eq!(
            of("127.0.0.1:8085"),
            is("127.0.0.1:8085", "http://localhost:8085/")
        );
        assert_eq!(of("[::]:8080"), is("[::1]:8080", "http://localhost:8080/"));
        assert_eq!(of("192.0.2.7:80"), is("192.0.2.7:80", "http://192.0.2.7:80/"));
        assert_eq!(of("127.0.0.1:0"), None);
        assert_eq!(of("home.example:8080"), None);
        let told = ["--listen", "127.0.0.1:1", "--listen", "127.0.0.1:2"].map(str::to_owned);
        assert_eq!(page(&told).map(|p| p.url).as_deref(), Some("http://localhost:2/"));
    }

    #[test]
    fn another_programs_answer_is_not_homesm() {
        let homesm = "HTTP/1.1 200 OK\r\nX-Robots-Tag: noindex\r\n\r\n{\"status\":\"ok\"}";
        assert!(is_homesm(homesm));
        assert!(!is_homesm(
            "HTTP/1.1 200 OK\r\nserver: x\r\n\r\n{\"status\":\"ok\"}"
        ));
        assert!(!is_homesm(&homesm.replace("200 OK", "404 Not Found")));
        assert!(!is_homesm(""));
    }
}
