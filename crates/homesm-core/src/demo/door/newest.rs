//! Whether a demo runs the newest HomeSM (`--demo-newest`), as its entry
//! page says it. The demo asks no service: whoever keeps the server up to
//! date looks, and writes what was found into a file, one line:
//! `<version> <commit> <made, in seconds since 1970>`. What cannot be read,
//! or was not looked up lately, says nothing.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use homesm_base::time::{HOUR, MINUTE};

use crate::core::lock;
use crate::this_build::Build;

/// The longest file.
const MAX_FILE: u64 = 256;
/// How often the file is read at most.
const READ_AGAIN: i64 = MINUTE;
/// After so long nobody has looked.
const OLD: i64 = 2 * HOUR;
/// Digits of a commit that tell it from another.
const COMMIT: std::ops::RangeInclusive<usize> = 7..=40;

/// The newest release, and when the file said so.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Newest {
    version: String,
    commit: String,
    made: u64,
    written: i64,
}

/// What a page says of its version.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Says {
    Latest,
    /// There is a newer one, of this version.
    Newer(String),
}

/// The file, and what it said when it was last read.
#[derive(Debug)]
pub(super) struct File {
    path: PathBuf,
    read: Mutex<Option<(i64, Option<Newest>)>>,
}

fn line(text: &str) -> Option<(&str, &str, u64)> {
    let line = text.strip_suffix('\n').unwrap_or(text);
    let mut parts = line.split(' ');
    let (version, commit, made) = (parts.next()?, parts.next()?, parts.next()?);
    let good = parts.next().is_none()
        && (1..=40).contains(&version.len())
        && version.starts_with(|c: char| c.is_ascii_digit())
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b))
        && COMMIT.contains(&commit.len())
        && commit
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        && (1..=12).contains(&made.len())
        && made.bytes().all(|b| b.is_ascii_digit());
    if !good {
        return None;
    }
    Some((version, commit, made.parse().ok()?))
}

fn read(path: &Path) -> Option<Newest> {
    // Only a file: nothing that would keep a page waiting.
    let written = std::fs::metadata(path)
        .ok()
        .filter(std::fs::Metadata::is_file)?
        .modified()
        .ok()?;
    let mut text = String::new();
    let file = std::fs::File::open(path).ok()?;
    file.take(MAX_FILE + 1).read_to_string(&mut text).ok()?;
    let (version, commit, made) = line(&text).filter(|_| text.len() as u64 <= MAX_FILE)?;
    Some(Newest {
        version: version.to_owned(),
        commit: commit.to_owned(),
        made,
        written: i64::try_from(written.duration_since(UNIX_EPOCH).ok()?.as_millis()).ok()?,
    })
}

impl Newest {
    fn says(&self, this: &Build, now: i64) -> Option<Says> {
        if this.modified || (now - self.written).abs() > OLD {
            return None;
        }
        let same = this.commit.len().min(self.commit.len());
        if same < *COMMIT.start() {
            return None;
        }
        if this.commit.get(..same) == self.commit.get(..same) {
            return Some(Says::Latest);
        }
        (self.made > this.built).then(|| Says::Newer(self.version.clone()))
    }
}

impl File {
    pub(super) fn at(path: PathBuf) -> File {
        File {
            path,
            read: Mutex::default(),
        }
    }

