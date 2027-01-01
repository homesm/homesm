//! Drafts of AI assistants (docs/contracts/mcp.md, "Drafts"): rules,
//! routines and scenes an assistant drafted through MCP for a person to
//! approve. A draft is an ordinary document in the engine and in `home.db`,
//! stored switched off, with a row in `automation_draft` that says which
//! connection drafted it, for whom and why. Until a person saves it in the
//! editor it does nothing: a rule stays off, a routine or a scene runs only
//! dry, and no document but another draft may use it. A person's save makes
//! it the person's document; deleting it ends it too.
//!
//! A draft is of the home its connection was made in, as every document is
//! of one home. The drafts are also kept in memory, at most
//! [`MAX_PER_CONNECTION`] per connection. Their lock is taken last: after the engine's and the model's,
//! and never while waiting for the database.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use homesm_base::time::{format_rfc3339, now_ms};
use homesm_rules::DocKind;
use rusqlite::params;
use serde_json::{Value as Json, json};

use crate::api::ApiError;
use crate::core::{Core, lock};
use crate::events::Topic;
use crate::mcp::Caller;

/// Drafts one connection may have at once.
pub const MAX_PER_CONNECTION: usize = 20;
/// A draft's document, as JSON.
pub const MAX_DOCUMENT: usize = 32 * 1024;
/// The line on why, in characters.
pub const MAX_WHY: usize = 200;

/// Who drafted a document, for whom, and why.
#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    /// The home whose document it is.
    pub home: String,
    pub kind: DocKind,
    pub id: String,
    /// The connection's token id (`t_…`).
    pub connection: String,
    /// The connection's name when it drafted or last changed the document.
    pub assistant: String,
    pub person: String,
    pub why: String,
    pub made: i64,
    pub changed: i64,
}

impl Draft {
    /// As the API's `AutomationEntry.state.draft`.
    pub fn json(&self) -> Json {
        json!({
            "connection": self.connection, "assistant": self.assistant, "person": self.person,
            "why": self.why, "made": format_rfc3339(self.made), "changed": format_rfc3339(self.changed),
        })
    }
}

/// A document: its home, type and id.
type Key = (String, DocKind, String);

fn key(home: &str, kind: DocKind, id: &str) -> Key {
    (home.to_owned(), kind, id.to_owned())
}

/// The drafts in memory, by home, type and id.
#[derive(Default)]
pub struct Drafts {
    map: Mutex<HashMap<Key, Draft>>,
}

fn drafts(core: &Core) -> std::sync::MutexGuard<'_, HashMap<Key, Draft>> {
    lock(&core.mcp.drafts.map)
}

/// Reads the drafts at start, after the documents. A row whose document is
/// gone is dropped.
pub async fn start(core: &Arc<Core>) {
    type Row = (String, String, String, String, String, String, String, i64, i64);
    let rows: Vec<Row> = core
        .db
        .call(|dbs| {
            let mut st = dbs
                .home
                .prepare("SELECT home, type, id, connection, assistant, person, why, made, changed FROM automation_draft")
                .map_err(|e| e.to_string())?;
            let rows = st
                .query_map([], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                        r.get(8)?,
                    ))
                })
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();
            Ok(rows)
        })
        .await
        .unwrap_or_else(|e| {
            tracing::warn!("drafts of AI assistants cannot be read: {e}");
            Vec::new()
        });
    let mut map = HashMap::new();
    let mut gone = Vec::new();
    for (home, t, id, connection, assistant, person, why, made, changed) in rows {
        let Some(kind) = DocKind::parse(&t) else { continue };
        if crate::automation::name_of(core, &home, kind.as_str(), &id).is_none() {
            gone.push((home, t, id));
            continue;
        }
        map.insert(
            key(&home, kind, &id),
            Draft {
                home,
                kind,
                id,
                connection,
                assistant,
                person,
                why,
                made,
                changed,
            },
        );
    }
    *drafts(core) = map;
    if !gone.is_empty() {
        core.db.post(move |dbs| {
            for (h, t, id) in gone {
                let _ = dbs.home.execute(
                    "DELETE FROM automation_draft WHERE home = ?1 AND type = ?2 AND id = ?3",
                    params![h, t, id],
                );
            }
        });
    }
}

