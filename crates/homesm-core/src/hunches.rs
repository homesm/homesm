//! Hunches (docs/contracts/api.md, "Hunches"; architecture.md, A49): rules
//! suggested from the home's habits, worked out once a night from its
//! activity history, with no AI and nothing that polls.
//!
//! At 03:30 home time (an exact timer of this module's task, and once at
//! start when the last night was missed) the writer thread reads the last
//! two weeks of the home's activity, at most [`find::MAX_ENTRIES`] entries,
//! and [`find::find`] keeps what happened often enough: the same command at
//! about the same time on most days, a command soon after a person comes
//! home, a light usually off by a time at night. The surest
//! [`MAX_KEPT`] are kept per home, in `state.db`. A light's habit is a
//! watch: at its time (an exact timer) the core looks once whether it is
//! still on, and only then is it a hunch, gone when the light goes off.
//! What a person answers (not now, never, made a rule of it) is kept in
//! `home.db` by home and the habit's key, which stays the same from night
//! to night. Nothing leaves the hub.
//!
//! The same read counts what each person uses most at each part of the day
//! ("Often used now", [`used`]), kept with the hunches in `state.db` and
//! answered to the person (`GET /people/{id}/often-used`).

mod find;
pub mod used;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, State};
use axum::routing::{get, post};
use homesm_base::Data;
use homesm_base::catalogue::Catalogue;
use homesm_base::time::{DAY, MINUTE, format_rfc3339, now_ms};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Body, Principal, R, St, no_content, ok};
use crate::core::{Core, lock};
use crate::db::Dbs;
use crate::events::Topic;
use crate::model::{Model, Right, ValueKey};

pub use find::{Cmd, Found, Kind, Seen};

/// The format of what `state.db` keeps of a home's hunches.
pub const FORMAT: i64 = 1;
/// Hunches kept per home, the surest first (a light's watches among them).
pub const MAX_KEPT: usize = 20;
/// Answers kept per home; past it the oldest "not now" go first.
pub const MAX_ANSWERS: usize = 500;
/// "Not now" hides a hunch this long.
pub const NOT_NOW: i64 = 7 * DAY;
/// When they are worked out each night, home time: 03:30.
pub const AT: u32 = 3 * 3600 + 30 * 60;
/// "Look now" at most once in this long.
pub const LOOK_GAP: i64 = MINUTE;
/// The answer that turns hunches off for the whole home.
const OFF: &str = "*";

/// A habit as kept from one night to the next.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    pub kind: String,
    pub device: String,
    pub part: String,
    pub capability: String,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<u32>,
    #[serde(default)]
    pub weekdays: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<String>,
    #[serde(default)]
    pub after_dark: bool,
    pub seen: u32,
    pub of: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_at: Option<u32>,
    pub key: String,
}

impl Kept {
    fn of_found(f: &Found) -> Kept {
        Kept {
            kind: f.kind.as_str().into(),
            device: f.cmd.device.clone(),
            part: f.cmd.part.clone(),
            capability: f.cmd.capability.clone(),
            command: f.cmd.command.clone(),
            at: f.at,
            weekdays: f.weekdays,
            person: f.person.clone(),
            after_dark: f.after_dark,
            seen: f.seen,
            of: f.of,
            check_at: f.check_at,
            key: f.key(),
        }
    }
    fn is_watch(&self) -> bool {
        self.kind == Kind::LeftOn.as_str()
    }
}

/// What a person answered for a habit.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    /// `never`, `made` or `not_now`.
    pub answer: String,
    /// Until when "not now" holds.
    pub until: Option<i64>,
    pub at: i64,
}

/// One home's hunches.
#[derive(Debug, Default, Clone)]
pub struct HomeHunches {
    pub worked_out: Option<i64>,
    pub kept: Vec<Kept>,
    /// Lights found still on at their time: key, since.
    pub live: BTreeMap<String, i64>,
    pub answers: BTreeMap<String, Answer>,
    /// What each person uses most, by part of the day ("Often used now").
    pub used: BTreeMap<String, used::PersonUsed>,
    /// When each watch was last looked at, so it is looked at once a day.
    looked: BTreeMap<String, i64>,
    looking: bool,
    last_look: Option<i64>,
}

/// Every home's hunches, in the home model.
#[derive(Debug, Default)]
pub struct Hunches {
    pub homes: BTreeMap<String, HomeHunches>,
}

