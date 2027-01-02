//! What the Kids view and lists in events need of the core (docs/contracts/
//! api.md, "Calendars": icons, stars and lists, a list's events, a wish):
//! the events that link a list, as the list's page shows them; a child's
//! wish, sent to whoever may change the calendar as a notification that one
//! answer closes for all of them; who starts in the Kids view; a child's
//! four wishes, which their parents choose; and what an event's reminder
//! says of the lists it links.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use homesm_base::time::{DAY, HOUR, now_ms};
use homesm_words::{fill, key, text};
use serde::Deserialize;
use serde_json::{Value as Json, json};

use super::api::{self, viewer_of};
use super::{Cal, edit, store};
use crate::api::{ApiError, Auth, Body, Principal};
use crate::calendar::{Detail, Level, Occurrence, Owner, Sharing, Viewer};
use crate::core::{Core, lock};
use crate::model::{Model, Right};

type R = Result<Response, ApiError>;

/// Events a list's page shows.
pub const LINKED_MAX: usize = 10;
/// How far ahead a list's events are looked for.
pub const LINKED_AHEAD: i64 = 400 * DAY;
/// Wishes one person sends an hour.
pub const WISHES_PER_HOUR: usize = 10;
/// Wishes whose notifications are remembered, to close them for all at one
/// answer; the oldest goes first.
pub const MAX_OPEN_WISHES: usize = 100;
/// People whose wishes of the last hour are counted.
pub const MAX_WISHERS: usize = 1_000;
/// Characters of a wish.
pub const MAX_WISH: usize = 60;
/// The wishes a child has in the Kids view.
pub const CHILD_WISHES: usize = 4;
/// Characters of the text of a child's wish.
pub const MAX_CHILD_WISH: usize = 30;

/// The wishes the core remembers.
#[derive(Debug, Default)]
pub struct Wishes {
    /// Each open wish's notifications, one per person who got it.
    pub open: VecDeque<Vec<String>>,
    /// When each person sent their wishes of the last hour, by (home, person).
    pub sent: HashMap<(String, String), VecDeque<i64>>,
}

// ------------------------------------------------------------------ the Kids view

/// Whether a person is a child of the home: in a group made from the
/// `young_ones` preset, or in one inside it.
pub fn is_child(m: &Model, home: &str, person: &str) -> bool {
    let scope = crate::groups::scope(m, home);
    m.groups
        .all_of(&scope, person)
        .iter()
        .any(|g| g.preset == Some(crate::groups::Preset::YoungOnes))
}

/// Whether a child of the home is kept from changing a calendar's events:
/// every calendar but one they own themselves (a teenager's own, which they
/// made or linked). Every write path asks it: the API, CalDAV, the
/// capability's commands (`POST /devices/{id}/commands`, MCP, rules).
pub fn barred(m: &Model, home: &str, person: &str, calendar: &str) -> bool {
    is_child(m, home, person)
        && !m
            .calendars
            .get(calendar)
            .is_some_and(|s| s.owned_by(Some(person)))
}

/// Whether the asker learns the names of a calendar's people (owner's
/// decision 9): one who lives in the home (or an administrator), at home or
/// through Remote Link, or a wall panel's own person (`panel`); never a
/// visitor (a guest, the inner circle). The one rule for GET /people, a
/// person's picture (but among the people of one conversation in chat,
/// `pictures::by_chat`) and an event's `list_readers`.
pub fn learns_names(m: &Model, asker: &Principal, panel: bool) -> bool {
    panel || crate::presence::sees_household(m, &asker.home, asker)
}

/// Person ids as a calendar answer gives them to its asker. An id is made
/// of a name (`u_amy`), so an asker who does not learn a calendar's people
/// ([`learns_names`]: a guest, the inner circle) gets every other person
/// as a stand-in id instead: the same for that asker and that person while
/// the core runs, so that a page still sees which calendars and events are
/// one person's, and telling nothing of who it is (a keyed SHA-256, the key
/// made at start and kept in memory only). Their own id stays theirs.
#[derive(Debug, Clone)]
pub struct ShownIds {
    learns: bool,
    asker: String,
}

impl ShownIds {
    /// Every id as it is: for an asker who learns a calendar's people.
    pub fn as_they_are() -> ShownIds {
        ShownIds {
            learns: true,
            asker: String::new(),
        }
    }

