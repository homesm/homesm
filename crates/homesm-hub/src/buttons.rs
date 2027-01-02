//! The hub's buttons, from the kernel's `gpio-keys` device: its key events
//! on `/dev/input/event*`, read side by side with the hub's own software.
//! The device is not grabbed, so every other reader (the hub's reset
//! program among them) still gets every press, and holding the factory
//! reset button for 10 s still resets the hub.
//!
//! A press of the user button is `pressed` when it is let go within 1 s;
//! held for 1 s it is `long_pressed` at once, and `released` when let go. The
//! factory reset button may be on its way to a factory reset while it is
//! held, so it reports only when let go: `pressed` within 1 s,
//! `long_pressed` and `released` after 1 to 3 s, and nothing after longer.

use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::time::Instant;

/// The key codes of the buttons, from the device tree.
pub const KEY_SETUP: u16 = 141;
pub const KEY_RESTART: u16 = 408;
const EV_KEY: u16 = 1;
/// A key event as the kernel writes it on a 64-bit machine: the time (two
/// 64-bit numbers), the type, the code, the value.
pub const EVENT_SIZE: usize = 24;
/// Held this long, a press is a long one.
pub const LONG: Duration = Duration::from_secs(1);
/// The factory reset button held longer than this reports nothing.
pub const RESET_LONGEST: Duration = Duration::from_secs(3);

/// A button the module reports, by its key code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Button {
    pub code: u16,
    pub part: &'static str,
    pub label: &'static str,
}

pub const BUTTONS: &[Button] = &[
    Button {
        code: KEY_SETUP,
        part: "user",
        label: "User button",
    },
    Button {
        code: KEY_RESTART,
        part: "reset",
        label: "Factory reset button",
    },
];

pub fn by_code(code: u16) -> Option<&'static Button> {
    BUTTONS.iter().find(|b| b.code == code)
}

/// The `gpio-keys` device and the buttons it has.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub path: PathBuf,
    pub buttons: Vec<&'static Button>,
}

/// Looks for the input device of `gpio-keys` under `/sys/class/input`: its
/// event device, and the keys its `capabilities/key` bitmap lists.
pub fn find() -> Option<Found> {
    let base = Path::new("/sys/class/input");
    let mut names: Vec<String> = std::fs::read_dir(base)
        .ok()?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("input"))
        .collect();
    names.sort();
    for n in names {
        let dir = base.join(&n);
        let phys = std::fs::read_to_string(dir.join("phys")).unwrap_or_default();
        if !phys.starts_with("gpio-keys") {
            continue;
        }
        let event = std::fs::read_dir(&dir)
            .ok()?
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .find(|e| e.starts_with("event"))?;
        let keys = std::fs::read_to_string(dir.join("capabilities/key")).unwrap_or_default();
        let buttons = keys_of(&keys).into_iter().filter_map(by_code).collect();
        return Some(Found {
            path: PathBuf::from("/dev/input").join(event),
            buttons,
        });
    }
    None
}

/// The key codes in a key bitmap as sysfs writes it: hexadecimal words of
/// the machine's word size, the highest first.
pub fn keys_of(bitmap: &str) -> Vec<u16> {
    let bits = usize::BITS as usize;
    let mut out = Vec::new();
    for (i, w) in bitmap.split_whitespace().rev().enumerate() {
        let Ok(v) = u64::from_str_radix(w, 16) else {
            return Vec::new();
        };
        for b in 0..bits.min(64) {
            if (v >> b) & 1 == 1
                && let Ok(code) = u16::try_from(i * bits + b)
            {
                out.push(code);
            }
        }
    }
    out
}

/// The key events in what was read (whole events only): code, and 1 for
/// down, 0 for up, 2 for the kernel's repeat.
pub fn key_events(buf: &[u8]) -> Vec<(u16, i32)> {
    buf.as_chunks::<EVENT_SIZE>()
        .0
        .iter()
        .filter_map(|e| {
            let kind = u16::from_ne_bytes([e[16], e[17]]);
            let code = u16::from_ne_bytes([e[18], e[19]]);
            let value = i32::from_ne_bytes([e[20], e[21], e[22], e[23]]);
            (kind == EV_KEY).then_some((code, value))
        })
        .collect()
}

