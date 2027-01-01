//! What leaving does to chat (docs/contracts/api.md, "Chat kept in
//! HomeSM", "Erasing" and "Keeping").
//!
//! - **A person removed** (`DELETE /people/{id}`; in a building, their
//!   membership of the flat ended): they are out of every conversation at
//!   once, as the home's people are worked out again; in each home whose
//!   chat they leave that keeps a chat file, their pictures uploaded and not
//!   yet used go, and their messages stay under their name, which the file
//!   keeps for them (`meta` `gone:<person>`, [`names`]), or go as their own
//!   erasing does (`erase::start_mine`), with the home's that hold their
//!   words. The name and the erase's place in the file are written before
//!   the person is removed ([`ahead`]), so that a stop in between leaves
//!   the erase to go on at the next start. A person without a sign-in is
//!   shown gone too.
//! - **A home removed, or a flat moved out** ([`home`]): its chat goes
//!   whole, file, pictures and settings, as a fixed step; its topics end.
//!   `DELETE /installation/homes/{id}` is refused in that step while the
//!   home keeps a chat file ([`Kept::Refused`]; with the
//!   field `/chat`, [`keeps_chat`]); the end of a move away and a
//!   move-out take it ([`Kept::Taken`]). From that step to the removal's
//!   end, for `DELETE` and at the end of a move away alike, the home is
//!   marked as being removed ([`Removing`]), and chat is not turned on
//!   there meanwhile ([`being_removed`]).
//! - **A home moved away** is refused while it keeps a chat file
//!   (`moving/away.rs`): its chat is erased first.

use std::collections::BTreeMap;
use std::sync::Arc;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};

use crate::api::ApiError;
use crate::core::{Core, lock};

use super::members::{self, Want};

/// The names a chat file keeps of people no longer here, so that their
/// messages stay under their name: a home's 100 people many times over;
/// beyond, the one kept longest ago is let go (their messages then show
/// their id).
pub const MAX_GONE: i64 = 1_000;

/// What becomes of a removed person's messages (`chat_messages`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Messages {
    /// They stay under their name, marked "no longer here" (the default).
    Stay,
    /// They go, as the person's erasing of their own does.
    Go,
}

impl Messages {
    /// `chat_messages` as the query gives it: `stay` when left out.
    pub fn parse(v: Option<&str>) -> Result<Messages, ApiError> {
        match v {
            None | Some("stay") => Ok(Messages::Stay),
            Some("go") => Ok(Messages::Go),
            Some(_) => Err(ApiError::invalid("/chat_messages", "stay or go")),
        }
    }
}

/// The `meta` key of a person no longer here.
fn key(person: &str) -> String {
    format!("gone:{person}")
}

/// Keeps a person's name and colour in the file as they leave the home,
/// at `now`; the one kept longest ago goes beyond [`MAX_GONE`].
pub fn keep_name(conn: &Connection, person: &str, name: &str, colour: &str, now: i64) -> Result<(), String> {
    let e = |x: rusqlite::Error| x.to_string();
    conn.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
        params![
            key(person),
            json!({ "name": name, "colour": colour, "at": now }).to_string()
        ],
    )
    .map_err(e)?;
    let n: i64 = conn
        .query_row("SELECT count(*) FROM meta WHERE key LIKE 'gone:%'", [], |r| {
            r.get(0)
        })
        .map_err(e)?;
    if n > MAX_GONE {
        conn.execute(
            "DELETE FROM meta WHERE key IN (SELECT key FROM meta WHERE key LIKE 'gone:%'
               ORDER BY json_extract(value, '$.at'), key LIMIT ?1)",
            params![n - MAX_GONE],
        )
        .map_err(e)?;
    }
    Ok(())
}

