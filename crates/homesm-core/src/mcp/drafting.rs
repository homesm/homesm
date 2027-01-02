//! The tools with which an AI assistant drafts rules, routines and scenes
//! for a person to approve (docs/contracts/mcp.md, "Drafts"):
//! `read_rule_format`, `draft_automation`, `list_drafts`, `change_draft`
//! and `withdraw_draft`. The drafts themselves are kept by `crate::drafts`.
//! What the last three do for a page of the home screen is in [`super::pages`].
//!
//! The format is a tool rather than an MCP resource: an assistant calls
//! tools by itself when it needs them, while clients offer resources to the
//! person to attach, and the answer holds the home's own names, which change.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::http::StatusCode;
use homesm_base::catalogue::{ArgMax, Capability, Catalogue, ValueType};
use homesm_base::time::{now_ms, parse_rfc3339};
use homesm_rules::DocKind;
use serde::Deserialize;
use serde_json::{Map, Value as Json, json};

use super::tools::{local, parse, place_name, plural, result, sees};
use super::{Caller, DRAFTS_PER_MINUTE};
use crate::api::ApiError;
use crate::core::{Core, lock};
use crate::drafts;
use crate::model::{DeviceRec, Right};

/// The guide to the format, served as it is.
pub const GUIDE: &str = include_str!("../../../../contracts/mcp/rule-format.md");
/// Devices named in one answer of `read_rule_format` or `read_page_format`;
/// `list_devices` pages through the rest.
pub const MAX_DEVICES: usize = 200;
/// The type of a draft that is a page of the home screen.
const PAGE: &str = "page";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NoArgs {}

fn kind_of(t: &str) -> Result<DocKind, ApiError> {
    match DocKind::parse(t) {
        Some(k @ (DocKind::Rule | DocKind::Routine | DocKind::Scene)) if k.as_str() == t => Ok(k),
        _ => Err(ApiError::invalid("/type", "rule, routine, scene or page")),
    }
}

/// Drafting needs the person's right to change automations, and is counted.
fn gate(core: &Core, c: &Caller) -> Result<(), ApiError> {
    {
        let m = lock(&core.model);
        let p = m.people.get(&c.person).ok_or_else(ApiError::unauthorized)?;
        if p.rights.home < Right::Configure {
            return Err(ApiError::forbidden(format!(
                "drafting rules needs the right to change automations, which {} does not have in HomeSM",
                p.name
            )));
        }
    }
    counted(core, c)
}

/// Counts a call that drafts, changes or withdraws; refused past the limit.
pub(super) fn counted(core: &Core, c: &Caller) -> Result<(), ApiError> {
    if let Some(wait) = core.mcp.count_drafting(&c.conn, now_ms()) {
        let mut e = ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "limit_reached",
            format!(
                "at most {DRAFTS_PER_MINUTE} calls a minute draft, change or withdraw drafts: try again in {wait} s"
            ),
        );
        e.retry_after_s = Some(wait);
        return Err(e);
    }
    Ok(())
}

// ------------------------------------------------------------------ the format

