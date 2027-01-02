//! What a paired phone keeps, in one file the app names, sealed with a key
//! the app passes in (the app keeps that key under a key of Android's
//! Keystore). Nothing of it is written in clear.
//!
//! The file: the line [`HEADER`] (which names the format and its
//! algorithm), a nonce of 12 random bytes, then AES-256-GCM of the kept
//! values as JSON, with the header line as the associated data. A file that
//! does not open with the key given (another key, a damaged file, another
//! format) is [`KeepError::Unreadable`], and is never written over by that.
//! A new file is written beside the old one and renamed over it, so a stop
//! in the middle leaves the old one or the new one, never a part.

use std::io::{Read, Write};
use std::path::Path;

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use homesm_link::Secret;
use homesm_link::client::Phone;
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

/// The file's first line: the format, its version and its algorithm.
pub const HEADER: &[u8] = b"homesm-link-phone/1 AES-256-GCM\n";
/// The length of the sealing key.
pub const KEY_LEN: usize = 32;
/// The largest file read: what a phone keeps is well under 2 KiB.
pub const MAX_FILE: u64 = 64 * 1024;
const TAG_LEN: usize = 16;

/// The key the file is sealed with. Never printed, wiped when dropped.
pub struct SealingKey([u8; KEY_LEN]);

impl SealingKey {
    /// The key, from exactly [`KEY_LEN`] bytes.
    pub fn from_slice(bytes: &[u8]) -> Option<SealingKey> {
        let k: [u8; KEY_LEN] = bytes.try_into().ok()?;
        Some(SealingKey(k))
    }
}

impl Drop for SealingKey {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl std::fmt::Debug for SealingKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SealingKey(..)")
    }
}

/// What a paired phone keeps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    /// The pinned fingerprint, the phone's id, the generation, the current
    /// secret, the next one while a move forward is not answered, and every
    /// address of the home (`home`, then `outside`).
    pub phone: Phone,
    /// The home network's addresses: the code's.
    pub home: Vec<String>,
    /// The home's public name with port 443, when Remote Link gives it one:
    /// reached through the relay.
    pub outside: Vec<String>,
    /// When the current secret was taken (milliseconds since 1970): it moves
    /// forward once it is 24 hours old.
    pub since_ms: u64,
    /// A second next secret, while the one in `phone.next` is not known to
    /// be the home's: a move asked on a link of the current generation to
    /// settle which the home holds. At most one of the two is the home's.
    pub next_alt: Option<Secret>,
    /// No move forward is asked before this time (milliseconds since 1970):
    /// set after the home answered `409`.
    pub retry_ms: u64,
    /// The wait after the next `409`: an hour, doubling to a day.
    pub backoff_ms: u64,
}

/// The first wait after a `409`.
pub const BACKOFF_FIRST_MS: u64 = 60 * 60 * 1000;
/// The longest wait after a `409`.
pub const BACKOFF_MAX_MS: u64 = 24 * 60 * 60 * 1000;

/// What fails with the file. A message names no secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeepError {
    /// There is no file: the phone is not paired.
    Missing,
    /// The file does not open with this key, or is not one.
    Unreadable,
    /// Reading or writing failed.
    Io(String),
}

impl std::fmt::Display for KeepError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KeepError::Missing => f.write_str("no pairing is kept"),
            KeepError::Unreadable => f.write_str("the pairing's file does not open with this key"),
            KeepError::Io(why) => write!(f, "the pairing's file: {why}"),
        }
    }
}

/// The values as the sealed JSON holds them; the secrets' text is wiped
/// when dropped.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Text {
    fingerprint: String,
    id: String,
    generation: u64,
    secret: String,
    #[serde(default)]
    next: Option<String>,
    home: Vec<String>,
    outside: Vec<String>,
    since_ms: u64,
    #[serde(default)]
    next_alt: Option<String>,
    #[serde(default)]
    retry_ms: u64,
    #[serde(default)]
    backoff_ms: u64,
}

impl Drop for Text {
    fn drop(&mut self) {
        self.secret.zeroize();
        for n in [self.next.as_mut(), self.next_alt.as_mut()].into_iter().flatten() {
            n.zeroize();
        }
    }
}

fn cipher(key: &SealingKey) -> Result<LessSafeKey, KeepError> {
    UnboundKey::new(&AES_256_GCM, &key.0)
        .map(LessSafeKey::new)
        .map_err(|_| KeepError::Io("the sealing key is not one".into()))
}

/// The sealed bytes of `kept`.
///
/// # Errors
/// The random source or the cipher failed.
pub fn seal(kept: &Kept, key: &SealingKey) -> Result<Vec<u8>, KeepError> {
    let text = Text {
        fingerprint: kept.phone.fingerprint.clone(),
        id: kept.phone.id.clone(),
        generation: kept.phone.generation,
        secret: kept.phone.secret.to_b64(),
        next: kept.phone.next.as_ref().map(Secret::to_b64),
        home: kept.home.clone(),
        outside: kept.outside.clone(),
        since_ms: kept.since_ms,
        next_alt: kept.next_alt.as_ref().map(Secret::to_b64),
        retry_ms: kept.retry_ms,
        backoff_ms: kept.backoff_ms,
    };
    let mut plain = serde_json::to_vec(&text).map_err(|e| KeepError::Io(e.to_string()))?;
    drop(text);
    let sealed = seal_plain(&plain, key);
    plain.zeroize();
    sealed
}

