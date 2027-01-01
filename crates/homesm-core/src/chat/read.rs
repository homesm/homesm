//! Reading a home's chat file off the writer (architecture.md, "Inside a
//! chat file"): pages of history, catching up, saved files and
//! searches each read on a connection of their own that only reads, with a
//! cache of [`crate::db::CHAT_CACHE_KIB`] and SQLite's lookaside off
//! ([`open_chat_read`]), opened for that read and closed after it, on a
//! blocking thread, at most [`READERS`] at once in the installation; the
//! others wait. The writer is never held by a read.

use rusqlite::Connection;
use tokio::sync::Semaphore;

use crate::api::ApiError;
use crate::core::Core;
use crate::db::{chat_path, open_chat_read};

/// Answers read from the disk at once in the installation, a search and a
/// saved file among them: each holds a connection's cache of 64 KiB.
pub const READERS: usize = 2;

/// The installation's readers of chat files (`Core::chat_readers`), and
/// the gates of what pictures read and write at once.
pub struct Readers {
    permits: Semaphore,
    /// One search at a time in the installation (chat/search.rs).
    searches: Semaphore,
    /// One saved file at a time in the installation (chat/save.rs), held
    /// as long as its answer streams.
    saves: std::sync::Arc<Semaphore>,
    /// Uploads and cameras' stills at once (chat/pictures.rs).
    pub pictures: super::pictures::Gates,
    /// The reads made, for tests.
    #[cfg(test)]
    reads: std::sync::atomic::AtomicUsize,
}

impl Default for Readers {
    fn default() -> Self {
        Readers {
            permits: Semaphore::new(READERS),
            searches: Semaphore::new(1),
            saves: std::sync::Arc::new(Semaphore::new(1)),
            pictures: super::pictures::Gates::default(),
            #[cfg(test)]
            reads: Default::default(),
        }
    }
}

impl Readers {
    /// Readers free now, for tests.
    pub fn free(&self) -> usize {
        self.permits.available_permits()
    }

    /// The reads of chat files made so far, for tests.
    #[cfg(test)]
    pub fn reads(&self) -> usize {
        self.reads.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The installation's one search, while none other runs.
    pub fn search(&self) -> Result<tokio::sync::SemaphorePermit<'_>, tokio::sync::TryAcquireError> {
        self.searches.try_acquire()
    }

    /// The installation's one saved file, while none other is made: kept
    /// by the answer that streams it.
    pub fn save(&self) -> Result<tokio::sync::OwnedSemaphorePermit, tokio::sync::TryAcquireError> {
        self.saves.clone().try_acquire_owned()
    }
}

/// Runs `f` on a home's chat file, read only, off the writer: `None` when
/// the home keeps no chat file. A request waits for a reader while
/// [`READERS`] are reading; the waiting requests are the server's own,
/// bounded by its connections. The file counts as used.
///
/// `f` and its answer are boxed, so that the reader's task and its future
/// are made once for every read of chat and not once for each:
/// two small allocations and one indirect call a read.
pub async fn read<T, F>(core: &Core, home: &str, f: F) -> Result<Option<T>, ApiError>
where
    T: Send + 'static,
    F: FnOnce(&Connection) -> Result<T, String> + Send + 'static,
{
    let job: Job = Box::new(move |c| f(c).map(|t| Box::new(t) as Answer));
    match read_boxed(core, home, job).await? {
        None => Ok(None),
        Some(a) => a
            .downcast::<T>()
            .map(|t| Some(*t))
            .map_err(|_| ApiError::internal("chat: a read answered another kind")),
    }
}

/// A read's answer, of the kind its caller of [`read`] knows.
type Answer = Box<dyn std::any::Any + Send>;
/// A read of [`read`], its answer boxed.
type Job = Box<dyn FnOnce(&Connection) -> Result<Answer, String> + Send>;

/// [`read`]'s work, the same for every read: a future of its own.
fn read_boxed<'a>(
    core: &'a Core,
    home: &'a str,
    f: Job,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Option<Answer>, ApiError>> + Send + 'a>> {
    Box::pin(read_with(core, home, f))
}

async fn read_with(core: &Core, home: &str, f: Job) -> Result<Option<Answer>, ApiError> {
    let path = chat_path(&core.cfg.data_dir, home).map_err(ApiError::internal)?;
    let _permit = core
        .chat_readers
        .permits
        .acquire()
        .await
        .map_err(|_| ApiError::internal("chat: the readers are closed"))?;
    #[cfg(test)]
    core.chat_readers
        .reads
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let r = tokio::task::spawn_blocking(move || -> Result<Option<Answer>, String> {
        if !path.exists() {
            return Ok(None);
        }
        let c = open_chat_read(&path)?;
        f(&c).map(Some)
    })
    .await
    .map_err(|e| ApiError::internal(format!("chat: a read stopped: {e}")))?
    .map_err(ApiError::internal)?;
    if r.is_some() {
        let (h, now) = (home.to_owned(), homesm_base::time::now_ms());
        core.db.post(move |dbs| dbs.chat_touch(&h, now));
    }
    Ok(r)
}
