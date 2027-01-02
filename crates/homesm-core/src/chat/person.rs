//! A person's own chat settings (`ChatPersonSettings`, docs/contracts/
//! api.md, "Chat kept in HomeSM", "A person's own chat settings"):
//! whether they show others when they are writing and what they have
//! read (`show_marks`), how their conversations are drawn (`view`), the
//! outside channel mentions and direct messages are told to (`channel`),
//! and, to read, who last set their password or turned off their second
//! step when someone else did (`reset`), until they acknowledge it.
//!
//! The person's alone: no administrator reads or changes them, and they are
//! answered while chat is off too. Kept as the person's document in
//! `chat_person` of `home.db`, a row only once they changed one, and held
//! in memory (`Chat::people`) for every answer that shows marks.

use axum::extract::State;
use homesm_base::time::{format_rfc3339, parse_rfc3339};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Body, Principal, R, St, ok};
use crate::core::{Core, lock};
use crate::groups::some_or_null;
use crate::model::Model;

use super::gate;
use super::route::{Path, Route, route};

/// The format of a person's document in `chat_person`.
pub const FORMAT: u32 = 1;
/// The view a person may choose instead: each message a row across the
/// page. Kept in their row and answered once they chose it.
pub const STANDARD: &str = "standard";
/// The view a person has until they choose: each message as wide as its
/// words. Kept in their row once they chose it, so that a later change of
/// the default never takes their choice away; left out of the answer.
pub const BUBBLES: &str = "bubbles";

/// What `reset` reads in the record of changes: a password set and the
/// second step turned off, by someone else.
pub const PASSWORD_SET: &str = "person.password_set";
pub const SECOND_STEP_OFF: &str = "person.second_step_off";

/// An outside channel: a device part with the capability `messaging`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Channel {
    pub device: String,
    pub part: String,
}

fn yes() -> bool {
    true
}
fn is_yes(b: &bool) -> bool {
    *b
}
fn one() -> u32 {
    FORMAT
}

/// A person's own chat settings as their row keeps them; what nobody
/// changed is left out of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Own {
    #[serde(default = "one")]
    pub format: u32,
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    pub show_marks: bool,
    /// The view they chose, [`STANDARD`] or [`BUBBLES`], as they chose it;
    /// left out until they choose, which reads as Bubbles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<Channel>,
    /// The `at` of the notice in `reset` the person acknowledged, ms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_seen: Option<i64>,
    /// The notice that someone else set their password or turned off their
    /// second step, copied here when it was recorded and kept until they
    /// acknowledge it, however the record of changes is trimmed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset: Option<Kept>,
}

/// A notice of `reset` as a person's row keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Kept {
    /// `password` or `second_step`.
    pub what: String,
    pub by: String,
    pub at: i64,
}

impl Default for Own {
    fn default() -> Self {
        Own {
            format: FORMAT,
            show_marks: true,
            view: None,
            channel: None,
            reset_seen: None,
            reset: None,
        }
    }
}

/// Everyone's rows of `chat_person`, read at start.
pub fn load(home: &Connection) -> Result<std::collections::BTreeMap<String, Own>, String> {
    let mut st = home
        .prepare("SELECT person, doc FROM chat_person")
        .map_err(|e| e.to_string())?;
    let rows: Vec<(String, String)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(|e| e.to_string())?
        .flatten()
        .collect();
    let mut out = std::collections::BTreeMap::new();
    for (p, doc) in rows {
        match serde_json::from_str::<Own>(&doc) {
            Ok(o) => {
                out.insert(p, o);
            }
            Err(e) => tracing::warn!("chat: the own settings of {p} are not read: {e}"),
        }
    }
    Ok(out)
}

/// Whether a person shows others when they are writing and what they have
/// read: on unless they turned it off.
pub fn shows_marks(m: &Model, person: &str) -> bool {
    m.chat.people.get(person).is_none_or(|o| o.show_marks)
}

/// The notice `reset`: who else last set the person's password or turned off
/// their second step, and when, from the record of changes; what it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reset {
    pub what: &'static str,
    pub by: String,
    pub at: i64,
}

/// The newest change of the record that set a person's password or turned
/// off their second step by someone else.
pub fn reset_of(home: &Connection, person: &str) -> Result<Option<Reset>, String> {
    home.query_row(
        "SELECT what, by, at FROM change WHERE subject = ?1 AND what IN (?2, ?3)
           AND by IS NOT NULL AND by <> ?1 ORDER BY id DESC LIMIT 1",
        params![person, PASSWORD_SET, SECOND_STEP_OFF],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        },
    )
    .optional()
    .map(|x| {
        x.map(|(what, by, at)| Reset {
            what: if what == PASSWORD_SET {
                "password"
            } else {
                "second_step"
            },
            by,
            at,
        })
    })
    .map_err(|e| e.to_string())
}

/// The notice `reset` a person is answered: the newer of the one kept in
/// their row and the record of changes' newest, while they have not
/// acknowledged it.
pub fn notice(o: &Own, recorded: Option<&Reset>) -> Option<Reset> {
    let kept = o.reset.as_ref().map(|k| Reset {
        what: if k.what == "password" {
            "password"
        } else {
            "second_step"
        },
        by: k.by.clone(),
        at: k.at,
    });
    [kept, recorded.cloned()]
        .into_iter()
        .flatten()
        .filter(|r| o.reset_seen.is_none_or(|s| r.at > s))
        .max_by_key(|r| r.at)
}

