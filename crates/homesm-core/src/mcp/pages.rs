//! The tools with which an AI assistant drafts a page of the home screen
//! for its person (docs/contracts/mcp.md, "Drafts of pages"):
//! `read_page_format` and `draft_page`, and what `change_draft`,
//! `withdraw_draft` and `list_drafts` do for pages ([`super::drafting`]
//! hands them over). The drafts themselves are kept by `crate::page_drafts`.

use std::collections::BTreeSet;
use std::sync::Arc;

use homesm_base::catalogue::Catalogue;
use homesm_base::time::format_rfc3339;
use serde::Deserialize;
use serde_json::{Map, Value as Json, json};

use super::Caller;
use super::drafting::{MAX_DEVICES, NoArgs, counted, device_line, problems_result, put_opt, values};
use super::tools::{energy_off, parse, place_name, result, sees};
use crate::api::ApiError;
use crate::core::{Core, lock};
use crate::model::DeviceRec;
use crate::page_drafts::{self, Draft, Here};

/// The guide to the format, served as it is.
pub const GUIDE: &str = include_str!("../../../../contracts/mcp/page-format.md");

/// "Good night [good_night], Morning [morning]", or "none".
fn names(list: &[(String, String)]) -> String {
    if list.is_empty() {
        return "none".into();
    }
    let all: Vec<String> = list.iter().map(|(id, name)| format!("{name} [{id}]")).collect();
    all.join(", ")
}

pub async fn read_page_format(core: &Arc<Core>, c: &Caller, args: &Json) -> Result<Json, ApiError> {
    let _: NoArgs = parse(args)?;
    let here = Here::of(core, c).await?;
    let cat = Catalogue::get();
    let m = lock(&core.model);
    let (located, energy) = (m.location_of(&c.home).is_some(), m.energy.on(&c.home));
    let mut text = String::with_capacity(GUIDE.len() + 16 * 1024);
    text.push_str(GUIDE);
    text.push_str("\n# This home\n\n");
    text.push_str(&format!(
        "The location is {}. Energy is {}.\n\nPlaces, the home first:\n",
        if located {
            "set, so the rain radar has a picture"
        } else {
            "not set, so a radar card is refused"
        },
        if energy {
            "on"
        } else {
            "off, so an energy card is refused"
        }
    ));
    let mut places = Vec::new();
    for p in m.places_sorted().into_iter().filter(|p| p.home == c.home) {
        let depth = m.place_chain(&p.id).len().saturating_sub(1);
        let plan = here.plans.contains(&p.id);
        text.push_str(&format!(
            "{}- {} [{}], {}{}\n",
            "  ".repeat(depth),
            p.name,
            p.id,
            p.kind,
            if plan { ", its floor plan is drawn" } else { "" }
        ));
        let mut j = json!({ "id": p.id, "name": p.name, "type": p.kind });
        put_opt(&mut j, "parent", p.parent.as_ref().map(|x| json!(x)));
        put_opt(&mut j, "plan", plan.then(|| json!(true)));
        places.push(j);
    }
    let mut devices: Vec<(String, &DeviceRec)> = m
        .devices
        .values()
        .filter(|d| sees(&m, c, &d.id) && !energy_off(&m, d))
        .map(|d| (place_name(&m, d).unwrap_or_default(), d))
        .collect();
    devices.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.name.cmp(&b.1.name)));
    let total = devices.len();
    text.push_str(&if total > MAX_DEVICES {
        format!(
            "\nDevices, the first {MAX_DEVICES} of {total} (list_devices gives the rest), each part with its kind and capabilities:\n"
        )
    } else {
        "\nDevices, each part with its kind and capabilities:\n".to_owned()
    });
    let mut used = BTreeSet::new();
    let mut dj = Vec::new();
    for (_, d) in devices.iter().take(MAX_DEVICES) {
        let (line, j) = device_line(&m, cat, d, &mut used);
        text.push_str(&line);
        dj.push(j);
    }
    drop(m);
    text.push_str(&format!(
        "\nRoutines: {}.\nScenes: {}.\n",
        names(&here.routines),
        names(&here.scenes)
    ));
    text.push_str(
        "\n# Values in this home\n\nWhat each capability's values hold. A device may lack one that is optional: the check says so.\n",
    );
    let mut caps = Map::new();
    for id in &used {
        let Some(cap) = cat.capability(id) else { continue };
        let (words, j) = values(cap);
        if !words.is_empty() {
            text.push_str(&format!("- {id}: {}.\n", words.join(", ")));
        }
        caps.insert(id.clone(), json!({ "values": j }));
    }
    let list = |l: &[(String, String)]| -> Json {
        l.iter()
            .map(|(id, name)| json!({ "id": id, "name": name }))
            .collect()
    };
    Ok(result(
        text,
        json!({
            "format": 1, "guide": GUIDE,
            "home": {
                "location": located, "energy": energy, "places": places,
                "devices": dj, "devices_total": total,
                "routines": list(&here.routines), "scenes": list(&here.scenes),
            },
            "capabilities": caps,
        }),
    ))
}

