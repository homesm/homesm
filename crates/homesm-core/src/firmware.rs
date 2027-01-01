//! Firmware updates of devices (docs/contracts/api.md, "Firmware updates";
//! docs/contracts/module-protocol.md, "Firmware updates").
//!
//! What a module says of a device's firmware is part of the device's
//! inventory entry (`DeviceRec::info.firmware`), kept like the rest of it.
//! Here: looking for updates (when a person asks, and once a day), installing
//! one, following it to its end, and its entry in the activity log. The
//! update that runs on a device, or the last one that ended, is the
//! device's [`Run`] (`DeviceRec::firmware_run`, in memory); the checks in
//! progress are [`Firmware`]'s. Each also has an operation, for the person
//! who started it. A device whose firmware is too old for its module
//! (`DeviceRec::info.firmware_required`, "Firmware too old") is listed in
//! the summary and refused commands ([`too_old_error`]).

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use homesm_base::catalogue::Catalogue;
use homesm_base::time::{HOUR, MINUTE, SECOND, format_duration, format_rfc3339, now_ms};
use homesm_base::{Cause, CauseBy};
use homesm_protocol::{self as proto, code, method};
use serde::Deserialize;
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Body, Principal, R, St, accepted, ok, visible_device};
use crate::core::{Core, lock};
use crate::events::Topic;
use crate::looks;
use crate::model::{DeviceRec, Right};
use crate::ops::Op;

/// Updates in progress in the home; one per device.
pub const MAX_UPDATES: usize = 32;
/// Checks in progress.
pub const MAX_CHECKS: usize = 8;
/// A check that has not ended by then ends `unknown`.
const CHECK_MS: i64 = 10 * MINUTE;
/// An update that has not ended by then ends `unknown`, and its module is
/// asked to stop it.
const UPDATE_MS: i64 = 24 * HOUR;
/// A snapshot read this soon after an update started may not show it yet.
const START_GRACE_MS: i64 = 30 * SECOND;
/// The installed firmware a device reports this soon after an update to
/// that version ended `done` is that update: it gets no entry of its own.
const SAME_UPDATE_MS: i64 = 10 * MINUTE;
/// The longest text kept of what a module says of an update.
const MAX_TEXT: usize = 300;

/// An update that runs on a device, or the last one that ended there.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    /// Its operation.
    pub op: String,
    /// The version it installs.
    pub version: String,
    /// The version installed when it started.
    pub from: Option<String>,
    /// `queued` or `running`; then `done`, `failed`, `cancelled` or `unknown`.
    pub state: String,
    pub progress: Option<f64>,
    pub evidence: Option<String>,
    pub error: Option<String>,
    pub started: i64,
    pub ended: Option<i64>,
    /// Who started it, for its activity entry and its operation.
    pub cause: Cause,
    pub person: Option<String>,
}

impl Run {
    pub fn running(&self) -> bool {
        self.ended.is_none()
    }
}

/// A check in progress: the modules asked, and those that have not ended.
#[derive(Debug)]
struct Check {
    op: String,
    /// A check of every device of the modules asked, or of one device.
    device: Option<String>,
    asked: usize,
    waiting: BTreeSet<String>,
    /// Whether a module looked; what the modules said they found, and why
    /// they could not look.
    looked: bool,
    found: Vec<String>,
    errors: Vec<String>,
    person: Option<String>,
}

/// The checks in progress (`Core::firmware`).
#[derive(Debug, Default)]
pub struct Firmware {
    checks: Vec<Check>,
}

// ------------------------------------------------------------------ what modules report

/// The installed firmware of a device as updates name it: the module's
/// `firmware.installed`, else `versions.software`.
pub fn installed(info: &proto::Device) -> Option<&str> {
    info.firmware
        .as_ref()
        .and_then(|f| f.installed.as_deref())
        .or_else(|| info.versions.as_ref().and_then(|v| v.software.as_deref()))
}

fn clip(s: &mut Option<String>, chars: usize) {
    if let Some(x) = s {
        if x.chars().count() > chars {
            *x = x.chars().take(chars).collect();
        }
        if x.trim().is_empty() {
            *s = None;
        }
    }
}

fn clipped(s: &str, chars: usize) -> String {
    s.chars().take(chars).collect()
}

