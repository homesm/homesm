//! The routes of conversations and their members (docs/contracts/api.md,
//! "Chat kept in HomeSM"): the asker's list, starting a direct or a group
//! conversation, one conversation with what "Who reads this" shows, its
//! name and settings, adding and taking out members, leaving, and the
//! asker's own alerts and mute. Each asks the one function ([`may`]) and
//! works on the home's chat file on the writer, after the file was worked
//! out against the home's people ([`members::on_file`]).

use std::sync::Arc;

use axum::extract::{Query, State};
use homesm_base::time::{DAY, now_ms, parse_rfc3339};
use serde::Deserialize;
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Body, Limit, R, St, created, no_content, ok};
use crate::core::{Core, lock};
use crate::groups::some_or_null;

use super::header::{self, Read};
use super::ids;
use super::may::{self, Act, Asker, View};
use super::members::{self, Admitted, MAX_PEOPLE, On, Want, Way};
use super::pace::{self, CONVERSATIONS_A_DAY};
use super::roster::{self, Roster};
use super::route::{Path, Route, route};
use super::store::{self, Conv, Loaded, Member};

/// Conversations in a home's chat file; in a flat of a building, fewer, so
/// that 50 flats stay within the installation's share.
pub const MAX_CONVERSATIONS: usize = 200;
pub const MAX_CONVERSATIONS_FLAT: usize = 50;
/// The characters of a group conversation's name.
pub const MAX_NAME: usize = 40;
/// How long the key a conversation was made with answers a retry.
pub const KEY_MS: i64 = 8 * DAY;

/// This concern's routes (chat/route.rs).
pub const ROUTES: &[Route] = &[
    route!(Get, "/chat/conversations", list),
    route!(Post, "/chat/conversations", start),
    route!(Get, "/chat/conversations/{cv}", one),
    route!(Patch, "/chat/conversations/{cv}", change),
    route!(Post, "/chat/conversations/{cv}/members", add),
    route!(Delete, "/chat/conversations/{cv}/members", take_out),
    route!(Post, "/chat/conversations/{cv}/leave", leave),
    route!(Patch, "/chat/conversations/{cv}/mine", mine),
];

/// A conversation's id as the contract writes it; any other is no
/// conversation of the asker's.
pub(super) fn cv_id(id: &str) -> Result<String, ApiError> {
    let ok = id.strip_prefix("cv_").is_some_and(|r| {
        (1..=30).contains(&r.len()) && r.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    });
    if ok {
        Ok(id.to_owned())
    } else {
        Err(ApiError::not_member())
    }
}

/// A conversation read with its number, the file's epoch and its newest
/// time.
pub(super) fn read(on: &mut On<'_>, l: Loaded) -> Result<Read, String> {
    let seq = on.file.held.seq(&on.file.conn, &l.conv.id)?;
    let newest = store::newest_at(&on.file.conn, &l.conv.id)?;
    let pins = super::pins::of(&on.file.conn, &l.conv.id)?;
    let marks = on.file.held.waiting_marks(&l.conv.id);
    Ok(Read {
        loaded: l,
        seq,
        epoch: on.file.epoch.clone(),
        newest,
        pins,
        marks,
    })
}

/// A conversation the asker may do `act` in, with what the one function
/// saw.
fn load_for(
    on: &mut On<'_>,
    a: &Asker,
    cv: &str,
    act: &Act<'_>,
) -> Result<Result<(Loaded, View), ApiError>, String> {
    let Some(l) = store::load(&on.file.conn, cv)? else {
        return Ok(Err(ApiError::not_member()));
    };
    let v = View::of(&l, on.roster, &a.person);
    Ok(may::may(a, act, Some(&v)).map(|()| (l, v)))
}

