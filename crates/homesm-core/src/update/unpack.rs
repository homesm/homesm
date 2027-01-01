//! Unpacks a release's archive, as `packaging/dist.sh` makes it, into a folder: the `.tar.gz`
//! for Linux, macOS and Android, or the `.zip` for Windows, by what the file begins with. A
//! piece at a time, so that neither the archive nor any file of it is held in memory.
//!
//! The archive was checked against the channel file before it comes here. Its form
//! is checked all the same: one folder at the top, regular files and folders only, no path
//! that leaves it, and limits on what it unpacks to.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZError, MZFlush, MZStatus};

/// The most entries an archive may hold. A release holds about a thousand (the web UI's
/// files, each with its compressed copy).
pub const MAX_ENTRIES: usize = 8192;
/// The most an archive may unpack to: 1 GiB.
pub const MAX_UNPACKED: u64 = 1024 * 1024 * 1024;
/// The longest path of an entry.
pub const MAX_PATH: usize = 1024;
/// The most the list of a zip archive's entries may take.
const MAX_LIST: u64 = 4 * 1024 * 1024;
/// The piece read and written at a time.
const PIECE: usize = 64 * 1024;

/// A deflate stream (RFC 1951) read as its unpacked bytes.
struct Inflate<R: Read> {
    from: R,
    state: Box<InflateState>,
    held: Vec<u8>,
    /// What of `held` is still to be given to the inflater.
    at: usize,
    filled: usize,
    ended: bool,
}

impl<R: Read> Inflate<R> {
    fn new(from: R) -> Inflate<R> {
        Inflate {
            from,
            state: InflateState::new_boxed(DataFormat::Raw),
            held: vec![0u8; PIECE],
            at: 0,
            filled: 0,
            ended: false,
        }
    }
}

/// Reads the header of a gzip file (RFC 1952); the deflate stream follows.
fn gunzip<R: Read>(mut from: R) -> std::io::Result<Inflate<R>> {
    let bad = || std::io::Error::other("this is neither a gzip nor a zip file");
    let mut head = [0u8; 10];
    from.read_exact(&mut head)?;
    if head[0] != 0x1f || head[1] != 0x8b || head[2] != 8 {
        return Err(bad());
    }
    let flags = head[3];
    let mut byte = [0u8; 1];
    if flags & 0x04 != 0 {
        let mut len = [0u8; 2];
        from.read_exact(&mut len)?;
        let mut extra = vec![0u8; usize::from(u16::from_le_bytes(len))];
        from.read_exact(&mut extra)?;
    }
    // A file name and a comment, each ended by a zero byte, of at most 4 KiB.
    for flag in [0x08u8, 0x10] {
        if flags & flag != 0 {
            let mut n = 0usize;
            loop {
                from.read_exact(&mut byte)?;
                n += 1;
                if byte[0] == 0 {
                    break;
                }
                if n > 4096 {
                    return Err(bad());
                }
            }
        }
    }
    if flags & 0x02 != 0 {
        let mut crc = [0u8; 2];
        from.read_exact(&mut crc)?;
    }
    Ok(Inflate::new(from))
}

impl<R: Read> Read for Inflate<R> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if out.is_empty() || self.ended {
            return Ok(0);
        }
        loop {
            let mut source_ended = false;
            if self.at == self.filled {
                self.filled = self.from.read(&mut self.held)?;
                self.at = 0;
                source_ended = self.filled == 0;
            }
            let flush = if source_ended {
                MZFlush::Finish
            } else {
                MZFlush::None
            };
            let r = inflate(&mut self.state, &self.held[self.at..self.filled], out, flush);
            self.at += r.bytes_consumed;
            match r.status {
                Ok(MZStatus::StreamEnd) => self.ended = true,
                Ok(_) | Err(MZError::Buf) => {}
                Err(e) => {
                    return Err(std::io::Error::other(format!(
                        "the archive cannot be unpacked: {e:?}"
                    )));
                }
            }
            if r.bytes_written > 0 || self.ended {
                return Ok(r.bytes_written);
            }
            if source_ended {
                return Err(std::io::Error::other("the archive ends too early"));
            }
        }
    }
}

