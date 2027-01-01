//! Backups (architecture.md, "Rules that hold in every file", 6): a
//! consistent copy of the home, its history and statistics, the photos of
//! lists' items, each home's chat file and pictures (never a flat's of a
//! building), and every module's own data, radios' networks included,
//! in one tar file with a manifest of hashes, every file read in a stream,
//! never whole into memory. A restore is staged in the data folder and
//! applied when the core starts again, before anything opens the files; the
//! home that was there is kept beside it, and so is every chat file there
//! is: a home's chat comes back only where it has none.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path as UrlPath, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use homesm_base::time::{Civil, format_rfc3339, now_ms};
use homesm_modkit::files;
use homesm_protocol::method;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use sha2::{Digest, Sha256};

use crate::api::{ApiError, Auth};
use crate::core::{Core, lock};
use crate::ops::Op;

/// Backups kept; the oldest beyond this are deleted. Those beyond the
/// newest also take together at most chat's cap of the disk
/// ([`crate::chat::night::cap`]): each holds all of chat, so that ten of
/// them would take ten times what chat may take ([`beyond`]).
pub const KEEP: usize = 10;
/// Room a restore leaves free on the data disk, so that the home that runs
/// until the restart goes on writing. How large a backup may be is the
/// disk's to say ([`largest`]): one HomeSM made is taken wherever it fits.
pub const RESERVE: u64 = 64 * 1024 * 1024;
/// The largest file an archive holds: what a tar header's size field says.
const MAX_FILE: u64 = (1 << 33) - 1;
pub const FORMAT: u64 = 1;
/// Folders of `chat/` a whole restore looks at: one for each of the
/// installation's at most 50 homes and the one-home restores' own, many
/// times over; what lies beyond is no folder chat made.
const CHAT_FOLDERS: usize = 1_024;
/// The file a whole restore leaves in `chat/` when it kept chat files that
/// were there: the folder it kept the home before beside, and the homes
/// whose files it kept, whose chat settings then stay as that home had
/// them ([`crate::chat::settings::at_start`]).
pub(crate) const SETTINGS_KEPT: &str = ".settings-kept";
/// Names of the backups folder looked at for a folder an earlier run left
/// behind: its backups and their summaries ([`KEEP`] of each), an upload
/// and a folder being made, many times over.
const BACKUP_NAMES: usize = 1_024;

/// One backup is made at a time: a second waits for the first, so that the
/// folders an earlier run left behind ([`clean_work`]) are the only ones
/// there when a backup begins, and each takes its id once the one before is
/// kept ([`free_id`]), so that two never share one.
static MAKING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// One restore is staged at a time, in the one folder there is for it
/// ([`PENDING`]).
static STAGING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The folder a restore is staged in, in the data folder.
const PENDING: &str = "restore-pending";
/// The file in it that says that it is whole: without it nothing of the
/// folder is ever put in place.
const READY: &str = "READY";
/// How far putting it in place has come ([`Moves`]), beside [`READY`].
const MOVES: &str = "moves.json";

pub(crate) fn backups_dir(data: &Path) -> PathBuf {
    data.join("backups")
}

pub(crate) fn valid_id(id: &str) -> bool {
    id.len() == 17 && id.starts_with("b_") && id[2..].bytes().all(|b| b.is_ascii_digit() || b == b'_')
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Every file under `dir`, as paths relative to it with `/`; none when there
/// is no such folder. What cannot be read is an error, never left out: a
/// backup without it would look whole.
fn files_under(dir: &Path) -> std::io::Result<Vec<String>> {
    let mut out = Vec::new();
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let at = dir.join(&rel);
        let said = |e: std::io::Error| std::io::Error::new(e.kind(), format!("{}: {e}", at.display()));
        let entries = match std::fs::read_dir(&at) {
            Ok(entries) => entries,
            Err(e) if rel.as_os_str().is_empty() && e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) => return Err(said(e)),
        };
        for e in entries {
            let e = e.map_err(said)?;
            let r = rel.join(e.file_name());
            match e.file_type().map_err(said)? {
                t if t.is_dir() => stack.push(r),
                t if t.is_file() => out.push(r.to_string_lossy().replace('\\', "/")),
                _ => {}
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Puts the names in a folder on the disk, where the file system can.
fn sync_folder(dir: &Path) {
    #[cfg(unix)]
    let _ = std::fs::File::open(dir).and_then(|d| d.sync_all());
    #[cfg(not(unix))]
    let _ = dir;
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    copy_files(from, to, |_| true)
}

/// Copies the files under `from` that `take` says yes to (by their path
/// relative to it, with `/`).
fn copy_files(from: &Path, to: &Path, take: impl Fn(&str) -> bool) -> std::io::Result<()> {
    for rel in files_under(from)?.into_iter().filter(|r| take(r)) {
        let dst = to.join(&rel);
        if let Some(p) = dst.parent() {
            std::fs::create_dir_all(p)?;
        }
        std::fs::copy(from.join(&rel), dst)?;
    }
    Ok(())
}

/// Whether a path in a module's data folder (relative, with `/`) lies in its
/// `private/` folder, which is in no backup.
fn is_private(rel: &str) -> bool {
    rel.split('/').next() == Some(homesm_protocol::PRIVATE_DIR)
}

/// The files of a stopped module's data folder that go into a backup.
fn backed_up_files(dir: &Path) -> std::io::Result<Vec<String>> {
    Ok(files_under(dir)?.into_iter().filter(|r| !is_private(r)).collect())
}

// ------------------------------------------------------------------ tar

fn octal(field: &mut [u8], v: u64) {
    let s = format!("{:0width$o}", v, width = field.len() - 1);
    let b = s.as_bytes();
    let n = b.len().min(field.len() - 1);
    field[..n].copy_from_slice(&b[b.len() - n..]);
    field[field.len() - 1] = 0;
}

/// Writes the files under `dir` as a ustar archive, each read a piece at a
/// time, never whole into memory; it is on the disk when this returns.
fn write_tar(dir: &Path, out: &Path) -> std::io::Result<u64> {
    let mut f = std::io::BufWriter::new(std::fs::File::create(out)?);
    let mut total = 0u64;
    let mtime = (now_ms() / 1000).max(0) as u64;
    for rel in files_under(dir)? {
        let mut src = std::fs::File::open(dir.join(&rel))?;
        let size = src.metadata()?.len();
        if size > MAX_FILE {
            return Err(std::io::Error::other(format!(
                "{rel} is too large for the archive"
            )));
        }
        let mut h = [0u8; 512];
        let (prefix, name) = if rel.len() <= 100 {
            ("", rel.as_str())
        } else {
            match rel[..rel.len().min(155)].rfind('/') {
                Some(i) if rel.len() - i - 1 <= 100 => (&rel[..i], &rel[i + 1..]),
                _ => {
                    return Err(std::io::Error::other(format!(
                        "path too long for the archive: {rel}"
                    )));
                }
            }
        };
        h[..name.len()].copy_from_slice(name.as_bytes());
        octal(&mut h[100..108], file_mode(&dir.join(&rel)));
        octal(&mut h[108..116], 0);
        octal(&mut h[116..124], 0);
        octal(&mut h[124..136], size);
        octal(&mut h[136..148], mtime);
        h[156] = b'0';
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        h[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
        h[148..156].copy_from_slice(b"        ");
        let sum: u32 = h.iter().map(|b| *b as u32).sum();
        let s = format!("{sum:06o}\0 ");
        h[148..156].copy_from_slice(s.as_bytes());
        f.write_all(&h)?;
        // Exactly the size the header says, even of a file that grew.
        let n = std::io::copy(&mut (&mut src).take(size), &mut f)?;
        if n != size {
            return Err(std::io::Error::other(format!(
                "{rel} became shorter while it was written"
            )));
        }
        let pad = (512 - size % 512) % 512;
        f.write_all(&[0u8; 512][..pad as usize])?;
        total += 512 + size + pad;
    }
    f.write_all(&[0u8; 1024])?;
    f.flush()?;
    f.get_ref().sync_all()?;
    Ok(total + 1024)
}

/// The file's permission bits (0o644 where the host has none).
fn file_mode(path: &Path) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(m) = std::fs::metadata(path) {
            return (m.permissions().mode() & 0o777) as u64;
        }
    }
    let _ = path;
    0o644
}

fn set_mode(path: &Path, mode: u64) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode((mode & 0o777) as u32));
    }
    let _ = (path, mode);
}

fn parse_octal(b: &[u8]) -> Option<u64> {
    let s: String = b
        .iter()
        .take_while(|c| **c != 0 && **c != b' ')
        .map(|c| *c as char)
        .collect();
    let s = s.trim();
    if s.is_empty() {
        Some(0)
    } else {
        u64::from_str_radix(s, 8).ok()
    }
}

/// All of an archive ([`read_tar_where`]).
#[cfg(test)]
pub(crate) fn read_tar(archive: &Path, dir: &Path) -> Result<Vec<String>, String> {
    read_tar_where(archive, dir, |_| true)
}