/// The draft record of a home's document, while it is a draft.
pub fn get(core: &Core, home: &str, kind: DocKind, id: &str) -> Option<Draft> {
    drafts(core).get(&key(home, kind, id)).cloned()
}

/// Adds `draft` to a document's state while it is one.
pub fn mark(core: &Core, home: &str, kind: DocKind, id: &str, state: &mut Json) {
    if let Some(d) = get(core, home, kind, id)
        && let Some(o) = state.as_object_mut()
    {
        o.insert("draft".into(), d.json());
    }
}

/// A person saved the document, or it was deleted: it is no longer a draft.
pub fn forget(core: &Core, home: &str, kind: DocKind, id: &str) {
    if drafts(core).remove(&key(home, kind, id)).is_some() {
        let (h, t, id) = (home.to_owned(), kind.as_str().to_owned(), id.to_owned());
        core.db.post(move |dbs| {
            let _ = dbs.home.execute(
                "DELETE FROM automation_draft WHERE home = ?1 AND type = ?2 AND id = ?3",
                params![h, t, id],
            );
        });
    }
}

/// A removed home's drafts go with it (its rows go with its documents).
pub fn forget_home(core: &Core, home: &str) {
    drafts(core).retain(|(h, _, _), _| h != home);
}

/// A draft runs only dry.
pub fn refuse_run(core: &Core, home: &str, kind: DocKind, id: &str, dry: bool) -> Result<(), ApiError> {
    match get(core, home, kind, id) {
        Some(d) if !dry => Err(ApiError::conflict(format!(
            "the {} {id} is a draft of the AI assistant “{}”: it runs only dry until a person saves it in the editor",
            kind.as_str(),
            d.assistant
        ))),
        _ => Ok(()),
    }
}