fn octal(field: &[u8]) -> Option<u64> {
    let text = std::str::from_utf8(field).ok()?;
    let text = text.trim_matches(|c: char| c == '\0' || c == ' ');
    if text.is_empty() {
        Some(0)
    } else {
        u64::from_str_radix(text, 8).ok()
    }
}

fn text(field: &[u8]) -> String {
    let end = field.iter().position(|b| *b == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).into_owned()
}

/// Why an archive was not unpacked.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// It is not an archive of HomeSM.
    Archive(String),
    /// It could not be written.
    Storage(String),
}

fn archive(e: impl ToString) -> Refused {
    Refused::Archive(e.to_string())
}

fn stored(path: &Path, e: std::io::Error) -> Refused {
    Refused::Storage(format!("{}: {e}", path.display()))
}

/// The path of an entry below the archive's one top folder: none for the top folder itself.
/// What parts folders or names a drive on Windows is in no name of a release.
fn below_top(full: &str, top: &mut Option<String>) -> Result<Option<PathBuf>, String> {
    let not_allowed = || format!("the archive holds a path that is not allowed: {full}");
    if full.len() > MAX_PATH || full.contains(['\\', ':']) {
        return Err(not_allowed());
    }
    let mut parts = Vec::new();
    for part in Path::new(full).components() {
        match part {
            Component::Normal(p) => parts.push(p.to_owned()),
            Component::CurDir => {}
            _ => return Err(not_allowed()),
        }
    }
    let Some(first) = parts.first().and_then(|p| p.to_str()) else {
        return Ok(None);
    };
    match top {
        Some(t) if t != first => return Err("the archive has more than one folder at its top".into()),
        Some(_) => {}
        None => *top = Some(first.to_owned()),
    }
    if parts.len() == 1 {
        return Ok(None);
    }
    Ok(Some(parts.iter().skip(1).collect()))
}

/// Unpacks the archive at `from` into the new folder `into`, without the archive's one
/// top folder, and answers how many files it wrote.
///
/// # Errors
/// What is wrong with the archive, or what could not be written. `into` may then hold a
/// part of it: the caller removes it.
pub fn unpack(from: &Path, into: &Path) -> Result<usize, Refused> {
    let mut file = File::open(from).map_err(|e| stored(from, e))?;
    std::fs::create_dir_all(into).map_err(|e| stored(into, e))?;
    let mut first = [0u8; 4];
    file.read_exact(&mut first).map_err(archive)?;
    file.rewind().map_err(|e| stored(from, e))?;
    if &first == ZIP_FILE {
        unzip(file, into)
    } else {
        untar(file, into)
    }
}

/// How the parts of a zip archive begin: a file in it, an entry of the list at its end, and
/// the record that says where the list is.
const ZIP_FILE: &[u8; 4] = b"PK\x03\x04";
const ZIP_ENTRY: &[u8; 4] = b"PK\x01\x02";
const ZIP_END: &[u8; 4] = b"PK\x05\x06";

