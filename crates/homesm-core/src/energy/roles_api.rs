//! `GET` and `PATCH /energy/roles`, `POST /energy/roles/answer` and `POST
//! /energy/roles/replace` (docs/contracts/api.md, "Roles and the device
//! tree"), for someone who may configure the home; the record of changes'
//! versions of parts' energy settings (`energy_role`) and of the home's
//! (`energy_settings`), and the core's own path that puts them back.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::routing::{get, post};
use homesm_base::time::{now_ms, parse_rfc3339};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value as Json, json};

use super::roles::{self, PartEnergy, PartRef, Role, SetRoles, Source, Swap};
use crate::api::{ApiError, Auth, Body, Principal, R, ok};
use crate::core::{Core, lock};
use crate::model::{Model, Right};

/// The key of a home's `phases_apart` in `meta`.
fn apart_key(home: &str) -> String {
    format!("energy_phases_apart:{home}")
}

/// Whether a home's grid parts are counted apart, each way on its own.
pub fn phases_apart(conn: &Connection, home: &str) -> Result<bool, String> {
    let v: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key = ?1", [apart_key(home)], |r| {
            r.get(0)
        })
        .optional()
        .map_err(|e| e.to_string())?;
    Ok(v.as_deref() == Some("1"))
}

/// The home's energy settings as one version (`energy_settings`).
pub fn settings_version(conn: &Connection, home: &str) -> Option<Json> {
    let apart = phases_apart(conn, home).ok()?;
    let fuse = super::phases::read(conn, home).ok()?;
    let mut v = json!({ "format": crate::changes::FORMAT, "phases_apart": apart });
    if let Some(f) = fuse {
        v["main_fuse"] = f.json();
    }
    Some(v)
}

/// The `energy_settings` line of a home's package (`EnergySettings`): none
/// while it has no setting (phases counted together and no fuse).
pub fn package_settings(conn: &Connection, home: &str) -> Option<Json> {
    let apart = phases_apart(conn, home).ok()?;
    let fuse = super::phases::read(conn, home).ok()?;
    if !apart && fuse.is_none() {
        return None;
    }
    let mut v = json!({ "phases_apart": apart });
    if let Some(f) = fuse {
        v["main_fuse"] = f.json();
    }
    Some(v)
}

/// The parts a version (`energy_role`) names.
pub fn parts_of(v: &Json) -> Vec<PartRef> {
    entries_of(v).into_iter().map(|(r, _)| r).collect()
}

/// The version of these parts' energy settings as `home.db` holds them now
/// (`energy_role`): what an undo is judged against.
pub fn role_version_of(conn: &Connection, parts: &[PartRef]) -> Option<Json> {
    let mut entries = Vec::new();
    for r in parts {
        let text: String = conn
            .query_row("SELECT parts FROM device WHERE id = ?1", [&r.device], |x| {
                x.get(0)
            })
            .ok()?;
        let all: std::collections::BTreeMap<String, crate::model::PartOverride> =
            serde_json::from_str(&text).unwrap_or_default();
        entries.push((r.clone(), all.get(&r.part).and_then(|o| o.energy.clone())));
    }
    Some(version_json(entries))
}

/// The version of parts' energy settings (`change.schema.json`'s
/// `energy_role`): each `{device, part, energy}`, `energy` left out for a
/// part with none, in their order, at most [`roles::MAX_QUESTION_PARTS`].
fn version_json(mut entries: Vec<(PartRef, Option<PartEnergy>)>) -> Json {
    let mut seen = std::collections::BTreeSet::new();
    entries.retain(|(r, _)| seen.insert(r.clone()));
    entries.truncate(roles::MAX_QUESTION_PARTS);
    let parts: Vec<Json> = entries
        .into_iter()
        .map(|(r, e)| {
            let mut v = json!({ "device": r.device, "part": r.part });
            if let Some(e) = e.and_then(|e| serde_json::to_value(e).ok()) {
                v["energy"] = e;
            }
            v
        })
        .collect();
    json!({ "format": crate::changes::FORMAT, "parts": parts })
}

