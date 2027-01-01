//! The one command path (architecture.md, "Access"): every change to a
//! device, from a person, a token, a rule or the system, goes through
//! [`command`]. Rights are checked here and nowhere else; arguments are
//! checked against the catalogue and the part's own limits before anything
//! is sent.

use std::collections::BTreeMap;
use std::sync::Arc;

use homesm_base::catalogue::{ArgMax, Catalogue, CommandDef, ValueType};
use homesm_base::time::{now_ms, parse_duration, parse_rfc3339, parse_time_of_day};
use homesm_base::{Cause, Color, Data};
use homesm_protocol::{self as proto, code, method};
use serde_json::{Map, Value as Json, json};

use crate::api::ApiError;
use crate::core::{Core, lock};
use crate::events::Topic;
use crate::host::NoAnswer;
use crate::model::{Right, Rights};
use crate::ops::{Op, OpPart};

/// The longest a command may wait for its outcome.
pub const MAX_TIMEOUT_MS: u64 = 60_000;
pub const DEFAULT_TIMEOUT_MS: u64 = 10_000;

/// The module whose devices are programs on this machine: only an
/// administrator turns it on and defines them, and a person uses one only
/// with a right for its device.
pub const PROGRAMS: &str = "commands";

/// Who asks: a person (or their token), or the system and its rules.
#[derive(Debug, Clone)]
pub struct Who {
    pub person: Option<String>,
    pub rights: Rights,
    /// The home it asks in: a device of another home does not exist for
    /// it. None for the system itself, which reaches every home.
    pub home: Option<String>,
    /// A rule's command that the home's quiet hours leave as it is
    /// (`Rule::ignores_quiet_hours`).
    pub ignores_quiet_hours: bool,
    /// A command of a document a person ran by hand: theirs, as their
    /// own is (Room Lighting holds for it).
    pub by_hand: bool,
    /// The arguments whose value holds a person's words (a rule's command,
    /// where a conversation allows passing on): the activity log writes the
    /// placeholder for them (docs/contracts/rules.md, "Saved nowhere").
    pub words: Vec<String>,
}

impl Who {
    pub fn system() -> Who {
        Who {
            person: None,
            rights: Rights::administrator(),
            home: None,
            ignores_quiet_hours: false,
            by_hand: false,
            words: Vec::new(),
        }
    }
    /// A home's rules: administering that home, and only it.
    pub fn home(home: &str) -> Who {
        Who {
            person: None,
            rights: Rights::administrator(),
            home: Some(home.to_owned()),
            ignores_quiet_hours: false,
            by_hand: false,
            words: Vec::new(),
        }
    }
    /// Whether a device is in the home it asks in.
    pub fn reaches(&self, m: &crate::model::Model, device: &str) -> bool {
        self.home
            .as_deref()
            .is_none_or(|h| m.device_home(device) == Some(h))
    }
}

/// The right `who` has for a device's part where it asks: through what the
/// common areas share with the home it asks in, else its own; none for a
/// device it does not reach.
pub(crate) fn right_for(m: &crate::model::Model, who: &Who, device: &str, part: &str) -> Right {
    let shared = who
        .home
        .as_deref()
        .filter(|_| !who.reaches(m, device))
        .and_then(|h| crate::building::shared(m, h, device))
        .filter(|s| s.covers(part));
    match &shared {
        Some(s) => crate::building::shared_right(&who.rights, s.right),
        None if who.reaches(m, device) => m.right_of(who.person.as_deref(), &who.rights, device),
        None => Right::None,
    }
}

/// Checks and sends one command. Answers with the operation; its outcome
/// follows on the `operations` topic. Between the checks and the module the
/// home's quiet hours may change a rule's command ([`crate::quiet::shape`]):
/// the operation's `quiet_hours` says how. Adaptive Lighting sends a light
/// that follows its colour before the light comes on, and keeps what a
/// colour from anything else pauses ([`crate::adaptive::on_command`]).
#[allow(clippy::too_many_arguments)]
pub async fn command(
    core: &Arc<Core>,
    who: &Who,
    device: &str,
    part: &str,
    capability: &str,
    command: &str,
    args: &Map<String, Json>,
    timeout_ms: u64,
    cause: Cause,
    group: Option<String>,
) -> Result<Json, ApiError> {
    command_as(
        core,
        who,
        device,
        part,
        capability,
        command,
        args,
        timeout_ms,
        cause,
        group,
        Sender::Asker,
    )
    .await
}

