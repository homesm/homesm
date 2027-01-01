
// ------------------------------------------------------------------ the probe
//
// Appended by tools/chat-bench/probe/build.sh to the program's main.rs, whose
// `main` it renamed `real_main`: the program as it is, with a global allocator
// that counts what Rust holds. A probe for the bench only (tools/chat-bench/
// README.md, "The probe"): never in a program that is built for anyone.

mod alloc_probe {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::backtrace::Backtrace;
    use std::cell::Cell;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering::Relaxed};

    pub struct Counting;

    /// Bytes and blocks held now, and blocks ever taken; the probe's own
    /// bookkeeping of where blocks were taken is counted apart ([`BOOK`]),
    /// so that recording leaves what is held as it is.
    static LIVE: AtomicIsize = AtomicIsize::new(0);
    static BOOK: AtomicIsize = AtomicIsize::new(0);
    static BLOCKS: AtomicIsize = AtomicIsize::new(0);
    static TAKEN: AtomicU64 = AtomicU64::new(0);
    /// Bytes held, by the block's size: up to 16 B, 32, 64 … 1 MiB, larger.
    const CLASSES: usize = 18;
    static BY_SIZE: [AtomicIsize; CLASSES] = [const { AtomicIsize::new(0) }; CLASSES];

    /// Where blocks are taken, while recording (SIGUSR2 starts it, the
    /// next one says what of it is still held and stops it): the blocks of
    /// at least [`SITE_MIN`] bytes, by address, with where they were taken.
    const SITE_MIN: usize = 256;
    static RECORDING: AtomicBool = AtomicBool::new(false);
    static SITES: Mutex<Option<HashMap<usize, (usize, Backtrace)>>> = Mutex::new(None);
    thread_local! {
        /// Inside the probe's own bookkeeping: what it takes is not recorded.
        static INSIDE: Cell<bool> = const { Cell::new(false) };
    }

    fn bookkeeping(f: impl FnOnce()) {
        if INSIDE.with(|i| i.replace(true)) {
            return;
        }
        f();
        INSIDE.with(|i| i.set(false));
    }

    fn taken_at(p: *mut u8, n: usize) {
        if n < SITE_MIN || !RECORDING.load(Relaxed) {
            return;
        }
        bookkeeping(|| {
            let bt = Backtrace::force_capture();
            if let Ok(mut s) = SITES.lock()
                && let Some(m) = s.as_mut()
            {
                m.insert(p as usize, (n, bt));
            }
        });
    }

    fn given_back(p: *mut u8) {
        if !RECORDING.load(Relaxed) {
            return;
        }
        bookkeeping(|| {
            if let Ok(mut s) = SITES.lock()
                && let Some(m) = s.as_mut()
            {
                m.remove(&(p as usize));
            }
        });
    }

    /// What was recorded and is still held, by where it was taken: the
    /// frames of HomeSM's own code (and of the crates it calls into first).
    fn sites() {
        bookkeeping(|| {
            let Some(m) = SITES.lock().ok().and_then(|mut s| s.take()) else {
                return;
            };
            let mut by: HashMap<String, (usize, usize)> = HashMap::new();
            for (_, (n, bt)) in m {
                let text = bt.to_string();
                // Each frame's place: "at <file>:<line>:<column>" after its name.
                let places: Vec<String> = text
                    .lines()
                    .filter_map(|l| l.trim().strip_prefix("at "))
                    .filter(|p| !p.contains("/alloc.rs") && !p.contains("probe-src"))
                    .map(|p| {
                        let p = p.rsplit_once(':').map_or(p, |(f, _)| f);
                        let p = p.split_once("/registry/src/").map_or(p, |(_, r)| r.split_once('/').map_or(r, |(_, x)| x));
                        let p = p.split_once("/src/crates/").map_or(p, |(_, r)| r);
                        p.split_once("/library/").map_or(p.to_owned(), |(_, r)| format!("std:{r}"))
                    })
                    .collect();
                // The first place outside the standard library, then HomeSM's own.
                let first = places.iter().find(|p| !p.starts_with("std:")).cloned().unwrap_or_default();
                let ours: Vec<&str> = places.iter().filter(|p| p.starts_with("homesm")).take(6).map(String::as_str).collect();
                let key = format!("{first} | {}", ours.join(" < "));
                let e = by.entry(key).or_default();
                e.0 += n;
                e.1 += 1;
            }
            let mut v: Vec<_> = by.into_iter().collect();
            v.sort_by(|a, b| b.1.0.cmp(&a.1.0));
            let total: usize = v.iter().map(|x| x.1.0).sum();
            eprintln!("alloc_sites total_bytes={total} sites={}", v.len());
            for (k, (n, c)) in v.into_iter().take(60) {
                eprintln!("alloc_site bytes={n} blocks={c} at={k}");
            }
            eprintln!("alloc_sites end");
        });
    }

    fn class(n: usize) -> usize {
        let bits = usize::BITS - n.max(1).saturating_sub(1).leading_zeros();
        (bits.saturating_sub(4) as usize).min(CLASSES - 1)
    }

    /// Whether this thread is in the probe's own bookkeeping.
    fn inside() -> bool {
        INSIDE.try_with(Cell::get).unwrap_or(false)
    }

    fn took(n: usize) {
        if inside() {
            BOOK.fetch_add(n as isize, Relaxed);
            return;
        }
        LIVE.fetch_add(n as isize, Relaxed);
        BLOCKS.fetch_add(1, Relaxed);
        TAKEN.fetch_add(1, Relaxed);
        BY_SIZE[class(n)].fetch_add(n as isize, Relaxed);
    }

    fn gave(n: usize) {
        if inside() {
            BOOK.fetch_sub(n as isize, Relaxed);
            return;
        }
        LIVE.fetch_sub(n as isize, Relaxed);
        BLOCKS.fetch_sub(1, Relaxed);
        BY_SIZE[class(n)].fetch_sub(n as isize, Relaxed);
    }

    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, l: Layout) -> *mut u8 {
            let p = unsafe { System.alloc(l) };
            if !p.is_null() {
                took(l.size());
                taken_at(p, l.size());
            }
            p
        }
        unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
            let p = unsafe { System.alloc_zeroed(l) };
            if !p.is_null() {
                took(l.size());
                taken_at(p, l.size());
            }
            p
        }
        unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
            given_back(p);
            unsafe { System.dealloc(p, l) };
            gave(l.size());
        }
        unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
            given_back(p);
            let q = unsafe { System.realloc(p, l, n) };
            if !q.is_null() {
                gave(l.size());
                took(n);
                taken_at(q, n);
            }
            q
        }
    }

    /// At each SIGUSR1, one line on standard error (the core's log): what
    /// Rust holds, and what SQLite holds (its own allocations, not Rust's).
    /// SIGUSR2 starts recording where blocks are taken; the next says what
    /// of it is still held, by where it was taken, and stops.
    pub fn watch() {
        use nix::sys::signal::{SigSet, Signal};
        let mut set = SigSet::empty();
        set.add(Signal::SIGUSR1);
        set.add(Signal::SIGUSR2);
        // Before any other thread starts, so that every thread leaves it to this one.
        if set.thread_block().is_err() {
            return;
        }
        // Recording from the start, for what the start itself makes.
        if std::env::var_os("HOMESM_PROBE_RECORD").is_some() {
            bookkeeping(|| {
                if let Ok(mut s) = SITES.lock() {
                    *s = Some(HashMap::new());
                }
            });
            RECORDING.store(true, Relaxed);
        }
        std::thread::spawn(move || {
            loop {
                let Ok(sig) = set.wait() else { continue };
                if sig == Signal::SIGUSR2 {
                    if RECORDING.load(Relaxed) {
                        RECORDING.store(false, Relaxed);
                        sites();
                    } else {
                        bookkeeping(|| {
                            if let Ok(mut s) = SITES.lock() {
                                *s = Some(HashMap::new());
                            }
                        });
                        RECORDING.store(true, Relaxed);
                        eprintln!("alloc_sites recording");
                    }
                    continue;
                }
                let sqlite = unsafe { rusqlite::ffi::sqlite3_memory_used() };
                let by: Vec<String> = BY_SIZE.iter().map(|c| c.load(Relaxed).to_string()).collect();
                eprintln!(
                    "alloc_probe live_bytes={} live_blocks={} taken={} sqlite_bytes={sqlite} book_bytes={} by_size={}",
                    LIVE.load(Relaxed),
                    BLOCKS.load(Relaxed),
                    TAKEN.load(Relaxed),
                    BOOK.load(Relaxed),
                    by.join(",")
                );
            }
        });
    }
}

#[global_allocator]
static ALLOC: alloc_probe::Counting = alloc_probe::Counting;

fn main() -> ExitCode {
    alloc_probe::watch();
    real_main()
}
