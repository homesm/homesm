//! Commands of one's own in a chat (docs/modules/messages.md, "Commands of
//! one's own"): a person gives a word of their own, such as `lights_off`, to
//! one of their routines in one of their channels whose service takes
//! commands (a Telegram chat); `/lights_off` in that chat then runs the
//! routine as that person would by hand, with their rights, and the chat
//! is told it started, or why not. `/help` lists the chat's commands.
//! `/buy` and `/list` are every chat's, for the home's lists
//! (`crate::lists::out`).
//!
//! The commands are kept in `home.db` (`channel_command`), by channel and
//! word, each with its person and routine; they are read when a command
//! comes, which is rare.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use homesm_base::time::now_ms;
use homesm_base::{Cause, CauseBy, Data};
use homesm_rules::DocKind;
use homesm_words::{Key, fill, key, text};
use rusqlite::params;
use serde::Deserialize;
use serde_json::{Map, Value as Json, json};

use crate::api::{ApiError, Auth, Body, Principal};
use crate::commands::Who;
use crate::core::{Core, lock};
use crate::model::Right;

/// Commands of one person.
pub const MAX_COMMANDS: usize = 20;
/// The words a service keeps for itself, and those of the lists.
const KEPT: &[&str] = &["start", "help", "settings", "buy", "list", "today"];
/// The feature of a channel that takes commands.
pub const FEATURE: &str = "commands";