/// The routines and scenes a document uses, each with its place as a JSON
/// Pointer: by `run_routine`, by `apply_scene`, and by a notification's
/// button that runs a routine.
pub fn uses(doc: &Json) -> Vec<(DocKind, String, String)> {
    fn walk(v: &Json, at: &mut String, out: &mut Vec<(DocKind, String, String)>) {
        match v {
            Json::Object(m) => {
                let found = match m.get("do").and_then(Json::as_str) {
                    Some("run_routine") => Some((DocKind::Routine, "routine")),
                    Some("apply_scene") => Some((DocKind::Scene, "scene")),
                    None if m.contains_key("label") => Some((DocKind::Routine, "routine")),
                    _ => None,
                };
                if let Some((kind, key)) = found
                    && let Some(id) = m.get(key).and_then(Json::as_str)
                {
                    out.push((kind, id.to_owned(), format!("{at}/{key}")));
                }
                for (k, x) in m {
                    let len = at.len();
                    at.push('/');
                    at.push_str(&k.replace('~', "~0").replace('/', "~1"));
                    walk(x, at, out);
                    at.truncate(len);
                }
            }
            Json::Array(a) => {
                for (i, x) in a.iter().enumerate() {
                    let len = at.len();
                    at.push_str(&format!("/{i}"));
                    walk(x, at, out);
                    at.truncate(len);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(doc, &mut String::new(), &mut out);
    out
}

/// Refuses a person's document that uses a draft other than itself, with a
/// problem at each place: a draft is approved before another document may
/// use it.
pub fn refuse_use(core: &Core, home: &str, doc: &Json, kind: DocKind, id: &str) -> Result<(), ApiError> {
    let found: Vec<(DocKind, String, String, String)> = {
        let m = drafts(core);
        uses(doc)
            .into_iter()
            .filter(|(k, i, _)| !(*k == kind && i == id))
            .filter_map(|(k, i, at)| {
                let who = m.get(&key(home, k, &i))?.assistant.clone();
                Some((k, i, at, who))
            })
            .collect()
    };
    if found.is_empty() {
        return Ok(());
    }
    let problems: Vec<Json> = found
        .into_iter()
        .map(|(k, i, at, who)| {
            let name = crate::automation::name_of(core, home, k.as_str(), &i).unwrap_or_else(|| i.clone());
            json!({
                "at": at, "code": "unknown_id",
                "message": format!("the {} “{name}” ({i}) is a draft of the AI assistant “{who}”: save it in the editor first", k.as_str()),
            })
        })
        .collect();
    Err(ApiError::problems(json!(problems)))
}

// ------------------------------------------------------------------ for the MCP server

/// The drafts of one connection, oldest first.
pub fn of_connection(core: &Core, conn: &str) -> Vec<Draft> {
    let mut v: Vec<Draft> = drafts(core)
        .values()
        .filter(|d| d.connection == conn)
        .cloned()
        .collect();
    v.sort_by(|a, b| a.made.cmp(&b.made).then(a.id.cmp(&b.id)));
    v
}

/// The draft of this connection with this type and id.
pub fn own(core: &Core, c: &Caller, kind: DocKind, id: &str) -> Result<Draft, ApiError> {
    let name = crate::automation::name_of(core, &c.home, kind.as_str(), id);
    match (get(core, &c.home, kind, id), name) {
        (Some(d), _) if d.connection == c.conn => Ok(d),
        (Some(d), Some(n)) => Err(ApiError::forbidden(format!(
            "“{n}” is a draft of another connection, “{}”",
            d.assistant
        ))),
        (None, Some(n)) => Err(ApiError::forbidden(format!(
            "“{n}” is not a draft: a person has saved it, and only a person changes it now"
        ))),
        _ => Err(ApiError::not_found(&format!("draft {} {id}", kind.as_str()))),
    }
}

/// One line, at most [`MAX_WHY`] characters.
pub fn clean_why(why: &str) -> Result<String, ApiError> {
    let why = why.split_whitespace().collect::<Vec<_>>().join(" ");
    if why.is_empty() || why.chars().count() > MAX_WHY {
        return Err(ApiError::invalid(
            "/why",
            "one line of 1 to 200 characters on what it does and why",
        ));
    }
    Ok(why)
}

/// The document of a draft, or of another document that names `kind` and
/// `id`: an id a stored document already names cannot be a draft's, so that
/// a person's document never comes to use one.
fn named_by(core: &Core, home: &str, kind: DocKind, id: &str) -> Option<(DocKind, String, String)> {
    let a = lock(&core.auto);
    let e = a.engine(home)?;
    for k in [DocKind::Rule, DocKind::Routine, DocKind::Scene, DocKind::Recipe] {
        for d in e.list(k) {
            if uses(&d.to_json())
                .iter()
                .any(|(uk, ui, _)| *uk == kind && ui == id)
            {
                return Some((k, d.id().to_owned(), d.name().to_owned()));
            }
        }
    }
    None
}

fn problems_json(p: &[homesm_rules::Problem]) -> Json {
    json!(
        p.iter()
            .map(|x| json!({ "at": x.at, "code": x.code.as_str(), "message": x.message }))
            .collect::<Vec<_>>()
    )
}

/// Checks and stores a draft for a connection: a new one, or one of its own
/// again (`replacing`). Answers the document with its state; a document that
/// fails the check is refused with every problem (`ApiError::problems`), and
/// nothing changes.
pub async fn put(
    core: &Arc<Core>,
    c: &Caller,
    mut doc: Json,
    why: Option<&str>,
    replacing: Option<DocKind>,
) -> Result<Json, ApiError> {
    let size = serde_json::to_string(&doc).map(|s| s.len()).unwrap_or(usize::MAX);
    if size > MAX_DOCUMENT {
        return Err(ApiError::invalid(
            "/document",
            format!(
                "a draft's document is at most 32 KiB; this one is {} KiB",
                size.div_ceil(1024)
            ),
        ));
    }
    let Some(obj) = doc.as_object_mut() else {
        return Err(ApiError::invalid("/document", "a document is a JSON object"));
    };
    let kind = match obj.get("type").and_then(Json::as_str).and_then(DocKind::parse) {
        Some(k @ (DocKind::Rule | DocKind::Routine | DocKind::Scene)) if obj["type"] == k.as_str() => k,
        _ => {
            return Err(ApiError::invalid(
                "/document/type",
                "a draft is a rule, a routine or a scene: \"type\" is rule, routine or scene (draft_page drafts a page)",
            ));
        }
    };
    if replacing.is_some_and(|r| r != kind) {
        return Err(ApiError::invalid(
            "/document/type",
            "a draft keeps its type: draft a new one for another type",
        ));
    }
    if kind == DocKind::Rule {
        obj.insert("enabled".into(), json!(false));
    }
    let Some(id) = obj.get("id").and_then(Json::as_str).map(str::to_owned) else {
        return Err(ApiError::invalid(
            "/document/id",
            "an id is needed: lower case letters, digits and _, starting with a letter",
        ));
    };
    let old = match replacing {
        Some(k) => Some(own(core, c, k, &id)?),
        None => None,
    };
    let why = match (why, &old) {
        (Some(w), _) => clean_why(w)?,
        (None, Some(o)) => o.why.clone(),
        (None, None) => {
            return Err(ApiError::invalid(
                "/why",
                "a line on what it does and why is needed",
            ));
        }
    };
    let home = c.home.clone();
    if old.is_none() {
        crate::automation::room_for_one(core)?;
        if let Some(n) = crate::automation::name_of(core, &home, kind.as_str(), &id) {
            return Err(ApiError::conflict(format!(
                "there is already a {} “{n}” with the id {id}: choose another id",
                kind.as_str()
            )));
        }
        if let Some((k, uid, uname)) = named_by(core, &home, kind, &id) {
            return Err(ApiError::conflict(format!(
                "the {} “{uname}” ({uid}) names a {} {id}: choose another id",
                k.as_str(),
                kind.as_str()
            )));
        }
        if of_connection(core, &c.conn).len() >= MAX_PER_CONNECTION {
            return Err(ApiError::new(
                axum::http::StatusCode::TOO_MANY_REQUESTS,
                "limit_reached",
                "this connection has 20 drafts, the most there may be: withdraw one, or ask the person to approve or delete some",
            ));
        }
    }
    // The editor's save-time check, its saver's one among it: a rule or
    // routine names only conversations the person it is drafted for is in
    // (docs/contracts/rules.md, "Only in conversations its saver is in").
    if matches!(kind, DocKind::Rule | DocKind::Routine) {
        let problems = crate::chat::rules::saver_problems(&lock(&core.model), &home, &c.person, &doc);
        if !problems.is_empty() {
            return Err(ApiError::problems(problems_json(&problems)));
        }
    }
    let fresh = old.is_none();
    // Checked, and from now on reading calendars, as the person it is
    // drafted for, whose document it is recorded as (rules.md, "Levels"):
    // approving it by switching it on keeps it theirs.
    let person = Some(c.person.clone());
    let stored = crate::automation::with_engine(core, &home, |e, h, now| {
        if fresh && e.get(kind, &id).is_some() {
            return Err(None);
        }
        e.put_as(doc, h, now, person).map_err(Some)
    })
    .map_err(|e| match e {
        None => ApiError::conflict(format!("there is already a {} with the id {id}", kind.as_str())),
        Some(p) => ApiError::problems(problems_json(&p)),
    })?;
    let text = serde_json::to_string(&stored).map_err(|e| ApiError::internal(e.to_string()))?;
    let now = now_ms();
    let draft = Draft {
        home: home.clone(),
        kind,
        id: id.clone(),
        connection: c.conn.clone(),
        assistant: c.conn_name.clone(),
        person: c.person.clone(),
        why,
        made: old.as_ref().map_or(now, |o| o.made),
        changed: now,
    };
    let (d, what) = (
        draft.clone(),
        format!(
            "{}.{}",
            kind.as_str(),
            if fresh { "drafted" } else { "draft_changed" }
        ),
    );
    core.db
        .call(move |dbs| {
            let t = d.kind.as_str();
            let before: Option<String> = dbs
                .home
                .query_row(
                    "SELECT document FROM automation WHERE home = ?1 AND type = ?2 AND id = ?3",
                    params![d.home, t, d.id],
                    |r| r.get(0),
                )
                .ok();
            dbs.home
                .execute(
                    "INSERT OR REPLACE INTO automation (home, type, id, document, changed, changed_by) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![d.home, t, d.id, text, d.changed, d.person],
                )
                .map_err(|e| e.to_string())?;
            dbs.home
                .execute(
                    "INSERT OR REPLACE INTO automation_draft (home, type, id, connection, assistant, person, why, made, changed)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    params![d.home, t, d.id, d.connection, d.assistant, d.person, d.why, d.made, d.changed],
                )
                .map_err(|e| e.to_string())?;
            crate::db::record_change(&dbs.home, Some(&d.person), &what, Some(&d.id), before.as_deref(), Some(&text))
        })
        .await
        .map_err(ApiError::internal)?;
    lock(&core.auto)
        .changed
        .insert(key(&home, kind, &id), (now, Some(c.person.clone())));
    drafts(core).insert(key(&home, kind, &id), draft);
    let e = crate::automation::entry_of(core, &home, kind.as_str(), &id)
        .ok_or_else(|| ApiError::internal("the draft vanished"))?;
    core.bus.send(
        Topic::Rules { home },
        json!([{ "type": kind.as_str(), "id": id, "saved": true, "state": e["state"] }]),
    );
    Ok(e)
}

/// Deletes one of a connection's drafts; refused while another document uses it.
pub async fn withdraw(core: &Arc<Core>, c: &Caller, kind: DocKind, id: &str) -> Result<Draft, ApiError> {
    let d = own(core, c, kind, id)?;
    let home = c.home.clone();
    let skips =
        crate::automation::with_engine(core, &home, |e, _, _| e.remove(kind, id)).map_err(|users| {
            ApiError::conflict(format!(
                "{} uses it: withdraw or change that first",
                users.join(", ")
            ))
        })?;
    if skips {
        crate::automation::forget_skips(core, &home, id).await;
    }
    let (t, id2, by, h2) = (
        kind.as_str().to_owned(),
        id.to_owned(),
        c.person.clone(),
        home.clone(),
    );
    core.db
        .call(move |dbs| {
            let before: Option<String> = dbs
                .home
                .query_row(
                    "SELECT document FROM automation WHERE home = ?1 AND type = ?2 AND id = ?3",
                    params![h2, t, id2],
                    |r| r.get(0),
                )
                .ok();
            dbs.home
                .execute(
                    "DELETE FROM automation WHERE home = ?1 AND type = ?2 AND id = ?3",
                    params![h2, t, id2],
                )
                .map_err(|e| e.to_string())?;
            dbs.home
                .execute(
                    "DELETE FROM automation_draft WHERE home = ?1 AND type = ?2 AND id = ?3",
                    params![h2, t, id2],
                )
                .map_err(|e| e.to_string())?;
            crate::db::record_change(
                &dbs.home,
                Some(&by),
                &format!("{t}.withdrawn"),
                Some(&id2),
                before.as_deref(),
                None,
            )
        })
        .await
        .map_err(ApiError::internal)?;
    lock(&core.auto).changed.remove(&key(&home, kind, id));
    drafts(core).remove(&key(&home, kind, id));
    core.bus.send(
        Topic::Rules { home },
        json!([{ "type": kind.as_str(), "id": id, "removed": true }]),
    );
    Ok(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_what_a_document_uses() {
        let doc = json!({
            "then": [
                { "id": "a", "do": "run_routine", "routine": "good_night" },
                { "id": "b", "do": "if", "branches": [{ "when": { "bool": true }, "then": [
                    { "id": "c", "do": "apply_scene", "scene": "evening" },
                ] }] },
                { "id": "d", "do": "notify", "to": "everyone", "message": [{ "text": "?" }],
                  "actions": [{ "label": "Off", "routine": "lights_off" }, { "label": "No", "answer": "no" }] },
            ],
        });
        let mut found = uses(&doc);
        found.sort();
        assert_eq!(
            found,
            vec![
                (DocKind::Routine, "good_night".into(), "/then/0/routine".into()),
                (
                    DocKind::Routine,
                    "lights_off".into(),
                    "/then/2/actions/0/routine".into()
                ),
                (
                    DocKind::Scene,
                    "evening".into(),
                    "/then/1/branches/0/then/0/scene".into()
                ),
            ]
        );
    }

    #[test]
    fn why_is_one_line() {
        assert_eq!(
            clean_why("  Turns the\nhall light on ").unwrap(),
            "Turns the hall light on"
        );
        assert!(clean_why(" \n ").is_err());
        assert!(clean_why(&"x".repeat(201)).is_err());
        assert!(clean_why(&"x".repeat(200)).is_ok());
    }
}