fn type_name(t: ValueType) -> String {
    serde_json::to_value(t)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// "number in percent, 0 to 100, one of a|b": what a value or an argument takes.
fn takes(
    kind: ValueType,
    unit: Option<&str>,
    min: Option<f64>,
    max: Option<String>,
    options: &[String],
) -> String {
    let mut s = type_name(kind);
    if let Some(u) = unit {
        s.push_str(&format!(" in {u}"));
    }
    match (min, max) {
        (None, None) => {}
        (a, b) => s.push_str(&format!(
            ", {} to {}",
            a.map(|x| x.to_string()).unwrap_or_else(|| "…".into()),
            b.unwrap_or_else(|| "…".into())
        )),
    }
    if !options.is_empty() {
        s.push_str(&format!(", one of {}", options.join("|")));
    }
    s
}

pub(super) fn put_opt(j: &mut Json, k: &str, v: Option<Json>) {
    if let (Some(v), Some(o)) = (v, j.as_object_mut()) {
        o.insert(k.into(), v);
    }
}

/// A capability's values, each as text and as data.
pub(super) fn values(c: &Capability) -> (Vec<String>, Vec<Json>) {
    let mut values = Vec::new();
    let mut vj = Vec::new();
    for v in &c.values {
        let max = v.max.map(|x| x.to_string());
        values.push(format!(
            "{} ({})",
            v.id,
            takes(v.kind, v.unit.as_deref(), v.min, max, &v.options)
        ));
        let mut j = json!({ "id": v.id, "type": v.kind });
        put_opt(&mut j, "unit", v.unit.as_ref().map(|u| json!(u)));
        put_opt(&mut j, "min", v.min.map(|x| json!(x)));
        put_opt(&mut j, "max", v.max.map(|x| json!(x)));
        put_opt(
            &mut j,
            "options",
            (!v.options.is_empty()).then(|| json!(v.options)),
        );
        vj.push(j);
    }
    (values, vj)
}

/// One capability of the catalogue: its values, commands and events, as
/// text and as data.
fn capability(cat: &Catalogue, id: &str) -> Option<(String, Json)> {
    let c = cat.capability(id)?;
    let (values, vj) = values(c);
    let mut commands = Vec::new();
    let mut cj = Vec::new();
    for cmd in &c.commands {
        let mut args = Vec::new();
        let mut aj = Vec::new();
        for a in &cmd.args {
            let max = match &a.max {
                Some(ArgMax::Number(x)) => Some(x.to_string()),
                Some(ArgMax::Duration(x)) => Some(x.clone()),
                None => None,
            };
            let mut t = format!(
                "{}: {}",
                a.id,
                takes(a.kind, a.unit.as_deref(), a.min, max, &a.options)
            );
            if !a.required {
                t.push_str(", optional");
            }
            args.push(t);
            let mut j = json!({ "id": a.id, "type": a.kind, "required": a.required });
            put_opt(&mut j, "unit", a.unit.as_ref().map(|u| json!(u)));
            put_opt(&mut j, "min", a.min.map(|x| json!(x)));
            put_opt(&mut j, "max", a.max.as_ref().map(|x| json!(x)));
            put_opt(
                &mut j,
                "options",
                (!a.options.is_empty()).then(|| json!(a.options)),
            );
            aj.push(j);
        }
        commands.push(format!("{}({})", cmd.id, args.join("; ")));
        cj.push(json!({ "id": cmd.id, "args": aj }));
    }
    let mut events = Vec::new();
    let mut ej = Vec::new();
    for e in &c.events {
        let data: Vec<String> = e
            .data
            .iter()
            .map(|d| {
                format!(
                    "{}: {}",
                    d.id,
                    takes(
                        d.kind,
                        d.unit.as_deref(),
                        d.min,
                        d.max.map(|x| x.to_string()),
                        &[]
                    )
                )
            })
            .collect();
        events.push(format!("{}({})", e.id, data.join("; ")));
        ej.push(json!({ "id": e.id, "data": e.data.iter().map(|d| json!({ "id": d.id, "type": d.kind, "unit": d.unit })).collect::<Vec<_>>() }));
    }
    let mut text = format!("- {id}:");
    if !values.is_empty() {
        text.push_str(&format!(" Values {}.", values.join(", ")));
    }
    if !commands.is_empty() {
        text.push_str(&format!(" Commands {}.", commands.join(", ")));
    }
    if !events.is_empty() {
        text.push_str(&format!(" Events {}.", events.join(", ")));
    }
    text.push('\n');
    Some((text, json!({ "values": vj, "commands": cj, "events": ej })))
}

pub(super) fn device_line(
    m: &crate::model::Model,
    cat: &Catalogue,
    d: &DeviceRec,
    used: &mut BTreeSet<String>,
) -> (String, Json) {
    let mut s = format!("- {} [{}] {}", d.name, d.id, d.kind);
    if let Some(p) = place_name(m, d) {
        s.push_str(&format!(" in {p}"));
    }
    s.push(':');
    let mut parts = Vec::new();
    let mut words = Vec::new();
    for p in &d.info.parts {
        let kind = d.part_kind(&p.part);
        let caps: Vec<&str> = p.capabilities.iter().map(|c| c.capability.as_str()).collect();
        used.extend(caps.iter().map(|c| (*c).to_owned()));
        let protected = cat.is_protected_kind(&kind);
        words.push(format!(
            " part {} ({kind}{}): {}",
            p.part,
            if protected { ", protected" } else { "" },
            caps.join(", ")
        ));
        let mut j = json!({ "id": p.part, "kind": kind, "capabilities": caps });
        if protected {
            j["protected"] = json!(true);
        }
        parts.push(j);
    }
    s.push_str(&words.join(";"));
    s.push('\n');
    let mut j = json!({ "id": d.id, "name": d.name, "kind": d.kind, "parts": parts });
    put_opt(&mut j, "place", d.place.as_ref().map(|p| json!(p)));
    (s, j)
}

pub fn read_rule_format(core: &Arc<Core>, c: &Caller, args: &Json) -> Result<Json, ApiError> {
    let _: NoArgs = parse(args)?;
    let cat = Catalogue::get();
    // The documents first: the engine's lock comes before the model's.
    let mut docs: Vec<(&str, Json)> = Vec::new();
    let mut docs_text = String::new();
    for kind in ["routine", "scene"] {
        let list = crate::automation::list(core, &c.home, kind);
        let mut words = Vec::new();
        let mut out = Vec::new();
        for e in &list {
            let d = &e["document"];
            let (id, name) = (d["id"].as_str().unwrap_or(""), d["name"].as_str().unwrap_or(""));
            let draft = e["state"]["draft"].is_object();
            let mut w = format!("{name} [{id}]");
            let mut j = json!({ "id": id, "name": name });
            if let Some(params) = d["parameters"].as_array().filter(|p| !p.is_empty()) {
                let ps: Vec<String> = params
                    .iter()
                    .map(|p| {
                        let mut s = format!(
                            "{}: {}",
                            p["name"].as_str().unwrap_or(""),
                            p["type"].as_str().unwrap_or("")
                        );
                        if let Some(u) = p["unit"].as_str() {
                            s.push_str(&format!(" in {u}"));
                        }
                        if p.get("initial").is_none() {
                            s.push_str(", required");
                        }
                        s
                    })
                    .collect();
                w.push_str(&format!(" with parameters {}", ps.join("; ")));
                j["parameters"] = json!(params);
            }
            if draft {
                w.push_str(" (a draft)");
                j["draft"] = json!(true);
            }
            words.push(w);
            out.push(j);
        }
        docs_text.push_str(&format!(
            "{}: {}.\n",
            if kind == "routine" { "Routines" } else { "Scenes" },
            if words.is_empty() {
                "none".to_owned()
            } else {
                words.join(", ")
            }
        ));
        docs.push((kind, json!(out)));
    }
    let m = lock(&core.model);
    // The home's own time zone and location, else the installation's.
    let (time_zone, located) = (m.tz_of(&c.home).name.clone(), m.location_of(&c.home).is_some());
    let mut text = String::with_capacity(GUIDE.len() + 16 * 1024);
    text.push_str(GUIDE);
    text.push_str("\n# This home\n\n");
    text.push_str(&format!(
        "Time zone {time_zone}. The location is {}.\n\nPlaces, the home first:\n",
        if located {
            "set, so sun triggers and sun_is_up work"
        } else {
            "not set, so sun triggers and sun_is_up are refused"
        }
    ));
    let mut places = Vec::new();
    for p in m.places_sorted().into_iter().filter(|p| p.home == c.home) {
        let depth = m.place_chain(&p.id).len().saturating_sub(1);
        text.push_str(&format!(
            "{}- {} [{}], {}\n",
            "  ".repeat(depth),
            p.name,
            p.id,
            p.kind
        ));
        let mut j = json!({ "id": p.id, "name": p.name, "type": p.kind });
        put_opt(&mut j, "parent", p.parent.as_ref().map(|x| json!(x)));
        places.push(j);
    }
    let mut people: Vec<(String, String)> = m
        .people
        .values()
        .filter(|p| !m.building.on || p.id == c.person || m.building.membership(&c.home, &p.id).is_some())
        .filter(|p| {
            let seen = crate::presence::seen(&m, &c.home, &c.principal(), &p.id);
            c.read_all
                || p.id == c.person
                || crate::presence::person_json(&m, p, &c.home, seen, None).is_some()
        })
        .map(|p| (p.name.clone(), p.id.clone()))
        .collect();
    people.sort();
    let names: Vec<String> = people.iter().map(|(n, id)| format!("{n} [{id}]")).collect();
    text.push_str(&format!("\nPeople: {}", names.join(", ")));
    if !c.read_all {
        text.push_str(" (only the person of this connection: an administrator's connection lists everyone)");
    }
    text.push_str(".\n\n");
    let mut devices: Vec<(String, &DeviceRec)> = m
        .devices
        .values()
        .filter(|d| sees(&m, c, &d.id))
        .map(|d| (place_name(&m, d).unwrap_or_default(), d))
        .collect();
    devices.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.name.cmp(&b.1.name)));
    let total = devices.len();
    text.push_str(&if total > MAX_DEVICES {
        format!("Devices, the first {MAX_DEVICES} of {total} (list_devices gives the rest), each part with its kind and capabilities:\n")
    } else {
        "Devices, each part with its kind and capabilities:\n".to_owned()
    });
    let mut used = BTreeSet::new();
    let mut dj = Vec::new();
    for (_, d) in devices.iter().take(MAX_DEVICES) {
        let (line, j) = device_line(&m, cat, d, &mut used);
        text.push_str(&line);
        dj.push(j);
    }
    drop(m);
    text.push('\n');
    text.push_str(&docs_text);
    text.push_str("\n# Capabilities in this home\n\nWhat each value holds and what each command and event takes. Where an enum lists no options, or a device narrows a range, describe_device gives the device's own.\n");
    let mut caps = Map::new();
    for id in &used {
        if let Some((line, j)) = capability(cat, id) {
            text.push_str(&line);
            caps.insert(id.clone(), j);
        }
    }
    text.push_str("\nUnits by quantity: ");
    let mut units = Map::new();
    let mut words = Vec::new();
    for q in &cat.units.quantities {
        let ids: Vec<&str> = cat
            .units
            .units
            .iter()
            .filter(|u| u.quantity == q.id)
            .map(|u| u.id.as_str())
            .collect();
        words.push(format!("{}: {}", q.id, ids.join(", ")));
        units.insert(q.id.clone(), json!(ids));
    }
    text.push_str(&words.join("; "));
    text.push_str(".\n");
    let mut home = json!({
        "places": places,
        "people": people.iter().map(|(n, id)| json!({ "id": id, "name": n })).collect::<Vec<_>>(),
        "devices": dj, "devices_total": total,
        "location": located,
        "time_zone": time_zone,
    });
    for (kind, list) in docs {
        home[if kind == "routine" { "routines" } else { "scenes" }] = list;
    }
    Ok(result(
        text,
        json!({ "format": 1, "guide": GUIDE, "home": home, "capabilities": caps, "units": units }),
    ))
}

