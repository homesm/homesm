//! The module's clock: the one time everything that follows the day asks,
//! the sun, the plans, the households and the hours ahead.
//!
//! It is the system's, unless the `clock` conversation set it: then it runs
//! on from the time given until it is given back. What takes seconds, a
//! blind on its way or a command's answer, is on the runtime's own timers
//! and knows nothing of it.

#[cfg(not(test))]
mod kept {
    use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

    /// What is added to the system's time. The process has one simulation
    /// and so one clock.
    static AHEAD: AtomicI64 = AtomicI64::new(0);
    static SET: AtomicBool = AtomicBool::new(false);

    pub fn real_ms() -> i64 {
        homesm_base::time::now_ms()
    }
    pub fn ahead() -> Option<i64> {
        SET.load(Ordering::Relaxed).then(|| AHEAD.load(Ordering::Relaxed))
    }
    pub fn put(ahead: Option<i64>) {
        AHEAD.store(ahead.unwrap_or(0), Ordering::Relaxed);
        SET.store(ahead.is_some(), Ordering::Relaxed);
    }
}

#[cfg(test)]
pub use kept::start_at;

/// The time now, in milliseconds since 1970 (UTC).
pub fn now_ms() -> i64 {
    kept::real_ms() + kept::ahead().unwrap_or(0)
}

/// Sets it to `at`, from where it runs on; `None` gives it back.
pub fn set(at: Option<i64>) {
    kept::put(at.map(|t| t - kept::real_ms()));
}

/// In tests each thread has a clock of its own, which follows the runtime's
/// paused one from the time a test gives it.
#[cfg(test)]
mod kept {
    use std::cell::Cell;
    use tokio::time::Instant;

    thread_local! {
        static BASE: Cell<Option<(Instant, i64)>> = const { Cell::new(None) };
        static AHEAD: Cell<Option<i64>> = const { Cell::new(None) };
    }

    pub fn real_ms() -> i64 {
        match BASE.get() {
            Some((at, ms)) => ms + at.elapsed().as_millis() as i64,
            None => homesm_base::time::now_ms(),
        }
    }
    pub fn ahead() -> Option<i64> {
        AHEAD.get()
    }
    pub fn put(ahead: Option<i64>) {
        AHEAD.set(ahead);
    }
    /// What this test's thread takes for the system's time.
    pub fn start_at(rfc3339: &str) {
        let ms = homesm_base::time::parse_rfc3339(rfc3339).expect("a time");
        BASE.set(Some((Instant::now(), ms)));
        AHEAD.set(None);
    }
}
