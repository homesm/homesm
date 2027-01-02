//! Developer modules: module programs of the administrator's own, which the
//! core connects to and never starts (architecture.md, A8; module-protocol.md,
//! "A developer module"; running.md, "A program of your own as a module").
//!
//! They are named when HomeSM starts, on the machine: with
//! `--developer-module`, in `HOMESM_DEVELOPER_MODULES`, or a line each in the
//! file `developer-modules` in the data folder, which no update of HomeSM
//! replaces. Nothing else names one: no request of the API, no page and no
//! marketplace entry. What is named is settled once, here: which ids are
//! taken, which are refused and why, and the folder their sockets live in.
//! A name the core cannot take never stops HomeSM from starting; it is
//! refused, written to the log and shown to administrators.

use std::path::Path;

/// Developer modules attached to one HomeSM.
pub const MAX: usize = 4;
/// The longest id of a developer module.
pub const MAX_ID: usize = 32;
/// A developer module's name, as the core keeps and shows it.
pub const MAX_NAME: usize = 60;
/// Its version, as the core keeps and shows it.
pub const MAX_VERSION: usize = 32;
/// The file in the data folder that names developer modules, one id a line.
pub const FILE: &str = "developer-modules";
/// How much of that file is read.
pub const MAX_FILE: usize = 4096;
/// Refusals kept for administrators.
pub const MAX_REFUSED: usize = 8;
/// What a developer module says it offers (`hello`'s `offers`): how many
/// words, and the characters of one.
pub const MAX_OFFERS: usize = 16;
pub const MAX_OFFER: usize = 32;
/// Its set-up conversations (`hello`'s `setup`): how many, the characters
/// of an id and of a title, and the networks one names.
pub const MAX_FLOWS: usize = 16;
pub const MAX_FLOW_ID: usize = 64;
pub const MAX_FLOW_TITLE: usize = 80;
pub const MAX_FLOW_NETWORKS: usize = 32;
/// What it says of its state, and why a connection to it failed, as the
/// core keeps and shows it.
pub const MAX_DETAIL: usize = 300;

/// What the start options say (`--developer-module`, `--developer-user`
/// and their environment variables), before anything is checked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Options {
    /// The ids named on the command line and in the environment.
    pub modules: Vec<String>,
    /// The user the programs run as, by name or number; none for the user
    /// HomeSM itself runs as.
    pub user: Option<String>,
}

/// Why a developer module that was named is not taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// The id is one of HomeSM's own modules'.
    OwnId,
    /// The id is not a lower-case letter and up to 31 letters, digits and
    /// underscores.
    BadId,
    /// More than [`MAX`] were named.
    TooMany,
    /// The user named for developer modules is not known on this machine.
    User,
    /// The folder for their sockets could not be made as it must be.
    Folder,
}

impl Reason {
    /// As the API names it (`System.developer_refused`).
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::OwnId => "own_id",
            Reason::BadId => "bad_id",
            Reason::TooMany => "too_many",
            Reason::User => "user",
            Reason::Folder => "folder",
        }
    }

    fn why(self) -> &'static str {
        match self {
            Reason::OwnId => "that id is one of HomeSM's own modules'",
            Reason::BadId => {
                "an id is a lower-case letter and up to 31 lower-case letters, digits and underscores"
            }
            Reason::TooMany => "four developer modules are attached at most",
            Reason::User => "the user named for developer modules is not known on this machine",
            Reason::Folder => "the folder for the developer modules' sockets could not be made",
        }
    }
}

/// A developer module that was named and is not taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    /// The id as it was named, made safe to show ([`shown`]).
    pub id: String,
    pub reason: Reason,
}

/// The developer modules a core runs with.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Developer {
    /// The ids taken, in the order they were named.
    pub modules: Vec<String>,
    /// What was named and not taken, at most [`MAX_REFUSED`].
    pub refused: Vec<Refused>,
    /// On Unix: the one user whose program may listen at a developer
    /// socket. The core goes on with no other.
    pub uid: Option<u32>,
}

/// Whether `id` has the form of a developer module's id.
pub fn valid_id(id: &str) -> bool {
    let mut chars = id.chars();
    id.len() <= MAX_ID
        && chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// An id as it was named, safe to log and to show: its first [`MAX_ID`]
/// characters, with every character an id cannot hold as `?`.
pub fn shown(id: &str) -> String {
    id.chars()
        .take(MAX_ID)
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' {
                c
            } else {
                '?'
            }
        })
        .collect()
}