fn name_of(d: &Draft) -> &str {
    d.document["name"].as_str().unwrap_or_default()
}

/// The answer to a stored draft.
fn stored_result(d: &Draft, changed: bool) -> Json {
    let (id, name) = (&d.id, name_of(d));
    let text = format!(
        "{} It waits on the person's home screen in HomeSM, where they look at it and add it or delete it; nothing of their home screen has changed. change_draft changes it and withdraw_draft withdraws it, while it waits.",
        if changed {
            format!("Changed the draft page “{name}” [{id}].")
        } else {
            format!("Stored the page “{name}” [{id}] as a draft.")
        }
    );
    result(
        text,
        json!({
            "type": "page", "id": id, "name": name, "document": d.document,
            "draft": {
                "connection": d.connection, "assistant": d.assistant, "why": d.why,
                "made": format_rfc3339(d.made), "changed": format_rfc3339(d.changed),
            },
        }),
    )
}

/// A stored draft, or the problems of a page that was not stored.
fn answer(r: Result<Draft, ApiError>, changed: bool, tool: &str) -> Result<Json, ApiError> {
    match r {
        Ok(d) => Ok(stored_result(&d, changed)),
        Err(e) if e.problems.is_some() => Ok(problems_result("page", &e, tool)),
        Err(e) => Err(e),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DraftArgs {
    document: Json,
    why: String,
}

pub async fn draft(core: &Arc<Core>, c: &Caller, args: &Json) -> Result<Json, ApiError> {
    let a: DraftArgs = parse(args)?;
    counted(core, c)?;
    let r = page_drafts::put(core, c, a.document, Some(&a.why), false).await;
    answer(r, false, "draft_page")
}

/// `change_draft` of a page; its document has the id of the draft.
pub async fn change(
    core: &Arc<Core>,
    c: &Caller,
    document: Json,
    why: Option<&str>,
) -> Result<Json, ApiError> {
    let r = page_drafts::put(core, c, document, why, true).await;
    answer(r, true, "change_draft")
}

/// `withdraw_draft` of a page.
pub async fn withdraw(core: &Core, c: &Caller, id: &str) -> Result<Json, ApiError> {
    let d = page_drafts::withdraw(core, c, id).await?;
    Ok(result(
        format!("Withdrew the draft page “{}” [{id}]: it is deleted.", name_of(&d)),
        json!({ "type": "page", "id": id, "withdrawn": true }),
    ))
}

/// This connection's pages that wait, as `list_drafts` lists them: each with
/// its document, and with its problems once the home no longer has what it
/// names.
pub async fn list(core: &Arc<Core>, c: &Caller) -> Result<Vec<Json>, ApiError> {
    let mut mine = page_drafts::waiting(core, &c.home, &c.person).await?;
    mine.retain(|d| d.connection == c.conn);
    if mine.is_empty() {
        return Ok(Vec::new());
    }
    let here = Here::of(core, c).await?;
    let m = lock(&core.model);
    Ok(mine
        .iter()
        .map(|d| {
            let problems = page_drafts::check(&m, c, &here, &d.document).err();
            let mut j = json!({
                "type": "page", "id": d.id, "name": name_of(d), "why": d.why,
                "made": format_rfc3339(d.made), "changed": format_rfc3339(d.changed),
                "broken": problems.is_some(), "document": d.document,
            });
            put_opt(&mut j, "problems", problems.map(|p| json!(p)));
            j
        })
        .collect())
}
