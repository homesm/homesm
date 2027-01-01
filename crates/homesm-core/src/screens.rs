//! Whose layers of the home screen there are, and which a screen goes on
//! (docs/contracts/api.md, "The home screen"). A person's screen is the
//! generated screen, the home's layer, the layer of the one group whose
//! screen they follow, and their own; a wall panel's, the generated screen,
//! the home's layer and the panel's. A group's and a panel's layers are
//! arranged by administrators.
//!
//! **The group a person follows:** the one an administrator chose for them
//! in this home (`screen_group`), while they are in it, directly or through
//! a group inside it; else the first of their groups, in the home's order
//! of groups, that has a layer. `home` as the choice is none: the home's
//! screen alone. Group layers are never merged with each other, so what a
//! person sees stays predictable. A choice goes when the person is no
//! longer in its group ([`crate::groups::write_member`]) and when the
//! group is removed, with the group's layers.
//!
//! The answers give the browser every layer it needs at once; the core
//! never merges them. The topic `screens` says that a layer, or a panel,
//! changed: a wall panel reads itself again.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, State};
use axum::routing::{get, put};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Body, Principal, R, St, no_content, ok};
use crate::core::{Core, lock};
use crate::events::Topic;
use crate::groups::scope;
use crate::model::Model;

/// The choice of none: the home's screen alone.
pub const NO_GROUP: &str = "home";

/// Tells the home's open pages that a layer, or a panel, changed.
pub fn changed(core: &Core, home: &str, owner: &str) {
    core.bus.send(
        Topic::Screens {
            home: home.to_owned(),
        },
        json!({ "owner": owner }),
    );
}

/// Tells every home's open pages that what all of them show changed: the
/// cards or the pages made by others.
pub fn changed_everywhere(core: &Core, owner: &str) {
    let homes: Vec<String> = crate::core::lock(&core.model)
        .homes()
        .iter()
        .map(|p| p.id.clone())
        .collect();
    for home in homes {
        changed(core, &home, owner);
    }
}

