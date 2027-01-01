//! What the module keeps, in three files of its data folder:
//!
//! - `settings.json`: the provider, the name, the user and server where a
//!   provider has them, the check interval, IPv6, the echo address. In the
//!   backup. No form of an address template is in it.
//! - `state.json`: what the provider last accepted and when, and a refusal
//!   or a pause the provider asked for, so that a restart sends nothing that
//!   was sent already. In the backup.
//! - `private/secret.json` (`homesm_protocol::PRIVATE_DIR`): the token or
//!   password, or an address template whole, with the settings it was
//!   given with: the provider, the host it is sent to, the user name and
//!   the name it updates ([`Secret`]). In no backup; created with mode 0600
//!   from its first byte, in a folder of mode 0700.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

pub const SETTINGS: &str = "settings.json";
pub const STATE: &str = "state.json";
pub const SECRET: &str = "secret.json";
/// The format of the files written here.
pub const FORMAT: u32 = 1;
/// The format of the secret's record ([`Secret`]): 1 keeps the provider,
/// the host, the user name and the name. A record without format 1 (made
/// by hand, for example, or incomplete) counts as missing.
pub const SECRET_FORMAT: u32 = 1;
/// Minutes between address checks: the default, the least, the most.
pub const CHECK_DEFAULT: u32 = 5;
pub const CHECK_MIN: u32 = 1;
pub const CHECK_MAX: u32 = 24 * 60;
/// The echo service asked by default.
pub const ECHO_DEFAULT: &str = "https://api.ipify.org/";
/// The largest file read.
const MAX_FILE: u64 = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Duckdns,
    Cloudflare,
    Desec,
    Noip,
    Dynu,
    Dyndns2,
    Template,
}

impl Provider {
    pub const ALL: [Provider; 7] = [
        Provider::Duckdns,
        Provider::Cloudflare,
        Provider::Desec,
        Provider::Noip,
        Provider::Dynu,
        Provider::Dyndns2,
        Provider::Template,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Provider::Duckdns => "duckdns",
            Provider::Cloudflare => "cloudflare",
            Provider::Desec => "desec",
            Provider::Noip => "noip",
            Provider::Dynu => "dynu",
            Provider::Dyndns2 => "dyndns2",
            Provider::Template => "template",
        }
    }

    pub fn from_id(id: &str) -> Option<Provider> {
        Provider::ALL.into_iter().find(|p| p.id() == id)
    }

    pub fn title(self) -> &'static str {
        match self {
            Provider::Duckdns => "DuckDNS",
            Provider::Cloudflare => "Cloudflare",
            Provider::Desec => "deSEC",
            Provider::Noip => "No-IP",
            Provider::Dynu => "Dynu",
            Provider::Dyndns2 => "Another service (dyndns2)",
            Provider::Template => "Another service (an address template)",
        }
    }

    /// What its secret is called in a sentence.
    pub fn secret_word(self) -> &'static str {
        match self {
            Provider::Duckdns | Provider::Cloudflare | Provider::Desec => "token",
            Provider::Noip | Provider::Dynu | Provider::Dyndns2 => "password",
            Provider::Template => "address with its secrets",
        }
    }

    /// Whether it signs in with a user name besides the secret.
    pub fn has_user(self) -> bool {
        matches!(self, Provider::Noip | Provider::Dynu | Provider::Dyndns2)
    }
}

/// What is not secret.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    pub format: u32,
    pub provider: Provider,
    /// The name kept up to date, a full host name.
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub user: String,
    /// A dyndns2 service's host.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub server: String,
    #[serde(default = "check_default")]
    pub check_minutes: u32,
    #[serde(default)]
    pub ipv6: bool,
    #[serde(default = "echo_default")]
    pub echo: String,
}

fn check_default() -> u32 {
    CHECK_DEFAULT
}
fn echo_default() -> String {
    ECHO_DEFAULT.to_owned()
}