/// Who a command comes from, beyond its rights.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sender {
    /// A person, a rule, a routine or an assistant: a calendar command's
    /// `copy_of` is refused.
    Asker,
    /// A write into a synced calendar through the calendars' API: a module's
    /// refusal is answered as the API's error (`meeting`,
    /// `account_write_needed`), not as a failed operation.
    Calendar,
    /// The core keeping an event's copies in step (`copy_of`).
    Copies,
}

/// [`command`], for a [`Sender`] of the core's own.
#[allow(clippy::too_many_arguments)]
pub async fn command_as(
    core: &Arc<Core>,
    who: &Who,
    device: &str,
    part: &str,
    capability: &str,
    command: &str,
    args: &Map<String, Json>,
    timeout_ms: u64,
    cause: Cause,
    group: Option<String>,
    sender: Sender,
) -> Result<Json, ApiError> {
    // Only the core asks for a copy of an event (api.md, "Synced calendars").
    if capability == crate::calendars::CAP && args.contains_key("copy_of") && sender != Sender::Copies {
        return Err(ApiError::forbidden(
            "copy_of comes from the core alone, for an event's copies",
        ));
    }
    // A child of the home changes no events of a calendar not their own, on
    // this path too (MCP, rules, POST /devices/{id}/commands): the person who
    // asks, or the one who saved the rule, routine or scene.
    if capability == crate::calendars::CAP
        && matches!(command, "add_event" | "change_event" | "remove_event")
        && sender != Sender::Copies
    {
        let person = match (&who.person, cause.by) {
            (Some(p), _) => Some(p.clone()),
            (None, homesm_base::CauseBy::Person) => cause.id.clone(),
            (None, _) => {
                let home = lock(&core.model)
                    .device_home(device)
                    .unwrap_or_default()
                    .to_owned();
                crate::automation::owner_of(core, &home, &cause).ok().flatten()
            }
        };
        if let Some(p) = person {
            let m = lock(&core.model);
            let home = m.device_home(device).unwrap_or_default().to_owned();
            if crate::calendars::kids::barred(&m, &home, &p, device) {
                return Err(ApiError::forbidden(crate::calendars::kids::BARRED));
            }
        }
    }
    let timeout_ms = timeout_ms.clamp(100, MAX_TIMEOUT_MS);
    core.homes.active();
    let cat = Catalogue::get();
    let (module, module_device, module_part, checked, turn, asked_in, quiet, told, adaptive, paused) = {
        let mut m = lock(&core.model);
        // In a building, a device the common areas share with the home asked
        // in, the part shared: with the grant's right.
        let shared = who
            .home
            .as_deref()
            .filter(|_| !who.reaches(&m, device))
            .and_then(|h| crate::building::shared(&m, h, device))
            .filter(|s| s.covers(part));
        let d = m
            .devices
            .get(device)
            .filter(|_| who.reaches(&m, device) || shared.is_some())
            .ok_or_else(|| ApiError::not_found("device"))?;
        // The hours of the home the command is asked in.
        let tz = m.tz_of(who.home.as_deref().unwrap_or(&d.home));
        if let Some(v) = &who.rights.valid
            && !v.open_at(tz, crate::demo::judged_at(core, &who.rights, tz, now_ms()))
        {
            return Err(ApiError::refused(crate::access::Refusal::OutsideHours {
                opens: v.opens_after(tz, now_ms()),
            }));
        }
        let right = right_for(&m, who, device, part);
        if right < Right::Control {
            return Err(ApiError::forbidden("you may not control this device"));
        }
        let protected_ok = who.rights.protected_kinds && shared.as_ref().is_none_or(|s| s.protected);
        if cat.is_protected_kind(&d.part_kind(part)) && !protected_ok {
            return Err(ApiError::forbidden(
                "this kind of device needs the right to command protected kinds",
            ));
        }
        let pc = d
            .part_capability(part, capability)
            .ok_or_else(|| ApiError::unsupported(format!("part {part} has no capability {capability}")))?;
        let cap = cat
            .capability(capability)
            .ok_or_else(|| ApiError::unsupported("unknown capability"))?;
        let def = cap
            .command(command)
            .ok_or_else(|| ApiError::unsupported(format!("{capability} has no command {command}")))?;
        if let Some(f) = cap.lacks_feature(command, &pc.features) {
            return Err(ApiError::unsupported(format!(
                "part {part} does not have the feature {f} that {command} needs"
            )));
        }
        let checked = check_args(def, pc, args)?;
        let checked = crate::ai_tools::for_module(&m, who, device, capability, command, checked)?;
        let quiet = crate::quiet::shape(
            &m,
            d,
            part,
            capability,
            command,
            &checked,
            &cause,
            who.ignores_quiet_hours,
            now_ms(),
        );
        let adaptive = crate::adaptive::on_command(&m, d, part, capability, command, &cause, now_ms());
        if d.waiting.is_some() {
            return Err(crate::moving::waiting_error());
        }
        // Its module does not use it until its firmware is updated: nothing is sent.
        if crate::firmware::too_old(d) {
            return Err(crate::firmware::too_old_error());
        }
        if d.info.availability == proto::Availability::Offline {
            return Err(ApiError::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "device_unavailable",
                "the device cannot be reached",
            ));
        }
        // In a building a device on a network takes the network's turn, as
        // the home that asks (turns.rs).
        let turn = d
            .info
            .network
            .clone()
            .filter(|_| m.building.on)
            .map(|n| (n, who.home.clone().unwrap_or_else(|| d.home.clone())));
        let out = (
            d.module.clone(),
            d.module_device.clone(),
            d.module_part(part).to_owned(),
            checked,
            turn,
            shared.as_ref().and(who.home.clone()),
            quiet,
        );
        let paused = adaptive.apply(&mut m, device, part, now_ms());
        // A change by hand to a light Room Lighting runs holds its room.
        let holds = crate::room_lighting::commanded(
            &mut m,
            device,
            part,
            capability,
            command,
            &cause,
            who.by_hand,
            now_ms(),
        );
        let (a, b, c, e, f, g, h) = out;
        let told = adaptive.told(command);
        (a, b, c, e, f, g, h, told, adaptive.before, (paused, holds))
    };
    let (paused, holds) = paused;
    if !holds.is_empty() {
        crate::room_lighting::held(core, holds);
    }
    if paused {
        crate::adaptive::paused_changed(core, device);
    }
    if module == crate::helpers::MODULE {
        if let Some(members) = crate::helpers::members(core, device) {
            return to_members(
                core, who, device, part, capability, command, args, timeout_ms, cause, members,
            )
            .await;
        }
        return crate::helpers::command(core, who, device, part, capability, command, checked, cause);
    }
    if module == crate::lists::MODULE {
        return crate::lists::command(core, who, device, part, capability, command, checked, cause).await;
    }
    if module == crate::calendars::MODULE {
        return crate::calendars::command::command(
            core, who, device, part, capability, command, checked, cause,
        )
        .await;
    }
    if !core.host.is_running(&module) {
        return Err(ApiError::new(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "module_unavailable",
            format!("the module {module} is not running"),
        ));
    }
    if let Some((network, home)) = &turn {
        crate::turns::take(core, &module, network, home).await?;
    }
    // Quiet hours: the arguments they allow, and a light's quiet level set
    // before it is turned on. That command is the module's only: the
    // outcome is the turning on's.
    let (checked, quiet) = match quiet {
        Some(q) => {
            if let Some((cap, cmd, args)) = q.before {
                let params = json!({
                    "op": homesm_base::ids::new("op_"), "device": module_device, "part": module_part,
                    "capability": cap, "command": cmd, "args": args, "deadline_ms": timeout_ms, "cause": cause,
                });
                if let Err(e) = core.host.call(&module, method::COMMAND, params, 5_000).await {
                    tracing::info!(
                        device,
                        "the quiet level before turning on was not sent: {}",
                        e.message
                    );
                }
            }
            (q.args, Some(q.note))
        }
        None => (checked, None),
    };
    // Adaptive Lighting: the colour of the moment, before the light comes on.
    // It is part of turning it on: the command's own cause, as quiet hours'
    // level before it is (a module that turns a light on with its level
    // puts that down to whoever turned it on).
    for (cap, cmd, args) in adaptive {
        let params = json!({
            "op": homesm_base::ids::new("op_"), "device": module_device, "part": module_part,
            "capability": cap, "command": cmd, "args": args, "deadline_ms": timeout_ms, "cause": cause,
        });
        if let Err(e) = core.host.call(&module, method::COMMAND, params, 5_000).await {
            tracing::info!(device, "the colour before turning on was not sent: {}", e.message);
        }
    }
    let mut op = Op::new("command", cause.clone(), who.person.clone());
    op.module = Some(module.clone());
    op.device = Some(device.into());
    op.part = Some(part.into());
    op.capability = Some(capability.into());
    op.command = Some(command.into());
    op.args = Some(shown_args(&cause, args));
    op.words = who.words.clone();
    op.deadline = Some(now_ms() + timeout_ms as i64);
    op.group = group;
    op.asked_in = asked_in;
    op.quiet_hours = quiet;
    let op_id = op.id.clone();
    lock(&core.ops).insert(op.clone());
    core.wake.notify_one();
    let params = json!({
        "op": op_id, "device": module_device, "part": module_part, "capability": capability,
        "command": told, "args": checked, "deadline_ms": timeout_ms, "cause": cause,
    });
    let answer = core.host.ask(&module, method::COMMAND, params, 5_000).await;
    if let Err(e) = answer {
        match &e {
            NoAnswer::Refused(e) => finish(core, &op_id, "failed", None, Some(e.message.clone())),
            // The module has it and may still carry it out: it says how it
            // ends, or its deadline does ([`deadlines`]).
            NoAnswer::Open(e) if e.code == code::BUSY && sender == Sender::Asker => {
                tracing::info!(
                    device,
                    "the module {module} has a command and has not taken it yet"
                );
            }
            // Nothing more is heard of it: its connection ended, or nobody
            // waits for its end.
            NoAnswer::Open(e) => finish(core, &op_id, "unknown", Some(e.message.clone()), None),
        }
        if sender != Sender::Asker {
            return Err(crate::calendars::synced::refusal(e.into()));
        }
    }
    let json = lock(&core.ops).get(&op_id).map(Op::json).unwrap_or(Json::Null);
    core.bus.send(
        Topic::Operations {
            person: who.person.clone(),
        },
        json.clone(),
    );
    Ok(json)
}

