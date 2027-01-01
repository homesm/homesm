//! HomeSM on a Windows PC with no window of its own (`--tray`, docs/running.md, "On a Windows
//! PC"): an icon next to the clock, whose menu opens HomeSM, has it start with Windows, and
//! closes it. A double-click on `homesm.exe` starts it so.
//!
//! The program started first starts itself once more with no window and ends, so a console that
//! was opened for it closes, and closing a terminal it was typed in does not end HomeSM
//! ([`keep`]). The second one shows the icon ([`icon`]), starts the core as the program in a
//! terminal does, writes down what the core says ([`log`]), and asks it to stop over its
//! standard input, so that the home is saved.

pub mod autostart;
pub mod log;
pub mod words;

#[cfg(windows)]
mod icon;
#[cfg(windows)]
mod keep;

#[cfg(windows)]
pub use keep::{STAYS_ENV, start};

/// The option of the core that runs it with no window and an icon next to the clock.
pub const TRAY: &str = "--tray";