/// The parts' energy settings a version (`energy_role`) holds.
pub fn entries_of(v: &Json) -> Vec<(PartRef, Option<PartEnergy>)> {
    v["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| {
            let r = PartRef::new(x["device"].as_str()?, x["part"].as_str()?);
            let e = match x.get("energy") {
                None | Some(Json::Null) => None,
                Some(e) => Some(serde_json::from_value::<PartEnergy>(e.clone()).ok()?),
            };
            Some((r, e))
        })
        .collect()
}

/// What puts back a change of parts' energy settings (an undo): the
/// settings of `before`, and none for a part only `after` names.
pub fn put_back_of(before: &Json, after: &Json) -> Vec<(PartRef, Option<PartEnergy>)> {
    let mut out = entries_of(before);
    for (r, _) in entries_of(after) {
        if !out.iter().any(|(x, _)| *x == r) {
            out.push((r, None));
        }
    }
    out
}

/// Only someone who may configure the home.
fn need_configure(m: &Model, p: &Principal) -> Result<(), ApiError> {
    if m.right_for_place(&p.rights, &p.home) < Right::Configure {
        return Err(ApiError::forbidden(
            "only someone who may configure the home sees and sets the energy roles",
        ));
    }
    Ok(())
}

/// `EnergyRoles` of the home as `p` may see it, with the capacities the
/// batteries' histories offer (`offers`, by the part their settings are kept
/// on, energy/balance.rs).
pub fn roles_json(m: &Model, p: &Principal, apart: bool, offers: &BTreeMap<(String, String), f64>) -> Json {
    let home = p.home.as_str();
    let set = SetRoles::of(m, home);
    let (mut parts, mut unassigned) = (Vec::new(), Vec::new());
    for d in m
        .devices
        .values()
        .filter(|d| d.home == home && roles::may_count(d))
    {
        if p.device_right(m, &d.id) < Right::See {
            continue;
        }
        let counted = roles::counts(d);
        for x in &d.info.parts {
            let part = x.part.as_str();
            // A helper's settings are those of the part it counts, and so are
            // the roles it fits.
            let (whose, fits) = match counted
                .as_ref()
                .and_then(|c| m.devices.get(&c.device).map(|cd| (c, cd)))
            {
                Some((c, cd)) => (c.clone(), roles::fits(cd, &c.part)),
                None => (PartRef::new(&d.id, part), roles::fits(d, part)),
            };
            let fits = if fits.is_empty() {
                roles::fits(d, part)
            } else {
                fits
            };
            if fits.is_empty() || parts.len() >= roles::MAX_LISTED {
                continue;
            }
            let e = roles::effective(m, d, part, &set);
            let pe = roles::stored(m, &whose.device, &whose.part);
            let mut v = json!({
                "device": d.id,
                "part": part,
                "source": e.source.as_str(),
                "fits": fits.iter().map(|r| r.as_str()).collect::<Vec<_>>(),
                "invert": e.invert,
                "excluded": e.excluded,
                "net": roles::net(d, part),
            });
            if let Some(r) = e.role {
                v["role"] = json!(r.as_str());
            }
            if e.role == Some(Role::Battery) {
                v["capacity"] = capacity_json(m, &whose, pe, offers);
            }
            // A parent the asker may not see is named by neither device nor
            // part.
            if let Some(up) = &e.parent {
                if p.device_right(m, &up.device) >= Right::See {
                    v["parent"] = up.json();
                } else {
                    v["parent_hidden"] = json!(true);
                }
            }
            if let Some(api) = pe.and_then(PartEnergy::json) {
                for k in ["declined", "replaces", "until", "made_by"] {
                    if let Some(x) = api.get(k) {
                        v[k] = x.clone();
                    }
                }
            }
            if let Some(c) = &counted {
                v["counts"] = c.json();
            }
            if let Some(ph) = &e.phase_of {
                v["phase_of"] = ph.json();
            }
            parts.push(v);
            // A part found and not used is named once: the part, not also
            // the helper that counts it.
            let why = match (e.source, e.found) {
                (Source::Found, Some(why @ "second_helper")) => Some(why),
                _ if counted.is_some() => None,
                (Source::Asked, _) => Some("question"),
                (Source::Found, Some(why)) => Some(why),
                _ if e.excluded => Some("excluded"),
                _ => None,
            };
            if let Some(why) = why
                && unassigned.len() < roles::MAX_LISTED
            {
                unassigned.push(json!({ "device": d.id, "part": part, "why": why }));
            }
        }
    }
    let questions: Vec<Json> = roles::questions(m, home)
        .into_iter()
        .filter(|q| p.device_right(m, &q.device) >= Right::See)
        .map(|q| q.json())
        .collect();
    json!({
        "parts": parts,
        "questions": questions,
        "unassigned": unassigned,
        "settings": settings_json(m, home, apart),
    })
}