/// The secret: the provider's token or password, or the whole template,
/// with the record of the settings it was given with. It is used only with
/// settings of the same provider whose requests go to the same host, with
/// the same user name and for the same name: a restore keeps this
/// machine's own `private/` whichever machine the settings came from, so
/// the two can disagree (two homes on one DuckDNS account, two Cloudflare
/// zones, No-IP under another user), and then the secret counts as missing
/// (`lib.rs`, `Lack`). A file without the record, or with a record
/// without format [`SECRET_FORMAT`] (made by hand, for example, or
/// incomplete), counts as missing too.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Secret {
    /// The record's format: [`SECRET_FORMAT`]; 0 when the file has none.
    #[serde(default)]
    pub format: u32,
    /// The provider it was given for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<Provider>,
    /// The host it is sent to, with the port when it is not the scheme's
    /// own: a dyndns2 service's server, the provider's fixed host, an
    /// address template's own ([`crate::provider::destination`]).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub host: String,
    /// The user name it was given with, where the provider has one (No-IP,
    /// Dynu, a dyndns2 service).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub user: String,
    /// The name it updates: DuckDNS's name, Cloudflare's record (whose name
    /// also names its zone: the one of the token's account that holds it),
    /// the host name of deSEC, No-IP, Dynu and a dyndns2 service, and the
    /// name an address template was given with (the settings hold no form
    /// of the template, whose address names what it updates).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub secret: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub template: String,
}

/// Shown without its value.
impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(…)")
    }
}

/// What the provider last said, kept across restarts.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    #[serde(default)]
    pub format: u32,
    /// The addresses it last accepted, and when (ms since 1970).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v4: Option<std::net::Ipv4Addr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v6: Option<std::net::Ipv6Addr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<i64>,
    /// A refusal only the person can mend: no call until the settings
    /// change or "Update now".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
    /// A pause the provider asked for, until then (ms), and why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_until: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause_why: Option<String>,
    /// How long the pause was when it was asked for (ms): a pause read back
    /// is never longer than this from then on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause_ms: Option<i64>,
    /// An address template's refusals in a row.
    #[serde(default)]
    pub template_refusals: u32,
}

fn read(path: &Path) -> io::Result<Option<String>> {
    match std::fs::metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
        Ok(m) if m.len() > MAX_FILE => {
            return Err(io::Error::other(format!(
                "{} is larger than 64 KiB",
                path.display()
            )));
        }
        Ok(_) => {}
    }
    std::fs::read_to_string(path).map(Some)
}

/// Reads a file of the data folder; none when it is not there. Why one
/// cannot be read names the file and why (for a JSON error, the line and
/// column), never a part of what it holds: serde's own words quote a value
/// of the wrong kind, the secret's values are secret, and a file of the
/// settings may hold anything.
fn load<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<Option<T>, String> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    match read(path) {
        Ok(None) => Ok(None),
        Ok(Some(text)) => serde_json::from_str(&text).map(Some).map_err(|e| {
            let what = match e.classify() {
                serde_json::error::Category::Eof => "it ends too soon",
                serde_json::error::Category::Syntax => "it is not JSON",
                _ => "it is not what this module writes",
            };
            format!(
                "{name} cannot be read ({what}: line {}, column {})",
                e.line(),
                e.column()
            )
        }),
        Err(e) => Err(format!("{name} cannot be read ({e})")),
    }
}

pub fn load_settings(dir: &Path) -> Result<Option<Settings>, String> {
    load(&dir.join(SETTINGS))
}

/// The secret, when its file can be read; none when it is not there.
pub fn load_secret(dir: &Path) -> Result<Option<Secret>, String> {
    load(&dir.join(homesm_protocol::PRIVATE_DIR).join(SECRET))
}

/// What was kept; nothing when the file cannot be read.
pub fn load_kept(dir: &Path) -> Kept {
    load(&dir.join(STATE)).ok().flatten().unwrap_or_default()
}

/// Removes whatever stands at `path` without following a link: a file, a
/// link, or a folder with all it holds (made by hand, or brought by a
/// crafted backup, where the module keeps a file). Nothing there is no
/// error.
fn clear(path: &Path) -> io::Result<()> {
    let gone = match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
    };
    match gone {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

/// Writes `name` in `dir` whole: a new file beside it, with mode 0600 from
/// its first byte (on Unix), then renamed over the old one. A folder where
/// the file or the new one goes is taken away first: a file cannot be
/// renamed over a folder.
pub fn write(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    clear(&dir.join(format!("{name}.tmp")))?;
    let to = dir.join(name);
    if std::fs::symlink_metadata(&to).is_ok_and(|m| m.is_dir()) {
        clear(&to)?;
    }
    homesm_modkit::files::write_private(dir, name, bytes)
}

fn json<T: Serialize>(v: &T) -> io::Result<Vec<u8>> {
    serde_json::to_vec_pretty(v).map_err(io::Error::other)
}

pub fn save_settings(dir: &Path, s: &Settings) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    write(dir, SETTINGS, &json(s)?)
}