    /// The ids an asker gets (`panel`: a wall panel's own person).
    pub fn of(m: &Model, asker: &Principal, panel: bool) -> ShownIds {
        ShownIds {
            learns: learns_names(m, asker, panel),
            asker: asker.person.clone(),
        }
    }

    /// The ids an asker gets, finding out whether they are a wall panel's
    /// own person only when it counts.
    pub async fn for_asker(core: &Core, asker: &Principal) -> ShownIds {
        let ids = ShownIds::of(&lock(&core.model), asker, false);
        if ids.learns
            || !crate::panels::people_of(core, &asker.home)
                .await
                .contains(&asker.person)
        {
            return ids;
        }
        ShownIds::as_they_are()
    }

    /// Whether the asker learns who a calendar's people are.
    pub fn learns(&self) -> bool {
        self.learns
    }

    /// A person's id as the asker gets it.
    pub fn id(&self, person: &str) -> String {
        if self.learns || person == self.asker || !person.starts_with("u_") {
            return person.to_owned();
        }
        use sha2::{Digest, Sha256};
        static KEY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        let key = KEY.get_or_init(|| homesm_base::ids::random(32));
        let mut h = Sha256::new();
        for part in [key.as_str(), &self.asker, person] {
            h.update(part.as_bytes());
            h.update([0]);
        }
        let hex: String = h.finalize()[..8].iter().map(|b| format!("{b:02x}")).collect();
        format!("u_x{hex}")
    }

    /// A calendar answer with its person ids as the asker gets them: each
    /// `owner` that is a person, each `created_by`, and every member of a
    /// `people` list, in it and in all it holds.
    pub fn apply(&self, v: &mut Json) {
        if self.learns {
            return;
        }
        match v {
            Json::Object(o) => {
                for (k, x) in o.iter_mut() {
                    match (k.as_str(), &*x) {
                        ("owner" | "created_by", Json::String(s)) => *x = Json::String(self.id(s)),
                        ("people", Json::Array(_)) => {
                            if let Json::Array(list) = x {
                                for p in list.iter_mut() {
                                    if let Json::String(s) = p {
                                        *s = self.id(s);
                                    }
                                }
                            }
                        }
                        _ => self.apply(x),
                    }
                }
            }
            Json::Array(list) => list.iter_mut().for_each(|x| self.apply(x)),
            _ => {}
        }
    }
}

/// Whether a person is named by a calendar of the home the asker sees (at
/// `busy` or above), its owner or one of the people it is for, to an asker
/// who learns a calendar's people ([`learns_names`]). The asker may then
/// read their name, colour and picture, so that a busy time reads "Amy is
/// busy" with her picture, on a wall panel too.
pub fn named(m: &Model, asker: &Principal, panel: bool, person: &str) -> bool {
    learns_names(m, asker, panel)
        && m.calendars.iter().any(|(id, s)| {
            (s.owned_by(Some(person)) || s.people.iter().any(|x| x == person))
                && m.device_home(id) == Some(asker.home.as_str())
                && asker.device_right(m, id) >= Right::See
        })
}

/// What a child is told when a write is refused.
pub const BARRED: &str =
    "a child of the home changes no events of a calendar that is not their own: send a wish";

/// A person's view as `GET /calendar/view` answers it: `settings.kids`,
/// when they never chose, on for a child of the home.
pub fn kids_default(core: &Core, p: &Principal, v: &mut Json) {
    if !v["settings"]["kids"].is_boolean() {
        let child = is_child(&lock(&core.model), &p.home, &p.person);
        if !v["settings"].is_object() {
            v["settings"] = json!({});
        }
        v["settings"]["kids"] = json!(child);
    }
}

// ------------------------------------------------------------------ a list's events

/// The first occurrence of each event that has not ended by `now`.
fn first_per_event(mut list: Vec<Occurrence>, now: i64) -> Vec<Occurrence> {
    list.retain(|o| {
        o.occurrence.ends > now || (o.occurrence.ends == o.occurrence.starts && o.occurrence.starts >= now)
    });
    list.sort_by_key(|o| o.occurrence.starts);
    let mut seen: Vec<String> = Vec::new();
    list.into_iter()
        .filter(|o| {
            let first = !seen.contains(&o.occurrence.event);
            if first {
                seen.push(o.occurrence.event.clone());
            }
            first
        })
        .collect()
}