fn op_id_ok(op: &str) -> bool {
    (1..=64).contains(&op.len())
        && op
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// Holds what a module says of a device's firmware to the protocol's
/// limits: longer texts are cut, an address that is not `https://` and a
/// duration out of range are left out.
pub fn bound(info: &mut proto::Device) {
    if let Some(r) = info.firmware_required.as_deref_mut() {
        bound_required(r);
    }
    let Some(fw) = info.firmware.as_deref_mut() else {
        return;
    };
    clip(&mut fw.installed, proto::MAX_FIRMWARE_VERSION);
    if let Some(u) = fw.updating.as_mut() {
        u.version = clipped(&u.version, proto::MAX_FIRMWARE_VERSION);
    }
    if fw.updating.as_ref().is_some_and(|u| !op_id_ok(&u.op)) {
        fw.updating = None;
    }
    if let Some(u) = fw.update.as_mut() {
        u.version = clipped(&u.version, proto::MAX_FIRMWARE_VERSION);
        clip(&mut u.notes, proto::MAX_FIRMWARE_NOTES);
        if u.notes_url.as_ref().is_some_and(|a| {
            !a.starts_with("https://")
                || a.len() > proto::MAX_FIRMWARE_NOTES_URL
                || a.contains(char::is_whitespace)
        }) {
            u.notes_url = None;
        }
        if u.duration_s
            .is_some_and(|d| d == 0 || d > proto::MAX_FIRMWARE_DURATION_S)
        {
            u.duration_s = None;
        }
    }
    if fw.update.as_ref().is_some_and(|u| u.version.trim().is_empty()) {
        fw.update = None;
    }
}

/// Holds what a module says of a device too old for it to the protocol's
/// limits: longer texts are cut, empty ones and an address that is not
/// `https://` are left out. The version stays: the device is too old all
/// the same.
fn bound_required(r: &mut proto::FirmwareRequired) {
    r.version = clipped(&r.version, proto::MAX_FIRMWARE_VERSION);
    clip(&mut r.installed, proto::MAX_FIRMWARE_VERSION);
    clip(&mut r.name, crate::model::MAX_NAME);
    clip(&mut r.model, MAX_MODEL);
    if r.help_url.as_ref().is_some_and(|a| {
        !a.starts_with("https://")
            || a.len() > proto::MAX_FIRMWARE_NOTES_URL
            || a.contains(char::is_whitespace)
    }) {
        r.help_url = None;
    }
}

/// The longest product name kept of a device too old (`FirmwareRequired.model`).
const MAX_MODEL: usize = 100;

/// Whether a device's firmware is too old for its module: it is shown and
/// not used (docs/contracts/api.md, "Firmware too old").
pub fn too_old(d: &DeviceRec) -> bool {
    d.info.firmware_required.is_some()
}

/// The error of a command to a device whose firmware is too old.
pub fn too_old_error() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "firmware_too_old",
        "this device's firmware is too old for its module: update it first",
    )
}

/// `Device.firmware` of the API, for a device whose module can update it.
pub fn json(d: &DeviceRec) -> Option<Json> {
    let fw = d.info.firmware.as_deref()?;
    let mut v = json!({});
    if let Some(i) = &fw.installed {
        v["installed"] = json!(i);
    }
    if let Some(u) = &fw.update {
        let mut x = json!({ "version": u.version });
        if let Some(s) = u.size {
            x["size"] = json!(s);
        }
        if let Some(n) = &u.notes {
            x["notes"] = json!(n);
        }
        if let Some(a) = &u.notes_url {
            x["notes_url"] = json!(a);
        }
        if let Some(s) = u.duration_s {
            x["duration"] = json!(format_duration(i64::from(s) * SECOND));
        }
        for (k, on) in [
            ("sleepy", u.sleepy),
            ("keep_powered", u.keep_powered),
            ("may_unpair", u.may_unpair),
        ] {
            if on {
                x[k] = json!(true);
            }
        }
        v["update"] = x;
    }
    if let Some(t) = fw.checked_at {
        v["checked_at"] = json!(format_rfc3339(t));
    }
    if let Some(r) = d.firmware_run.as_deref() {
        if r.running() {
            let mut u = json!({
                "operation": r.op, "version": r.version, "state": r.state,
                "started": format_rfc3339(r.started),
            });
            if let Some(p) = r.progress {
                u["progress"] = json!(p);
            }
            if let Some(e) = &r.evidence {
                u["evidence"] = json!(e);
            }
            v["updating"] = u;
        } else {
            let mut l = json!({
                "operation": r.op, "version": r.version, "state": r.state,
                "ended": format_rfc3339(r.ended.unwrap_or(r.started)),
            });
            if let Some(f) = &r.from {
                l["from"] = json!(f);
            }
            if let Some(e) = &r.error {
                l["error"] = json!(e);
            }
            v["last"] = l;
        }
    }
    Some(v)
}