/// Presses into the catalogue's button events.
#[derive(Debug, Default)]
pub struct Gestures {
    /// Each button held now: since when, and whether its long press went out.
    held: Vec<(u16, Instant, bool)>,
}

impl Gestures {
    /// A button went down or up; the events that follow at once.
    pub fn key(&mut self, code: u16, down: bool, now: Instant) -> Vec<&'static str> {
        let at = self.held.iter().position(|(c, _, _)| *c == code);
        match (down, at) {
            (true, None) => {
                self.held.push((code, now, false));
                Vec::new()
            }
            (true, Some(_)) | (false, None) => Vec::new(),
            (false, Some(i)) => {
                let (_, since, long_sent) = self.held.swap_remove(i);
                let held = now.saturating_duration_since(since);
                match code {
                    KEY_RESTART if held < LONG => vec!["pressed"],
                    KEY_RESTART if held <= RESET_LONGEST => vec!["long_pressed", "released"],
                    KEY_RESTART => Vec::new(),
                    _ if long_sent => vec!["released"],
                    _ => vec!["pressed"],
                }
            }
        }
    }

    /// The long presses due by `now`: buttons other than the factory reset
    /// button, held for `LONG`.
    pub fn due(&mut self, now: Instant) -> Vec<(u16, &'static str)> {
        let mut out = Vec::new();
        for (code, since, long_sent) in &mut self.held {
            if *code != KEY_RESTART && !*long_sent && now >= *since + LONG {
                *long_sent = true;
                out.push((*code, "long_pressed"));
            }
        }
        out
    }

    /// When the next long press falls due.
    pub fn next(&self) -> Option<Instant> {
        self.held
            .iter()
            .filter(|(c, _, sent)| *c != KEY_RESTART && !sent)
            .map(|(_, since, _)| *since + LONG)
            .min()
    }
}

/// The device of the buttons on this hub, in words for a person.
pub fn explain(path: &Path, e: &std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::PermissionDenied {
        format!(
            "{} cannot be opened: permission denied. The user HomeSM runs as needs the group that owns it (on an SMHUB, input)",
            path.display()
        )
    } else {
        format!("{} cannot be opened: {e}", path.display())
    }
}

/// Reads the buttons until the device ends or the task is stopped, and
/// reports each press. `ready` gets `Ok` once the device is open, or why it
/// cannot be read; then why it stopped, if it does. Stopping the task
/// closes the device.
#[cfg(unix)]
pub async fn run(
    path: PathBuf,
    buttons: Vec<&'static Button>,
    notifier: homesm_modkit::Notifier,
    ready: tokio::sync::mpsc::Sender<crate::Note>,
) {
    use tokio::io::AsyncReadExt;

    // Opened without blocking and not grabbed: the hub's own readers go on.
    let mut dev = match tokio::net::unix::pipe::OpenOptions::new()
        .unchecked(true)
        .open_receiver(&path)
    {
        Ok(d) => d,
        Err(e) => {
            let _ = ready.send(crate::Note::Buttons(Err(explain(&path, &e)))).await;
            return;
        }
    };
    let _ = ready.send(crate::Note::Buttons(Ok(()))).await;
    tracing::info!("buttons: reading {}", path.display());
    let mut gestures = Gestures::default();
    // Whole events are used; a part of one waits for the rest.
    let mut buf = vec![0u8; EVENT_SIZE * 16];
    let mut kept = 0usize;
    let report = |code: u16, event: &str| {
        if let Some(b) = by_code(code).filter(|b| buttons.contains(b)) {
            tracing::debug!("button {} {event}", b.part);
            notifier.event(crate::BUTTONS_DEVICE, b.part, "button", event, None);
        }
    };
    loop {
        let long_at = gestures.next();
        tokio::select! {
            r = dev.read(&mut buf[kept..]) => {
                let n = match r {
                    Ok(0) => {
                        let _ = ready.send(crate::Note::Buttons(Err(format!("{} closed", path.display())))).await;
                        return;
                    }
                    Ok(n) => n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        let _ = ready.send(crate::Note::Buttons(Err(format!("reading {} failed: {e}", path.display())))).await;
                        return;
                    }
                };
                kept += n;
                let whole = kept / EVENT_SIZE * EVENT_SIZE;
                let now = Instant::now();
                for (code, value) in key_events(&buf[..whole]) {
                    if value == 2 {
                        continue;
                    }
                    for e in gestures.key(code, value == 1, now) {
                        report(code, e);
                    }
                }
                buf.copy_within(whole..kept, 0);
                kept -= whole;
            }
            _ = tokio::time::sleep_until(long_at.unwrap_or_else(Instant::now)), if long_at.is_some() => {
                for (code, e) in gestures.due(Instant::now()) {
                    report(code, e);
                }
            }
        }
    }
}