/// The header for the asker.
async fn answer(core: &Arc<Core>, a: &Asker, r: &Roster, x: &Read, not_added: &[(String, String)]) -> Json {
    super::events::ready(core, &a.home, super::pins::parts(&x.pins)).await;
    let m = lock(&core.model);
    let mut v = header::header(&m, &a.home, r, &a.person, x, now_ms());
    if !not_added.is_empty() {
        // Those this request did not add first, then those the header
        // lists, each once.
        let mut list: Vec<(String, Option<String>)> = not_added
            .iter()
            .map(|(p, w)| (p.clone(), Some(w.clone())))
            .collect();
        if let Some(was) = v.get("not_added").and_then(Json::as_array) {
            for x in was {
                let p = x["person"].as_str().unwrap_or_default().to_owned();
                if !list.iter().any(|(q, _)| *q == p) {
                    list.push((p, x["with"].as_str().map(str::to_owned)));
                }
            }
        }
        v["not_added"] = json!(header::not_added_json(&m, &list));
    }
    v
}

// ------------------------------------------------------------------ the list

async fn list(State(core): St, Auth(p): Auth) -> R {
    let a = Asker::of(&core, &p)?;
    ok(Json::Array(super::overview::summaries(&core, &a).await?))
}

// ------------------------------------------------------------------ starting one

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Named {
    kind: String,
    id: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct New {
    kind: String,
    client_id: String,
    members: Vec<Named>,
    #[serde(default)]
    name: Option<String>,
}

/// A key a client made: 128 bits in 32 hexadecimal digits.
pub(super) fn key_ok(k: &str) -> bool {
    k.len() == 32
        && k.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A group conversation's name: 1 to 40 characters, not only spaces.
fn name_ok(n: &str, field: &str) -> Result<(), ApiError> {
    let chars = n.chars().count();
    if chars == 0 || chars > MAX_NAME || n.trim().is_empty() {
        return Err(ApiError::invalid(
            field,
            format!("a name of 1 to {MAX_NAME} characters"),
        ));
    }
    Ok(())
}

/// The direct conversation of two people: their ids in order.
fn pair(a: &str, b: &str) -> String {
    if a < b {
        format!("{a} {b}")
    } else {
        format!("{b} {a}")
    }
}

/// What starting a conversation is asked for, checked against the roster.
enum Asked {
    Direct {
        other: String,
    },
    Group {
        asked: Vec<(String, Way)>,
        groups: Vec<String>,
        name: Option<String>,
    },
}

fn asked(r: &Roster, a: &Asker, b: &New) -> Result<Asked, ApiError> {
    if !key_ok(&b.client_id) {
        return Err(ApiError::invalid("/client_id", "32 hexadecimal digits"));
    }
    if b.members.is_empty() || b.members.len() > MAX_PEOPLE {
        return Err(ApiError::invalid(
            "/members",
            format!("1 to {MAX_PEOPLE} members"),
        ));
    }
    let person = |i: usize, id: &str| -> Result<(), ApiError> {
        if id == a.person || !r.has(id) {
            return Err(ApiError::invalid(
                format!("/members/{i}/id"),
                "not someone of this home who has chat",
            ));
        }
        Ok(())
    };
    match b.kind.as_str() {
        store::DIRECT => {
            if b.name.is_some() {
                return Err(ApiError::invalid("/name", "a direct conversation has no name"));
            }
            let [x] = b.members.as_slice() else {
                return Err(ApiError::invalid("/members", "one other person"));
            };
            if x.kind != store::PERSON {
                return Err(ApiError::invalid("/members/0/kind", "a person"));
            }
            person(0, &x.id)?;
            Ok(Asked::Direct { other: x.id.clone() })
        }
        store::GROUP_KIND => {
            if let Some(n) = &b.name {
                name_ok(n, "/name")?;
            }
            let mut asked = Vec::new();
            let mut groups = Vec::new();
            for (i, x) in b.members.iter().enumerate() {
                match x.kind.as_str() {
                    store::PERSON => {
                        person(i, &x.id)?;
                        asked.push((x.id.clone(), Way::Own));
                    }
                    store::GROUP => {
                        if !r.groups.contains_key(&x.id) || !may::sees(r, &a.person, &x.id) {
                            return Err(ApiError::invalid(
                                format!("/members/{i}/id"),
                                "not a group you may see",
                            ));
                        }
                        if !groups.contains(&x.id) {
                            groups.push(x.id.clone());
                        }
                        for id in r.groups.get(&x.id).into_iter().flatten() {
                            if *id != a.person {
                                asked.push((id.clone(), Way::Group(x.id.clone())));
                            }
                        }
                    }
                    _ => {
                        return Err(ApiError::invalid(
                            format!("/members/{i}/kind"),
                            "a person or a group",
                        ));
                    }
                }
            }
            Ok(Asked::Group {
                asked,
                groups,
                name: b.name.clone(),
            })
        }
        _ => Err(ApiError::invalid("/kind", "direct or group")),
    }
}

/// A conversation made before, by the asker's key or as the direct
/// conversation of the pair.
fn found(
    conn: &rusqlite::Connection,
    me: &str,
    key: &str,
    pair: Option<&str>,
) -> Result<Option<(String, i64, bool)>, String> {
    let by_key: Option<(String, i64)> = rusqlite::OptionalExtension::optional(conn.query_row(
        "SELECT id, made FROM conversation WHERE made_by = ?1 AND made_key = ?2",
        [me, key],
        |r| Ok((r.get(0)?, r.get(1)?)),
    ))
    .map_err(|e| e.to_string())?;
    if let Some((id, made)) = by_key {
        return Ok(Some((id, made, true)));
    }
    let Some(pair) = pair else { return Ok(None) };
    rusqlite::OptionalExtension::optional(conn.query_row(
        "SELECT id, made FROM conversation WHERE pair = ?1",
        [pair],
        |r| Ok((r.get(0)?, r.get(1)?)),
    ))
    .map(|x| x.map(|(id, made)| (id, made, false)))
    .map_err(|e| e.to_string())
}

/// A conversation found again, as its answer: the asker must be in it, and
/// a key answers for [`KEY_MS`].
fn again(
    on: &mut On<'_>,
    a: &Asker,
    id: &str,
    made: i64,
    by_key: bool,
) -> Result<Result<Read, ApiError>, String> {
    if by_key && made < on.now - KEY_MS {
        return Ok(Err(ApiError::conflict("this key is too old to be sent again")));
    }
    match load_for(on, a, id, &Act::Open)? {
        Ok((l, _)) => read(on, l).map(Ok),
        Err(e) => Ok(Err(e)),
    }
}

/// The step that makes a conversation: the limit of the home's, the
/// conversation, the asker and those admitted in their own rows from the
/// first number, with no line.
fn make(
    on: &mut On<'_>,
    a: &Asker,
    b: &New,
    what: &Asked,
) -> Result<Result<(Read, Admitted, bool), ApiError>, String> {
    let other_pair = match what {
        Asked::Direct { other } => Some(pair(&a.person, other)),
        Asked::Group { .. } => None,
    };
    // Found while the pace was asked: given back by the caller.
    if let Some((id, made, by_key)) = found(&on.file.conn, &a.person, &b.client_id, other_pair.as_deref())? {
        return Ok(again(on, a, &id, made, by_key)?.map(|x| (x, Admitted::default(), false)));
    }
    let max = if on.roster.flat {
        MAX_CONVERSATIONS_FLAT
    } else {
        MAX_CONVERSATIONS
    };
    if store::count(&on.file.conn)? >= max {
        return Ok(Err(ApiError::limit_reached(
            Limit::ChatConversations,
            format!("a home has at most {max} conversations"),
        )));
    }
    let cv = ids::conversation();
    let conv = Conv {
        id: cv.clone(),
        kind: b.kind.clone(),
        scope: "home".to_owned(),
        name: match what {
            Asked::Group { name, .. } => name.clone(),
            Asked::Direct { .. } => None,
        },
        home_hears: "mentions".to_owned(),
        pass_on: false,
        made_by: Some(a.person.clone()),
        made_key: Some(b.client_id.clone()),
        made: on.now,
        pair: other_pair,
        expired_before: 0,
    };
    let me = Member {
        kind: store::PERSON.to_owned(),
        id: a.person.clone(),
        role: if conv.kind == store::GROUP_KIND {
            "admin"
        } else {
            "member"
        }
        .to_owned(),
        since: on.now,
        own: true,
        through: None,
        start: Some(0),
        read: None,
        alerts: Some("all".to_owned()),
        muted: None,
        left: None,
        left_how: None,
        left_note: None,
    };
    let fresh = Loaded {
        conv: conv.clone(),
        members: vec![me.clone()],
        gone: Default::default(),
    };
    let (admitted, groups) = match what {
        Asked::Direct { other } => (
            Admitted {
                joins: vec![(other.clone(), Way::Own)],
                ..Default::default()
            },
            Vec::new(),
        ),
        Asked::Group { asked, groups, .. } => (members::admit(&fresh, on.roster, asked), groups.clone()),
    };
    if admitted.people(&fresh) > MAX_PEOPLE {
        return Ok(Err(members_full()));
    }
    let now = on.now;
    let done = members::step(&mut *on.file, &cv, |conn, held| {
        store::insert(conn, &conv)?;
        store::put(conn, &cv, &me)?;
        for g in &groups {
            store::put(conn, &cv, &group_row(g, now))?;
        }
        for (i, (id, way)) in admitted.joins.iter().enumerate() {
            members::join(conn, held, &fresh, id, way, Some(0), true, 1 + i, now)?;
        }
        Ok(Ok(()))
    })?;
    if let Err(e) = done {
        return Ok(Err(e));
    }
    // Its people's overviews show it at once.
    on.notes.changed.insert(cv.clone(), 0);
    let Some(l) = store::load(&on.file.conn, &cv)? else {
        return Err("chat: a conversation just made is not there".into());
    };
    Ok(Ok((read(on, l)?, admitted, true)))
}

fn group_row(g: &str, now: i64) -> Member {
    Member {
        kind: store::GROUP.to_owned(),
        id: g.to_owned(),
        role: "member".to_owned(),
        since: now,
        own: true,
        through: None,
        start: None,
        read: None,
        alerts: None,
        muted: None,
        left: None,
        left_how: None,
        left_note: None,
    }
}

fn members_full() -> ApiError {
    ApiError::limit_reached(
        Limit::ChatMembers,
        format!("a conversation has at most {MAX_PEOPLE} people"),
    )
}

async fn start(State(core): St, Auth(p): Auth, Body(b): Body<New>) -> R {
    let a = Asker::of(&core, &p)?;
    let act = |direct, with_admin, talk| Act::Start {
        direct,
        with_admin,
        talk,
    };
    may::before(&a, &act(true, true, true))?;
    let r = roster::get(&mut lock(&core.model), &p.home);
    let what = asked(&r, &a, &b)?;
    let start = match &what {
        Asked::Direct { other } => act(
            true,
            r.people.get(other).is_some_and(|s| s.chat.admin),
            r.may_talk(&a.person, other),
        ),
        Asked::Group { .. } => act(false, false, true),
    };
    // A conversation found again (by the key, or a direct one of the pair)
    // is opened as it is, before the right to start a new one is asked,
    // and costs nothing of the pace.
    let (me, key) = (a.person.clone(), b.client_id.clone());
    let pair_of = match &what {
        Asked::Direct { other } => Some(pair(&me, other)),
        Asked::Group { .. } => None,
    };
    let a2 = a.clone();
    let found_before = members::on_file(&core, &p.home, Want::Make, move |mut on| {
        match found(&on.file.conn, &me, &key, pair_of.as_deref())? {
            Some((id, made, by_key)) => {
                Ok(again(&mut on, &a2, &id, made, by_key)?.map(|x| Some((x, on.roster.clone()))))
            }
            None => Ok(Ok(None)),
        }
    })
    .await?
    .flatten();
    if let Some((x, r)) = found_before {
        return ok(answer(&core, &a, &r, &x, &[]).await);
    }
    may::may(&a, &start, None)?;
    let now = now_ms();
    {
        let mut m = lock(&core.model);
        let live = m
            .chat
            .homes
            .get_mut(&p.home)
            .and_then(|h| h.live.as_mut())
            .ok_or_else(ApiError::chat_off)?;
        live.pace
            .take(&a.person, CONVERSATIONS_A_DAY, now)
            .map_err(pace::too_many)?;
    }
    let a2 = a.clone();
    let made = members::on_file(&core, &p.home, Want::Make, move |mut on| {
        Ok(make(&mut on, &a2, &b, &what)?.map(|x| (x, on.roster.clone())))
    })
    .await;
    let made_new = matches!(&made, Ok(Some(((_, _, true), _))));
    if !made_new {
        give_back(&core, &p.home, &a.person);
    }
    let ((x, admitted, new), r) = made?.ok_or_else(ApiError::chat_off)?;
    let v = answer(&core, &a, &r, &x, &admitted.not_added).await;
    if new { created(v) } else { ok(v) }
}

/// A new conversation that was not made after all gives its count back.
fn give_back(core: &Core, home: &str, person: &str) {
    if let Some(l) = lock(&core.model)
        .chat
        .homes
        .get_mut(home)
        .and_then(|h| h.live.as_mut())
    {
        l.pace.give_back(person, CONVERSATIONS_A_DAY);
    }
}

// ------------------------------------------------------------------ one conversation

async fn one(State(core): St, Auth(p): Auth, Path(cv): Path<String>) -> R {
    let a = Asker::of(&core, &p)?;
    may::before(&a, &Act::Open)?;
    let cv = cv_id(&cv)?;
    let a2 = a.clone();
    let (x, r) = members::on_file(&core, &p.home, Want::Make, move |mut on| {
        Ok(match load_for(&mut on, &a2, &cv, &Act::Open)? {
            Ok((l, _)) => Ok((read(&mut on, l)?, on.roster.clone())),
            Err(e) => Err(e),
        })
    })
    .await?
    .ok_or_else(ApiError::not_member)?;
    ok(answer(&core, &a, &r, &x, &[]).await)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    #[serde(default, deserialize_with = "some_or_null")]
    name: Option<Option<String>>,
    #[serde(default)]
    home_hears: Option<String>,
    #[serde(default)]
    pass_on: Option<bool>,
}

async fn change(State(core): St, Auth(p): Auth, Path(cv): Path<String>, Body(b): Body<Change>) -> R {
    let a = Asker::of(&core, &p)?;
    may::before(&a, &Act::Run)?;
    let cv = cv_id(&cv)?;
    if let Some(Some(n)) = &b.name {
        name_ok(n, "/name")?;
    }
    if let Some(h) = &b.home_hears
        && h != "mentions"
        && h != "everything"
    {
        return Err(ApiError::invalid("/home_hears", "mentions or everything"));
    }
    let a2 = a.clone();
    let done = members::on_file(&core, &p.home, Want::Make, move |mut on| {
        let (l, _) = match load_for(&mut on, &a2, &cv, &Act::Run)? {
            Ok(x) => x,
            Err(e) => return Ok(Err(e)),
        };
        if b.home_hears.is_some() && !l.has(store::HOME, store::HOME) {
            return Ok(Err(ApiError::invalid(
                "/home_hears",
                "the home is not in this conversation",
            )));
        }
        let mut c = l.conv.clone();
        let mut lines = Vec::new();
        if let Some(n) = b.name.clone().filter(|n| *n != c.name) {
            lines.push(store::event(
                "renamed",
                None,
                Some(&a2.person),
                None,
                Some(json!(n)),
            ));
            c.name = n;
        }
        if let Some(h) = b.home_hears.clone().filter(|h| *h != c.home_hears) {
            lines.push(store::event(
                "home_hears",
                None,
                Some(&a2.person),
                None,
                Some(json!(h)),
            ));
            c.home_hears = h;
        }
        let pass_off = b.pass_on == Some(false) && c.pass_on;
        if let Some(x) = b.pass_on.filter(|x| *x != c.pass_on) {
            lines.push(store::event(
                "pass_on",
                None,
                Some(&a2.person),
                None,
                Some(json!(x)),
            ));
            c.pass_on = x;
        }
        let now = on.now;
        let r = members::step(&mut *on.file, &cv, |conn, held| {
            store::update(conn, &c)?;
            for x in &lines {
                store::line(conn, held, &c.id, now, x)?;
            }
            Ok(Ok(()))
        })?;
        if let Err(e) = r {
            return Ok(Err(e));
        }
        if !lines.is_empty() {
            let n = on.file.held.seq(&on.file.conn, &cv)?;
            on.notes.changed.insert(cv.clone(), n);
        }
        let l = store::load(&on.file.conn, &cv)?.ok_or("chat: a conversation went")?;
        Ok(Ok((read(&mut on, l)?, on.roster.clone(), pass_off)))
    })
    .await?
    .ok_or_else(ApiError::not_member)?;
    let (x, r, pass_off) = done;
    if pass_off {
        super::rules::passing_on_ended(&core, &p.home, &x.loaded.conv.id);
    }
    ok(answer(&core, &a, &r, &x, &[]).await)
}

// ------------------------------------------------------------------ members

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MemberRef {
    kind: String,
    #[serde(default)]
    id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MembersNew {
    members: Vec<MemberRef>,
    #[serde(default)]
    earlier: bool,
}

async fn add(State(core): St, Auth(p): Auth, Path(cv): Path<String>, Body(b): Body<MembersNew>) -> R {
    let a = Asker::of(&core, &p)?;
    may::before(&a, &Act::Add)?;
    let cv = cv_id(&cv)?;
    if b.members.is_empty() || b.members.len() > MAX_PEOPLE {
        return Err(ApiError::invalid(
            "/members",
            format!("1 to {MAX_PEOPLE} members"),
        ));
    }
    let a2 = a.clone();
    let done = members::on_file(&core, &p.home, Want::Make, move |mut on| {
        let (l, v) = match load_for(&mut on, &a2, &cv, &Act::Add)? {
            Ok(x) => x,
            Err(e) => return Ok(Err(e)),
        };
        let r = on.roster.clone();
        let mut asked = Vec::new();
        let mut groups = Vec::new();
        let mut home = false;
        for (i, x) in b.members.iter().enumerate() {
            let field = format!("/members/{i}/id");
            match (x.kind.as_str(), x.id.as_deref()) {
                (store::PERSON, Some(id)) => {
                    if !r.has(id) {
                        return Ok(Err(ApiError::invalid(
                            field,
                            "not someone of this home who has chat",
                        )));
                    }
                    asked.push((id.to_owned(), Way::Own));
                }
                (store::GROUP, Some(g)) => {
                    let act = Act::AddGroup {
                        group: g,
                        sees: r.groups.contains_key(g) && may::sees(&r, &a2.person, g),
                    };
                    if let Err(e) = may::may(&a2, &act, Some(&v)) {
                        return Ok(Err(e));
                    }
                    if !groups.iter().any(|x| x == g) && !l.has(store::GROUP, g) {
                        groups.push(g.to_owned());
                    }
                    for id in r.groups.get(g).into_iter().flatten() {
                        asked.push((id.clone(), Way::Group(g.to_owned())));
                    }
                }
                (store::HOME, None) => home = true,
                _ => {
                    return Ok(Err(ApiError::invalid(
                        format!("/members/{i}"),
                        "a person or a group with its id, or the home",
                    )));
                }
            }
        }
        let admitted = members::admit(&l, &r, &asked);
        if admitted.people(&l) > MAX_PEOPLE {
            return Ok(Err(members_full()));
        }
        let start = l.person(&a2.person).and_then(|m| m.start).unwrap_or(0);
        let (now, me) = (on.now, a2.person.clone());
        let earlier = b.earlier;
        let home_new = home && !l.has(store::HOME, store::HOME);
        let res = members::step(&mut *on.file, &cv, |conn, held| {
            for g in &groups {
                store::put(conn, &cv, &group_row(g, now))?;
            }
            if home_new {
                let mut h = group_row(store::HOME, now);
                h.kind = store::HOME.to_owned();
                store::put(conn, &cv, &h)?;
                store::line(
                    conn,
                    held,
                    &cv,
                    now,
                    &store::event(store::HOME_ADDED, None, Some(&me), None, None),
                )?;
            }
            for id in &admitted.own {
                if let Some(m) = l.person(id) {
                    let mut m = m.clone();
                    m.own = true;
                    m.through = None;
                    store::put(conn, &cv, &m)?;
                }
            }
            let people = l.people().count();
            for (i, (id, way)) in admitted.joins.iter().enumerate() {
                members::join(
                    conn,
                    held,
                    &l,
                    id,
                    way,
                    earlier.then_some(start),
                    false,
                    people + i,
                    now,
                )?;
                if earlier {
                    store::line(
                        conn,
                        held,
                        &cv,
                        now,
                        &store::event("earlier_shown", Some(id), Some(&me), None, None),
                    )?;
                }
            }
            // Groups added whose people are all in it already, or people
            // now in it in their own name, write no line: the header takes
            // a number of its own.
            if admitted.joins.is_empty() && !home_new && (!groups.is_empty() || !admitted.own.is_empty()) {
                members::numbered(conn, held, &cv)?;
            }
            Ok(Ok(()))
        })?;
        if let Err(e) = res {
            return Ok(Err(e));
        }
        if !admitted.joins.is_empty() || !groups.is_empty() || home_new || !admitted.own.is_empty() {
            let n = on.file.held.seq(&on.file.conn, &cv)?;
            on.notes.changed.insert(cv.clone(), n);
        }
        let l = store::load(&on.file.conn, &cv)?.ok_or("chat: a conversation went")?;
        Ok(Ok((read(&mut on, l)?, r, admitted.not_added)))
    })
    .await?
    .ok_or_else(ApiError::not_member)?;
    let (x, r, not_added) = done;
    ok(answer(&core, &a, &r, &x, &not_added).await)
}

#[derive(Debug, Deserialize)]
struct MemberQuery {
    member: String,
}

async fn take_out(State(core): St, Auth(p): Auth, Path(cv): Path<String>, Query(q): Query<MemberQuery>) -> R {
    let a = Asker::of(&core, &p)?;
    may::before(&a, &Act::Run)?;
    let own = q.member == a.person;
    let cv = cv_id(&cv)?;
    let member = q.member;
    let kind = if member == store::HOME || member == store::RESIDENTS {
        member.clone()
    } else if member.starts_with("u_") {
        store::PERSON.to_owned()
    } else if member.starts_with("g_") {
        store::GROUP.to_owned()
    } else {
        return Err(ApiError::invalid(
            "member",
            "a person, a group, the home or residents",
        ));
    };
    if kind == store::RESIDENTS {
        return Err(ApiError::invalid(
            "member",
            "residents are never taken out of Family",
        ));
    }
    let a2 = a.clone();
    let done = members::on_file(&core, &p.home, Want::Make, move |mut on| {
        let (l, _) = match load_for(&mut on, &a2, &cv, &Act::TakeOut { own })? {
            Ok(x) => x,
            Err(e) => return Ok(Err(e)),
        };
        let (now, me) = (on.now, a2.person.clone());
        let r = on.roster.clone();
        let mut notes = members::Notes::default();
        let res = members::step(&mut *on.file, &cv, |conn, held| {
            match kind.as_str() {
                store::PERSON => {
                    let Some(m) = l.person(&member).filter(|m| m.is_in()) else {
                        return Ok(Ok(()));
                    };
                    let (how, by) = if member == me {
                        (store::LEFT, None)
                    } else {
                        (store::TAKEN_OUT, Some(me.as_str()))
                    };
                    let seq = members::leave(conn, held, &cv, m, how, by, None, now)?;
                    notes.out.push(members::Out {
                        conversation: cv.clone(),
                        person: member.clone(),
                        seq,
                    });
                }
                store::GROUP => {
                    if !l.has(store::GROUP, &member) {
                        return Ok(Ok(()));
                    }
                    let before = held.seq(conn, &cv)?;
                    store::remove(conn, &cv, store::GROUP, &member)?;
                    members::settle_one(conn, held, &cv, &r, now, &mut notes)?;
                    // Its people all stay in another way: no line, and the
                    // header takes a number of its own.
                    if held.seq(conn, &cv)? == before {
                        members::numbered(conn, held, &cv)?;
                    }
                    return Ok(Ok(()));
                }
                _ => {
                    if !l.has(store::HOME, store::HOME) {
                        return Ok(Ok(()));
                    }
                    store::remove(conn, &cv, store::HOME, store::HOME)?;
                    store::line(
                        conn,
                        held,
                        &cv,
                        now,
                        &store::event(store::HOME_TAKEN_OUT, None, Some(&me), None, None),
                    )?;
                }
            }
            members::settle_one(conn, held, &cv, &r, now, &mut notes)?;
            Ok(Ok(()))
        })?;
        if let Err(e) = res {
            return Ok(Err(e));
        }
        let n = on.file.held.seq(&on.file.conn, &cv)?;
        on.notes.changed.insert(cv.clone(), n);
        on.notes.out.extend(notes.out);
        on.notes.left_out.extend(notes.left_out);
        let l = store::load(&on.file.conn, &cv)?.ok_or("chat: a conversation went")?;
        let still = l.is_in(&a2.person);
        Ok(Ok((read(&mut on, l)?, on.roster.clone(), still)))
    })
    .await?
    .ok_or_else(ApiError::not_member)?;
    let (x, r, still) = done;
    // The change took the asker out too (the group they were in by, or
    // themselves): it is made, and there is no conversation of theirs to
    // answer.
    if !still {
        return no_content();
    }
    ok(answer(&core, &a, &r, &x, &[]).await)
}

async fn leave(State(core): St, Auth(p): Auth, Path(cv): Path<String>) -> R {
    let a = Asker::of(&core, &p)?;
    may::before(&a, &Act::Leave)?;
    let cv = cv_id(&cv)?;
    let a2 = a.clone();
    members::on_file(&core, &p.home, Want::Make, move |mut on| {
        let (l, _) = match load_for(&mut on, &a2, &cv, &Act::Leave)? {
            Ok(x) => x,
            Err(e) => return Ok(Err(e)),
        };
        let Some(m) = l.person(&a2.person).cloned() else {
            return Ok(Err(ApiError::not_member()));
        };
        let (now, r) = (on.now, on.roster.clone());
        let mut notes = members::Notes::default();
        let res = members::step(&mut *on.file, &cv, |conn, held| {
            let seq = members::leave(conn, held, &cv, &m, store::LEFT, None, None, now)?;
            notes.out.push(members::Out {
                conversation: cv.clone(),
                person: m.id.clone(),
                seq,
            });
            members::settle_one(conn, held, &cv, &r, now, &mut notes)?;
            Ok(Ok(()))
        })?;
        if let Err(e) = res {
            return Ok(Err(e));
        }
        let n = on.file.held.seq(&on.file.conn, &cv)?;
        on.notes.changed.insert(cv.clone(), n);
        on.notes.out.extend(notes.out);
        Ok(Ok(()))
    })
    .await?
    .ok_or_else(ApiError::not_member)?;
    no_content()
}

// ------------------------------------------------------------------ the asker's own

/// `ChatMine.muted`: until an instant, or `true` until turned back on;
/// `false` ends it.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Muted {
    On(bool),
    Until(String),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MineChange {
    #[serde(default)]
    alerts: Option<String>,
    #[serde(default)]
    muted: Option<Muted>,
}

async fn mine(State(core): St, Auth(p): Auth, Path(cv): Path<String>, Body(b): Body<MineChange>) -> R {
    let a = Asker::of(&core, &p)?;
    may::before(&a, &Act::Open)?;
    let cv = cv_id(&cv)?;
    if let Some(x) = &b.alerts
        && !["all", "mentions", "none"].contains(&x.as_str())
    {
        return Err(ApiError::invalid("/alerts", "all, mentions or none"));
    }
    let muted = match &b.muted {
        None => None,
        Some(Muted::On(true)) => Some(Some(-1)),
        Some(Muted::On(false)) => Some(None),
        Some(Muted::Until(t)) => {
            Some(Some(parse_rfc3339(t).ok_or_else(|| {
                ApiError::invalid("/muted", "an instant, true or false")
            })?))
        }
    };
    let a2 = a.clone();
    let row = members::on_file(&core, &p.home, Want::Make, move |mut on| {
        let (l, _) = match load_for(&mut on, &a2, &cv, &Act::Open)? {
            Ok(x) => x,
            Err(e) => return Ok(Err(e)),
        };
        let Some(mut m) = l.person(&a2.person).cloned() else {
            return Ok(Err(ApiError::not_member()));
        };
        if let Some(x) = &b.alerts {
            m.alerts = Some(x.clone());
        }
        if let Some(x) = muted {
            m.muted = x;
        }
        let res = members::step(&mut *on.file, &cv, |conn, _| store::put(conn, &cv, &m).map(Ok))?;
        if res.is_ok() {
            // The person's overview shows it on their other devices too.
            on.notes.mine.push((cv.clone(), a2.person.clone()));
        }
        Ok(res.map(|()| m))
    })
    .await?
    .ok_or_else(ApiError::not_member)?;
    ok(header::mine(Some(&row), now_ms()))
}
