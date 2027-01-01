//! What turning chat on writes (docs/contracts/api.md, "Chat kept in
//! HomeSM"): the home's chat file with its folder and `pictures/`, and in a
//! new file Family, whose members are the home and everyone who lives here
//! (`residents`), with its first line, `welcome`, a line of the system's
//! own by the home, which each reader's page says in their language and
//! which alerts nobody. Which people `residents` brings in, and their
//! starts, are worked out by the conversations' members when the file is
//! opened, as for every change of people.

use rusqlite::{Connection, params};

use crate::db::{ChatOpen, Dbs};

use super::ids;

/// Family's kind (`ChatConversation.kind`).
pub const KIND: &str = "home";

/// On the writer: a home's chat file, opened, made with Family when it is
/// not there or holds no Family; its epoch.
pub fn open(dbs: &mut Dbs, home: &str, now: i64) -> Result<String, String> {
    let f = dbs
        .chat(home, ChatOpen::Make, now)?
        .ok_or_else(|| format!("chat: the file of {home} was not made"))?;
    // Asked before every step of chat: prepared once.
    let has: bool = crate::db::row_cached(
        &f.conn,
        "SELECT EXISTS (SELECT 1 FROM conversation WHERE kind = ?1)",
        [KIND],
        |r| r.get(0),
    )
    .map_err(|e| e.to_string())?;
    if !has {
        make(&f.conn, now)?;
    }
    Ok(f.epoch.clone())
}

/// Family in a chat file, in one step: the conversation, its members the
/// home and `residents`, and the line `welcome` at place 1; its id.
pub fn make(conn: &Connection, now: i64) -> Result<String, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let cv = ids::conversation();
    let tx = conn.unchecked_transaction().map_err(e)?;
    tx.execute(
        "INSERT INTO conversation (id, kind, scope, made) VALUES (?1, ?2, 'home', ?3)",
        params![cv, KIND, now],
    )
    .map_err(e)?;
    for kind in ["home", "residents"] {
        tx.execute(
            "INSERT INTO member (conversation, kind, id, role, since) VALUES (?1, ?2, ?2, 'member', ?3)",
            params![cv, kind, now],
        )
        .map_err(e)?;
    }
    tx.execute(
        "INSERT INTO message (conversation, place, id, rev, wording, at, kind, author_kind, system)
         VALUES (?1, 1, ?2, 1, 1, ?3, 'system', 'home', ?4)",
        params![cv, ids::message(1), now, r#"{"event":"welcome"}"#],
    )
    .map_err(e)?;
    tx.commit().map_err(e)?;
    Ok(cv)
}