/// A character nobody sees that changes how a text reads: a control
/// character, a mark that turns the direction of writing, one of no width,
/// the byte-order mark.
pub(crate) fn unseen(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{ad}'
                | '\u{61c}'
                | '\u{180e}'
                | '\u{200b}'..='\u{200f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{2069}'
                | '\u{feff}'
        )
}

/// A text a developer module said of itself (its name, its version, the
/// title of a set-up conversation), as the core keeps it: without control
/// characters and without the characters nobody sees that change how a text
/// reads, cut to `max` characters.
pub fn said(text: &str, max: usize) -> String {
    // What is looked at is bounded too: a megabyte of marks is not read
    // through for the sixty characters that are kept.
    let clean: String = text
        .chars()
        .take(max.saturating_mul(16))
        .filter(|c| !unseen(*c))
        .collect();
    clean
        .trim()
        .chars()
        .take(max)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

/// A name as it is compared: its letters and digits, in lower case.
fn folded(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// The name a developer module is kept and shown under: what it said
/// ([`said`]), unless that is empty, names HomeSM, or is the name
/// of one of HomeSM's own modules (`own` holds those); then its id. A
/// program of someone's own is never shown under a name of HomeSM's.
pub fn name_of(id: &str, says: &str, own: &[&str]) -> String {
    let name = said(says, MAX_NAME);
    let plain = folded(&name);
    let taken = plain.is_empty() || plain.contains("homesm") || own.iter().any(|o| folded(o) == plain);
    if taken { id.to_owned() } else { name }
}

/// The ids the file `developer-modules` in the data folder names: one a
/// line; blank lines and lines that start with `#` are skipped. Only the
/// first [`MAX_FILE`] bytes are read. A byte-order mark at its start is
/// skipped, and a file in UTF-16, as Windows PowerShell's `>>` writes one,
/// is read as that.
pub fn file_names(data_dir: &Path) -> Vec<String> {
    use std::io::Read;
    let path = data_dir.join(FILE);
    let Ok(file) = std::fs::File::open(&path) else {
        return Vec::new();
    };
    let mut bytes = Vec::new();
    if let Err(e) = file.take(MAX_FILE as u64 + 1).read_to_end(&mut bytes) {
        tracing::warn!("{} cannot be read: {e}", path.display());
        return Vec::new();
    }
    if bytes.len() > MAX_FILE {
        tracing::warn!(
            "{} is longer than {MAX_FILE} bytes: only its first {MAX_FILE} are read",
            path.display()
        );
        bytes.truncate(MAX_FILE);
    }
    file_text(&bytes)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

/// The text of the names file: UTF-8, with or without a byte-order mark, or
/// UTF-16 when it starts with that encoding's mark.
fn file_text(bytes: &[u8]) -> String {
    let utf16 = |rest: &[u8], unit: fn([u8; 2]) -> u16| {
        // An odd last byte is no character: it is left out.
        let units: Vec<u16> = rest.as_chunks::<2>().0.iter().map(|pair| unit(*pair)).collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// Settles what was named: the ids taken and the ids refused, and, when
/// one is taken, the folder for their sockets. `own` says whether an id is
/// one of HomeSM's own. Every refusal is logged.
pub fn settle(opts: &Options, data_dir: &Path, runtime_dir: &Path, own: &dyn Fn(&str) -> bool) -> Developer {
    let mut named: Vec<String> = Vec::new();
    for id in opts.modules.iter().cloned().chain(file_names(data_dir)) {
        if !named.contains(&id) {
            named.push(id);
        }
    }
    let mut d = Developer::default();
    for id in named {
        let reason = if !valid_id(&id) {
            Some(Reason::BadId)
        } else if own(&id) {
            Some(Reason::OwnId)
        } else if d.modules.len() >= MAX {
            Some(Reason::TooMany)
        } else {
            None
        };
        match reason {
            Some(reason) => refuse(&mut d, &id, reason, None),
            None => d.modules.push(id),
        }
    }
    if d.modules.is_empty() {
        return d;
    }
    match prepare(data_dir, runtime_dir, opts.user.as_deref()) {
        Ok(uid) => d.uid = uid,
        Err((reason, detail)) => {
            for id in std::mem::take(&mut d.modules) {
                refuse(&mut d, &id, reason, Some(&detail));
            }
        }
    }
    d
}

fn refuse(d: &mut Developer, id: &str, reason: Reason, detail: Option<&str>) {
    let id = shown(id);
    match detail {
        Some(detail) => tracing::warn!(
            "the developer module '{id}' is not attached: {} ({detail})",
            reason.why()
        ),
        None => tracing::warn!("the developer module '{id}' is not attached: {}", reason.why()),
    }
    if d.refused.len() < MAX_REFUSED {
        d.refused.push(Refused { id, reason });
    }
}

/// Whether a group is its user's own: it has the user's name, as the group
/// that is made with a user has, and lists no member but that user and the
/// user HomeSM runs as (`core`, when the machine knows its name). The folder
/// of the developer modules' sockets is opened to the named user through
/// this group, so everyone in it could make and remove sockets there.
#[cfg(any(unix, test))]
fn own_group(user: &str, group: &str, members: &[String], core: Option<&str>) -> bool {
    group == user && members.iter().all(|m| m == user || Some(m.as_str()) == core)
}

/// Lets every user pass through the runtime folder, which HomeSM made
/// itself, on the way to the developer modules' folder: the right to pass
/// (others' `x`), not to list or read. A program under a user of its own
/// reaches its socket through it. A folder of another user is left as it
/// is.
#[cfg(unix)]
fn let_through(dir: &Path, own: nix::unistd::Uid) {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let Ok(meta) = std::fs::metadata(dir) else { return };
    let mode = meta.permissions().mode() & 0o7777;
    if !meta.is_dir() || meta.uid() != own.as_raw() || mode & 0o001 != 0 {
        return;
    }
    if let Err(e) = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode | 0o001)) {
        tracing::warn!("{} cannot be opened to pass through: {e}", dir.display());
    }
}

/// Whether a user passes through a folder by its mode: as its owner, as its
/// group's member by the user's own group, or as anyone.
#[cfg(unix)]
fn passes(dir: &Path, uid: nix::unistd::Uid, gid: nix::unistd::Gid) -> bool {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    std::fs::metadata(dir).is_ok_and(|meta| {
        let mode = meta.permissions().mode();
        mode & 0o001 != 0
            || (meta.uid() == uid.as_raw() && mode & 0o100 != 0)
            || (meta.gid() == gid.as_raw() && mode & 0o010 != 0)
    })
}

/// Makes the folder of the developer modules' sockets for the one user
/// their programs run as, and answers that user's number. The folder is the
/// core's own, with mode 0700; where another user is named it gets that
/// user's group and mode 0770, which the core's user can do only as a
/// member of that group, and only a group that is that user's own is taken
/// ([`own_group`]). A folder that is a link, or another user's, is not
/// taken.
#[cfg(unix)]
fn prepare(data_dir: &Path, runtime_dir: &Path, user: Option<&str>) -> Result<Option<u32>, (Reason, String)> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    let own = nix::unistd::getuid();
    let folder = |what: String| (Reason::Folder, what);
    let (uid, group) = match user.map(str::trim).filter(|u| !u.is_empty()) {
        None => (own, None),
        Some(name) => {
            let found = match name.parse::<u32>() {
                Ok(n) => nix::unistd::User::from_uid(nix::unistd::Uid::from_raw(n)),
                Err(_) => nix::unistd::User::from_name(name),
            };
            match found {
                Ok(Some(u)) if u.uid == own => (own, None),
                Ok(Some(u)) => {
                    let core = nix::unistd::User::from_uid(own).ok().flatten().map(|c| c.name);
                    match nix::unistd::Group::from_gid(u.gid) {
                        Ok(Some(g)) if own_group(&u.name, &g.name, &g.mem, core.as_deref()) => {}
                        Ok(Some(g)) => {
                            return Err(folder(format!(
                                "the group '{}' of the user '{}' is not that user's own: the folder would be \
                                 open to everyone in it. Make the user with a group of its own (useradd \
                                 --system --user-group), with HomeSM's user as its only other member",
                                shown_user(&g.name),
                                shown_user(&u.name)
                            )));
                        }
                        _ => {
                            return Err(folder(format!(
                                "the group of the user '{}' cannot be looked up",
                                shown_user(&u.name)
                            )));
                        }
                    }
                    (u.uid, Some(u.gid))
                }
                Ok(None) => return Err((Reason::User, format!("no user '{}'", shown_user(name)))),
                Err(e) => {
                    return Err((
                        Reason::User,
                        format!("the user '{}' cannot be looked up: {e}", shown_user(name)),
                    ));
                }
            }
        }
    };
    let dir = homesm_protocol::transport::developer_dir(runtime_dir);
    std::fs::create_dir_all(runtime_dir)
        .map_err(|e| folder(format!("cannot make {}: {e}", runtime_dir.display())))?;
    if let Some(gid) = group {
        // The named user reaches its socket through the runtime folder, and
        // through the data folder when the runtime folder is in it. The
        // runtime folder is HomeSM's to open; the data folder's rights are
        // the machine's administrator's, and HomeSM says when they stand in
        // the way.
        let_through(runtime_dir, own);
        let above = Some(data_dir).filter(|d| runtime_dir.parent() == Some(*d));
        for dir in above.into_iter().chain([runtime_dir]) {
            if !passes(dir, uid, gid) {
                return Err(folder(format!(
                    "the user named for developer modules cannot pass through {}: let other users pass \
                     through it (chmod o+x), or run your program as the user HomeSM runs as",
                    dir.display()
                )));
            }
        }
    }
    match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(folder(format!("cannot make {}: {e}", dir.display()))),
    }
    let meta = std::fs::symlink_metadata(&dir).map_err(|e| folder(format!("{}: {e}", dir.display())))?;
    if !meta.file_type().is_dir() || meta.uid() != own.as_raw() {
        return Err(folder(format!(
            "{} is not a folder of the user HomeSM runs as",
            dir.display()
        )));
    }
    if let Some(gid) = group {
        nix::unistd::chown(&dir, None, Some(gid)).map_err(|e| {
            folder(format!(
                "cannot give {} to the group of that user: {e}; the user HomeSM runs as must be a member of it",
                dir.display()
            ))
        })?;
    }
    let mode = if group.is_some() { 0o770 } else { 0o700 };
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode))
        .map_err(|e| folder(format!("cannot set the rights of {}: {e}", dir.display())))?;
    Ok(Some(uid.as_raw()))
}