impl Hunches {
    pub fn remove(&mut self, home: &str) {
        self.homes.remove(home);
    }
}

// ------------------------------------------------------------------ loading

/// Reads every home's hunches from `state.db` and the answers from `home.db`.
pub fn load(dbs: &mut Dbs) -> Result<Hunches, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let mut h = Hunches::default();
    {
        let mut st = dbs.state.prepare("SELECT home, doc FROM hunches").map_err(e)?;
        let rows: Vec<(String, String)> = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(e)?
            .flatten()
            .collect();
        for (home, doc) in rows {
            let Ok(v) = serde_json::from_str::<Json>(&doc) else {
                continue;
            };
            let hh = h.homes.entry(home).or_default();
            hh.worked_out = v["worked_out"].as_i64();
            hh.kept = serde_json::from_value(v["kept"].clone()).unwrap_or_default();
            hh.live = serde_json::from_value(v["live"].clone()).unwrap_or_default();
            hh.used = serde_json::from_value(v["used"].clone()).unwrap_or_default();
        }
    }
    let mut st = dbs
        .home
        .prepare("SELECT home, key, answer, until, at FROM hunch_answer")
        .map_err(e)?;
    let rows: Vec<(String, String, String, Option<i64>, i64)> = st
        .query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .map_err(e)?
        .flatten()
        .collect();
    for (home, key, answer, until, at) in rows {
        h.homes
            .entry(home)
            .or_default()
            .answers
            .insert(key, Answer { answer, until, at });
    }
    Ok(h)
}

fn save_state(core: &Core, home: &str) {
    let doc = {
        let m = lock(&core.model);
        let Some(hh) = m.hunches.homes.get(home) else {
            return;
        };
        json!({ "format": FORMAT, "worked_out": hh.worked_out, "kept": hh.kept, "live": hh.live, "used": hh.used }).to_string()
    };
    let home = home.to_owned();
    core.db.post(move |dbs| {
        let _ = dbs.state.execute(
            "INSERT OR REPLACE INTO hunches (home, doc) VALUES (?1, ?2)",
            params![home, doc],
        );
    });
}

// ------------------------------------------------------------------ what a hunch is

/// A short, stable id for a habit's key: `h_` and 16 hex digits (FNV-1a).
pub fn id_of(key: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in key.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("h_{h:016x}")
}

fn hhmm(s: u32) -> String {
    format!("{:02}:{:02}", s / 3600, s % 3600 / 60)
}

/// Whether a habit is shown now: not answered, not hidden, and a light's
/// only while it is found still on.
fn shown(hh: &HomeHunches, k: &Kept, now: i64) -> bool {
    if hh.answers.contains_key(OFF) {
        return false;
    }
    if let Some(a) = hh.answers.get(&k.key)
        && a.until.is_none_or(|u| u > now)
    {
        return false;
    }
    !k.is_watch() || hh.live.contains_key(&k.key)
}

/// The rule a hunch would be, ready to save: a document of format 1.
fn rule_of(m: &Model, home: &str, k: &Kept) -> Json {
    let name = m
        .devices
        .get(&k.device)
        .map(|d| d.name.clone())
        .unwrap_or_else(|| k.device.clone());
    let command = json!({ "id": "do", "do": "command", "target": { "device": k.device, "part": k.part }, "capability": k.capability, "command": k.command });
    let short = &id_of(&k.key)[2..10];
    let mut r = json!({
        "format": 1, "type": "rule", "id": format!("hunch_{short}"), "enabled": true,
        "then": [command],
    });
    match k.kind.as_str() {
        "daily" => {
            let at = hhmm(k.at.unwrap_or(0));
            let mut t = json!({ "id": "time", "kind": "time", "at": at });
            if k.weekdays {
                t["days"] = json!(["mon", "tue", "wed", "thu", "fri"]);
            }
            r["name"] = json!(format!("{name}: {} at {at}", k.command.replace('_', " ")));
            r["when"] = json!([t]);
        }
        "after_arrival" => {
            let who = k.person.clone().unwrap_or_default();
            let person = m.people.get(&who).map(|p| p.name.clone()).unwrap_or_default();
            r["name"] = json!(format!(
                "{name}: {} when {person} comes home",
                k.command.replace('_', " ")
            ));
            r["when"] = json!([{ "id": "home", "kind": "presence", "who": [who], "change": "arrives", "place": home }]);
            if k.after_dark {
                r["if"] = json!({ "op": "not", "args": [{ "fn": "sun_is_up" }] });
            }
        }
        _ => {
            let at = hhmm(k.check_at.unwrap_or(0));
            r["name"] = json!(format!("{name} off at {at}"));
            r["when"] = json!([{ "id": "time", "kind": "time", "at": at }]);
            r["if"] = json!({ "op": "eq", "args": [{ "value": { "device": k.device, "part": k.part, "capability": "onoff", "value": "on" } }, { "bool": true }] });
        }
    }
    r
}