/// A command to a group helper goes to each of its members on this path,
/// with the person's rights, and ends with the worst of their outcomes.
#[allow(clippy::too_many_arguments)]
async fn to_members(
    core: &Arc<Core>,
    who: &Who,
    device: &str,
    part: &str,
    capability: &str,
    command: &str,
    args: &Map<String, Json>,
    timeout_ms: u64,
    cause: Cause,
    members: Vec<(String, String)>,
) -> Result<Json, ApiError> {
    let mut op = Op::new("command", cause.clone(), who.person.clone());
    op.module = Some(crate::helpers::MODULE.into());
    op.device = Some(device.into());
    op.part = Some(part.into());
    op.capability = Some(capability.into());
    op.command = Some(command.into());
    op.args = Some(shown_args(&cause, args));
    op.words = who.words.clone();
    // The members' own deadlines come first.
    op.deadline = Some(now_ms() + timeout_ms as i64 + 1000);
    // Every member is listed as queued first, so that the operation cannot
    // end before the last member has its command.
    op.parts = members
        .iter()
        .map(|(d, p)| OpPart {
            device: d.clone(),
            part: p.clone(),
            op: String::new(),
            state: "queued".into(),
            evidence: None,
        })
        .collect();
    let gid = op.id.clone();
    lock(&core.ops).insert(op);
    core.wake.notify_one();
    for (i, (d, p)) in members.into_iter().enumerate() {
        let r = Box::pin(self::command(
            core,
            who,
            &d,
            &p,
            capability,
            command,
            args,
            timeout_ms,
            cause.clone(),
            Some(gid.clone()),
        ))
        .await;
        let (op, state, evidence) = match r {
            Ok(j) => (
                j["id"].as_str().unwrap_or_default().to_owned(),
                j["state"].as_str().unwrap_or("running").to_owned(),
                j["error"].as_str().map(Into::into),
            ),
            Err(e) => (String::new(), "failed".to_owned(), Some(e.message.clone())),
        };
        if let Some(slot) = lock(&core.ops).get_mut(&gid).and_then(|g| g.parts.get_mut(i)) {
            slot.op = op;
            slot.state = state;
            slot.evidence = evidence;
        }
    }
    settle_group(core, &gid);
    let json = lock(&core.ops).get(&gid).map(Op::json).unwrap_or(Json::Null);
    core.bus.send(
        Topic::Operations {
            person: who.person.clone(),
        },
        json.clone(),
    );
    Ok(json)
}