/// What a module's inventory said, after the core took it in: each changed
/// device's installed firmware before and after, and whether it was a full
/// snapshot. Records a firmware that changed outside HomeSM, takes up an
/// update the core does not know (it restarted while the update ran), and
/// after a snapshot ends the updates the module no longer runs.
pub fn inventory(
    core: &Arc<Core>,
    module: &str,
    full: bool,
    versions: Vec<(String, Option<String>, Option<String>)>,
) {
    let now = now_ms();
    let cause = Cause::new(CauseBy::Module, module);
    for (device, before, after) in versions {
        let (Some(before), Some(after)) = (before, after) else {
            continue;
        };
        if before == after {
            continue;
        }
        // An update through HomeSM has its own entry.
        let ours = lock(&core.model)
            .devices
            .get(&device)
            .and_then(|d| d.firmware_run.as_deref())
            .is_some_and(|r| {
                r.running()
                    || (r.state == "done"
                        && r.version == after
                        && r.ended.is_some_and(|e| now - e < SAME_UPDATE_MS))
            });
        if ours {
            continue;
        }
        core.activity(
            "firmware",
            Some(&device),
            None,
            None,
            Some(&after),
            Some(&json!({ "state": "changed", "version": after, "from": before })),
            None,
            Some(&cause),
            Some(format!("firmware changed from {before} to {after}")),
        );
    }
    // Updates the module runs that the core does not follow, and (after a
    // snapshot) those the core follows that the module no longer runs.
    let mut adopt: Vec<(String, String, String, Option<String>)> = Vec::new();
    let mut gone: Vec<(String, bool)> = Vec::new();
    {
        let m = lock(&core.model);
        for d in m.devices.values().filter(|d| d.module == module) {
            let updating = d.info.firmware.as_ref().and_then(|f| f.updating.as_ref());
            let run = d.firmware_run.as_deref();
            match (updating, run) {
                (Some(u), r) if r.is_none_or(|r| r.op != u.op) && u.op.starts_with("op_") => {
                    adopt.push((
                        d.id.clone(),
                        u.op.clone(),
                        u.version.clone(),
                        installed(&d.info).map(str::to_owned),
                    ));
                }
                (u, Some(r))
                    if full
                        && r.running()
                        && u.is_none_or(|u| u.op != r.op)
                        && now - r.started > START_GRACE_MS =>
                {
                    gone.push((d.id.clone(), installed(&d.info) == Some(r.version.as_str())));
                }
                _ => {}
            }
        }
    }
    for (device, op, version, from) in adopt {
        take_up(core, module, &device, &op, &version, from, &cause);
    }
    for (device, has_it) in gone {
        if has_it {
            end_update(
                core,
                &device,
                "done",
                Some("the device reports the new firmware".into()),
                None,
            );
        } else {
            end_update(
                core,
                &device,
                "unknown",
                Some("the module no longer runs the update; it did not say how it ended".into()),
                None,
            );
        }
    }
}

/// Follows an update a module runs that the core has no record of: the
/// core restarted while it ran.
fn take_up(
    core: &Arc<Core>,
    module: &str,
    device: &str,
    op: &str,
    version: &str,
    from: Option<String>,
    cause: &Cause,
) {
    let now = now_ms();
    let run = Run {
        op: op.to_owned(),
        version: version.to_owned(),
        from,
        state: "running".into(),
        progress: None,
        evidence: None,
        error: None,
        started: now,
        ended: None,
        cause: cause.clone(),
        person: None,
    };
    {
        let mut m = lock(&core.model);
        let Some(d) = m.devices.get_mut(device) else {
            return;
        };
        d.firmware_run = Some(Box::new(run));
    }
    let mut o = Op::new("firmware_update", cause.clone(), None);
    o.id = op.to_owned();
    o.module = Some(module.to_owned());
    o.device = Some(device.to_owned());
    o.deadline = Some(now + UPDATE_MS);
    let j = o.json();
    lock(&core.ops).insert(o);
    core.wake.notify_one();
    core.bus.send(Topic::Operations { person: None }, j);
    core.device_changed(device);
}

