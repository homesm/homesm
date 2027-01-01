//! Moving a home (docs/contracts/api.md, "Moving a home"): its package
//! ([`package`]), bringing one in ([`import`]), removing one that moved to
//! another installation ([`away`]) and restoring one home from a backup
//! ([`restore`]); and the devices that wait for their hardware, which the
//! last three leave behind.
//!
//! Bringing a home in and restoring one write `home.db` in one transaction
//! and then restart the core, so that the home is loaded by the code that
//! loads every home at every start, with nothing half applied in memory.
//! Nothing here runs or is kept for an installation that never uses it: a
//! package is made when asked for, and what waits to be brought in or
//! restored from is a file under `moving/` in the data folder, deleted when
//! the core starts.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::http::StatusCode;
use axum::routing::{get, post};
use homesm_protocol as proto;
use rusqlite::Connection;
use serde_json::Value as Json;

use crate::api::ApiError;
use crate::core::Core;
use crate::model::{DeviceRec, Model, WAITING, Waiting};

pub mod away;
pub mod import;
pub mod package;
pub mod restore;
#[cfg(test)]
mod tests;

/// The format of a home's package this program writes, and the newest it
/// reads. Format 2: calendars carry their owners, levels and their events'
/// privacy (`calendar` lines and the fields of `calendar_event`), so a
/// program that reads only format 1 refuses it rather than drop a private
/// flag.
pub const FORMAT: u64 = 2;
/// A package, at most; the same as a backup.
pub const MAX_PACKAGE: u64 = 2 * 1024 * 1024 * 1024;
/// One line of a package, at most.
pub const MAX_LINE: usize = 1024 * 1024;
/// What one package may hold, at most.
pub const MAX_PLACES: usize = 1000;
pub const MAX_DEVICES: usize = 1000;
pub const MAX_DOCUMENTS: usize = 1000;
pub const MAX_SCREENS: usize = 501;
pub const MAX_PEOPLE: usize = 500;
pub const MAX_ITEMS: usize = 25_000;
pub const MAX_VALUES: usize = 5000;
/// A package is sent in pieces of this size, at most this many waiting.
pub const PIECE: usize = 64 * 1024;
pub const QUEUE: usize = 2;
/// Rows of one value read from one history file at a time.
pub const ROWS: usize = 5000;
/// History lines written in one call of the writer.
pub const BATCH: usize = 2000;

/// The kinds of address that name one piece of hardware wherever it is: a
/// device of the same module with one of these, or the same id within the
/// module, is the same hardware. Addresses local to one network (a Z-Wave
/// or Matter node, an IP address) are not.
const ADDRESSES: [&str; 4] = ["zigbee_ieee", "mac", "serial", "vendor"];

/// The core's own modules: their devices have no hardware.
pub(crate) fn own_module(m: &str) -> bool {
    m == crate::helpers::MODULE
        || m == crate::lists::MODULE
        || m == crate::machine::MODULE
        || m == crate::radar::MODULE
        || m == crate::energy::device::MODULE
}

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/package", get(package::get))
        .route(
            "/installation/import",
            get(import::check).post(import::upload).delete(import::withdraw),
        )
        .route("/installation/import/run", post(import::run))
        .route(
            "/installation/homes/{id}/move-away",
            get(away::check).post(away::run),
        )
        .route("/system/backups/uploaded", post(restore::upload))
        .route("/system/backups/{id}/homes", get(restore::homes))
        .route("/system/backups/{id}/homes/{home}", get(restore::check))
        .route("/system/backups/{id}/homes/{home}/restore", post(restore::run))
}

/// Where what waits to be brought in or restored from is kept.
pub(crate) fn folder(data: &Path) -> PathBuf {
    data.join("moving")
}

/// At start: nothing waits any more.
pub fn clean(data: &Path) {
    let _ = std::fs::remove_dir_all(folder(data));
}

// ------------------------------------------------------------------ devices that wait

/// The error of a command to a device that waits for its hardware.
pub fn waiting_error() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "waiting_for_hardware",
        "this device waits for its hardware: pair it again or put a new one in its place",
    )
}