/// The names the file keeps of these people who are no longer here, by id:
/// `{name, colour}`.
pub fn names<'a>(
    conn: &Connection,
    people: impl IntoIterator<Item = &'a str>,
) -> Result<BTreeMap<String, Json>, String> {
    let mut st = conn
        .prepare_cached("SELECT value FROM meta WHERE key = ?1")
        .map_err(|e| e.to_string())?;
    let mut out = BTreeMap::new();
    let mut asked = std::collections::BTreeSet::new();
    for p in people {
        if !asked.insert(p) {
            continue;
        }
        let v: Option<String> = st
            .query_row([key(p)], |r| r.get(0))
            .optional()
            .map_err(|e| e.to_string())?;
        if let Some(j) = v.and_then(|s| serde_json::from_str::<Json>(&s).ok()) {
            out.insert(p.to_owned(), j);
        }
    }
    Ok(out)
}

/// A writer as a page shows them when they are no longer here
/// (`ChatPerson` with `gone`): removed from the home, with the name the file
/// kept (their id where it kept none), or of the home without a sign-in
/// (or, in a building, no longer a member of the flat), with their name.
/// None for someone who is here.
pub fn writer(m: &crate::model::Model, home: &str, id: &str, kept: &BTreeMap<String, Json>) -> Option<Json> {
    match m.people.get(id) {
        Some(p) => {
            let here = p.user.is_some() && (!m.building.on || m.building.membership(home, id).is_some());
            (!here).then(
                || json!({ "id": id, "name": p.name, "colour": crate::presence::colour(p), "gone": true }),
            )
        }
        None => {
            let k = kept.get(id);
            let name = k.and_then(|x| x["name"].as_str()).unwrap_or(id);
            let colour = k.and_then(|x| x["colour"].as_str()).unwrap_or("slate");
            Some(json!({ "id": id, "name": name, "colour": colour, "gone": true }))
        }
    }
}

/// Before a person leaves the chat of `homes`, once the
/// removal's checks passed: in each of them that keeps a chat file, in one
/// step, the name and colour they have kept for what stays, and with
/// [`Messages::Go`] their erase kept as under way (`erase::keep_mine`),
/// nothing erased yet. A stop between this and [`person`] then leaves
/// their name on what stays and their erase to go on at the next start.
/// `now` is the clock the caller read. Each home's failure is only logged.
pub async fn ahead(
    core: &Arc<Core>,
    homes: &[String],
    person: &str,
    name: &str,
    colour: &str,
    messages: Messages,
    now: i64,
) {
    for home in homes {
        let (p, n, c) = (person.to_owned(), name.to_owned(), colour.to_owned());
        let done = members::on_file(core, home, Want::Existing, move |on| {
            let tx = on.file.conn.unchecked_transaction().map_err(|e| e.to_string())?;
            keep_name(&tx, &p, &n, &c, now)?;
            if messages == Messages::Go {
                super::erase::keep_mine(&tx, &p, now)?;
            }
            tx.commit().map_err(|e| e.to_string())?;
            Ok(Ok(()))
        })
        .await;
        if let Err(e) = done {
            tracing::warn!(
                "chat: what {home}'s chat keeps of {person} was not written before the removal: {}",
                e.message
            );
        }
        super::night::close_if_off(core, home).await;
    }
}

