//! The home's chat settings (`ChatSettings`, docs/contracts/api.md, "Chat
//! kept in HomeSM"): on or off and the keeping times, a row of `chat_home`
//! in `home.db` only once chat was turned on there. `GET` and `PUT /chat`;
//! turning chat on or off and the keeping times are a change of the home in
//! the record of changes (`chat.changed`, subject the home's id), undone
//! like any: undoing a turn-on turns chat off and keeps the file.

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use homesm_base::time::{DAY, format_rfc3339, now_ms};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Body, R, St, ok};
use crate::core::{Core, lock};

use super::members::{self, Want};
use super::route::{Route, route};
use super::{gate, roster};

/// The longest a home keeps anything of chat, in days; in a building the
/// installation's longest, which no flat exceeds.
pub const LONGEST_DAYS: u16 = 365;
/// How long a shorter keeping time waits before it takes away what was
/// written before the change, so that the members can save theirs.
pub const SHORTER_AFTER_MS: i64 = 7 * DAY;
/// The format of a version of the home's chat settings
/// (`change.schema.json`'s `chat`).
const VERSION_FORMAT: i64 = 1;

/// How long chat keeps what it holds, in days, counted from a message's
/// time (`ChatKeep`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Keep {
    pub messages: u16,
    pub people_pictures: u16,
    pub home_pictures: u16,
}

impl Default for Keep {
    fn default() -> Self {
        Keep {
            messages: 365,
            people_pictures: 90,
            home_pictures: 30,
        }
    }
}

impl Keep {
    /// Each time between 1 and [`LONGEST_DAYS`].
    fn check(&self) -> Result<(), ApiError> {
        for (field, v) in [
            ("messages", self.messages),
            ("people_pictures", self.people_pictures),
            ("home_pictures", self.home_pictures),
        ] {
            if !(1..=LONGEST_DAYS).contains(&v) {
                return Err(ApiError::invalid(
                    format!("/keep/{field}"),
                    format!("between 1 and {LONGEST_DAYS} days"),
                ));
            }
        }
        Ok(())
    }
    fn shorter_than(&self, o: &Keep) -> bool {
        self.messages < o.messages
            || self.people_pictures < o.people_pictures
            || self.home_pictures < o.home_pictures
    }
    fn longest(&self, o: &Keep) -> Keep {
        Keep {
            messages: self.messages.max(o.messages),
            people_pictures: self.people_pictures.max(o.people_pictures),
            home_pictures: self.home_pictures.max(o.home_pictures),
        }
    }
}

/// A home's chat settings as `chat_home` keeps them; off by default.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Settings {
    pub on: bool,
    /// The keeping times set last.
    pub keep: Keep,
    /// While a shorter time waits: when it takes effect, ms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_from: Option<i64>,
    /// While a shorter time waits: the times that hold until then, the
    /// longer of those before and those set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept: Option<Keep>,
    /// A coming erase of all of the home's chat (`ChatErase`), kept here so
    /// that its day is known without opening the chat file, with chat off
    /// too. It is no part of the record of changes: the activity log names
    /// who asked and who took it back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub erase: Option<Erase>,
}

/// A coming erase of a home's chat: when it takes effect, who asked and
/// when (ms).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Erase {
    pub at: i64,
    pub by: String,
    pub asked: i64,
}

impl Erase {
    /// As the API answers it (`ChatErase`).
    pub fn json(&self) -> Json {
        json!({ "at": format_rfc3339(self.at), "by": self.by, "asked": format_rfc3339(self.asked) })
    }
}

impl Settings {
    /// The keeping times that hold at `now`.
    pub fn keep_at(&self, now: i64) -> Keep {
        match (self.keep_from, self.kept) {
            (Some(from), Some(k)) if now < from => k,
            _ => self.keep,
        }
    }

    /// These settings with a change asked for at `now`: a shorter time
    /// than those that hold waits [`SHORTER_AFTER_MS`], a longer one holds
    /// at once, and times asked for again leave a wait as it is.
    pub fn changed(&self, on: bool, keep: Option<Keep>, now: i64) -> Settings {
        let mut s = self.clone();
        s.on = on;
        let Some(k) = keep.filter(|k| *k != self.keep) else {
            return s;
        };
        let holds = self.keep_at(now);
        s.keep = k;
        if k.shorter_than(&holds) {
            s.kept = Some(holds.longest(&k));
            s.keep_from = Some(now + SHORTER_AFTER_MS);
        } else {
            s.kept = None;
            s.keep_from = None;
        }
        s
    }