/// `GET /calendar/linked/{list}`: the events that link a list the asker
/// sees, each its next occurrence, at the asker's level from `titles` up.
pub(crate) async fn linked_get(State(core): State<Arc<Core>>, Auth(p): Auth, Path(list): Path<String>) -> R {
    let viewer = viewer_of(&core, &p);
    if !viewer.lists.contains(&list) {
        return Err(ApiError::not_found("list"));
    }
    let now = now_ms();
    let (from, to) = (now - DAY, now + LINKED_AHEAD);
    let order = api::visible(&core, &p);
    let cals: Vec<(String, Cal)> = {
        let c = lock(&core.calendars);
        order
            .iter()
            .filter_map(|id| c.cals.get(id).map(|x| (id.clone(), x.clone())))
            .collect()
    };
    let mut found: Vec<Occurrence> = Vec::new();
    for (id, x) in &cals {
        if x.kept() {
            let (id2, l2) = (id.clone(), list.clone());
            let rows = core
                .db
                .call(move |dbs| store::linking(&dbs.home, &id2, &l2))
                .await
                .unwrap_or_default();
            if rows.is_empty() {
                continue;
            }
            let tz = core.home_time_zone(&x.home);
            let skips = super::Skips::of(&core, &x.home, from, to);
            let (occ, _) = super::expand_rows(&rows, &x.sharing.people, &tz, &skips, from, to);
            found.extend(first_per_event(occ, now));
        } else {
            let c = lock(&core.calendars);
            let events: Vec<&String> = c
                .synced
                .get(id)
                .map(|m| {
                    m.iter()
                        .filter(|(_, k)| k.marks.lists.contains(&list))
                        .map(|(e, _)| e)
                        .collect()
                })
                .unwrap_or_default();
            if events.is_empty() {
                continue;
            }
            if let Some(h) = c.index.get(&x.home) {
                let occ: Vec<Occurrence> = h
                    .of_calendar(id)
                    .filter(|o| events.contains(&&o.occurrence.event))
                    .collect();
                found.extend(first_per_event(occ, now));
            }
        }
    }
    let tz = core.home_time_zone(&p.home);
    let items: Vec<Json> = api::seen_items(&core, &viewer, &order, found, &[])
        .into_iter()
        .filter(|(i, _)| i.detail >= Detail::Titles && i.marks.lists.contains(&list))
        .take(LINKED_MAX)
        .map(|(i, can)| api::item_json(&i, can, &tz))
        .collect();
    let mut v = json!({ "items": items });
    ShownIds::for_asker(&core, &p).await.apply(&mut v);
    Ok((StatusCode::OK, axum::Json(v)).into_response())
}

// ------------------------------------------------------------------ a wish

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WishIn {
    calendar: String,
    title: String,
    #[serde(default)]
    icon: Option<String>,
    /// The child a wall panel's own person sends it for.
    #[serde(default)]
    who: Option<String>,
}