/// Sends a command to every part of `kind` in a place; a device whose
/// firmware is too old for its module is left out, and so is a part
/// without the feature the command needs (a blind that cannot tilt).
#[allow(clippy::too_many_arguments)]
pub async fn group_command(
    core: &Arc<Core>,
    who: &Who,
    place: &str,
    kind: &str,
    inner: bool,
    capability: &str,
    command: &str,
    args: &Map<String, Json>,
    cause: Cause,
) -> Result<Json, ApiError> {
    let def = Catalogue::get()
        .capability(capability)
        .and_then(|c| c.command(command));
    let targets: Vec<(String, String)> = {
        let m = lock(&core.model);
        if !m.places.contains_key(place)
            || who
                .home
                .as_deref()
                .is_some_and(|h| m.place_home(place) != Some(h))
        {
            return Err(ApiError::not_found("place"));
        }
        m.parts_of_kind_in(place, kind, inner)
            .into_iter()
            .filter(|(d, p)| {
                m.devices
                    .get(d)
                    .filter(|d| !crate::firmware::too_old(d))
                    .and_then(|d| d.part_capability(p, capability))
                    .is_some_and(|pc| def.is_none_or(|c| c.taken_with(&pc.features)))
                    && who.reaches(&m, d)
                    && m.right_of(who.person.as_deref(), &who.rights, d) >= Right::Control
            })
            .collect()
    };
    let mut group = Op::new("group_command", cause.clone(), who.person.clone());
    let gid = group.id.clone();
    if targets.is_empty() {
        group.finish(
            "done",
            Some("there was nothing of this kind to command".into()),
            None,
        );
    }
    lock(&core.ops).insert(group);
    for (d, p) in targets {
        let r = self::command(
            core,
            who,
            &d,
            &p,
            capability,
            command,
            args,
            DEFAULT_TIMEOUT_MS,
            cause.clone(),
            Some(gid.clone()),
        )
        .await;
        let (op, state, evidence) = match r {
            Ok(j) => (
                j["id"].as_str().unwrap_or_default().to_owned(),
                j["state"].as_str().unwrap_or("running").to_owned(),
                j["error"].as_str().map(Into::into),
            ),
            Err(e) => (String::new(), "failed".to_owned(), Some(e.message.clone())),
        };
        if let Some(g) = lock(&core.ops).get_mut(&gid) {
            g.parts.push(OpPart {
                device: d,
                part: p,
                op,
                state,
                evidence,
            });
        }
    }
    settle_group(core, &gid);
    let json = lock(&core.ops).get(&gid).map(Op::json).unwrap_or(Json::Null);
    Ok(json)
}