    /// The settings a one-home restore leaves, from those here
    /// now and the backup's (`None`: a home that never turned chat on, as
    /// [`Settings::default`]) at `now`: the backup's switch and keeping
    /// times, a shorter time than holds now waiting its
    /// [`SHORTER_AFTER_MS`] as any change does, and a coming erase as it is
    /// here, never the backup's. `None` where nothing is left to keep: off,
    /// the usual times, nothing waiting.
    pub fn restored(here: Option<&Settings>, backup: Option<&Settings>, now: i64) -> Option<Settings> {
        let here = here.cloned().unwrap_or_default();
        let b = backup.cloned().unwrap_or_default();
        let mut s = here.changed(b.on, Some(b.keep), now);
        s.erase = here.erase;
        (s != Settings::default()).then_some(s)
    }

    /// As one version for the record of changes.
    fn version(&self) -> Json {
        json!({ "format": VERSION_FORMAT, "on": self.on, "keep": self.keep })
    }
}

/// What `PUT /chat` takes (`ChatSettingsChange`).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub on: bool,
    #[serde(default)]
    pub keep: Option<Keep>,
}

/// At the start, on the writer, before the settings are read: what a
/// restore or a stop left of chat beside `home.db` is put right.
///
/// - A whole restore that kept chat files that were there left a marker
///   ([`crate::backup::SETTINGS_KEPT`]): each of those homes gets back the
///   chat settings it had, from the `home.db` kept beside the restore, an
///   erase asked or taken back and the keeping times among them; the
///   backup's belong to the backup's chat files, which did not come back.
/// - A chat file with no readable row of its own gets its row back: the
///   home's default chat settings, on where the row it has says so, else
///   off. A file comes to have none when a restore that kept or brought
///   back a home's file left the home with no row (a backup made before
///   chat was turned on there), when a stop came between making a file and
///   writing its row, or when its row cannot be read. With its row the
///   file's messages expire, it can be erased, and it moves or goes with
///   its home.
/// - The folders a one-home restore stages a backup's chat in
///   (`chat/.restore-<home>`) that a stop left go.
pub fn at_start(dbs: &crate::db::Dbs) -> Result<(), String> {
    let chat = dbs.dir.join("chat");
    if !chat.is_dir() {
        return Ok(());
    }
    kept_by_restore(dbs, &chat);
    let homes: Vec<String> = {
        let mut st = dbs
            .home
            .prepare("SELECT id FROM place WHERE type = 'home' AND parent IS NULL LIMIT ?1")
            .map_err(|e| e.to_string())?;
        let most = i64::try_from(crate::installation::MAX_HOMES).unwrap_or(i64::MAX);
        st.query_map([most], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?
            .flatten()
            .collect()
    };
    for h in homes {
        own_row(&dbs.home, &dbs.dir, &h)?;
    }
    if let Ok(rd) = std::fs::read_dir(&chat) {
        for e in rd.flatten().take(STAGED) {
            if e.file_name().to_str().is_some_and(|n| n.starts_with(".restore-"))
                && let Err(x) = std::fs::remove_dir_all(e.path())
            {
                tracing::warn!("chat: {} was not removed: {x}", e.path().display());
            }
        }
    }
    Ok(())
}

/// Names of `chat/` looked at for a staging folder a stop left: the
/// installation's homes and their staging folders, many times over.
const STAGED: usize = 1_024;

/// The chat settings a whole restore keeps with the chat files it kept
/// ([`at_start`]). The marker goes once they are written, and stays for the
/// next start when writing them failed. A marker that cannot be read, or a
/// `home.db` kept beside the restore that cannot be read (there was none),
/// leaves the backup's settings, which are all that is known, and goes.
fn kept_by_restore(dbs: &crate::db::Dbs, chat: &std::path::Path) {
    let marker = chat.join(crate::backup::SETTINGS_KEPT);
    let Ok(doc) = std::fs::read(&marker) else {
        return;
    };
    let read = || -> Result<(Connection, Vec<String>), String> {
        let doc: Json = serde_json::from_slice(&doc).map_err(|e| e.to_string())?;
        let before = doc["before"]
            .as_str()
            .filter(|b| b.starts_with("before-restore-") && !b.contains(['/', '\\', '.']))
            .ok_or("it names no folder kept beside the restore")?;
        let homes = doc["homes"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(Json::as_str)
            .filter(|h| crate::installation::home_id_ok(h))
            .take(STAGED)
            .map(str::to_owned)
            .collect();
        Ok((
            crate::db::open_read(&dbs.dir.join(before).join("home.db"))?,
            homes,
        ))
    };
    let (was, homes) = match read() {
        Ok(x) => x,
        Err(e) => {
            tracing::warn!("chat: the chat files a restore kept keep the backup's settings: {e}");
            let _ = std::fs::remove_file(&marker);
            return;
        }
    };
    let write = || -> Result<(), String> {
        let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
        for h in &homes {
            let home: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM place WHERE id = ?1 AND type = 'home' AND parent IS NULL",
                    [h],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            if home.is_none() {
                continue;
            }
            // None where that home had no row (or no table of chat): its
            // file then gets the home's default settings ([`own_row`]).
            let had: Option<String> = was
                .query_row("SELECT doc FROM chat_home WHERE home = ?1", [h], |r| r.get(0))
                .ok();
            match had {
                Some(d) => tx.execute(
                    "INSERT OR REPLACE INTO chat_home (home, doc) VALUES (?1, ?2)",
                    params![h, d],
                ),
                None => tx.execute("DELETE FROM chat_home WHERE home = ?1", [h]),
            }
            .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())
    };
    match write() {
        Ok(()) => {
            let _ = std::fs::remove_file(&marker);
        }
        Err(e) => {
            tracing::warn!(
                "chat: the settings of the chat files a restore kept are put back at the next start: {e}"
            )
        }
    }
}

/// Gives a home's chat file, when it has one, its row of settings where it
/// has none that can be read ([`at_start`]): the home's default settings,
/// on where the row there is says so. The settings written, if any.
fn own_row(home: &Connection, dir: &std::path::Path, subject: &str) -> Result<Option<Settings>, String> {
    if !crate::db::chat_path(dir, subject).is_ok_and(|p| p.exists()) {
        return Ok(None);
    }
    let doc: Option<String> = home
        .query_row("SELECT doc FROM chat_home WHERE home = ?1", [subject], |r| {
            r.get(0)
        })
        .ok();
    if doc
        .as_deref()
        .is_some_and(|d| serde_json::from_str::<Settings>(d).is_ok())
    {
        return Ok(None);
    }
    let s = Settings {
        on: doc
            .as_deref()
            .and_then(|d| serde_json::from_str::<Json>(d).ok())
            .is_some_and(|d| d["on"] == json!(true)),
        ..Default::default()
    };
    tracing::warn!("chat: {subject} keeps a chat file without its settings: they are the usual ones again");
    write(home, subject, &s)?;
    Ok(Some(s))
}

/// On the writer, before a home is removed or moved away: whether it keeps
/// a chat file, which then has its row of settings, made again where it had
/// none ([`own_row`]) and held in memory, so that its chat can be erased
/// and the removal or the move waits for that.
pub fn keeps_file(core: &Core, dbs: &crate::db::Dbs, subject: &str) -> Result<bool, String> {
    if !dbs.chat_exists(subject) {
        return Ok(false);
    }
    if let Some(s) = own_row(&dbs.home, &dbs.dir, subject)? {
        lock(&core.model).chat.set(subject, s);
        super::night::changed(core, subject);
    }
    Ok(true)
}

/// Reads every home's settings from `home.db`: chat is held only for the
/// homes that turned it on once.
pub fn load(home: &Connection) -> Result<super::Chat, String> {
    let mut st = home
        .prepare("SELECT home, doc FROM chat_home")
        .map_err(|e| e.to_string())?;
    let rows: Vec<(String, String)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(|e| e.to_string())?
        .flatten()
        .collect();
    let mut chat = super::Chat {
        people: super::person::load(home)?,
        ..Default::default()
    };
    for (h, doc) in rows {
        match serde_json::from_str::<Settings>(&doc) {
            Ok(s) => chat.set(&h, s),
            Err(e) => tracing::warn!("chat: the settings of {h} are not read: {e}"),
        }
    }
    Ok(chat)
}

/// A home's settings as `home.db` keeps them; `None` for a home that never
/// turned chat on.
pub fn read(home: &Connection, subject: &str) -> Option<Settings> {
    let doc: String = home
        .query_row("SELECT doc FROM chat_home WHERE home = ?1", [subject], |r| {
            r.get(0)
        })
        .ok()?;
    serde_json::from_str(&doc).ok()
}

/// Writes a home's settings into `home.db`, on the writer.
pub fn write(home: &Connection, subject: &str, s: &Settings) -> Result<(), String> {
    let doc = serde_json::to_string(s).map_err(|e| e.to_string())?;
    home.execute(
        "INSERT OR REPLACE INTO chat_home (home, doc) VALUES (?1, ?2)",
        params![subject, doc],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// A home's settings as one version (`change.schema.json`'s `chat`): off
/// with the usual times for a home that never turned chat on.
pub fn snap(home: &Connection, subject: &str) -> Option<Json> {
    Some(read(home, subject).unwrap_or_default().version())
}

// ------------------------------------------------------------------ the API

/// This concern's routes (chat/route.rs).
pub const ROUTES: &[Route] = &[
    route!(Get, "/chat", get_settings),
    route!(Put, "/chat", put_settings),
];

/// `ChatSettings`: while chat is off only `on`, and `kept` when the home
/// keeps a chat file from before; the file's epoch while it is on.
fn answer(core: &Core, s: &Settings, epoch: Option<&str>, kept: bool, now: i64) -> Json {
    if !s.on {
        return if kept {
            json!({ "on": false, "kept": true })
        } else {
            json!({ "on": false })
        };
    }
    let mut v = json!({ "on": true, "keep": s.keep });
    if let Some(e) = epoch {
        v["epoch"] = json!(e);
    }
    if let Some(from) = s.keep_from.filter(|f| *f > now) {
        v["keep_from"] = json!(format_rfc3339(from));
    }
    if lock(&core.model).building.on {
        v["keep_longest"] = json!(LONGEST_DAYS);
    }
    v
}

/// The epoch of a home's chat file, opened (or made anew, with Family,
/// when chat is on and it is not there), its conversations worked out
/// against the home's people.
async fn epoch(core: &Arc<Core>, home: &str) -> Result<String, ApiError> {
    members::on_file(core, home, Want::Make, |on| Ok(Ok(on.file.epoch.clone())))
        .await?
        .ok_or_else(|| ApiError::internal("chat: the file was not made"))
}

async fn get_settings(State(core): St, Auth(p): Auth) -> R {
    gate::session(&p)?;
    if core.demo_without_chat() {
        return Err(ApiError::chat_off());
    }
    let s = lock(&core.model).chat.settings(&p.home).cloned();
    let now = now_ms();
    match s {
        Some(s) if s.on => match epoch(&core, &p.home).await {
            Ok(e) => ok(answer(&core, &s, Some(&e), false, now)),
            // Turned off meanwhile, as the writer has it: as off.
            Err(e) if e.code == "chat_off" && kept(&core, &p.home).await? => {
                ok(json!({ "on": false, "kept": true }))
            }
            Err(e) if e.code == "chat_off" => ok(json!({ "on": false })),
            Err(e) => Err(e),
        },
        // Turned off again: whether the home keeps its file from before, so
        // that its messages are still there. A home that never turned chat
        // on has none, and nothing is asked of the writer.
        Some(_) if kept(&core, &p.home).await? => ok(json!({ "on": false, "kept": true })),
        _ => ok(json!({ "on": false })),
    }
}

/// Whether a home keeps a chat file, open or not.
async fn kept(core: &Core, home: &str) -> Result<bool, ApiError> {
    let h = home.to_owned();
    Ok(core.db.call(move |dbs| Ok(dbs.chat_exists(&h))).await?)
}

async fn put_settings(State(core): St, Auth(p): Auth, Body(b): Body<Change>) -> R {
    gate::session(&p)?;
    if core.demo_without_chat() {
        return Err(ApiError::chat_off());
    }
    p.need_admin()?;
    if let Some(k) = &b.keep {
        k.check()?;
    }
    if b.on {
        let m = lock(&core.model);
        if m.building.on && m.building.open_to_installation(&p.home) {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "conflict",
                "chat is not turned on in a vacant flat or in the common areas",
            ));
        }
    }
    let (home, by) = (p.home.clone(), p.person.clone());
    let now = now_ms();
    // The first people of a new Family are worked out from the home's
    // people as the file is opened.
    let r = roster::get(&mut lock(&core.model), &p.home);
    let r2 = r.clone();
    let core2 = core.clone();
    let done = core
        .db
        .call(move |dbs| {
            // A home being removed is not turned on meanwhile:
            // judged here, on the writer, in the order of the removal's own
            // chat step.
            if b.on && super::gone::being_removed(&lock(&core2.model), &home) {
                return Ok(Err(ApiError::conflict(super::gone::BEING_REMOVED)));
            }
            let was = read(&dbs.home, &home);
            // A home that never turned chat on writes nothing to stay off.
            if was.is_none() && !b.on {
                return Ok(Ok(None));
            }
            let was = was.unwrap_or_default();
            let s = was.changed(b.on, b.keep, now);
            // The file first: a home is never on without one.
            let mut notes = members::Notes::default();
            let mut kept = false;
            let epoch = if s.on {
                let f = members::open(dbs, &home, Want::Make, &r2, now, &mut notes)?
                    .ok_or_else(|| format!("chat: the file of {home} was not made"))?;
                super::live::emit(&core2, &home, f, &r2, &mut notes, now);
                Some(f.epoch.clone())
            } else {
                // An upload not yet used is used by nothing while chat is off.
                super::pictures::drop_unused(dbs, &home, now);
                // Work given over whose clearing comes after this step is
                // cleared as the file closes.
                super::todo::given_at_close(&core2, dbs, &home, now);
                dbs.chat_close(&home);
                // Every topic of chat ends on the home's connections.
                super::live::off(&core2, &home);
                kept = dbs.chat_exists(&home);
                None
            };
            let before = snap(&dbs.home, &home);
            write(&dbs.home, &home, &s)?;
            crate::changes::record(&dbs.home, Some(&by), "chat.changed", &home, before)?;
            // Memory follows the disk in the order the writer wrote it: two
            // changes that race end as `home.db` says.
            lock(&core2.model).chat.set(&home, s.clone());
            // A home that turns chat on: what the rules know of its
            // conversations is read from the file at once.
            if s.on
                && let Some(f) = dbs.chat(&home, crate::db::ChatOpen::Existing, now)?
            {
                super::rules::follow(&core2, &home, f, &std::collections::BTreeSet::new());
                // Buttons of waits that ended while chat was off are settled
                // as it is turned on again, told as any change.
                let mut later = members::Notes::default();
                super::rules::settle_ended_off(&core2, &home, f, &mut later, now);
                super::live::emit(&core2, &home, f, &r2, &mut later, now);
            }
            Ok(Ok(Some((was, s, epoch, notes, kept))))
        })
        .await??;
    let Some((was, s, epoch, notes, kept)) = done else {
        return ok(json!({ "on": false }));
    };
    members::tell(&core, &p.home, &r, notes);
    let event = |e: &str| {
        core.activity_in(
            &p.home,
            "chat",
            None,
            None,
            None,
            None,
            Some(&json!({ "event": e })),
            None,
            Some(&p.cause()),
            None,
        );
    };
    if was.on != s.on {
        event(if s.on { "turned_on" } else { "turned_off" });
        // Every page follows the switch (`System.chat`), and reads its
        // person's `Session.chat` again when the menu comes again.
        core.bus.send(crate::events::Topic::System, Json::Null);
        let scope = crate::groups::scope(&lock(&core.model), &p.home);
        crate::menus::changed(&core, &scope, None);
        // The home's rules are checked again.
        super::rules::switched(&core, &p.home);
    }
    if was.keep != s.keep {
        event("keeping_changed");
    }
    // The night's deadlines follow a file made or a keeping time changed.
    if s.on {
        super::night::changed(&core, &p.home);
    }
    // Turned on again: a camera's still that arrived while chat was off
    // opened no file and was left coming; it will not come.
    if s.on && !was.on {
        super::pictures::settle_coming(&core, &p.home, now).await;
    }
    // A shorter time that begins to wait: every member is told, and can
    // save theirs until it takes effect.
    if let Some(from) = s.keep_from.filter(|f| was.keep_from != Some(*f) && *f > now) {
        let k = s.keep;
        super::erase::notice(&core, &p.home, super::erase::Notice::Keep { from, keep: k }).await;
    }
    ok(answer(&core, &s, epoch.as_deref(), kept, now))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_000 * DAY;

    fn keep(messages: u16, people_pictures: u16, home_pictures: u16) -> Keep {
        Keep {
            messages,
            people_pictures,
            home_pictures,
        }
    }

    fn on(k: Keep) -> Settings {
        Settings {
            on: true,
            keep: k,
            ..Default::default()
        }
    }

    fn erase(at: i64) -> Erase {
        Erase {
            at,
            by: "u_amy".into(),
            asked: at - 7 * DAY,
        }
    }

    #[test]
    fn a_restore_takes_the_backups_switch_and_times_and_a_shorter_one_waits_seven_days() {
        let here = on(Keep::default());
        // Shorter in the backup: it waits from the restore, the longer of
        // each holding until then.
        let s = Settings::restored(Some(&here), Some(&on(keep(30, 90, 10))), NOW).unwrap();
        assert_eq!((s.on, s.keep), (true, keep(30, 90, 10)));
        assert_eq!(s.keep_from, Some(NOW + SHORTER_AFTER_MS));
        assert_eq!(s.kept, Some(Keep::default()));
        assert_eq!(s.keep_at(NOW + SHORTER_AFTER_MS - 1), Keep::default());
        assert_eq!(s.keep_at(NOW + SHORTER_AFTER_MS), keep(30, 90, 10));
        // A wait the backup holds counts for nothing: its own end passed.
        let mut theirs = on(keep(30, 90, 10));
        theirs.keep_from = Some(NOW - DAY);
        theirs.kept = Some(Keep::default());
        let s = Settings::restored(Some(&here), Some(&theirs), NOW).unwrap();
        assert_eq!(s.keep_from, Some(NOW + SHORTER_AFTER_MS));
        // Longer in the backup: at once, nothing waits.
        let short = on(keep(30, 30, 30));
        let s = Settings::restored(Some(&short), Some(&on(Keep::default())), NOW).unwrap();
        assert_eq!((s.keep, s.keep_from, s.kept), (Keep::default(), None, None));
        // Off in the backup: off.
        let mut off = on(Keep::default());
        off.on = false;
        let s = Settings::restored(Some(&here), Some(&off), NOW);
        assert_eq!(
            s, None,
            "off with the usual times, as a home that never turned chat on"
        );
        // The same times as here: a wait here stays as it is.
        let waiting = Settings::restored(Some(&here), Some(&short), NOW).unwrap();
        let s = Settings::restored(Some(&waiting), Some(&short), NOW + DAY).unwrap();
        assert_eq!(s.keep_from, waiting.keep_from);
    }

    #[test]
    fn a_restore_neither_asks_for_an_erase_nor_takes_one_back() {
        let mut here = on(Keep::default());
        here.erase = Some(erase(NOW + DAY));
        let mut theirs = on(Keep::default());
        theirs.erase = Some(erase(NOW - DAY));
        let s = Settings::restored(Some(&here), Some(&theirs), NOW).unwrap();
        assert_eq!(s.erase, here.erase, "the coming erase as it is here");
        let s = Settings::restored(Some(&on(Keep::default())), Some(&theirs), NOW).unwrap();
        assert_eq!(s.erase, None, "none here: none comes back");
        // A backup without chat: off, the coming erase kept.
        let s = Settings::restored(Some(&here), None, NOW).unwrap();
        assert_eq!((s.on, s.erase.clone()), (false, here.erase.clone()));
        assert_eq!(Settings::restored(None, None, NOW), None);
        assert_eq!(Settings::restored(Some(&on(Keep::default())), None, NOW), None);
        // A home that never turned chat on takes the backup's.
        let s = Settings::restored(None, Some(&on(Keep::default())), NOW).unwrap();
        assert!(s.on && s.erase.is_none());
    }
}
