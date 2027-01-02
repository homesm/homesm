//! The module's store, `private/calsync.db` in its data folder: the
//! accounts and their secrets, the calendars and their sync markers, every
//! object with its base copy (the last synced version, for the merge), the
//! outbox of writes not yet delivered, the other versions kept after a
//! clash, and the calendars taken over from another module. The folder is
//! in no backup (the module answers `backup` without it): after a restore
//! on another machine the tokens would be of no use, and the module syncs
//! again after the new sign-in.
//!
//! Writes stay small on flash: a read of an account that changed nothing
//! writes nothing; a poll round that changed something is one transaction
//! of the changed rows; the time of the last read, and a sync token that
//! moved without a change, are kept in memory and written with the next
//! change or at shutdown.

use std::path::{Path, PathBuf};

use homesm_base::Cause;
use homesm_oauth::Secret;
use homesm_protocol::AccountWrite;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

/// The folder of what is in no backup (module-protocol.md, "What a module
/// must also do").
pub use homesm_protocol::PRIVATE_DIR;
pub const FILE: &str = "calsync.db";
/// The store's format.
const FORMAT: i64 = 1;
/// Writes waiting, a calendar and in all.
pub const MAX_OUTBOX_CALENDAR: usize = 500;
pub const MAX_OUTBOX: usize = 2_000;
/// How long an other version is kept.
pub const OTHER_KEPT_MS: i64 = 30 * homesm_base::time::DAY;

/// What signing in to an account needs again, never shown.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Secrets {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh: Option<Secret>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<Secret>,
    /// A link's address, which is its secret.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<Secret>,
    /// The Google app's secret the token came with (the household's own
    /// app, or the old device client's).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<Secret>,
}

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secrets(…)")
    }
}

/// An account: a Google or Microsoft sign-in, a CalDAV or iCloud login, or
/// a link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub id: String,
    /// `link`, `google`, `microsoft`, `icloud`, `caldav`.
    pub provider: String,
    /// Google and Microsoft: `built_in` or `own`.
    pub app: Option<String>,
    /// The client the tokens were issued to: they refresh with it.
    pub client_id: Option<String>,
    pub user: Option<String>,
    /// A CalDAV account's calendar home, or its server's address.
    pub base: Option<String>,
    pub write: AccountWrite,
    /// False once the account refused its sign-in: `sign_in_again`.
    pub signed_in: bool,
    /// The account's own calendar addresses (`mailto:`): an attendee or
    /// organiser not among them makes a meeting.
    pub own: Vec<String>,
    pub secrets: Secrets,
}

/// A calendar, its device here, and where it stands with its account.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cal {
    pub device: String,
    pub account: String,
    /// Google's calendar id, Graph's, a CalDAV calendar's href, or the
    /// link's (`link`).
    pub remote: String,
    pub name: String,
    pub zone: String,
    pub every: u32,
    /// A CalDAV or iCloud calendar written as well as read.
    pub edit: bool,
    /// The account's own calendar, not one shared with it.
    pub own: bool,
    /// The account lets this calendar be written (Google's role, Graph's
    /// canEdit, CalDAV's privileges).
    pub writable: bool,
    pub token: Option<String>,
    pub ctag: Option<String>,
    pub etag: Option<String>,
    pub modified: Option<String>,
    pub synced_at: Option<i64>,
    pub version: u64,
    /// Graph: the start of the window its delta token covers.
    pub window_from: Option<i64>,
    /// The entry of another module this calendar was taken from.
    pub adopted: Option<String>,
    /// The time zone of the calendar's home (`calendar.configure`'s
    /// `zone`), whose midnights the index follows.
    pub home_zone: Option<String>,
}

/// One object of a calendar as the account holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Obj {
    pub cal: String,
    /// The account's id of it: Google's or Graph's event id, a CalDAV
    /// href, a link's UID.
    pub rid: String,
    /// The HomeSM id of its event.
    pub event: String,
    pub etag: Option<String>,
    /// iCalendar (CalDAV, links) or the provider's JSON (Google, Graph);
    /// none only for a new object whose write waits (`pending`). An object
    /// that ended before the window is not kept.
    pub body: Option<String>,
    /// The fields last synced ([`crate::fields::Fields`] as JSON).
    pub base: Option<String>,
    /// The object with the writes waiting in the outbox applied, as HomeSM
    /// shows it until the account has them.
    pub pending: Option<String>,
    /// The HomeSM event this is a copy of, as written by this module.
    pub copy_of: Option<String>,
    /// The rule that wrote it, as written by this module.
    pub origin: Option<Cause>,
}