/// A hunch as the API's `Hunch`.
fn hunch_json(m: &Model, home: &str, hh: &HomeHunches, k: &Kept) -> Json {
    let mut v = json!({
        "id": id_of(&k.key), "kind": k.kind, "device": k.device, "part": k.part,
        "capability": k.capability, "command": k.command, "seen": k.seen, "of": k.of,
        "rule": rule_of(m, home, k),
    });
    if let Some(a) = k.at {
        v["at"] = json!(hhmm(a));
    }
    if k.weekdays {
        v["days"] = json!(["mon", "tue", "wed", "thu", "fri"]);
    }
    if let Some(p) = &k.person {
        v["person"] = json!(p);
    }
    if k.after_dark {
        v["after_dark"] = json!(true);
    }
    if let Some(c) = k.check_at {
        v["check_at"] = json!(hhmm(c));
    }
    if let Some(s) = hh.live.get(&k.key) {
        v["since"] = json!(format_rfc3339(*s));
    }
    v
}

/// The home's hunches as the API's `Hunches`.
pub fn list_json(m: &Model, home: &str, now: i64) -> Json {
    let hh = m.hunches.homes.get(home).cloned().unwrap_or_default();
    // A device the asker's home no longer has is left out.
    let list: Vec<Json> = hh
        .kept
        .iter()
        .filter(|k| shown(&hh, k, now) && m.devices.get(&k.device).is_some_and(|d| d.home == home))
        .map(|k| hunch_json(m, home, &hh, k))
        .collect();
    let mut v = json!({ "on": !hh.answers.contains_key(OFF), "hunches": list, "next": format_rfc3339(next_night(m, home, now)) });
    if let Some(w) = hh.worked_out {
        v["worked_out"] = json!(format_rfc3339(w));
    }
    v
}

fn changed(core: &Core, home: &str) {
    core.bus.send(
        Topic::Hunches {
            home: home.to_owned(),
        },
        Json::Null,
    );
}

// ------------------------------------------------------------------ working them out

/// The homes of the installation, by id.
fn home_ids(m: &Model) -> Vec<String> {
    m.homes().iter().map(|p| p.id.clone()).collect()
}

/// The next 03:30 of a home after `now`.
fn next_night(m: &Model, home: &str, now: i64) -> i64 {
    let tz = m.tz_of(home);
    let day = tz.local_day(now);
    let t = tz.at_day_time(day, AT);
    if t > now { t } else { tz.at_day_time(day + 1, AT) }
}

/// The last 03:30 of a home at or before `now`.
fn last_night(m: &Model, home: &str, now: i64) -> i64 {
    let tz = m.tz_of(home);
    let day = tz.local_day(now);
    let t = tz.at_day_time(day, AT);
    if t <= now { t } else { tz.at_day_time(day - 1, AT) }
}

/// The homes whose hunches are due: never worked out, or not since the
/// last 03:30.
fn due_homes(m: &Model, now: i64) -> Vec<String> {
    home_ids(m)
        .into_iter()
        .filter(|h| {
            let hh = m.hunches.homes.get(h);
            !hh.is_some_and(|x| x.looking)
                && hh
                    .and_then(|x| x.worked_out)
                    .is_none_or(|w| w < last_night(m, h, now))
        })
        .collect()
}

/// What a night reads of a home's activity, in time order: what
/// [`find::find`] needs (commands people sent with no arguments, arrivals,
/// lights going on and off), and every command a person sent that was not
/// refused, for [`used::work_out`].
type Read = (Vec<(i64, Seen)>, Vec<(i64, used::Use)>);