/// Unpacks the files of a ustar archive whose path `keep` takes into `dir`,
/// the others read past, refusing paths that leave it; each file copied a
/// piece at a time, and on the disk when this returns.
fn read_tar_where(archive: &Path, dir: &Path, keep: impl Fn(&str) -> bool) -> Result<Vec<String>, String> {
    use std::io::{Seek, SeekFrom};
    let mut f = std::io::BufReader::new(std::fs::File::open(archive).map_err(|e| e.to_string())?);
    let mut names = Vec::new();
    loop {
        let mut h = [0u8; 512];
        if f.read_exact(&mut h).is_err() || h.iter().all(|b| *b == 0) {
            break;
        }
        let field = |r: std::ops::Range<usize>| -> String {
            String::from_utf8_lossy(&h[r]).trim_end_matches('\0').to_string()
        };
        let name = field(0..100);
        let prefix = field(345..500);
        let full = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let size = parse_octal(&h[124..136]).ok_or("the archive is damaged")?;
        let mode = parse_octal(&h[100..108]).unwrap_or(0o644);
        let kind = h[156];
        let rel = Path::new(&full);
        if rel.components().any(|c| !matches!(c, Component::Normal(_))) {
            return Err(format!("the archive holds a path that is not allowed: {full}"));
        }
        let pad = (512 - size % 512) % 512;
        if (kind == b'0' || kind == 0) && keep(&full) {
            let dst = dir.join(rel);
            if let Some(p) = dst.parent() {
                std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
            }
            let mut out = std::fs::File::create(&dst).map_err(|e| e.to_string())?;
            let n = std::io::copy(&mut (&mut f).take(size), &mut out).map_err(|e| e.to_string())?;
            if n != size {
                return Err("the archive ends too early".into());
            }
            out.sync_all().map_err(|e| e.to_string())?;
            set_mode(&dst, mode);
            names.push(full);
            f.seek(SeekFrom::Current(pad as i64)).map_err(|e| e.to_string())?;
        } else {
            f.seek(SeekFrom::Current((size + pad) as i64))
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(names)
}

/// Copies one file of a ustar archive to `dest`, reading past the others
/// without holding them: whether the archive has it.
pub(crate) fn extract_one(archive: &Path, want: &str, dest: &Path) -> Result<bool, String> {
    use std::io::{Seek, SeekFrom};
    let mut f = std::io::BufReader::new(std::fs::File::open(archive).map_err(|e| e.to_string())?);
    loop {
        let mut h = [0u8; 512];
        if f.read_exact(&mut h).is_err() || h.iter().all(|b| *b == 0) {
            return Ok(false);
        }
        let field = |r: std::ops::Range<usize>| -> String {
            String::from_utf8_lossy(&h[r]).trim_end_matches('\0').to_string()
        };
        let (name, prefix) = (field(0..100), field(345..500));
        let full = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let size = parse_octal(&h[124..136]).ok_or("the archive is damaged")?;
        let pad = (512 - size % 512) % 512;
        if full == want && (h[156] == b'0' || h[156] == 0) {
            let mut out = std::fs::File::create(dest).map_err(|e| e.to_string())?;
            let n = std::io::copy(&mut (&mut f).take(size), &mut out).map_err(|e| e.to_string())?;
            if n != size {
                return Err("the archive ends too early".into());
            }
            return Ok(true);
        }
        f.seek(SeekFrom::Current((size + pad) as i64))
            .map_err(|e| e.to_string())?;
    }
}

/// The files of a home's chat a backup's manifest lists, with their hashes:
/// `chat/<home>/chat.db` and its pictures.
fn chat_files(manifest: &Json, home: &str) -> BTreeMap<String, String> {
    let prefix = format!("chat/{home}/");
    manifest["files"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|f| Some((f["path"].as_str()?, f["sha256"].as_str()?)))
        .filter(|(p, _)| p.starts_with(&prefix))
        .map(|(p, s)| (p.to_owned(), s.to_owned()))
        .collect()
}

/// Whether a backup holds a home's chat file.
pub(crate) fn holds_chat(manifest: &Json, home: &str) -> bool {
    chat_files(manifest, home).contains_key(&format!("chat/{home}/chat.db"))
}

/// Copies a home's chat out of a backup into `root` (as `root/chat/<home>/`),
/// in one read of the archive, only the files its manifest lists, each
/// checked against its hash: that folder, or none when the backup holds no
/// chat of the home.
pub(crate) fn chat_of(
    archive: &Path,
    manifest: &Json,
    home: &str,
    root: &Path,
) -> Result<Option<PathBuf>, String> {
    let listed = chat_files(manifest, home);
    if !listed.contains_key(&format!("chat/{home}/chat.db")) {
        return Ok(None);
    }
    let _ = std::fs::remove_dir_all(root);
    std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
    read_tar_where(archive, root, |p| listed.contains_key(p))?;
    for (rel, sum) in &listed {
        let got = sha256_file(&root.join(rel)).map_err(|_| format!("{rel} is missing"))?;
        if got != *sum {
            return Err(format!("{rel} is damaged"));
        }
    }
    Ok(Some(crate::db::chat_dir(root, home)?))
}

/// A file's SHA-256, read a piece at a time.
pub(crate) fn sha256_file(path: &Path) -> Result<String, String> {
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

// ------------------------------------------------------------------ making one

/// The folder a backup is made in, and the archive and its summary while
/// they are written: gone when the making ends, made or not, so that a
/// backup that failed leaves no copy of the files behind, nor links that
/// keep the space of pictures chat let go, nor a part of an archive.
struct Work(PathBuf);

impl Drop for Work {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
        let _ = std::fs::remove_file(beside(&self.0, ".tar"));
        let _ = std::fs::remove_file(beside(&self.0, ".json"));
    }
}

/// `path` with `suffix` after its name.
fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(suffix);
    p.into()
}

/// The folders backups were made in (`backups/.work-<id>`), and what was
/// written of an archive beside them, that an earlier run left behind,
/// stopped by a power cut or killed while it made one: removed at the start
/// and before each backup, so that no copy of a chat file, with messages
/// erased since, and no link that keeps a picture's room stays beside the
/// backups. So does a summary whose archive never came to stand beside it.
pub(crate) fn clean_work(data: &Path) {
    let dir = backups_dir(data);
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return;
    };
    for e in rd.flatten().take(BACKUP_NAMES) {
        let name = e.file_name();
        let Some(name) = name.to_str() else { continue };
        let alone = name
            .strip_suffix(".json")
            .is_some_and(|id| valid_id(id) && !dir.join(format!("{id}.tar")).exists());
        if !alone && !name.starts_with(".work-") {
            continue;
        }
        let gone = match e.file_type() {
            Ok(t) if t.is_dir() => std::fs::remove_dir_all(e.path()),
            _ => std::fs::remove_file(e.path()),
        };
        if let Err(x) = gone {
            tracing::warn!("{} was not removed: {x}", e.path().display());
        }
    }
}

/// Puts a written archive among the backups: its summary first, then the
/// archive under its name, by which it is listed ([`list_ids`]). Whatever
/// ends this earlier leaves no backup.
fn publish(dir: &Path, id: &str, work: &Path, summary: &Json) -> std::io::Result<()> {
    let (part, json) = (beside(work, ".json"), dir.join(format!("{id}.json")));
    let mut f = std::fs::File::create(&part)?;
    f.write_all(summary.to_string().as_bytes())?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&part, &json)?;
    std::fs::rename(beside(work, ".tar"), dir.join(format!("{id}.tar"))).inspect_err(|_| {
        let _ = std::fs::remove_file(&json);
    })?;
    sync_folder(dir);
    Ok(())
}

/// The id of a backup made at `ms`: its second, `b_<date>_<time>` (UTC).
pub(crate) fn id_at(ms: i64) -> String {
    let c = Civil::from_ms(ms, 0);
    format!(
        "b_{:04}{:02}{:02}_{:02}{:02}{:02}",
        c.year, c.month, c.day, c.hour, c.minute, c.second
    )
}

/// Seconds after the one a backup is made in that are looked at for a name
/// no backup has: more than the backups kept ([`KEEP`]), so one is always
/// free.
const LATER_SECONDS: i64 = 64;

/// The id of a backup made at `now`, taken while it is the one being made
/// ([`MAKING`]): its second, or where a backup already has that name (two
/// made in the same second) the next second none has, so that neither
/// overwrites the other and the ids keep the order they were made in.
fn free_id(dir: &Path, now: i64) -> String {
    let taken = |id: &str| dir.join(format!("{id}.tar")).exists() || dir.join(format!("{id}.json")).exists();
    (0..=LATER_SECONDS)
        .map(|s| id_at(now + s * 1000))
        .find(|id| !taken(id))
        .unwrap_or_else(|| id_at(now))
}

