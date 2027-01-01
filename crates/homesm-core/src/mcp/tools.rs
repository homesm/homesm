//! The tools of the MCP server, as `contracts/mcp/tools.json` defines them.
//! Each answers with structured content in the API's canonical forms and a
//! text that says the same in readable English, with times in the home's
//! time zone. Every tool reads with the caller's rights; `send_command`
//! sends through the one command path.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use homesm_base::catalogue::{ArgMax, Catalogue, CommandDef, ValueType};
use homesm_base::time::{DAY, HOUR, format_duration, format_rfc3339, now_ms, parse_duration, parse_rfc3339};
use homesm_base::{Data, Quality};
use homesm_protocol as proto;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value as Json, json};
use tokio::sync::broadcast::error::RecvError;

use super::Caller;
use crate::api::ApiError;
use crate::commands;
use crate::core::{Core, lock};
use crate::events::Topic;
use crate::history::{self, ActivityRow};
use crate::model::{DeviceRec, Model, Right, ValueNames};

const TOOLS: &str = include_str!("../../../../contracts/mcp/tools.json");

/// Devices, automations and activity entries in one answer.
pub const PAGE: usize = 100;
/// Points of a history in one answer.
pub const MAX_POINTS: usize = 300;
/// How long `send_command` waits for the outcome.
pub const WAIT_MS: u64 = 10_000;
/// How far back each kind of history reaches in one answer.
const RAW_SPAN: i64 = DAY;
const FIVE_MIN_SPAN: i64 = 14 * DAY;
const HOUR_SPAN: i64 = 366 * DAY;
const STATE_SPAN: i64 = 14 * DAY;
/// Runs of a document in one answer.
const MAX_TRACES: usize = 20;

/// What a tool did: answered, or needs the person's confirmation first.
pub enum Step {
    Done(Json),
    Confirm(Question),
}

/// What the person is asked.
#[derive(Debug, Clone)]
pub struct Question {
    pub message: String,
    pub title: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confirmation {
    /// Not asked yet.
    None,
    /// The person said yes to this call.
    Given,
}

// ------------------------------------------------------------------ definitions

fn defs() -> &'static [Json] {
    static DEFS: OnceLock<Vec<Json>> = OnceLock::new();
    DEFS.get_or_init(|| match serde_json::from_str::<Json>(TOOLS) {
        Ok(v) => v
            .get("tools")
            .and_then(Json::as_array)
            .cloned()
            .unwrap_or_default(),
        Err(e) => {
            tracing::warn!("contracts/mcp/tools.json cannot be read: {e}");
            Vec::new()
        }
    })
}

fn level_of(t: &Json) -> Right {
    if t["level"] == "control" {
        Right::Control
    } else {
        Right::See
    }
}

pub fn exists(name: &str) -> bool {
    defs().iter().any(|t| t["name"] == name)
}

/// The tools a connection of this level is offered, as MCP lists them.
pub fn list(level: Right) -> Vec<Json> {
    defs()
        .iter()
        .filter(|t| level_of(t) <= level)
        .map(|t| {
            let mut t = t.clone();
            if let Some(o) = t.as_object_mut() {
                o.remove("level");
            }
            t
        })
        .collect()
}

// ------------------------------------------------------------------ results

pub(super) fn result(text: String, structured: Json) -> Json {
    json!({ "content": [{ "type": "text", "text": text }], "structuredContent": structured, "isError": false })
}

/// A result that is only a message, with a code as errors have.
pub fn message_result(text: &str, code: &str, is_error: bool) -> Json {
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": { "error": { "code": code, "message": text } },
        "isError": is_error,
    })
}

fn error_result(e: ApiError) -> Json {
    let mut err = json!({ "code": e.code, "message": e.message });
    let text = match e.field.as_deref() {
        Some(f) if !f.is_empty() => {
            err["field"] = json!(f);
            format!("Not done: {} ({f}).", e.message)
        }
        _ => format!("Not done: {}.", e.message),
    };
    json!({ "content": [{ "type": "text", "text": text }], "structuredContent": { "error": err }, "isError": true })
}

pub fn not_confirmed() -> Json {
    message_result(
        "The person did not confirm it, so nothing was sent.",
        "not_confirmed",
        true,
    )
}

pub fn cannot_ask() -> Json {
    message_result(
        "This needs the person's confirmation, and this AI client cannot ask for one (MCP elicitation). Nothing was sent; the person can do it in the HomeSM app.",
        "confirmation_needed",
        true,
    )
}

pub(super) fn parse<T: DeserializeOwned>(args: &Json) -> Result<T, ApiError> {
    serde_json::from_value(args.clone()).map_err(|e| ApiError::invalid("/arguments", e.to_string()))
}

fn cursor(c: Option<&str>) -> Result<usize, ApiError> {
    match c {
        None => Ok(0),
        Some(s) => s
            .parse()
            .map_err(|_| ApiError::invalid("/cursor", "the next_cursor of an answer is needed")),
    }
}

pub(super) fn plural(n: usize, one: &str) -> String {
    match (n, one) {
        (1, _) => format!("1 {one}"),
        (_, "entry") => format!("{n} entries"),
        _ => format!("{n} {one}s"),
    }
}

// ------------------------------------------------------------------ calling

/// Calls a tool for a caller.
pub async fn call(core: &Arc<Core>, c: &Caller, name: &str, args: &Json, conf: Confirmation) -> Step {
    let Some(def) = defs().iter().find(|t| t["name"] == name) else {
        return Step::Done(error_result(ApiError::not_found("tool")));
    };
    // A demo runs only the tools that read (demo.rs).
    if core.is_demo()
        && let Some(e) = crate::demo::tool_refusal(def)
    {
        return Step::Done(message_result(
            "This is a demo: it shows a simulated home and changes nothing.",
            e.code,
            true,
        ));
    }
    if level_of(def) > c.level {
        return Step::Done(message_result(
            "This connection for an AI assistant may only read. A person can make one that may also control on HomeSM's Settings page.",
            "forbidden",
            true,
        ));
    }
    let r = match name {
        "list_places" => list_places(core, c, args),
        "list_devices" => list_devices(core, c, args),
        "describe_device" => describe_device(core, c, args),
        "read_history" => read_history(core, c, args).await,
        "read_activity" => read_activity(core, c, args).await,
        "read_presence" => read_presence(core, c, args),
        "read_list" => read_list(core, c, args),
        "read_calendar" => super::calendar::read_calendar(core, c, args),
        "add_event" => super::calendar::add_event(core, c, args).await,
        "list_automations" => list_automations(core, c, args),
        "read_automation" => read_automation(core, c, args),
        "read_traces" => read_traces(core, c, args),
        "send_command" => return send_command(core, c, args, conf).await,
        "run_automation" => return run_automation(core, c, args, conf),
        "read_rule_format" => super::drafting::read_rule_format(core, c, args),
        "draft_automation" => super::drafting::draft(core, c, args).await,
        "read_page_format" => super::pages::read_page_format(core, c, args).await,
        "draft_page" => super::pages::draft(core, c, args).await,
        "list_drafts" => super::drafting::list(core, c, args).await,
        "change_draft" => super::drafting::change(core, c, args).await,
        "withdraw_draft" => super::drafting::withdraw(core, c, args).await,
        _ => Err(ApiError::not_found("tool")),
    };
    Step::Done(r.unwrap_or_else(error_result))
}

// ------------------------------------------------------------------ words

/// A local time of the home, in its time zone, to the minute.
pub(crate) fn local(m: &Model, home: &str, ms: i64) -> String {
    let c = m.tz_of(home).civil(ms);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        c.year, c.month, c.day, c.hour, c.minute
    )
}

fn num(n: f64) -> String {
    let r = (n * 100.0).round() / 100.0;
    if r.fract() == 0.0 && r.abs() < 1e15 {
        format!("{}", r as i64)
    } else {
        format!("{r}")
    }
}