/// Checks a command's arguments and converts them to the protocol's values.
pub fn check_args(
    def: &CommandDef,
    pc: &proto::PartCapability,
    args: &Map<String, Json>,
) -> Result<BTreeMap<String, Data>, ApiError> {
    let mut out = BTreeMap::new();
    for k in args.keys() {
        if !def.args.iter().any(|a| &a.id == k) {
            return Err(ApiError::invalid(
                format!("/args/{k}"),
                format!("{} has no argument {k}", def.id),
            ));
        }
    }
    for a in &def.args {
        let field = format!("/args/{}", a.id);
        let Some(v) = args.get(&a.id).filter(|v| !v.is_null()) else {
            if a.required {
                return Err(ApiError::invalid(field, format!("{} is needed", a.id)));
            }
            continue;
        };
        let limits = pc.limits.get(&a.id);
        let data = match a.kind {
            ValueType::Number | ValueType::Integer => {
                let n = v
                    .as_f64()
                    .ok_or_else(|| ApiError::invalid(&field, "a number is needed"))?;
                let min = limits
                    .and_then(|l| l.min)
                    .into_iter()
                    .chain(a.min)
                    .fold(f64::MIN, f64::max);
                let max_cat = match &a.max {
                    Some(ArgMax::Number(x)) => Some(*x),
                    _ => None,
                };
                let max = limits
                    .and_then(|l| l.max)
                    .into_iter()
                    .chain(max_cat)
                    .fold(f64::MAX, f64::min);
                if n < min || n > max {
                    return Err(ApiError::invalid(&field, format!("{n} is outside {min}..{max}")));
                }
                if a.kind == ValueType::Integer && n.fract() != 0.0 {
                    return Err(ApiError::invalid(&field, "a whole number is needed"));
                }
                Data::Number(n)
            }
            ValueType::Boolean => Data::Bool(
                v.as_bool()
                    .ok_or_else(|| ApiError::invalid(&field, "true or false is needed"))?,
            ),
            ValueType::Duration => {
                let s = v
                    .as_str()
                    .ok_or_else(|| ApiError::invalid(&field, "a duration such as PT2S is needed"))?;
                let ms = parse_duration(s)
                    .ok_or_else(|| ApiError::invalid(&field, "a duration such as PT2S is needed"))?;
                if let Some(ArgMax::Duration(max)) = &a.max
                    && parse_duration(max).is_some_and(|m| ms > m)
                {
                    return Err(ApiError::invalid(&field, format!("at most {max}")));
                }
                Data::Text(s.to_owned())
            }
            ValueType::Enum => {
                let s = v
                    .as_str()
                    .ok_or_else(|| ApiError::invalid(&field, "one of the options is needed"))?;
                let options: Vec<String> = limits
                    .and_then(|l| l.options.clone())
                    .or_else(|| {
                        // Options of the value of the same capability that lists them.
                        pc.limits.values().find_map(|l| l.options.clone())
                    })
                    .unwrap_or_else(|| a.options.clone());
                if !options.is_empty() && !options.iter().any(|o| o == s) {
                    return Err(ApiError::invalid(
                        &field,
                        format!("{s} is not one of the options"),
                    ));
                }
                Data::Text(s.to_owned())
            }
            ValueType::Color => {
                let c: Color = serde_json::from_value(v.clone())
                    .map_err(|_| ApiError::invalid(&field, "a colour is needed"))?;
                if !c.is_valid() {
                    return Err(ApiError::invalid(
                        &field,
                        "a colour in one form (xy, hs or rgb) is needed",
                    ));
                }
                Data::Color(c)
            }
            ValueType::Text => {
                let s = v
                    .as_str()
                    .ok_or_else(|| ApiError::invalid(&field, "a text is needed"))?;
                // A text's limit `max` is its longest length, in characters:
                // the argument's own in the catalogue (a message's 4,000),
                // else 500, and the part's when it gives a shorter one.
                let (longest, bytes) = match &a.max {
                    Some(ArgMax::Number(x)) => (x.clamp(1.0, 4000.0), 4 * x.clamp(1.0, 4000.0) as usize),
                    _ => (500.0, 500),
                };
                let max = limits.and_then(|l| l.max).map_or(longest, |m| m.min(longest)) as usize;
                if s.len() > bytes || s.chars().count() > max {
                    return Err(ApiError::invalid(&field, format!("at most {max} characters")));
                }
                Data::Text(s.to_owned())
            }
            ValueType::Instant => {
                let s = v.as_str().filter(|s| parse_rfc3339(s).is_some()).ok_or_else(|| {
                    ApiError::invalid(&field, "a time such as 2026-11-07T21:30:00Z is needed")
                })?;
                Data::Text(s.to_owned())
            }
            ValueType::TimeOfDay => {
                let s = v
                    .as_str()
                    .filter(|s| parse_time_of_day(s).is_some())
                    .ok_or_else(|| ApiError::invalid(&field, "a time of day such as 07:30 is needed"))?;
                Data::Text(s.to_owned())
            }
        };
        out.insert(a.id.clone(), data);
    }
    Ok(out)
}