/// Who a wish is from: a person by name, or a wall panel nobody named.
enum From<'a> {
    Person(&'a str),
    Panel(&'a str),
}

/// A wish's words for a person, in their language: its message and its
/// button.
fn wish_words(lang: &str, from: &From, title: &str, icon: Option<&str>) -> (String, &'static str) {
    let what = match icon {
        Some(i) => format!("{i} {title}"),
        None => title.to_owned(),
    };
    let (pattern, name, value) = match from {
        From::Person(name) => (key!("calendar.wish_person"), "name", name),
        From::Panel(panel) => (key!("calendar.wish_panel"), "panel", panel),
    };
    let message = fill(text(lang, pattern), &[(name, value), ("what", &what)]);
    let label = text(lang, key!("calendar.wish_make"));
    (message, label)
}

/// A text as a part of an address: what is not a letter, a digit or one
/// of `-._~` is written as `%XX`.
pub fn enc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Whether a person of a home may change a calendar: `control` on it and
/// `full`, and no child.
fn may_change(m: &Model, home: &str, calendar: &str, sharing: &Sharing, person: &str) -> bool {
    let Some(p) = m.people.get(person) else {
        return false;
    };
    let rights = crate::building::rights_in(m, p, home).unwrap_or_default();
    edit::of_home(m, home, person)
        && !barred(m, home, person, calendar)
        && m.right_of(Some(person), &rights, calendar) >= Right::Control
        && sharing.level(Some(person), &Viewer::groups_of(m, home, person)) == Level::Full
}

/// The people of a home who may change a calendar (`control` on it and
/// `full`; no child), but `but`, each with their language.
fn changers(m: &Model, home: &str, calendar: &str, x: &Cal, but: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = m
        .people
        .iter()
        .filter(|(id, _)| id.as_str() != but && may_change(m, home, calendar, &x.sharing, id))
        .map(|(id, _)| (id.clone(), m.locale_of(id)))
        .collect();
    out.sort();
    out
}

/// `POST /calendar/wish`: a wish to whoever may change the calendar. A
/// wall panel's own person may say which child of the home it is from;
/// without one, it is from the panel and for nobody. The answer says how
/// many got it, and who only where that tells the asker nothing the
/// calendar's rights keep from them: a home calendar, or one whose levels
/// the asker sets (a personal calendar's grants are its owner's to know).
/// The calendar a wish goes to as the asker may use it, whether the asker
/// is a wall panel's own person, and a child it names checked: what both
/// `POST` and `GET /calendar/wish` ask first.
async fn wish_to(
    core: &Arc<Core>,
    p: &Principal,
    calendar: &str,
    who: Option<&str>,
) -> Result<(api::Asker, bool), ApiError> {
    let a = api::may(core, p, calendar, Right::See)?;
    let panel = crate::panels::people_of(core, &p.home).await.contains(&p.person);
    if let Some(who) = who {
        let m = lock(&core.model);
        if !panel || !edit::of_home(&m, &p.home, who) || !is_child(&m, &p.home, who) {
            return Err(ApiError::invalid(
                "/who",
                "a child of the home, given by a wall panel's own person",
            ));
        }
    }
    if !a.cal.kept() {
        return Err(ApiError::invalid("/calendar", "a calendar kept in HomeSM"));
    }
    Ok((a, panel))
}

/// Who got a wish, or would get it, as its asker may learn it: how many,
/// and on a home calendar or one whose levels the asker sets, to one who
/// learns a calendar's people, those of them the asker may see (`to`),
/// the rest counted (`others`).
fn recipients_json(m: &Model, p: &Principal, panel: bool, a: &api::Asker, to: Vec<String>) -> Json {
    let count = to.len();
    let mut out = json!({ "count": count });
    if (matches!(a.cal.sharing.owner, crate::calendar::Owner::Home) || a.sets_levels())
        && learns_names(m, p, panel)
    {
        let named: Vec<String> = to
            .into_iter()
            .filter(|x| crate::api::listed(m, p, panel, x))
            .collect();
        if named.len() < count {
            out["others"] = json!(count - named.len());
        }
        out["to"] = json!(named);
    }
    out
}

#[derive(Deserialize)]
pub(crate) struct WishAsk {
    calendar: String,
    #[serde(default)]
    who: Option<String>,
}

/// `GET /calendar/wish`: whom a wish to the calendar would go to now, as
/// its `POST` would answer, sending nothing and counting against no limit.
pub(crate) async fn wish_get(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    axum::extract::Query(q): axum::extract::Query<WishAsk>,
) -> R {
    let (a, panel) = wish_to(&core, &p, &q.calendar, q.who.as_deref()).await?;
    let wisher = q.who.as_deref().unwrap_or(&p.person);
    let m = lock(&core.model);
    let to: Vec<String> = changers(&m, &p.home, &q.calendar, &a.cal, wisher)
        .into_iter()
        .map(|(x, _)| x)
        .collect();
    let out = recipients_json(&m, &p, panel, &a, to);
    Ok((StatusCode::OK, axum::Json(out)).into_response())
}

pub(crate) async fn wish_post(State(core): State<Arc<Core>>, Auth(p): Auth, Body(b): Body<WishIn>) -> R {
    let (a, panel) = wish_to(&core, &p, &b.calendar, b.who.as_deref()).await?;
    let title: String = b.title.split_whitespace().collect::<Vec<_>>().join(" ");
    let n = title.chars().count();
    if n == 0 || n > MAX_WISH {
        return Err(ApiError::invalid("/title", "a text of 1 to 60 characters"));
    }
    let icon = match &b.icon {
        Some(i) => Some(edit::icon_of(i).map_err(|_| ApiError::invalid("/icon", "an emoji"))?),
        None => None,
    };
    let now = now_ms();
    {
        let mut c = lock(&core.calendars);
        let w = &mut c.wishes;
        let key = (p.home.clone(), p.person.clone());
        if w.sent.len() >= MAX_WISHERS && !w.sent.contains_key(&key) {
            w.sent.retain(|_, t| t.back().is_some_and(|x| now - x < HOUR));
            if w.sent.len() >= MAX_WISHERS {
                return Err(ApiError::new(
                    StatusCode::TOO_MANY_REQUESTS,
                    "limit_reached",
                    "too many wishes in this hour",
                ));
            }
        }
        let sent = w.sent.entry(key).or_default();
        sent.retain(|x| now - x < HOUR);
        if sent.len() >= WISHES_PER_HOUR {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "limit_reached",
                "at most 10 wishes an hour",
            ));
        }
        sent.push_back(now);
    }
    // From the child named, else the asker; a panel nobody named is for nobody.
    let wisher = b.who.as_deref().unwrap_or(&p.person);
    let for_whom = (!panel || b.who.is_some()).then_some(wisher);
    let (to, name) = {
        let m = lock(&core.model);
        let name = m.people.get(wisher).map(|x| x.name.clone()).unwrap_or_default();
        (changers(&m, &p.home, &b.calendar, &a.cal, wisher), name)
    };
    let from = if for_whom.is_some() {
        From::Person(&name)
    } else {
        From::Panel(&name)
    };
    let mut link = format!("/calendar/wish?wish={}", enc(&title));
    if let Some(w) = for_whom {
        link.push_str(&format!("&for={}", enc(w)));
    }
    link.push_str(&format!("&calendar={}", enc(&b.calendar)));
    if let Some(i) = &icon {
        link.push_str(&format!("&icon={}", enc(i)));
    }
    let mut notes = Vec::new();
    for (person, lang) in &to {
        let (message, label) = wish_words(lang, &from, &title, icon.as_deref());
        let act = homesm_rules::NotifyAction {
            id: "make".into(),
            label: label.into(),
            link: Some(link.clone()),
        };
        notes.push(crate::automation::notify_one(
            &core,
            &p.home,
            person,
            None,
            &message,
            "normal",
            std::slice::from_ref(&act),
            &p.cause(),
            now,
        ));
    }
    if notes.len() > 1 {
        let mut c = lock(&core.calendars);
        while c.wishes.open.len() >= MAX_OPEN_WISHES {
            c.wishes.open.pop_front();
        }
        c.wishes.open.push_back(notes);
    }
    // Named only to one who learns a calendar's people, and only those they
    // may see: the rest are counted.
    let out = recipients_json(
        &lock(&core.model),
        &p,
        panel,
        &a,
        to.into_iter().map(|(x, _)| x).collect(),
    );
    Ok((StatusCode::OK, axum::Json(out)).into_response())
}