/// A person leaves the chat of `homes` (removed from the installation, or
/// their membership of a flat ended), as `messages` says, at `now`: in each
/// of them that keeps a chat file, their unused uploads go and their name is
/// kept with what stays; with [`Messages::Go`] their messages go as their
/// own erasing does, an operation of its own. Called once the removal is
/// done, with the name and colour they had, after [`ahead`]. Each home's
/// failure is only logged: the removal stands.
pub async fn person(
    core: &Arc<Core>,
    homes: &[String],
    person: &str,
    name: &str,
    colour: &str,
    messages: Messages,
    now: i64,
) {
    for home in homes {
        let (p, n, c) = (person.to_owned(), name.to_owned(), colour.to_owned());
        let folder = match super::pictures::folder(&core.cfg.data_dir, home) {
            Ok(f) => f,
            Err(e) => {
                tracing::warn!("chat: {e}");
                continue;
            }
        };
        let done = members::on_file(core, home, Want::Existing, move |on| {
            let conn = &on.file.conn;
            let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
            let unused: Vec<String> = {
                let mut st = tx
                    .prepare(
                        "SELECT id FROM picture WHERE by = ?1 AND conversation IS NULL AND kind = 'person'",
                    )
                    .map_err(|e| e.to_string())?;
                let rows = st.query_map([&p], |r| r.get(0)).map_err(|e| e.to_string())?;
                rows.collect::<rusqlite::Result<_>>().map_err(|e| e.to_string())?
            };
            tx.execute(
                "DELETE FROM picture WHERE by = ?1 AND conversation IS NULL AND kind = 'person'",
                [&p],
            )
            .map_err(|e| e.to_string())?;
            keep_name(&tx, &p, &n, &c, on.now)?;
            tx.commit().map_err(|e| e.to_string())?;
            super::pictures::unlink(&folder, &unused);
            Ok(Ok(()))
        })
        .await;
        match done {
            Ok(None) => continue,
            Ok(Some(())) => {}
            Err(e) => {
                tracing::warn!(
                    "chat: {person} left the chat of {home} without its last step: {}",
                    e.message
                );
                continue;
            }
        }
        if messages == Messages::Go
            && let Err(e) = super::erase::start_mine(core, home, person, now).await
        {
            tracing::warn!(
                "chat: the messages of {person} in {home} were not erased: {}",
                e.message
            );
        }
        super::night::close_if_off(core, home).await;
    }
}

/// The homes whose chat a person leaves when `DELETE /people/{id}` removes
/// them from `home`: in a building that flat, whose membership ends; in a
/// household every home, since they are removed from the installation.
pub fn homes_left(m: &crate::model::Model, home: &str) -> Vec<String> {
    if m.building.on {
        vec![home.to_owned()]
    } else {
        m.homes().into_iter().map(|h| h.id.clone()).collect()
    }
}

/// What removing a home does with a chat file it keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    /// `DELETE /installation/homes/{id}`: refused `409 conflict` in the
    /// writer's step that would take the chat, so that chat turned on after
    /// an earlier check never goes without its 7 days.
    Refused,
    /// The end of a move away, a flat's move-out: it goes with the home.
    Taken,
}

/// Why removing a home that keeps chat is refused.
pub const KEEPS_CHAT: &str = "this home keeps chat: erase its chat first (POST /chat/erase), which leaves its members 7 days to save theirs";

/// Removing a home that keeps chat refused: `409 conflict` with the field
/// `/chat`, so that the pages that remove a home say why.
pub fn keeps_chat() -> ApiError {
    let mut e = ApiError::conflict(KEEPS_CHAT);
    e.field = Some("/chat".to_owned());
    e
}

/// Why turning chat on in a home being removed is refused.
pub const BEING_REMOVED: &str = "this home is being removed: chat is not turned on in it";

/// A home marked as being removed while this lives, from the
/// removal's chat step to its end: turning its chat on meanwhile is refused
/// ([`being_removed`]). Dropped on every path, an error's and a request
/// given up included, it takes away the mark it set; a second removal of
/// the same home at once leaves the mark to the first.
pub struct Removing {
    core: Arc<Core>,
    home: String,
    marked: bool,
}

impl Removing {
    /// Marks a home as being removed. The marks are at most the
    /// installation's homes (`installation::MAX_HOMES`): only a home of the
    /// installation is marked, and each once.
    pub fn mark(core: &Arc<Core>, home: &str) -> Removing {
        let marked = {
            let mut m = lock(&core.model);
            m.is_home(home) && m.chat.removing.insert(home.to_owned())
        };
        Removing {
            core: core.clone(),
            home: home.to_owned(),
            marked,
        }
    }
}