fn is_word(s: &str) -> bool {
    (1..=32).contains(&s.len())
        && s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Whether a device's part `main` takes commands.
fn takes_commands(core: &Core, device: &str) -> bool {
    let m = lock(&core.model);
    m.devices
        .get(device)
        .and_then(|d| d.part_capability("main", crate::messaging::CAPABILITY))
        .is_some_and(|pc| pc.features.iter().any(|f| f == FEATURE))
}

/// The chat is told, as a message from the channel's own part.
async fn tell(core: &Arc<Core>, device: &str, person: Option<&str>, text: String) {
    let mut args = Map::new();
    args.insert("text".into(), json!(text));
    let home = core.home_of_device(device);
    let cause = Cause {
        by: if person.is_some() {
            CauseBy::Person
        } else {
            CauseBy::System
        },
        id: person.map(str::to_owned),
        parent: None,
    };
    if let Err(e) = crate::commands::command(
        core,
        &Who::home(&home),
        device,
        "main",
        crate::messaging::CAPABILITY,
        "send",
        &args,
        60_000,
        cause,
        None,
    )
    .await
    {
        tracing::info!("{device}: the answer to a command did not go: {}", e.message);
    }
}

/// A channel's commands: (word, person, routine), in the order of the words.
async fn of_channel(core: &Core, device: &str) -> Vec<(String, String, String)> {
    let d = device.to_owned();
    core.db
        .call(move |dbs| {
            let mut st = dbs
                .home
                .prepare(
                    "SELECT command, person, routine FROM channel_command WHERE device = ?1 ORDER BY command",
                )
                .map_err(|e| e.to_string())?;
            let rows = st
                .query_map(params![d], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();
            Ok(rows)
        })
        .await
        .unwrap_or_default()
}

/// An event of a channel: a command in its chat.
pub fn on_event(
    core: &Arc<Core>,
    device: &str,
    part: &str,
    capability: &str,
    event: &str,
    data: &BTreeMap<String, Data>,
) {
    if capability != crate::messaging::CAPABILITY || event != "command" || part != "main" {
        return;
    }
    let word = data
        .get("text")
        .and_then(Data::as_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let args = data
        .get("args")
        .and_then(Data::as_str)
        .unwrap_or_default()
        .to_owned();
    let (core, device) = (core.clone(), device.to_owned());
    tokio::spawn(async move { run(&core, &device, &word, &args).await });
}

async fn run(core: &Arc<Core>, device: &str, word: &str, args: &str) {
    // The home's lists: "/buy milk 2 l", "/list".
    if crate::lists::out::CHAT_WORDS.contains(&word) {
        let (person, text) = crate::lists::out::chat(core, device, word, args).await;
        return tell(core, device, person.as_deref(), text).await;
    }
    // Today's events in the calendars, at the chat's level.
    if word == crate::calendar_rules::TODAY {
        let (person, text) = crate::calendar_rules::today_chat(core, device).await;
        return tell(core, device, person.as_deref(), text).await;
    }
    let list = of_channel(core, device).await;
    let names = || {
        crate::lists::out::CHAT_WORDS
            .iter()
            .chain(std::iter::once(&crate::calendar_rules::TODAY))
            .map(|w| format!("/{w}"))
            .chain(list.iter().map(|(w, _, _)| format!("/{w}")))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let home = core.home_of_device(device);
    let lang = {
        let people = crate::lists::out::chat_people(core, device, &home);
        let one = match people.as_slice() {
            [(id, _)] => Some(id.as_str()),
            _ => None,
        };
        crate::lists::words::language_of_chat(core, one)
    };
    let command = format!("/{word}");
    let say = |key: Key, pairs: &[(&str, &str)]| fill(text(&lang, key), pairs);
    if word == "help" || !list.iter().any(|(w, _, _)| w == word) {
        let text = match (word == "help", list.is_empty()) {
            (_, true) => say(key!("commands.help_none"), &[("commands", &names())]),
            (true, false) => say(key!("commands.help"), &[("commands", &names())]),
            (false, false) => say(
                key!("commands.unknown"),
                &[("command", &command), ("commands", &names())],
            ),
        };
        return tell(core, device, None, text).await;
    }
    let Some((_, person, routine)) = list.into_iter().find(|(w, _, _)| w == word) else {
        return;
    };
    // The person's, still: their channel, their rights now, their hours.
    let why_not: Option<String> = {
        let not_run = |key: Key, name: &str| Some(say(key, &[("command", &command), ("name", name)]));
        let m = lock(&core.model);
        match m.people.get(&person) {
            None => not_run(key!("commands.not_run_person"), ""),
            Some(p) => {
                let tz = m.tz_of(&home);
                if !lock(&core.channels).of(&person).iter().any(|(d, _)| d == device) {
                    not_run(key!("commands.not_run_channel"), &p.name)
                } else if p.rights.widest() < Right::Control {
                    not_run(key!("commands.not_run_right"), &p.name)
                } else if p.rights.valid.as_ref().is_some_and(|v| !v.open_at(tz, now_ms())) {
                    not_run(key!("commands.not_run_hours"), &p.name)
                } else {
                    None
                }
            }
        }
    };
    if let Some(why) = why_not {
        return tell(core, device, None, why).await;
    }
    let cause = Cause {
        by: CauseBy::Person,
        id: Some(person.clone()),
        parent: None,
    };
    let name = lock(&core.auto)
        .get(&home, DocKind::Routine, &routine)
        .map(|d| d.name().to_owned());
    let text = match (
        name,
        crate::automation::try_for(
            core,
            &home,
            "routine",
            &routine,
            None,
            false,
            cause,
            None,
            &[],
            &[],
        ),
    ) {
        (Some(n), Ok(_)) => say(key!("commands.started"), &[("name", &n)]),
        (Some(n), Err(e)) => say(key!("commands.not_started"), &[("name", &n), ("why", &e.message)]),
        (None, _) => say(key!("commands.not_run_routine"), &[("command", &command)]),
    };
    tell(core, device, Some(&person), text).await;
}

// ------------------------------------------------------------------ the API

pub fn routes() -> Router<Arc<Core>> {
    Router::new().route("/people/{id}/commands", get(commands_get).put(commands_put))
}

fn may(p: &Principal, person: &str) -> Result<(), ApiError> {
    if p.person == person || p.is_admin() {
        Ok(())
    } else {
        Err(ApiError::forbidden("you may give only your own commands"))
    }
}

async fn of_person(core: &Core, person: &str) -> Result<Vec<Json>, ApiError> {
    let id = person.to_owned();
    let rows: Vec<(String, String, String)> = core
        .db
        .call(move |dbs| {
            let mut st = dbs
                .home
                .prepare("SELECT device, command, routine FROM channel_command WHERE person = ?1 ORDER BY device, command")
                .map_err(|e| e.to_string())?;
            let rows = st
                .query_map(params![id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();
            Ok(rows)
        })
        .await
        .map_err(ApiError::internal)?;
    Ok(rows
        .into_iter()
        .map(|(device, command, routine)| json!({ "device": device, "command": command, "routine": routine }))
        .collect())
}

async fn commands_get(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    may(&p, &id)?;
    if !lock(&core.model).people.contains_key(&id) {
        return Err(ApiError::not_found("person"));
    }
    Ok(axum::Json(json!({ "commands": of_person(&core, &id).await? })).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommandIn {
    device: String,
    command: String,
    routine: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommandsBody {
    commands: Vec<CommandIn>,
}

async fn commands_put(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<CommandsBody>,
) -> Result<Response, ApiError> {
    may(&p, &id)?;
    if !lock(&core.model).people.contains_key(&id) {
        return Err(ApiError::not_found("person"));
    }
    if b.commands.len() > MAX_COMMANDS {
        return Err(ApiError::invalid("/commands", format!("at most {MAX_COMMANDS}")));
    }
    let channels = lock(&core.channels).of(&id);
    let mut rows = Vec::new();
    for (i, c) in b.commands.iter().enumerate() {
        let at = format!("/commands/{i}");
        let word = c.command.trim_start_matches('/').to_ascii_lowercase();
        if !is_word(&word) || KEPT.contains(&word.as_str()) {
            return Err(ApiError::invalid(
                format!("{at}/command"),
                "a word of lower-case letters, digits and _, 1 to 32, not start, help, settings, buy or list",
            ));
        }
        if !channels.iter().any(|(d, _)| *d == c.device) || !takes_commands(&core, &c.device) {
            return Err(ApiError::invalid(
                format!("{at}/device"),
                "one of the person's channels that takes commands (a Telegram chat)",
            ));
        }
        let home = core.home_of_device(&c.device);
        if lock(&core.auto)
            .get(&home, DocKind::Routine, &c.routine)
            .is_none()
        {
            return Err(ApiError::invalid(
                format!("{at}/routine"),
                "no such routine in the chat's home",
            ));
        }
        if rows
            .iter()
            .any(|(d, w, _): &(String, String, String)| *d == c.device && *w == word)
        {
            return Err(ApiError::invalid(
                format!("{at}/command"),
                "given twice in the same chat",
            ));
        }
        rows.push((c.device.clone(), word, c.routine.clone()));
    }
    let (person, list) = (id.clone(), rows.clone());
    core.db
        .call(move |dbs| {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            // Another person's command of the same word in the same chat stays theirs.
            for (d, w, _) in &list {
                let theirs: Option<String> = tx
                    .query_row(
                        "SELECT person FROM channel_command WHERE device = ?1 AND command = ?2 AND person <> ?3",
                        params![d, w, person],
                        |r| r.get(0),
                    )
                    .ok();
                if theirs.is_some() {
                    return Err(format!("conflict: /{w} is another person's command in that chat"));
                }
            }
            tx.execute("DELETE FROM channel_command WHERE person = ?1", params![person])
                .map_err(|e| e.to_string())?;
            for (d, w, r) in &list {
                tx.execute(
                    "INSERT INTO channel_command (device, command, person, routine) VALUES (?1, ?2, ?3, ?4)",
                    params![d, w, person, r],
                )
                .map_err(|e| e.to_string())?;
            }
            tx.commit().map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| {
            if let Some(m) = e.strip_prefix("conflict: ") {
                ApiError::conflict(m.to_owned())
            } else {
                ApiError::internal(e)
            }
        })?;
    Ok(axum::Json(json!({ "commands": of_person(&core, &id).await? })).into_response())
}

#[cfg(test)]
mod tests;