/// Makes a backup; answers with its id.
pub async fn make(core: &Arc<Core>) -> Result<String, String> {
    let _one = MAKING.lock().await;
    core.flush(true).await;
    let now = now_ms();
    let data = core.cfg.data_dir.clone();
    let id = free_id(&backups_dir(&data), now);
    let work = backups_dir(&data).join(format!(".work-{id}"));
    clean_work(&data);
    let _gone = Work(work.clone());
    std::fs::create_dir_all(work.join("history")).map_err(|e| e.to_string())?;
    // The databases, each copied consistently by SQLite itself.
    let w2 = work.clone();
    core.db
        .call(move |dbs| {
            let q = |p: &Path| p.to_string_lossy().replace('\'', "''");
            for (conn, name) in [
                (&dbs.home, "home.db"),
                (&dbs.secrets, "secrets.db"),
                (&dbs.state, "state.db"),
                (&dbs.stats, "stats.db"),
            ] {
                conn.execute_batch(&format!("VACUUM INTO '{}'", q(&w2.join(name))))
                    .map_err(|e| format!("{name}: {e}"))?;
            }
            let hist = dbs.dir.join("history");
            for f in files_under(&hist).map_err(|e| e.to_string())? {
                if !f.ends_with(".db") {
                    continue;
                }
                let c = crate::db::open_read(&hist.join(&f))?;
                c.execute_batch(&format!("VACUUM INTO '{}'", q(&w2.join("history").join(&f))))
                    .map_err(|e| format!("{f}: {e}"))?;
            }
            // Remote Link's keys never leave this machine (remote_link.rs, A70),
            // nor the app's link's key and its phones' secrets (app_link.rs).
            crate::remote_link::strip_backup(&w2.join("secrets.db"))?;
            crate::app_link::strip_backup(&w2.join("secrets.db"))
        })
        .await?;
    // Each home's chat, a call of the writer of its own so that other writes
    // go in between: in a household every home's, in a building never a
    // flat's (architecture.md, "Rules that hold in every file", 6).
    for home in chat_homes(core, &data) {
        let (h, to) = (home.clone(), work.join("chat").join(&home));
        core.db
            .call(move |dbs| dbs.chat_copy(&h, &to, now_ms()))
            .await
            .map_err(|e| format!("chat of {home}: {e}"))?;
    }
    // The photos of lists' items, files written whole (lists/more.rs).
    let photos = data.join(crate::lists::more::PHOTOS);
    if photos.is_dir() {
        copy_dir(&photos, &work.join(crate::lists::more::PHOTOS)).map_err(|e| e.to_string())?;
    }
    // Each module's own data: a running module writes a consistent copy;
    // the data folder of a stopped one is copied as it is. Neither way does
    // a module's `private/` folder, its keys and tokens, go in
    // (module-protocol.md, "What a module must also do"). A developer module
    // is not asked and has no folder here: the data of a program of the
    // administrator's own is that person's to keep (developer.rs).
    let mods: Vec<(String, bool)> = lock(&core.host.mods)
        .values()
        .filter(|m| !m.developer)
        .map(|m| (m.id.clone(), m.state == "running" || m.state == "degraded"))
        .collect();
    let mut included = Vec::new();
    for (mid, running) in mods {
        let dst = work.join("modules").join(&mid);
        let src = data.join("modules").join(&mid);
        if running {
            std::fs::create_dir_all(&dst).map_err(|e| e.to_string())?;
            let r = core
                .host
                .call(
                    &mid,
                    method::BACKUP,
                    json!({ "folder": dst.to_string_lossy() }),
                    homesm_protocol::BACKUP_TIMEOUT_MS,
                )
                .await;
            match r {
                Ok(_) => {
                    // A module's keys and tokens are in no backup, whatever
                    // the module copied.
                    let private = dst.join(homesm_protocol::PRIVATE_DIR);
                    if std::fs::symlink_metadata(&private).is_ok() {
                        tracing::warn!(
                            "the module {mid} put its private/ folder in its backup; it was left out"
                        );
                        std::fs::remove_dir_all(&private)
                            .or_else(|_| std::fs::remove_file(&private))
                            .map_err(|e| format!("the module {mid}'s backup: {e}"))?;
                    }
                    included.push(mid)
                }
                Err(e) => {
                    return Err(format!(
                        "the module {mid} could not make its backup: {}",
                        e.message
                    ));
                }
            }
        } else if !backed_up_files(&src).map_err(|e| e.to_string())?.is_empty() {
            copy_files(&src, &dst, |rel| !is_private(rel)).map_err(|e| e.to_string())?;
            included.push(mid);
        }
    }
    // The manifest: what is in it, with hashes, read off the runtime's
    // threads (chat alone may be 1 GiB).
    let w = work.clone();
    let files = tokio::task::spawn_blocking(move || -> Result<Vec<Json>, String> {
        let mut files = Vec::new();
        for rel in files_under(&w).map_err(|e| e.to_string())? {
            let path = w.join(&rel);
            let bytes = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
            files.push(json!({ "path": rel, "bytes": bytes, "sha256": sha256_file(&path)? }));
        }
        Ok(files)
    })
    .await
    .map_err(|e| e.to_string())??;
    let home = lock(&core.model).meta.name.clone();
    let manifest = json!({
        "format": FORMAT, "homesm": crate::this_build::version(), "created": format_rfc3339(now),
        "home": home, "modules": included, "files": files,
    });
    std::fs::write(
        work.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest).unwrap_or_default(),
    )
    .map_err(|e| e.to_string())?;
    let w3 = work.clone();
    let bytes = tokio::task::spawn_blocking(move || write_tar(&w3, &beside(&w3, ".tar")))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    let summary = json!({ "id": id, "created": format_rfc3339(now), "bytes": bytes, "home": home, "version": crate::this_build::version(), "modules": manifest["modules"] });
    publish(&backups_dir(&data), &id, &work, &summary).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(&work);
    // Keep the newest ones, within their count and chat's cap of the disk.
    let dir = backups_dir(&data);
    let all: Vec<(String, u64)> = list_ids(&data)
        .into_iter()
        .map(|b| {
            let bytes = std::fs::metadata(dir.join(format!("{b}.tar"))).map_or(0, |m| m.len());
            (b, bytes)
        })
        .collect();
    for old in beyond(&all, crate::chat::night::cap(&data)) {
        let _ = std::fs::remove_file(dir.join(format!("{old}.tar")));
        let _ = std::fs::remove_file(dir.join(format!("{old}.json")));
    }
    Ok(id)
}

/// The backups to delete, of those kept (`all`, oldest first, each with its
/// bytes): the oldest go first until at most [`KEEP`] are left and those
/// beyond the newest take together at most `cap` bytes. The newest always
/// stays, however large, an update's own among them.
fn beyond(all: &[(String, u64)], cap: u64) -> Vec<String> {
    let Some((_, older)) = all.split_last() else {
        return Vec::new();
    };
    let mut bytes: u64 = older.iter().map(|(_, b)| *b).fold(0, u64::saturating_add);
    let mut gone = Vec::new();
    for (id, b) in older {
        if all.len() - gone.len() <= KEEP && bytes <= cap {
            break;
        }
        bytes = bytes.saturating_sub(*b);
        gone.push(id.clone());
    }
    gone
}

/// The homes whose chat a backup holds: every home of the installation that
/// keeps a chat folder, but a flat of a building, whose chat is never in the
/// installation's backup.
fn chat_homes(core: &Core, data: &Path) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(data.join("chat")) else {
        return Vec::new();
    };
    let m = lock(&core.model);
    let mut out: Vec<String> = rd
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(str::to_owned))
        .filter(|h| crate::installation::home_id_ok(h) && m.is_home(h) && in_backup(&m, h))
        .take(crate::installation::MAX_HOMES)
        .collect();
    out.sort();
    out
}

/// Whether a home's chat is in the installation's backup: not a flat's of a
/// building, which is never there and never restored by the building's
/// administrators.
pub(crate) fn in_backup(m: &crate::model::Model, home: &str) -> bool {
    !(m.building.on && m.building.kind(home) == crate::building::Kind::Residence)
}

fn list_ids(data: &Path) -> Vec<String> {
    let mut ids: Vec<String> = std::fs::read_dir(backups_dir(data))
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| e.file_name().to_str()?.strip_suffix(".tar").map(str::to_owned))
                .filter(|i| valid_id(i))
                .collect()
        })
        .unwrap_or_default();
    ids.sort();
    ids
}

// ------------------------------------------------------------------ restoring

/// Unpacks a backup into the staging folder and checks it. The core then
/// stops; at its next start [`apply_pending`] puts it in place. All of it is
/// on the disk before the file that says so ([`READY`]).
pub fn stage(data: &Path, archive: &Path) -> Result<Json, String> {
    let pending = data.join(PENDING);
    clear_staging(&pending);
    std::fs::create_dir_all(&pending).map_err(|e| e.to_string())?;
    let r = (|| {
        // The two files the restore itself keeps there are never a backup's.
        read_tar_where(archive, &pending, |p| p != READY && p != MOVES)?;
        let manifest: Json = serde_json::from_slice(
            &std::fs::read(pending.join("manifest.json"))
                .map_err(|_| "this is not a HomeSM backup (no manifest)")?,
        )
        .map_err(|_| "the backup's manifest cannot be read")?;
        if manifest["format"].as_u64() != Some(FORMAT) {
            return Err(format!(
                "the backup has format {}, this program reads {FORMAT}",
                manifest["format"]
            ));
        }
        for f in manifest["files"]
            .as_array()
            .ok_or("the manifest lists no files")?
        {
            let rel = f["path"].as_str().ok_or("a file without a path")?;
            let sum = sha256_file(&pending.join(rel)).map_err(|_| format!("{rel} is missing"))?;
            if f["sha256"].as_str() != Some(sum.as_str()) {
                return Err(format!("{rel} is damaged"));
            }
        }
        if !pending.join("home.db").is_file() {
            return Err("the backup holds no home".into());
        }
        files::write(&pending, READY, b"1").map_err(|e| e.to_string())?;
        sync_folder(data);
        Ok(manifest)
    })();
    if r.is_err() {
        clear_staging(&pending);
    }
    r
}