impl Drop for Removing {
    fn drop(&mut self) {
        if self.marked {
            lock(&self.core.model).chat.removing.remove(&self.home);
        }
    }
}

/// Whether turning chat on in a home is refused as it is being removed:
/// it is marked so, or it is no home of the installation any
/// more, as its removal leaves it once the mark goes. Judged on the writer,
/// so that it holds in the order of the removal's own chat step.
pub fn being_removed(m: &crate::model::Model, home: &str) -> bool {
    m.chat.removing.contains(home) || !m.is_home(home)
}

/// A home removed, or a flat moved out: its chat goes whole as a fixed
/// step, its folder (file and pictures) and its settings, and what chat
/// holds of it in memory; its topics end. Whether it kept a chat file.
/// With [`Kept::Refused`] a chat file there refuses it in that same step of
/// the writer, and nothing of it goes.
pub async fn home(core: &Arc<Core>, home: &str, kept: Kept) -> Result<bool, ApiError> {
    // Memory first when the chat goes in any case: nothing makes the file
    // anew while it goes. A removal a chat file refuses leaves memory as it
    // is: there it goes in the writer's step that finds no file, in the
    // order the writer keeps, as turning chat on sets it.
    let had = kept == Kept::Taken && lock(&core.model).chat.homes.remove(home).is_some();
    let (h, c2) = (home.to_owned(), core.clone());
    let done = core
        .db
        .call(move |dbs| {
            let kept_file = dbs.chat_exists(&h);
            if kept_file && kept == Kept::Refused {
                return Ok(None);
            }
            let had = kept == Kept::Refused && lock(&c2.model).chat.homes.remove(&h).is_some();
            dbs.chat_close(&h);
            let dir = crate::db::chat_dir(&dbs.dir, &h)?;
            match std::fs::remove_dir_all(&dir) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("{}: {e}", dir.display())),
            }
            dbs.home
                .execute("DELETE FROM chat_home WHERE home = ?1", [&h])
                .map_err(|e| e.to_string())?;
            Ok(Some((kept_file, had)))
        })
        .await?;
    let Some((kept_file, had_then)) = done else {
        return Err(keeps_chat());
    };
    if had || had_then || kept_file {
        super::live::off(core, home);
        // Chat's one timer forgets the home.
        core.wake.notify_one();
    }
    Ok(kept_file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_keeps_the_names_of_people_no_longer_here_within_its_limit() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::db::CHAT_TABLES).unwrap();
        for i in 0..MAX_GONE + 2 {
            keep_name(&c, &format!("u_p{i}"), &format!("P{i}"), "teal", i).unwrap();
        }
        let n: i64 = c
            .query_row("SELECT count(*) FROM meta WHERE key LIKE 'gone:%'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(n, MAX_GONE);
        // The two kept longest ago went; the newest are there.
        let got = names(&c, ["u_p0", "u_p1", "u_p2", "u_p1001"]).unwrap();
        assert_eq!(got.keys().collect::<Vec<_>>(), ["u_p1001", "u_p2"]);
        assert_eq!(got["u_p2"]["name"], "P2");
        assert_eq!(got["u_p2"]["colour"], "teal");
        // Kept again, it is the newest.
        keep_name(&c, "u_p2", "Pat", "amber", 5_000).unwrap();
        assert_eq!(names(&c, ["u_p2"]).unwrap()["u_p2"]["name"], "Pat");
    }

    #[test]
    fn what_becomes_of_the_messages_is_stay_unless_go() {
        assert_eq!(Messages::parse(None).unwrap(), Messages::Stay);
        assert_eq!(Messages::parse(Some("stay")).unwrap(), Messages::Stay);
        assert_eq!(Messages::parse(Some("go")).unwrap(), Messages::Go);
        assert_eq!(Messages::parse(Some("both")).unwrap_err().code, "invalid");
    }
}