/// A notification of a wish was answered: the others of that wish are
/// answered the same, so one answer closes it for all. Whether it was one.
pub fn wish_answered(core: &Arc<Core>, notification: &str, action: &str) -> bool {
    let others: Vec<String> = {
        let mut c = lock(&core.calendars);
        let Some(i) = c
            .wishes
            .open
            .iter()
            .position(|n| n.iter().any(|x| x == notification))
        else {
            return false;
        };
        c.wishes
            .open
            .remove(i)
            .unwrap_or_default()
            .into_iter()
            .filter(|x| x != notification)
            .collect()
    };
    crate::notifications::close(core, |n| others.contains(&n.id), action);
    true
}

// ------------------------------------------------------------------ a child's four wishes

/// Whether the asker is one of the parents of the home's children, who
/// choose a child's four wishes and lead a power hunt (energy/hunt.rs): an
/// administrator, or an adult who lives in
/// the home and may change a home calendar kept in HomeSM (`control` on it,
/// and `full`), no child; never the inner circle (grandparents, a
/// babysitter) nor a guest, even with `control`.
pub(crate) fn is_parent(core: &Core, p: &Principal) -> bool {
    if p.is_admin() {
        return true;
    }
    if !crate::presence::sees_household(&lock(&core.model), &p.home, p) {
        return false;
    }
    let home: Vec<(String, Arc<Sharing>)> = {
        let c = lock(&core.calendars);
        c.cals
            .iter()
            .filter(|(_, x)| x.kept() && x.home == p.home && matches!(x.sharing.owner, Owner::Home))
            .map(|(id, x)| (id.clone(), x.sharing.clone()))
            .collect()
    };
    let m = lock(&core.model);
    home.iter()
        .any(|(id, s)| may_change(&m, &p.home, id, s, &p.person))
}

