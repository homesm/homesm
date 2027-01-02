//! A demo's password: another every week, worked out from the demo's key and
//! the number of the week. Nobody types it in or is told it: the demo's
//! website asks for it ([`super::PASSWORD_PATH`]), and `homesm demo-password`
//! prints it for whoever runs the server.

use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::{STANDARD_NO_PAD, URL_SAFE_NO_PAD};
use hmac::Mac;
use homesm_base::time::{DAY, HOUR};

use super::{Key, mac};

/// One word a line: `a` to `z`, 3 to 8 letters, none that begins another or
/// is one letter away from it, no brand, no person, nothing rude.
const WORDS: &str = include_str!("words.txt");
const WEEK: i64 = 7 * DAY;
/// Monday, 5 January 1970, 00:00 UTC: where the weeks are counted from.
const FIRST_MONDAY: i64 = 4 * DAY;
/// How long last week's password is taken after its week.
const LONGER_MS: i64 = 24 * HOUR;
/// The shortest key, in bytes, and the largest file one is read from.
const MIN_KEY: usize = 32;
const MAX_FILE: u64 = 1024;

/// The number of the week at a moment, and when the next one begins.
fn week(now: i64) -> (i64, i64) {
    let n = (now - FIRST_MONDAY).div_euclid(WEEK);
    (n, FIRST_MONDAY + (n + 1) * WEEK)
}

/// What counts of a password as it was typed: not its case, nor its spaces
/// and dashes, of which a phone's keyboard knows several.
fn plain(typed: &str) -> String {
    let left_out = |c: char| c.is_whitespace() || matches!(c, '-' | '\u{2010}'..='\u{2015}' | '\u{2212}');
    typed.to_lowercase().replace(left_out, "")
}

/// The random key of a demo, which nobody typed and nobody knows.
pub(super) struct Secret(Vec<u8>);

impl Secret {
    /// The key in the file of `--demo-password`: one line, hexadecimal or
    /// base64. What is said of a file that has none never repeats what it
    /// holds.
    pub(super) fn read(file: &Path) -> Result<Secret, String> {
        let of = |what: &str| format!("--demo-password: {} {what}", file.display());
        let meta = std::fs::metadata(file).map_err(|e| of(&format!("cannot be read: {e}")))?;
        if !meta.is_file() || meta.len() > MAX_FILE {
            return Err(of("is not a key's file"));
        }
        let text = std::fs::read_to_string(file).map_err(|e| of(&format!("cannot be read: {e}")))?;
        let text = text.trim();
        // Only hexadecimal digits are that, never a longer key in base64.
        let key = if text.bytes().all(|b| b.is_ascii_hexdigit()) {
            crate::access::unhex(text)
        } else {
            let text = text.trim_end_matches('=');
            STANDARD_NO_PAD
                .decode(text)
                .or_else(|_| URL_SAFE_NO_PAD.decode(text))
                .ok()
        };
        match key {
            Some(k) if k.len() >= MIN_KEY => Ok(Secret(k)),
            _ => Err(of(
                "holds no key: one line, at least 32 random bytes in hexadecimal or base64",
            )),
        }
    }

    /// A key for something of its own, worked out from this one.
    pub(super) fn key_for(&self, what: &str) -> Result<Key, String> {
        Ok(mac(&self.0)?
            .chain_update(what.as_bytes())
            .finalize()
            .into_bytes()
            .into())
    }

    /// The password of a week: two different words and a number of two digits.
    fn of_week(&self, week: i64) -> Result<String, String> {
        let bytes = self.key_for(&format!("homesm demo door, password of week {week}"))?;
        let mut parts = bytes.as_chunks::<8>().0.iter().map(|b| u64::from_be_bytes(*b));
        // Below `n`, near enough to evenly: 64 bits for a few hundred.
        let mut below = |n: usize| parts.next().map_or(0, |p| p % n.max(1) as u64) as usize;
        let count = WORDS.lines().count();
        let first = below(count);
        let second = (first + 1 + below(count - 1)) % count;
        let word = |i: usize| WORDS.lines().nth(i).unwrap_or_default();
        Ok(format!("{}-{}-{}", word(first), word(second), 10 + below(90)))
    }

    /// This week's password, and when the next one follows.
    pub(super) fn password(&self, now: i64) -> Result<(String, i64), String> {
        let (n, until) = week(now);
        Ok((self.of_week(n)?, until))
    }

    /// Whether what was typed is this week's password, or last week's for a
    /// day longer. Compared by a hash of each, in the same time whatever it is.
    pub(super) fn takes(&self, typed: &str, now: i64) -> Result<bool, String> {
        let key = self.key_for("homesm demo door, comparing")?;
        let hash = |text: &str| Ok::<_, String>(mac(&key)?.chain_update(plain(text)));
        let typed = hash(typed)?.finalize().into_bytes();
        let is = |week: i64| Ok::<_, String>(hash(&self.of_week(week)?)?.verify(&typed).is_ok());
        let (this, last) = (is(week(now).0)?, is(week(now - LONGER_MS).0)?);
        Ok(this | last)
    }
}

/// This week's password of the demo whose key is in `file`
/// (`homesm demo-password`).
pub fn password_of(file: &Path) -> Result<String, String> {
    Ok(Secret::read(file)?.password(homesm_base::time::machine_ms())?.0)
}