/// Reads a home's activity for the night's work.
fn read_seen(dbs: &Dbs, home: &str, from: i64, to: i64) -> Result<Read, String> {
    let mut out = Vec::new();
    let mut uses = Vec::new();
    let mut read = 0usize;
    for path in dbs.history_files(from, to) {
        let Some(conn) = crate::db::open_week_read(&path)? else {
            continue;
        };
        let sql = "SELECT t, what, device, part, capability, value, data, outcome, cause_by, cause_id, home FROM activity
             WHERE t >= ?1 AND t < ?2 AND (what IN ('command', 'person')
               OR (what = 'change' AND capability = 'onoff' AND value = 'on')) ORDER BY t LIMIT ?3";
        let mut st = conn.prepare(sql).map_err(|e| e.to_string())?;
        type Row = (
            i64,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        );
        let rows = st
            .query_map(
                params![from, to, (find::MAX_ENTRIES - read) as i64],
                |r| -> rusqlite::Result<Row> {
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
                        r.get(9)?,
                        r.get(10)?,
                    ))
                },
            )
            .map_err(|e| e.to_string())?;
        for (t, what, device, part, cap, value, data, outcome, by, by_id, h) in rows.flatten() {
            read += 1;
            if h.as_deref().unwrap_or(crate::model::FIRST_HOME) != home {
                continue;
            }
            let d: Json = data
                .as_deref()
                .and_then(|x| serde_json::from_str(x).ok())
                .unwrap_or(Json::Null);
            let seen = match what.as_str() {
                "command" => {
                    let (Some(device), Some(part), Some(capability), Some(command)) =
                        (device, part, cap, value)
                    else {
                        continue;
                    };
                    let no_args = d["args"].as_object().is_none_or(|a| a.is_empty());
                    let went = matches!(outcome.as_deref(), Some("confirmed" | "sent"));
                    if by.as_deref() != Some("person") || !went {
                        continue;
                    }
                    let Some(person) = by_id else { continue };
                    uses.push((
                        t,
                        used::Use {
                            person: person.clone(),
                            device: device.clone(),
                            part: part.clone(),
                        },
                    ));
                    if !no_args {
                        continue;
                    }
                    Seen::Command {
                        cmd: Cmd {
                            device,
                            part,
                            capability,
                            command,
                        },
                        person,
                    }
                }
                "person" => {
                    let (Some(person), Some(true)) = (d["person"].as_str(), d["home"].as_bool()) else {
                        continue;
                    };
                    Seen::Arrival {
                        person: person.to_owned(),
                    }
                }
                _ => {
                    let (Some(device), Some(part)) = (device, part) else {
                        continue;
                    };
                    if cap.as_deref() != Some("onoff") || value.as_deref() != Some("on") {
                        continue;
                    }
                    let Some(on) = d.as_bool() else { continue };
                    Seen::Light { device, part, on }
                }
            };
            out.push((t, seen));
        }
        if read >= find::MAX_ENTRIES {
            break;
        }
    }
    out.sort_by_key(|(t, _)| *t);
    uses.sort_by_key(|(t, _)| *t);
    Ok((out, uses))
}