/// The groups of `home` that have a layer there.
fn with_layer(conn: &Connection, home: &str) -> Result<BTreeSet<String>, String> {
    let mut st = conn
        .prepare_cached("SELECT owner FROM screen WHERE home = ?1 AND owner LIKE 'group:%'")
        .map_err(|e| e.to_string())?;
    let rows = st
        .query_map([home], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?;
    Ok(rows
        .flatten()
        .filter_map(|o| o.strip_prefix("group:").map(str::to_owned))
        .collect())
}

/// An administrator's choice for a person in a home: a group's id or
/// [`NO_GROUP`]; `None` when there is none.
pub fn choice(conn: &Connection, home: &str, person: &str) -> Result<Option<String>, String> {
    conn.query_row(
        "SELECT grp FROM screen_group WHERE home = ?1 AND person = ?2",
        params![home, person],
        |r| r.get(0),
    )
    .optional()
    .map_err(|e| e.to_string())
}

/// The group whose screen a person follows in `home`, from the choice, the
/// person's groups in the home's order and the groups that have a layer.
pub fn followed(
    m: &Model,
    home: &str,
    person: &str,
    chosen: Option<&str>,
    layered: &BTreeSet<String>,
) -> Option<String> {
    let theirs: Vec<String> = m
        .groups
        .all_of(&scope(m, home), person)
        .into_iter()
        .map(|g| g.id.clone())
        .collect();
    match chosen {
        Some(NO_GROUP) => None,
        Some(g) if theirs.iter().any(|x| x == g) => Some(g.to_owned()),
        _ => theirs.into_iter().find(|g| layered.contains(g)),
    }
}

/// The group a person follows in `home` and the choice behind it, read
/// once.
pub async fn follows(
    core: &Core,
    home: &str,
    person: &str,
) -> Result<(Option<String>, Option<String>), ApiError> {
    let (h, p) = (home.to_owned(), person.to_owned());
    let (chosen, layered) = core
        .db
        .call(move |dbs| Ok((choice(&dbs.home, &h, &p)?, with_layer(&dbs.home, &h)?)))
        .await?;
    let m = lock(&core.model);
    // A choice of a group they are no longer in counts as none.
    let chosen = chosen.filter(|c| {
        c == NO_GROUP
            || m.groups
                .all_of(&scope(&m, home), person)
                .iter()
                .any(|g| g.id == *c)
    });
    let group = followed(&m, home, person, chosen.as_deref(), &layered);
    Ok((group, chosen))
}

/// Forgets the choices of a person in a home's groups that they are no
/// longer in, directly or through a group inside one: called whenever
/// who is in which group is written.
pub fn forget_left(conn: &Connection, scope: &str, person: &str) -> Result<(), String> {
    conn.execute(
        "DELETE FROM screen_group WHERE person = ?1
           AND grp IN (SELECT id FROM person_group WHERE home = ?2)
           AND grp NOT IN (
             WITH RECURSIVE up(id, n) AS (
               SELECT grp, 1 FROM group_member WHERE home = ?2 AND person = ?1
               UNION SELECT g.parent, up.n + 1 FROM person_group g JOIN up ON g.id = up.id
                 WHERE g.parent IS NOT NULL AND up.n < ?3)
             SELECT id FROM up)",
        params![person, scope, crate::groups::MAX_LEVELS as i64],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// A group's layers and the choices of it go with it.
pub fn group_removed(conn: &Connection, group: &str) -> Result<(), String> {
    conn.execute("DELETE FROM screen WHERE owner = ?1", [format!("group:{group}")])
        .map_err(|e| e.to_string())?;
    conn.execute("DELETE FROM screen_group WHERE grp = ?1", [group])
        .map(|_| ())
        .map_err(|e| e.to_string())
}

// ------------------------------------------------------------------ the API

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/people/{id}/screen/group", put(set_group))
        .route(
            "/people/groups/{id}/screen",
            get(group_screen)
                .put(group_screen_put)
                .delete(group_screen_delete),
        )
        .route(
            "/panels/{id}/screen",
            get(panel_screen)
                .put(panel_screen_put)
                .delete(panel_screen_delete),
        )
}

/// A layer and the home's below it, as the browser merges them.
async fn with_home(core: &Core, home: &str, owner: &str) -> R {
    let below = crate::api::home_layer(core, home).await?;
    let own = crate::api::read_layer(core, home, owner, std::slice::from_ref(&below)).await?;
    ok(json!({
        "own": own.is_some(),
        "screen": own.unwrap_or_else(crate::api::empty_layer),
        "layers": [{ "owner": "home", "screen": below }],
    }))
}

/// Saves a layer that goes on the home's: one of format 1 is converted
/// over it.
async fn put_over_home(core: &Arc<Core>, p: &Principal, owner: String, doc: &Json) -> R {
    let below = if doc.get("format").and_then(Json::as_i64) == Some(1) {
        vec![crate::api::home_layer(core, &p.home).await?]
    } else {
        Vec::new()
    };
    let (doc, text) = crate::api::check_screen(core, &p.home, doc, &below, true)?;
    crate::api::may_place_chats(core, p, &owner, &doc).await?;
    crate::api::write_screen(core, &p.home, Some(owner), Some(text)).await?;
    ok(doc)
}

fn group_of_home(core: &Core, p: &Principal, id: &str) -> Result<(), ApiError> {
    let m = lock(&core.model);
    match m.groups.by_id.get(id) {
        Some(g) if g.home == scope(&m, &p.home) => Ok(()),
        _ => Err(ApiError::not_found("group")),
    }
}

async fn group_screen(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    p.need_admin()?;
    group_of_home(&core, &p, &id)?;
    with_home(&core, &p.home, &format!("group:{id}")).await
}

async fn group_screen_put(
    State(core): St,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(doc): Body<Json>,
) -> R {
    p.need_admin()?;
    group_of_home(&core, &p, &id)?;
    put_over_home(&core, &p, format!("group:{id}"), &doc).await
}

async fn group_screen_delete(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    p.need_admin()?;
    group_of_home(&core, &p, &id)?;
    crate::api::write_screen(&core, &p.home, Some(format!("group:{id}")), None).await?;
    no_content()
}

/// Anyone of the home reads a panel's layers: the browser that is one
/// shows them, whoever is signed in there.
async fn panel_screen(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    crate::panels::find(&core, &p, &id).await?;
    with_home(&core, &p.home, &format!("panel:{id}")).await
}

async fn panel_screen_put(
    State(core): St,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(doc): Body<Json>,
) -> R {
    p.need_admin()?;
    crate::panels::find(&core, &p, &id).await?;
    put_over_home(&core, &p, format!("panel:{id}"), &doc).await
}

async fn panel_screen_delete(State(core): St, Auth(p): Auth, Path(id): Path<String>) -> R {
    p.need_admin()?;
    crate::panels::find(&core, &p, &id).await?;
    crate::api::write_screen(&core, &p.home, Some(format!("panel:{id}")), None).await?;
    no_content()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupChoice {
    /// A group of theirs, `home` for none, `null` for the first of theirs
    /// that has a layer.
    group: Option<String>,
}

/// An administrator chooses the group whose screen a person follows here.
async fn set_group(State(core): St, Auth(p): Auth, Path(id): Path<String>, Body(b): Body<GroupChoice>) -> R {
    p.need_admin()?;
    {
        let m = lock(&core.model);
        if !m.people.contains_key(&id) || !crate::api::of_home(&m, &p, &id) {
            return Err(ApiError::not_found("person"));
        }
        if let Some(g) = b.group.as_deref().filter(|g| *g != NO_GROUP) {
            let theirs = m
                .groups
                .all_of(&scope(&m, &p.home), &id)
                .iter()
                .any(|x| x.id == g);
            if !theirs {
                return Err(ApiError::invalid(
                    "/group",
                    format!("{g} is not a group of theirs"),
                ));
            }
        }
    }
    let (home, person, grp) = (p.home.clone(), id.clone(), b.group.clone());
    core.db
        .call(move |dbs| {
            match grp {
                Some(g) => dbs.home.execute(
                    "INSERT INTO screen_group (home, person, grp) VALUES (?1, ?2, ?3)
                     ON CONFLICT(home, person) DO UPDATE SET grp = ?3",
                    params![home, person, g],
                ),
                None => dbs.home.execute(
                    "DELETE FROM screen_group WHERE home = ?1 AND person = ?2",
                    params![home, person],
                ),
            }
            .map(|_| ())
            .map_err(|e| e.to_string())
        })
        .await?;
    changed(&core, &p.home, &format!("person:{id}"));
    let (group, chosen) = follows(&core, &p.home, &id).await?;
    ok(follow_json(group, chosen))
}

/// The group a person follows and the choice behind it, as the API gives
/// them; each left out when there is none.
pub fn follow_json(group: Option<String>, chosen: Option<String>) -> Json {
    let mut v = json!({});
    if let Some(g) = group {
        v["group"] = json!(g);
    }
    if let Some(c) = chosen {
        v["group_choice"] = json!(c);
    }
    v
}

#[cfg(test)]
mod tests;