/// An operation update from a module.
pub fn module_operation(core: &Arc<Core>, module: &str, upd: proto::Operation) {
    if crate::stills::operation(core, module, &upd) || crate::firmware::operation(core, module, &upd) {
        return;
    }
    let (json, person, group, finished, added) = {
        let mut ops = lock(&core.ops);
        let Some(op) = ops.get_mut(&upd.op) else { return };
        if op.module.as_deref() != Some(module) || op.is_final() {
            return;
        }
        // A synced calendar's module names the event a write added: the
        // marks the request carried are attached to it.
        let added = (op.capability.as_deref() == Some(crate::calendars::CAP)
            && op.command.as_deref() == Some("add_event"))
        .then(|| {
            upd.result
                .as_ref()
                .and_then(|r| r.get("event"))
                .and_then(Data::as_str)
                .map(str::to_owned)
        })
        .flatten();
        if let Some(p) = upd.progress {
            op.progress = Some(p);
        }
        if upd.result.is_some() {
            op.result = upd.result.clone();
        }
        // A network's map is kept before the operation says it is done.
        if op.kind == "network_map"
            && upd.state == proto::OpState::Done
            && let Some(map) = upd.map.clone()
        {
            crate::networks::map_done(core, module, op, *map);
        }
        op.finish(upd.state.as_str(), upd.evidence.clone(), upd.error.clone());
        (
            op.json(),
            op.person.clone(),
            op.group.clone(),
            op.is_final().then(|| op.clone()),
            added,
        )
    };
    core.bus.send(Topic::Operations { person }, json);
    if let Some(event) = added {
        let (core, op) = (core.clone(), upd.op.clone());
        tokio::spawn(async move { crate::calendars::synced::op_result(&core, &op, &event).await });
    }
    if let Some(op) = finished {
        ended(core, &op);
    }
    if let Some(g) = group {
        settle_group(core, &g);
    }
}