fn data_text(cat: &Catalogue, unit: Option<&str>, d: &Data) -> String {
    match d {
        Data::Number(n) => match unit.and_then(|u| cat.units.unit(u)) {
            Some(u) if !u.symbol.is_empty() => format!("{} {}", num(*n), u.symbol),
            _ => num(*n),
        },
        Data::Bool(b) => b.to_string(),
        Data::Text(s) => s.clone(),
        Data::Color(c) => serde_json::to_string(c).unwrap_or_default(),
        Data::Null => "no reading".into(),
    }
}

fn unit_of(cat: &Catalogue, capability: &str, value: &str) -> Option<String> {
    cat.capability(capability)
        .and_then(|c| c.value(value))
        .and_then(|v| v.unit.clone())
}

// ------------------------------------------------------------------ devices

pub(crate) fn sees(m: &Model, c: &Caller, device: &str) -> bool {
    c.device_right(m, device) >= Right::See
}

fn device_of<'a>(m: &'a Model, c: &Caller, id: &str) -> Result<&'a DeviceRec, ApiError> {
    let d = m
        .devices
        .get(id)
        .filter(|_| sees(m, c, id))
        .ok_or_else(|| ApiError::not_found("device"))?;
    // The Energy device of a home with energy off answers as every energy
    // request there does (energy/switch.rs).
    if energy_off(m, d) {
        return Err(crate::energy::switch::off());
    }
    Ok(d)
}

/// Whether `d` is the Energy device of a home with energy off: left out of
/// the list, and `energy_off` when named.
pub(crate) fn energy_off(m: &Model, d: &DeviceRec) -> bool {
    d.module == crate::energy::device::MODULE && !m.energy.on(&d.home)
}

