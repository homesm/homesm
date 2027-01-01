//! A demo's data folder: the mark that says demo mode made what it holds,
//! put there before anything else is written, and what an unfinished one is
//! emptied of.

use std::path::Path;

use crate::core::Core;

/// The file a demo's new `home.db` is written to before it is put in place.
pub(super) const NEW_HOME: &str = "home.db.demo";
/// What a data folder with no home in it may hold: the runtime folder, the
/// count of starts, and a demo's `home.db` that was not put in place.
const NOT_A_HOME: [&str; 3] = ["run", "starts", NEW_HOME];
/// `home.db` with what SQLite keeps beside it.
const HOME_DB: [&str; 3] = ["home.db", "home.db-wal", "home.db-shm"];

pub(super) enum Folder {
    /// Nothing of a home.
    Empty,
    /// A home that demo mode did not make, or files without a home.
    Other,
    /// A demo home whose making did not finish.
    Unfinished,
    /// A demo home that is to be made anew.
    Worn,
    /// A demo home.
    Demo,
}

pub(super) fn folder(dir: &Path) -> Result<Folder, String> {
    let home = dir.join("home.db");
    if !home.is_file() {
        let entries = std::fs::read_dir(dir)
            .map_err(|e| format!("cannot read the data folder {}: {e}", dir.display()))?;
        let other = entries
            .flatten()
            .any(|e| !NOT_A_HOME.iter().any(|n| e.file_name() == *n));
        return Ok(if other { Folder::Other } else { Folder::Empty });
    }
    Ok(match mark_in(&home).as_deref() {
        None => Folder::Other,
        Some(MAKING) => Folder::Unfinished,
        Some(ANEW) => Folder::Worn,
        Some(_) => Folder::Demo,
    })
}

/// The mark a `home.db` holds. One that was being written when the program
/// was stopped hard cannot be read as it is: what was under way is taken back
/// first, as the core does when it opens it, and the mark was there before.
/// A file that cannot be read as a home has none.
fn mark_in(home: &Path) -> Option<String> {
    use rusqlite::{Connection, OpenFlags, OptionalExtension};
    let read = |c: Connection| {
        c.query_row("SELECT value FROM meta WHERE key = 'demo'", [], |r| {
            r.get::<_, String>(0)
        })
        .optional()
        .map_err(|e| e.to_string())
    };
    crate::db::open_read(home).and_then(read).unwrap_or_else(|_| {
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        Connection::open_with_flags(home, flags)
            .map_err(|e| e.to_string())
            .and_then(read)
            .ok()
            .flatten()
    })
}

/// Whether the program may start on this data folder, and a demo's first
/// step in it. `--demo` starts only on an empty folder or a home that demo
/// mode made, so that it never shows a real home to everyone; without it the
/// program never starts on a demo home, which no one signs in to.
///
/// A demo takes an empty folder by putting its mark there before anything
/// else is written ([`claim`]). A demo home whose making did not finish (the
/// program was stopped, or could not start) is emptied and made again: its
/// mark says that demo mode made what the folder holds, so nothing of a real
/// home is lost, and the demo comes back by itself. So is one whose folder
/// grew too large (anew.rs).
pub fn prepare_folder(dir: &Path, demo: bool) -> Result<(), String> {
    let at = dir.display();
    match (folder(dir)?, demo) {
        (Folder::Empty | Folder::Other, false) | (Folder::Demo, true) => Ok(()),
        (Folder::Empty, true) => claim(dir),
        (Folder::Unfinished, true) => {
            tracing::warn!(
                "the demo home in {at} was not finished when HomeSM last stopped: it is made again"
            );
            empty(dir)?;
            claim(dir)
        }
        (Folder::Worn, true) => {
            tracing::info!("the demo's folder {at} grew large: its home is made anew");
            empty(dir)?;
            claim(dir)
        }
        (Folder::Other, true) => Err(format!(
            "--demo opens only a home that demo mode made, and {at} holds another home or other files: give it an empty data folder"
        )),
        (Folder::Demo | Folder::Unfinished | Folder::Worn, false) => Err(format!(
            "{at} holds a demo home, which opens only with --demo: use another data folder"
        )),
    }
}

/// Takes a data folder for a demo: a `home.db` that holds the mark and
/// nothing else, written beside its place and put there whole, so that the
/// folder never holds a home without its mark, whenever the program stops.
/// The core then makes its tables in that file. An unfinished home's
/// `home.db` is replaced the same way, and what SQLite kept beside it goes
/// before the new file is opened.
fn claim(dir: &Path) -> Result<(), String> {
    let new = dir.join(NEW_HOME);
    let failed = |e: &dyn std::fmt::Display| format!("cannot take {} for a demo: {e}", dir.display());
    remove(&new, false).map_err(|e| failed(&e))?;
    let write = || {
        // No journal beside a file that is thrown away when it is not finished.
        rusqlite::Connection::open(&new)?.execute_batch(&format!(
            "PRAGMA journal_mode = OFF;
             BEGIN;
             CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO meta (key, value) VALUES ('demo', '{MAKING}');
             COMMIT;"
        ))
    };
    write().map_err(|e| failed(&e))?;
    std::fs::rename(&new, dir.join(HOME_DB[0])).map_err(|e| failed(&e))?;
    for beside in &HOME_DB[1..] {
        remove(&dir.join(beside), false).map_err(|e| failed(&e))?;
    }
    Ok(())
}

/// Removes a file, or a folder with all it holds; one that is not there is removed.
fn remove(path: &Path, folder: bool) -> std::io::Result<()> {
    let r = if folder {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    match r {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Empties an unfinished demo's data folder but for the runtime folder and
/// `home.db`, which [`claim`] replaces: until then its mark says whose the
/// folder is, so emptying that was interrupted is done again at the next start.
fn empty(dir: &Path) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("cannot empty the demo's data folder {}: {e}", dir.display());
    for e in std::fs::read_dir(dir).map_err(failed)?.flatten() {
        let name = e.file_name();
        if name == "run" || HOME_DB.iter().any(|n| name == *n) {
            continue;
        }
        let is_folder = e.file_type().map_err(failed)?.is_dir();
        remove(&e.path(), is_folder).map_err(failed)?;
    }
    Ok(())
}

/// Writes the mark: whose demo home it is, once it is made.
pub(super) async fn mark(core: &Core, value: &str) -> Result<(), String> {
    let value = value.to_owned();
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT OR REPLACE INTO meta (key, value) VALUES ('demo', ?1)",
                    [value],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
}

/// The mark in `home.db` (`meta`, key `demo`) while the home is being made;
/// once it is made, the mark is the resident a visitor is by default.
pub(super) const MAKING: &str = "making";
/// The mark of a home that the next start makes anew.
pub(super) const ANEW: &str = "anew";
/// Where `home.db` keeps what a demo made from a story needs after the
/// making (`meta`).
const KEPT: &str = "demo_story";

/// What the start keeps of the story: read when the core opens, before chat.
pub(crate) fn kept(dbs: &crate::db::Dbs) -> Option<super::Kept> {
    let text: String = dbs
        .home
        .query_row("SELECT value FROM meta WHERE key = ?1", [KEPT], |r| r.get(0))
        .ok()?;
    serde_json::from_str(&text).ok()
}

/// Keeps it.
pub(super) async fn keep(core: &Core, kept: &super::Kept) -> Result<(), String> {
    let text = serde_json::to_string(kept).map_err(|e| e.to_string())?;
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                    [KEPT, &text],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
}