/// Someone else set a person's password or turned off their second step,
/// and it was just recorded (`record_change`): on the writer, the notice is
/// copied into the person's own settings and kept until they acknowledge
/// it. Only while chat is on in a home of the installation: nothing of
/// chat's own is written while it is off, and the record of changes
/// still answers it then.
pub fn keep_reset(
    home: &Connection,
    model: &std::sync::Mutex<Model>,
    person: &str,
    by: &str,
) -> Result<(), String> {
    if by == person {
        return Ok(());
    }
    let mut o = {
        let m = lock(model);
        if !m.chat.homes.values().any(|h| h.settings.on) {
            return Ok(());
        }
        m.chat.people.get(person).cloned().unwrap_or_default()
    };
    let Some(r) = reset_of(home, person)? else {
        return Ok(());
    };
    o.reset = Some(Kept {
        what: r.what.to_owned(),
        by: r.by,
        at: r.at,
    });
    o.format = FORMAT;
    let doc = serde_json::to_string(&o).map_err(|e| e.to_string())?;
    home.execute(
        "INSERT OR REPLACE INTO chat_person (person, doc) VALUES (?1, ?2)",
        params![person, doc],
    )
    .map_err(|e| e.to_string())?;
    lock(model).chat.people.insert(person.to_owned(), o);
    Ok(())
}

/// The settings as the API answers them (`ChatPersonSettings`); `reset`
/// only while the person has not acknowledged it.
pub fn answer(m: &Model, o: &Own, reset: Option<&Reset>) -> Json {
    let mut v = json!({ "show_marks": o.show_marks });
    if let Some(view) = o.view.as_deref().filter(|x| *x != BUBBLES) {
        v["view"] = json!(view);
    }
    if let Some(c) = &o.channel {
        v["channel"] = json!({ "device": c.device, "part": c.part });
    }
    if let Some(r) = notice(o, reset) {
        let mut x = json!({ "what": r.what, "by": r.by, "at": format_rfc3339(r.at) });
        if let Some(p) = m.people.get(&r.by) {
            x["by_name"] = json!(p.name);
        }
        v["reset"] = x;
    }
    v
}

/// This concern's routes (chat/route.rs).
pub const ROUTES: &[Route] = &[
    route!(Get, "/people/{id}/chat", get_own),
    route!(Patch, "/people/{id}/chat", patch_own),
];

/// The settings are the person's alone, on their own session: no
/// administrator and no token reads or changes them. Not in a demo without
/// chat.
fn whose(core: &Core, p: &Principal, id: &str) -> Result<(), ApiError> {
    gate::session(p)?;
    if core.demo_without_chat() {
        return Err(ApiError::chat_off());
    }
    if p.person != id {
        return Err(ApiError::forbidden("a person's chat settings are theirs alone"));
    }
    if !lock(&core.model).people.contains_key(id) {
        return Err(ApiError::not_found("person"));
    }
    Ok(())
}

async fn get_own(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    whose(&core, &p, &id)?;
    let id2 = id.clone();
    let reset = core.db.call(move |dbs| reset_of(&dbs.home, &id2)).await?;
    let m = lock(&core.model);
    let o = m.chat.people.get(&id).cloned().unwrap_or_default();
    ok(answer(&m, &o, reset.as_ref()))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    #[serde(default)]
    show_marks: Option<bool>,
    #[serde(default)]
    view: Option<String>,
    #[serde(default, deserialize_with = "some_or_null")]
    channel: Option<Option<Channel>>,
    #[serde(default)]
    reset_seen: Option<String>,
}

async fn patch_own(State(core): St, Auth(p): Auth, Path(id): Path<String>, Body(b): Body<Change>) -> R {
    whose(&core, &p, &id)?;
    if let Some(v) = &b.view
        && v != STANDARD
        && v != BUBBLES
    {
        return Err(ApiError::invalid("/view", "standard or bubbles"));
    }
    let seen = match &b.reset_seen {
        Some(t) => Some(parse_rfc3339(t).ok_or_else(|| ApiError::invalid("/reset_seen", "an instant"))?),
        None => None,
    };
    if let Some(Some(c)) = &b.channel
        && !crate::messaging::channels_of(&core, &id)
            .iter()
            .any(|(d, part)| *d == c.device && *part == c.part)
    {
        return Err(ApiError::invalid(
            "/channel",
            "one of your outside channels (/people/{id}/channels)",
        ));
    }
    let (core2, id2) = (core.clone(), id.clone());
    let (own, reset) = core
        .db
        .call(move |dbs| {
            // The row as the writer has it, changed, written, and held in
            // memory in the writer's order.
            let mut o = lock(&core2.model)
                .chat
                .people
                .get(&id2)
                .cloned()
                .unwrap_or_default();
            if let Some(x) = b.show_marks {
                o.show_marks = x;
            }
            if let Some(v) = &b.view {
                o.view = Some(v.clone());
            }
            if let Some(c) = &b.channel {
                o.channel = c.clone();
            }
            if let Some(s) = seen {
                o.reset_seen = Some(o.reset_seen.map_or(s, |was| was.max(s)));
            }
            // A kept notice acknowledged goes.
            if o.reset
                .as_ref()
                .is_some_and(|k| o.reset_seen.is_some_and(|s| s >= k.at))
            {
                o.reset = None;
            }
            o.format = FORMAT;
            let doc = serde_json::to_string(&o).map_err(|e| e.to_string())?;
            dbs.home
                .execute(
                    "INSERT OR REPLACE INTO chat_person (person, doc) VALUES (?1, ?2)",
                    params![id2, doc],
                )
                .map_err(|e| e.to_string())?;
            lock(&core2.model).chat.people.insert(id2.clone(), o.clone());
            Ok((o, reset_of(&dbs.home, &id2)?))
        })
        .await?;
    let m = lock(&core.model);
    ok(answer(&m, &own, reset.as_ref()))
}
