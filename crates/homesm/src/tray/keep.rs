//! The program that stays while HomeSM runs with no window: it starts the core, and again when
//! the core asks for it, writes down what it says, and asks it to stop.

use std::convert::Infallible;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Child;
use tokio::sync::Notify;
use tokio::task::{JoinHandle, spawn_blocking};

use super::TRAY;
use super::autostart::Autostart;
use super::icon::{self, Icon, Menu};
use super::log::Log;
use super::words::{self, Words};
use crate::desktop::{self, BROWSER, Page};

/// Tells the program started by [`windowless`] that it is the one that stays.
pub const STAYS_ENV: &str = "HOMESM_TRAY";
/// Windows gives the program a console that no one sees. Not none at all: each module would
/// then open a window of its own.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// An orderly stop takes a few seconds; after this long the core is ended.
const STOP_MOST: Duration = Duration::from_secs(30);
/// A core that ended sooner did not start, as the core itself counts it (the file `starts`).
const STARTED: Duration = Duration::from_secs(60);

/// Runs HomeSM with no window, and with `browser` opens the browser at it.
pub fn start(args: &[String], entry: &Path, browser: bool) -> ExitCode {
    if std::env::var_os(STAYS_ENV).is_none() {
        return windowless(args, entry, browser);
    }
    let words = words::of_windows();
    let page = desktop::page(args);
    let title = page.as_ref().map_or("HomeSM", |page| &page.url).to_owned();
    // A second double-click while the first one's HomeSM is still starting.
    if icon::is_there(&title) {
        return ExitCode::SUCCESS;
    }
    let rt = match crate::runtime() {
        Ok(rt) => rt,
        Err(e) => {
            icon::again(&e);
            return ExitCode::from(1);
        }
    };
    let autostart = Autostart::new(entry, args);
    // Before the core makes the home: only the first start asks.
    let (data, demo) = crate::entry_options(args);
    let first = !demo && !data.join("home.db").exists() && !autostart.is_on();
    let stop = Arc::new(Notify::new());
    let (closes, closed) = mpsc::channel();
    let Some(icon) = Icon::show(Menu {
        title,
        words,
        page: page.clone(),
        autostart: autostart.clone(),
        stop: stop.clone(),
        closed,
    }) else {
        return ExitCode::from(1);
    };
    let code = rt.block_on(async {
        let question = first.then(|| spawn_blocking(move || icon::ask(&words, &autostart)));
        let home = Home {
            args,
            entry,
            words,
            stop: &stop,
        };
        home.keep(question, page.filter(|_| browser)).await
    });
    drop(closes);
    icon.remove();
    // A box that is still open ends with the program.
    rt.shutdown_background();
    ExitCode::from(code)
}

/// Starts this program once more, with no window, and ends: it has no part in the console this
/// one was started in, which may close.
fn windowless(args: &[String], entry: &Path, browser: bool) -> ExitCode {
    let mut stays = Command::new(entry);
    stays.arg("core").args(args).arg(TRAY);
    if browser {
        stays.arg(BROWSER);
    }
    let started = stays
        .env(STAYS_ENV, "1")
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    match started {
        Ok(_) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("homesm: cannot start: {e}");
            ExitCode::from(1)
        }
    }
}

struct Home<'a> {
    args: &'a [String],
    entry: &'a Path,
    words: Words,
    stop: &'a Notify,
}

impl Home<'_> {
    /// Keeps the core running until it is asked to stop, or ended and is not to start again.
    /// `question`: the box that is open meanwhile, before the browser shows `page`.
    async fn keep(&self, mut question: Option<JoinHandle<()>>, mut page: Option<Page>) -> u8 {
        let mut log = Log::beside(self.entry);
        loop {
            let began = Instant::now();
            log.starts();
            let (code, why) = match crate::start_core(self.args, self.entry, Stdio::piped()) {
                Err(e) => (1, Some(format!("cannot start: {e}"))),
                Ok(mut core) => {
                    // Held open while this program runs (`listen_to_the_starter`).
                    let mut held = core.stdin.take();
                    let code = {
                        let mut ended = std::pin::pin!(ended(&mut core, &mut log));
                        tokio::select! {
                            code = &mut ended => Some(code),
                            () = self.stop.notified() => {
                                if let Some(tell) = &mut held {
                                    let _ = tell.write_all(crate::STOP).await;
                                    let _ = tell.flush().await;
                                }
                                if tokio::time::timeout(STOP_MOST, ended).await.is_ok() {
                                    return 0;
                                }
                                None
                            }
                            never = show_when_it_answers(&mut question, &mut page) => match never {},
                        }
                    };
                    let Some(code) = code else {
                        let _ = core.kill().await;
                        return 0;
                    };
                    (code, log.reason())
                }
            };
            if code == crate::AGAIN {
                continue;
            }
            if code == 0 {
                return 0;
            }
            // One box at a time.
            if let Some(open) = question.take() {
                let _ = open.await;
            }
            let what = if began.elapsed() < STARTED {
                self.words.not_started
            } else {
                self.words.ended
            };
            let why = why.map(|why| format!("\n\n{why}")).unwrap_or_default();
            let text = format!("{what}{why}\n\n{} {}", self.words.log, log.file.display());
            let again = tokio::select! {
                again = spawn_blocking(move || icon::again(&text)) => again.unwrap_or(false),
                () = self.stop.notified() => false,
            };
            if !again {
                return code;
            }
        }
    }
}

/// Waits for the core's end, writing down what it says: its exit code.
async fn ended(core: &mut Child, log: &mut Log) -> u8 {
    if let Some(mut said) = core.stderr.take() {
        let mut some = vec![0u8; 8192];
        while let Ok(n) = said.read(&mut some).await
            && n > 0
        {
            log.add(some.get(..n).unwrap_or_default());
        }
    }
    let code = core.wait().await.ok().and_then(|status| status.code());
    code.and_then(|code| u8::try_from(code).ok()).unwrap_or(1)
}

/// Once the question is answered and HomeSM answers, the browser shows `page`, once.
async fn show_when_it_answers(question: &mut Option<JoinHandle<()>>, page: &mut Option<Page>) -> Infallible {
    if let Some(open) = question {
        let _ = open.await;
    }
    *question = None;
    if let Some(at) = page.clone() {
        loop {
            let ask = at.clone();
            if spawn_blocking(move || desktop::runs_already(&ask))
                .await
                .unwrap_or(false)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let _ = desktop::show(&at);
        *page = None;
    }
    std::future::pending().await
}