/// Ends an operation from the core's side (an error, a deadline).
pub fn finish(core: &Arc<Core>, id: &str, state: &str, evidence: Option<String>, error: Option<String>) {
    if crate::firmware::finish(core, id, state, evidence.clone(), error.clone()) {
        return;
    }
    let (json, person, group, op) = {
        let mut ops = lock(&core.ops);
        let Some(op) = ops.get_mut(id) else { return };
        if op.is_final() {
            return;
        }
        op.finish(state, evidence, error);
        (op.json(), op.person.clone(), op.group.clone(), op.clone())
    };
    core.bus.send(Topic::Operations { person }, json);
    ended(core, &op);
    if let Some(g) = group {
        settle_group(core, &g);
    }
}

/// A command's arguments as the activity log keeps them: a person's words
/// as the placeholder, never the words themselves.
fn logged_args(op: &Op) -> Option<Json> {
    let args = op.args.as_ref()?;
    Some(
        args.as_object()
            .map_or_else(|| args.clone(), |a| logged(a, &op.words)),
    )
}

/// Arguments as the activity log keeps them: the placeholder in the place
/// of each named in `words`, which hold a person's words.
pub fn logged(args: &Map<String, Json>, words: &[String]) -> Json {
    let mut a = args.clone();
    for k in words {
        if let Some(v) = a.get_mut(k) {
            let n = v.as_str().map_or(0, |t| t.chars().count());
            *v = json!(homesm_rules::words_placeholder(n));
        }
    }
    Json::Object(a)
}

/// Whether a command of this cause stays out of the activity log: Adaptive
/// Lighting's steps (A47), and what chat tells an outside channel, whose
/// line names a conversation and who writes there (chat's A38).
pub fn unlogged(cause: &Cause) -> bool {
    cause.by == homesm_base::CauseBy::System
        && matches!(
            cause.id.as_deref(),
            Some(crate::adaptive::CAUSE_ID | crate::chat::alerts::CAUSE_ID)
        )
}

/// A command's arguments as its operation keeps and shows them: for what
/// chat tells an outside channel, without its `text`, which the module
/// still gets whole.
fn shown_args(cause: &Cause, args: &Map<String, Json>) -> Json {
    let mut a = args.clone();
    if cause.by == homesm_base::CauseBy::System && cause.id.as_deref() == Some(crate::chat::alerts::CAUSE_ID)
    {
        a.remove("text");
    }
    Json::Object(a)
}

fn ended(core: &Arc<Core>, op: &Op) {
    if op.kind != "command" {
        return;
    }
    // Adaptive Lighting's steps and chat's lines to an outside channel are
    // not in the activity log.
    if unlogged(&op.cause) {
        return;
    }
    let outcome = match op.state.as_str() {
        "confirmed" => "confirmed",
        "sent" => "sent",
        "stored" => "stored",
        "failed" => "failed",
        _ => "unknown",
    };
    // A calendar command keeps only times and ids (api.md, "Logs and
    // values"); any other its arguments, a person's words as the placeholder.
    let args = match (&op.args, op.capability.as_deref()) {
        (Some(a), Some(crate::calendars::CAP)) => Some(crate::calendars::log_args(a)),
        _ => logged_args(op),
    };
    let mut data = json!({ "command": op.command, "args": args });
    if let Some(e) = &op.evidence {
        data["evidence"] = json!(e);
    }
    if let Some(e) = &op.error {
        data["error"] = json!(e);
    }
    // A flat's command to what the common areas share: the flat's entry too.
    if let Some(h) = &op.asked_in {
        data["asked_in"] = json!(h);
    }
    if let Some(q) = &op.quiet_hours {
        data["quiet_hours"] = q.clone();
    }
    // The home's surplus manager's switch: the surplus then and the load's
    // reason after it (energy/surplus.rs).
    if let Some(x) =
        crate::energy::surplus::op_data(core, &op.cause, op.device.as_deref(), op.part.as_deref())
    {
        data["surplus"] = x;
    }
    // A person's command through a connection for an AI assistant: the
    // log keeps the connection's name.
    if op.cause.by == homesm_base::CauseBy::Person
        && let Some(conn) = op.cause.parent.as_deref().filter(|p| p.starts_with("t_"))
        && let Some(name) = crate::mcp::connection_name(core, conn)
    {
        data["assistant"] = json!(name);
    }
    core.activity(
        "command",
        op.device.as_deref(),
        op.part.as_deref(),
        op.capability.as_deref(),
        op.command.as_deref(),
        Some(&data),
        Some(outcome),
        Some(&op.cause),
        None,
    );
    crate::automation::command_outcome(
        core,
        &op.id,
        outcome,
        op.evidence.as_deref().or(op.error.as_deref()),
        op.result.as_ref(),
    );
    crate::messaging::picture_taken(core, op);
    crate::room_lighting::op_ended(core, op);
    crate::speech::op_ended(core, op);
}

