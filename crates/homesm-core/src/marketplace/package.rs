//! An item's file (architecture.md, A81; docs/contracts/marketplace.md, "An
//! item's file"): a plain tar archive that carries `manifest.json` and the
//! files that manifest lists, and nothing else.
//!
//! It is read in memory, after the whole file was checked against the
//! SHA-256 and size the catalogue (plain, fetched over HTTPS) names. Nothing here writes a file:
//! what comes out is the manifest and each file's bytes, for the caller to
//! hand to what uses them.

use homesm_lists::Manifest;
use sha2::{Digest, Sha256};

/// The manifest's name inside an item's file.
pub const MANIFEST: &str = "manifest.json";
/// The most files an item this version installs holds, the manifest not counted.
pub const FILES: usize = 32;
/// The largest `manifest.json` read.
pub const MANIFEST_BYTES: usize = 64 * 1024;
/// The longest path of a file inside an item.
pub const PATH_MAX: usize = 200;
const BLOCK: usize = 512;

/// One file of an item, as its manifest names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub path: String,
    /// Its SHA-256 in lower-case hexadecimal, as found.
    pub sha256: String,
    pub data: Vec<u8>,
}

/// An item's file, opened: its own manifest and the files it lists.
#[derive(Debug, Clone)]
pub struct Package {
    pub manifest: Manifest,
    /// The text of `manifest.json` as the file holds it.
    pub manifest_text: Vec<u8>,
    pub files: Vec<File>,
}

pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(char::from(DIGITS[usize::from(b >> 4)]));
        out.push(char::from(DIGITS[usize::from(b & 15)]));
    }
    out
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

/// Whether a path names a file inside the item's own place and nowhere
/// else: relative, in parts divided by `/`, none of them empty, `.` or
/// `..`, without a backslash, a colon or a control character, at most
/// [`PATH_MAX`] bytes. A path is only ever a name here; this check keeps it
/// one wherever it is used later.
///
/// # Errors
/// Why it does not, in English.
pub fn clean_path(path: &str) -> Result<(), String> {
    let refused = |why: &str| Err(format!("the path {path:?} {why}"));
    if path.is_empty() || path.len() > PATH_MAX {
        return refused("is empty or longer than 200 bytes");
    }
    if path.starts_with('/') {
        return refused("is not relative");
    }
    if path.chars().any(|c| c == '\\' || c == ':' || c.is_control()) {
        return refused("holds a backslash, a colon or a control character");
    }
    if path
        .split('/')
        .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return refused("leaves the item's folder or has an empty part");
    }
    Ok(())
}

/// A path as the file systems see it that tell no capital from a small
/// letter, and pass over a dot or a space at the end of a name.
fn as_a_place(path: &str) -> String {
    path.split('/')
        .map(|part| part.trim_end_matches(['.', ' ']).to_lowercase())
        .collect::<Vec<_>>()
        .join("/")
}

fn octal(field: &[u8]) -> Option<u64> {
    let digits: Vec<u8> = field
        .iter()
        .copied()
        .skip_while(|b| *b == b' ')
        .take_while(|b| *b != 0 && *b != b' ')
        .collect();
    if digits.is_empty() {
        return Some(0);
    }
    let mut value: u64 = 0;
    for d in digits {
        if !(b'0'..=b'7').contains(&d) {
            return None;
        }
        value = value.checked_mul(8)?.checked_add(u64::from(d - b'0'))?;
    }
    Some(value)
}

fn text(field: &[u8]) -> Result<&str, String> {
    let end = field.iter().position(|b| *b == 0).unwrap_or(field.len());
    std::str::from_utf8(&field[..end]).map_err(|_| "a name in the archive is not UTF-8".to_owned())
}