/// Removes the staging folder, [`READY`] before anything else: a removal cut
/// short leaves nothing a start would take for a whole restore.
fn clear_staging(pending: &Path) {
    if let Err(e) = std::fs::remove_file(pending.join(READY))
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!("{}: {e}", pending.join(READY).display());
    }
    sync_folder(pending);
    let _ = std::fs::remove_dir_all(pending);
}

/// How far putting a staged restore in place has come, kept beside what it
/// moves ([`MOVES`]) and written before the moves it speaks of. A start that
/// finds it goes on from there, so that a restore cut off at any point, by
/// a power cut or a file that could not be moved, is finished by the next
/// start, and nothing of the restored home is ever taken for the home that
/// was there before.
#[derive(Debug, Serialize, Deserialize)]
struct Moves {
    /// The folder the home that was there is kept in.
    keep: String,
    /// All of that home is in it: what the data folder holds from then on
    /// is the restored home's.
    aside: bool,
    /// The homes whose chat comes back, once the restored home is in place.
    chat: Option<Vec<String>>,
}

impl Moves {
    /// The record of a restore begun earlier, or a new one's.
    fn of(data: &Path, pending: &Path) -> Result<Moves, String> {
        let path = pending.join(MOVES);
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let m = Moves {
                    keep: free_keep(data, now_ms()),
                    aside: false,
                    chat: None,
                };
                m.save(pending)?;
                return Ok(m);
            }
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))
    }

    fn save(&self, pending: &Path) -> Result<(), String> {
        files::save_json(pending, MOVES, self, false).map_err(|e| format!("{MOVES}: {e}"))?;
        sync_folder(pending);
        Ok(())
    }
}

/// A folder no restore has used yet for the home that was there, by the time
/// (UTC): a clock that went back never puts two homes into one.
fn free_keep(data: &Path, now: i64) -> String {
    let name = |s: i64| {
        let c = Civil::from_ms(now + s * 1000, 0);
        format!(
            "before-restore-{:04}{:02}{:02}-{:02}{:02}{:02}",
            c.year, c.month, c.day, c.hour, c.minute, c.second
        )
    };
    (0..)
        .map(name)
        .find(|n| !data.join(n).exists())
        .unwrap_or_else(|| name(0))
}

/// Puts a staged restore in place, or goes on with one a stop cut off
/// ([`Moves`]). Runs at start, before any file is open.
pub fn apply_pending(data: &Path) -> Result<bool, String> {
    apply(data, &mut |_| Ok(()))
}

/// [`apply_pending`], which tells `step` what it does next before it does
/// it: the tests stop it there, as a power cut would.
fn apply(data: &Path, step: &mut dyn FnMut(&str) -> Result<(), String>) -> Result<bool, String> {
    let pending = data.join(PENDING);
    if !pending.join(READY).is_file() {
        // Never whole, or in place already and not yet removed.
        if pending.exists() {
            clear_staging(&pending);
        }
        return Ok(false);
    }
    if !pending.join(MOVES).exists() && !pending.join("home.db").is_file() {
        tracing::error!("the staged restore holds no home: the home stays as it is");
        clear_staging(&pending);
        return Ok(false);
    }
    step("begin the record")?;
    let mut moves = Moves::of(data, &pending)?;
    let keep = data.join(&moves.keep);
    if !moves.aside {
        set_aside(data, &pending, &keep, step)?;
        // The backup's own keys go before its modules are in place: what
        // lies in a module's `private/` there is this machine's.
        drop_private(&pending.join("modules"))?;
        step("record that the home is set aside")?;
        moves.aside = true;
        moves.save(&pending)?;
    }
    for n in [
        "home.db",
        "secrets.db",
        "state.db",
        "stats.db",
        "history",
        "modules",
        crate::lists::more::PHOTOS,
    ] {
        let src = pending.join(n);
        if src.exists() {
            step(&format!("put {n} in place"))?;
            std::fs::rename(&src, data.join(n)).map_err(|e| format!("{n}: {e}"))?;
        }
    }
    sync_folder(data);
    let chat = match &moves.chat {
        Some(chat) => chat.clone(),
        None => {
            let chat = chat_to_bring(data, &pending);
            step("record whose chat comes back")?;
            moves.chat = Some(chat.clone());
            moves.save(&pending)?;
            chat
        }
    };
    let back = bring_chat_back(data, &pending, &keep, &chat, step)?;
    step("set the chat of other homes aside")?;
    set_chat_aside(data, &keep);
    mark_kept(data, &keep, &back);
    step("move the machine's keys")?;
    // The restore stands whatever happens here: keys that cannot be moved
    // back stay in the folder kept beside it, and are said.
    if let Err(e) = keep_private(&keep.join("modules"), &data.join("modules")) {
        tracing::warn!("{e}; it is kept in {}", keep.display());
    }
    sync_folder(data);
    step("remove the staging folder")?;
    clear_staging(&pending);
    Ok(true)
}

/// Moves the home that is there into `keep`.
fn set_aside(
    data: &Path,
    pending: &Path,
    keep: &Path,
    step: &mut dyn FnMut(&str) -> Result<(), String>,
) -> Result<(), String> {
    std::fs::create_dir_all(keep).map_err(|e| e.to_string())?;
    // A backup made before secrets.db was kept leaves this one in place.
    let secrets = pending.join("secrets.db").is_file();
    let mut names = Vec::new();
    for e in std::fs::read_dir(data).map_err(|e| e.to_string())? {
        let Ok(n) = e.map_err(|e| e.to_string())?.file_name().into_string() else {
            continue;
        };
        if n.starts_with("home.db")
            || (secrets && n.starts_with("secrets.db"))
            || n.starts_with("state.db")
            || n.starts_with("stats.db")
            || n == "history"
            || n == "modules"
            || n == crate::lists::more::PHOTOS
        {
            names.push(n);
        }
    }
    names.sort();
    for n in names {
        step(&format!("set {n} aside"))?;
        std::fs::rename(data.join(&n), keep.join(&n)).map_err(|e| format!("{n}: {e}"))?;
    }
    sync_folder(keep);
    sync_folder(data);
    Ok(())
}

/// After a whole restore: the chat folders of homes the
/// restored `home.db` does not have are set aside with what was there
/// (`<keep>/chat/<home>`), so that no home made later under the same id
/// finds another's messages. Folders being worked in (`.restore-<home>`)
/// stay. When the restored `home.db` cannot be read, nothing is moved.
fn set_chat_aside(data: &Path, keep: &Path) {
    let Ok(rd) = std::fs::read_dir(data.join("chat")) else {
        return;
    };
    let Some(homes) = homes_of(&data.join("home.db")) else {
        tracing::warn!("the restored home.db names no home: the chat folders stay as they are");
        return;
    };
    for e in rd.flatten().take(CHAT_FOLDERS) {
        let Some(name) = e.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name.starts_with('.') || homes.contains(&name) || !e.path().is_dir() {
            continue;
        }
        let put = || -> std::io::Result<()> {
            std::fs::create_dir_all(keep.join("chat"))?;
            std::fs::rename(e.path(), keep.join("chat").join(&name))
        };
        if let Err(x) = put() {
            tracing::warn!("the chat of {name}, a home the restore does not have, was not set aside: {x}");
        }
    }
}

/// After a whole restore: the chat files it kept, those of the homes it has
/// that were there and did not come back from the backup (`back`), keep the
/// chat settings their home had, an erase asked or taken back and the
/// keeping times among them, not the backup's, which belong to the backup's
/// chat files. Written as a marker beside them, which the core
/// reads at its start once `home.db` is open
/// ([`crate::chat::settings::at_start`]), so that this stays a mover of
/// files and a stop in between leaves the marker for the next.
fn mark_kept(data: &Path, keep: &Path, back: &[String]) {
    let Ok(rd) = std::fs::read_dir(data.join("chat")) else {
        return;
    };
    let homes: Vec<String> = rd
        .flatten()
        .take(CHAT_FOLDERS)
        .filter_map(|e| e.file_name().to_str().map(str::to_owned))
        .filter(|h| !back.contains(h) && crate::db::chat_path(data, h).is_ok_and(|p| p.is_file()))
        .collect();
    let Some(before) = keep.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    if homes.is_empty() {
        return;
    }
    let doc = json!({ "before": before, "homes": homes });
    if let Err(e) = files::write(&data.join("chat"), SETTINGS_KEPT, doc.to_string().as_bytes()) {
        tracing::warn!("the chat settings of the chat files the restore kept stay the backup's: {e}");
    }
}

