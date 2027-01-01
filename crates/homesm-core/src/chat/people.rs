//! `GET /chat/people` (`ChatContact`): the people and groups of people the
//! asker may be in a conversation with, by `Rights.chat`: each person who
//! has chat and whom neither one's `with` leaves out, every administrator
//! of the home among them; each group the asker may see whose people all
//! are such. People first, then groups, each in name order. People without
//! a sign-in have no chat and are not among them; the home is not offered.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::extract::State;
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Principal, R, St, ok};
use crate::core::{Core, lock};
use crate::model::Model;

use super::gate;
use super::members::{self, Want};
use super::rights::{self, Chat};
use super::route::{Route, route};
use super::store;

/// This concern's routes (chat/route.rs).
pub const ROUTES: &[Route] = &[route!(Get, "/chat/people", list)];

async fn list(State(core): St, Auth(p): Auth) -> R {
    let me = gate::person(&core, &p)?;
    let pictured = talks_with(&core, &p).await?;
    let m = lock(&core.model);
    ok(Json::Array(contacts(&m, &p, &me, &pictured)))
}

/// The people the asker is in a conversation with that shows their pictures
/// (`store::pictured_to`); nobody for one who has no chat here.
pub async fn talks_with(core: &Arc<Core>, p: &Principal) -> Result<BTreeSet<String>, ApiError> {
    if gate::person(core, p).is_err() {
        return Ok(BTreeSet::new());
    }
    let me = p.person.clone();
    let all = members::on_file(core, &p.home, Want::WhileOn, move |on| {
        store::pictured_to(&on.file.conn, &me).map(Ok)
    });
    Ok(all.await?.unwrap_or_default())
}

/// Whether someone other than the asker may be in a conversation with
/// them: they have chat, and neither one's `with` leaves the other out.
fn reachable(m: &Model, p: &Principal, me: &Chat, other: &str) -> Option<Chat> {
    if other == p.person || !crate::api::of_home(m, p, other) {
        return None;
    }
    let c = rights::of(m, &p.home, other);
    (c.has_chat() && rights::may_talk_as(m, &p.home, (&p.person, me), (other, &c))).then_some(c)
}

/// [`reachable`], or an administrator of the home who has chat: anyone
/// who has chat may start a direct conversation with one, whatever `with`
/// says, the administrator's own too.
fn offered(m: &Model, p: &Principal, me: &Chat, other: &str) -> Option<Chat> {
    reachable(m, p, me, other).or_else(|| {
        if other == p.person || !crate::api::of_home(m, p, other) {
            return None;
        }
        let c = rights::of(m, &p.home, other);
        (c.has_chat() && c.admin).then_some(c)
    })
}

/// The contacts, people first, then groups, each in name order; `pictured`
/// is [`talks_with`].
pub fn contacts(m: &Model, p: &Principal, me: &Chat, pictured: &BTreeSet<String>) -> Vec<Json> {
    // A picture's version only where its route serves it to the asker.
    let shows = |id: &str| pictured.contains(id);
    let pics = super::header::Pictures::of(m, &p.home, &p.person, &shows);
    let mut people: Vec<(String, Json)> = m
        .people
        .values()
        .filter_map(|x| {
            let c = offered(m, p, me, &x.id)?;
            let mut v =
                json!({ "kind": "person", "id": x.id, "name": x.name, "colour": crate::presence::colour(x) });
            if let Some(pic) = pics.version(&x.id) {
                v["picture"] = json!(pic);
            }
            if c.admin {
                v["administrator"] = json!(true);
            }
            Some((x.name.to_lowercase(), v))
        })
        .collect();
    people.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1["id"].as_str().cmp(&b.1["id"].as_str()))
    });
    let scope = crate::groups::scope(m, &p.home);
    // A group only when the asker may see it: every one of the home for an
    // administrator, else those they are in.
    let visible = if p.is_admin() {
        m.groups.in_scope(&scope)
    } else {
        m.groups.all_of(&scope, &p.person)
    };
    let mut groups: Vec<(String, Json)> = visible
        .into_iter()
        .filter_map(|g| {
            let others: Vec<String> = m
                .groups
                .everyone_in(&g.id)
                .into_iter()
                .filter(|x| *x != p.person && rights::of(m, &p.home, x).has_chat())
                .collect();
            // A group adds someone, and each of its people may be with the asker.
            if others.is_empty() || !others.iter().all(|x| reachable(m, p, me, x).is_some()) {
                return None;
            }
            // A ready-made group nobody renamed has the name null, as a
            // group's own name is, and is shown by its preset in the
            // reader's language; it is ordered by that name.
            let mut v = json!({ "kind": "group", "id": g.id, "name": g.name });
            if let Some(x) = g.preset {
                v["preset"] = json!(x.as_str());
            }
            let key = super::words::group_name(m, &p.person, &g.id).unwrap_or_else(|| g.id.clone());
            Some((key.to_lowercase(), v))
        })
        .collect();
    groups.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1["id"].as_str().cmp(&b.1["id"].as_str()))
    });
    people.into_iter().chain(groups).map(|(_, v)| v).collect()
}