/// Marks the devices that wait for their hardware, at start.
pub fn load_waiting(home: &Connection, m: &mut Model) -> rusqlite::Result<()> {
    let mut st = home.prepare("SELECT device, since, why FROM device_waiting")?;
    let rows: HashMap<String, (i64, String)> = st
        .query_map([], |r| Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?))))?
        .flatten()
        .collect();
    for d in m.devices.values_mut() {
        if d.module_device.starts_with(WAITING) {
            let (since, why) = rows
                .get(&d.id)
                .cloned()
                .unwrap_or_else(|| (d.added, "restored".to_owned()));
            d.waiting = Some(Box::new(Waiting { since, why }));
            d.info.availability = proto::Availability::Offline;
        }
    }
    Ok(())
}

/// Whether `info`, of `module`, is the hardware `d` was: the same module,
/// and the same id within it or one address in common.
pub(crate) fn same_hardware(d: &DeviceRec, module: &str, info: &proto::Device) -> bool {
    if d.module != module || own_module(module) {
        return false;
    }
    let id = if d.waiting.is_some() {
        &d.info.device
    } else {
        &d.module_device
    };
    *id == info.device
        || d.info.identifiers.iter().any(|a| {
            ADDRESSES.contains(&a.scheme.as_str())
                && info
                    .identifiers
                    .iter()
                    .any(|b| b.scheme == a.scheme && b.value.eq_ignore_ascii_case(&a.value))
        })
}

/// The device that waits for the hardware of a device that just joined.
/// Looked for only while a device waits: a new device is rare, and the
/// devices of one installation few.
pub(crate) fn waits_for(m: &Model, new: &DeviceRec) -> Option<String> {
    m.devices
        .values()
        .find(|d| d.waiting.is_some() && d.id != new.id && same_hardware(d, &new.module, &new.info))
        .map(|d| d.id.clone())
}

/// Puts each device that just joined in the place of the device that waits
/// for its hardware (replace.rs), one after another.
pub(crate) fn link(core: &Arc<Core>, pairs: Vec<(String, String)>) {
    let Ok(rt) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let core = core.clone();
    rt.spawn(async move {
        for (waiting, new) in pairs {
            match crate::replace::link_waiting(&core, &waiting, &new).await {
                Ok(()) => tracing::info!("{waiting} has its hardware again ({new})"),
                Err(e) => tracing::warn!("{new} did not take the place of {waiting}: {}", e.message),
            }
        }
    });
}

// ------------------------------------------------------------------ ids

/// Ids that change as a home comes in, old to new.
pub(crate) type Ids = HashMap<String, String>;

/// Translates every string of a document that is a changed id, and every
/// key that is one: the ids of places, devices and people have their
/// prefixes, so nothing else is equal to one. A string or key that starts
/// with a changed id and a `/` (a home screen's card of a device's part,
/// `d_…/plug_2`) keeps what follows.
pub(crate) fn translate(v: &mut Json, ids: &Ids) {
    if ids.is_empty() {
        return;
    }
    let one = |s: &str| -> Option<String> {
        if let Some(n) = ids.get(s) {
            return Some(n.clone());
        }
        let (head, rest) = s.split_once('/')?;
        ids.get(head).map(|n| format!("{n}/{rest}"))
    };
    match v {
        Json::String(s) => {
            if let Some(n) = one(s) {
                *s = n;
            }
        }
        Json::Array(a) => a.iter_mut().for_each(|x| translate(x, ids)),
        Json::Object(o) => {
            if o.keys().any(|k| one(k).is_some()) {
                *o = std::mem::take(o)
                    .into_iter()
                    .map(|(k, x)| (one(&k).unwrap_or(k), x))
                    .collect();
            }
            o.values_mut().for_each(|x| translate(x, ids));
        }
        _ => {}
    }
}

/// `id` where it is free, else the first of `id_2`, `id_3` … that is (for
/// places and people, whose ids are made from names), or a new random one
/// with `prefix`.
pub(crate) fn free_id(id: &str, taken: impl Fn(&str) -> bool, prefix: &str, numbered: bool) -> String {
    if !taken(id) {
        return id.to_owned();
    }
    if numbered {
        for n in 2..1000 {
            let x = format!("{id}_{n}");
            if x.len() <= 64 && !taken(&x) {
                return x;
            }
        }
    }
    loop {
        let x = homesm_base::ids::new(prefix);
        if !taken(&x) {
            return x;
        }
    }
}

/// An id of the core's kind: a prefix and lower-case letters, digits and
/// underscores, at most 64 characters.
pub(crate) fn id_ok(id: &str, prefix: &str) -> bool {
    id.len() <= 64
        && id.strip_prefix(prefix).is_some_and(|r| {
            !r.is_empty()
                && r.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        })
}
