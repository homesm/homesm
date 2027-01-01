//! The clock at a start. A machine without a battery for its clock (an
//! SMHUB, a Raspberry Pi) starts after a power cut with the time it last
//! saved, days or weeks old, until the network gives it the right one.
//! History and energy are kept by the clock: read at that old time, a meter
//! would be counted again from there, over the hours already stored. So,
//! while the system says that its clock has not been set:
//!
//! - the program's time goes on from the newest reading it stored
//!   ([`homesm_base::time::hold`]), never from before it. Once the clock is
//!   set it is past that, and the time in between is what it is after any
//!   stop. A home with no internet goes on from where it was;
//! - in the machine's first [`METERS_WAIT`] minutes the meters are shown but
//!   not counted ([`meters_wait`]): the first reading after that counts what
//!   they rose, over the time it took.
//!
//! (architecture.md, "A start before the machine's clock is set" in "Totals".)
//!
//! And a clock that ran ahead and was put right ([`went_back`]): what was
//! stored after now is of no time that was. It goes, and every meter goes on
//! from its newest row before, as after a stop ([`Core::clock_put_right`]).
//! Only when the system says that its clock is right: one that somebody set
//! back by mistake takes nothing away.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use homesm_base::time::{self, MINUTE};
use rusqlite::{Connection, OpenFlags};

use crate::core::{Core, lock};

/// How many minutes after the machine's start the meters wait for its clock
/// at most.
pub const METERS_WAIT: i64 = 10;

/// The minutes they still wait.
static WAIT: AtomicI64 = AtomicI64::new(0);

/// Before the program reads the time for anything else: what an unset clock
/// asks for.
pub(crate) fn at_start(data: &Path) {
    if !is_set() {
        unset(newest(data), up_minutes());
    }
}

/// The machine's clock is not set yet, `up` minutes after the machine's
/// start, and the newest reading stored was taken at `newest`.
pub fn unset(newest: Option<i64>, up: i64) {
    WAIT.store((METERS_WAIT - up).max(0), Ordering::Relaxed);
    let machine = time::machine_ms();
    if let Some(at) = newest.filter(|at| *at > machine) {
        time::hold(at);
        tracing::warn!(
            "the machine's clock is not set yet and says {}: the time goes on from the newest reading \
             stored, {}",
            time::format_rfc3339(machine),
            time::format_rfc3339(at)
        );
    }
}

/// The newest time the program has used.
static USED: AtomicI64 = AtomicI64::new(0);

/// A clock that goes back by no more than this is corrected, not wrong: a
/// meter's readings wait until it is where it was.
const BACK: i64 = 5 * MINUTE;

/// The program has used the time `at`, and none after it.
pub fn used(at: i64) {
    USED.store(at, Ordering::Relaxed);
}

/// How far the clock went back behind a time the program has used, when it
/// is `right` now: it had run ahead.
pub fn went_back(right: impl FnOnce() -> bool) -> Option<i64> {
    let now = time::now_ms();
    let back = USED.load(Ordering::Relaxed) - now;
    if back > BACK {
        return right().then_some(back);
    }
    USED.fetch_max(now, Ordering::Relaxed);
    None
}

/// Before any module runs: the newest time used is that of the newest value
/// kept. A clock put right while the program was stopped is seen here, before
/// a meter's first reading.
pub(crate) async fn begin(core: &Arc<Core>) {
    used(lock(&core.model).values.values().map(|v| v.at).max().unwrap_or(0));
    put_right(core).await;
}

/// Once a minute.
pub(crate) async fn look(core: &Arc<Core>) {
    if time::is_held() || meters_wait() {
        minute(is_set());
    }
    put_right(core).await;
}

/// What a clock that ran ahead stored after now goes, once it is right.
async fn put_right(core: &Arc<Core>) {
    if let Some(back) = went_back(|| says_set() == Some(true))
        && core.clock_put_right(back).await
    {
        used(time::now_ms());
        tracing::warn!(
            "the machine's clock ran {} minutes ahead and is right again: the statistics it gave times \
             that have not been yet are removed, and the meters go on from those before",
            back / MINUTE
        );
    }
}

/// A minute has passed, and the machine's clock is set or not yet. One that
/// is set is right, also before the newest reading stored: that one is of a
/// clock that once ran ahead.
pub fn minute(set: bool) {
    if set {
        time::let_go();
        WAIT.store(0, Ordering::Relaxed);
        tracing::info!("the machine's clock is set");
    } else if meters_wait() {
        WAIT.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Whether what a meter reads is not counted yet.
pub(crate) fn meters_wait() -> bool {
    WAIT.load(Ordering::Relaxed) > 0
}

/// When the newest reading stored was taken. A new home has none, and one
/// whose file cannot be read says so when it is opened.
pub fn newest(data: &Path) -> Option<i64> {
    let file = data.join("state.db");
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    Connection::open_with_flags(file, flags)
        .and_then(|c| c.query_row("SELECT max(at) FROM last", [], |r| r.get(0)))
        .ok()
        .flatten()
}

/// How many minutes ago the machine started; many where it does not say.
fn up_minutes() -> i64 {
    std::fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|s| s.split('.').next()?.parse::<i64>().ok())
        .map_or(i64::MAX, |s| s / 60)
}

/// Whether the clock was set since the machine started. A system that does
/// not say has a battery for it.
fn is_set() -> bool {
    says_set().unwrap_or(true)
}

/// Whether the clock was set since the machine started, and not by hand
/// since, as its time service (ntpd, chrony, systemd) tells the kernel.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn says_set() -> Option<bool> {
    use nix::libc;
    // SAFETY: a timex of zeros is one that asks for no change.
    let mut t: libc::timex = unsafe { std::mem::zeroed() };
    // SAFETY: with no change asked for, adjtimex only fills in `t`.
    let state = unsafe { libc::adjtimex(&raw mut t) };
    (state != -1).then_some(t.status & libc::STA_UNSYNC == 0)
}

/// The other systems do not say.
#[cfg(not(target_os = "linux"))]
fn says_set() -> Option<bool> {
    None
}