#[cfg(not(unix))]
pub async fn run(
    _path: PathBuf,
    _buttons: Vec<&'static Button>,
    _notifier: homesm_modkit::Notifier,
    ready: tokio::sync::mpsc::Sender<crate::Note>,
) {
    let _ = ready
        .send(crate::Note::Buttons(Err(
            "the hub's buttons are read on Linux only".into(),
        )))
        .await;
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn event(kind: u16, code: u16, value: i32) -> Vec<u8> {
        let mut e = vec![0u8; 16];
        e.extend(kind.to_ne_bytes());
        e.extend(code.to_ne_bytes());
        e.extend(value.to_ne_bytes());
        e
    }

    #[test]
    fn the_hubs_key_bitmap() {
        // An SMHUB Essential's gpio-keys: KEY_SETUP (141) and KEY_RESTART (408).
        assert_eq!(keys_of("1000000 0 0 0 2000 0 0"), [141, 408]);
        assert_eq!(keys_of("1000000 0 0 0 0 0 0"), [408]);
        assert!(keys_of("zz").is_empty());
    }

    #[test]
    fn key_events_are_read() {
        let mut buf = event(EV_KEY, KEY_SETUP, 1);
        buf.extend(event(0, 0, 0)); // a report's end
        buf.extend(event(EV_KEY, KEY_SETUP, 0));
        buf.extend([1, 2, 3]); // half an event: left for the next read
        assert_eq!(key_events(&buf), [(KEY_SETUP, 1), (KEY_SETUP, 0)]);
    }

    #[test]
    fn short_and_long_presses_of_the_user_button() {
        let t0 = Instant::now();
        let mut g = Gestures::default();
        assert!(g.key(KEY_SETUP, true, t0).is_empty());
        assert_eq!(g.next(), Some(t0 + LONG));
        assert_eq!(
            g.key(KEY_SETUP, false, t0 + Duration::from_millis(200)),
            ["pressed"]
        );
        assert_eq!(g.next(), None);

        g.key(KEY_SETUP, true, t0);
        assert!(g.due(t0 + Duration::from_millis(999)).is_empty());
        assert_eq!(g.due(t0 + LONG), [(KEY_SETUP, "long_pressed")]);
        assert!(g.due(t0 + LONG * 2).is_empty());
        assert_eq!(g.next(), None);
        assert_eq!(g.key(KEY_SETUP, false, t0 + LONG * 2), ["released"]);
        // An up without a down, and a second down, change nothing.
        assert!(g.key(KEY_SETUP, false, t0).is_empty());
        g.key(KEY_SETUP, true, t0);
        assert!(g.key(KEY_SETUP, true, t0 + LONG).is_empty());
    }

    #[test]
    fn the_factory_reset_button_reports_only_when_let_go() {
        let t0 = Instant::now();
        let mut g = Gestures::default();
        g.key(KEY_RESTART, true, t0);
        assert_eq!(g.next(), None);
        assert!(g.due(t0 + Duration::from_secs(2)).is_empty());
        assert_eq!(
            g.key(KEY_RESTART, false, t0 + Duration::from_millis(300)),
            ["pressed"]
        );
        g.key(KEY_RESTART, true, t0);
        assert_eq!(
            g.key(KEY_RESTART, false, t0 + Duration::from_millis(1500)),
            ["long_pressed", "released"]
        );
        g.key(KEY_RESTART, true, t0);
        assert!(g.key(KEY_RESTART, false, t0 + Duration::from_secs(10)).is_empty());
    }
}