/// Updates a group operation from its parts; ends it when all have ended.
/// A group helper's command then ends like any command.
fn settle_group(core: &Arc<Core>, gid: &str) {
    let mut done = None;
    let json = {
        let mut ops = lock(&core.ops);
        let parts: Vec<(usize, String)> = match ops.get(gid) {
            Some(g) => g
                .parts
                .iter()
                .enumerate()
                .map(|(i, p)| (i, p.op.clone()))
                .collect(),
            None => return,
        };
        type PartState = (usize, Option<(String, Option<String>)>);
        let states: Vec<PartState> = parts
            .iter()
            .map(|(i, id)| {
                (
                    *i,
                    ops.get(id)
                        .map(|o| (o.state.clone(), o.evidence.clone().or(o.error.clone()))),
                )
            })
            .collect();
        let Some(g) = ops.get_mut(gid) else { return };
        for (i, st) in states {
            if let Some((s, e)) = st {
                g.parts[i].state = s;
                g.parts[i].evidence = e;
            }
        }
        if !g.is_final()
            && !g.parts.is_empty()
            && g.parts
                .iter()
                .all(|p| !matches!(p.state.as_str(), "queued" | "running"))
        {
            let all = |s: &str| g.parts.iter().all(|p| p.state == s);
            let state = if all("confirmed") {
                "confirmed"
            } else if g.parts.iter().any(|p| p.state == "failed") {
                "failed"
            } else if g
                .parts
                .iter()
                .all(|p| p.state == "confirmed" || p.state == "sent")
            {
                "sent"
            } else {
                "unknown"
            };
            g.finish(state, None, None);
            done = Some(g.clone());
        }
        (g.json(), g.person.clone())
    };
    core.bus.send(Topic::Operations { person: json.1 }, json.0);
    if let Some(op) = done {
        ended(core, &op);
    }
}

/// Ends commands whose deadline passed without an outcome. Runs for the
/// life of the core, sleeping until the next deadline.
pub async fn deadlines(core: Arc<Core>) {
    loop {
        let ops_next = lock(&core.ops).next_deadline();
        let auto_next = crate::automation::next_wake(&core);
        // A flat's move-out at its time shares this timer.
        let move_out = crate::building::moves::next_due(&core);
        // So do the moments quiet hours begin, where they turn down what is on,
        // and Adaptive Lighting's steps and each room's Room Lighting.
        let quiet = crate::quiet::next_due(&core);
        let adaptive = crate::adaptive::next_due(&core);
        let rooms = crate::room_lighting::next_due(&core);
        // Chat's one timer: the night, a pin's end, an erase falling due.
        let chat = crate::chat::night::next_due(&core);
        // And the end of each home's power hunt.
        let hunt = crate::energy::hunt::next_due(&core);
        // The energy's weekly line and monthly letter.
        let digest = crate::energy::digest::next_due(&core);
        // And the power-down hours' baselines, reminders and results.
        let power_down = crate::energy::power_down::next_due(&core);
        let next = [
            ops_next, auto_next, move_out, quiet, adaptive, rooms, chat, hunt, digest, power_down,
        ]
        .into_iter()
        .flatten()
        .min();
        let sleep = match next {
            Some(t) => (t - now_ms()).clamp(0, 3_600_000) as u64,
            None => 3_600_000,
        };
        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_millis(sleep)) => {}
            _ = core.wake.notified() => {}
        }
        let late = {
            let mut ops = lock(&core.ops);
            ops.expire(now_ms());
            ops.overdue(now_ms())
        };
        for id in late {
            finish(
                &core,
                &id,
                "unknown",
                Some("no answer before the deadline".into()),
                None,
            );
        }
        // Automation timers share this wake-up.
        crate::automation::tick(&core);
        crate::building::moves::due(&core);
        crate::quiet::due(&core);
        crate::adaptive::due(&core);
        crate::room_lighting::due(&core);
        crate::chat::night::due(&core);
        crate::energy::hunt::due(&core);
        crate::energy::digest::due(&core);
        crate::energy::power_down::due(&core);
    }
}