/// The homes a `home.db` holds (at most [`CHAT_FOLDERS`], far beyond the
/// installation's 50); `None` when it cannot be read or holds none.
fn homes_of(home_db: &Path) -> Option<std::collections::BTreeSet<String>> {
    let c = crate::db::open_read(home_db).ok()?;
    let mut st = c
        .prepare("SELECT id FROM place WHERE type = 'home' AND parent IS NULL LIMIT ?1")
        .ok()?;
    let limit = i64::try_from(CHAT_FOLDERS).unwrap_or(i64::MAX);
    let rows = st.query_map([limit], |r| r.get::<_, String>(0)).ok()?;
    let homes: std::collections::BTreeSet<String> = rows.flatten().collect();
    (!homes.is_empty()).then_some(homes)
}

/// Chat after a restore: every chat file there is stays as it
/// is; a home's comes back from the backup only where it has none (a new
/// machine, or its chat erased first), with the marker that makes chat give
/// it a new epoch when it opens it (`db::CHAT_RESTORED`). A building's
/// flats never get theirs back from it. What a home kept of chat beside no
/// file is set aside with the home that was there. The marker is written
/// into the backup's folder before it moves into place, so that no stop
/// leaves a restored file with its old epoch. A home whose chat cannot come
/// back is only logged: the home's own files are already in place, and a
/// start that failed here would keep the home from running for its chat
/// alone. `homes` are those whose chat comes back ([`chat_to_bring`]);
/// answers those whose chat came, also before a stop that cut this off.
fn bring_chat_back(
    data: &Path,
    pending: &Path,
    keep: &Path,
    homes: &[String],
    step: &mut dyn FnMut(&str) -> Result<(), String>,
) -> Result<Vec<String>, String> {
    let mut back = Vec::new();
    for home in homes {
        let home = home.clone();
        let (Ok(from), Ok(here)) = (
            crate::db::chat_dir(pending, &home),
            crate::db::chat_dir(data, &home),
        ) else {
            continue;
        };
        if !from.exists() {
            back.push(home);
            continue;
        }
        step(&format!("bring the chat of {home} back"))?;
        let put = || -> std::io::Result<()> {
            files::write(&from, crate::db::CHAT_RESTORED, b"1")?;
            if here.exists() {
                std::fs::create_dir_all(keep.join("chat"))?;
                std::fs::rename(&here, keep.join("chat").join(&home))?;
            }
            std::fs::create_dir_all(data.join("chat"))?;
            std::fs::rename(&from, &here)
        };
        match put() {
            Ok(()) => back.push(home),
            Err(e) => tracing::warn!("the chat of {home} was not brought back from the backup: {e}"),
        }
    }
    Ok(back)
}

/// The homes whose chat a restore brings back ([`bring_chat_back`]): those
/// of the backup that have no chat file here, none in a building.
fn chat_to_bring(data: &Path, pending: &Path) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(pending.join("chat")) else {
        return Vec::new();
    };
    if is_building(&data.join("home.db")) {
        return Vec::new();
    }
    let has =
        |root: &Path, home: &str| crate::db::chat_dir(root, home).is_ok_and(|d| d.join("chat.db").exists());
    rd.flatten()
        .take(crate::installation::MAX_HOMES)
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|h| crate::db::chat_dir(data, h).is_ok() && has(pending, h) && !has(data, h))
        .collect()
}

/// Whether the installation of a `home.db` is a building (`meta.use`).
fn is_building(home_db: &Path) -> bool {
    crate::db::open_read(home_db)
        .ok()
        .and_then(|c| {
            c.query_row("SELECT value FROM meta WHERE key = 'use'", [], |r| {
                r.get::<_, String>(0)
            })
            .ok()
        })
        .is_some_and(|u| u == "building")
}

/// A machine's keys and tokens stay with the machine: each module's
/// `private/` folder of the home that was there goes back into the restored
/// home's module folder (made when the backup had none), whichever machine
/// the backup came from, so that a restore on the same machine keeps its
/// tunnel and its names, and no copy of them is left in the folder kept
/// beside it. A backup holds no `private/` (`make`); what one holds all the
/// same (made by hand) is not taken. The settings and the keys can so come from two machines: a module uses a
/// key or token only with the settings it was given for, and counts one
/// given for others as missing (module-protocol.md, "What a module must
/// also do"). The backup's own are gone by then ([`drop_private`]), so that
/// this goes on where a stop cut it off.
fn keep_private(before: &Path, now: &Path) -> Result<(), String> {
    let Ok(rd) = std::fs::read_dir(before) else {
        return Ok(());
    };
    for e in rd.flatten() {
        let from = e.path().join(homesm_protocol::PRIVATE_DIR);
        if !std::fs::symlink_metadata(&from).is_ok_and(|m| m.is_dir()) {
            continue;
        }
        let name = e.file_name();
        let module = now.join(&name);
        let to = module.join(homesm_protocol::PRIVATE_DIR);
        let what = || private_of(&name);
        std::fs::create_dir_all(&module).map_err(|err| format!("{}: {err}", what()))?;
        std::fs::rename(&from, &to).map_err(|err| format!("{}: {err}", what()))?;
    }
    Ok(())
}

/// Removes the `private/` folders of the modules of a staged backup.
fn drop_private(modules: &Path) -> Result<(), String> {
    for e in std::fs::read_dir(modules).into_iter().flatten().flatten() {
        let private = e.path().join(homesm_protocol::PRIVATE_DIR);
        if std::fs::symlink_metadata(&private).is_ok() {
            std::fs::remove_dir_all(&private)
                .or_else(|_| std::fs::remove_file(&private))
                .map_err(|err| format!("{}: {err}", private_of(&e.file_name())))?;
        }
    }
    Ok(())
}

fn private_of(module: &std::ffi::OsStr) -> String {
    format!("the module {}'s private folder", module.to_string_lossy())
}

// ------------------------------------------------------------------ room

/// The largest backup that can be sent now to restore from: it is kept
/// whole while it is unpacked beside itself, and [`RESERVE`] stays free.
/// `None` where the free space cannot be read: the disk alone says it then,
/// and a file it has no room for is removed.
pub(crate) fn largest(dir: &Path) -> Option<u64> {
    crate::db::upgrade::free_space(dir).map(largest_of)
}

fn largest_of(free: u64) -> u64 {
    free.saturating_sub(RESERVE) / 2
}

/// Refuses a backup being sent that the disk has no room for.
pub(crate) fn too_large(largest: u64) -> ApiError {
    ApiError::new(
        StatusCode::INSUFFICIENT_STORAGE,
        "storage_low",
        format!(
            "there is no room to restore this backup: one of at most {} MB fits on the disk now",
            largest / 1_000_000
        ),
    )
}

// ------------------------------------------------------------------ the API

type St = State<Arc<Core>>;
type R = Result<Response, ApiError>;

pub async fn list(State(core): St, Auth(p): Auth) -> R {
    if !p.administers_installation() {
        return Err(ApiError::forbidden("only an administrator may see backups"));
    }
    let dir = backups_dir(&core.cfg.data_dir);
    let mut out: Vec<Json> = list_ids(&core.cfg.data_dir)
        .into_iter()
        .rev()
        .map(|id| {
            std::fs::read(dir.join(format!("{id}.json")))
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_else(|| {
                    let bytes = std::fs::metadata(dir.join(format!("{id}.tar")))
                        .map(|m| m.len())
                        .unwrap_or(0);
                    json!({ "id": id, "created": "", "bytes": bytes })
                })
        })
        .collect();
    out.truncate(KEEP * 2);
    Ok(axum::Json(json!(out)).into_response())
}

pub async fn create(State(core): St, Auth(p): Auth) -> R {
    if !p.administers_installation() {
        return Err(ApiError::forbidden("only an administrator may make backups"));
    }
    let op = Op::new("backup", p.cause(), Some(p.person.clone()));
    let id = op.id.clone();
    let j = op.json();
    lock(&core.ops).insert(op);
    let core2 = core.clone();
    tokio::spawn(async move {
        match make(&core2).await {
            Ok(b) => crate::commands::finish(&core2, &id, "done", Some(format!("backup {b} is ready")), None),
            Err(e) => crate::commands::finish(&core2, &id, "failed", None, Some(e)),
        }
    });
    Ok((StatusCode::ACCEPTED, axum::Json(j)).into_response())
}

pub async fn download(State(core): St, Auth(p): Auth, UrlPath(id): UrlPath<String>) -> R {
    if !p.administers_installation() {
        return Err(ApiError::forbidden("only an administrator may download backups"));
    }
    if !valid_id(&id) {
        return Err(ApiError::not_found("backup"));
    }
    let path = backups_dir(&core.cfg.data_dir).join(format!("{id}.tar"));
    let file = tokio::fs::File::open(&path)
        .await
        .map_err(|_| ApiError::not_found("backup"))?;
    let bytes = file
        .metadata()
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
        .len();
    let mut resp = Response::new(Body::from_stream(pieces(file)));
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-tar"),
    );
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(bytes));
    if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"homesm-{id}.tar\"")) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    Ok(resp)
}