// ------------------------------------------------------------------ operations

/// Whether an operation may be one of firmware: of its kinds, or one the
/// core no longer lists. Commands, by far the most, go on at once.
fn maybe_ours(core: &Core, op: &str) -> bool {
    lock(&core.ops)
        .get(op)
        .is_none_or(|o| o.kind.starts_with("firmware_"))
}

/// An operation update from a module for a check or an update of
/// firmware. Answers whether it was one.
pub fn operation(core: &Arc<Core>, module: &str, upd: &proto::Operation) -> bool {
    if !maybe_ours(core, &upd.op) {
        return false;
    }
    let check = lock(&core.firmware).checks.iter().any(|c| c.op == upd.op);
    if check {
        if upd.state.is_final() {
            let looked = upd.state == proto::OpState::Done;
            let error = (!looked).then(|| {
                upd.error
                    .clone()
                    .unwrap_or_else(|| format!("the check ended {}", upd.state.as_str()))
            });
            check_ended(core, &upd.op, module, looked, upd.evidence.clone(), error);
        }
        return true;
    }
    let device = lock(&core.model)
        .devices
        .values()
        .find(|d| {
            d.module == module
                && d.firmware_run
                    .as_deref()
                    .is_some_and(|r| r.op == upd.op && r.running())
        })
        .map(|d| d.id.clone());
    let Some(device) = device else {
        return false;
    };
    if upd.state.is_final() {
        let state = match upd.state {
            proto::OpState::Done | proto::OpState::Confirmed => "done",
            proto::OpState::Cancelled => "cancelled",
            proto::OpState::Failed => "failed",
            _ => "unknown",
        };
        end_update(core, &device, state, upd.evidence.clone(), upd.error.clone());
    } else {
        progress(core, &device, upd);
    }
    true
}

/// An operation of firmware that the core ends itself: its deadline passed,
/// a person stopped it. Answers whether it was one.
pub fn finish(
    core: &Arc<Core>,
    op: &str,
    state: &str,
    evidence: Option<String>,
    error: Option<String>,
) -> bool {
    if !maybe_ours(core, op) {
        return false;
    }
    let check = {
        let mut f = lock(&core.firmware);
        f.checks
            .iter()
            .position(|c| c.op == op)
            .map(|i| f.checks.remove(i))
    };
    if let Some(c) = check {
        let j = {
            let mut ops = lock(&core.ops);
            ops.get_mut(op).filter(|o| !o.is_final()).map(|o| {
                o.finish(state, evidence, error);
                o.json()
            })
        };
        if let Some(j) = j {
            core.bus.send(Topic::Operations { person: c.person }, j);
        }
        return true;
    }
    let found = lock(&core.model)
        .devices
        .values()
        .find(|d| {
            d.firmware_run
                .as_deref()
                .is_some_and(|r| r.op == op && r.running())
        })
        .map(|d| (d.id.clone(), d.module.clone()));
    let Some((device, module)) = found else {
        return false;
    };
    end_update(core, &device, state, evidence, error);
    if state == "unknown" {
        // The core gave up on it: the module is asked to stop it.
        let (core, op) = (core.clone(), op.to_owned());
        tokio::spawn(async move {
            let _ = core
                .host
                .call(
                    &module,
                    method::OPERATION_CANCEL,
                    json!({ "op": op }),
                    proto::REQUEST_TIMEOUT_MS,
                )
                .await;
        });
    }
    true
}