/// The sealed bytes of any plaintext, as [`seal`] writes them.
pub(crate) fn seal_plain(plain: &[u8], key: &SealingKey) -> Result<Vec<u8>, KeepError> {
    // Room for the tag first, so the plaintext is never left in a buffer
    // given back when the vector grows.
    let mut buf = Vec::with_capacity(plain.len() + TAG_LEN);
    buf.extend_from_slice(plain);
    let mut nonce = [0u8; NONCE_LEN];
    getrandom::fill(&mut nonce).map_err(|_| KeepError::Io("the random source failed".into()))?;
    if cipher(key)?
        .seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from(HEADER), &mut buf)
        .is_err()
    {
        buf.zeroize();
        return Err(KeepError::Io("sealing failed".into()));
    }
    let mut out = Vec::with_capacity(HEADER.len() + NONCE_LEN + buf.len());
    out.extend_from_slice(HEADER);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&buf);
    Ok(out)
}

/// What the sealed bytes hold.
///
/// # Errors
/// [`KeepError::Unreadable`]: another key, a damaged file, another format,
/// or values a pairing never gives.
pub fn open(sealed: &[u8], key: &SealingKey) -> Result<Kept, KeepError> {
    let rest = sealed.strip_prefix(HEADER).ok_or(KeepError::Unreadable)?;
    if rest.len() < NONCE_LEN + TAG_LEN {
        return Err(KeepError::Unreadable);
    }
    let (nonce, body) = rest.split_at(NONCE_LEN);
    let nonce: [u8; NONCE_LEN] = nonce.try_into().map_err(|_| KeepError::Unreadable)?;
    let mut buf = body.to_vec();
    let text: Option<Text> =
        match cipher(key)?.open_in_place(Nonce::assume_unique_for_key(nonce), Aad::from(HEADER), &mut buf) {
            Ok(plain) => serde_json::from_slice(plain).ok(),
            Err(_) => None,
        };
    buf.zeroize();
    let text = text.ok_or(KeepError::Unreadable)?;
    let secret = Secret::from_b64(&text.secret).ok_or(KeepError::Unreadable)?;
    let secret_of = |t: &Option<String>| match t {
        Some(n) => Secret::from_b64(n).map(Some).ok_or(KeepError::Unreadable),
        None => Ok(None),
    };
    let next = secret_of(&text.next)?;
    let next_alt = secret_of(&text.next_alt)?;
    let ok_address = |a: &String| homesm_link::code::split_address(a).is_some();
    if text.home.is_empty()
        || !text.home.iter().all(ok_address)
        || !text.outside.iter().all(ok_address)
        || !homesm_link::code::valid_id(&text.id)
        || text.generation == 0
    {
        return Err(KeepError::Unreadable);
    }
    let mut addresses = text.home.clone();
    addresses.extend(text.outside.iter().cloned());
    Ok(Kept {
        phone: Phone {
            fingerprint: text.fingerprint.clone(),
            id: text.id.clone(),
            generation: text.generation,
            secret,
            addresses,
            next,
        },
        home: text.home.clone(),
        outside: text.outside.clone(),
        since_ms: text.since_ms,
        next_alt,
        retry_ms: text.retry_ms,
        backoff_ms: text.backoff_ms,
    })
}

/// Reads and opens the file at `path`.
///
/// # Errors
/// [`KeepError::Missing`] when there is none; see [`open`].
pub fn read(path: &Path, key: &SealingKey) -> Result<Kept, KeepError> {
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(KeepError::Missing),
        Err(e) => return Err(KeepError::Io(e.to_string())),
    };
    let mut sealed = Vec::new();
    file.take(MAX_FILE + 1)
        .read_to_end(&mut sealed)
        .map_err(|e| KeepError::Io(e.to_string()))?;
    if sealed.len() as u64 > MAX_FILE {
        return Err(KeepError::Unreadable);
    }
    open(&sealed, key)
}

/// Seals `kept` and writes it to `path`: beside it first, then renamed over it.
///
/// # Errors
/// Sealing or writing failed; the old file is then as it was.
pub fn write(path: &Path, kept: &Kept, key: &SealingKey) -> Result<(), KeepError> {
    let sealed = seal(kept, key)?;
    let mut name = path.as_os_str().to_owned();
    name.push(".new");
    let beside = std::path::PathBuf::from(name);
    let io = |e: std::io::Error| KeepError::Io(e.to_string());
    {
        let mut f = std::fs::File::create(&beside).map_err(io)?;
        f.write_all(&sealed).map_err(io)?;
        f.sync_all().map_err(io)?;
    }
    std::fs::rename(&beside, path).map_err(io)
}

/// Removes the file, and one left beside it.
///
/// # Errors
/// Removing failed (a file that is not there is no failure).
pub fn remove(path: &Path) -> Result<(), KeepError> {
    let mut name = path.as_os_str().to_owned();
    name.push(".new");
    for p in [std::path::PathBuf::from(name), path.to_path_buf()] {
        match std::fs::remove_file(&p) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(KeepError::Io(e.to_string())),
        }
    }
    Ok(())
}