/// The regular files of a tar archive, by name. Directories and pax headers
/// are passed over (every file is then held against the manifest by name and
/// SHA-256, so what a pax header says changes nothing that is accepted);
/// links, devices and every other kind of entry refuse the archive.
fn entries(bytes: &[u8]) -> Result<Vec<(String, &[u8])>, String> {
    if bytes.is_empty() || !bytes.len().is_multiple_of(BLOCK) {
        return Err("the file is not a tar archive: its length is not a multiple of 512 bytes".into());
    }
    let mut found: Vec<(String, &[u8])> = Vec::new();
    let mut at = 0;
    let mut ended = false;
    while at + BLOCK <= bytes.len() {
        let header = &bytes[at..at + BLOCK];
        at += BLOCK;
        if header.iter().all(|b| *b == 0) {
            ended = true;
            break;
        }
        // The checksum: the header's bytes summed, its own field as spaces.
        let sum: u64 = header
            .iter()
            .enumerate()
            .map(|(i, b)| {
                if (148..156).contains(&i) {
                    32
                } else {
                    u64::from(*b)
                }
            })
            .sum();
        if octal(&header[148..156]) != Some(sum) {
            return Err("the file is not a tar archive: a header's checksum is wrong".into());
        }
        let size = octal(&header[124..136]).ok_or("the archive has a size that cannot be read")?;
        let size = usize::try_from(size).map_err(|_| "the archive has a size that cannot be read")?;
        let padded = size
            .checked_add(BLOCK - 1)
            .map(|n| n / BLOCK * BLOCK)
            .ok_or("the archive has a size that cannot be read")?;
        if padded > bytes.len() - at {
            return Err("the archive ends before its last file does".into());
        }
        let data = &bytes[at..at + size];
        at += padded;
        match header[156] {
            b'0' | 0 => {}
            b'5' | b'x' | b'g' => continue,
            other => {
                return Err(format!(
                    "the archive holds an entry that is not a file (type {:?})",
                    char::from(other)
                ));
            }
        }
        let name = text(&header[..100])?;
        let prefix = if &header[257..262] == b"ustar" {
            text(&header[345..500])?
        } else {
            ""
        };
        let name = if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{prefix}/{name}")
        };
        // `./manifest.json` is how some tools write a name; it means the same.
        let name = name.strip_prefix("./").unwrap_or(&name).to_owned();
        if found.iter().any(|(n, _)| *n == name) {
            return Err(format!("the archive holds {name:?} twice"));
        }
        if found.len() > FILES {
            return Err(format!("the archive holds more than {FILES} files"));
        }
        found.push((name, data));
    }
    if !ended || bytes[at..].iter().any(|b| *b != 0) {
        return Err("the file is not a tar archive: it does not end as one".into());
    }
    Ok(found)
}

/// Opens an item's file: a tar archive whose `manifest.json` lists every
/// other file in it with its SHA-256, and which holds nothing else.
///
/// # Errors
/// Why the file is not an item, in English.
pub fn open(bytes: &[u8]) -> Result<Package, String> {
    let found = entries(bytes)?;
    let Some((_, manifest)) = found.iter().find(|(name, _)| name == MANIFEST) else {
        return Err("the archive holds no manifest.json".into());
    };
    if manifest.len() > MANIFEST_BYTES {
        return Err("the archive's manifest.json is larger than 64 KiB".into());
    }
    let manifest_text = manifest.to_vec();
    let manifest: Manifest = serde_json::from_slice(manifest)
        .map_err(|e| format!("the archive's manifest.json is not a manifest: {e}"))?;
    if manifest.files.is_empty() || manifest.files.len() > FILES {
        return Err(format!("the manifest lists no file, or more than {FILES}"));
    }
    let mut files = Vec::with_capacity(manifest.files.len());
    for listed in &manifest.files {
        clean_path(&listed.path)?;
        let place = as_a_place(&listed.path);
        if place == MANIFEST {
            return Err("the manifest lists itself as a file".into());
        }
        if files.iter().any(|f: &File| as_a_place(&f.path) == place) {
            return Err(format!("the manifest lists {:?} twice", listed.path));
        }
        let Some((_, data)) = found.iter().find(|(name, _)| *name == listed.path) else {
            return Err(format!(
                "the archive does not hold {:?}, which its manifest lists",
                listed.path
            ));
        };
        let sum = hex(&sha256(data));
        if sum != listed.sha256 {
            return Err(format!(
                "{:?} is not the file its manifest lists: its SHA-256 differs",
                listed.path
            ));
        }
        files.push(File {
            path: listed.path.clone(),
            sha256: sum,
            data: data.to_vec(),
        });
    }
    if let Some((name, _)) = found
        .iter()
        .find(|(name, _)| name != MANIFEST && !files.iter().any(|f| f.path == *name))
    {
        return Err(format!(
            "the archive holds {name:?}, which its manifest does not list"
        ));
    }
    Ok(Package {
        manifest,
        manifest_text,
        files,
    })
}

/// A ustar archive of these files, for tests and for nothing else: the
/// program only reads items.
#[cfg(any(test, feature = "testing"))]
pub fn tar(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, data) in files {
        let mut h = [0u8; BLOCK];
        h[..name.len()].copy_from_slice(name.as_bytes());
        h[100..107].copy_from_slice(b"0000644");
        h[108..115].copy_from_slice(b"0000000");
        h[116..123].copy_from_slice(b"0000000");
        h[124..135].copy_from_slice(format!("{:011o}", data.len()).as_bytes());
        h[136..147].copy_from_slice(b"00000000000");
        h[156] = b'0';
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        h[148..156].copy_from_slice(b"        ");
        let sum: u32 = h.iter().map(|b| u32::from(*b)).sum();
        h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        out.extend_from_slice(&h);
        out.extend_from_slice(data);
        out.resize(out.len().div_ceil(BLOCK) * BLOCK, 0);
    }
    out.extend_from_slice(&[0u8; 2 * BLOCK]);
    out
}