/// Works out a home's hunches now: reads its history on the writer thread,
/// finds its habits and keeps the surest.
pub async fn work_out(core: &Arc<Core>, home: &str) -> Result<(), ApiError> {
    let now = now_ms();
    let (tz, location, lights, protected) = {
        let mut m = lock(&core.model);
        let hh = m.hunches.homes.entry(home.to_owned()).or_default();
        if hh.looking {
            return Err(ApiError::conflict("the hunches are being worked out already"));
        }
        hh.looking = true;
        let cat = Catalogue::get();
        let mut lights = BTreeSet::new();
        let mut protected = BTreeSet::new();
        for d in m.devices.values().filter(|d| d.home == home) {
            for p in &d.info.parts {
                let kind = d.part_kind(&p.part);
                if cat.is_protected_kind(&kind) {
                    protected.insert((d.id.clone(), p.part.clone()));
                }
                if kind == "light" && d.part_capability(&p.part, "onoff").is_some() {
                    lights.insert((d.id.clone(), p.part.clone()));
                }
            }
        }
        (m.tz_of(home).clone(), m.location_of(home), lights, protected)
    };
    let h2 = home.to_owned();
    let read = core
        .db
        .call(move |dbs| read_seen(dbs, &h2, now - (find::DAYS + 1) * DAY, now))
        .await;
    let (found, uses) = match read {
        Ok((entries, uses)) => (
            find::find(&find::Input {
                entries: &entries,
                tz: &tz,
                location,
                now,
                lights: &lights,
                protected: &protected,
            }),
            uses,
        ),
        Err(e) => {
            if let Some(hh) = lock(&core.model).hunches.homes.get_mut(home) {
                hh.looking = false;
            }
            return Err(e.into());
        }
    };
    {
        let mut m = lock(&core.model);
        let still_on = |m: &Model, k: &Kept| {
            m.values
                .get(&(
                    k.device.clone(),
                    k.part.clone(),
                    "onoff".to_owned(),
                    "on".to_owned(),
                ))
                .is_some_and(|v| v.data == Data::Bool(true))
        };
        let hh = m.hunches.homes.entry(home.to_owned()).or_default().clone();
        let kept: Vec<Kept> = found
            .iter()
            .map(Kept::of_found)
            .filter(|k| hh.answers.get(&k.key).is_none_or(|a| a.until.is_some()))
            .take(MAX_KEPT)
            .collect();
        let live: BTreeMap<String, i64> = hh
            .live
            .iter()
            .filter(|(key, _)| kept.iter().any(|k| &k.key == *key && still_on(&m, k)))
            .map(|(k, s)| (k.clone(), *s))
            .collect();
        let people: BTreeSet<String> = m.people.keys().cloned().collect();
        let used = used::work_out(&uses, &tz, &hh.used, &people);
        let hh = m.hunches.homes.entry(home.to_owned()).or_default();
        hh.kept = kept;
        hh.live = live;
        hh.used = used;
        hh.worked_out = Some(now);
        hh.looking = false;
        hh.looked.clear();
        tracing::info!("hunches of {home}: {} habits kept", hh.kept.len());
    }
    save_state(core, home);
    changed(core, home);
    core.hunches_wake.notify_one();
    Ok(())
}

// ------------------------------------------------------------------ a light still on

/// When a light's watch is next looked at, after `after`.
fn next_check(m: &Model, home: &str, k: &Kept, after: i64) -> Option<i64> {
    let at = k.check_at?;
    let tz = m.tz_of(home);
    let day = tz.local_day(after);
    [day - 1, day, day + 1]
        .into_iter()
        .map(|d| tz.at_day_time(d, at))
        .find(|t| *t > after)
}

/// The next moment the task wakes for: a night's work-out or a watch.
fn next_at(m: &Model, now: i64) -> Option<i64> {
    let mut next: Option<i64> = None;
    let mut at = |t: i64| next = Some(next.map_or(t, |n| n.min(t)));
    for home in home_ids(m) {
        at(next_night(m, &home, now));
        let Some(hh) = m.hunches.homes.get(&home) else {
            continue;
        };
        for k in hh
            .kept
            .iter()
            .filter(|k| k.is_watch() && !hh.live.contains_key(&k.key))
        {
            let after = hh.looked.get(&k.key).copied().or(hh.worked_out).unwrap_or(now);
            if let Some(t) = next_check(m, &home, k, after) {
                at(t);
            }
        }
    }
    next
}

/// Looks at the watches that are due: a light still on becomes a hunch.
fn look_at_lights(core: &Core, now: i64) {
    let mut homes = Vec::new();
    {
        let mut m = lock(&core.model);
        for home in home_ids(&m) {
            let Some(hh) = m.hunches.homes.get(&home) else {
                continue;
            };
            let due: Vec<(Kept, i64)> = hh
                .kept
                .iter()
                .filter(|k| k.is_watch() && !hh.live.contains_key(&k.key))
                .filter_map(|k| {
                    let after = hh.looked.get(&k.key).copied().or(hh.worked_out).unwrap_or(now);
                    next_check(&m, &home, k, after)
                        .filter(|t| *t <= now)
                        .map(|t| (k.clone(), t))
                })
                .collect();
            if due.is_empty() {
                continue;
            }
            let on: Vec<bool> = due
                .iter()
                .map(|(k, _)| {
                    m.values
                        .get(&(
                            k.device.clone(),
                            k.part.clone(),
                            "onoff".to_owned(),
                            "on".to_owned(),
                        ))
                        .is_some_and(|v| v.data == Data::Bool(true))
                })
                .collect();
            let Some(hh) = m.hunches.homes.get_mut(&home) else {
                continue;
            };
            let mut any = false;
            for ((k, t), on) in due.into_iter().zip(on) {
                hh.looked.insert(k.key.clone(), t);
                if on {
                    hh.live.insert(k.key.clone(), now);
                    any = true;
                }
            }
            if any {
                homes.push(home);
            }
        }
    }
    for home in homes {
        save_state(core, &home);
        changed(core, &home);
    }
}