/// What `from` holds, a piece at a time. One that cannot be read ends the
/// answer as broken off, never as if that were the end of the file.
fn pieces<F>(from: F) -> impl futures_util::Stream<Item = std::io::Result<bytes::Bytes>>
where
    F: tokio::io::AsyncRead + Unpin,
{
    futures_util::stream::unfold(Some(from), |from| async move {
        use tokio::io::AsyncReadExt;
        let mut f = from?;
        let mut buf = vec![0u8; 64 * 1024];
        match f.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                Some((Ok(bytes::Bytes::from(buf)), Some(f)))
            }
            Err(e) => {
                tracing::warn!("a backup could not be read to its end: {e}");
                Some((Err(e), None))
            }
        }
    })
}

pub async fn delete(State(core): St, Auth(p): Auth, UrlPath(id): UrlPath<String>) -> R {
    if !p.administers_installation() {
        return Err(ApiError::forbidden("only an administrator may delete backups"));
    }
    if !valid_id(&id) {
        return Err(ApiError::not_found("backup"));
    }
    let dir = backups_dir(&core.cfg.data_dir);
    std::fs::remove_file(dir.join(format!("{id}.tar"))).map_err(|_| ApiError::not_found("backup"))?;
    let _ = std::fs::remove_file(dir.join(format!("{id}.json")));
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn staged(core: &Arc<Core>, p: &crate::api::Principal, archive: PathBuf, remove_after: bool) -> R {
    let data = core.cfg.data_dir.clone();
    let _one = STAGING.lock().await;
    // The first one's answer said that it is put in place: a second would
    // take its folder away while HomeSM stops.
    if data.join(PENDING).join(READY).exists() {
        return Err(ApiError::conflict(
            "a restore is ready already, and HomeSM restarts to finish it",
        ));
    }
    let bytes = std::fs::metadata(&archive).map_or(0, |m| m.len());
    if let Some(free) = crate::db::upgrade::free_space(&data)
        && bytes > free.saturating_sub(RESERVE)
    {
        return Err(too_large(free.saturating_sub(RESERVE)));
    }
    let a2 = archive.clone();
    let r = tokio::task::spawn_blocking(move || stage(&data, &a2))
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    if remove_after {
        let _ = std::fs::remove_file(&archive);
    }
    let manifest = r.map_err(|e| ApiError::invalid("", e))?;
    let mut op = Op::new("restore", p.cause(), Some(p.person.clone()));
    op.finish(
        "done",
        Some(format!(
            "the backup of {} from {} is ready; HomeSM restarts to finish restoring",
            manifest["home"].as_str().unwrap_or("a home"),
            manifest["created"].as_str().unwrap_or("?")
        )),
        None,
    );
    let j = op.json();
    lock(&core.ops).insert(op);
    core.request_restart();
    Ok((StatusCode::ACCEPTED, axum::Json(j)).into_response())
}

pub async fn restore_kept(State(core): St, Auth(p): Auth, UrlPath(id): UrlPath<String>) -> R {
    if !p.administers_installation() {
        return Err(ApiError::forbidden("only an administrator may restore"));
    }
    if !valid_id(&id) {
        return Err(ApiError::not_found("backup"));
    }
    let path = backups_dir(&core.cfg.data_dir).join(format!("{id}.tar"));
    if !path.is_file() {
        return Err(ApiError::not_found("backup"));
    }
    staged(&core, &p, path, false).await
}

/// An uploaded backup's file while it is written and read: removed when
/// the request ends, however it ends (finished, refused, its connection
/// broken, or cut off at the core's stop, which drops the request where it
/// waits), so that no partial file stays among the backups.
struct Upload(PathBuf);

impl Drop for Upload {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub async fn restore_upload(State(core): St, Auth(p): Auth, body: Body) -> R {
    if !p.administers_installation() {
        return Err(ApiError::forbidden("only an administrator may restore"));
    }
    let dir = backups_dir(&core.cfg.data_dir);
    std::fs::create_dir_all(&dir).map_err(|e| ApiError::internal(e.to_string()))?;
    let upload = Upload(dir.join(format!(".upload-{}.tar", homesm_base::ids::random(8))));
    let mut file = tokio::fs::File::create(&upload.0)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    let largest = largest(&dir);
    let mut stream = body.into_data_stream();
    let mut total: u64 = 0;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| ApiError::body(&e, e.to_string()))?;
        total += chunk.len() as u64;
        if let Some(l) = largest.filter(|l| total > *l) {
            return Err(too_large(l));
        }
        tokio::io::AsyncWriteExt::write_all(&mut file, &chunk)
            .await
            .map_err(|e| ApiError::internal(e.to_string()))?;
    }
    drop(file);
    staged(&core, &p, upload.0.clone(), false).await
}

