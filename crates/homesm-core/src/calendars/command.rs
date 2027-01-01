//! The capability `calendar`'s commands on a calendar kept in HomeSM
//! (capabilities.md): `add_event` (with `duration`, and "find or add" with
//! `unique`), `remove_event` by its title (with `starts`, the occurrence
//! that begins then; else the next of that title not yet over) or, with
//! `event`, by its id, its title then ignored, and `change_event`. A rule's
//! write records the rule and its run as the event's origin (the
//! command's `cause`); `copy_of` comes from the core alone. The command
//! ends `confirmed` with what it did, in words that carry no title.

use std::collections::BTreeMap;
use std::sync::Arc;

use homesm_base::{Cause, CauseBy, Data};
use homesm_protocol as proto;
use serde_json::{Value as Json, json};

use super::edit::{self, Change, Scope, Writer};
use crate::api::ApiError;
use crate::calendar::Viewer;
use crate::commands::Who;
use crate::core::{Core, lock};
use crate::events::Topic;
use crate::ops::Op;

fn text<'a>(args: &'a BTreeMap<String, Data>, k: &str) -> Option<&'a str> {
    args.get(k).and_then(Data::as_str)
}

/// A command to a calendar kept in HomeSM.
#[allow(clippy::too_many_arguments)]
pub async fn command(
    core: &Arc<Core>,
    who: &Who,
    device: &str,
    part: &str,
    capability: &str,
    command: &str,
    args: BTreeMap<String, Data>,
    cause: Cause,
) -> Result<Json, ApiError> {
    if capability != super::CAP || !matches!(command, "add_event" | "remove_event" | "change_event") {
        return Err(ApiError::unsupported(format!(
            "a calendar kept in HomeSM has no command {capability}.{command}"
        )));
    }
    if args.contains_key("copy_of") {
        return Err(ApiError::forbidden("only the core asks for a copy"));
    }
    // Whose eyes the command reads the calendar with (api.md, "Owners,
    // levels and rights"): the person's; a rule's (routine's, scene's)
    // saver's; for a rule nobody saved nobody's, which sees home calendars
    // at what they give everyone and personal ones not at all. The core's
    // own writes (an Also in copy, an undo) read it whole.
    let home = lock(&core.model)
        .device_home(device)
        .unwrap_or_default()
        .to_owned();
    let viewer: Option<Viewer> = match (&who.person, cause.by) {
        (Some(p), _) => Some(Viewer::of(&lock(&core.model), &home, p)),
        (None, CauseBy::Person) => Some(match cause.id.as_deref() {
            Some(p) => Viewer::of(&lock(&core.model), &home, p),
            None => Viewer::nobody(),
        }),
        (None, _) => match crate::automation::owner_of(core, &home, &cause) {
            Ok(Some(saver)) => Some(Viewer::of(&lock(&core.model), &home, &saver)),
            Ok(None) => None,
            Err(_) => Some(Viewer::nobody()),
        },
    };
    // One who sees the calendar below full may not write to it.
    if let Some(v) = &viewer {
        let full = lock(&core.model)
            .calendars
            .get(device)
            .is_none_or(|s| s.level(v.person.as_deref(), &v.groups) == crate::calendar::Level::Full);
        if !full {
            return Err(ApiError::forbidden("you see this calendar below full"));
        }
    }
    // An event they see below full is never changed (a private event of
    // someone else's): by its id refused, by its title not matched.
    let sees_whole = |event: &str| {
        let (core, device, event, viewer) =
            (core.clone(), device.to_owned(), event.to_owned(), viewer.clone());
        async move {
            let Some(v) = viewer else { return Ok(()) };
            let Ok(row) = edit::read(&core, &device, &event).await else {
                // No such event: the command says so as before.
                return Ok(());
            };
            let cal = lock(&core.calendars).cals.get(&device).cloned();
            let whole = cal.is_some_and(|c| {
                crate::calendar::seen(&v, crate::calendar::Surface::App, &super::api::row_item(&row, &c))
                    .is_some_and(|i| i.detail == crate::calendar::Detail::Full)
            });
            if whole {
                Ok(())
            } else {
                Err(ApiError::forbidden("you see this event below full"))
            }
        }
    };
    let w = Writer {
        person: who
            .person
            .clone()
            .or_else(|| (cause.by == CauseBy::Person).then(|| cause.id.clone()).flatten()),
        cause: Some(cause.clone()),
    };
    let scope = Scope::parse(text(&args, "scope"))?;
    let evidence: String = match command {
        "add_event" => {
            let c = Change::of_args(&args)?;
            let unique = matches!(args.get("unique"), Some(Data::Bool(true)));
            let starts = edit::instant_arg("/args/starts", Some(&json!(text(&args, "starts"))))?;
            let found = match (unique, starts, text(&args, "title")) {
                (true, Some(t), Some(title)) => edit::find(core, device, title, t, viewer.as_ref()).await,
                _ => None,
            };
            match found {
                Some(_) => "the event was there already".into(),
                None => {
                    edit::add(core, device, &c, &w).await?;
                    "the event was added".into()
                }
            }
        }
        "remove_event" => {
            let target = match text(&args, "event") {
                // With event, by its id: the title is ignored.
                Some(e) => {
                    sees_whole(e).await?;
                    Some((e.to_owned(), text(&args, "occurrence").map(str::to_owned)))
                }
                None => {
                    let title = text(&args, "title").unwrap_or_default();
                    let starts = edit::instant_arg("/args/starts", Some(&json!(text(&args, "starts"))))?;
                    edit::by_title(core, device, title, starts, viewer.as_ref())
                        .await
                        .map(|(e, o, repeats)| (e, repeats.then_some(o)))
                }
            };
            match target {
                Some((e, occ)) => {
                    // By title: one occurrence of a repeating event, as a
                    // shared calendar's remove_event takes one out.
                    let scope = match (&occ, text(&args, "scope")) {
                        (Some(_), None) if !args.contains_key("event") => Scope::This,
                        _ => scope,
                    };
                    match edit::remove(core, device, &e, occ.as_deref(), scope, &w).await {
                        Ok(_) => "the event was removed".into(),
                        Err(x) if x.code == "not_found" => "nothing to remove: no such event".into(),
                        Err(x) => return Err(x),
                    }
                }
                None => "nothing to remove: no event has this title".into(),
            }
        }
        _ => {
            let c = Change::of_args(&args)?;
            let event = match (text(&args, "event"), text(&args, "find")) {
                (Some(e), _) => {
                    sees_whole(e).await?;
                    Some(e.to_owned())
                }
                (None, Some(title)) => {
                    let at = edit::instant_arg("/args/at", Some(&json!(text(&args, "at"))))?;
                    edit::by_title(core, device, title, at, viewer.as_ref())
                        .await
                        .map(|(e, _, _)| e)
                }
                (None, None) => {
                    return Err(ApiError::invalid("/args/event", "event or find names the event"));
                }
            };
            match event {
                Some(e) => {
                    edit::change(core, device, &e, text(&args, "occurrence"), scope, &c, &w).await?;
                    "the event was changed".into()
                }
                None => "nothing to change: no event has this title".into(),
            }
        }
    };
    let mut op = Op::new("command", cause, who.person.clone());
    op.module = Some(super::MODULE.into());
    op.device = Some(device.into());
    op.part = Some(part.into());
    op.capability = Some(capability.into());
    op.command = Some(command.into());
    op.args = Some(super::log_args(&json!(args)));
    let op_id = op.id.clone();
    lock(&core.ops).insert(op);
    crate::commands::module_operation(
        core,
        super::MODULE,
        proto::Operation::new(&op_id, proto::OpState::Confirmed).evidence(evidence),
    );
    let json = lock(&core.ops).get(&op_id).map(Op::json).unwrap_or(Json::Null);
    core.bus.send(
        Topic::Operations {
            person: who.person.clone(),
        },
        json.clone(),
    );
    Ok(json)
}
