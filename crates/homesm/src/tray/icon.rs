//! The icon next to the clock, its menu, and the boxes HomeSM asks and tells in.
//!
//! The icon belongs to a window nobody sees, which runs on a thread of its own ([`Icon::show`]):
//! Windows tells that window of clicks, and that the person signs out.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use tokio::sync::Notify;
use winsafe::{self as w, co, gui, prelude::*};

use super::autostart::Autostart;
use super::words::Words;
use crate::desktop::{self, Page};

/// The window's class, by which a second start finds the first ([`is_there`]).
const CLASS: &str = "HomeSM tray";
/// The program's own icon (`packaging/windows/homesm.ico`, build.rs).
const PICTURE: u16 = 1;

const OPEN: u16 = 1;
const AUTOSTART: u16 = 2;
const CLOSE: u16 = 3;

/// The icon was chosen with the keyboard (Windows' `NIN_KEYSELECT`).
const ENTER: u32 = co::WM::USER.raw() + 1;

/// The taskbar is not there yet when Windows starts HomeSM first at sign-in: until the icon is
/// shown, it is tried again after this long.
const AGAIN_MS: u32 = 3000;
const AGAIN: usize = 1;

/// At sign-out Windows ends a program that takes 5 s.
const SIGN_OUT: Duration = Duration::from_millis(4500);

/// What the menu is for.
pub struct Menu {
    /// The window's title: one icon for each HomeSM of this person.
    pub title: String,
    pub words: Words,
    /// Without one, the menu has no "Open".
    pub page: Option<Page>,
    pub autostart: Autostart,
    /// Told when HomeSM is to close.
    pub stop: Arc<Notify>,
    /// Ends when HomeSM has closed.
    pub closed: mpsc::Receiver<()>,
}

/// Whether the icon of a HomeSM with this title is there.
pub fn is_there(title: &str) -> bool {
    matches!(
        w::HWND::FindWindow(Some(w::AtomStr::from_str(CLASS)), Some(title)),
        Ok(Some(_))
    )
}

pub struct Icon {
    window: gui::WindowMain,
    thread: JoinHandle<()>,
    ending: Arc<AtomicBool>,
}

impl Icon {
    /// Shows the icon. None when this session can have no window.
    pub fn show(menu: Menu) -> Option<Self> {
        let ending = Arc::new(AtomicBool::new(false));
        let (made, window) = mpsc::channel();
        let ends = ending.clone();
        let thread = std::thread::spawn(move || run(menu, ends, made));
        Some(Self {
            window: window.recv().ok()?,
            thread,
            ending,
        })
    }

    /// Takes the icon away.
    pub fn remove(self) {
        self.ending.store(true, Ordering::Relaxed);
        if !self.thread.is_finished() {
            self.window.close();
        }
        let _ = self.thread.join();
    }
}

fn run(menu: Menu, ending: Arc<AtomicBool>, made: mpsc::Sender<gui::WindowMain>) {
    let Menu {
        title,
        words,
        page,
        autostart,
        stop,
        closed,
    } = menu;
    let window = gui::WindowMain::new(gui::WindowMainOpts {
        class_name: CLASS,
        title: &title,
        style: co::WS::POPUP,
        ..Default::default()
    });
    let picture = Rc::new(Picture::new());

    window.on().wm_create({
        let (window, picture) = (window.clone(), picture.clone());
        move |_| {
            picture.show(window.hwnd());
            let _ = made.send(window.clone());
            Ok(0)
        }
    });
    window.on().wm_timer(AGAIN, {
        let (window, picture) = (window.clone(), picture.clone());
        move || {
            picture.show(window.hwnd());
            Ok(())
        }
    });
    // A new taskbar (Windows' Explorer was started again) has no icons: it tells every window of
    // the screen it takes, and the icon is shown again if it is gone.
    window.on().wm(co::WM::WININICHANGE, {
        let (window, picture) = (window.clone(), picture.clone());
        move |_| {
            picture.show(window.hwnd());
            Ok(0)
        }
    });

    let has_page = page.is_some();
    window.on().wm(Picture::CLICKED, {
        let (window, autostart, open) = (window.clone(), autostart.clone(), Cell::new(false));
        move |clicked| {
            // (version 4 of the icon's messages: what happened is in the lower half)
            let what = u32::from(w::LOWORD(clicked.lparam as u32));
            let asked = [co::WM::CONTEXTMENU.raw(), co::WM::LBUTTONUP.raw(), ENTER];
            // Enter says so twice: the second time, the menu is open.
            if asked.contains(&what) && !open.replace(true) {
                let _ = show_menu(window.hwnd(), &words, has_page, autostart.is_on());
                open.set(false);
            }
            Ok(0)
        }
    });
    window.on().wm_command_acc_menu(OPEN, move || {
        if let Some(page) = &page {
            let _ = desktop::show(page);
        }
        Ok(())
    });
    window.on().wm_command_acc_menu(AUTOSTART, move || {
        set(&autostart, !autostart.is_on());
        Ok(())
    });
    window.on().wm_command_acc_menu(CLOSE, {
        let stop = stop.clone();
        move || {
            stop.notify_one();
            Ok(())
        }
    });

    // The window closes once HomeSM has; before that, whoever closes it asks HomeSM to.
    window.on().wm_close({
        let (window, stop) = (window.clone(), stop.clone());
        move || {
            if ending.load(Ordering::Relaxed) {
                window.hwnd().DestroyWindow()?;
            } else {
                stop.notify_one();
            }
            Ok(())
        }
    });
    // The person signs out or the PC shuts down: this message's answer is waited for.
    window.on().wm_end_session(move |end| {
        if end.is_session_being_ended {
            stop.notify_one();
            let _ = closed.recv_timeout(SIGN_OUT);
        }
        Ok(())
    });
    window.on().wm_destroy({
        let window = window.clone();
        move || {
            picture.take_away(window.hwnd());
            Ok(())
        }
    });

    if let Err(e) = window.run_main(Some(co::SW::HIDE)) {
        eprintln!("homesm: the icon next to the clock: {e}");
    }
}