    /// What the page of `this` build says at `now`; none where nothing is known.
    pub(super) fn says(&self, this: &Build, now: i64) -> Option<Says> {
        let mut kept = lock(&self.read);
        let fresh = kept.as_ref().is_some_and(|(at, _)| (now - at).abs() < READ_AGAIN);
        if !fresh {
            *kept = Some((now, read(&self.path)));
        }
        kept.as_ref()?.1.as_ref()?.says(this, now)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const NOW: i64 = 1_798_632_000_000;

    fn this() -> Build {
        Build {
            version: "1.0.0".into(),
            commit: "9a8b7c6d5e4f".into(),
            modified: false,
            built: 1_798_000_000,
        }
    }

    /// What a page says with this text in the file, written `ago` before.
    fn says(text: &[u8], ago: i64, this: &Build) -> Option<Says> {
        let dir = std::env::temp_dir().join(format!("homesm-newest-{}", homesm_base::ids::random(8)));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("newest");
        std::fs::write(&path, text).unwrap();
        let written = UNIX_EPOCH + std::time::Duration::from_millis(u64::try_from(NOW - ago).unwrap());
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(written).unwrap();
        let said = File::at(path).says(this, NOW);
        std::fs::remove_dir_all(&dir).unwrap();
        said
    }

    #[test]
    fn the_latest_a_newer_and_an_older_one() {
        let newer = Some(Says::Newer("1.0.1".into()));
        for (text, want) in [
            // This build, by as many digits as both have.
            ("1.0.0 9a8b7c6 1797999000\n", Some(Says::Latest)),
            (
                "1.0.0 9a8b7c6d5e4f00112233445566778899aabbccdd 1797999000",
                Some(Says::Latest),
            ),
            // Another, made later.
            ("1.0.1 0a1b2c3 1798000001\n", newer),
            (
                "1.1.0-beta.2 0a1b2c3 1798000001",
                Some(Says::Newer("1.1.0-beta.2".into())),
            ),
            // Another, made before this one: this is not what the channel offers.
            ("0.9.0 0a1b2c3 1798000000\n", None),
        ] {
            assert_eq!(says(text.as_bytes(), MINUTE, &this()), want, "{text}");
        }
    }

    #[test]
    fn nothing_is_said_that_is_not_known() {
        let good: &[u8] = b"1.0.0 9a8b7c6 1797999000\n";
        assert_eq!(says(good, 2 * HOUR, &this()), Some(Says::Latest));
        assert_eq!(says(good, 2 * HOUR + 1, &this()), None);
        let modified = Build {
            modified: true,
            ..this()
        };
        let unknown = Build {
            commit: String::new(),
            ..this()
        };
        for b in [modified, unknown] {
            assert_eq!(says(good, 0, &b), None, "{b:?}");
        }
        for text in [
            "",
            "\n",
            "1.0.1",
            "1.0.1 0a1b2c3",
            "1.0.1 0a1b2c 1798000001",
            "1.0.1 0A1B2C3 1798000001",
            "1.0.1 0a1b2c3 soon",
            "1.0.1 0a1b2c3 1798000001 more",
            "1.0.1  0a1b2c3 1798000001",
            " 1.0.1 0a1b2c3 1798000001",
            "1.0.1 0a1b2c3 1798000001\r\n",
            "1.0.1 0a1b2c3 1798000001\n1.0.2 0a1b2c4 1798000002\n",
            "<b>1</b> 0a1b2c3 1798000001",
            "1<b> 0a1b2c3 1798000001",
            "stable: offers 0.1.0 build 9a8b7c6",
        ] {
            assert_eq!(says(text.as_bytes(), 0, &this()), None, "{text:?}");
        }
        assert_eq!(says(&[b'1'; 5000], 0, &this()), None);
        assert_eq!(says(&[0xff, 0xfe], 0, &this()), None);
        assert_eq!(File::at("/no/such/file".into()).says(&this(), NOW), None);
        assert_eq!(File::at(std::env::temp_dir()).says(&this(), NOW), None);
    }

    #[test]
    fn the_file_is_read_once_a_minute() {
        let path = std::env::temp_dir().join(format!("homesm-newest-{}", homesm_base::ids::random(8)));
        let file = File::at(path.clone());
        let now = homesm_base::time::machine_ms();
        assert_eq!(file.says(&this(), now), None);
        std::fs::write(&path, "1.0.0 9a8b7c6 1797999000\n").unwrap();
        assert_eq!(file.says(&this(), now + READ_AGAIN - 1), None);
        assert_eq!(file.says(&this(), now + READ_AGAIN), Some(Says::Latest));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(file.says(&this(), now + 2 * READ_AGAIN - 1), Some(Says::Latest));
        assert_eq!(file.says(&this(), now + 2 * READ_AGAIN), None);
    }
}