/// On Windows, where HomeSM runs only as a test build on a developer's PC,
/// the endpoints are pipes: there is no folder and no user to check.
#[cfg(not(unix))]
fn prepare(
    _data_dir: &Path,
    _runtime_dir: &Path,
    _user: Option<&str>,
) -> Result<Option<u32>, (Reason, String)> {
    Ok(None)
}

/// A user's name as it was given, safe to log.
#[cfg(unix)]
fn shown_user(name: &str) -> String {
    name.chars()
        .take(32)
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') {
                c
            } else {
                '?'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirs(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("homesm-developer-{name}-{}", homesm_base::ids::random(8)));
        let run = dir.join("run");
        std::fs::create_dir_all(&run).unwrap();
        (dir, run)
    }

    fn own(id: &str) -> bool {
        matches!(id, "zigbee" | "sim" | "helpers")
    }

    #[test]
    fn an_id_is_a_letter_then_letters_digits_and_underscores() {
        for ok in ["a", "nimbus", "my_module_2", &"a".repeat(32)] {
            assert!(valid_id(ok), "{ok}");
        }
        for bad in [
            "",
            "2fast",
            "_x",
            "Nimbus",
            "my-module",
            "a.b",
            "../x",
            "a/b",
            "a b",
            "ž",
            &"a".repeat(33),
        ] {
            assert!(!valid_id(bad), "{bad}");
        }
        assert_eq!(shown("../Evil\n<b>"), "????vil??b?");
        assert_eq!(shown(&"x".repeat(40)).len(), 32);
        assert_eq!(said(" Nimbus\u{7}\n jars ", 60), "Nimbus jars");
        assert_eq!(said(&"n".repeat(100), 60).chars().count(), 60);
    }

    /// What a program says of itself is kept without the characters nobody
    /// sees: the marks that turn the direction of writing, the ones of no
    /// width and the byte-order mark go, as control characters do.
    #[test]
    fn what_a_program_says_is_kept_without_unseen_characters() {
        assert_eq!(said("Nim\u{202e}bus", 60), "Nimbus");
        assert_eq!(
            said(
                "\u{feff}\u{200b}Ni\u{200f}m\u{2066}b\u{2069}u\u{200d}s\u{202a}\u{202c} \u{61c}jars\u{ad}",
                60
            ),
            "Nimbus jars"
        );
        // Letters of every script stay.
        assert_eq!(said("Хмарні банки ž", 60), "Хмарні банки ž");
        // A megabyte of marks is not read through for a name.
        assert_eq!(said(&"\u{200b}".repeat(1_000_000), 60), "");
        assert_eq!(said(&"x".repeat(1_000_000), 60).chars().count(), 60);
    }

    /// A program is not kept under a name of HomeSM's: one that names HomeSM,
    /// or is the name of one of HomeSM's own modules, gives way
    /// to the program's id; so does an empty one.
    #[test]
    fn a_name_of_homesm_s_own_gives_way_to_the_id() {
        let own = ["Zigbee", "Z-Wave", "Sonos, media players and routers"];
        assert_eq!(name_of("nimbus", " Nimbus jars ", &own), "Nimbus jars");
        for taken in [
            "",
            "\u{200b}",
            "Zigbee",
            "ZIGBEE ",
            "z wave",
            "Zig\u{200b}bee",
            "HomeSM",
            "Home-SM update",
            "home sm",
            "Official HomeSM module",
            "sonos media players and routers",
        ] {
            assert_eq!(name_of("nimbus", taken, &own), "nimbus", "{taken:?}");
        }
        // A name that only holds one of them as a part of another word stays.
        assert_eq!(
            name_of("nimbus", "Zigbee bridge of mine", &own),
            "Zigbee bridge of mine"
        );
    }

    /// The file is read whatever a Windows editor made of it: with a
    /// byte-order mark, and in UTF-16 as Windows PowerShell's `>>` writes it.
    #[test]
    fn the_file_is_read_with_a_byte_order_mark_and_in_utf_16() {
        let (dir, _run) = dirs("encodings");
        std::fs::write(dir.join(FILE), b"\xEF\xBB\xBFnimbus\r\nsecond\r\n").unwrap();
        assert_eq!(file_names(&dir), ["nimbus", "second"]);
        let text = "nimbus\r\n# mine\r\nsecond\r\n";
        let mut le = vec![0xFF, 0xFE];
        le.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        std::fs::write(dir.join(FILE), &le).unwrap();
        assert_eq!(file_names(&dir), ["nimbus", "second"]);
        let mut be = vec![0xFE, 0xFF];
        be.extend(text.encode_utf16().flat_map(u16::to_be_bytes));
        std::fs::write(dir.join(FILE), &be).unwrap();
        assert_eq!(file_names(&dir), ["nimbus", "second"]);
        // An odd last byte is left out, not read as half a character.
        le.push(0x41);
        std::fs::write(dir.join(FILE), &le).unwrap();
        assert_eq!(file_names(&dir), ["nimbus", "second"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The group a folder is opened through is its user's own: of the
    /// user's name, with nobody in it but that user and HomeSM's.
    #[test]
    fn a_group_is_its_user_s_own_by_its_name_and_its_members() {
        let none: [String; 0] = [];
        assert!(own_group("nimbus", "nimbus", &none, Some("homesm")));
        assert!(own_group(
            "nimbus",
            "nimbus",
            &["homesm".to_owned(), "nimbus".to_owned()],
            Some("homesm")
        ));
        // A shared group, as busybox's adduser -S gives one.
        assert!(!own_group("nimbus", "nogroup", &none, Some("homesm")));
        assert!(!own_group("nimbus", "users", &none, Some("homesm")));
        // Someone else is in it.
        assert!(!own_group(
            "nimbus",
            "nimbus",
            &["homesm".to_owned(), "guest".to_owned()],
            Some("homesm")
        ));
        // HomeSM's user has no name on this machine: nobody else may be in it.
        assert!(!own_group("nimbus", "nimbus", &["homesm".to_owned()], None));
    }

    /// The file names one id a line; comments and blank lines are skipped,
    /// and what the options and the file both name is taken once.
    #[test]
    fn the_file_in_the_data_folder_names_modules() {
        let (dir, run) = dirs("file");
        std::fs::write(
            dir.join(FILE),
            "# my own programs\r\n\r\nnimbus\r\n  weather_station  \n#off\nnimbus\n",
        )
        .unwrap();
        assert_eq!(file_names(&dir), ["nimbus", "weather_station", "nimbus"]);
        let opts = Options {
            modules: vec!["weather_station".into(), "third".into()],
            user: None,
        };
        let d = settle(&opts, &dir, &run, &own);
        assert_eq!(d.modules, ["weather_station", "third", "nimbus"]);
        assert!(d.refused.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// An id of HomeSM's own, an id that is none and a fifth module are
    /// refused, each with its reason, and the others are taken.
    #[test]
    fn what_cannot_be_attached_is_refused_with_its_reason() {
        let (dir, run) = dirs("refused");
        let opts = Options {
            modules: [
                "zigbee", "one", "helpers", "../etc", "two", "three", "four", "five",
            ]
            .iter()
            .map(|s| (*s).to_owned())
            .collect(),
            user: None,
        };
        let d = settle(&opts, &dir, &run, &own);
        assert_eq!(d.modules, ["one", "two", "three", "four"]);
        let refused: Vec<(&str, Reason)> = d.refused.iter().map(|r| (r.id.as_str(), r.reason)).collect();
        assert_eq!(
            refused,
            [
                ("zigbee", Reason::OwnId),
                ("helpers", Reason::OwnId),
                ("???etc", Reason::BadId),
                ("five", Reason::TooMany),
            ]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// With nothing taken no folder is made.
    #[test]
    fn no_folder_without_a_module() {
        let (dir, run) = dirs("none");
        let d = settle(&Options::default(), &dir, &run, &own);
        assert_eq!(d, Developer::default());
        let only_refused = Options {
            modules: vec!["zigbee".into()],
            user: None,
        };
        assert!(settle(&only_refused, &dir, &run, &own).modules.is_empty());
        assert!(!homesm_protocol::transport::developer_dir(&run).exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The folder is the core's own, closed to every other user, and the
    /// user whose program may listen is the core's own.
    #[cfg(unix)]
    #[test]
    fn the_folder_is_made_for_the_core_s_own_user() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, run) = dirs("folder");
        let opts = Options {
            modules: vec!["nimbus".into()],
            user: None,
        };
        let d = settle(&opts, &dir, &run, &own);
        assert_eq!(d.modules, ["nimbus"]);
        assert_eq!(d.uid, Some(nix::unistd::getuid().as_raw()));
        let folder = homesm_protocol::transport::developer_dir(&run);
        let mode = std::fs::metadata(&folder).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode, 0o700);
        // A folder left open is closed again at the next start.
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o777)).unwrap();
        settle(&opts, &dir, &run, &own);
        let mode = std::fs::metadata(&folder).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode, 0o700);
        // The core's own user, named, is the same thing.
        let by_number = Options {
            modules: vec!["nimbus".into()],
            user: Some(nix::unistd::getuid().as_raw().to_string()),
        };
        let d = settle(&by_number, &dir, &run, &own);
        if d.modules.is_empty() {
            // A user without an entry in the machine's list of users.
            assert_eq!(d.refused[0].reason, Reason::User);
        } else {
            assert_eq!(d.uid, Some(nix::unistd::getuid().as_raw()));
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A user nobody knows, and a folder that is a link, refuse every
    /// module: nothing is attached.
    #[cfg(unix)]
    #[test]
    fn an_unknown_user_or_a_link_in_the_folder_s_place_attaches_nothing() {
        let (dir, run) = dirs("user");
        let opts = Options {
            modules: vec!["nimbus".into(), "second".into()],
            user: Some("no-such-user-of-homesm".into()),
        };
        let d = settle(&opts, &dir, &run, &own);
        assert!(d.modules.is_empty());
        assert_eq!(d.uid, None);
        assert_eq!(
            d.refused,
            [
                Refused {
                    id: "nimbus".into(),
                    reason: Reason::User
                },
                Refused {
                    id: "second".into(),
                    reason: Reason::User
                },
            ]
        );
        let elsewhere = dir.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, homesm_protocol::transport::developer_dir(&run)).unwrap();
        let opts = Options {
            modules: vec!["nimbus".into()],
            user: None,
        };
        let d = settle(&opts, &dir, &run, &own);
        assert!(d.modules.is_empty());
        assert_eq!(d.refused[0].reason, Reason::Folder);
        let _ = std::fs::remove_dir_all(dir);
    }
}