/// What `/people/{id}/wishes` answers about a person: `Ok(writable)` when
/// the asker may read their wishes (whoever may see the person, and the
/// child's parents), and whether they may choose them too.
async fn wishes_of(core: &Core, p: &Principal, id: &str) -> Result<bool, ApiError> {
    let (known, child) = {
        let m = lock(&core.model);
        (
            m.people.contains_key(id) && crate::api::of_home(&m, p, id),
            is_child(&m, &p.home, id),
        )
    };
    if !known {
        return Err(ApiError::not_found("person"));
    }
    let writable = child && is_parent(core, p);
    if writable || crate::pictures::sees(core, p, id).await {
        Ok(writable)
    } else {
        Err(ApiError::not_found("person"))
    }
}

/// A child's chosen wishes, in their order; empty: the usual four.
async fn read_wishes(core: &Core, id: &str) -> Result<Vec<Json>, ApiError> {
    let id = id.to_owned();
    Ok(core
        .db
        .call(move |dbs| {
            let mut st = dbs
                .home
                .prepare("SELECT icon, text FROM person_wish WHERE person = ?1 ORDER BY slot")
                .map_err(|e| e.to_string())?;
            let rows = st
                .query_map([&id], |r| {
                    Ok(json!({ "icon": r.get::<_, String>(0)?, "text": r.get::<_, String>(1)? }))
                })
                .map_err(|e| e.to_string())?
                .flatten()
                .take(CHILD_WISHES)
                .collect::<Vec<_>>();
            Ok::<_, String>(rows)
        })
        .await?)
}

/// `Wishes`: the four chosen, left out while they are the usual four.
fn wishes_json(wishes: Vec<Json>, writable: bool) -> Json {
    let mut v = json!({ "writable": writable });
    if wishes.len() == CHILD_WISHES {
        v["wishes"] = json!(wishes);
    }
    v
}