pub fn save_kept(dir: &Path, k: &Kept) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let mut k = k.clone();
    k.format = FORMAT;
    write(dir, STATE, &json(&k)?)
}

/// The private folder, made with mode 0700, and set to it when it was
/// there with another (made by hand or by another tool). Something else
/// where it goes (a file, a link to no folder) is taken away first.
fn private_dir(dir: &Path) -> io::Result<std::path::PathBuf> {
    let p = dir.join(homesm_protocol::PRIVATE_DIR);
    if !std::fs::metadata(&p).is_ok_and(|m| m.is_dir()) {
        clear(&p)?;
    }
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(&p)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if std::fs::metadata(&p)?.permissions().mode() & 0o777 != 0o700 {
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(p)
}

pub fn save_secret(dir: &Path, s: &Secret) -> io::Result<()> {
    let p = private_dir(dir)?;
    write(&p, SECRET, &json(s)?)
}

/// Removes every file the module keeps, and whatever stands in a file's
/// place (a folder included): nothing of it stays.
pub fn forget(dir: &Path) -> io::Result<()> {
    for name in [SETTINGS, STATE] {
        clear(&dir.join(name))?;
        clear(&dir.join(format!("{name}.tmp")))?;
    }
    clear(&dir.join(homesm_protocol::PRIVATE_DIR))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn temp() -> std::path::PathBuf {
        std::env::temp_dir().join(format!("homesm-ddns-store-{}", homesm_base::ids::random(8)))
    }

    #[test]
    fn files_are_written_kept_and_forgotten() {
        let dir = temp();
        let s = Settings {
            format: FORMAT,
            provider: Provider::Duckdns,
            name: "home.duckdns.org".into(),
            user: String::new(),
            server: String::new(),
            check_minutes: 5,
            ipv6: false,
            echo: ECHO_DEFAULT.into(),
        };
        save_settings(&dir, &s).unwrap();
        save_secret(
            &dir,
            &Secret {
                provider: Some(Provider::Duckdns),
                host: "www.duckdns.org".into(),
                secret: "made-up-token".into(),
                ..Secret::default()
            },
        )
        .unwrap();
        assert_eq!(load_settings(&dir).unwrap(), Some(s));
        let kept = load_secret(&dir).unwrap().unwrap();
        assert_eq!(kept.secret, "made-up-token");
        // The record of what it was given for is kept with it.
        assert_eq!(
            (kept.provider, kept.host.as_str()),
            (Some(Provider::Duckdns), "www.duckdns.org")
        );
        assert_eq!(format!("{:?}", load_secret(&dir).unwrap().unwrap()), "Secret(…)");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&dir.join("private")), 0o700);
            assert_eq!(mode(&dir.join("private/secret.json")), 0o600);
            assert_eq!(mode(&dir.join(SETTINGS)), 0o600);
        }
        let k = Kept {
            v4: Some("203.0.113.7".parse().unwrap()),
            at: Some(5),
            ..Kept::default()
        };
        save_kept(&dir, &k).unwrap();
        assert_eq!(load_kept(&dir).v4, k.v4);
        forget(&dir).unwrap();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_private_folder_there_before_is_closed() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp();
        let p = dir.join("private");
        std::fs::create_dir_all(&p).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        save_secret(&dir, &Secret::default()).unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o700);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A folder where the module keeps a file, or a file where it keeps its
    /// private folder (made by hand, or brought by a crafted backup): each
    /// is written in its place, and forgetting leaves nothing.
    #[test]
    fn a_folder_in_a_files_place_is_replaced_and_forgotten() {
        let dir = temp();
        let wrong = |dir: &Path| {
            for f in [SETTINGS, STATE, "settings.json.tmp", "state.json.tmp"] {
                let _ = std::fs::remove_file(dir.join(f));
                std::fs::create_dir_all(dir.join(f).join("inner")).unwrap();
                std::fs::write(dir.join(f).join("inner/made-up"), "x").unwrap();
            }
            let _ = std::fs::remove_dir_all(dir.join("private"));
            std::fs::write(dir.join("private"), "made-up").unwrap();
        };
        std::fs::create_dir_all(&dir).unwrap();
        wrong(&dir);
        let s = Settings {
            format: FORMAT,
            provider: Provider::Duckdns,
            name: "home.duckdns.org".into(),
            user: String::new(),
            server: String::new(),
            check_minutes: 5,
            ipv6: false,
            echo: ECHO_DEFAULT.into(),
        };
        let x = Secret {
            provider: Some(Provider::Duckdns),
            host: "www.duckdns.org".into(),
            secret: "made-up-token".into(),
            ..Secret::default()
        };
        save_secret(&dir, &x).unwrap();
        save_settings(&dir, &s).unwrap();
        save_kept(
            &dir,
            &Kept {
                at: Some(5),
                ..Kept::default()
            },
        )
        .unwrap();
        assert_eq!(load_settings(&dir).unwrap(), Some(s));
        assert!(load_secret(&dir).unwrap() == Some(x));
        assert_eq!(load_kept(&dir).at, Some(5));
        let mut names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, ["private", SETTINGS, STATE]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&dir.join("private")), 0o700);
            assert_eq!(mode(&dir.join("private/secret.json")), 0o600);
            assert_eq!(mode(&dir.join(SETTINGS)), 0o600);
        }
        // A folder where the secret goes, too.
        std::fs::remove_file(dir.join("private/secret.json")).unwrap();
        std::fs::create_dir_all(dir.join("private/secret.json/inner")).unwrap();
        save_secret(&dir, &Secret::default()).unwrap();
        assert!(load_secret(&dir).unwrap() == Some(Secret::default()));
        wrong(&dir);
        forget(&dir).unwrap();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Why the settings' file cannot be read says where, never what it
    /// holds, as for the secret's: the JSON reader would quote a value of
    /// the wrong kind or a provider it does not know.
    #[test]
    fn settings_that_cannot_be_read_are_not_quoted() {
        let dir = temp();
        std::fs::create_dir_all(&dir).unwrap();
        let cases = [
            (
                "{\"format\": 1, \"provider\": \"made-up-garbage-7\", \"name\": \"x.example.org\"}",
                "settings.json cannot be read (it is not what this module writes: line 1, column 45)",
            ),
            (
                "{\"format\": \"made-up-garbage-7\"}",
                "settings.json cannot be read (it is not what this module writes: line 1, column 30)",
            ),
            (
                "{nope made-up-garbage-7",
                "settings.json cannot be read (it is not JSON: line 1, column 2)",
            ),
            (
                "{\"name\": \"made-up-garbage-7",
                "settings.json cannot be read (it ends too soon: line 1, column 27)",
            ),
        ];
        for (text, said) in cases {
            std::fs::write(dir.join(SETTINGS), text).unwrap();
            let e = load_settings(&dir).unwrap_err();
            assert_eq!(e, said, "{text}");
            assert!(!e.contains("made-up"), "{e}");
        }
        assert_eq!(load_settings(&temp()).unwrap(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Why the secret's file cannot be read says where, never what it
    /// holds: the JSON reader's own words quote a value of the wrong kind.
    #[test]
    fn a_secret_that_cannot_be_read_is_not_quoted() {
        let dir = temp();
        std::fs::create_dir_all(dir.join("private")).unwrap();
        let cases = [
            (
                "\"made-up-token-7\"",
                "secret.json cannot be read (it is not what this module writes: line 1, column 17)",
            ),
            (
                "{\"secret\": [\"made-up-token-7\"]}",
                "secret.json cannot be read (it is not what this module writes: line 1, column 11)",
            ),
            (
                "{not json",
                "secret.json cannot be read (it is not JSON: line 1, column 2)",
            ),
            (
                "{\"secret\": \"made-up-token-7",
                "secret.json cannot be read (it ends too soon: line 1, column 27)",
            ),
        ];
        for (text, said) in cases {
            std::fs::write(dir.join("private/secret.json"), text).unwrap();
            let e = load_secret(&dir).unwrap_err();
            assert_eq!(e, said, "{text}");
            assert!(!e.contains("made-up"));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