/// A write waiting in the outbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Out {
    pub op: String,
    pub cal: String,
    /// `add`, `change`, `remove`, `split` (this and following).
    pub kind: String,
    /// The object it writes (a new one's, chosen when it was taken).
    pub rid: String,
    pub event: String,
    /// The occurrence it names, for `this` and `following`.
    pub occurrence: Option<String>,
    /// [`crate::fields::Change`] as JSON.
    pub change: String,
    pub cause: Option<Cause>,
    pub made: i64,
    pub tries: u32,
    pub next_at: i64,
    pub copy_of: Option<String>,
}

pub struct Store {
    db: Connection,
    pub path: PathBuf,
}

fn json<T: Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_default()
}
fn parsed<T: for<'de> Deserialize<'de>>(s: Option<String>) -> Option<T> {
    s.and_then(|t| serde_json::from_str(&t).ok())
}

fn write_text(w: AccountWrite) -> &'static str {
    match w {
        AccountWrite::Granted => "granted",
        AccountWrite::NotGranted => "not_granted",
        AccountWrite::Password => "password",
        AccountWrite::None => "none",
    }
}
fn write_of(s: &str) -> AccountWrite {
    match s {
        "granted" => AccountWrite::Granted,
        "not_granted" => AccountWrite::NotGranted,
        "password" => AccountWrite::Password,
        _ => AccountWrite::None,
    }
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS account (
  id TEXT PRIMARY KEY, provider TEXT NOT NULL, app TEXT, client_id TEXT, user TEXT, base TEXT,
  write TEXT NOT NULL, signed_in INTEGER NOT NULL, own TEXT NOT NULL, secrets TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS calendar (
  device TEXT PRIMARY KEY, account TEXT NOT NULL, remote TEXT NOT NULL, name TEXT NOT NULL,
  zone TEXT NOT NULL, every INTEGER NOT NULL, edit INTEGER NOT NULL, own INTEGER NOT NULL,
  writable INTEGER NOT NULL, token TEXT, ctag TEXT, etag TEXT, modified TEXT, synced_at INTEGER,
  version INTEGER NOT NULL, window_from INTEGER, adopted TEXT, home_zone TEXT);
CREATE TABLE IF NOT EXISTS object (
  cal TEXT NOT NULL, rid TEXT NOT NULL, event TEXT NOT NULL, etag TEXT, body TEXT, base TEXT,
  pending TEXT, copy_of TEXT, origin TEXT, PRIMARY KEY (cal, rid));
CREATE INDEX IF NOT EXISTS object_event ON object (cal, event);
CREATE TABLE IF NOT EXISTS outbox (
  op TEXT PRIMARY KEY, cal TEXT NOT NULL, kind TEXT NOT NULL, rid TEXT NOT NULL, event TEXT NOT NULL,
  occurrence TEXT, change TEXT NOT NULL, cause TEXT, made INTEGER NOT NULL, tries INTEGER NOT NULL,
  next_at INTEGER NOT NULL, copy_of TEXT);
CREATE TABLE IF NOT EXISTS done (op TEXT PRIMARY KEY, at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS other (
  cal TEXT NOT NULL, event TEXT NOT NULL, until INTEGER NOT NULL, fields TEXT NOT NULL,
  PRIMARY KEY (cal, event));
CREATE TABLE IF NOT EXISTS adopted (entry TEXT PRIMARY KEY, device TEXT NOT NULL);
";

/// Ops remembered after they were written, so that a command sent twice
/// writes once.
const DONE_KEPT_MS: i64 = 48 * homesm_base::time::HOUR;

impl Store {
    /// Opens (or makes) the store in `<data>/private/`, readable by the
    /// module's user alone.
    pub fn open(data: &Path) -> Result<Store, String> {
        let dir = data.join(PRIVATE_DIR);
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }
        let path = dir.join(FILE);
        let db = Connection::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=OFF; PRAGMA cache_size=-512;",
        )
        .map_err(|e| e.to_string())?;
        db.execute_batch(SCHEMA).map_err(|e| e.to_string())?;
        // A store made before calendars kept their home's zone.
        let has_zone: bool = db
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('calendar') WHERE name = 'home_zone'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n > 0)
            .map_err(|e| e.to_string())?;
        if !has_zone {
            db.execute_batch("ALTER TABLE calendar ADD COLUMN home_zone TEXT;")
                .map_err(|e| e.to_string())?;
        }
        let s = Store { db, path };
        match s.meta("format")? {
            None => s.set_meta("format", &FORMAT.to_string())?,
            Some(v) if v.parse::<i64>().ok() == Some(FORMAT) => {}
            Some(v) => return Err(format!("the store has format {v}, this module reads {FORMAT}")),
        }
        Ok(s)
    }

    fn e(e: rusqlite::Error) -> String {
        e.to_string()
    }

    pub fn meta(&self, key: &str) -> Result<Option<String>, String> {
        self.db
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()
            .map_err(Self::e)
    }
    pub fn set_meta(&self, key: &str, value: &str) -> Result<(), String> {
        self.db
            .execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = ?2",
                params![key, value],
            )
            .map(drop)
            .map_err(Self::e)
    }
    pub fn drop_meta(&self, key: &str) -> Result<(), String> {
        self.db
            .execute("DELETE FROM meta WHERE key = ?1", [key])
            .map(drop)
            .map_err(Self::e)
    }

    // ------------------------------------------------------------ accounts

    pub fn put_account(&self, a: &Account) -> Result<(), String> {
        self.db
            .execute(
                "INSERT INTO account (id, provider, app, client_id, user, base, write, signed_in, own, secrets)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT (id) DO UPDATE SET provider = ?2, app = ?3, client_id = ?4, user = ?5, base = ?6,
                   write = ?7, signed_in = ?8, own = ?9, secrets = ?10",
                params![
                    a.id,
                    a.provider,
                    a.app,
                    a.client_id,
                    a.user,
                    a.base,
                    write_text(a.write),
                    a.signed_in,
                    json(&a.own),
                    json(&a.secrets)
                ],
            )
            .map(drop)
            .map_err(Self::e)
    }

    pub fn accounts(&self) -> Result<Vec<Account>, String> {
        let mut st = self
            .db
            .prepare("SELECT id, provider, app, client_id, user, base, write, signed_in, own, secrets FROM account")
            .map_err(Self::e)?;
        let rows = st
            .query_map([], |r| {
                Ok(Account {
                    id: r.get(0)?,
                    provider: r.get(1)?,
                    app: r.get(2)?,
                    client_id: r.get(3)?,
                    user: r.get(4)?,
                    base: r.get(5)?,
                    write: write_of(&r.get::<_, String>(6)?),
                    signed_in: r.get(7)?,
                    own: parsed(r.get(8)?).unwrap_or_default(),
                    secrets: parsed(r.get(9)?).unwrap_or_default(),
                })
            })
            .map_err(Self::e)?;
        rows.collect::<Result<_, _>>().map_err(Self::e)
    }

    pub fn drop_account(&self, id: &str) -> Result<(), String> {
        self.db
            .execute("DELETE FROM account WHERE id = ?1", [id])
            .map(drop)
            .map_err(Self::e)
    }

    // ------------------------------------------------------------ calendars

    pub fn put_cal(&self, c: &Cal) -> Result<(), String> {
        self.db
            .execute(
                "INSERT INTO calendar (device, account, remote, name, zone, every, edit, own, writable, token,
                   ctag, etag, modified, synced_at, version, window_from, adopted, home_zone)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
                 ON CONFLICT (device) DO UPDATE SET account = ?2, remote = ?3, name = ?4, zone = ?5, every = ?6,
                   edit = ?7, own = ?8, writable = ?9, token = ?10, ctag = ?11, etag = ?12, modified = ?13,
                   synced_at = ?14, version = ?15, window_from = ?16, adopted = ?17, home_zone = ?18",
                params![
                    c.device,
                    c.account,
                    c.remote,
                    c.name,
                    c.zone,
                    c.every,
                    c.edit,
                    c.own,
                    c.writable,
                    c.token,
                    c.ctag,
                    c.etag,
                    c.modified,
                    c.synced_at,
                    c.version as i64,
                    c.window_from,
                    c.adopted,
                    c.home_zone
                ],
            )
            .map(drop)
            .map_err(Self::e)
    }

    pub fn cals(&self) -> Result<Vec<Cal>, String> {
        let mut st = self
            .db
            .prepare(
                "SELECT device, account, remote, name, zone, every, edit, own, writable, token, ctag, etag,
                   modified, synced_at, version, window_from, adopted, home_zone FROM calendar ORDER BY device",
            )
            .map_err(Self::e)?;
        let rows = st
            .query_map([], |r| {
                Ok(Cal {
                    device: r.get(0)?,
                    account: r.get(1)?,
                    remote: r.get(2)?,
                    name: r.get(3)?,
                    zone: r.get(4)?,
                    every: r.get(5)?,
                    edit: r.get(6)?,
                    own: r.get(7)?,
                    writable: r.get(8)?,
                    token: r.get(9)?,
                    ctag: r.get(10)?,
                    etag: r.get(11)?,
                    modified: r.get(12)?,
                    synced_at: r.get(13)?,
                    version: r.get::<_, i64>(14)?.max(0) as u64,
                    window_from: r.get(15)?,
                    adopted: r.get(16)?,
                    home_zone: r.get(17)?,
                })
            })
            .map_err(Self::e)?;
        rows.collect::<Result<_, _>>().map_err(Self::e)
    }

    /// Takes a calendar away with its objects, writes and other versions.
    pub fn drop_cal(&mut self, device: &str) -> Result<(), String> {
        let tx = self.db.transaction().map_err(Self::e)?;
        for t in [
            "calendar WHERE device",
            "object WHERE cal",
            "outbox WHERE cal",
            "other WHERE cal",
        ] {
            tx.execute(&format!("DELETE FROM {t} = ?1"), [device])
                .map_err(Self::e)?;
        }
        tx.execute("DELETE FROM adopted WHERE device = ?1", [device])
            .map_err(Self::e)?;
        tx.commit().map_err(Self::e)
    }

    // ------------------------------------------------------------ objects

    pub fn objects(&self, cal: &str) -> Result<Vec<Obj>, String> {
        let mut st = self
            .db
            .prepare(
                "SELECT cal, rid, event, etag, body, base, pending, copy_of, origin FROM object WHERE cal = ?1 ORDER BY rid",
            )
            .map_err(Self::e)?;
        let rows = st.query_map([cal], obj_row).map_err(Self::e)?;
        rows.collect::<Result<_, _>>().map_err(Self::e)
    }

    /// A calendar's objects as HomeSM shows them, for its index: without
    /// their last synced copies, which only a write merges with.
    pub fn shown_objects(&self, cal: &str) -> Result<Vec<Obj>, String> {
        let mut st = self
            .db
            .prepare(
                "SELECT cal, rid, event, etag, body, NULL, pending, copy_of, origin FROM object WHERE cal = ?1 ORDER BY rid",
            )
            .map_err(Self::e)?;
        let rows = st.query_map([cal], obj_row).map_err(Self::e)?;
        rows.collect::<Result<_, _>>().map_err(Self::e)
    }

    /// A calendar's objects by their id and ETag, all a read compares.
    pub fn etags(&self, cal: &str) -> Result<Vec<(String, Option<String>)>, String> {
        let mut st = self
            .db
            .prepare("SELECT rid, etag FROM object WHERE cal = ?1 ORDER BY rid")
            .map_err(Self::e)?;
        let rows = st
            .query_map([cal], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(Self::e)?;
        rows.collect::<Result<_, _>>().map_err(Self::e)
    }

    pub fn object(&self, cal: &str, rid: &str) -> Result<Option<Obj>, String> {
        self.db
            .query_row(
                "SELECT cal, rid, event, etag, body, base, pending, copy_of, origin FROM object WHERE cal = ?1 AND rid = ?2",
                params![cal, rid],
                obj_row,
            )
            .optional()
            .map_err(Self::e)
    }

    pub fn event_objects(&self, cal: &str, event: &str) -> Result<Vec<Obj>, String> {
        let mut st = self
            .db
            .prepare(
                "SELECT cal, rid, event, etag, body, base, pending, copy_of, origin FROM object
                 WHERE cal = ?1 AND event = ?2 ORDER BY rid",
            )
            .map_err(Self::e)?;
        let rows = st.query_map(params![cal, event], obj_row).map_err(Self::e)?;
        rows.collect::<Result<_, _>>().map_err(Self::e)
    }

    pub fn count_objects(&self, cal: &str) -> Result<u32, String> {
        self.db
            .query_row(
                "SELECT COUNT(*) FROM object WHERE cal = ?1 AND body IS NOT NULL",
                [cal],
                |r| r.get(0),
            )
            .map_err(Self::e)
    }

    /// One poll round's changes, in one transaction: the objects new or
    /// changed, those gone, and the calendar's markers.
    pub fn apply_round(
        &mut self,
        cal: &Cal,
        upsert: &[Obj],
        removed: &[String],
        wipe: Option<&[String]>,
    ) -> Result<(), String> {
        let tx = self.db.transaction().map_err(Self::e)?;
        if let Some(keep) = wipe {
            // A full read replaces what was kept, but not writes waiting,
            // nor what `keep` names (written while the read was out, or a
            // Graph series' master its occurrences still name).
            let mut st = tx
                .prepare("SELECT rid FROM object WHERE cal = ?1 AND pending IS NULL")
                .map_err(Self::e)?;
            let rids: Vec<String> = st
                .query_map([&cal.device], |r| r.get(0))
                .map_err(Self::e)?
                .collect::<Result<_, _>>()
                .map_err(Self::e)?;
            drop(st);
            for r in rids.iter().filter(|r| !keep.contains(r)) {
                tx.execute(
                    "DELETE FROM object WHERE cal = ?1 AND rid = ?2",
                    params![cal.device, r],
                )
                .map_err(Self::e)?;
            }
        }
        for o in upsert {
            put_obj(&tx, o)?;
        }
        for r in removed {
            tx.execute(
                "DELETE FROM object WHERE cal = ?1 AND rid = ?2",
                params![cal.device, r],
            )
            .map_err(Self::e)?;
        }
        tx.execute(
            "UPDATE calendar SET token = ?2, ctag = ?3, etag = ?4, modified = ?5, synced_at = ?6, version = ?7,
               window_from = ?8, name = ?9, writable = ?10 WHERE device = ?1",
            params![
                cal.device,
                cal.token,
                cal.ctag,
                cal.etag,
                cal.modified,
                cal.synced_at,
                cal.version as i64,
                cal.window_from,
                cal.name,
                cal.writable
            ],
        )
        .map_err(Self::e)?;
        tx.commit().map_err(Self::e)
    }

    pub fn put_object(&self, o: &Obj) -> Result<(), String> {
        put_obj(&self.db, o)
    }

    /// Objects dropped in one transaction (those that left the window).
    pub fn drop_objects(&mut self, cal: &str, rids: &[String]) -> Result<(), String> {
        let tx = self.db.transaction().map_err(Self::e)?;
        for r in rids {
            tx.execute("DELETE FROM object WHERE cal = ?1 AND rid = ?2", params![cal, r])
                .map_err(Self::e)?;
        }
        tx.commit().map_err(Self::e)
    }

    /// Drops the objects kept by their ETag alone, with no body and no
    /// write waiting (what an older module kept of objects outside the
    /// window): how many there were.
    pub fn drop_bodiless(&self, cal: &str) -> Result<usize, String> {
        self.db
            .execute(
                "DELETE FROM object WHERE cal = ?1 AND body IS NULL AND pending IS NULL",
                [cal],
            )
            .map_err(Self::e)
    }

    pub fn drop_object(&self, cal: &str, rid: &str) -> Result<(), String> {
        self.db
            .execute(
                "DELETE FROM object WHERE cal = ?1 AND rid = ?2",
                params![cal, rid],
            )
            .map(drop)
            .map_err(Self::e)
    }

    // ------------------------------------------------------------ outbox

    /// Takes a write durably, with the object as HomeSM now shows it, in
    /// one transaction: once this returns the write survives a crash.
    pub fn take_write(&mut self, w: &Out, shown: Option<&Obj>) -> Result<(), String> {
        let tx = self.db.transaction().map_err(Self::e)?;
        tx.execute(
            "INSERT INTO outbox (op, cal, kind, rid, event, occurrence, change, cause, made, tries, next_at, copy_of)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                w.op,
                w.cal,
                w.kind,
                w.rid,
                w.event,
                w.occurrence,
                w.change,
                w.cause.as_ref().map(json),
                w.made,
                w.tries,
                w.next_at,
                w.copy_of
            ],
        )
        .map_err(Self::e)?;
        if let Some(o) = shown {
            put_obj(&tx, o)?;
        }
        tx.commit().map_err(Self::e)
    }

    pub fn outbox(&self) -> Result<Vec<Out>, String> {
        let mut st = self
            .db
            .prepare(
                "SELECT op, cal, kind, rid, event, occurrence, change, cause, made, tries, next_at, copy_of
                 FROM outbox ORDER BY made, op",
            )
            .map_err(Self::e)?;
        let rows = st
            .query_map([], |r| {
                Ok(Out {
                    op: r.get(0)?,
                    cal: r.get(1)?,
                    kind: r.get(2)?,
                    rid: r.get(3)?,
                    event: r.get(4)?,
                    occurrence: r.get(5)?,
                    change: r.get(6)?,
                    cause: parsed(r.get(7)?),
                    made: r.get(8)?,
                    tries: r.get(9)?,
                    next_at: r.get(10)?,
                    copy_of: r.get(11)?,
                })
            })
            .map_err(Self::e)?;
        rows.collect::<Result<_, _>>().map_err(Self::e)
    }

    pub fn retry_later(&self, op: &str, tries: u32, next_at: i64) -> Result<(), String> {
        self.db
            .execute(
                "UPDATE outbox SET tries = ?2, next_at = ?3 WHERE op = ?1",
                params![op, tries, next_at],
            )
            .map(drop)
            .map_err(Self::e)
    }

    /// A write delivered or given up: out of the outbox, remembered by its
    /// op, and the objects as the account now holds them (a split's two),
    /// in one transaction.
    pub fn finish_write(
        &mut self,
        op: &str,
        now: i64,
        objs: &[Obj],
        gone: (&str, &[String]),
    ) -> Result<(), String> {
        let tx = self.db.transaction().map_err(Self::e)?;
        tx.execute("DELETE FROM outbox WHERE op = ?1", [op])
            .map_err(Self::e)?;
        tx.execute(
            "INSERT INTO done (op, at) VALUES (?1, ?2) ON CONFLICT (op) DO UPDATE SET at = ?2",
            params![op, now],
        )
        .map_err(Self::e)?;
        tx.execute("DELETE FROM done WHERE at < ?1", [now - DONE_KEPT_MS])
            .map_err(Self::e)?;
        for o in objs {
            put_obj(&tx, o)?;
        }
        let (cal, rids) = gone;
        for rid in rids
            .iter()
            .filter(|r| !objs.iter().any(|o| o.cal == cal && &o.rid == *r))
        {
            tx.execute(
                "DELETE FROM object WHERE cal = ?1 AND rid = ?2",
                params![cal, rid],
            )
            .map_err(Self::e)?;
        }
        tx.commit().map_err(Self::e)
    }

    /// Whether a write with this op was taken already (waiting or done).
    pub fn knows_op(&self, op: &str) -> Result<bool, String> {
        let n: i64 = self
            .db
            .query_row(
                "SELECT (SELECT COUNT(*) FROM outbox WHERE op = ?1) + (SELECT COUNT(*) FROM done WHERE op = ?1)",
                [op],
                |r| r.get(0),
            )
            .map_err(Self::e)?;
        Ok(n > 0)
    }

    // ------------------------------------------------------------ others

    pub fn put_other(&self, cal: &str, event: &str, until: i64, fields: &str) -> Result<(), String> {
        self.db
            .execute(
                "INSERT INTO other (cal, event, until, fields) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (cal, event) DO UPDATE SET until = ?3, fields = ?4",
                params![cal, event, until, fields],
            )
            .map(drop)
            .map_err(Self::e)
    }

    pub fn other(&self, cal: &str, event: &str, now: i64) -> Result<Option<(i64, String)>, String> {
        self.db
            .query_row(
                "SELECT until, fields FROM other WHERE cal = ?1 AND event = ?2 AND until > ?3",
                params![cal, event, now],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(Self::e)
    }

    pub fn drop_other(&self, cal: &str, event: &str) -> Result<(), String> {
        self.db
            .execute(
                "DELETE FROM other WHERE cal = ?1 AND event = ?2",
                params![cal, event],
            )
            .map(drop)
            .map_err(Self::e)
    }

    pub fn expire_others(&self, now: i64) -> Result<(), String> {
        self.db
            .execute("DELETE FROM other WHERE until <= ?1", [now])
            .map(drop)
            .map_err(Self::e)
    }

    // ------------------------------------------------------------ adopted

    pub fn adopted(&self, entry: &str) -> Result<Option<String>, String> {
        self.db
            .query_row("SELECT device FROM adopted WHERE entry = ?1", [entry], |r| {
                r.get(0)
            })
            .optional()
            .map_err(Self::e)
    }

    pub fn put_adopted(&self, entry: &str, device: &str) -> Result<(), String> {
        self.db
            .execute(
                "INSERT INTO adopted (entry, device) VALUES (?1, ?2) ON CONFLICT (entry) DO NOTHING",
                params![entry, device],
            )
            .map(drop)
            .map_err(Self::e)
    }
}