// ------------------------------------------------------------------ drafting

/// What a problem's code means, in plain words.
fn meaning(code: &str) -> &'static str {
    match code {
        "shape" => "the document's shape is wrong",
        "unknown_id" => "it names something this home does not have",
        "wrong_type" => "the types do not fit",
        "wrong_unit" => "the units do not fit",
        "unknown_command" => "the target has no such command",
        "missing_argument" => "something required is missing",
        "out_of_range" => "a value is outside its range",
        "limit" => "a limit is passed",
        "blank_left" => "a recipe's blank is left in it",
        "cycle" => "routines would run each other",
        "not_member" => "it names a conversation of chat that the home or the person is not a member of",
        "chat_off" => "chat is off in this home",
        "words_stay" => "a person's words from chat would go where they may not",
        _ => "a problem",
    }
}

/// The answer to a document that failed the check: every problem in plain
/// words, with its place.
pub(super) fn problems_result(kind: &str, e: &ApiError, tool: &str) -> Json {
    let list = e.problems.as_deref().cloned().unwrap_or_else(|| json!([]));
    let items = list.as_array().cloned().unwrap_or_default();
    let mut text = format!(
        "Not stored: the {kind} has {}. Nothing was changed; correct the document and call {tool} again.\n",
        plural(items.len(), "problem")
    );
    for p in &items {
        let at = p["at"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("the document");
        text.push_str(&format!(
            "- at {at}: {} ({})\n",
            p["message"].as_str().unwrap_or(""),
            meaning(p["code"].as_str().unwrap_or(""))
        ));
    }
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": { "error": { "code": e.code, "message": e.message, "problems": list } },
        "isError": true,
    })
}