/// The progress of an update: passed on when its whole per cent, its state
/// or what the module says it does changes.
fn progress(core: &Arc<Core>, device: &str, upd: &proto::Operation) {
    let (changed, op, person) = {
        let mut m = lock(&core.model);
        let Some(r) = m
            .devices
            .get_mut(device)
            .and_then(|d| d.firmware_run.as_deref_mut())
        else {
            return;
        };
        let seen = |r: &Run| (r.state.clone(), r.progress.map(f64::floor), r.evidence.clone());
        let before = seen(r);
        r.state = upd.state.as_str().into();
        if let Some(p) = upd.progress {
            r.progress = Some(p.clamp(0.0, 100.0));
        }
        if let Some(e) = &upd.evidence {
            r.evidence = Some(clipped(e, MAX_TEXT));
        }
        (seen(r) != before, r.op.clone(), r.person.clone())
    };
    if !changed {
        return;
    }
    core.device_changed(device);
    let j = {
        let mut ops = lock(&core.ops);
        ops.get_mut(&op).filter(|o| !o.is_final()).map(|o| {
            o.state = upd.state.as_str().into();
            if let Some(p) = upd.progress {
                o.progress = Some(p.clamp(0.0, 100.0));
            }
            if let Some(e) = &upd.evidence {
                o.evidence = Some(clipped(e, MAX_TEXT));
            }
            o.json()
        })
    };
    if let Some(j) = j {
        core.bus.send(Topic::Operations { person }, j);
    }
}

/// Ends the update that runs on a device: its record, its operation, the
/// device on screens and an entry in the activity log.
pub fn end_update(
    core: &Arc<Core>,
    device: &str,
    state: &str,
    evidence: Option<String>,
    error: Option<String>,
) {
    let evidence = evidence.map(|e| clipped(&e, MAX_TEXT));
    let error = error.map(|e| clipped(&e, MAX_TEXT));
    let run = {
        let mut m = lock(&core.model);
        let Some(r) = m
            .devices
            .get_mut(device)
            .and_then(|d| d.firmware_run.as_deref_mut())
            .filter(|r| r.running())
        else {
            return;
        };
        r.state = state.into();
        r.ended = Some(now_ms());
        if evidence.is_some() {
            r.evidence = evidence.clone();
        }
        if error.is_some() {
            r.error = error.clone();
        }
        if state == "done" {
            r.progress = Some(100.0);
        }
        r.clone()
    };
    let j = {
        let mut ops = lock(&core.ops);
        ops.get_mut(&run.op).filter(|o| !o.is_final()).map(|o| {
            o.progress = run.progress;
            o.finish(state, evidence, error);
            o.json()
        })
    };
    if let Some(j) = j {
        core.bus.send(
            Topic::Operations {
                person: run.person.clone(),
            },
            j,
        );
    }
    core.device_changed(device);
    let outcome = match state {
        "done" => Some("confirmed"),
        "failed" => Some("failed"),
        "unknown" => Some("unknown"),
        _ => None,
    };
    let mut data = json!({ "state": state, "version": run.version });
    if let Some(f) = &run.from {
        data["from"] = json!(f);
    }
    if let Some(e) = &run.error {
        data["error"] = json!(e);
    }
    let v = &run.version;
    let text = match state {
        "done" => format!("firmware updated to {v}"),
        "failed" => format!(
            "firmware update to {v} failed: {}",
            run.error.as_deref().unwrap_or("no reason given")
        ),
        "cancelled" => format!("firmware update to {v} stopped"),
        _ => format!("firmware update to {v}: how it ended is not known"),
    };
    core.activity(
        "firmware",
        Some(device),
        None,
        None,
        Some(v),
        Some(&data),
        outcome,
        Some(&run.cause),
        Some(text),
    );
}

// ------------------------------------------------------------------ checking

/// The modules that update firmware (they offered `firmware`), or only the
/// running ones.
fn firmware_modules(core: &Core, running_only: bool) -> Vec<String> {
    lock(&core.host.mods)
        .values()
        .filter(|m| m.offers.iter().any(|o| o == proto::offer::FIRMWARE))
        .filter(|m| !running_only || m.state == "running" || m.state == "degraded")
        .map(|m| m.id.clone())
        .collect()
}

/// The check of every device in progress that asked `module`, if any.
fn all_check(core: &Core, module: Option<&str>) -> Option<String> {
    let op = lock(&core.firmware)
        .checks
        .iter()
        .find(|c| c.device.is_none() && module.is_none_or(|m| c.waiting.contains(m)))
        .map(|c| c.op.clone())?;
    lock(&core.ops).get(&op).map(|o| o.json()).map(|_| op)
}