#[cfg(test)]
mod stopped_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tar_round_trip() {
        let base = std::env::temp_dir().join(format!("homesm-tar-{}", homesm_base::ids::random(6)));
        let src = base.join("src");
        std::fs::create_dir_all(src.join("modules/zigbee/deep")).unwrap();
        std::fs::write(src.join("home.db"), b"hello").unwrap();
        std::fs::write(src.join("modules/zigbee/deep/keys.json"), vec![7u8; 1500]).unwrap();
        let tar = base.join("b.tar");
        write_tar(&src, &tar).unwrap();
        let dst = base.join("dst");
        let names = read_tar(&tar, &dst).unwrap();
        assert_eq!(names.len(), 2);
        assert_eq!(std::fs::read(dst.join("home.db")).unwrap(), b"hello");
        assert_eq!(
            std::fs::read(dst.join("modules/zigbee/deep/keys.json"))
                .unwrap()
                .len(),
            1500
        );
        let _ = std::fs::remove_dir_all(base);
    }

    /// An upload that does not finish leaves no file among the backups:
    /// neither one whose body breaks off nor one whose request is dropped
    /// while it waits for more (a connection cut off at the core's stop).
    #[tokio::test]
    async fn an_unfinished_upload_leaves_no_file() {
        use crate::api::tests::{home, person, session};
        let h = home().await;
        let amy = person(&h.core, "amy", crate::model::Rights::administrator()).await;
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            header::COOKIE,
            format!("{}={}", crate::api::COOKIE, session(&h.core, &amy))
                .parse()
                .unwrap(),
        );
        headers.insert("x-requested-with", HeaderValue::from_static("test"));
        let p = crate::api::principal(
            &h.core,
            &headers,
            &axum::http::Method::POST,
            Some([127, 0, 0, 1].into()),
            None,
        )
        .unwrap()
        .unwrap();
        let dir = backups_dir(&h.core.cfg.data_dir);
        let uploads = || {
            std::fs::read_dir(&dir)
                .map(|d| {
                    d.filter_map(Result::ok)
                        .filter(|e| e.file_name().to_string_lossy().starts_with(".upload-"))
                        .count()
                })
                .unwrap_or(0)
        };
        let first = || {
            futures_util::stream::iter([Ok::<_, std::io::Error>(axum::body::Bytes::from_static(
                b"part of a tar",
            ))])
        };
        // A body that breaks off.
        let broken = first().chain(futures_util::stream::iter([Err(std::io::Error::other("broken"))]));
        let r = restore_upload(State(h.core.clone()), Auth(p.clone()), Body::from_stream(broken)).await;
        assert!(r.is_err());
        assert_eq!(uploads(), 0, "a broken upload is removed");
        // A body that waits for ever, dropped where it waits.
        let waiting = first().chain(futures_util::stream::pending());
        let task = tokio::spawn(restore_upload(
            State(h.core.clone()),
            Auth(p),
            Body::from_stream(waiting),
        ));
        let begun = tokio::time::Instant::now();
        while uploads() == 0 && begun.elapsed() < std::time::Duration::from_secs(3) {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(uploads(), 1, "the upload is being written");
        task.abort();
        let _ = task.await;
        assert_eq!(uploads(), 0, "a dropped upload is removed");
    }

    #[test]
    fn files_go_in_and_out_of_an_archive_a_piece_at_a_time_and_only_those_asked_for() {
        let base = std::env::temp_dir().join(format!("homesm-tar-{}", homesm_base::ids::random(6)));
        let src = base.join("src");
        std::fs::create_dir_all(src.join("chat/p_home/pictures")).unwrap();
        // Larger than any piece read, of a size no block rounds.
        let big: Vec<u8> = (0..3 * 64 * 1024 + 77).map(|i| (i % 251) as u8).collect();
        std::fs::write(src.join("chat/p_home/chat.db"), &big).unwrap();
        std::fs::write(src.join("chat/p_home/pictures/cp_a"), b"a").unwrap();
        std::fs::write(src.join("home.db"), b"home").unwrap();
        let tar = base.join("b.tar");
        let n = write_tar(&src, &tar).unwrap();
        assert_eq!(n, std::fs::metadata(&tar).unwrap().len());
        let dst = base.join("dst");
        let got = read_tar_where(&tar, &dst, |p| p.starts_with("chat/")).unwrap();
        assert_eq!(got, ["chat/p_home/chat.db", "chat/p_home/pictures/cp_a"]);
        assert_eq!(std::fs::read(dst.join("chat/p_home/chat.db")).unwrap(), big);
        assert!(!dst.join("home.db").exists(), "read past");
        assert_eq!(
            sha256_file(&dst.join("chat/p_home/chat.db")).unwrap(),
            sha256_file(&src.join("chat/p_home/chat.db")).unwrap()
        );
        let _ = std::fs::remove_dir_all(base);
    }

    /// A `home.db` whose installation is a building, or not.
    fn home_db(path: &Path, building: bool) {
        let c = rusqlite::Connection::open(path).unwrap();
        c.execute_batch("CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)")
            .unwrap();
        if building {
            c.execute("INSERT INTO meta (key, value) VALUES ('use', 'building')", [])
                .unwrap();
        }
    }

    #[test]
    fn a_restore_keeps_every_chat_file_there_is_and_brings_one_back_only_where_none_is() {
        for building in [false, true] {
            let base =
                std::env::temp_dir().join(format!("homesm-chat-restore-{}", homesm_base::ids::random(6)));
            let (data, pending, keep) = (
                base.join("data"),
                base.join("data/restore-pending"),
                base.join("keep"),
            );
            for (dir, home, what) in [
                (&data, "p_home", "here"),
                (&pending, "p_home", "backup"),
                (&pending, "p_flat", "backup"),
            ] {
                std::fs::create_dir_all(dir.join("chat").join(home).join("pictures")).unwrap();
                std::fs::write(dir.join("chat").join(home).join("chat.db"), what).unwrap();
            }
            std::fs::write(pending.join("chat/p_flat/pictures/cp_a"), b"a").unwrap();
            // A folder left without its file is set aside, not mixed in.
            std::fs::create_dir_all(data.join("chat/p_flat/pictures")).unwrap();
            std::fs::write(data.join("chat/p_flat/pictures/cp_old"), b"old").unwrap();
            // A name that is no home's is never followed.
            std::fs::create_dir_all(pending.join("chat/..x")).unwrap();
            home_db(&data.join("home.db"), building);
            let homes = chat_to_bring(&data, &pending);
            let back = bring_chat_back(&data, &pending, &keep, &homes, &mut |_| Ok(())).unwrap();
            let here = |h: &str, f: &str| std::fs::read(data.join("chat").join(h).join(f)).ok();
            assert_eq!(
                here("p_home", "chat.db").as_deref(),
                Some(b"here".as_slice()),
                "kept as it is"
            );
            assert_eq!(here("p_home", crate::db::CHAT_RESTORED), None);
            if building {
                assert!(back.is_empty(), "a building's flats get none back");
                assert_eq!(here("p_flat", "chat.db"), None);
            } else {
                assert_eq!(back, ["p_flat"]);
                assert_eq!(here("p_flat", "chat.db").as_deref(), Some(b"backup".as_slice()));
                assert_eq!(here("p_flat", "pictures/cp_a").as_deref(), Some(b"a".as_slice()));
                assert!(
                    here("p_flat", crate::db::CHAT_RESTORED).is_some(),
                    "marked restored"
                );
                assert_eq!(here("p_flat", "pictures/cp_old"), None);
                assert!(keep.join("chat/p_flat/pictures/cp_old").is_file(), "set aside");
            }
            let _ = std::fs::remove_dir_all(base);
        }
    }

    /// What a whole restore sets aside of `chat/` is bounded by
    /// [`CHAT_FOLDERS`], and nothing moves on a `home.db` that cannot be read
    /// or names no home.
    #[test]
    fn a_whole_restore_sets_aside_at_most_its_share_of_chat_folders_and_nothing_on_a_doubtful_home_db() {
        let base = std::env::temp_dir().join(format!("homesm-chat-aside-{}", homesm_base::ids::random(6)));
        let (data, keep) = (base.join("data"), base.join("keep"));
        let chat = data.join("chat");
        let others = CHAT_FOLDERS + 6;
        for i in 0..others {
            std::fs::create_dir_all(chat.join(format!("p_gone{i:05}"))).unwrap();
        }
        std::fs::create_dir_all(chat.join("p_home")).unwrap();
        std::fs::create_dir_all(chat.join(".restore-p_shed")).unwrap();
        std::fs::write(chat.join("stray"), b"not a folder").unwrap();
        let count = |d: &Path| std::fs::read_dir(d).map(|r| r.count()).unwrap_or(0);
        // No home.db; one that cannot be read as an installation; one that
        // names no home: nothing moves.
        set_chat_aside(&data, &keep);
        home_db(&data.join("home.db"), false);
        set_chat_aside(&data, &keep);
        let c = rusqlite::Connection::open(data.join("home.db")).unwrap();
        c.execute_batch("CREATE TABLE place (id TEXT PRIMARY KEY, type TEXT NOT NULL, parent TEXT)")
            .unwrap();
        set_chat_aside(&data, &keep);
        assert!(!keep.exists(), "nothing set aside on a doubtful home.db");
        assert_eq!(count(&chat), others + 3);
        // The home and a room of it: at most CHAT_FOLDERS of chat's names
        // are looked at, the home's own and the folder being worked in
        // staying.
        c.execute(
            "INSERT INTO place (id, type, parent) VALUES ('p_home', 'home', NULL), ('p_gone00000', 'room', 'p_home')",
            [],
        )
        .unwrap();
        drop(c);
        set_chat_aside(&data, &keep);
        let moved = count(&keep.join("chat"));
        assert!(
            (CHAT_FOLDERS - 3..=CHAT_FOLDERS).contains(&moved),
            "{moved} set aside"
        );
        assert_eq!(count(&chat), others + 3 - moved);
        assert!(chat.join("p_home").is_dir() && chat.join(".restore-p_shed").is_dir());
        assert!(chat.join("stray").is_file(), "only folders are set aside");
        assert!(!keep.join("chat").join("p_home").exists());
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn ids() {
        assert!(valid_id("b_20261107_013000"));
        assert!(!valid_id("b_2026../../x"));
    }

    /// Ten are kept at most, and those beyond the newest take together at
    /// most chat's cap of the disk: the oldest go first, and the newest
    /// stays however large it is.
    #[test]
    fn backups_beyond_the_newest_take_at_most_chats_cap_and_the_newest_always_stays() {
        const MIB: u64 = 1 << 20;
        let kept = |sizes: &[u64]| -> Vec<(String, u64)> {
            sizes
                .iter()
                .enumerate()
                .map(|(i, b)| (format!("b_{i:02}"), *b))
                .collect()
        };
        let ids = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        // Small ones: the count alone.
        assert!(beyond(&kept(&[MIB; 10]), 100 * MIB).is_empty());
        assert_eq!(beyond(&kept(&[MIB; 12]), 100 * MIB), ids(&["b_00", "b_01"]));
        // Each holding all of chat: those beyond the newest fit the cap
        // together, the oldest going first.
        let all = kept(&[300 * MIB; 10]);
        assert_eq!(
            beyond(&all, 1024 * MIB),
            ids(&["b_00", "b_01", "b_02", "b_03", "b_04", "b_05"]),
            "three of 300 MiB beside the newest fit 1 GiB"
        );
        // The newest stays though it alone passes the cap: an update's,
        // made last before it installs, among them.
        assert_eq!(
            beyond(&kept(&[MIB, 2048 * MIB]), 1024 * MIB),
            Vec::<String>::new()
        );
        assert_eq!(beyond(&kept(&[2048 * MIB, MIB]), 1024 * MIB), ids(&["b_00"]));
        assert_eq!(beyond(&kept(&[5 * MIB]), 0), Vec::<String>::new());
        assert!(beyond(&[], 0).is_empty());
        // A cap of a tenth of a small disk.
        assert_eq!(
            beyond(&kept(&[40 * MIB, 40 * MIB, 40 * MIB, 40 * MIB]), 100 * MIB),
            ids(&["b_00"])
        );
    }

    /// What a backup stopped by a power cut left behind (`.work-<id>`, a
    /// copy of the files and links to every picture) goes at the start and
    /// before the next backup.
    #[tokio::test]
    async fn a_backups_folder_an_earlier_run_left_goes_at_the_start_and_before_the_next() {
        let h = crate::api::tests::home().await;
        let data = h.core.cfg.data_dir.clone();
        let left = |n: &str| {
            let w = backups_dir(&data).join(format!(".work-{n}"));
            std::fs::create_dir_all(w.join("chat/p_home/pictures")).unwrap();
            std::fs::write(w.join("chat/p_home/chat.db"), b"erased since").unwrap();
            w
        };
        let w = left("b_20261126_030000");
        std::fs::write(backups_dir(&data).join("b_20261126_030000.tar"), b"kept").unwrap();
        let id = make(&h.core).await.unwrap();
        assert!(!w.exists(), "gone before the next backup");
        assert!(backups_dir(&data).join(format!("{id}.tar")).is_file());
        assert!(
            backups_dir(&data).join("b_20261126_030000.tar").is_file(),
            "backups stay"
        );
        // At the start.
        let w = left("b_20261126_040000");
        let c2 = crate::core::Core::open(h.core.cfg.clone()).await.unwrap();
        assert!(!w.exists(), "gone at the start");
        drop(c2);
    }

    /// Two backups made in the same second get different names: the second
    /// takes the next second no backup has, and neither overwrites the
    /// other. The seconds ahead are taken by backups of their own here, so
    /// that the one made now meets one whatever second it is made in.
    #[tokio::test]
    async fn two_backups_made_in_the_same_second_keep_both() {
        let h = crate::api::tests::home().await;
        let dir = backups_dir(&h.core.cfg.data_dir);
        std::fs::create_dir_all(&dir).unwrap();
        let now = now_ms();
        let taken: Vec<String> = (0..5).map(|s| id_at(now + s * 1000)).collect();
        for id in &taken {
            std::fs::write(dir.join(format!("{id}.tar")), b"kept").unwrap();
            std::fs::write(dir.join(format!("{id}.json")), b"{}").unwrap();
        }
        let a = make(&h.core).await.unwrap();
        let b = make(&h.core).await.unwrap();
        assert_ne!(a, b);
        for id in [&a, &b] {
            assert!(valid_id(id), "{id}");
            assert!(!taken.contains(id), "{id} is a name a backup has");
            assert!(dir.join(format!("{id}.tar")).is_file());
        }
        for id in &taken {
            assert_eq!(
                std::fs::read(dir.join(format!("{id}.tar"))).unwrap(),
                b"kept",
                "{id} was overwritten"
            );
        }
        assert!(a < b, "the ids keep the order they were made in");
    }

    /// A stopped module's folder goes into a backup without its `private/`
    /// folder; a module with nothing but keys is not in it at all; a
    /// restore puts the folder back without them and asks for none.
    #[tokio::test]
    async fn a_modules_private_folder_is_in_no_backup() {
        let h = crate::api::tests::home().await;
        let data = h.core.cfg.data_dir.clone();
        let sim = data.join("modules/sim");
        std::fs::create_dir_all(sim.join("private")).unwrap();
        std::fs::create_dir_all(sim.join("peers/private")).unwrap();
        std::fs::write(sim.join("settings.json"), b"{}").unwrap();
        std::fs::write(sim.join("private/key"), b"a private key").unwrap();
        std::fs::write(sim.join("peers/private/note"), b"kept").unwrap();
        let homes = data.join("modules/homes/private");
        std::fs::create_dir_all(&homes).unwrap();
        std::fs::write(homes.join("token"), b"a token").unwrap();
        assert!(!lock(&h.core.host.mods)["sim"].state.starts_with("run"));
        let id = make(&h.core).await.unwrap();
        let tar = backups_dir(&data).join(format!("{id}.tar"));
        let out = data.join("unpacked");
        let names = read_tar(&tar, &out).unwrap();
        assert!(
            names.iter().any(|n| n == "modules/sim/settings.json"),
            "{names:?}"
        );
        assert!(
            names.iter().any(|n| n == "modules/sim/peers/private/note"),
            "{names:?}"
        );
        assert!(
            names.iter().all(|n| !n.contains("modules/sim/private")),
            "{names:?}"
        );
        assert!(names.iter().all(|n| !n.starts_with("modules/homes")), "{names:?}");
        let manifest: Json =
            serde_json::from_slice(&std::fs::read(out.join("manifest.json")).unwrap()).unwrap();
        assert!(manifest["modules"].as_array().unwrap().iter().any(|m| m == "sim"));
        assert!(
            !manifest["modules"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m == "homes")
        );
        // Put back on the same machine: the folder as it was in the backup,
        // and the machine's own keys with it, also of a module that was not
        // in the backup; no copy of them stays in the folder kept beside it.
        std::fs::write(sim.join("private/key"), b"the key of today").unwrap();
        stage(&data, &tar).unwrap();
        assert!(apply_pending(&data).unwrap());
        assert!(data.join("modules/sim/settings.json").is_file());
        assert_eq!(
            std::fs::read(data.join("modules/sim/private/key")).unwrap(),
            b"the key of today"
        );
        assert_eq!(
            std::fs::read(data.join("modules/sim/peers/private/note")).unwrap(),
            b"kept"
        );
        assert_eq!(
            std::fs::read(data.join("modules/homes/private/token")).unwrap(),
            b"a token"
        );
        for e in std::fs::read_dir(&data).unwrap().flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with("before-restore-") {
                assert!(!e.path().join("modules/sim/private").exists(), "{n}");
                assert!(!e.path().join("modules/homes/private").exists(), "{n}");
            }
        }
    }

    /// calsync stopped (safe mode, a crash loop, idle or starting): its
    /// store with the accounts' tokens and passwords, private/calsync.db,
    /// stays out of the backup all the same (A91).
    #[tokio::test]
    async fn a_stopped_calsyncs_store_is_in_no_backup() {
        let h = crate::api::tests::home().await;
        let data = h.core.cfg.data_dir.clone();
        let cs = data.join("modules/calsync");
        std::fs::create_dir_all(cs.join(homesm_protocol::PRIVATE_DIR)).unwrap();
        std::fs::write(cs.join("private/calsync.db"), b"a refresh token").unwrap();
        std::fs::write(cs.join("private/calsync.db-wal"), b"a password").unwrap();
        std::fs::write(cs.join("left.json"), b"{}").unwrap();
        assert!(!lock(&h.core.host.mods)["calsync"].state.starts_with("run"));
        let id = make(&h.core).await.unwrap();
        let tar = backups_dir(&data).join(format!("{id}.tar"));
        let names = read_tar(&tar, &data.join("unpacked")).unwrap();
        assert!(
            names.iter().any(|n| n == "modules/calsync/left.json"),
            "{names:?}"
        );
        assert!(
            names.iter().all(|n| !n.starts_with("modules/calsync/private")),
            "{names:?}"
        );
    }

    /// A backup that holds a `private/` folder all the same (one made by
    /// hand) is not believed over the machine's own keys; a machine that has
    /// none keeps none from it either.
    #[test]
    fn a_restore_keeps_the_machines_own_keys_over_a_backups() {
        let base = std::env::temp_dir().join(format!("homesm-keep-{}", homesm_base::ids::random(6)));
        let before = base.join("before/modules");
        let now = base.join("now/modules");
        std::fs::create_dir_all(before.join("wireguard/private")).unwrap();
        std::fs::write(before.join("wireguard/private/key"), b"mine").unwrap();
        std::fs::create_dir_all(before.join("plain")).unwrap();
        std::fs::create_dir_all(now.join("wireguard/private")).unwrap();
        std::fs::write(now.join("wireguard/private/key"), b"the backup's").unwrap();
        std::fs::write(now.join("wireguard/private/more"), b"the backup's").unwrap();
        std::fs::create_dir_all(now.join("ddns/private")).unwrap();
        std::fs::write(now.join("ddns/private/token"), b"the backup's").unwrap();
        std::fs::write(now.join("ddns/settings.json"), b"{}").unwrap();
        drop_private(&now).unwrap();
        keep_private(&before, &now).unwrap();
        assert_eq!(std::fs::read(now.join("wireguard/private/key")).unwrap(), b"mine");
        assert!(!now.join("wireguard/private/more").exists());
        assert!(!now.join("ddns/private").exists());
        assert!(now.join("ddns/settings.json").is_file());
        assert!(!now.join("plain").exists());
        assert!(!before.join("wireguard/private").exists());
        // Nothing kept before: nothing to do.
        keep_private(&base.join("nowhere"), &now).unwrap();
        let _ = std::fs::remove_dir_all(base);
    }

    /// The switch "From outside: post-quantum connections only" is kept in
    /// `secrets.db` beside Remote Link's documents, and a backup keeps it:
    /// restored, it is as it was when the backup was made.
    #[tokio::test]
    async fn a_backup_keeps_the_switch_for_post_quantum_connections() {
        let h = crate::api::tests::home().await;
        let data = h.core.cfg.data_dir.clone();
        let set = |on: &'static str| {
            let core = h.core.clone();
            async move {
                core.db
                    .call(move |dbs| {
                        dbs.secrets
                            .execute(
                                "INSERT INTO remote_link (part, document) VALUES ('post_quantum_only', ?1)
                                 ON CONFLICT(part) DO UPDATE SET document = excluded.document",
                                rusqlite::params![on],
                            )
                            .map(|_| ())
                            .map_err(|e| e.to_string())
                    })
                    .await
                    .unwrap();
            }
        };
        set("true").await;
        let id = make(&h.core).await.unwrap();
        let tar = backups_dir(&data).join(format!("{id}.tar"));
        set("false").await;
        stage(&data, &tar).unwrap();
        assert!(apply_pending(&data).unwrap());
        let conn = rusqlite::Connection::open(data.join("secrets.db")).unwrap();
        let kept: String = conn
            .query_row(
                "SELECT document FROM remote_link WHERE part = 'post_quantum_only'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(kept, "true");
    }
}