/// `EnergySettings` of a home: `phases_apart`, and its main fuse once set.
fn settings_json(m: &Model, home: &str, apart: bool) -> Json {
    let mut v = json!({ "phases_apart": apart });
    if let Some(f) = m.main_fuses.get(home) {
        v["main_fuse"] = f.json();
    }
    v
}

/// A battery part's `capacity`: the person's (`capacity_wh`), else its
/// device's (`energy_storage.capacity`), else none; with what its history
/// offers while the device gives none.
fn capacity_json(
    m: &Model,
    at: &PartRef,
    pe: Option<&PartEnergy>,
    offers: &BTreeMap<(String, String), f64>,
) -> Json {
    let positive = |x: &f64| x.is_finite() && *x > 0.0;
    let device = m
        .values
        .get(&(
            at.device.clone(),
            at.part.clone(),
            "energy_storage".to_owned(),
            "capacity".to_owned(),
        ))
        .and_then(|v| v.data.as_f64())
        .filter(positive);
    let mut c = match (pe.and_then(|e| e.capacity_wh).filter(positive), device) {
        (Some(x), _) => json!({ "wh": x, "source": "person" }),
        (None, Some(x)) => json!({ "wh": x, "source": "device" }),
        (None, None) => json!({ "source": "none" }),
    };
    if device.is_none()
        && let Some(x) = offers.get(&(at.device.clone(), at.part.clone()))
    {
        c["offered_wh"] = json!(x.round());
    }
    c
}

async fn answer_roles(core: &Arc<Core>, p: &Principal) -> R {
    let home = p.home.clone();
    let plans = super::balance::offer_plans(&lock(&core.model), &home);
    let shared = core.history.clone();
    let now = now_ms();
    let (apart, offers) = core
        .db
        .call(move |dbs| {
            let apart = phases_apart(&dbs.home, &home)?;
            Ok((apart, super::balance::offers_on(dbs, &shared, &plans, now)?))
        })
        .await?;
    let m = lock(&core.model);
    ok(roles_json(&m, p, apart, &offers))
}

