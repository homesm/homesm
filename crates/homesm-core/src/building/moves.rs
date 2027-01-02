//! Moving into and out of a flat (docs/contracts/api.md, "Moving in and
//! moving out"): invitations and accepting one, the documents a vacant flat
//! had set aside when its residents move in, fixtures, the move-out (its
//! check, its time on an exact timer, and its run as one operation), and a
//! home's own data to take along.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{get, patch, post};
use homesm_base::time::{DAY, format_rfc3339, now_ms, parse_rfc3339};
use homesm_base::{Cause, CauseBy};
use homesm_protocol::method;
use homesm_rules::DocKind;
use homesm_words::{Key, fill, key, text};
use rusqlite::params;
use serde::Deserialize;
use serde_json::{Value as Json, json};

use super::{Kind, need_see};
use crate::api::{ApiError, Auth, Body, MaybeAuth, Principal, R, St, ok};
use crate::core::{Core, lock};
use crate::db::Dbs;
use crate::events::Topic;
use crate::model::{Model, Right, Rights};

/// Invitations waiting for one flat at most.
pub const MAX_INVITATIONS: usize = 10;
/// How long an invitation is good for.
pub const INVITATION_MS: i64 = 7 * DAY;
/// How far ahead a move-out may be.
pub const AHEAD_MS: i64 = 90 * DAY;
/// A home's export, at most.
pub const MAX_EXPORT: usize = 16 * 1024 * 1024;
/// Devices a leaving administrator leaves to the flat at most.
const MAX_KEEP: usize = 100;
/// Rows of a week's file one call of the writer reads for the CSV at
/// least, in whole buckets, each seek of a value in a bucket counted as a
/// row: a call that stays short on a home of many values and few rows.
pub(crate) const CSV_ROWS: usize = 20_000;
/// Pieces of the CSV waiting to be sent, each of about
/// [`crate::moving::PIECE`] bytes (64 KiB), as a home's package sends.
pub(crate) const CSV_QUEUE: usize = 2;

/// An invitation waiting to be accepted.
#[derive(Debug, Clone)]
pub struct Invitation {
    pub id: String,
    pub home: String,
    pub name: String,
    /// The code's hash ([`crate::access::recovery_hash`]).
    hash: String,
    pub made_by: String,
    pub made: i64,
    pub expires: i64,
}

impl Invitation {
    fn json(&self) -> Json {
        json!({
            "id": self.id, "home": self.home, "name": self.name, "made_by": self.made_by,
            "made": format_rfc3339(self.made), "expires": format_rfc3339(self.expires),
        })
    }
}

/// A move-out that waits for its time.
#[derive(Debug, Clone)]
pub struct MoveOutRec {
    pub at: i64,
    pub by: String,
    pub keep: Vec<String>,
}

/// A document set aside when its flat's residents moved in.
#[derive(Debug, Clone, Copy)]
pub struct SetAsideRec {
    /// For a rule: whether it was on.
    pub enabled: bool,
    pub since: i64,
}

/// Reads invitations, fixtures, documents set aside and move-outs.
pub fn load(dbs: &Dbs, b: &mut super::Building) -> Result<(), String> {
    let e = |e: rusqlite::Error| e.to_string();
    let mut st = dbs
        .home
        .prepare("SELECT id, home, name, hash, made_by, made, expires FROM invitation")
        .map_err(e)?;
    let rows = st
        .query_map([], |r| {
            Ok(Invitation {
                id: r.get(0)?,
                home: r.get(1)?,
                name: r.get(2)?,
                hash: r.get(3)?,
                made_by: r.get(4)?,
                made: r.get(5)?,
                expires: r.get(6)?,
            })
        })
        .map_err(e)?;
    b.invitations = rows.flatten().map(|i| (i.id.clone(), i)).collect();
    let mut st = dbs.home.prepare("SELECT device FROM device_fixture").map_err(e)?;
    b.fixtures = st
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(e)?
        .flatten()
        .collect();
    let mut st = dbs
        .home
        .prepare("SELECT home, type, id, enabled, since FROM set_aside")
        .map_err(e)?;
    let rows = st
        .query_map([], |r| {
            Ok((
                (
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ),
                SetAsideRec {
                    enabled: r.get::<_, i64>(3)? != 0,
                    since: r.get(4)?,
                },
            ))
        })
        .map_err(e)?;
    b.set_aside = rows.flatten().collect();
    let mut st = dbs
        .home
        .prepare("SELECT home, at, by, keep FROM move_out")
        .map_err(e)?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                MoveOutRec {
                    at: r.get(1)?,
                    by: r.get(2)?,
                    keep: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default(),
                },
            ))
        })
        .map_err(e)?;
    b.move_outs = rows.flatten().collect();
    Ok(())
}

/// What a building keeps of moving in and out, removed: a household again,
/// or a home removed.
pub fn forget_rows(conn: &rusqlite::Connection, home: Option<&str>) -> Result<(), String> {
    let e = |e: rusqlite::Error| e.to_string();
    match home {
        Some(h) => {
            for t in ["invitation", "set_aside", "move_out", "home_limit"] {
                conn.execute(&format!("DELETE FROM {t} WHERE home = ?1"), params![h])
                    .map_err(e)?;
            }
        }
        None => {
            conn.execute_batch(
                "DELETE FROM invitation; DELETE FROM set_aside; DELETE FROM move_out; DELETE FROM device_fixture; DELETE FROM home_limit;",
            )
            .map_err(e)?;
        }
    }
    Ok(())
}

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/installation/devices/{id}", patch(fixture_patch))
        .route(
            "/installation/homes/{id}/invitations",
            get(invitations).post(invitation_add),
        )
        .route(
            "/installation/invitations/{id}",
            axum::routing::delete(invitation_delete),
        )
        .route(
            "/invitations/accept",
            crate::api::at_most(crate::api::MAX_OPEN_BODY, post(accept)),
        )
        .route("/set-aside", get(set_aside_list))
        .route("/set-aside/{type}/{id}", post(take_over).delete(set_aside_delete))
        .route(
            "/installation/homes/{id}/move-out",
            get(building_check)
                .post(building_move_out)
                .delete(building_withdraw),
        )
        .route(
            "/move-out",
            get(own_check).post(own_move_out).delete(own_withdraw),
        )
        .route("/export", get(export))
        .route("/export/history.csv", get(export_history))
}

fn limit(msg: String) -> ApiError {
    ApiError::new(StatusCode::TOO_MANY_REQUESTS, "limit_reached", msg)
}

/// A flat of this building, or `404`/`invalid`.
fn need_flat(m: &Model, home: &str) -> Result<(), ApiError> {
    if !m.is_home(home) {
        return Err(ApiError::not_found("home"));
    }
    if m.building.kind(home) != Kind::Residence {
        return Err(ApiError::invalid("/home", "a flat, not the common areas"));
    }
    Ok(())
}

/// Tells everyone with the installation right `administer`.
fn tell_building(core: &Arc<Core>, home: &str, say: &Say<'_>, cause: &Cause) {
    let to: Vec<String> = lock(&core.model)
        .building
        .installation
        .iter()
        .filter(|(_, r)| **r == Right::Administer)
        .map(|(p, _)| p.clone())
        .collect();
    tell(core, home, &to, say, cause);
}

/// Tells a home's members, `but` aside.
fn tell_members(core: &Arc<Core>, home: &str, but: &str, say: &Say<'_>, cause: &Cause) {
    let to: Vec<String> = lock(&core.model)
        .building
        .members_of(home)
        .into_iter()
        .filter(|p| *p != but)
        .map(str::to_owned)
        .collect();
    tell(core, home, &to, say, cause);
}

/// A notice in a language: its title and its text.
type Say<'a> = dyn Fn(&str) -> (String, String) + 'a;

/// Tells each of the people in their own language.
fn tell(core: &Arc<Core>, home: &str, to: &[String], say: &Say<'_>, cause: &Cause) {
    let now = now_ms();
    for p in to {
        let (title, message) = say(&crate::lists::words::language_of(core, p));
        crate::automation::notify_one(core, home, p, Some(&title), &message, "high", &[], cause, now);
    }
}