fn kind_word(doc: &Json) -> String {
    match doc.get("type").and_then(Json::as_str) {
        Some(t @ ("rule" | "routine" | "scene")) => t.to_owned(),
        _ => "document".to_owned(),
    }
}

/// The answer to a stored draft.
fn stored_result(e: &Json, changed: bool) -> Json {
    let d = &e["document"];
    let (kind, id, name) = (
        d["type"].as_str().unwrap_or(""),
        d["id"].as_str().unwrap_or(""),
        d["name"].as_str().unwrap_or(""),
    );
    let mut text = match (changed, kind) {
        (false, "rule") => format!("Stored the rule “{name}” [{id}] as a draft, switched off. "),
        (false, _) => format!("Stored the {kind} “{name}” [{id}] as a draft. "),
        (true, "rule") => format!("Changed the draft rule “{name}” [{id}]; it stays switched off. "),
        (true, _) => format!("Changed the draft {kind} “{name}” [{id}]. "),
    };
    text.push_str(if kind == "rule" {
        "It does nothing until a person opens it under Automations in HomeSM, tries it, and switches it on there; the person may also change or delete it. "
    } else {
        "Until a person saves it under Automations in HomeSM it runs only dry, and only other drafts may use it. "
    });
    if e["state"]["protected"] == true {
        text.push_str(
            "It commands a lock, an alarm, a garage door or a gate, and the app shows the person so. ",
        );
    }
    text.push_str("change_draft changes it and withdraw_draft withdraws it, while no person has saved it.");
    result(
        text,
        json!({ "type": kind, "id": id, "name": name, "draft": e["state"]["draft"], "state": e["state"], "document": d }),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DraftArgs {
    document: Json,
    why: String,
}

pub async fn draft(core: &Arc<Core>, c: &Caller, args: &Json) -> Result<Json, ApiError> {
    let a: DraftArgs = parse(args)?;
    gate(core, c)?;
    let kind = kind_word(&a.document);
    match drafts::put(core, c, a.document, Some(&a.why), None).await {
        Ok(e) => Ok(stored_result(&e, false)),
        Err(e) if e.problems.is_some() => Ok(problems_result(&kind, &e, "draft_automation")),
        Err(e) => Err(e),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChangeArgs {
    #[serde(rename = "type")]
    kind: String,
    id: String,
    document: Json,
    why: Option<String>,
}

pub async fn change(core: &Arc<Core>, c: &Caller, args: &Json) -> Result<Json, ApiError> {
    let a: ChangeArgs = parse(args)?;
    let page = a.kind == PAGE;
    let kind = if page { None } else { Some(kind_of(&a.kind)?) };
    match kind {
        None => counted(core, c)?,
        Some(k) => {
            gate(core, c)?;
            drafts::own(core, c, k, &a.id)?;
        }
    }
    let mut doc = a.document;
    if let Some(o) = doc.as_object_mut() {
        match o.get("id") {
            None => {
                o.insert("id".into(), json!(a.id));
            }
            Some(x) if x != a.id.as_str() => {
                return Err(ApiError::invalid(
                    "/document/id",
                    format!(
                        "a draft keeps its id; {} drafts a new one",
                        if page { "draft_page" } else { "draft_automation" }
                    ),
                ));
            }
            Some(_) => {}
        }
    }
    let Some(kind) = kind else {
        return super::pages::change(core, c, doc, a.why.as_deref()).await;
    };
    let word = kind_word(&doc);
    match drafts::put(core, c, doc, a.why.as_deref(), Some(kind)).await {
        Ok(e) => Ok(stored_result(&e, true)),
        Err(e) if e.problems.is_some() => Ok(problems_result(&word, &e, "change_draft")),
        Err(e) => Err(e),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OneDraft {
    #[serde(rename = "type")]
    kind: String,
    id: String,
}

pub async fn withdraw(core: &Arc<Core>, c: &Caller, args: &Json) -> Result<Json, ApiError> {
    let a: OneDraft = parse(args)?;
    if a.kind == PAGE {
        counted(core, c)?;
        return super::pages::withdraw(core, c, &a.id).await;
    }
    let kind = kind_of(&a.kind)?;
    gate(core, c)?;
    let name = crate::automation::name_of(core, &c.home, kind.as_str(), &a.id).unwrap_or_default();
    drafts::withdraw(core, c, kind, &a.id).await?;
    Ok(result(
        format!(
            "Withdrew the draft {} “{name}” [{}]: it is deleted.",
            kind.as_str(),
            a.id
        ),
        json!({ "type": kind.as_str(), "id": a.id, "withdrawn": true }),
    ))
}

pub async fn list(core: &Arc<Core>, c: &Caller, args: &Json) -> Result<Json, ApiError> {
    let _: NoArgs = parse(args)?;
    let pages = super::pages::list(core, c).await?;
    let mine = drafts::of_connection(core, &c.conn);
    let mut out = Vec::new();
    for d in &mine {
        let Some(e) = crate::automation::entry_of(core, &d.home, d.kind.as_str(), &d.id) else {
            continue;
        };
        let st = &e["state"];
        let mut j = json!({
            "type": d.kind.as_str(), "id": d.id, "name": e["document"]["name"], "why": d.why,
            "made": homesm_base::time::format_rfc3339(d.made), "changed": homesm_base::time::format_rfc3339(d.changed),
            "broken": st["broken"] == true, "protected": st["protected"] == true,
        });
        if st["broken"] == true {
            j["problems"] = st["problems"].clone();
        }
        out.push(j);
    }
    out.extend(pages);
    let m = lock(&core.model);
    let when = |v: &Json| {
        v.as_str()
            .and_then(parse_rfc3339)
            .map(|t| local(&m, &c.home, t))
            .unwrap_or_default()
    };
    let mut text = if out.is_empty() {
        "This connection has no drafts that wait for a person.\n".to_owned()
    } else {
        format!(
            "This connection has {} that no person has approved yet (at most {} rules, routines and scenes, and {} pages for the person from all their assistants):\n",
            plural(out.len(), "draft"),
            drafts::MAX_PER_CONNECTION,
            crate::page_drafts::MAX_WAITING
        )
    };
    for x in &out {
        text.push_str(&format!(
            "- {} “{}” [{}], drafted {}, changed {}: {}",
            x["type"].as_str().unwrap_or(""),
            x["name"].as_str().unwrap_or(""),
            x["id"].as_str().unwrap_or(""),
            when(&x["made"]),
            when(&x["changed"]),
            x["why"].as_str().unwrap_or("").trim_end_matches('.')
        ));
        if x["broken"] == true {
            let p: Vec<String> = x["problems"]
                .as_array()
                .map(|l| {
                    l.iter()
                        .map(|p| {
                            format!(
                                "{} at {}",
                                p["message"].as_str().unwrap_or(""),
                                p["at"].as_str().unwrap_or("")
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            text.push_str(&format!(". It has problems now: {}", p.join("; ")));
        }
        if x["document"].is_object() {
            text.push_str(&format!(". Its document: {}", x["document"]));
        }
        text.push('\n');
    }
    Ok(result(
        text,
        json!({
            "drafts": out, "limit": drafts::MAX_PER_CONNECTION,
            "pages_limit": crate::page_drafts::MAX_WAITING,
        }),
    ))
}