async fn get_roles(State(core): State<Arc<Core>>, Auth(p): Auth) -> R {
    need_configure(&lock(&core.model), &p)?;
    answer_roles(&core, &p).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsChange {
    phases_apart: Option<bool>,
    /// Present: the fuse to set, `null` taking it away.
    #[serde(default, deserialize_with = "present")]
    main_fuse: Option<Json>,
}

fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Json>, D::Error> {
    Json::deserialize(d).map(Some)
}

async fn patch_roles(State(core): State<Arc<Core>>, Auth(p): Auth, Body(b): Body<SettingsChange>) -> R {
    need_configure(&lock(&core.model), &p)?;
    if b.phases_apart.is_none() && b.main_fuse.is_none() {
        return Err(ApiError::invalid("/phases_apart", "the setting to change"));
    }
    // The fuse checked first: `Some(None)` takes it away.
    let fuse: Option<Option<super::phases::MainFuse>> = match &b.main_fuse {
        None => None,
        Some(Json::Null) => Some(None),
        Some(v) => Some(Some(super::phases::MainFuse::parse(v)?)),
    };
    let (home, by, apart) = (p.home.clone(), p.person.clone(), b.phases_apart);
    let shared = core.clone();
    core.db
        .call(move |dbs| {
            let before = crate::changes::snap(&dbs.home, "energy_settings", &home);
            if let Some(apart) = apart {
                dbs.home
                    .execute(
                        "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2",
                        params![apart_key(&home), if apart { "1" } else { "0" }],
                    )
                    .map_err(|e| e.to_string())?;
                // The grid netted otherwise: every day of the home again.
                super::days::redo_from(dbs, &home, i64::MIN)?;
            }
            if let Some(f) = fuse {
                // Holds for what is counted from now on: no day is made
                // again.
                super::phases::write(&dbs.home, &home, f.as_ref())?;
                let mut m = lock(&shared.model);
                match f {
                    Some(f) => m.main_fuses.insert(home.clone(), f),
                    None => m.main_fuses.remove(&home),
                };
            }
            crate::changes::record(&dbs.home, Some(&by), "energy_settings.changed", &home, before)
        })
        .await?;
    if b.main_fuse.is_some() {
        // The phases' load in the live topic.
        super::live::settings_changed(&core);
    }
    // The netting of its phases and its fuse: the Energy device's figures.
    super::device::touch_home(&core, &p.home);
    answer_roles(&core, &p).await
}

/// The version of these parts' energy settings as the model holds them.
fn version_from(m: &Model, parts: &[PartRef]) -> Json {
    version_json(
        parts
            .iter()
            .map(|r| (r.clone(), roles::stored(m, &r.device, &r.part).cloned()))
            .collect(),
    )
}

/// Writes the parts' energy settings `entries` to `home.db` first, each
/// device's parts as the model holds them with the entries put in, and
/// records the change with its versions `before` and `after`; only once
/// that succeeded does the model take them (review nit 3), so a write that
/// fails leaves the model as `home.db` is.
async fn save(
    core: &Arc<Core>,
    p: &Principal,
    what: &'static str,
    subject: &str,
    entries: Vec<(PartRef, Option<PartEnergy>)>,
    versions: (Option<Json>, Option<Json>),
) -> Result<(), ApiError> {
    save_checked(core, p, what, subject, entries, versions, false).await
}

/// [`save`], with `recheck` the put-back's whole check made again on the
/// database thread right before the write, under the model's lock, so
/// nothing is awaited between it and the write (review nit 4).
async fn save_checked(
    core: &Arc<Core>,
    p: &Principal,
    what: &'static str,
    subject: &str,
    entries: Vec<(PartRef, Option<PartEnergy>)>,
    (before, after): (Option<Json>, Option<Json>),
    recheck: bool,
) -> Result<(), ApiError> {
    let asker = p.clone();
    let (subject, by, shared) = (subject.to_owned(), p.person.clone(), core.clone());
    let home = p.home.clone();
    let mut devices: Vec<String> = Vec::new();
    for (r, _) in &entries {
        if !devices.contains(&r.device) {
            devices.push(r.device.clone());
        }
    }
    let (ids, written) = (devices.clone(), entries.clone());
    core.db
        .call(move |dbs| {
            // The home counts otherwise: its days are made again, every one
            // (energy/days.rs).
            super::days::redo_from(dbs, &home, i64::MIN)?;
            let rows: Vec<(String, String)> = {
                let m = lock(&shared.model);
                if recheck && let Err(x) = check_put_back(&m, &asker, &written) {
                    return Ok(Err(x));
                }
                devices
                    .iter()
                    .filter_map(|id| {
                        m.devices.get(id).map(|d| {
                            let mut parts = d.parts.clone();
                            for (r, e) in written.iter().filter(|(r, _)| r.device == *id) {
                                parts.entry(r.part.clone()).or_default().energy = e.clone();
                            }
                            (
                                id.clone(),
                                serde_json::to_string(&parts).unwrap_or_else(|_| "{}".into()),
                            )
                        })
                    })
                    .collect()
            };
            for (id, text) in rows {
                dbs.home
                    .execute("UPDATE device SET parts = ?1 WHERE id = ?2", params![text, id])
                    .map_err(|e| e.to_string())?;
            }
            crate::changes::record_versions(&dbs.home, Some(&by), what, &subject, before, after).map(Ok)
        })
        .await??;
    {
        let mut m = lock(&core.model);
        for (r, e) in entries {
            if let Some(d) = m.devices.get_mut(&r.device) {
                d.parts.entry(r.part).or_default().energy = e;
            }
        }
    }
    for id in ids {
        core.device_changed(&id);
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AnswerBody {
    device: String,
    ask: String,
    yes: bool,
}

async fn answer(State(core): State<Arc<Core>>, Auth(p): Auth, Body(b): Body<AnswerBody>) -> R {
    let versions = {
        let m = lock(&core.model);
        need_configure(&m, &p)?;
        if !m.devices.get(&b.device).is_some_and(|d| d.home == p.home)
            || p.device_right(&m, &b.device) < Right::See
        {
            return Err(ApiError::not_found("device"));
        }
        // Its question, among every question of the home.
        let q = roles::all_questions(&m, &p.home)
            .into_iter()
            .find(|q| q.device == b.device && q.ask == b.ask)
            .ok_or_else(|| ApiError::conflict("there is no such question"))?;
        let parts: Vec<PartRef> = q.parts.iter().map(|k| PartRef::new(&b.device, k)).collect();
        let before = version_from(&m, &parts);
        let role = Role::parse(&b.ask);
        let mut entries: Vec<(PartRef, Option<PartEnergy>)> = Vec::new();
        for part in &q.parts {
            let mut e = roles::stored(&m, &b.device, part).cloned().unwrap_or_default();
            match role {
                Some(r) if b.yes => e.role = Some(r),
                Some(r) => e.decline(r),
                // Replaced: yes counts the meter as new from the hour the
                // question was asked, flagged so.
                None => {
                    let at = e.new_serial.take();
                    if b.yes {
                        e.replaces = Some(Swap {
                            device: b.device.clone(),
                            part: part.clone(),
                            at: at.unwrap_or_else(now_ms),
                        });
                    }
                }
            }
            entries.push((PartRef::new(&b.device, part), (!e.is_empty()).then_some(e)));
        }
        let after = version_json(entries.clone());
        (entries, (Some(before), Some(after)))
    };
    let (entries, versions) = versions;
    save(&core, &p, "energy_role.answered", &b.device, entries, versions).await?;
    answer_roles(&core, &p).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReplaceBody {
    from: PartRef,
    to: PartRef,
    at: Option<String>,
}

async fn replace(State(core): State<Arc<Core>>, Auth(p): Auth, Body(b): Body<ReplaceBody>) -> R {
    let now = now_ms();
    let at = match &b.at {
        None => now,
        Some(s) => {
            parse_rfc3339(s).ok_or_else(|| ApiError::invalid("/at", "an RFC 3339 instant is needed"))?
        }
    };
    if at > now {
        return Err(ApiError::invalid(
            "/at",
            "a meter is replaced now or before, never later",
        ));
    }
    let no_part = |field: &str| ApiError::invalid(field, "no part of this home that counts energy");
    let parts = vec![b.from.clone(), b.to.clone()];
    let versions = {
        let m = lock(&core.model);
        need_configure(&m, &p)?;
        let set = SetRoles::of(&m, &p.home);
        for (field, r) in [("/from", &b.from), ("/to", &b.to)] {
            let d = m
                .devices
                .get(&r.device)
                .filter(|d| d.home == p.home && p.device_right(&m, &d.id) >= Right::See)
                .ok_or_else(|| no_part(field))?;
            if roles::fits(d, &r.part).is_empty() {
                return Err(no_part(field));
            }
            if roles::counts(d).is_some() {
                return Err(ApiError::invalid(
                    field,
                    "a helper's energy settings are those of the part it counts: replace that part",
                ));
            }
        }
        if b.from == b.to {
            return Err(ApiError::invalid("/to", "a part does not replace itself"));
        }
        let (fd, td) = (
            m.devices.get(&b.from.device).ok_or_else(|| no_part("/from"))?,
            m.devices.get(&b.to.device).ok_or_else(|| no_part("/to"))?,
        );
        let e = roles::effective(&m, fd, &b.from.part, &set);
        let Some(role) = e.role.or(e.asked) else {
            return Err(ApiError::invalid("/from", "the part replaced has no role"));
        };
        if !roles::fits(td, &b.to.part).contains(&role) {
            return Err(ApiError::invalid(
                "/to",
                format!(
                    "this part cannot be {}, as the part it replaces is",
                    role.as_str()
                ),
            ));
        }
        // One swap per part each way, and never back past one.
        let conflict = |msg: String| ApiError::new(axum::http::StatusCode::CONFLICT, "conflict", msg);
        let from_now = roles::stored(&m, &b.from.device, &b.from.part);
        if let Some(u) = from_now.and_then(|e| e.until) {
            return Err(conflict(format!(
                "{} was replaced already, at {}",
                b.from.named(),
                homesm_base::time::format_rfc3339(u)
            )));
        }
        if let Some(s) = roles::stored(&m, &b.to.device, &b.to.part).and_then(|e| e.replaces.as_ref()) {
            return Err(conflict(format!(
                "{} replaced {} already, at {}",
                b.to.named(),
                PartRef::new(&s.device, &s.part).named(),
                homesm_base::time::format_rfc3339(s.at)
            )));
        }
        if let Some(s) = from_now.and_then(|e| e.replaces.as_ref())
            && at < s.at
        {
            return Err(ApiError::invalid(
                "/at",
                format!(
                    "{} came in at {}: it is replaced then or after",
                    b.from.named(),
                    homesm_base::time::format_rfc3339(s.at)
                ),
            ));
        }
        let mut to = roles::stored(&m, &b.to.device, &b.to.part)
            .cloned()
            .unwrap_or_default();
        to.role = Some(role);
        to.parent = e.parent.clone();
        to.invert = e.invert;
        to.replaces = Some(Swap {
            device: b.from.device.clone(),
            part: b.from.part.clone(),
            at,
        });
        let mut from = roles::stored(&m, &b.from.device, &b.from.part)
            .cloned()
            .unwrap_or_default();
        from.until = Some(at);
        let overlay: HashMap<PartRef, Option<PartEnergy>> = [
            (b.to.clone(), Some(to.clone())),
            (b.from.clone(), Some(from.clone())),
        ]
        .into();
        roles::check_tree(&m, &p.home, &overlay, std::slice::from_ref(&b.to))?;
        let before = version_from(&m, &parts);
        let entries = vec![(b.from.clone(), Some(from)), (b.to.clone(), Some(to))];
        let after = version_json(entries.clone());
        (entries, (Some(before), Some(after)))
    };
    let (entries, versions) = versions;
    save(&core, &p, "energy_role.replaced", &b.to.device, entries, versions).await?;
    answer_roles(&core, &p).await
}

/// Whether these parts' energy settings may be put back as given, by `p`:
/// the parts are still the home's and a parent named is still there (else
/// `409 changed_since`: what the version rests on changed); each part's
/// role, parent, exclusion and what answers and replacements wrote need
/// configure of the home, its invert alone configure of its device; a
/// role fits its part, and the device tree holds (`check_tree`).
pub fn check_put_back(
    m: &Model,
    p: &Principal,
    entries: &[(PartRef, Option<PartEnergy>)],
) -> Result<(), ApiError> {
    let changed = || {
        ApiError::new(
            axum::http::StatusCode::CONFLICT,
            "changed_since",
            "what it rests on changed since; it cannot be put back",
        )
    };
    let home = m.right_for_place(&p.rights, &p.home) >= Right::Configure;
    for (r, e) in entries {
        let Some(d) = m
            .devices
            .get(&r.device)
            .filter(|d| d.home == p.home && d.part(&r.part).is_some())
        else {
            return Err(changed());
        };
        let back = e.clone().unwrap_or_default();
        if let Some(up) = &back.parent
            && !m
                .devices
                .get(&up.device)
                .is_some_and(|x| x.home == p.home && x.part(&up.part).is_some())
        {
            return Err(changed());
        }
        let now = roles::stored(m, &r.device, &r.part).cloned().unwrap_or_default();
        if now == back {
            continue;
        }
        let only_invert = PartEnergy {
            invert: back.invert,
            ..now.clone()
        } == back;
        if only_invert {
            if p.device_right(m, &r.device) < Right::Configure {
                return Err(ApiError::forbidden("you may not change this device"));
            }
        } else if !home {
            return Err(ApiError::forbidden(
                "only someone who may configure the home sets the energy roles",
            ));
        }
        if let Some(role) = back.role
            && !roles::fits(d, &r.part).contains(&role)
        {
            return Err(ApiError::invalid(
                format!("/parts/{}/energy/role", r.part),
                format!("this part cannot be {} now", role.as_str()),
            ));
        }
    }
    let overlay: HashMap<PartRef, Option<PartEnergy>> = entries.iter().cloned().collect();
    let at: Vec<PartRef> = entries.iter().map(|(r, _)| r.clone()).collect();
    roles::check_tree(m, &p.home, &overlay, &at)
}

/// Puts parts' energy settings back as a change's version had them (the
/// undo of an answer, a replacement or a device's change of them), through
/// the core's own path, after its whole check ([`check_put_back`]).
/// Recorded as `what`, subject `subject`.
pub async fn put_back(
    core: &Arc<Core>,
    p: &Principal,
    what: &str,
    subject: &str,
    entries: Vec<(PartRef, Option<PartEnergy>)>,
) -> Result<(), ApiError> {
    let what: &'static str = match what {
        "energy_role.answered" => "energy_role.answered",
        "energy_role.replaced" => "energy_role.replaced",
        _ => "device.changed",
    };
    let parts: Vec<PartRef> = entries.iter().map(|(r, _)| r.clone()).collect();
    let versions = {
        let m = lock(&core.model);
        check_put_back(&m, p, &entries)?;
        // The versions, before and after: a device's whole version for a
        // device's change, the after one of a copy with the entries put in.
        let before = if what == "device.changed" {
            m.devices.get(subject).map(crate::changes::device_version)
        } else {
            Some(version_from(&m, &parts))
        };
        let after = if what == "device.changed" {
            m.devices.get(subject).map(|d| {
                let mut copy = d.clone();
                for (r, e) in entries.iter().filter(|(r, _)| r.device == d.id) {
                    copy.parts.entry(r.part.clone()).or_default().energy = e.clone();
                }
                crate::changes::device_version(&copy)
            })
        } else {
            Some(version_json(
                parts
                    .iter()
                    .map(|r| {
                        let e = entries.iter().find(|(x, _)| x == r).map_or_else(
                            || roles::stored(&m, &r.device, &r.part).cloned(),
                            |(_, e)| e.clone(),
                        );
                        (r.clone(), e)
                    })
                    .collect(),
            ))
        };
        (before, after)
    };
    let entries: Vec<(PartRef, Option<PartEnergy>)> = {
        let m = lock(&core.model);
        entries
            .into_iter()
            .filter(|(r, _)| m.devices.contains_key(&r.device))
            .collect()
    };
    save_checked(core, p, what, subject, entries, versions, true).await
}

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/energy/roles", get(get_roles).patch(patch_roles))
        .route("/energy/roles/answer", post(answer))
        .route("/energy/roles/replace", post(replace))
}