fn op_json(core: &Core, op: &str) -> Json {
    lock(&core.ops).get(op).map(Op::json).unwrap_or(Json::Null)
}

/// Asks every running module that updates firmware about all its devices;
/// a check of every device in progress is answered with itself.
pub async fn check_all(core: &Arc<Core>, cause: Cause, person: Option<String>) -> Result<Json, ApiError> {
    let modules = firmware_modules(core, true);
    if modules.is_empty() {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "module_unavailable",
            "no module that updates firmware runs",
        ));
    }
    if let Some(op) = all_check(core, None) {
        return Ok(op_json(core, &op));
    }
    looks::made(core, looks::For::Firmware).await;
    start_check(core, modules, None, cause, person).await
}

/// Asks the device's module about one device.
pub async fn check_device(core: &Arc<Core>, p: &Principal, device: &str) -> Result<Json, ApiError> {
    let (module, mdev) = {
        let m = lock(&core.model);
        let d = m
            .devices
            .get(device)
            .ok_or_else(|| ApiError::not_found("device"))?;
        if d.info.firmware.is_none() {
            return Err(ApiError::unsupported(
                "its module does not update this device's firmware",
            ));
        }
        (d.module.clone(), d.module_device.clone())
    };
    if !core.host.is_running(&module) {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "module_unavailable",
            format!("the module {module} is not running"),
        ));
    }
    if let Some(op) = all_check(core, Some(&module)) {
        return Ok(op_json(core, &op));
    }
    let same = lock(&core.firmware)
        .checks
        .iter()
        .find(|c| c.device.as_deref() == Some(device))
        .map(|c| c.op.clone());
    if let Some(op) = same {
        return Ok(op_json(core, &op));
    }
    start_check(
        core,
        vec![module],
        Some((device.to_owned(), mdev)),
        p.cause(),
        Some(p.person.clone()),
    )
    .await
}

async fn start_check(
    core: &Arc<Core>,
    modules: Vec<String>,
    device: Option<(String, String)>,
    cause: Cause,
    person: Option<String>,
) -> Result<Json, ApiError> {
    if lock(&core.firmware).checks.len() >= MAX_CHECKS {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "limit_reached",
            format!("{MAX_CHECKS} checks are in progress"),
        ));
    }
    let mut op = Op::new("firmware_check", cause, person.clone());
    op.device = device.as_ref().map(|(d, _)| d.clone());
    op.deadline = Some(now_ms() + CHECK_MS);
    op.progress = Some(0.0);
    let id = op.id.clone();
    lock(&core.ops).insert(op);
    core.wake.notify_one();
    lock(&core.firmware).checks.push(Check {
        op: id.clone(),
        device: device.as_ref().map(|(d, _)| d.clone()),
        asked: modules.len(),
        waiting: modules.iter().cloned().collect(),
        looked: false,
        found: Vec::new(),
        errors: Vec::new(),
        person: person.clone(),
    });
    for m in &modules {
        let mut params = json!({ "op": id });
        if let Some((_, mdev)) = &device {
            params["device"] = json!(mdev);
        }
        if let Err(e) = core
            .host
            .call(m, method::FIRMWARE_CHECK, params, proto::REQUEST_TIMEOUT_MS)
            .await
        {
            let why = if e.code == code::METHOD_NOT_FOUND {
                "it cannot look for updates".to_owned()
            } else {
                e.message
            };
            check_ended(core, &id, m, false, None, Some(why));
        }
    }
    let j = op_json(core, &id);
    core.bus.send(Topic::Operations { person }, j.clone());
    Ok(j)
}