/// A title and a text of the languages' files, their blanks filled alike.
fn said(title: Key, message: Key, blanks: &[(&str, &str)]) -> impl Fn(&str) -> (String, String) {
    move |lang| (fill(text(lang, title), blanks), fill(text(lang, message), blanks))
}

// ------------------------------------------------------------------ fixtures

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureChange {
    fixture: bool,
}

async fn fixture_patch(
    State(core): St,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<FixtureChange>,
) -> R {
    need_see(&core, &p)?;
    p.need_installation(Right::Configure)?;
    {
        let m = lock(&core.model);
        let d = m.devices.get(&id).ok_or_else(|| ApiError::not_found("device"))?;
        if b.fixture && m.building.kind(&d.home) != Kind::Residence {
            return Err(ApiError::invalid(
                "/fixture",
                "a fixture is a flat's: the common areas keep their devices anyway",
            ));
        }
    }
    let (id2, on, by) = (id.clone(), b.fixture, p.person.clone());
    core.db
        .call(move |dbs| {
            if on {
                dbs.home
                    .execute(
                        "INSERT OR IGNORE INTO device_fixture (device, since) VALUES (?1, ?2)",
                        params![id2, now_ms()],
                    )
                    .map_err(|e| e.to_string())?;
            } else {
                dbs.home
                    .execute("DELETE FROM device_fixture WHERE device = ?1", params![id2])
                    .map_err(|e| e.to_string())?;
            }
            crate::db::record_change(
                &dbs.home,
                Some(&by),
                if on {
                    "device.fixture"
                } else {
                    "device.not_fixture"
                },
                Some(&id2),
                None,
                None,
            )
        })
        .await?;
    let m = {
        let mut m = lock(&core.model);
        if b.fixture {
            m.building.fixtures.insert(id.clone());
        } else {
            m.building.fixtures.remove(&id);
        }
        m.devices
            .get(&id)
            .map(|d| super::device_hw_json(&m, d))
            .ok_or_else(|| ApiError::not_found("device"))?
    };
    ok(m)
}

// ------------------------------------------------------------------ invitations