/// A zip archive as Python's `zipfile` writes it: its files stored or deflated, in one part,
/// without a comment, encryption or the 64-bit form. Its list of entries says what it holds.
fn unzip(mut file: File, into: &Path) -> Result<usize, Refused> {
    let damaged = || archive("the archive is damaged");
    let two = |b: &[u8], at: usize| usize::from(u16::from_le_bytes([b[at], b[at + 1]]));
    let four = |b: &[u8], at: usize| u64::from(u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]));
    let mut end = [0u8; 22];
    file.seek(SeekFrom::End(-22)).map_err(archive)?;
    file.read_exact(&mut end).map_err(archive)?;
    if &end[..4] != ZIP_END {
        return Err(damaged());
    }
    let (entries, size, at) = (two(&end, 10), four(&end, 12), four(&end, 16));
    if entries > MAX_ENTRIES || size > MAX_LIST {
        return Err(archive(format!(
            "the archive holds more than {MAX_ENTRIES} entries"
        )));
    }
    let mut list = Vec::new();
    file.seek(SeekFrom::Start(at)).map_err(archive)?;
    (&mut file).take(size).read_to_end(&mut list).map_err(archive)?;
    let mut list = list.as_slice();
    let mut top: Option<String> = None;
    let (mut files, mut unpacked) = (0usize, 0u64);
    let mut piece = vec![0u8; PIECE];
    for _ in 0..entries {
        let (entry, rest) = list.split_at_checked(46).ok_or_else(damaged)?;
        if &entry[..4] != ZIP_ENTRY {
            return Err(damaged());
        }
        let (flags, method) = (two(entry, 8), two(entry, 10));
        let (packed, size, at) = (four(entry, 20), four(entry, 24), four(entry, 42));
        let name = two(entry, 28);
        let after = name + two(entry, 30) + two(entry, 32);
        let (named, next) = rest.split_at_checked(after).ok_or_else(damaged)?;
        list = next;
        let full = std::str::from_utf8(&named[..name]).map_err(archive)?;
        let rel = below_top(full, &mut top).map_err(archive)?;
        if full.ends_with('/') {
            if let Some(rel) = rel {
                let dir = into.join(rel);
                std::fs::create_dir_all(&dir).map_err(|e| stored(&dir, e))?;
            }
            continue;
        }
        let Some(rel) = rel else {
            return Err(archive(format!("the archive holds a file at its top: {full}")));
        };
        unpacked += size;
        if unpacked > MAX_UNPACKED {
            return Err(archive("the archive unpacks to more than 1 GiB"));
        }
        // The file's own head says the same again, with a length of its own.
        let mut head = [0u8; 30];
        file.seek(SeekFrom::Start(at)).map_err(archive)?;
        file.read_exact(&mut head).map_err(archive)?;
        if &head[..4] != ZIP_FILE || flags & 1 != 0 {
            return Err(damaged());
        }
        let skipped = two(&head, 26) + two(&head, 28);
        file.seek(SeekFrom::Current(skipped as i64)).map_err(archive)?;
        let from = (&mut file).take(packed);
        let path = into.join(rel);
        match method {
            0 => put(from, size, &path, false, &mut piece)?,
            8 => put(Inflate::new(from), size, &path, false, &mut piece)?,
            other => {
                return Err(archive(format!(
                    "the archive holds a file packed in a way this program does not know ({full}, method {other})"
                )));
            }
        }
        files += 1;
    }
    Ok(files)
}

/// Writes the next `size` bytes of `from` as the file `path`, with its folder.
fn put(mut from: impl Read, size: u64, path: &Path, program: bool, piece: &mut [u8]) -> Result<(), Refused> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| stored(dir, e))?;
    }
    let mut out = File::create(path).map_err(|e| stored(path, e))?;
    let mut left = size;
    while left > 0 {
        let n = left.min(piece.len() as u64) as usize;
        from.read_exact(&mut piece[..n]).map_err(archive)?;
        out.write_all(&piece[..n]).map_err(|e| stored(path, e))?;
        left -= n as u64;
    }
    drop(out);
    set_mode(path, program);
    Ok(())
}