fn obj_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Obj> {
    Ok(Obj {
        cal: r.get(0)?,
        rid: r.get(1)?,
        event: r.get(2)?,
        etag: r.get(3)?,
        body: r.get(4)?,
        base: r.get(5)?,
        pending: r.get(6)?,
        copy_of: r.get(7)?,
        origin: parsed(r.get(8)?),
    })
}

fn put_obj(db: &Connection, o: &Obj) -> Result<(), String> {
    db.execute(
        "INSERT INTO object (cal, rid, event, etag, body, base, pending, copy_of, origin)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT (cal, rid) DO UPDATE SET event = ?3, etag = ?4, body = ?5, base = ?6, pending = ?7,
           copy_of = ?8, origin = ?9",
        params![
            o.cal,
            o.rid,
            o.event,
            o.etag,
            o.body,
            o.base,
            o.pending,
            o.copy_of,
            o.origin.as_ref().map(json)
        ],
    )
    .map(drop)
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn a_write_taken_is_there_after_the_store_is_opened_again() {
        let dir = std::env::temp_dir().join(format!("calsync-store-{}", homesm_base::ids::random(8)));
        let mut s = Store::open(&dir).unwrap();
        let w = Out {
            op: "op_1".into(),
            cal: "caldav_1".into(),
            kind: "add".into(),
            rid: "/c/n1.ics".into(),
            event: "e1".into(),
            occurrence: None,
            change: "{}".into(),
            cause: Some(Cause::system()),
            made: 1,
            tries: 0,
            next_at: 1,
            copy_of: None,
        };
        s.take_write(&w, None).unwrap();
        drop(s);
        let mut s = Store::open(&dir).unwrap();
        assert_eq!(s.outbox().unwrap(), vec![w]);
        assert!(s.knows_op("op_1").unwrap());
        // A split leaves two objects: the series ended and the rest, both
        // kept with the write's end.
        let obj = |rid: &str, body: &str| Obj {
            cal: "caldav_1".into(),
            rid: rid.into(),
            event: rid.into(),
            etag: Some("\"1\"".into()),
            body: Some(body.into()),
            base: Some("{}".into()),
            pending: None,
            copy_of: None,
            origin: None,
        };
        let both = [obj("/c/a.ics", "ended"), obj("/c/b.ics", "the rest")];
        s.finish_write("op_1", 2, &both, ("caldav_1", &[])).unwrap();
        assert!(s.outbox().unwrap().is_empty());
        assert!(s.knows_op("op_1").unwrap(), "a write done is remembered");
        assert_eq!(s.objects("caldav_1").unwrap(), both.to_vec());
        assert!(dir.join(PRIVATE_DIR).join(FILE).exists());
        // Dropped together; objects kept without a body go at start.
        s.put_object(&Obj {
            body: None,
            ..obj("/c/c.ics", "")
        })
        .unwrap();
        assert_eq!(s.drop_bodiless("caldav_1").unwrap(), 1);
        s.drop_objects("caldav_1", &["/c/a.ics".into(), "/c/b.ics".into()])
            .unwrap();
        assert!(s.objects("caldav_1").unwrap().is_empty());
    }
}