/// A module's part of a check ended; the check ends when every module's has.
fn check_ended(
    core: &Arc<Core>,
    op: &str,
    module: &str,
    looked: bool,
    evidence: Option<String>,
    error: Option<String>,
) {
    let (progress, ended, person) = {
        let mut f = lock(&core.firmware);
        let Some(i) = f.checks.iter().position(|c| c.op == op) else {
            return;
        };
        let c = &mut f.checks[i];
        if !c.waiting.remove(module) {
            return;
        }
        c.looked |= looked;
        if let Some(e) = evidence {
            c.found.push(clipped(&e, MAX_TEXT));
        }
        if let Some(e) = error {
            c.errors.push(format!("{module}: {}", clipped(&e, MAX_TEXT)));
        }
        let progress = (c.asked - c.waiting.len()) as f64 * 100.0 / c.asked.max(1) as f64;
        let person = c.person.clone();
        if c.waiting.is_empty() {
            (progress, Some(f.checks.remove(i)), person)
        } else {
            (progress, None, person)
        }
    };
    let j = {
        let mut ops = lock(&core.ops);
        ops.get_mut(op).filter(|o| !o.is_final()).map(|o| {
            o.progress = Some(progress);
            if let Some(c) = &ended {
                let state = if c.looked { "done" } else { "failed" };
                let evidence = (!c.found.is_empty()).then(|| clipped(&c.found.join(" "), MAX_TEXT));
                let error = (!c.errors.is_empty()).then(|| clipped(&c.errors.join("; "), MAX_TEXT));
                o.finish(state, evidence, error);
            }
            o.json()
        })
    };
    if let Some(j) = j {
        core.bus.send(Topic::Operations { person }, j);
    }
}

// ------------------------------------------------------------------ installing

/// Starts the update of a device to `version`, the version of its
/// `firmware.update` the person saw.
pub async fn start_update(
    core: &Arc<Core>,
    p: &Principal,
    device: &str,
    version: &str,
) -> Result<Json, ApiError> {
    let cat = Catalogue::get();
    let now = now_ms();
    let module = lock(&core.model)
        .devices
        .get(device)
        .map(|d| d.module.clone())
        .ok_or_else(|| ApiError::not_found("device"))?;
    let module_running = core.host.is_running(&module);
    let mut op = Op::new("firmware_update", p.cause(), Some(p.person.clone()));
    let (mdev, previous) = {
        let mut m = lock(&core.model);
        let running = m
            .devices
            .values()
            .filter(|d| d.firmware_run.as_deref().is_some_and(Run::running))
            .count();
        let d = m
            .devices
            .get_mut(device)
            .ok_or_else(|| ApiError::not_found("device"))?;
        let protected = cat.is_protected_kind(&d.kind)
            || d.info
                .parts
                .iter()
                .any(|pt| cat.is_protected_kind(&d.part_kind(&pt.part)));
        if protected && !p.rights.protected_kinds {
            return Err(ApiError::forbidden(
                "this kind of device needs the right for protected kinds",
            ));
        }
        let fw = d
            .info
            .firmware
            .as_deref()
            .ok_or_else(|| ApiError::unsupported("its module does not update this device's firmware"))?;
        if d.firmware_run.as_deref().is_some_and(Run::running) {
            return Err(ApiError::conflict("the device is being updated already"));
        }
        let offer = fw
            .update
            .as_ref()
            .filter(|u| u.version == version)
            .ok_or_else(|| ApiError::conflict("no update of this version is offered for the device"))?;
        if !module_running {
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "module_unavailable",
                format!("the module {module} is not running"),
            ));
        }
        if d.info.availability == proto::Availability::Offline && !offer.sleepy {
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "device_unavailable",
                "the device cannot be reached",
            ));
        }
        if running >= MAX_UPDATES {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "limit_reached",
                format!("{MAX_UPDATES} updates are in progress"),
            ));
        }
        let run = Run {
            op: op.id.clone(),
            version: version.to_owned(),
            from: installed(&d.info).map(str::to_owned),
            state: "queued".into(),
            progress: None,
            evidence: None,
            error: None,
            started: now,
            ended: None,
            cause: p.cause(),
            person: Some(p.person.clone()),
        };
        let previous = d.firmware_run.replace(Box::new(run));
        (d.module_device.clone(), previous)
    };
    op.state = "queued".into();
    op.module = Some(module.clone());
    op.device = Some(device.to_owned());
    op.deadline = Some(now + UPDATE_MS);
    let id = op.id.clone();
    lock(&core.ops).insert(op);
    core.wake.notify_one();
    core.device_changed(device);
    let params = json!({
        "op": id, "kind": "firmware_update", "device": mdev, "options": { "version": version },
    });
    let answer = core
        .host
        .call(
            &module,
            method::OPERATION_START,
            params,
            proto::REQUEST_TIMEOUT_MS,
        )
        .await;
    if let Err(e) = answer {
        // Refused at once: it never started, and the device shows what it
        // showed before.
        {
            let mut m = lock(&core.model);
            if let Some(d) = m.devices.get_mut(device)
                && d.firmware_run.as_deref().is_some_and(|r| r.op == id)
            {
                d.firmware_run = previous;
            }
        }
        let j = {
            let mut ops = lock(&core.ops);
            ops.get_mut(&id).map(|o| {
                o.finish("failed", None, Some(clipped(&e.message, MAX_TEXT)));
                o.json()
            })
        };
        if let Some(j) = j {
            core.bus.send(
                Topic::Operations {
                    person: Some(p.person.clone()),
                },
                j,
            );
        }
        core.device_changed(device);
        return Err(match e.code {
            code::INVALID_ARGUMENTS | code::BUSY => ApiError::conflict(e.message),
            _ => ApiError::module(e),
        });
    }
    let j = op_json(core, &id);
    core.bus.send(
        Topic::Operations {
            person: Some(p.person.clone()),
        },
        j.clone(),
    );
    Ok(j)
}