/// A gzipped tar archive, as GNU tar writes it.
fn untar(file: File, into: &Path) -> Result<usize, Refused> {
    let mut tar = gunzip(BufReader::with_capacity(PIECE, file)).map_err(archive)?;
    let mut top: Option<String> = None;
    let mut long_name: Option<String> = None;
    let (mut entries, mut files, mut unpacked) = (0usize, 0usize, 0u64);
    let mut piece = vec![0u8; PIECE];
    loop {
        let mut h = [0u8; 512];
        match tar.read_exact(&mut h) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(archive(e)),
        }
        if h.iter().all(|b| *b == 0) {
            break;
        }
        entries += 1;
        if entries > MAX_ENTRIES {
            return Err(archive(format!(
                "the archive holds more than {MAX_ENTRIES} entries"
            )));
        }
        let size = octal(&h[124..136]).ok_or_else(|| archive("the archive is damaged"))?;
        let mode = octal(&h[100..108]).unwrap_or(0o644);
        let kind = h[156];
        let padded = size.div_ceil(512) * 512;
        // GNU tar writes a name longer than 100 bytes as an entry of its own before the
        // file's; pax writes it as `path=` in an extended header.
        if kind == b'L' || kind == b'x' {
            if size > MAX_PATH as u64 * 4 {
                return Err(archive("the archive holds a name that is too long"));
            }
            let mut name = vec![0u8; padded as usize];
            tar.read_exact(&mut name).map_err(archive)?;
            name.truncate(size as usize);
            if kind == b'L' {
                long_name = Some(text(&name));
            } else if let Some(path) = pax_path(&name) {
                long_name = Some(path);
            }
            continue;
        }
        let named = {
            let (name, prefix) = (text(&h[0..100]), text(&h[345..500]));
            // The prefix is POSIX ustar's; GNU's own format keeps other things there.
            if prefix.is_empty() || &h[257..263] != b"ustar\0" {
                name
            } else {
                format!("{prefix}/{name}")
            }
        };
        let full = long_name.take().unwrap_or(named);
        match kind {
            // A pax header for the whole archive: nothing of it is used.
            b'g' => {
                skip(&mut tar, padded, &mut piece)?;
            }
            b'5' => {
                if let Some(rel) = below_top(&full, &mut top).map_err(archive)? {
                    let dir = into.join(rel);
                    std::fs::create_dir_all(&dir).map_err(|e| stored(&dir, e))?;
                }
                skip(&mut tar, padded, &mut piece)?;
            }
            b'0' | 0 => {
                unpacked += size;
                if unpacked > MAX_UNPACKED {
                    return Err(archive("the archive unpacks to more than 1 GiB"));
                }
                let Some(rel) = below_top(&full, &mut top).map_err(archive)? else {
                    return Err(archive(format!("the archive holds a file at its top: {full}")));
                };
                put(&mut tar, size, &into.join(rel), mode & 0o111 != 0, &mut piece)?;
                skip(&mut tar, padded - size, &mut piece)?;
                files += 1;
            }
            other => {
                return Err(archive(format!(
                    "the archive holds something that is neither a file nor a folder ({full}, type {})",
                    char::from(other)
                )));
            }
        }
    }
    Ok(files)
}

fn skip(from: &mut impl Read, mut left: u64, piece: &mut [u8]) -> Result<(), Refused> {
    while left > 0 {
        let n = left.min(piece.len() as u64) as usize;
        from.read_exact(&mut piece[..n]).map_err(archive)?;
        left -= n as u64;
    }
    Ok(())
}

/// The `path` of a pax extended header: records of the form `<length> <key>=<value>\n`.
fn pax_path(mut records: &[u8]) -> Option<String> {
    while !records.is_empty() {
        let space = records.iter().position(|b| *b == b' ')?;
        let len: usize = std::str::from_utf8(&records[..space]).ok()?.parse().ok()?;
        let record = records.get(space + 1..len)?;
        if let Some(value) = record.strip_prefix(b"path=") {
            return Some(text(value.strip_suffix(b"\n").unwrap_or(value)));
        }
        records = records.get(len..)?;
    }
    None
}

/// A program may be run by everyone and written by its owner; any other file is only read.
fn set_mode(path: &Path, program: bool) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if program { 0o755 } else { 0o644 };
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
    }
    #[cfg(not(unix))]
    {
        let _ = (path, program);
    }
}