/// Lights went off: their hunches are gone. Called with every change of
/// values; it does nothing while no light is found still on.
pub fn values_changed(core: &Core, changes: &[(ValueKey, Option<Data>, Data)]) {
    let mut homes = Vec::new();
    {
        let mut m = lock(&core.model);
        if m.hunches.homes.values().all(|hh| hh.live.is_empty()) {
            return;
        }
        for (k, _, new) in changes {
            if k.2 != "onoff" || k.3 != "on" || *new != Data::Bool(false) {
                continue;
            }
            let key = format!("left_on|{}|{}", k.0, k.1);
            for (home, hh) in m.hunches.homes.iter_mut() {
                if hh.live.remove(&key).is_some() {
                    homes.push(home.clone());
                }
            }
        }
    }
    for home in homes {
        save_state(core, &home);
        changed(core, &home);
    }
}

/// Starts the task that sleeps until the next night or watch.
pub fn start(core: &Arc<Core>) {
    let core = core.clone();
    tokio::spawn(async move {
        loop {
            let now = now_ms();
            if !core.is_safe_mode() && !core.makes_past() {
                let due = due_homes(&lock(&core.model), now);
                for home in due {
                    if let Err(e) = work_out(&core, &home).await {
                        tracing::info!("hunches of {home} were not worked out: {}", e.message);
                        // Not again before the next night.
                        if let Some(hh) = lock(&core.model).hunches.homes.get_mut(&home) {
                            hh.worked_out = Some(now);
                        }
                    }
                }
                look_at_lights(&core, now_ms());
            }
            let next = next_at(&lock(&core.model), now_ms());
            let wait = next.map(|t| (t - now_ms()).clamp(0, 30 * DAY) as u64);
            tokio::select! {
                _ = core.hunches_wake.notified() => {}
                _ = tokio::time::sleep(std::time::Duration::from_millis(wait.unwrap_or(u64::MAX / 4))), if wait.is_some() => {}
                _ = core.stop.notified() => return,
            }
        }
    });
}

/// The time zone changed: the nights and watches are worked out again.
pub fn time_changed(core: &Core) {
    core.hunches_wake.notify_one();
}

// ------------------------------------------------------------------ the API

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/hunches", get(list_get).patch(settings_patch))
        .route("/hunches/look", post(look))
        .route("/hunches/{id}/answer", post(answer))
        .route("/people/{id}/often-used", get(often_used))
}

/// A person's "Often used now" as the API's `OftenUsed`: the devices of the
/// home they use most at each part of the day.
pub fn often_json(m: &Model, home: &str, person: &str) -> Json {
    let hh = m.hunches.homes.get(home);
    let pu = hh.and_then(|h| h.used.get(person)).cloned().unwrap_or_default();
    let mut v = json!({ "days": pu.days });
    for (i, (name, _)) in used::PARTS.iter().enumerate() {
        let list: Vec<Json> = pu.parts[i]
            .iter()
            .filter(|r| m.devices.get(&r.device).is_some_and(|d| d.home == home))
            .map(|r| json!({ "device": r.device, "part": r.part, "uses": r.uses }))
            .collect();
        v[*name] = json!(list);
    }
    if let Some(w) = hh.and_then(|h| h.worked_out) {
        v["worked_out"] = json!(format_rfc3339(w));
    }
    v
}

/// What a person uses most: for the person, or an administrator.
async fn often_used(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    if p.person != id && !p.is_admin() {
        return Err(ApiError::forbidden("you may read only what you use yourself"));
    }
    let m = lock(&core.model);
    if !m.people.contains_key(&id) {
        return Err(ApiError::not_found("person"));
    }
    ok(often_json(&m, &p.home, &id))
}

/// Hunches are for a person who may configure the home: rules are theirs.
fn may(p: &Principal) -> Result<(), ApiError> {
    if p.is_admin() || p.rights.home >= Right::Configure {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "hunches are for a person who may configure the home",
        ))
    }
}