/// `GET /people/{id}/wishes`: a person's four wishes in the Kids view.
pub(crate) async fn wishes_get(State(core): State<Arc<Core>>, Auth(p): Auth, Path(id): Path<String>) -> R {
    let writable = wishes_of(&core, &p, &id).await?;
    let wishes = read_wishes(&core, &id).await?;
    Ok((StatusCode::OK, axum::Json(wishes_json(wishes, writable))).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChildWish {
    icon: String,
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WishesIn {
    wishes: Vec<ChildWish>,
}

/// Whether the asker may choose a person's wishes: the person is one of
/// the home's and a child, and the asker one of the parents.
async fn may_choose(core: &Core, p: &Principal, id: &str) -> Result<(), ApiError> {
    if wishes_of(core, p, id).await? {
        return Ok(());
    }
    if !is_child(&lock(&core.model), &p.home, id) {
        return Err(ApiError::invalid(
            "/wishes",
            "wishes are chosen for a child of the home",
        ));
    }
    Err(ApiError::forbidden(
        "only an administrator or the child's parents choose a child's wishes",
    ))
}

/// `PUT /people/{id}/wishes`: a child's four wishes, by an administrator
/// or one of the child's parents.
pub(crate) async fn wishes_put(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
    Body(b): Body<WishesIn>,
) -> R {
    may_choose(&core, &p, &id).await?;
    if b.wishes.len() != CHILD_WISHES {
        return Err(ApiError::invalid("/wishes", "exactly 4 wishes"));
    }
    let mut rows: Vec<(String, String)> = Vec::with_capacity(CHILD_WISHES);
    for (i, w) in b.wishes.iter().enumerate() {
        let icon = edit::icon_of(&w.icon).map_err(|_| {
            ApiError::invalid(
                format!("/wishes/{i}/icon"),
                "an emoji or a sign of at most 16 characters",
            )
        })?;
        let text: String = w.text.split_whitespace().collect::<Vec<_>>().join(" ");
        let n = text.chars().count();
        if n == 0 || n > MAX_CHILD_WISH {
            return Err(ApiError::invalid(
                format!("/wishes/{i}/text"),
                "a text of 1 to 30 characters",
            ));
        }
        rows.push((icon, text));
    }
    let (id2, rows2) = (id.clone(), rows.clone());
    core.db
        .call(move |dbs| {
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM person_wish WHERE person = ?1", [&id2])
                .map_err(|e| e.to_string())?;
            for (slot, (icon, text)) in rows2.iter().enumerate() {
                tx.execute(
                    "INSERT INTO person_wish (person, slot, icon, text) VALUES (?1, ?2, ?3, ?4)",
                    rusqlite::params![id2, slot as i64, icon, text],
                )
                .map_err(|e| e.to_string())?;
            }
            tx.commit().map_err(|e| e.to_string())
        })
        .await?;
    let wishes = rows
        .into_iter()
        .map(|(icon, text)| json!({ "icon": icon, "text": text }))
        .collect();
    Ok((StatusCode::OK, axum::Json(wishes_json(wishes, true))).into_response())
}

/// `DELETE /people/{id}/wishes`: the usual four again.
pub(crate) async fn wishes_delete(State(core): State<Arc<Core>>, Auth(p): Auth, Path(id): Path<String>) -> R {
    may_choose(&core, &p, &id).await?;
    core.db
        .call(move |dbs| {
            dbs.home
                .execute("DELETE FROM person_wish WHERE person = ?1", [&id])
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ------------------------------------------------------------------ reminders

/// What a reminder says of an event's lists, for one who sees them: the
/// count of each list's items to do ("5 things on Shopping"), and a button
/// that opens each. Lists the person may not see are not there.
pub fn reminder_lists(
    core: &Core,
    lang: &str,
    lists: &[String],
) -> (String, Vec<homesm_rules::NotifyAction>) {
    let mut words = Vec::new();
    let mut acts = Vec::new();
    for l in lists {
        let Some(v) = crate::lists::list_json(core, l) else {
            continue;
        };
        let name = v["name"].as_str().unwrap_or_default().to_owned();
        let open = v["open"].as_u64().unwrap_or(0);
        words.push(things(lang, open, &name));
        acts.push(homesm_rules::NotifyAction {
            id: format!("open.{l}"),
            label: open_label(lang, &name),
            link: Some(format!("/lists/{}", enc(l))),
        });
    }
    (words.join(" · "), acts)
}

/// "5 things on Shopping" in a language.
fn things(lang: &str, n: u64, list: &str) -> String {
    let count = n.to_string();
    fill(
        homesm_words::counted(lang, key!("calendar.things"), n),
        &[("count", &count), ("list", list)],
    )
}

/// "Open Shopping" in a language.
fn open_label(lang: &str, list: &str) -> String {
    fill(text(lang, key!("calendar.open_list")), &[("list", list)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_in_each_language() {
        assert_eq!(things("en", 5, "Shopping"), "5 things on Shopping");
        assert_eq!(things("en", 1, "Shopping"), "1 thing on Shopping");
        assert_eq!(things("pl", 2, "Zakupy"), "2 rzeczy na liście Zakupy");
        assert_eq!(things("it", 11, "Spesa"), "11 cose nella lista «Spesa»");
        assert_eq!(enc("Zoo 🦁"), "Zoo%20%F0%9F%A6%81");
        let (m, b) = wish_words("de", &From::Person("Mia"), "Zoo", Some("🦁"));
        assert_eq!(m, "Mia wünscht sich: 🦁 Zoo");
        assert_eq!(b, "Termin daraus machen");
        let (m, _) = wish_words("it", &From::Panel("Cucina"), "Parco", None);
        assert_eq!(m, "Desiderio dal pannello «Cucina»: Parco");
    }
}