fn part_of(d: &DeviceRec, part: Option<&str>) -> Result<String, ApiError> {
    match part {
        Some(p) => d
            .part(p)
            .map(|x| x.part.clone())
            .ok_or_else(|| ApiError::invalid("/part", format!("{} has no part {p}", d.name))),
        None => match d.info.parts.as_slice() {
            [only] => Ok(only.part.clone()),
            parts => Err(ApiError::invalid(
                "/part",
                format!(
                    "{} has {} parts; name one of {}",
                    d.name,
                    parts.len(),
                    parts
                        .iter()
                        .map(|p| p.part.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            )),
        },
    }
}

fn part_name(d: &DeviceRec, part: &str) -> Option<String> {
    d.parts
        .get(part)
        .and_then(|o| o.name.clone())
        .or_else(|| d.part(part).and_then(|p| p.label.clone()))
}

pub(super) fn place_name(m: &Model, d: &DeviceRec) -> Option<String> {
    d.place
        .as_ref()
        .and_then(|p| m.places.get(p))
        .map(|p| p.name.clone())
}

/// "the lamp “Kitchen”" or "the part “Left” of “Strip”", with its place.
fn target_words(m: &Model, d: &DeviceRec, part: &str) -> String {
    let place = place_name(m, d).map(|p| format!(" in {p}")).unwrap_or_default();
    if d.info.parts.len() > 1 {
        let pn = part_name(d, part).unwrap_or_else(|| part.to_owned());
        format!("“{pn}” of “{}”{place}", d.name)
    } else {
        format!("“{}”{place}", d.name)
    }
}

fn reading(m: &Model, cat: &Catalogue, key: &ValueNames) -> Json {
    let mut r = json!({});
    match m.values.get(key) {
        Some(st) => {
            if !st.data.is_null() && !matches!(st.quality, Quality::Unknown | Quality::Unavailable) {
                r["data"] = serde_json::to_value(&st.data).unwrap_or(Json::Null);
            }
            r["quality"] = json!(st.quality.as_str());
            r["at"] = json!(format_rfc3339(st.at));
        }
        None => r["quality"] = json!("unknown"),
    }
    if let Some(u) = unit_of(cat, &key.2, &key.3) {
        r["unit"] = json!(u);
    }
    r
}

fn reading_text(m: &Model, cat: &Catalogue, key: &ValueNames) -> String {
    let unit = unit_of(cat, &key.2, &key.3);
    match m.values.get(key) {
        Some(st) if !st.data.is_null() && !matches!(st.quality, Quality::Unknown | Quality::Unavailable) => {
            let mut s = data_text(cat, unit.as_deref(), &st.data);
            if st.quality != Quality::Fresh {
                s.push_str(&format!(" ({})", st.quality.as_str()));
            }
            s
        }
        Some(st) => st.quality.as_str().to_owned(),
        None => "unknown".into(),
    }
}

fn arg_json(a: &homesm_base::catalogue::ArgDef, pc: &proto::PartCapability) -> Json {
    let limits = pc.limits.get(&a.id);
    let mut j = json!({ "id": a.id, "type": a.kind, "required": a.required });
    if let Some(u) = &a.unit {
        j["unit"] = json!(u);
    }
    if let Some(min) = limits.and_then(|l| l.min).or(a.min) {
        j["min"] = json!(min);
    }
    match (limits.and_then(|l| l.max), &a.max) {
        (Some(max), _) => j["max"] = json!(max),
        (None, Some(ArgMax::Number(x))) => j["max"] = json!(x),
        (None, Some(ArgMax::Duration(x))) => j["max"] = json!(x),
        (None, None) => {}
    }
    if a.kind == ValueType::Enum {
        let options = limits
            .and_then(|l| l.options.clone())
            .or_else(|| pc.limits.values().find_map(|l| l.options.clone()))
            .unwrap_or_else(|| a.options.clone());
        if !options.is_empty() {
            j["options"] = json!(options);
        }
    }
    j
}

fn command_json(cmd: &CommandDef, pc: &proto::PartCapability) -> Json {
    json!({
        "id": cmd.id, "title": cmd.title,
        "args": cmd.args.iter().map(|a| arg_json(a, pc)).collect::<Vec<_>>(),
    })
}

fn arg_text(a: &Json) -> String {
    let mut s = format!(
        "{}: {}",
        a["id"].as_str().unwrap_or(""),
        a["type"].as_str().unwrap_or("")
    );
    if let Some(u) = a["unit"].as_str() {
        s.push_str(&format!(" in {u}"));
    }
    match (&a["min"], &a["max"]) {
        (Json::Null, Json::Null) => {}
        (min, max) => s.push_str(&format!(
            " {}..{}",
            if min.is_null() {
                String::new()
            } else {
                min.to_string()
            },
            if max.is_null() {
                String::new()
            } else {
                max.to_string().trim_matches('"').to_owned()
            }
        )),
    }
    if let Some(o) = a["options"].as_array() {
        let o: Vec<&str> = o.iter().filter_map(Json::as_str).collect();
        s.push_str(&format!(" one of {}", o.join("|")));
    }
    if a["required"] != true {
        s.push_str(", optional");
    }
    s
}

/// A device as the tools give it; `full` adds the definitions of values and
/// commands, the maker and the last events.
fn device_json(m: &Model, cat: &Catalogue, d: &DeviceRec, full: bool) -> Json {
    let parts: Vec<Json> = d
        .info
        .parts
        .iter()
        .map(|p| {
            let kind = d.part_kind(&p.part);
            let caps: Vec<Json> = p
                .capabilities
                .iter()
                .map(|pc| {
                    let def = cat.capability(&pc.capability);
                    let mut values = Map::new();
                    for v in d.values_of(pc) {
                        let key: ValueNames =
                            (d.id.clone(), p.part.clone(), pc.capability.clone(), v.clone());
                        let mut r = reading(m, cat, &key);
                        if full && let Some(vd) = def.and_then(|c| c.value(&v)) {
                            let limits = pc.limits.get(&v);
                            r["title"] = json!(vd.title);
                            r["type"] = json!(vd.kind);
                            if let Some(x) = limits.and_then(|l| l.min).or(vd.min) {
                                r["min"] = json!(x);
                            }
                            if let Some(x) = limits.and_then(|l| l.max).or(vd.max) {
                                r["max"] = json!(x);
                            }
                            let options = limits
                                .and_then(|l| l.options.clone())
                                .unwrap_or_else(|| vd.options.clone());
                            if !options.is_empty() {
                                r["options"] = json!(options);
                            }
                        }
                        values.insert(v, r);
                    }
                    let commands: Vec<Json> = def
                        .map(|c| {
                            c.commands
                                .iter()
                                .filter(|cmd| cmd.taken_with(&pc.features))
                                .map(|cmd| {
                                    if full {
                                        command_json(cmd, pc)
                                    } else {
                                        json!(cmd.id)
                                    }
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    json!({ "capability": pc.capability, "values": values, "commands": commands })
                })
                .collect();
            let mut j = json!({ "id": p.part, "kind": kind, "capabilities": caps });
            if let Some(n) = part_name(d, &p.part) {
                j["name"] = json!(n);
            }
            if cat.is_protected_kind(&kind) {
                j["protected"] = json!(true);
            }
            if full && let Some(e) = d.last_events.get(&p.part) {
                j["last_event"] = e.clone();
            }
            j
        })
        .collect();
    let mut j = json!({
        "id": d.id, "name": d.name, "kind": d.kind,
        "availability": d.info.availability.as_str(), "parts": parts,
    });
    if let Some(p) = &d.place {
        j["place"] = json!(p);
    }
    if let Some(n) = place_name(m, d) {
        j["place_name"] = json!(n);
    }
    if d.hidden {
        j["hidden"] = json!(true);
    }
    if full {
        if let Some(x) = &d.info.maker {
            j["maker"] = json!(x);
        }
        if let Some(x) = &d.info.model {
            j["model"] = json!(x);
        }
    }
    j
}

fn device_text(m: &Model, cat: &Catalogue, d: &DeviceRec, full: bool) -> String {
    let mut s = format!("- {} [{}]: {}", d.name, d.id, d.kind);
    if let Some(p) = place_name(m, d) {
        s.push_str(&format!(" in {p}"));
    }
    if d.info.availability != proto::Availability::Online {
        s.push_str(&format!(", {}", d.info.availability.as_str()));
    }
    if d.hidden {
        s.push_str(", hidden");
    }
    if full {
        if let Some(x) = &d.info.maker {
            s.push_str(&format!(", made by {x}"));
        }
        if let Some(x) = &d.info.model {
            s.push_str(&format!(", model {x}"));
        }
    }
    s.push('\n');
    for p in &d.info.parts {
        let kind = d.part_kind(&p.part);
        s.push_str(&format!("    part {}", p.part));
        if let Some(n) = part_name(d, &p.part) {
            s.push_str(&format!(" “{n}”"));
        }
        s.push_str(&format!(" ({kind}"));
        if cat.is_protected_kind(&kind) {
            s.push_str(", commands need the person's confirmation");
        }
        s.push(')');
        let mut values = Vec::new();
        let mut commands = Vec::new();
        for pc in &p.capabilities {
            for v in d.values_of(pc) {
                let key: ValueNames = (d.id.clone(), p.part.clone(), pc.capability.clone(), v.clone());
                values.push(format!(
                    "{}.{} = {}",
                    pc.capability,
                    v,
                    reading_text(m, cat, &key)
                ));
            }
            if let Some(c) = cat.capability(&pc.capability)
                && !c.commands.is_empty()
            {
                let taken = c.commands.iter().filter(|cmd| cmd.taken_with(&pc.features));
                if full {
                    for cmd in taken {
                        let args: Vec<String> = cmd.args.iter().map(|a| arg_text(&arg_json(a, pc))).collect();
                        commands.push(format!("{}.{}({})", pc.capability, cmd.id, args.join("; ")));
                    }
                } else {
                    let ids: Vec<&str> = taken.map(|c| c.id.as_str()).collect();
                    commands.push(format!("{} {}", pc.capability, ids.join("|")));
                }
            }
        }
        if !values.is_empty() {
            s.push_str(&format!(": {}", values.join(", ")));
        }
        if !commands.is_empty() {
            s.push_str(&format!(". Commands: {}", commands.join(", ")));
        }
        if full && let Some(e) = d.last_events.get(&p.part) {
            s.push_str(&format!(". Last event: {e}"));
        }
        s.push('\n');
    }
    s
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

/// Who is home, as the connection's person sees it on the home screen.
fn read_presence(core: &Core, c: &Caller, args: &Json) -> Result<Json, ApiError> {
    let _: NoArgs = parse(args)?;
    let m = lock(&core.model);
    let v = crate::presence::household_json(&m, &c.home, &c.principal());
    let mut text = match v["occupancy"].as_str() {
        Some("nobody_home") => "Nobody who lives here is home.".to_owned(),
        Some("everyone_asleep") => "Everyone who lives here and is home is asleep.".to_owned(),
        Some(_) => match v["residents_home"].as_u64() {
            Some(0) => "Everyone who lives here has left; the home is being confirmed empty.".to_owned(),
            Some(n) => format!(
                "{} who live here {} home.",
                plural(n as usize, "person"),
                if n == 1 { "is" } else { "are" }
            ),
            None => String::new(),
        },
        None => String::new(),
    };
    if let Some(at) = v["emptying"]["at"].as_str().and_then(parse_rfc3339) {
        text.push_str(&format!(
            " It counts as empty at {} unless something moves.",
            local(&m, &c.home, at)
        ));
    }
    if let Some(n) = v["visitors_home"].as_u64().filter(|n| *n > 0) {
        text.push_str(&format!(" {} visiting.", plural(n as usize, "visitor")));
    }
    if let Some(u) = v["holiday"]["until"].as_str() {
        text.push_str(&format!(" On holiday until {u}."));
    }
    for p in v["people"].as_array().into_iter().flatten() {
        let pr = &p["presence"];
        let since = pr["since"]
            .as_str()
            .and_then(parse_rfc3339)
            .map(|t| format!(" since {}", local(&m, &c.home, t)))
            .unwrap_or_default();
        let asleep = if pr["asleep"] == true { ", asleep" } else { "" };
        let role = if p["role"] == "visitor" { ", visits" } else { "" };
        text.push_str(&format!(
            "
- {} [{}]: {}{since}{asleep}{role}",
            p["name"].as_str().unwrap_or_default(),
            p["id"].as_str().unwrap_or_default(),
            match pr["state"].as_str() {
                Some("home") => "home",
                Some("away") => "away",
                _ => "not known",
            }
        ));
    }
    Ok(result(text.trim().to_owned(), v))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListArgs {
    list: Option<String>,
    kind: Option<String>,
    #[serde(default)]
    done: bool,
}

/// A list's items, the home's main list of a kind when none is named
/// (lists/out.rs).
fn read_list(core: &Core, c: &Caller, args: &Json) -> Result<Json, ApiError> {
    let a: ListArgs = parse(args)?;
    let (text, v) = crate::lists::out::read_for_assistant(
        core,
        &c.principal(),
        a.list.as_deref(),
        a.kind.as_deref(),
        a.done,
    )?;
    Ok(result(text, v))
}

fn list_places(core: &Core, c: &Caller, args: &Json) -> Result<Json, ApiError> {
    let _: NoArgs = parse(args)?;
    let m = lock(&core.model);
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut without = 0;
    for d in m.devices.values().filter(|d| sees(&m, c, &d.id)) {
        match &d.place {
            Some(p) => *counts.entry(p.as_str()).or_default() += 1,
            None => without += 1,
        }
    }
    let name = m.home_name(&c.home);
    let home = if name.is_empty() {
        "the home".to_owned()
    } else {
        format!("“{name}”")
    };
    let mut text = format!("Places of {home}:\n");
    let mut places = Vec::new();
    for p in m.places_sorted().into_iter().filter(|p| p.home == c.home) {
        let n = counts.get(p.id.as_str()).copied().unwrap_or(0);
        let depth = m.place_chain(&p.id).len().saturating_sub(1);
        text.push_str(&format!(
            "{}{} [{}], {}: {}\n",
            "  ".repeat(depth),
            p.name,
            p.id,
            p.kind,
            plural(n, "device")
        ));
        let mut j = json!({ "id": p.id, "name": p.name, "type": p.kind, "devices": n });
        if let Some(par) = &p.parent {
            j["parent"] = json!(par);
        }
        places.push(j);
    }
    if without > 0 {
        text.push_str(&format!("{} without a place.\n", plural(without, "device")));
    }
    Ok(result(
        text,
        json!({ "places": places, "without_place": without }),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeviceFilter {
    place: Option<String>,
    kind: Option<String>,
    capability: Option<String>,
    name: Option<String>,
    cursor: Option<String>,
}

fn list_devices(core: &Core, c: &Caller, args: &Json) -> Result<Json, ApiError> {
    let f: DeviceFilter = parse(args)?;
    let start = cursor(f.cursor.as_deref())?;
    let cat = Catalogue::get();
    let m = lock(&core.model);
    if let Some(p) = &f.place
        && !m.places.contains_key(p)
    {
        return Err(ApiError::not_found("place"));
    }
    let needle = f.name.as_ref().map(|n| n.to_lowercase());
    let mut list: Vec<(String, &DeviceRec)> = m
        .devices
        .values()
        .filter(|d| sees(&m, c, &d.id) && !energy_off(&m, d))
        .filter(|d| {
            f.place
                .as_ref()
                .is_none_or(|pl| d.place.as_ref().is_some_and(|dp| m.place_contains(pl, dp)))
        })
        .filter(|d| {
            f.kind
                .as_ref()
                .is_none_or(|k| &d.kind == k || d.info.parts.iter().any(|p| &d.part_kind(&p.part) == k))
        })
        .filter(|d| {
            f.capability.as_ref().is_none_or(|cap| {
                d.info
                    .parts
                    .iter()
                    .any(|p| p.capabilities.iter().any(|pc| &pc.capability == cap))
            })
        })
        .filter(|d| needle.as_ref().is_none_or(|n| d.name.to_lowercase().contains(n)))
        .map(|d| (place_name(&m, d).unwrap_or_default(), d))
        .collect();
    list.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.name.cmp(&b.1.name)));
    let total = list.len();
    let page: Vec<&DeviceRec> = list.into_iter().skip(start).take(PAGE).map(|x| x.1).collect();
    let mut text = if total == 0 {
        "No devices match.\n".to_owned()
    } else if page.len() < total {
        format!("Devices {} to {} of {}:\n", start + 1, start + page.len(), total)
    } else {
        format!("{}:\n", plural(total, "device"))
    };
    let mut out = Vec::new();
    for d in &page {
        out.push(device_json(&m, cat, d, false));
        text.push_str(&device_text(&m, cat, d, false));
    }
    let mut s = json!({ "devices": out, "total": total });
    if start + page.len() < total {
        let next = (start + page.len()).to_string();
        text.push_str(&format!("More: call again with cursor \"{next}\".\n"));
        s["next_cursor"] = json!(next);
    }
    Ok(result(text, s))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OneDevice {
    device: String,
}

fn describe_device(core: &Core, c: &Caller, args: &Json) -> Result<Json, ApiError> {
    let a: OneDevice = parse(args)?;
    let cat = Catalogue::get();
    let m = lock(&core.model);
    let d = device_of(&m, c, &a.device)?;
    Ok(result(
        device_text(&m, cat, d, true),
        json!({ "device": device_json(&m, cat, d, true) }),
    ))
}

// ------------------------------------------------------------------ history

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryArgs {
    device: String,
    part: Option<String>,
    capability: String,
    value: String,
    from: Option<String>,
    to: Option<String>,
    last: Option<String>,
    resolution: Option<String>,
}

/// At most [`MAX_POINTS`], evenly spread, the first and the last kept.
fn thin<T: Clone>(v: Vec<T>) -> (Vec<T>, bool) {
    let n = v.len();
    if n <= MAX_POINTS {
        return (v, false);
    }
    let out = (0..MAX_POINTS)
        .filter_map(|i| v.get(i * (n - 1) / (MAX_POINTS - 1)).cloned())
        .collect();
    (out, true)
}

async fn read_history(core: &Arc<Core>, c: &Caller, args: &Json) -> Result<Json, ApiError> {
    let a: HistoryArgs = parse(args)?;
    let cat = Catalogue::get();
    let (part, vid, options, title, zone, known) = {
        let m = lock(&core.model);
        let d = device_of(&m, c, &a.device)?;
        let part = part_of(d, a.part.as_deref())?;
        let pc = d.part_capability(&part, &a.capability).ok_or_else(|| {
            ApiError::invalid(
                "/capability",
                format!("part {part} has no capability {}", a.capability),
            )
        })?;
        if !d.values_of(pc).contains(&a.value) {
            return Err(ApiError::invalid(
                "/value",
                format!("{} has no value {}", a.capability, a.value),
            ));
        }
        let key: ValueNames = (d.id.clone(), part.clone(), a.capability.clone(), a.value.clone());
        let options = pc.limits.get(&a.value).and_then(|l| l.options.clone());
        let title = format!(
            "{}.{} of {} [{}]",
            a.capability,
            a.value,
            target_words(&m, d, &part),
            d.id
        );
        // Where the value's last stored reading or change is to be looked
        // for, as a number and as a state.
        let known = (
            history::known_report(&m, &key, false),
            history::known_report(&m, &key, true),
        );
        (
            part,
            m.value_ids.get(&key).copied(),
            options,
            title,
            m.tz_of(&c.home).name.clone(),
            known,
        )
    };
    let def = cat
        .capability(&a.capability)
        .and_then(|x| x.value(&a.value))
        .cloned()
        .ok_or_else(|| ApiError::not_found("value"))?;
    let now = now_ms();
    let to = match &a.to {
        Some(t) => {
            parse_rfc3339(t).ok_or_else(|| ApiError::invalid("/to", "an RFC 3339 instant is needed"))?
        }
        None => now,
    };
    let from = match (&a.from, &a.last) {
        (Some(f), _) => {
            parse_rfc3339(f).ok_or_else(|| ApiError::invalid("/from", "an RFC 3339 instant is needed"))?
        }
        (None, Some(l)) => {
            to - parse_duration(l)
                .filter(|d| *d > 0)
                .ok_or_else(|| ApiError::invalid("/last", "an ISO 8601 duration such as PT6H is needed"))?
        }
        (None, None) => to - DAY,
    };
    if from >= to {
        return Err(ApiError::invalid("/from", "the start must be before the end"));
    }
    let span = to - from;
    let numeric = def.kind.is_numeric();
    let res = match a.resolution.as_deref() {
        Some(r @ ("raw" | "5m" | "1h")) => r,
        Some(_) => return Err(ApiError::invalid("/resolution", "raw, 5m or 1h")),
        None if !numeric || span <= 6 * HOUR => "raw",
        None if span <= 3 * DAY => "5m",
        None => "1h",
    };
    if !numeric && res != "raw" {
        return Err(ApiError::invalid(
            "/resolution",
            "a state has its changes only (raw)",
        ));
    }
    let longest = match (numeric, res) {
        (false, _) => STATE_SPAN,
        (true, "raw") => RAW_SPAN,
        (true, "5m") => FIVE_MIN_SPAN,
        _ => HOUR_SPAN,
    };
    if span > longest {
        return Err(ApiError::invalid(
            "/from",
            format!("{res} history covers at most {}", format_duration(longest)),
        ));
    }
    let unit = def.unit.clone();
    let mut s = json!({
        "device": a.device, "part": part, "capability": a.capability, "value": a.value,
        "from": format_rfc3339(from), "to": format_rfc3339(to), "resolution": res,
    });
    if let Some(u) = &unit {
        s["unit"] = json!(u);
    }
    let limit = history::MAX_POINTS;
    let m_tz = core.home_time_zone(&c.home);
    let at = |t: i64| {
        let c = m_tz.civil(t);
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            c.year, c.month, c.day, c.hour, c.minute
        )
    };
    let v = |x: f64| data_text(cat, unit.as_deref(), &Data::Number(x));
    let mut text = format!("{title}, {} to {} ({zone}), ", at(from), at(to));
    let Some(vid) = vid else {
        text.push_str("nothing recorded.");
        s["points"] = json!([]);
        s["statistics"] = json!({ "count": 0 });
        return Ok(result(text, s));
    };
    // What is not written yet, read on the database thread beside the
    // files, as the history API reads it.
    let shared = core.history.clone();
    if !numeric {
        let rows = core
            .db
            .call(move |dbs| history::read_raw_states(dbs, &shared, vid, (from, to), limit, known.1))
            .await?;
        let options = options.unwrap_or_else(|| def.options.clone());
        let boolean = def.kind == ValueType::Boolean;
        let state = |x: i64| -> String {
            if boolean {
                (x != 0).to_string()
            } else {
                usize::try_from(x)
                    .ok()
                    .and_then(|i| options.get(i).cloned())
                    .unwrap_or_else(|| "unknown".into())
            }
        };
        let end = to.min(now);
        let mut time_in: BTreeMap<String, i64> = BTreeMap::new();
        for (i, (t, x)) in rows.iter().enumerate() {
            let next = rows.get(i + 1).map(|r| r.0).unwrap_or(end).min(end);
            let d = next - (*t).max(from);
            if d > 0 {
                *time_in.entry(state(*x)).or_default() += d;
            }
        }
        let changes: Vec<(i64, String)> = rows.iter().map(|(t, x)| (*t, state(*x))).collect();
        let count = changes.iter().filter(|(t, _)| *t > from).count();
        let (shown, thinned) = thin(changes);
        let times: Vec<String> = time_in
            .iter()
            .map(|(k, d)| format!("{k} {}", format_duration(*d)))
            .collect();
        text.push_str(&format!(
            "{}; time in each state: {}.\n",
            plural(count, "change"),
            if times.is_empty() {
                "none".into()
            } else {
                times.join(", ")
            }
        ));
        for (t, x) in &shown {
            text.push_str(&format!("{} {x}\n", at(*t)));
        }
        s["changes"] = json!(
            shown
                .iter()
                .map(|(t, x)| json!([
                    format_rfc3339(*t),
                    if boolean { json!(x == "true") } else { json!(x) }
                ]))
                .collect::<Vec<_>>()
        );
        s["statistics"] = json!({
            "changes": count,
            "time_in": time_in.iter().map(|(k, d)| (k.clone(), json!(format_duration(*d)))).collect::<Map<String, Json>>(),
        });
        if thinned {
            s["thinned"] = json!(true);
        }
        return Ok(result(text, s));
    }
    if res == "raw" {
        let rows = core
            .db
            .call(move |dbs| history::read_raw_numbers(dbs, &shared, vid, (from, to), limit, known.0))
            .await?;
        let nums: Vec<f64> = rows.iter().filter_map(|r| r.1).collect();
        let stats = if nums.is_empty() {
            json!({ "count": 0 })
        } else {
            let min = nums.iter().copied().fold(f64::MAX, f64::min);
            let max = nums.iter().copied().fold(f64::MIN, f64::max);
            let mean = nums.iter().sum::<f64>() / nums.len() as f64;
            let first = nums.first().copied().unwrap_or(0.0);
            let last = nums.last().copied().unwrap_or(0.0);
            text.push_str(&format!(
                "{}: minimum {}, maximum {}, mean {}, first {}, last {}.\n",
                plural(nums.len(), "reading"),
                v(min),
                v(max),
                v(mean),
                v(first),
                v(last)
            ));
            json!({ "count": nums.len(), "min": min, "max": max, "mean": mean, "first": first, "last": last })
        };
        if nums.is_empty() {
            text.push_str("no readings.\n");
        }
        let (shown, thinned) = thin(rows);
        for (t, x) in &shown {
            text.push_str(&format!(
                "{} {}\n",
                at(*t),
                x.map(v).unwrap_or_else(|| "no reading".into())
            ));
        }
        s["points"] = json!(
            shown
                .iter()
                .map(|(t, x)| json!([format_rfc3339(*t), x]))
                .collect::<Vec<_>>()
        );
        s["statistics"] = stats;
        if thinned {
            s["thinned"] = json!(true);
        }
        return Ok(result(text, s));
    }
    let hour = res == "1h";
    let total = matches!(def.statistics.as_deref(), Some("total" | "net"));
    let read = core
        .db
        .call(move |dbs| history::read_series(dbs, &shared, vid, (from, to), hour, limit))
        .await?;
    let rows = read.rows;
    let per = match read.hourly_before {
        // 5-minute rows are kept 10 days; hourly rows stand for older ones.
        Some(t) => {
            s["hourly_before"] = json!(format_rfc3339(t));
            format!("5 minutes (per hour before {})", at(t))
        }
        None if hour => "hour".to_owned(),
        None => "5 minutes".to_owned(),
    };
    if total {
        let sum: f64 = rows.iter().filter_map(|r| r.sum).sum();
        text.push_str(&format!(
            "{} per {per}: in all {}.\n",
            plural(rows.len(), "sum"),
            v(sum)
        ));
        s["statistics"] = json!({ "count": rows.len(), "sum": sum });
    } else {
        let means: Vec<f64> = rows.iter().filter_map(|r| r.mean).collect();
        if means.is_empty() {
            text.push_str("no readings.\n");
            s["statistics"] = json!({ "count": 0 });
        } else {
            let min = rows.iter().filter_map(|r| r.min).fold(f64::MAX, f64::min);
            let max = rows.iter().filter_map(|r| r.max).fold(f64::MIN, f64::max);
            // Each row weighs as long as its period: an hourly row read for
            // 5 minutes no longer kept as twelve of them.
            let len = |start: i64| {
                if hour || read.hourly_before.is_some_and(|b| start < b) {
                    HOUR
                } else {
                    5 * homesm_base::time::MINUTE
                }
            };
            let (time, weighted) = rows
                .iter()
                .filter_map(|r| Some((len(r.start) as f64, r.mean?)))
                .fold((0.0, 0.0), |(t, w), (l, m)| (t + l, w + l * m));
            let mean = weighted / time;
            let first = means.first().copied().unwrap_or(0.0);
            let last = rows.iter().rev().find_map(|r| r.last.or(r.mean)).unwrap_or(0.0);
            text.push_str(&format!(
                "{} per {per}: minimum {}, maximum {}, mean {}, first {}, last {}.\n",
                plural(means.len(), "mean"),
                v(min),
                v(max),
                v(mean),
                v(first),
                v(last)
            ));
            s["statistics"] = json!({ "count": means.len(), "min": min, "max": max, "mean": mean, "first": first, "last": last });
        }
    }
    let (shown, thinned) = thin(rows);
    let mut points = Vec::new();
    for r in &shown {
        // A row's flags, after its figures, in words.
        let words = history::flag_words(r.flags);
        let said = if words.is_empty() {
            String::new()
        } else {
            format!(" ({})", words.join(", "))
        };
        let mut p = if total {
            text.push_str(&format!(
                "{} {}{said}\n",
                at(r.start),
                r.sum.map(v).unwrap_or_else(|| "none".into())
            ));
            vec![json!(format_rfc3339(r.start)), json!(r.sum)]
        } else {
            let f = |x: Option<f64>| x.map(v).unwrap_or_else(|| "none".into());
            text.push_str(&format!(
                "{} mean {}, min {}, max {}{said}\n",
                at(r.start),
                f(r.mean),
                f(r.min),
                f(r.max)
            ));
            vec![
                json!(format_rfc3339(r.start)),
                json!(r.mean),
                json!(r.min),
                json!(r.max),
            ]
        };
        if !words.is_empty() {
            p.push(json!(words));
        }
        points.push(Json::Array(p));
    }
    s["points"] = json!(points);
    if thinned {
        s["thinned"] = json!(true);
    }
    Ok(result(text, s))
}

// ------------------------------------------------------------------ activity

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ActivityArgs {
    device: Option<String>,
    place: Option<String>,
    rule: Option<String>,
    before: Option<String>,
    limit: Option<usize>,
}

async fn read_activity(core: &Arc<Core>, c: &Caller, args: &Json) -> Result<Json, ApiError> {
    let a: ActivityArgs = parse(args)?;
    let limit = a.limit.unwrap_or(30).clamp(1, PAGE);
    let before = match &a.before {
        Some(b) => b
            .strip_prefix("a_")
            .and_then(|x| x.parse::<i64>().ok())
            .ok_or_else(|| ApiError::invalid("/before", "the next_cursor of an answer is needed"))?,
        None => i64::MAX,
    };
    let devices: Option<HashSet<String>> = {
        let m = lock(&core.model);
        if let Some(d) = &a.device {
            device_of(&m, c, d)?;
        }
        if a.place.as_ref().is_some_and(|pl| !m.places.contains_key(pl)) {
            return Err(ApiError::not_found("place"));
        }
        (a.place.is_some() || !c.read_all).then(|| {
            m.devices
                .values()
                .filter(|d| {
                    a.place
                        .as_ref()
                        .is_none_or(|pl| d.place.as_ref().is_some_and(|dp| m.place_contains(pl, dp)))
                })
                .filter(|d| c.read_all || sees(&m, c, &d.id))
                .map(|d| d.id.clone())
                .collect()
        })
    };
    let device_homes = lock(&core.model)
        .devices
        .values()
        .map(|d| (d.id.clone(), d.home.clone()))
        .collect();
    let shared = {
        let m = lock(&core.model);
        m.devices
            .keys()
            .filter(|d| crate::building::shared(&m, &c.home, d).is_some())
            .cloned()
            .collect()
    };
    let filter = history::ActivityFilter {
        home: Some(c.home.clone()),
        device_homes,
        shared,
        device: a.device.clone(),
        devices,
        rule: a.rule.clone(),
        person: None,
    };
    // What is not written yet and the files, read together on the
    // database thread: a batch being written is in one of them.
    let shared = core.history.clone();
    let mut entries = core
        .db
        .call(move |dbs| {
            let mut entries: Vec<ActivityRow> = lock(&shared)
                .unwritten_activity()
                .filter(|x| x.id < before && filter.matches(x))
                .take(limit)
                .cloned()
                .collect();
            if entries.len() < limit {
                let need = limit - entries.len();
                let start = entries.last().map(|x| x.id).unwrap_or(before);
                for x in history::read_activity(dbs, &filter, start, need, now_ms())? {
                    if !entries.iter().any(|e| e.id == x.id) {
                        entries.push(x);
                    }
                }
            }
            Ok(entries)
        })
        .await?;
    entries.sort_by_key(|x| -x.id);
    entries.truncate(limit);
    // A command another home of the building sent is the building's, as on the API.
    let entries: Vec<ActivityRow> = entries.iter().map(|e| e.as_seen_in(&c.home)).collect();
    // Names of rules, routines and scenes first: the engine is locked
    // before the model, never after.
    let mut docs: HashMap<(String, String), String> = HashMap::new();
    for e in &entries {
        let pair = match (e.cause_by.as_deref(), e.what.as_str()) {
            (Some(k @ ("rule" | "routine" | "scene")), _) => e.cause_id.clone().map(|id| (k.to_owned(), id)),
            _ => None,
        };
        if let Some((k, id)) = pair
            && !docs.contains_key(&(k.clone(), id.clone()))
            && let Some(n) = crate::automation::name_of(core, &c.home, &k, &id)
        {
            docs.insert((k, id), n);
        }
    }
    let m = lock(&core.model);
    let mut text = if entries.is_empty() {
        "Nothing in the activity log matches.\n".to_owned()
    } else {
        format!("{}, newest first:\n", plural(entries.len(), "entry"))
    };
    for e in &entries {
        text.push_str(&activity_line(&m, &c.home, &docs, e));
        text.push('\n');
    }
    let mut s = json!({ "entries": entries.iter().map(ActivityRow::json).collect::<Vec<_>>() });
    if entries.len() == limit
        && let Some(last) = entries.last()
    {
        let next = format!("a_{}", last.id);
        text.push_str(&format!("Older entries: call again with before \"{next}\".\n"));
        s["next_cursor"] = json!(next);
    }
    Ok(result(text, s))
}

fn cause_words(m: &Model, docs: &HashMap<(String, String), String>, e: &ActivityRow) -> String {
    let id = e.cause_id.clone().unwrap_or_default();
    match e.cause_by.as_deref() {
        Some("person") => {
            let who = m
                .people
                .get(&id)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| "someone".into());
            if e.parent.as_deref().is_some_and(|p| p.starts_with("t_")) {
                let name = e
                    .data
                    .as_deref()
                    .and_then(|d| serde_json::from_str::<Json>(d).ok())
                    .and_then(|d| d["assistant"].as_str().map(str::to_owned));
                match name {
                    Some(n) => format!("by the AI assistant “{n}” for {who}"),
                    None => format!("by an AI assistant for {who}"),
                }
            } else {
                format!("by {who}")
            }
        }
        Some(k @ ("rule" | "routine" | "scene")) => match docs.get(&(k.to_owned(), id.clone())) {
            Some(n) => format!("by the {k} “{n}” [{id}]"),
            None => format!("by the {k} {id}"),
        },
        Some("device") => match m.devices.get(&id) {
            Some(d) => format!("by {} [{id}]", d.name),
            None => format!("by the device {id}"),
        },
        Some("module") => format!("by the module {id}"),
        Some("building") => "by the building".into(),
        _ => "by HomeSM".into(),
    }
}

fn activity_line(m: &Model, home: &str, docs: &HashMap<(String, String), String>, e: &ActivityRow) -> String {
    let cat = Catalogue::get();
    let mut s = local(m, home, e.t);
    if let Some(d) = &e.device {
        let name = m
            .devices
            .get(d)
            .map(|x| x.name.clone())
            .unwrap_or_else(|| d.clone());
        s.push_str(&format!(" {name} [{d}]"));
        if let Some(p) = &e.part
            && m.devices.get(d).is_some_and(|x| x.info.parts.len() > 1)
        {
            s.push_str(&format!(" part {p}"));
        }
        s.push(':');
    }
    let cap = e.capability.clone().unwrap_or_default();
    let value = e.value.clone().unwrap_or_default();
    let data: Option<Json> = e.data.as_deref().and_then(|d| serde_json::from_str(d).ok());
    let what = match e.what.as_str() {
        "command" => {
            let args = data
                .as_ref()
                .map(|d| d["args"].clone())
                .filter(|a| a.as_object().is_some_and(|o| !o.is_empty()))
                .map(|a| format!(" {a}"))
                .unwrap_or_default();
            format!("command {cap}.{value}{args}")
        }
        "change" => {
            let d = data
                .as_ref()
                .and_then(|d| serde_json::from_value::<Data>(d.clone()).ok())
                .unwrap_or(Data::Null);
            format!(
                "{cap}.{value} became {}",
                data_text(cat, unit_of(cat, &cap, &value).as_deref(), &d)
            )
        }
        "event" => format!("{cap} {value}"),
        _ => e.text.clone().unwrap_or_else(|| e.what.clone()),
    };
    s.push_str(&format!(" {what}"));
    if let Some(o) = &e.outcome {
        s.push_str(&format!(", {o}"));
    }
    if let Some(ev) = data.as_ref().and_then(|d| d["evidence"].as_str()) {
        s.push_str(&format!(" ({ev})"));
    }
    s.push_str(&format!(", {}", cause_words(m, docs, e)));
    s
}

// ------------------------------------------------------------------ automations

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum DocType {
    Rule,
    Routine,
    Scene,
}

impl DocType {
    fn as_str(self) -> &'static str {
        match self {
            DocType::Rule => "rule",
            DocType::Routine => "routine",
            DocType::Scene => "scene",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AutomationList {
    #[serde(rename = "type")]
    kind: Option<DocType>,
    cursor: Option<String>,
}

fn state_words(core: &Core, home: &str, state: &Json) -> String {
    let mut s = Vec::new();
    if let Some(t) = state["last_run"].as_str().and_then(parse_rfc3339) {
        let m = lock(&core.model);
        s.push(format!(
            "last ran {}{}",
            local(&m, home, t),
            state["last_result"]
                .as_str()
                .map(|r| format!(" ({r})"))
                .unwrap_or_default()
        ));
    } else {
        s.push("not run yet".into());
    }
    if state["running"].as_u64().is_some_and(|n| n > 0) {
        s.push("running now".into());
    }
    if state["broken"] == true {
        s.push("has problems and does not run".into());
    }
    if state["protected"] == true {
        s.push("commands a lock, an alarm, a garage door or a gate".into());
    }
    if let Some(a) = state["draft"]["assistant"].as_str() {
        s.push(format!(
            "a draft of the AI assistant “{a}” that no person has approved yet"
        ));
    }
    s.join(", ")
}

fn list_automations(core: &Arc<Core>, c: &Caller, args: &Json) -> Result<Json, ApiError> {
    let a: AutomationList = parse(args)?;
    let start = cursor(a.cursor.as_deref())?;
    let kinds = match a.kind {
        Some(k) => vec![k],
        None => vec![DocType::Rule, DocType::Routine, DocType::Scene],
    };
    let mut all = Vec::new();
    for k in kinds {
        for e in crate::automation::list(core, &c.home, k.as_str()) {
            let d = &e["document"];
            all.push(json!({
                "type": k.as_str(), "id": d["id"], "name": d["name"],
                "enabled": d["enabled"] != false, "state": e["state"],
            }));
        }
    }
    let total = all.len();
    let page: Vec<Json> = all.into_iter().skip(start).take(PAGE).collect();
    let mut text = if total == 0 {
        "There are no rules, routines or scenes.\n".to_owned()
    } else {
        format!("{} in all:\n", plural(total, "automation"))
    };
    for x in &page {
        text.push_str(&format!(
            "- {} “{}” [{}]: {}, {}\n",
            x["type"].as_str().unwrap_or(""),
            x["name"].as_str().unwrap_or(""),
            x["id"].as_str().unwrap_or(""),
            if x["enabled"] == true { "on" } else { "off" },
            state_words(core, &c.home, &x["state"])
        ));
    }
    let mut s = json!({ "automations": page, "total": total });
    if start + PAGE < total {
        let next = (start + PAGE).to_string();
        text.push_str(&format!("More: call again with cursor \"{next}\".\n"));
        s["next_cursor"] = json!(next);
    }
    Ok(result(text, s))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OneDoc {
    #[serde(rename = "type")]
    kind: DocType,
    id: String,
}

fn read_automation(core: &Arc<Core>, c: &Caller, args: &Json) -> Result<Json, ApiError> {
    let a: OneDoc = parse(args)?;
    let mut e = crate::automation::entry_of(core, &c.home, a.kind.as_str(), &a.id)
        .ok_or_else(|| ApiError::not_found(a.kind.as_str()))?;
    // An assistant changes no automation: it reads a webhook's id in its
    // own drafts only.
    let own = homesm_rules::DocKind::parse(a.kind.as_str())
        .is_some_and(|k| crate::drafts::own(core, c, k, &a.id).is_ok());
    if !own {
        e = crate::automation::without_webhooks(e);
    }
    let doc = &e["document"];
    let text = format!(
        "The {} “{}” [{}]: {}, {}.\nIts document:\n{}\n",
        a.kind.as_str(),
        doc["name"].as_str().unwrap_or(""),
        a.id,
        if doc["enabled"] != false { "on" } else { "off" },
        state_words(core, &c.home, &e["state"]),
        doc
    );
    Ok(result(
        text,
        json!({ "type": a.kind.as_str(), "id": a.id, "document": doc, "state": e["state"] }),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TraceArgs {
    #[serde(rename = "type")]
    kind: DocType,
    id: String,
    limit: Option<usize>,
}

fn read_traces(core: &Arc<Core>, c: &Caller, args: &Json) -> Result<Json, ApiError> {
    let a: TraceArgs = parse(args)?;
    let limit = a.limit.unwrap_or(5).clamp(1, MAX_TRACES);
    // Calendar text in them at the person's level, on the assistant's
    // surface; an AI connection reads no conversation: a message's facts
    // are hidden.
    let traces = crate::automation::traces_as(
        core,
        &c.home,
        a.kind.as_str(),
        &a.id,
        Some(&c.person),
        None,
        crate::calendar::Surface::Ai,
    )
    .ok_or_else(|| ApiError::not_found(a.kind.as_str()))?;
    let traces: Vec<Json> = traces
        .as_array()
        .map(|t| t.iter().take(limit).cloned().collect())
        .unwrap_or_default();
    let name = crate::automation::name_of(core, &c.home, a.kind.as_str(), &a.id).unwrap_or_default();
    let m = lock(&core.model);
    let when = |v: &Json| {
        v.as_str()
            .and_then(parse_rfc3339)
            .map(|t| local(&m, &c.home, t))
            .unwrap_or_else(|| "-".into())
    };
    let mut text = if traces.is_empty() {
        format!(
            "The {} “{name}” [{}] has no recent runs.\n",
            a.kind.as_str(),
            a.id
        )
    } else {
        format!(
            "Recent runs of the {} “{name}” [{}], newest first:\n",
            a.kind.as_str(),
            a.id
        )
    };
    for t in &traces {
        text.push_str(&format!(
            "- {} from {} to {}: {}{}",
            t["run"].as_str().unwrap_or(""),
            when(&t["started"]),
            when(&t["ended"]),
            t["result"].as_str().unwrap_or(""),
            if t["dry"] == true { " (dry)" } else { "" }
        ));
        if let Some(tr) = t["trigger"]["id"].as_str() {
            text.push_str(&format!("; trigger {tr}"));
        }
        if let Some(f) = t["trigger"]["facts"].as_object()
            && !f.is_empty()
        {
            text.push_str(&format!(" {}", Json::Object(f.clone())));
        }
        if t["condition"].is_object() {
            text.push_str(&format!(
                "; condition {}",
                match t["condition"]["result"].as_bool() {
                    Some(true) => "held",
                    Some(false) => "did not hold",
                    None => "had no result",
                }
            ));
        }
        let steps: Vec<String> = t["steps"]
            .as_array()
            .map(|s| {
                s.iter()
                    .map(|x| {
                        let mut w = format!(
                            "{} {}",
                            x["id"].as_str().unwrap_or(""),
                            x["result"].as_str().unwrap_or("")
                        );
                        if let Some(n) = x["note"].as_str() {
                            w.push_str(&format!(" ({n})"));
                        }
                        w
                    })
                    .collect()
            })
            .unwrap_or_default();
        if !steps.is_empty() {
            text.push_str(&format!("; steps: {}", steps.join(", ")));
        }
        text.push('\n');
    }
    Ok(result(
        text,
        json!({ "type": a.kind.as_str(), "id": a.id, "traces": traces }),
    ))
}

// ------------------------------------------------------------------ control

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommandArgs {
    device: String,
    part: Option<String>,
    capability: String,
    command: String,
    #[serde(default)]
    args: Map<String, Json>,
}

async fn send_command(core: &Arc<Core>, c: &Caller, args: &Json, conf: Confirmation) -> Step {
    match command_step(core, c, args, conf).await {
        Ok(s) => s,
        Err(e) => Step::Done(error_result(e)),
    }
}

async fn command_step(
    core: &Arc<Core>,
    c: &Caller,
    args: &Json,
    conf: Confirmation,
) -> Result<Step, ApiError> {
    let a: CommandArgs = parse(args)?;
    let cat = Catalogue::get();
    let (part, question, what) = {
        let m = lock(&core.model);
        let d = device_of(&m, c, &a.device)?;
        let part = part_of(d, a.part.as_deref())?;
        if c.device_right(&m, &d.id) < Right::Control {
            return Err(ApiError::forbidden("you may not control this device"));
        }
        let kind = d.part_kind(&part);
        let protected = cat.is_protected_kind(&kind);
        if protected && !c.rights.protected_kinds {
            return Err(ApiError::forbidden(
                "commands to locks, alarms, garage doors and gates need a right this person does not have",
            ));
        }
        let def = cat
            .capability(&a.capability)
            .and_then(|x| x.command(&a.command))
            .ok_or_else(|| ApiError::unsupported(format!("{} has no command {}", a.capability, a.command)))?;
        if d.part_capability(&part, &a.capability).is_none() {
            return Err(ApiError::unsupported(format!(
                "part {part} has no capability {}",
                a.capability
            )));
        }
        let target = target_words(&m, d, &part);
        let question = protected.then(|| Question {
            message: format!(
                "The AI assistant “{}” asks to send “{}” to {target}. Allow it?",
                c.conn_name, def.title
            ),
            title: format!("{}: {target}", def.title),
        });
        let with = if a.args.is_empty() {
            String::new()
        } else {
            format!(" with {}", Json::Object(a.args.clone()))
        };
        (
            part,
            question,
            format!("{} on {target} [{}]{with}", def.title, d.id),
        )
    };
    if let (Some(q), Confirmation::None) = (question, conf) {
        return Ok(Step::Confirm(q));
    }
    let mut rx = core.bus.subscribe();
    let op = commands::command(
        core,
        &c.who(),
        &a.device,
        &part,
        &a.capability,
        &a.command,
        &a.args,
        commands::DEFAULT_TIMEOUT_MS,
        c.cause(),
        None,
    )
    .await?;
    let op = settle(core, &mut rx, op).await;
    let state = op["state"].as_str().unwrap_or("running").to_owned();
    let detail = op["error"]
        .as_str()
        .or(op["evidence"].as_str())
        .map(|e| format!(" ({})", e.trim_end_matches('.')))
        .unwrap_or_default();
    let text = match state.as_str() {
        "confirmed" => format!("Done: {what}. The device confirmed it{detail}."),
        "sent" => format!("Sent: {what}. This device does not confirm commands{detail}."),
        "failed" => format!("Failed: {what}{detail}."),
        "unknown" => format!("Sent: {what}. No confirmation came before the deadline{detail}."),
        _ => format!("Sent: {what}. No outcome yet after 10 seconds; read_activity shows it later."),
    };
    let mut r = result(text, json!({ "operation": op, "device": a.device, "part": part }));
    if state == "failed" {
        r["isError"] = json!(true);
    }
    Ok(Step::Done(r))
}

/// The operation once it has ended, or as it is after [`WAIT_MS`].
async fn settle(
    core: &Core,
    rx: &mut tokio::sync::broadcast::Receiver<Arc<crate::events::Event>>,
    op: Json,
) -> Json {
    let id = op["id"].as_str().unwrap_or_default().to_owned();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(WAIT_MS);
    let mut last = op;
    loop {
        if let Some(o) = lock(&core.ops).get(&id).map(crate::ops::Op::json) {
            last = o;
        }
        if !matches!(last["state"].as_str(), Some("queued" | "running")) {
            return last;
        }
        match tokio::time::timeout_at(deadline, rx.recv()).await {
            Err(_) | Ok(Err(RecvError::Closed)) => return last,
            Ok(Err(RecvError::Lagged(_))) => {}
            Ok(Ok(ev)) => {
                if matches!(ev.topic, Topic::Operations { .. }) && ev.data["id"] == id.as_str() {
                    last = ev.data.clone();
                }
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunArgs {
    #[serde(rename = "type")]
    kind: DocType,
    id: String,
    args: Option<Json>,
    #[serde(default)]
    dry: bool,
}

fn run_automation(core: &Arc<Core>, c: &Caller, args: &Json, conf: Confirmation) -> Step {
    match run_step(core, c, args, conf) {
        Ok(s) => s,
        Err(e) => Step::Done(error_result(e)),
    }
}

fn run_step(core: &Arc<Core>, c: &Caller, args: &Json, conf: Confirmation) -> Result<Step, ApiError> {
    let a: RunArgs = parse(args)?;
    if a.kind == DocType::Rule {
        return Err(ApiError::invalid("/type", "a routine or a scene"));
    }
    if c.rights.widest() < Right::Control {
        return Err(ApiError::forbidden("you may not run automations"));
    }
    let kind = a.kind.as_str();
    let e =
        crate::automation::entry_of(core, &c.home, kind, &a.id).ok_or_else(|| ApiError::not_found(kind))?;
    if let Some(k) = homesm_rules::DocKind::parse(kind) {
        crate::drafts::refuse_run(core, &c.home, k, &a.id, a.dry)?;
    }
    let name = e["document"]["name"].as_str().unwrap_or(&a.id).to_owned();
    let verb = if a.kind == DocType::Scene {
        "apply the scene"
    } else {
        "run the routine"
    };
    if e["state"]["protected"] == true && !a.dry {
        if !c.rights.protected_kinds {
            return Err(ApiError::forbidden(
                "it commands a lock, an alarm, a garage door or a gate, which needs a right this person does not have",
            ));
        }
        if conf == Confirmation::None {
            return Ok(Step::Confirm(Question {
                message: format!(
                    "The AI assistant “{}” asks to {verb} “{name}”, which commands a lock, an alarm, a garage door or a gate. Allow it?",
                    c.conn_name
                ),
                title: format!("{verb} “{name}”"),
            }));
        }
    }
    let run = crate::automation::run_for(core, &c.home, kind, &a.id, a.args.as_ref(), a.dry, c.cause())?;
    let text = if a.dry {
        format!(
            "Worked out what the {kind} “{name}” [{}] would do, sending nothing (run {run}). read_traces shows it.",
            a.id
        )
    } else {
        format!(
            "Started: {verb} “{name}” [{}] (run {run}). read_traces shows how it goes.",
            a.id
        )
    };
    Ok(Step::Done(result(
        text,
        json!({ "type": kind, "id": a.id, "run": run, "dry": a.dry }),
    )))
}

/// The tool names, for the tests.
#[cfg(test)]
pub fn names() -> std::collections::HashSet<String> {
    defs()
        .iter()
        .filter_map(|t| t["name"].as_str().map(str::to_owned))
        .collect()
}
