//! An AI model's question with tools of MCP servers (`language_model`'s
//! `ask` with the argument `tools`, docs/modules/online.md). The servers
//! are devices with `mcp_tools`, named by their ids. Whoever asks must be
//! allowed to control each: the person on the command path, a rule's owner
//! (who last saved it) when the rule is saved and each time it asks. The
//! module is given its own ids for them, as for the device asked.

use std::collections::BTreeMap;

use homesm_base::{Cause, Data};
use serde_json::Value as Json;

use crate::api::{ApiError, Principal};
use crate::commands::Who;
use crate::core::{Core, lock};
use crate::model::{Model, Right};

pub const LANGUAGE_MODEL: &str = "language_model";
pub const ASK: &str = "ask";
pub const TOOLS: &str = "tools";
pub const MCP_TOOLS: &str = "mcp_tools";
/// Servers one question may use.
pub const MAX_SERVERS: usize = 4;

fn is_server(m: &Model, device: &str) -> bool {
    m.devices.get(device).is_some_and(|d| {
        d.info
            .parts
            .iter()
            .any(|p| p.capabilities.iter().any(|c| c.capability == MCP_TOOLS))
    })
}

fn named(args: &BTreeMap<String, Data>) -> Vec<String> {
    match args.get(TOOLS) {
        Some(Data::Text(t)) => t
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

/// The arguments of an `ask` as its module takes them: each server checked
/// and named by its module's id. Any other command is left as it is.
pub fn for_module(
    m: &Model,
    who: &Who,
    ai: &str,
    capability: &str,
    command: &str,
    mut args: BTreeMap<String, Data>,
) -> Result<BTreeMap<String, Data>, ApiError> {
    if capability != LANGUAGE_MODEL || command != ASK || !args.contains_key(TOOLS) {
        return Ok(args);
    }
    let servers = named(&args);
    if servers.is_empty() {
        args.remove(TOOLS);
        return Ok(args);
    }
    if servers.len() > MAX_SERVERS {
        return Err(ApiError::invalid(
            format!("/args/{TOOLS}"),
            format!("at most {MAX_SERVERS} MCP servers in one question"),
        ));
    }
    let module = m.devices.get(ai).map(|d| d.module.clone()).unwrap_or_default();
    let mut ids = Vec::new();
    for s in &servers {
        let d =
            m.devices.get(s).filter(|_| who.reaches(m, s)).ok_or_else(|| {
                ApiError::invalid(format!("/args/{TOOLS}"), format!("there is no device {s}"))
            })?;
        if !is_server(m, s) {
            return Err(ApiError::invalid(
                format!("/args/{TOOLS}"),
                format!("{s} is not an MCP server: it has no {MCP_TOOLS}"),
            ));
        }
        if d.module != module {
            return Err(ApiError::invalid(
                format!("/args/{TOOLS}"),
                format!("{s} is not a server of the module that asks the AI model"),
            ));
        }
        if m.right_of(who.person.as_deref(), &who.rights, s) < Right::Control {
            return Err(ApiError::forbidden(format!(
                "you may not use the MCP server {}",
                d.name
            )));
        }
        if !ids.contains(&d.module_device) {
            ids.push(d.module_device.clone());
        }
    }
    args.insert(TOOLS.to_owned(), Data::Text(ids.join(",")));
    Ok(args)
}

/// The MCP servers a document's `ask_ai` steps name.
fn servers_named(doc: &Json, out: &mut Vec<String>) {
    match doc {
        Json::Object(o) => {
            if o.get("do").and_then(Json::as_str) == Some("ask_ai") {
                for d in o.get(TOOLS).and_then(Json::as_array).into_iter().flatten() {
                    if let Some(d) = d.as_str()
                        && !out.iter().any(|x| x == d)
                    {
                        out.push(d.to_owned());
                    }
                }
            }
            for v in o.values() {
                servers_named(v, out);
            }
        }
        Json::Array(a) => {
            for v in a {
                servers_named(v, out);
            }
        }
        _ => {}
    }
}

/// A document whose question uses an MCP server is saved only by a person
/// who may use it: the rule asks with its owner's right.
pub fn refuse(core: &Core, p: &Principal, doc: &Json) -> Result<(), ApiError> {
    let m = lock(&core.model);
    let mut named = Vec::new();
    servers_named(doc, &mut named);
    for d in named {
        if m.devices.contains_key(&d) && p.device_right(&m, &d) < Right::Control {
            let name = m.devices.get(&d).map(|x| x.name.clone()).unwrap_or(d);
            return Err(ApiError::forbidden(format!(
                "you may not use the MCP server {name}, so a rule you save may not either"
            )));
        }
    }
    Ok(())
}

/// Whether the person who last saved the document that asks may still use
/// each MCP server its question names; why not, when not.
pub fn owner_may(
    core: &Core,
    home: &str,
    cause: &Cause,
    capability: &str,
    command: &str,
    args: &BTreeMap<String, Data>,
) -> Result<(), String> {
    if capability != LANGUAGE_MODEL || command != ASK {
        return Ok(());
    }
    let servers = named(args);
    if servers.is_empty() {
        return Ok(());
    }
    let Some(owner) = crate::automation::owner_of(core, home, cause)? else {
        return Ok(());
    };
    let m = lock(&core.model);
    let rights = m.people.get(&owner).map(|x| x.rights.clone()).unwrap_or_default();
    for s in servers {
        if m.right_of(Some(&owner), &rights, &s) < Right::Control {
            let name = m.people.get(&owner).map(|x| x.name.clone()).unwrap_or(owner);
            let server = m.devices.get(&s).map(|x| x.name.clone()).unwrap_or(s);
            return Err(format!(
                "not_allowed: {name}, who saved it, may no longer use the MCP server {server}"
            ));
        }
    }
    Ok(())
}