async fn invitations(State(core): St, Auth(p): Auth, Path(home): Path<String>) -> R {
    need_see(&core, &p)?;
    p.need_installation(Right::Administer)?;
    let now = now_ms();
    let m = lock(&core.model);
    need_flat(&m, &home)?;
    let mut list: Vec<&Invitation> = m
        .building
        .invitations
        .values()
        .filter(|i| i.home == home && i.expires > now)
        .collect();
    list.sort_by_key(|i| std::cmp::Reverse(i.made));
    ok(json!(list.into_iter().map(Invitation::json).collect::<Vec<_>>()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InvitationNew {
    name: String,
}

async fn invitation_add(
    State(core): St,
    Auth(p): Auth,
    Path(home): Path<String>,
    Body(b): Body<InvitationNew>,
) -> R {
    crate::api::need_session(&p)?;
    need_see(&core, &p)?;
    p.need_installation(Right::Administer)?;
    let name = crate::api::check_name("/name", &b.name)?;
    let now = now_ms();
    {
        let m = lock(&core.model);
        need_flat(&m, &home)?;
        let waiting = m
            .building
            .invitations
            .values()
            .filter(|i| i.home == home && i.expires > now)
            .count();
        if waiting >= MAX_INVITATIONS {
            return Err(limit(format!(
                "at most {MAX_INVITATIONS} invitations wait for a flat"
            )));
        }
    }
    let (code, hash) = crate::access::one_time_code()?;
    let inv = Invitation {
        id: homesm_base::ids::new("i_"),
        home: home.clone(),
        name,
        hash,
        made_by: p.person.clone(),
        made: now,
        expires: now + INVITATION_MS,
    };
    let row = inv.clone();
    core.db
        .call(move |dbs| {
            // Invitations past their time go when another is made.
            dbs.home
                .execute("DELETE FROM invitation WHERE expires <= ?1", params![now])
                .map_err(|e| e.to_string())?;
            dbs.home
                .execute(
                    "INSERT INTO invitation (id, home, name, hash, made_by, made, expires) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![row.id, row.home, row.name, row.hash, row.made_by, row.made, row.expires],
                )
                .map_err(|e| e.to_string())?;
            crate::db::record_change(&dbs.home, Some(&row.made_by), "invitation.added", Some(&row.home), None, Some(&row.name))
        })
        .await?;
    let mut j = inv.json();
    j["code"] = json!(code);
    {
        let mut m = lock(&core.model);
        m.building.invitations.retain(|_, i| i.expires > now);
        m.building.invitations.insert(inv.id.clone(), inv);
    }
    crate::api::created(j)
}

async fn invitation_delete(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    need_see(&core, &p)?;
    p.need_installation(Right::Administer)?;
    if !lock(&core.model).building.invitations.contains_key(&id) {
        return Err(ApiError::not_found("invitation"));
    }
    let id2 = id.clone();
    core.db
        .call(move |dbs| {
            dbs.home
                .execute("DELETE FROM invitation WHERE id = ?1", params![id2])
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    lock(&core.model).building.invitations.remove(&id);
    crate::api::no_content()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Accept {
    code: String,
    user: Option<String>,
    password: Option<String>,
    device_name: Option<String>,
}

/// The keys wrong codes are counted under: the network and every network
/// together, as for codes that link homes.
fn accept_keys(from: crate::access::Origin) -> Vec<crate::access::Key> {
    use crate::access::{Key, Kind};
    vec![Key::From(Kind::Invite, from), Key::Everyone(Kind::Invite)]
}

async fn accept(
    State(core): St,
    crate::api::AttemptsFrom(from): crate::api::AttemptsFrom,
    crate::api::PostQuantum(pq): crate::api::PostQuantum,
    MaybeAuth(asker): MaybeAuth,
    headers: HeaderMap,
    Body(b): Body<Accept>,
) -> R {
    let keys = accept_keys(from);
    let now = now_ms();
    if let Some(w) = lock(&core.attempts).wait_s(&keys, now) {
        return Err(crate::api::too_many(w));
    }
    if b.code.len() > 40 {
        return Err(ApiError::invalid("/code", "this code is wrong, used or too old"));
    }
    let wanted = crate::access::recovery_hash(&b.code);
    let found = {
        let m = lock(&core.model);
        wanted.and_then(|w| {
            m.building
                .invitations
                .values()
                .find(|i| i.hash == w && i.expires > now && m.is_home(&i.home))
                .cloned()
        })
    };
    let Some(inv) = found else {
        lock(&core.attempts).failed(&keys, now);
        return Err(ApiError::invalid("/code", "this code is wrong, used or too old"));
    };
    lock(&core.attempts).succeeded(&keys[..1]);
    // Who moves in: a new person with a sign-in, or the one signed in.
    let new = match (&b.user, &b.password) {
        (Some(u), Some(pw)) => {
            crate::api::check_user(u)?;
            crate::api::check_password("/password", pw)?;
            // Before the code is taken: one that has no turn keeps it.
            let hash = crate::api::password_turn(&core, crate::access::Asker::Visitor(from))
                .await?
                .hash(pw)
                .await?;
            Some((u.trim().to_lowercase(), hash))
        }
        (None, None) => None,
        (Some(_), None) => return Err(ApiError::invalid("/password", "a user name needs a password")),
        (None, Some(_)) => return Err(ApiError::invalid("/user", "a password needs a user name")),
    };
    let existing = match (&new, &asker) {
        (None, Some(a)) if a.kind == "signed_in_device" => Some(a.person.clone()),
        (None, _) => {
            return Err(ApiError::invalid(
                "/user",
                "a user name and a password, or sign in first",
            ));
        }
        (Some(_), _) => None,
    };
    let vacant = {
        let m = lock(&core.model);
        let members = m.building.members_of(&inv.home);
        let already = existing.as_ref().is_some_and(|p| members.iter().any(|x| x == p));
        if members.len() >= super::MAX_MEMBERS && !already {
            return Err(limit(format!(
                "a home of a building has at most {} members",
                super::MAX_MEMBERS
            )));
        }
        if let Some((u, _)) = &new {
            if m.people.values().any(|x| x.user.as_deref() == Some(u.as_str()))
                || m.people
                    .contains_key(&format!("u_{}", homesm_base::ids::slug(u, 30)))
            {
                return Err(ApiError::conflict("this user name is taken"));
            }
            if m.people.values().filter(|x| x.user.is_some()).count() >= super::MAX_PEOPLE {
                return Err(limit(format!(
                    "a building has at most {} people who sign in",
                    super::MAX_PEOPLE
                )));
            }
            // A household's limit; a building holds its own, above.
            if !m.building.on && m.people.len() >= crate::presence::MAX_PEOPLE {
                return Err(limit(format!("at most {} people", crate::presence::MAX_PEOPLE)));
            }
        }
        members.is_empty()
    };
    // One use: the code is taken before anything is made with it.
    if lock(&core.model).building.invitations.remove(&inv.id).is_none() {
        return Err(ApiError::invalid("/code", "this code is wrong, used or too old"));
    }
    let id2 = inv.id.clone();
    core.db
        .call(move |dbs| {
            dbs.home
                .execute("DELETE FROM invitation WHERE id = ?1", params![id2])
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    let person = match (new, existing) {
        (Some((user, hash)), _) => {
            let id = format!("u_{}", homesm_base::ids::slug(&user, 30));
            let (id2, name, user2) = (id.clone(), inv.name.clone(), user.clone());
            let none = serde_json::to_string(&Rights {
                home: Right::None,
                ..Default::default()
            })
            .unwrap_or_default();
            core.db
                .call(move |dbs| {
                    dbs.home
                        .execute(
                            "INSERT INTO person (id, name, user, password_hash, rights, created) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                            params![id2, name, user2, hash, none, now_ms()],
                        )
                        .map_err(|e| e.to_string())?;
                    crate::changes::record(&dbs.home, Some(&id2), "person.added", &id2, None)
                })
                .await?;
            lock(&core.model).people.insert(
                id.clone(),
                crate::model::Person {
                    id: id.clone(),
                    name: inv.name.clone(),
                    user: Some(user),
                    rights: Rights::default(),
                    own: Rights::default(),
                    region: Default::default(),
                    second_step: false,
                    colour: None,
                    kids_name: None,
                },
            );
            id
        }
        (None, Some(p)) => p,
        (None, None) => return Err(ApiError::unauthorized()),
    };
    let admin = Rights {
        valid: None,
        ..Rights::administrator()
    };
    let was_member = lock(&core.model)
        .building
        .membership(&inv.home, &person)
        .is_some();
    super::set_member(&core, &inv.home, &person, admin).await?;
    if !was_member {
        crate::presence::person_added(&core, &inv.home, &person, false);
    }
    if vacant {
        set_aside(&core, &inv.home).await?;
    }
    core.access_changed();
    // A new member of a flat whose chat is on joins its conversations.
    crate::chat::members::people_changed(&core);
    core.bus.send(Topic::System, Json::Null);
    core.bus.send(
        Topic::Presence {
            home: inv.home.clone(),
        },
        Json::Null,
    );
    let cause = Cause {
        by: CauseBy::Person,
        id: Some(person.clone()),
        parent: None,
    };
    let name = lock(&core.model).home_name(&inv.home);
    tell_building(
        &core,
        &inv.home,
        &said(
            key!("building.moved_in_title"),
            key!("building.moved_in"),
            &[("home", &name), ("name", &inv.name)],
        ),
        &cause,
    );
    if asker.as_ref().is_some_and(|a| a.person == person) {
        let mut v = crate::api::session_json(&core, &person, None).ok_or_else(ApiError::unauthorized)?;
        v["home"] = json!(inv.home);
        return ok(v);
    }
    let mut resp = crate::api::start_session(
        &core,
        &person,
        crate::api::device_name(&headers, b.device_name),
        pq,
    )
    .await?;
    *resp.status_mut() = StatusCode::CREATED;
    Ok(resp)
}

// ------------------------------------------------------------------ documents set aside

/// A vacant flat's residents move in: each of its documents is set aside,
/// a rule that is on switched off.
pub async fn set_aside(core: &Arc<Core>, home: &str) -> Result<(), ApiError> {
    let docs = crate::automation::documents_of(core, home);
    let now = now_ms();
    for (k, id, _, on) in &docs {
        if *k == DocKind::Rule && *on {
            crate::automation::set_rule_enabled(core, home, id, false).await?;
        }
    }
    let rows: Vec<(String, String, bool)> = docs
        .iter()
        .map(|(k, id, _, on)| (k.as_str().to_owned(), id.clone(), *on))
        .collect();
    let (h2, r2) = (home.to_owned(), rows.clone());
    core.db
        .call(move |dbs| {
            for (t, id, on) in &r2 {
                dbs.home
                    .execute(
                        "INSERT OR REPLACE INTO set_aside (home, type, id, enabled, since) VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![h2, t, id, *on as i64, now],
                    )
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        })
        .await?;
    let mut m = lock(&core.model);
    for (t, id, on) in rows {
        m.building.set_aside.insert(
            (home.to_owned(), t, id),
            SetAsideRec {
                enabled: on,
                since: now,
            },
        );
    }
    Ok(())
}

/// A document that leaves the list of those set aside (taken over, deleted).
pub async fn forget_set_aside(core: &Arc<Core>, home: &str, k: DocKind, id: &str) -> Result<(), ApiError> {
    let key = (home.to_owned(), k.as_str().to_owned(), id.to_owned());
    if lock(&core.model).building.set_aside.remove(&key).is_none() {
        return Ok(());
    }
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "DELETE FROM set_aside WHERE home = ?1 AND type = ?2 AND id = ?3",
                    params![key.0, key.1, key.2],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    Ok(())
}

async fn set_aside_list(State(core): St, Auth(p): Auth) -> R {
    if !p.building || !p.is_admin() {
        return ok(json!([]));
    }
    let names: BTreeMap<(String, String), String> = crate::automation::documents_of(&core, &p.home)
        .into_iter()
        .map(|(k, id, name, _)| ((k.as_str().to_owned(), id), name))
        .collect();
    let m = lock(&core.model);
    let list: Vec<Json> = m
        .building
        .set_aside
        .iter()
        .filter(|((h, _, _), _)| *h == p.home)
        .filter_map(|((_, t, id), r)| {
            let name = names.get(&(t.clone(), id.clone()))?;
            Some(json!({ "type": t, "id": id, "name": name, "enabled": r.enabled, "since": format_rfc3339(r.since) }))
        })
        .collect();
    ok(json!(list))
}

fn set_aside_kind(t: &str) -> Result<DocKind, ApiError> {
    crate::automation::doc_kind(t)
        .filter(|_| t.ends_with('s'))
        .ok_or_else(|| ApiError::not_found("kind of document"))
}

fn set_aside_rec(core: &Core, p: &Principal, k: DocKind, id: &str) -> Result<SetAsideRec, ApiError> {
    p.need_admin()?;
    lock(&core.model)
        .building
        .set_aside
        .get(&(p.home.clone(), k.as_str().to_owned(), id.to_owned()))
        .copied()
        .ok_or_else(|| ApiError::not_found("document set aside"))
}

async fn take_over(State(core): St, Auth(p): Auth, Path((t, id)): Path<(String, String)>) -> R {
    let k = set_aside_kind(&t)?;
    let rec = set_aside_rec(&core, &p, k, &id)?;
    if k == DocKind::Rule && rec.enabled {
        crate::automation::set_rule_enabled(&core, &p.home, &id, true).await?;
    }
    forget_set_aside(&core, &p.home, k, &id).await?;
    crate::api::no_content()
}

async fn set_aside_delete(State(core): St, Auth(p): Auth, Path((t, id)): Path<(String, String)>) -> R {
    let k = set_aside_kind(&t)?;
    set_aside_rec(&core, &p, k, &id)?;
    crate::automation::delete_document(&core, &p, k, &id).await?;
    forget_set_aside(&core, &p.home, k, &id).await?;
    crate::api::no_content()
}

// ------------------------------------------------------------------ the move-out's check

/// What becomes of a flat's device at a move-out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    /// A fixture.
    Stays,
    /// The residents' own: removed from its network.
    Removed,
    /// A helper, a list, a device shown from another home, the home's
    /// Energy device (the core makes the flat a new one).
    Deleted,
}

impl Fate {
    fn as_str(self) -> &'static str {
        match self {
            Fate::Stays => "stays",
            Fate::Removed => "removed",
            Fate::Deleted => "deleted",
        }
    }
}

fn fate(m: &Model, d: &crate::model::DeviceRec, keep: &[String]) -> Fate {
    if [
        crate::helpers::MODULE,
        crate::lists::MODULE,
        crate::homes::MODULE,
        crate::energy::device::MODULE,
    ]
    .contains(&d.module.as_str())
    {
        Fate::Deleted
    } else if m.building.fixtures.contains(&d.id) || keep.contains(&d.id) {
        Fate::Stays
    } else {
        Fate::Removed
    }
}

fn check_json(core: &Core, home: &str) -> Json {
    let documents = crate::automation::documents_of(core, home);
    let tokens = lock(&core.tokens).clone();
    let m = lock(&core.model);
    let b = &m.building;
    let waiting = b.move_outs.get(home);
    let keep = waiting.map(|w| w.keep.clone()).unwrap_or_default();
    let people: Vec<Json> = b
        .members_of(home)
        .into_iter()
        .filter_map(|id| {
            let x = m.people.get(id)?;
            let stays = b.homes_of(id).iter().any(|h| *h != home) || b.installation(id) > Right::None;
            let tokens = tokens
                .values()
                .filter(|t| t.person == id && t.home.as_deref() == Some(home))
                .count();
            let sources = m
                .presence
                .home(home)
                .and_then(|hp| hp.settings.get(id))
                .map_or(0, |s| s.sources.len());
            Some(json!({ "id": id, "name": x.name, "stays": stays, "tokens": tokens, "sources": sources }))
        })
        .collect();
    let set_aside: HashSet<(String, String)> = b
        .set_aside
        .keys()
        .filter(|(h, _, _)| h == home)
        .map(|(_, t, id)| (t.clone(), id.clone()))
        .collect();
    let docs = documents
        .iter()
        .filter(|(k, id, _, _)| !set_aside.contains(&(k.as_str().to_owned(), id.clone())))
        .count();
    let mut devices: Vec<Json> = Vec::new();
    let mut lists = 0;
    let mut history = 0;
    for d in m.devices.values().filter(|d| d.home == home) {
        let f = fate(&m, d, &keep);
        if d.module == crate::helpers::MODULE || d.module == crate::lists::MODULE {
            lists += 1;
        }
        history += m.value_ids.keys().filter(|k| k.0 == d.id).count();
        let mut v = json!({ "id": d.id, "name": d.name, "fate": f.as_str() });
        if f == Fate::Removed {
            v["module_running"] = json!(core.host.is_running(&d.module));
        }
        devices.push(v);
    }
    let mut v = json!({
        "home": home, "people": people, "documents": docs, "lists": lists,
        "history": history, "devices": devices, "screens": 0,
    });
    if let Some(w) = waiting {
        v["at"] = json!(format_rfc3339(w.at));
        v["by"] = json!(w.by);
        if let Some(x) = m.people.get(&w.by) {
            v["by_name"] = json!(x.name);
        }
        v["keep"] = json!(w.keep);
    }
    v
}

/// The check with its screens and whether the flat keeps a chat file.
async fn with_screens(core: &Core, home: &str, mut v: Json) -> Result<Json, ApiError> {
    let h = home.to_owned();
    let (n, chat): (i64, bool) = core
        .db
        .call(move |dbs| {
            let n = dbs
                .home
                .query_row("SELECT count(*) FROM screen WHERE home = ?1", params![h], |r| {
                    r.get(0)
                })
                .map_err(|e| e.to_string())?;
            Ok((n, dbs.chat_exists(&h)))
        })
        .await?;
    v["screens"] = json!(n);
    v["chat"] = json!(chat);
    Ok(v)
}

/// The flat a building's administrator moves out: occupied.
fn need_occupied(core: &Core, home: &str) -> Result<(), ApiError> {
    let m = lock(&core.model);
    need_flat(&m, home)?;
    if !m.building.occupied(home) {
        return Err(ApiError::conflict("this flat is vacant: nobody moves out"));
    }
    Ok(())
}

/// The request's home's administrators, of a flat of a building.
fn need_own(core: &Core, p: &Principal) -> Result<(), ApiError> {
    crate::api::need_session(p)?;
    if !p.building {
        return Err(ApiError::forbidden("only a flat of a building moves out"));
    }
    p.need_admin()?;
    let m = lock(&core.model);
    if m.building.kind(&p.home) != Kind::Residence || m.building.membership(&p.home, &p.person).is_none() {
        return Err(ApiError::forbidden(
            "only a flat's own administrators move out of it",
        ));
    }
    Ok(())
}

async fn building_check(State(core): St, Auth(p): Auth, Path(home): Path<String>) -> R {
    need_see(&core, &p)?;
    p.need_installation(Right::Administer)?;
    need_occupied(&core, &home)?;
    ok(with_screens(&core, &home, check_json(&core, &home)).await?)
}

async fn own_check(State(core): St, Auth(p): Auth) -> R {
    need_own(&core, &p)?;
    ok(with_screens(&core, &p.home, check_json(&core, &p.home)).await?)
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct MoveOutNew {
    at: Option<String>,
    keep: Option<Vec<String>>,
}

async fn building_move_out(
    State(core): St,
    Auth(p): Auth,
    Path(home): Path<String>,
    Body(b): Body<MoveOutNew>,
) -> R {
    need_see(&core, &p)?;
    p.need_installation(Right::Administer)?;
    need_occupied(&core, &home)?;
    if b.keep.as_ref().is_some_and(|k| !k.is_empty()) {
        return Err(ApiError::invalid(
            "/keep",
            "only the flat's own administrators leave their devices to it",
        ));
    }
    start(&core, &p, &home, b.at.as_deref(), Vec::new(), false).await
}

async fn own_move_out(State(core): St, Auth(p): Auth, Body(b): Body<MoveOutNew>) -> R {
    need_own(&core, &p)?;
    let keep = b.keep.unwrap_or_default();
    {
        let m = lock(&core.model);
        if keep.len() > MAX_KEEP {
            return Err(ApiError::invalid("/keep", format!("at most {MAX_KEEP} devices")));
        }
        for (i, d) in keep.iter().enumerate() {
            let dev = m
                .devices
                .get(d)
                .filter(|x| x.home == p.home)
                .ok_or_else(|| ApiError::invalid(format!("/keep/{i}"), "not a device of this flat"))?;
            if fate(&m, dev, &[]) == Fate::Deleted {
                return Err(ApiError::invalid(
                    format!("/keep/{i}"),
                    "a helper, a list or a device of another home is not left to the flat",
                ));
            }
        }
    }
    let home = p.home.clone();
    start(&core, &p, &home, b.at.as_deref(), keep, true).await
}

/// Starts a move-out now, or keeps it for its time.
async fn start(
    core: &Arc<Core>,
    p: &Principal,
    home: &str,
    at: Option<&str>,
    keep: Vec<String>,
    own: bool,
) -> R {
    let now = now_ms();
    let name = lock(&core.model).home_name(home);
    let Some(at) = at else {
        let op = begin(core, home, p.cause(), keep)?;
        return crate::api::accepted(op);
    };
    let t = parse_rfc3339(at).ok_or_else(|| ApiError::invalid("/at", "an RFC 3339 instant is needed"))?;
    if t <= now || t > now + AHEAD_MS {
        return Err(ApiError::invalid("/at", "a time within the next 90 days"));
    }
    let rec = MoveOutRec {
        at: t,
        by: p.person.clone(),
        keep,
    };
    let (h2, r2) = (home.to_owned(), rec.clone());
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT OR REPLACE INTO move_out (home, at, by, keep, made) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![h2, r2.at, r2.by, json!(r2.keep).to_string(), now_ms()],
                )
                .map_err(|e| e.to_string())?;
            crate::db::record_change(&dbs.home, Some(&r2.by), "home.move_out", Some(&h2), None, None)
        })
        .await?;
    lock(&core.model).building.move_outs.insert(home.to_owned(), rec);
    // The deadlines' timer may wake earlier now.
    core.wake.notify_one();
    let when = crate::chat::words::instant(&core.home_time_zone(home), t);
    let cause = p.cause();
    let v = with_screens(core, home, check_json(core, home)).await?;
    // The move-out deletes the flat's chat: its members are told within
    // this notice, and save their conversations until then.
    let message = if v["chat"] == json!(true) {
        key!("building.moving_out_chat")
    } else {
        key!("building.moving_out")
    };
    let blanks = [("home", name.as_str()), ("when", when.as_str())];
    let title = key!("building.moving_out_title");
    tell_members(core, home, &p.person, &said(title, message, &blanks), &cause);
    if own {
        tell_building(
            core,
            home,
            &said(title, key!("building.residents_leave"), &blanks),
            &cause,
        );
    }
    ok(v)
}

async fn withdraw(core: &Arc<Core>, p: &Principal, home: &str) -> R {
    if !lock(&core.model).building.move_outs.contains_key(home) {
        return Err(ApiError::not_found("move-out"));
    }
    let (h2, by) = (home.to_owned(), p.person.clone());
    core.db
        .call(move |dbs| {
            dbs.home
                .execute("DELETE FROM move_out WHERE home = ?1", params![h2])
                .map_err(|e| e.to_string())?;
            crate::db::record_change(
                &dbs.home,
                Some(&by),
                "home.move_out_withdrawn",
                Some(&h2),
                None,
                None,
            )
        })
        .await?;
    lock(&core.model).building.move_outs.remove(home);
    let name = lock(&core.model).home_name(home);
    tell_members(
        core,
        home,
        &p.person,
        &said(
            key!("building.staying_title"),
            key!("building.staying"),
            &[("home", &name)],
        ),
        &p.cause(),
    );
    crate::api::no_content()
}

async fn building_withdraw(State(core): St, Auth(p): Auth, Path(home): Path<String>) -> R {
    need_see(&core, &p)?;
    p.need_installation(Right::Administer)?;
    withdraw(&core, &p, &home).await
}

async fn own_withdraw(State(core): St, Auth(p): Auth) -> R {
    need_own(&core, &p)?;
    let home = p.home.clone();
    withdraw(&core, &p, &home).await
}

// ------------------------------------------------------------------ the move-out's time

/// When the next move-out that waits is due.
pub fn next_due(core: &Core) -> Option<i64> {
    let m = lock(&core.model);
    if !m.building.on {
        return None;
    }
    m.building.move_outs.values().map(|w| w.at).min()
}

/// Runs the move-outs whose time has come: on the deadlines' timer.
pub fn due(core: &Arc<Core>) {
    let now = now_ms();
    let ready: Vec<(String, MoveOutRec)> = {
        let m = lock(&core.model);
        if !m.building.on {
            return;
        }
        m.building
            .move_outs
            .iter()
            .filter(|(_, w)| w.at <= now)
            .map(|(h, w)| (h.clone(), w.clone()))
            .collect()
    };
    for (home, w) in ready {
        let cause = Cause {
            by: CauseBy::Person,
            id: Some(w.by.clone()),
            parent: None,
        };
        if let Err(e) = begin(core, &home, cause, w.keep) {
            tracing::warn!("the move-out of {home} did not start: {}", e.message);
            lock(&core.model).building.move_outs.remove(&home);
        }
    }
}

// ------------------------------------------------------------------ the run

/// Starts the run of a flat's move-out as an operation; answers it.
fn begin(core: &Arc<Core>, home: &str, cause: Cause, keep: Vec<String>) -> Result<Json, ApiError> {
    {
        let mut m = lock(&core.model);
        if !m.building.moving.insert(home.to_owned()) {
            return Err(ApiError::conflict("this flat's move-out is running"));
        }
        m.building.move_outs.remove(home);
    }
    let mut op = crate::ops::Op::new("move_out", cause.clone(), cause.id.clone());
    op.progress = Some(0.0);
    let id = op.id.clone();
    let j = op.json();
    lock(&core.ops).insert(op);
    let (core2, home2) = (core.clone(), home.to_owned());
    tokio::spawn(async move {
        let r = run(&core2, &home2, &cause, keep).await;
        lock(&core2.model).building.moving.remove(&home2);
        let (state, evidence, error) = match r {
            Ok((done, failed)) => ("done", Some(done), (!failed.is_empty()).then(|| failed.join(" "))),
            Err(e) => ("failed", None, Some(e.message)),
        };
        let json = {
            let mut ops = lock(&core2.ops);
            ops.get_mut(&id).map(|o| {
                o.progress = Some(100.0);
                o.finish(state, evidence.clone(), error.clone());
                o.json()
            })
        };
        if let Some(j) = json {
            core2.bus.send(
                Topic::Operations {
                    person: cause.id.clone(),
                },
                j,
            );
        }
        let name = lock(&core2.model).home_name(&home2);
        let done = match (&evidence, &error) {
            (Some(d), Some(f)) => format!("{d} Not done: {f}"),
            (Some(d), None) => d.clone(),
            (None, Some(f)) => format!("It stopped: {f}"),
            (None, None) => String::new(),
        };
        tell_building(
            &core2,
            &home2,
            &|lang| {
                let title = text(lang, key!("building.moved_out_title"));
                (title.replace("{home}", &name), done.clone())
            },
            &cause,
        );
        core2.access_changed();
        core2.bus.send(Topic::System, Json::Null);
    });
    Ok(j)
}

/// The run: what it did, and what it could not do.
async fn run(
    core: &Arc<Core>,
    home: &str,
    cause: &Cause,
    keep: Vec<String>,
) -> Result<(String, Vec<String>), ApiError> {
    let mut failed = Vec::new();
    let by = cause.id.clone();
    // It waits no longer, after a restart neither.
    let h0 = home.to_owned();
    core.db
        .call(move |dbs| {
            dbs.home
                .execute("DELETE FROM move_out WHERE home = ?1", params![h0])
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    // The flat's chat, file, pictures and settings, deleted as a fixed step
    // before anyone leaves it, so that nothing of it is written again.
    let chat = crate::chat::gone::home(core, home, crate::chat::gone::Kept::Taken).await?;
    // What there is, before anything goes.
    let (people, devices, values, kept_docs) = {
        let m = lock(&core.model);
        let people: Vec<String> = m
            .building
            .members_of(home)
            .into_iter()
            .map(str::to_owned)
            .collect();
        let devices: Vec<(String, Fate, String, String)> = m
            .devices
            .values()
            .filter(|d| d.home == home)
            .map(|d| {
                (
                    d.id.clone(),
                    fate(&m, d, &keep),
                    d.module.clone(),
                    d.module_device.clone(),
                )
            })
            .collect();
        let ids: HashSet<&String> = devices.iter().map(|d| &d.0).collect();
        let values: Vec<i64> = m
            .value_ids
            .iter()
            .filter(|(k, _)| ids.contains(&k.0))
            .map(|(_, v)| *v)
            .collect();
        let kept: Vec<(DocKind, String, bool)> = m
            .building
            .set_aside
            .iter()
            .filter(|((h, _, _), _)| h == home)
            .filter_map(|((_, t, id), r)| Some((crate::automation::doc_kind(t)?, id.clone(), r.enabled)))
            .collect();
        (people, devices, values, kept)
    };
    // Devices left to the flat become fixtures.
    let left: Vec<String> = keep
        .iter()
        .filter(|d| devices.iter().any(|x| x.0 == **d && x.1 == Fate::Stays))
        .cloned()
        .collect();
    if !left.is_empty() {
        let l2 = left.clone();
        core.db
            .call(move |dbs| {
                for d in &l2 {
                    dbs.home
                        .execute(
                            "INSERT OR IGNORE INTO device_fixture (device, since) VALUES (?1, ?2)",
                            params![d, now_ms()],
                        )
                        .map_err(|e| e.to_string())?;
                }
                Ok(())
            })
            .await?;
        lock(&core.model).building.fixtures.extend(left);
    }
    // The memberships end; someone left with nothing is removed.
    let mut removed_people = 0;
    for person in &people {
        let (p2, h2) = (person.clone(), home.to_owned());
        core.db
            .call(move |dbs| {
                dbs.home
                    .execute(
                        "DELETE FROM notification WHERE person = ?1 AND json_extract(body, '$.home') = ?2",
                        params![p2, h2],
                    )
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            })
            .await?;
        lock(&core.notifications)
            .retain(|n| !(n.person == *person && n.body.get("home").and_then(Json::as_str) == Some(home)));
        if super::end_membership(core, home, person).await? {
            crate::api::remove_person(core, person, by.as_deref()).await?;
            removed_people += 1;
        }
    }
    // The residents' own devices leave their networks; helpers, lists and
    // devices shown from other homes go; fixtures stay.
    let (mut removed, mut stays) = (0, 0);
    for (id, f, module, mdev) in &devices {
        match f {
            Fate::Stays => stays += 1,
            Fate::Deleted => core.forget_device(id),
            Fate::Removed => {
                let name = lock(&core.model)
                    .devices
                    .get(id)
                    .map(|d| d.name.clone())
                    .unwrap_or_default();
                if core.host.is_running(module) {
                    if let Err(e) = core
                        .host
                        .call(module, method::DEVICE_REMOVE, json!({ "device": mdev }), 5000)
                        .await
                    {
                        failed.push(format!(
                            "{name}: its module did not remove it from its network ({}); reset it before it is used elsewhere.",
                            e.message
                        ));
                    }
                } else {
                    failed.push(format!(
                        "{name}: its module is not running, so it is still on its network; reset it before it is used elsewhere."
                    ));
                }
                core.forget_device(id);
                removed += 1;
            }
        }
    }
    // Everything the residents made; what was set aside comes back.
    let keep_docs: Vec<(DocKind, String, Option<bool>)> = kept_docs
        .iter()
        .map(|(k, id, on)| (*k, id.clone(), (*k == DocKind::Rule).then_some(*on)))
        .collect();
    let gone_docs = crate::automation::clear_home(core, home, &keep_docs).await?;
    let h2 = home.to_owned();
    core.db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            for sql in [
                "DELETE FROM screen WHERE home = ?1",
                "DELETE FROM screen_picture WHERE home = ?1",
                "DELETE FROM screen_group WHERE home = ?1",
                "DELETE FROM panel WHERE home = ?1",
                "DELETE FROM panel_photo WHERE home = ?1",
                "DELETE FROM page_draft WHERE home = ?1",
            ] {
                dbs.home.execute(sql, params![h2]).map_err(e)?;
            }
            // The changes' versions with them, as a home removed has them go:
            // a version left behind would refuse the next change taking its id.
            dbs.home
                .execute(
                    "DELETE FROM change_version WHERE change IN (SELECT id FROM change WHERE home = ?1)",
                    params![h2],
                )
                .map_err(e)?;
            dbs.home
                .execute("DELETE FROM change WHERE home = ?1", params![h2])
                .map_err(e)?;
            dbs.home
                .execute("DELETE FROM set_aside WHERE home = ?1", params![h2])
                .map_err(e)?;
            // The residents' power hunt leaves with them, and their budget
            // and goal with who asked for its alert.
            crate::energy::hunt::forget(&dbs.home, &h2)?;
            dbs.home
                .execute("DELETE FROM energy_budget WHERE home = ?1", params![h2])
                .map_err(e)?;
            dbs.home
                .execute("DELETE FROM energy_budget_alert WHERE home = ?1", params![h2])
                .map_err(e)?;
            // Its tariffs: the flat is on the installation's default again;
            // its bills and hour fixes go with it.
            crate::energy::tariffs::write(&dbs.home, &h2, None)?;
            dbs.home
                .execute("DELETE FROM energy_bill WHERE home = ?1", params![h2])
                .map_err(e)?;
            dbs.home
                .execute("DELETE FROM energy_fix WHERE home = ?1", params![h2])
                .map_err(e)?;
            // Their power-down hours, coming and past, their own switches of
            // the weekly line and the monthly letter, and the record of their
            // modes (their Holiday and Away would leave the next tenants'
            // days out of the usual): none is the next tenants'.
            crate::energy::power_down::forget(&dbs.home, &h2)?;
            dbs.home
                .execute("DELETE FROM energy_digest WHERE home = ?1", params![h2])
                .map_err(e)?;
            crate::presence::modes::remove_home(dbs, &h2)?;
            Ok(())
        })
        .await?;
    {
        let mut m = lock(&core.model);
        m.building.set_aside.retain(|(h, _, _), _| h != home);
        m.panel_people.retain(|(h, _)| h != home);
        m.hunt.remove(home);
        m.power_down.remove(home);
        m.tariffs.set(home, None);
    }
    // Fixtures keep their rooms, with their names put back to their own.
    let renamed: Vec<crate::model::DeviceRec> = {
        let mut m = lock(&core.model);
        let ids: Vec<String> = devices
            .iter()
            .filter(|d| d.1 == Fate::Stays)
            .map(|d| d.0.clone())
            .collect();
        let mut out = Vec::new();
        for id in ids {
            // Its own name aside, so that it is not numbered against itself.
            let Some(d) = m.devices.get_mut(&id).map(|x| {
                x.name.clear();
                x.clone()
            }) else {
                continue;
            };
            let name = m.default_name(home, &d.module, &d.info, &d.kind, &mut Default::default());
            if let Some(x) = m.devices.get_mut(&id) {
                x.name = name;
                for o in x.parts.values_mut() {
                    o.name = None;
                }
                out.push(x.clone());
            }
        }
        out
    };
    for d in &renamed {
        let d2 = d.clone();
        core.db
            .call(move |dbs| {
                dbs.home
                    .execute(
                        "UPDATE device SET name = ?1, parts = ?2 WHERE id = ?3",
                        params![
                            d2.name,
                            serde_json::to_string(&d2.parts).unwrap_or_default(),
                            d2.id
                        ],
                    )
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            })
            .await?;
        core.device_changed(&d.id);
    }
    // The flat's history: every reading, summary and activity entry.
    let all: Vec<String> = devices.iter().map(|d| d.0.clone()).collect();
    let (deleted, left) = delete_history(core, home, &all, &values).await?;
    failed.extend(left);
    // Its energy alerts and the Energy device's kept figures: the core makes
    // the flat a new one, which starts anew.
    crate::energy::alerts::home_cleared(core, home).await?;
    core.recheck_automation();
    let h3 = home.to_owned();
    core.db
        .call(move |dbs| crate::db::record_change(&dbs.home, None, "home.moved_out", Some(&h3), None, None))
        .await?;
    let done = format!(
        "People moved out: {} ({removed_people} removed, with nothing left here). Devices removed: {removed}; staying: {stays}; rules, routines and scenes gone: {gone_docs}; rows of history deleted: {deleted}.{}",
        people.len(),
        if chat { " Its chat was deleted." } else { "" }
    );
    Ok((done, failed))
}

/// Deletes a flat's history in batches, each a call of the writer of its
/// own, so that the writer's other work goes on between them: a day of one
/// week's file at a time (its values' readings and state changes, its
/// activity) and then the file's rows of it outside the file's week, then
/// 30 days of hourly rows and a day of 5-minute rows a call, then its
/// totals' pointers. A week's file left at an older format
/// (its upgrade at start failed) is deleted from whole, in its own layout,
/// in one call, so that its upgrade at a later start brings none of the
/// flat back. Answers the rows deleted, and a sentence for each file of a
/// newer format, whose layout is not known here and which is not deleted
/// from.
pub(crate) async fn delete_history(
    core: &Arc<Core>,
    home: &str,
    devices: &[String],
    values: &[i64],
) -> Result<(usize, Vec<String>), ApiError> {
    {
        let set: HashSet<i64> = values.iter().copied().collect();
        lock(&core.history).forget_home(home, &set, devices);
    }
    // The home's values and devices as JSON lists, for the statements.
    let (vals, devs) = (json!(values).to_string(), json!(devices).to_string());
    let weeks: Vec<String> = core.db.call(|dbs| Ok(dbs.week_names())).await?;
    let mut n = 0;
    let mut left = Vec::new();
    for w in &weeks {
        let (w2, h2, v2, d2) = (w.clone(), home.to_owned(), vals.clone(), devs.clone());
        let older = core
            .db
            .call(move |dbs| match dbs.history_named(&w2) {
                Ok(_) => Ok(None),
                Err(e) if crate::db::is_not_current(&e) => {
                    let path = dbs.dir.join("history").join(format!("{w2}.db"));
                    crate::history::delete_home_older(&path, &h2, &v2, &d2).map(Some)
                }
                Err(e) => Err(e),
            })
            .await?;
        match older {
            None => {}
            Some(Ok(k)) => {
                n += k;
                continue;
            }
            Some(Err(why)) => {
                left.push(format!("The flat's history: {why}."));
                continue;
            }
        }
        for day in crate::history::days_of_week(w) {
            let (w2, h2, v2, d2) = (w.clone(), home.to_owned(), vals.clone(), devs.clone());
            n += core
                .db
                .call(move |dbs| crate::history::delete_day(dbs.history_named(&w2)?, day, &h2, &v2, &d2))
                .await?;
        }
        // Then the flat's rows outside the file's week, which an upgraded
        // file may hold: none of them stays, read or not.
        if let Some(week) = crate::db::week_of_file(std::path::Path::new(&format!("{w}.db"))) {
            let (w2, h2, v2, d2) = (w.clone(), home.to_owned(), vals.clone(), devs.clone());
            n += core
                .db
                .call(move |dbs| crate::history::delete_outside(dbs.history_named(&w2)?, week, &h2, &v2, &d2))
                .await?;
        }
    }
    for table in ["stat_5min", "stat_hour"] {
        let span = core
            .db
            .call(move |dbs| crate::history::stat_span(&dbs.stats, table))
            .await?;
        for chunk in span
            .map(|s| crate::history::stat_chunks(table, s))
            .unwrap_or_default()
        {
            let v2 = vals.clone();
            n += core
                .db
                .call(move |dbs| crate::history::delete_stats(&dbs.stats, table, chunk, &v2))
                .await?;
        }
    }
    // What an answer read of them since (energy/closed.rs).
    {
        let set: HashSet<i64> = values.iter().copied().collect();
        lock(&core.history).closed.forget(|v| set.contains(&v));
    }
    n += core
        .db
        .call(move |dbs| {
            // Its pointers, and its meters' records of history brought in
            // (energy/brought.rs).
            let n = dbs
                .stats
                .execute(crate::history::DELETE_RUNS_SQL, params![vals])
                .map_err(|e| e.to_string())?;
            dbs.stats
                .execute(crate::energy::brought::DROP_RECORDS_SQL, params![vals])
                .map(|m| n + m)
                .map_err(|e| e.to_string())
        })
        .await?;
    // Its energy day documents, profiles and mark (energy/days.rs).
    let h2 = home.to_owned();
    n += core
        .db
        .call(move |dbs| crate::energy::days::delete_home(&dbs.stats, &h2))
        .await?;
    Ok((n, left))
}

// ------------------------------------------------------------------ a home's own data

fn need_export(p: &Principal) -> Result<(), ApiError> {
    crate::api::need_session(p)?;
    p.need_admin()
}

fn attachment(name: &str, ext: &str) -> Option<HeaderValue> {
    let slug = homesm_base::ids::slug(name, 40);
    let slug = if slug.is_empty() { "home".to_owned() } else { slug };
    HeaderValue::from_str(&format!("attachment; filename=\"{slug}.{ext}\"")).ok()
}

async fn export(State(core): St, Auth(p): Auth) -> R {
    need_export(&p)?;
    let home = p.home.clone();
    let documents: Vec<Json> = {
        let a = lock(&core.auto);
        a.engine(&home)
            .map(|e| {
                [DocKind::Rule, DocKind::Routine, DocKind::Scene, DocKind::Recipe]
                    .into_iter()
                    .flat_map(|k| {
                        e.list(k).into_iter().map(move |d| {
                            json!({ "type": k.as_str(), "id": d.id(), "document": serde_json::to_value(d).unwrap_or(Json::Null) })
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let (name, places, devices, lists, helpers) = {
        let m = lock(&core.model);
        let places: Vec<Json> = m
            .places_sorted()
            .into_iter()
            .filter(|x| x.home == home)
            .map(|x| x.json())
            .collect();
        let mut devices = Vec::new();
        let mut lists = Vec::new();
        let mut helpers = Vec::new();
        for d in m.devices.values().filter(|d| d.home == home) {
            let mut v = json!({ "id": d.id, "name": d.name, "kind": d.kind, "module": d.module });
            if let Some(pl) = &d.place {
                v["place"] = json!(pl);
            }
            if let Some(x) = &d.info.maker {
                v["maker"] = json!(x);
            }
            if let Some(x) = &d.info.model {
                v["model"] = json!(x);
            }
            if !d.parts.is_empty() {
                v["parts"] = serde_json::to_value(&d.parts).unwrap_or(Json::Null);
            }
            devices.push(v);
            if d.module == crate::lists::MODULE {
                lists.push(d.id.clone());
            }
            if d.module == crate::helpers::MODULE {
                helpers.push(d.id.clone());
            }
        }
        (m.home_name(&home), places, devices, lists, helpers)
    };
    let lists: Vec<Json> = lists
        .iter()
        .filter_map(|id| {
            let l = crate::lists::list_with_items(&core, id, crate::lists::more::Reader::All)?;
            Some(json!({ "device": id, "name": l["name"], "kind": l["kind"], "items": l.get("items").cloned().unwrap_or(json!([])) }))
        })
        .collect();
    let h2 = home.clone();
    let (screens, helpers): (Vec<Json>, Vec<Json>) = core
        .db
        .call(move |dbs| {
            let e = |e: rusqlite::Error| e.to_string();
            let mut st = dbs
                .home
                .prepare("SELECT owner, document FROM screen WHERE home = ?1")
                .map_err(e)?;
            let screens = st
                .query_map(params![h2], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map_err(e)?
                .flatten()
                .map(|(o, d)| json!({ "owner": o, "document": serde_json::from_str::<Json>(&d).unwrap_or(Json::Null) }))
                .collect();
            let mut out = Vec::new();
            for id in &helpers {
                let s: Option<String> = dbs
                    .home
                    .query_row("SELECT settings FROM helper WHERE device = ?1", params![id], |r| r.get(0))
                    .ok();
                if let Some(s) = s {
                    out.push(json!({ "device": id, "settings": serde_json::from_str::<Json>(&s).unwrap_or(Json::Null) }));
                }
            }
            Ok((screens, out))
        })
        .await?;
    let doc = json!({
        "format": 1, "home": { "id": home, "name": name }, "made": format_rfc3339(now_ms()),
        "places": places, "devices": devices, "documents": documents, "screens": screens,
        "lists": lists, "helpers": helpers,
    });
    let text = doc.to_string();
    if text.len() > MAX_EXPORT {
        return Err(limit(format!(
            "a home's data is exported up to {} MiB",
            MAX_EXPORT / 1024 / 1024
        )));
    }
    let mut resp = (
        [(header::CONTENT_TYPE, HeaderValue::from_static("application/json"))],
        text,
    )
        .into_response();
    if let Some(v) = attachment(&name, "homesm.json") {
        resp.headers_mut().insert(header::CONTENT_DISPOSITION, v);
    }
    Ok(resp)
}

#[derive(Deserialize, Default)]
struct HistoryQuery {
    days: Option<i64>,
}

/// A field of the CSV: quoted when it holds a comma, a quote or a line end.
pub(crate) fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_owned()
    }
}

/// Lines of the CSV as a week's file gives them, `(time, value, reading)`,
/// with the bucket to go on from ([`csv_rows`]): 32 bytes a line.
pub(crate) type CsvRows = (Vec<(i64, i64, CsvReading)>, Option<i64>);

/// A CSV line's reading as stored: a number, a state's number, or none.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum CsvReading {
    Int(i64),
    Real(f64),
    None,
}

impl CsvReading {
    fn of(x: rusqlite::types::Value) -> CsvReading {
        match x {
            rusqlite::types::Value::Integer(i) => CsvReading::Int(i),
            rusqlite::types::Value::Real(f) => CsvReading::Real(f),
            _ => CsvReading::None,
        }
    }

    /// As the CSV writes it: a number as it reads, a state as its number,
    /// none as nothing.
    fn push_to(self, s: &mut String) {
        use std::fmt::Write;
        let _ = match self {
            CsvReading::Int(i) => write!(s, "{i}"),
            CsvReading::Real(f) => write!(s, "{f}"),
            CsvReading::None => Ok(()),
        };
    }

    /// [`CsvReading::push_to`]'s text, for a test.
    #[cfg(test)]
    pub(crate) fn text(self) -> String {
        let mut s = String::new();
        self.push_to(&mut s);
        s
    }
}

/// The CSV's lines of a call's rows (`rows`, [`csv_rows`]), each value's
/// fixed fields from `fields`, in pieces of about [`crate::moving::PIECE`]
/// bytes: a call's lines are never held whole as text.
pub(crate) struct CsvPieces<'a> {
    rows: std::slice::Iter<'a, (i64, i64, CsvReading)>,
    fields: &'a std::collections::HashMap<i64, String>,
}

impl<'a> CsvPieces<'a> {
    pub(crate) fn new(
        rows: &'a [(i64, i64, CsvReading)],
        fields: &'a std::collections::HashMap<i64, String>,
    ) -> CsvPieces<'a> {
        CsvPieces {
            rows: rows.iter(),
            fields,
        }
    }
}

impl Iterator for CsvPieces<'_> {
    type Item = String;

    fn next(&mut self) -> Option<String> {
        let piece_len = crate::moving::PIECE;
        let mut piece = String::with_capacity(piece_len + 512);
        for (t, v, r) in self.rows.by_ref() {
            let Some(fixed) = self.fields.get(v) else { continue };
            piece.push_str(&format_rfc3339(*t));
            piece.push(',');
            piece.push_str(fixed);
            piece.push(',');
            r.push_to(&mut piece);
            piece.push('\n');
            if piece.len() >= piece_len {
                break;
            }
        }
        (!piece.is_empty()).then_some(piece)
    }
}

/// The readings and state changes of a home's values (`mine`) in a week's
/// file (`c`, [`crate::db::open_week_read`]) from `from` on, in whole
/// buckets from `first` to at most `last`, read until [`CSV_ROWS`] or more
/// rows were read, a seek of a value in a bucket counted as one: in time
/// order (time, then value), each `(time, value, reading)`, with the bucket
/// to go on from, none when the file is done.
pub(crate) fn csv_rows(
    c: &rusqlite::Connection,
    (first, last): (i64, i64),
    from: i64,
    mine: &crate::history::Exported,
) -> Result<CsvRows, String> {
    let mut out = Vec::new();
    let e = |e: rusqlite::Error| e.to_string();
    let mut sts = Vec::new();
    for (table, col) in [("sample", "v"), ("state_change", "state")] {
        let reads = mine.reads();
        if let Some(sql) = reads.bucket_sql(table, col) {
            sts.push((reads, c.prepare_cached(&sql).map_err(e)?));
        }
    }
    let (mut b, mut read) = (first, 0);
    while b <= last && read < CSV_ROWS {
        for (reads, st) in &mut sts {
            read += reads.seeks();
            let mut rows = reads.query(st, b).map_err(e)?;
            while let Some(r) = rows.next().map_err(e)? {
                read += 1;
                let (v, t): (i64, i64) = (r.get(0).map_err(e)?, r.get(1).map_err(e)?);
                if t >= from && mine.ids.contains(&v) {
                    out.push((t, v, CsvReading::of(r.get(2).map_err(e)?)));
                }
            }
        }
        b += 1;
    }
    out.sort_by_key(|r| (r.0, r.1));
    // Held while its lines are sent: no room it does not use.
    out.shrink_to_fit();
    Ok((out, (b <= last).then_some(b)))
}

async fn export_history(State(core): St, Auth(p): Auth, Query(q): Query<HistoryQuery>) -> R {
    need_export(&p)?;
    let days = q.days.unwrap_or(10);
    if !(1..=10).contains(&days) {
        return Err(ApiError::invalid("/days", "1 to 10"));
    }
    let home = p.home.clone();
    let from = now_ms() - days * DAY;
    // Each value of the home's devices: its number, and its key and its
    // device's name as the fields of its lines; how history is read for
    // them, whole buckets when the home holds at least half of the
    // installation's values.
    let (name, fields, mine) = {
        let m = lock(&core.model);
        let mut fields = std::collections::HashMap::new();
        let mut values = Vec::new();
        for (k, id) in &m.value_ids {
            let Some(d) = m.devices.get(&k.0) else { continue };
            let mine = d.home == home;
            if mine {
                let key = [&k.0, &d.name, &k.1, &k.2, &k.3];
                fields.insert(*id, key.map(|x| csv_field(x)).join(","));
            }
            values.push((*id, mine));
        }
        let mine = Arc::new(crate::history::Exported::of(values));
        (m.home_name(&home), fields, mine)
    };
    // What history is not written yet is in the files before they are read.
    core.flush(false).await;
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<bytes::Bytes, std::io::Error>>(CSV_QUEUE);
    let core2 = core.clone();
    tokio::spawn(async move {
        let head = "time,device,device_name,part,capability,value,reading\n";
        if tx
            .send(Ok(bytes::Bytes::from_static(head.as_bytes())))
            .await
            .is_err()
        {
            return;
        }
        let weeks: Vec<std::path::PathBuf> = core2
            .db
            .call(move |dbs| Ok(dbs.history_files(from, now_ms())))
            .await
            .unwrap_or_default();
        // Oldest week first, each in time order.
        for path in weeks {
            let Some(span) = crate::db::week_buckets(&path, from, i64::MAX, crate::db::SAMPLE_BUCKET) else {
                continue;
            };
            // The file's connection, opened by the first call of the writer
            // and kept, with its statements, for the next: a small cache
            // and no lookaside, so that a CSV waiting for its reader holds
            // little.
            let mut conn: Option<rusqlite::Connection> = None;
            let mut next = Some(span.0);
            while let Some(b) = next {
                let (p2, m2, kept) = (path.clone(), mine.clone(), conn.take());
                let read = core2
                    .db
                    .call(move |_| {
                        let c = match kept {
                            Some(c) => c,
                            None => match crate::db::open_week_read_lean(&p2)? {
                                Some(c) => c,
                                None => return Ok(None),
                            },
                        };
                        let rows = csv_rows(&c, (b, span.1), from, &m2)?;
                        Ok(Some((rows, c)))
                    })
                    .await;
                let Ok(Some(((rows, after), c))) = read else {
                    break;
                };
                conn = Some(c);
                next = after;
                // The call's lines in pieces of 64 KiB, two waiting at most.
                for piece in CsvPieces::new(&rows, &fields) {
                    if tx.send(Ok(bytes::Bytes::from(piece))).await.is_err() {
                        return;
                    }
                }
            }
        }
    });
    let stream = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|x| (x, rx)) });
    let mut resp = axum::body::Body::from_stream(stream).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    if let Some(v) = attachment(&name, "csv") {
        resp.headers_mut().insert(header::CONTENT_DISPOSITION, v);
    }
    Ok(resp)
}