/// The icon as Windows is told of it.
struct Picture {
    there: Cell<bool>,
}

impl Picture {
    /// The message that says the icon was clicked.
    const CLICKED: co::WM = co::WM::APP;

    fn new() -> Self {
        Self {
            there: Cell::new(false),
        }
    }

    fn data(window: &w::HWND) -> w::NOTIFYICONDATA {
        let size = w::SIZE::with(
            w::GetSystemMetrics(co::SM::CXSMICON),
            w::GetSystemMetrics(co::SM::CYSMICON),
        );
        let mut data = w::NOTIFYICONDATA::default();
        // (the window itself: a handle of it that this can own)
        if let Some(window) = window.GetAncestor(co::GA::ROOT) {
            data.hWnd = window;
        }
        data.uID = 1;
        data.uCallbackMessage = Self::CLICKED;
        data.uFlags = co::NIF::MESSAGE | co::NIF::TIP | co::NIF::SHOWTIP;
        data.set_szTip("HomeSM");
        data.uVersion = 4;
        // Shared: Windows loads it once and keeps it while the program runs.
        let picture = w::HINSTANCE::GetModuleHandle(None)
            .and_then(|program| program.LoadImageIcon(w::IdOicStr::Id(PICTURE), size, co::LR::SHARED));
        if let Ok(mut picture) = picture {
            data.hIcon = picture.leak();
            data.uFlags |= co::NIF::ICON;
        }
        data
    }

    /// Shows the icon if it is not there; tried again later when there is no taskbar.
    fn show(&self, window: &w::HWND) {
        let data = Self::data(window);
        if self.there.get() && w::Shell_NotifyIcon(co::NIM::MODIFY, &data).is_ok() {
            return;
        }
        let shown = w::Shell_NotifyIcon(co::NIM::ADD, &data).is_ok();
        self.there.set(shown);
        if shown {
            let _ = w::Shell_NotifyIcon(co::NIM::SETVERSION, &data);
            let _ = window.KillTimer(AGAIN);
        } else {
            let _ = window.SetTimer(AGAIN, AGAIN_MS, None);
        }
    }

    fn take_away(&self, window: &w::HWND) {
        let _ = w::Shell_NotifyIcon(co::NIM::DELETE, &Self::data(window));
    }
}

fn show_menu(window: &w::HWND, words: &Words, page: bool, autostart: bool) -> w::SysResult<()> {
    let mut menu = w::HMENU::CreatePopupMenu()?;
    let entry = |cmd_id, text| w::MenuItem::Entry { cmd_id, text };
    if page {
        menu.append_item(&[entry(OPEN, words.open), w::MenuItem::Separator])?;
        menu.SetMenuDefaultItem(w::IdPos::Id(OPEN))?;
    }
    menu.append_item(&[
        entry(AUTOSTART, words.autostart),
        w::MenuItem::Separator,
        entry(CLOSE, words.close),
    ])?;
    menu.CheckMenuItem(w::IdPos::Id(AUTOSTART), autostart)?;
    let shown = w::GetCursorPos()
        .and_then(|at| menu.track_popup_menu_at_point(at, window, &w::HWND::GetDesktopWindow()));
    menu.DestroyMenu()?;
    shown
}

/// Has HomeSM start with Windows, or not; when Windows refuses, its reason is shown.
fn set(autostart: &Autostart, on: bool) {
    if let Err(e) = autostart.set(on) {
        say(&e.to_string(), co::MB::OK | co::MB::ICONERROR);
    }
}

/// Asks whether HomeSM is to start with Windows, and waits for the answer.
pub fn ask(words: &Words, autostart: &Autostart) {
    if say(words.ask, co::MB::YESNO | co::MB::ICONQUESTION) == Some(co::DLGID::YES) {
        set(autostart, true);
    }
}

/// Says what went wrong. True when HomeSM is to start again.
pub fn again(text: &str) -> bool {
    say(text, co::MB::RETRYCANCEL | co::MB::ICONERROR) == Some(co::DLGID::RETRY)
}

/// A box before every other window: HomeSM has none of its own that it could belong to.
fn say(text: &str, kind: co::MB) -> Option<co::DLGID> {
    let front = co::MB::SETFOREGROUND | co::MB::TOPMOST;
    w::HWND::NULL.MessageBox(text, "HomeSM", kind | front).ok()
}