// ------------------------------------------------------------------ the daily check

/// Looks for updates of every device once a day (looks.rs), for the life of the core.
pub async fn daily(core: Arc<Core>) {
    looks::every_day(&core, looks::For::Firmware, async || {
        if let Err(e) = check_all(&core, Cause::system(), None).await {
            tracing::debug!("the daily firmware check: {}", e.message);
            looks::made(&core, looks::For::Firmware).await;
        }
    })
    .await;
}

// ------------------------------------------------------------------ the API

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/firmware", get(summary))
        .route("/firmware/check", post(check_all_api))
        .route("/devices/{id}/firmware/check", post(check_device_api))
        .route("/devices/{id}/firmware/update", post(update_api))
}

async fn summary(State(core): St, Auth(p): Auth) -> R {
    let modules = firmware_modules(&core, false);
    let next = looks::next(&core, looks::For::Firmware);
    let check = all_check(&core, None).map(|op| op_json(&core, &op));
    let (updates, updating, old) = {
        let m = lock(&core.model);
        let mut updates = Vec::new();
        let mut updating = Vec::new();
        let mut old = Vec::new();
        for d in m.devices.values() {
            if d.info.firmware.is_none() && !too_old(d) {
                continue;
            }
            if p.device_right(&m, &d.id) < Right::See {
                continue;
            }
            if too_old(d) {
                old.push(d.id.clone());
            }
            let Some(fw) = d.info.firmware.as_deref() else {
                continue;
            };
            if d.firmware_run.as_deref().is_some_and(Run::running) {
                updating.push(d.id.clone());
            } else if fw.update.is_some() {
                updates.push(d.id.clone());
            }
        }
        (updates, updating, old)
    };
    let mut v = json!({
        "modules": modules, "next_check": format_rfc3339(next),
        "updates": updates, "updating": updating, "too_old": old,
    });
    if let Some(t) = core.looks.last(looks::For::Firmware) {
        v["checked"] = json!(format_rfc3339(t));
    }
    if let Some(c) = check {
        v["check"] = c;
    }
    ok(v)
}

async fn check_all_api(State(core): St, Auth(p): Auth) -> R {
    let may = if p.building {
        p.installation >= Right::Configure
    } else {
        p.is_admin() || p.rights.home >= Right::Configure
    };
    if !may {
        return Err(ApiError::forbidden(
            "you may not look for updates of every device",
        ));
    }
    let op = check_all(&core, p.cause(), Some(p.person.clone())).await?;
    accepted(op)
}

async fn check_device_api(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    visible_device(&core, &p, &id, Right::Configure)?;
    let op = check_device(&core, &p, &id).await?;
    accepted(op)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateBody {
    version: String,
}

async fn update_api(State(core): St, Auth(p): Auth, Path(id): Path<String>, Body(b): Body<UpdateBody>) -> R {
    visible_device(&core, &p, &id, Right::Configure)?;
    if b.version.is_empty() || b.version.chars().count() > proto::MAX_FIRMWARE_VERSION {
        return Err(ApiError::invalid("/version", "a version of 1 to 64 characters"));
    }
    let op = start_update(&core, &p, &id, &b.version).await?;
    accepted(op)
}

#[cfg(test)]
mod tests;