/// Whether the asker sees the home's hunches (the topic `hunches`).
pub fn sees(p: &Principal) -> bool {
    may(p).is_ok()
}

async fn list_get(State(core): St, Auth(p): Auth) -> R {
    may(&p)?;
    ok(list_json(&lock(&core.model), &p.home, now_ms()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsBody {
    on: bool,
}

async fn settings_patch(State(core): St, Auth(p): Auth, Body(b): Body<SettingsBody>) -> R {
    may(&p)?;
    let (home, now) = (p.home.clone(), now_ms());
    let h2 = home.clone();
    core.db
        .call(move |dbs| {
            let r = if b.on {
                dbs.home.execute(
                    "DELETE FROM hunch_answer WHERE home = ?1 AND key = ?2",
                    params![h2, OFF],
                )
            } else {
                dbs.home.execute(
                    "INSERT OR REPLACE INTO hunch_answer (home, key, answer, until, at) VALUES (?1, ?2, 'never', NULL, ?3)",
                    params![h2, OFF, now],
                )
            };
            r.map(|_| ()).map_err(|e| e.to_string())
        })
        .await?;
    {
        let mut m = lock(&core.model);
        let hh = m.hunches.homes.entry(home.clone()).or_default();
        if b.on {
            hh.answers.remove(OFF);
        } else {
            hh.answers.insert(
                OFF.into(),
                Answer {
                    answer: "never".into(),
                    until: None,
                    at: now,
                },
            );
        }
    }
    changed(&core, &home);
    ok(list_json(&lock(&core.model), &home, now_ms()))
}

async fn look(State(core): St, Auth(p): Auth) -> R {
    may(&p)?;
    let now = now_ms();
    {
        let mut m = lock(&core.model);
        let hh = m.hunches.homes.entry(p.home.clone()).or_default();
        if hh.last_look.is_some_and(|l| now - l < LOOK_GAP) {
            return Err(ApiError::conflict(
                "the hunches were looked for a moment ago: try again in a minute",
            ));
        }
        hh.last_look = Some(now);
    }
    work_out(&core, &p.home).await?;
    ok(list_json(&lock(&core.model), &p.home, now_ms()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AnswerBody {
    answer: String,
}

async fn answer(State(core): St, Auth(p): Auth, Path(id): Path<String>, Body(b): Body<AnswerBody>) -> R {
    may(&p)?;
    let now = now_ms();
    let until = match b.answer.as_str() {
        "not_now" => Some(now + NOT_NOW),
        "never" | "made" => None,
        _ => return Err(ApiError::invalid("/answer", "not_now, never or made")),
    };
    let home = p.home.clone();
    let key = {
        let m = lock(&core.model);
        m.hunches
            .homes
            .get(&home)
            .and_then(|hh| hh.kept.iter().find(|k| id_of(&k.key) == id))
            .map(|k| k.key.clone())
            .ok_or_else(|| ApiError::not_found("hunch"))?
    };
    let (h2, k2, a2) = (home.clone(), key.clone(), b.answer.clone());
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT OR REPLACE INTO hunch_answer (home, key, answer, until, at) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![h2, k2, a2, until, now],
                )
                .map_err(|e| e.to_string())?;
            // At most MAX_ANSWERS: the oldest "not now" first, then the oldest.
            dbs.home
                .execute(
                    "DELETE FROM hunch_answer WHERE home = ?1 AND key != '*' AND key NOT IN
                     (SELECT key FROM hunch_answer WHERE home = ?1 ORDER BY (until IS NULL) DESC, at DESC LIMIT ?2)",
                    params![h2, MAX_ANSWERS as i64],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    {
        let mut m = lock(&core.model);
        let hh = m.hunches.homes.entry(home.clone()).or_default();
        hh.answers.insert(
            key.clone(),
            Answer {
                answer: b.answer,
                until,
                at: now,
            },
        );
        if hh.answers.len() > MAX_ANSWERS + 1 {
            let oldest = hh
                .answers
                .iter()
                .filter(|(k, _)| k.as_str() != OFF)
                .min_by_key(|(_, a)| (a.until.is_none(), a.at))
                .map(|(k, _)| k.clone());
            if let Some(o) = oldest {
                hh.answers.remove(&o);
            }
        }
        hh.live.remove(&key);
    }
    save_state(&core, &home);
    changed(&core, &home);
    no_content()
}

#[cfg(test)]
mod tests;
