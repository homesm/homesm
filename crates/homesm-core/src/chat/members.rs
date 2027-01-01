//! Who is in each conversation (docs/contracts/api.md, "Chat kept in
//! HomeSM", "Members" and "Family"): people in their own name, groups of
//! people whose people are worked out from the home's groups, `residents`
//! (whoever lives here now) and the home. A change of people, groups or
//! rights is applied to every conversation of the home right after it
//! while the file is open, and when the file is next opened otherwise,
//! before anything is served ([`settle`]): each new person gets their own
//! start and the conversation says they joined; whoever may no longer be in
//! it is out, with its line; two people who may not talk are never in one
//! conversation, Family's rule deciding which of them is left out.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use rusqlite::Connection;
use serde_json::json;

use crate::api::ApiError;
use crate::core::{Core, lock};
use crate::db::{ChatFile, ChatOpen, Dbs};

use super::held::Held;
use super::roster::{self, Roster};
use super::store::{self, Loaded, Member};

/// The people of one conversation, a group counted as its people, the home
/// not counted: a group conversation's limit, which Family and the home's
/// 100 people keep too.
pub const MAX_PEOPLE: usize = 100;
/// Family alerts for everything a person who joins it while it has at most
/// this many people; for mentions beyond.
pub const FAMILY_ALL_UP_TO: usize = 6;

/// Which file a step of chat works on, and whether chat must be on in the
/// home for it, as the writer has it: a step is judged on the writer, in
/// the order of the step that turns chat off, never by a look the route or
/// the queue took before it (nothing of chat is written while chat is off).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Want {
    /// The file, made with Family when it is not there, while chat is on;
    /// `chat_off` while it is off. Every step of a route that needs chat on
    /// (a message, a read mark, a picture, a conversation's change, what
    /// the pages read) and the queue's messages.
    Make,
    /// The file when there is one, with chat on or off: only the steps the
    /// contract runs while chat is off. Erasing one's own and the home's
    /// notices of an erase or a shorter keeping time ("they work while
    /// chat is off", so that the members can save theirs), saving ("while
    /// chat is off too"), the night ("with chat off it runs on the kept
    /// file"), removing a person (out of every conversation at once, chat
    /// on or not), and the names of one's conversations while it is off.
    Existing,
    /// Only a file that is open now: a closed one is worked out when next
    /// opened.
    IfOpen,
    /// The file when there is one, only while chat is on in the home;
    /// nothing, and nothing opened, while it is off: what the core does of
    /// itself (a camera's still that arrives after chat was turned off;
    /// a rule's mark under a message and its buttons settled; what
    /// messages still had to do at a start).
    WhileOn,
}

/// Someone who is out of a conversation, and the number of the line that
/// says so: the last thing their client gets on its topic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Out {
    pub conversation: String,
    pub person: String,
    pub seq: i64,
}

/// What a step of chat leaves to tell, after it is on the disk.
#[derive(Debug, Default)]
pub struct Notes {
    /// People newly left out of Family, and with whom they may not talk:
    /// the home's administrators are told by a notification of the core's
    /// own.
    pub left_out: Vec<(String, String)>,
    /// People out of a conversation: their last frame on its topic
    /// ([`super::live::out`]).
    pub out: Vec<Out>,
    /// Conversations whose header changed, with their newest number.
    pub changed: BTreeMap<String, i64>,
    /// Messages written or changed, each with the number its change took
    /// ([`super::sync::Changed`]), in the order of their numbers.
    pub messages: Vec<super::sync::Changed>,
    /// Read marks that moved: conversation, person, the number.
    pub read: Vec<(String, String, i64)>,
    /// A person's own alerts or mute of a conversation changed: their
    /// overview shows it again. Conversation, person.
    pub mine: Vec<(String, String)>,
    /// Conversations whose `expired_before` moved (the night's keeping time
    /// and limits), with the number that took: the change carries it with
    /// the header, and a client drops what it holds from before it.
    pub expired: BTreeMap<String, i64>,
    /// The conversations a step of messages read (`write::step`), as it
    /// read them: storing messages changes neither a conversation's row nor
    /// its members, so what the writer tells after the step is made from
    /// these and they are not read again. At most the step's
    /// messages' conversations.
    pub loaded: BTreeMap<String, super::store::Loaded>,
}

// ------------------------------------------------------------------ the plan

/// How a person is in a conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Way {
    Own,
    Group(String),
    Residents,
}

impl Way {
    fn through(&self) -> Option<String> {
        match self {
            Way::Own => None,
            Way::Group(g) => Some(g.clone()),
            Way::Residents => Some(store::RESIDENTS.to_owned()),
        }
    }
    fn group(&self) -> Option<&str> {
        match self {
            Way::Group(g) => Some(g),
            _ => None,
        }
    }
}

/// What working a conversation out against a roster changes.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// People in it now who are out: why, the group they were in through,
    /// and with whom they may not talk.
    pub outs: Vec<(String, &'static str, Option<String>, Option<String>)>,
    /// People who join, and how.
    pub joins: Vec<(String, Way)>,
    /// People in it who stay another way.
    pub retags: Vec<(String, Way)>,
    /// People who would join but may not talk with someone in it, or find
    /// it full: not added (with whom, none for the limit).
    pub not_added: Vec<(String, Option<String>)>,
    /// Who runs a group conversation from now, when who ran it is out.
    pub runs: Option<String>,
    /// Groups among its members that are no group of the home (one removed,
    /// or one a restored home no longer has): they go, and their people with
    /// them unless in another way.
    pub groups_gone: Vec<String>,
    /// Of a direct conversation's two, one who was out of it while they had
    /// no chat or were no member of the home and may chat here again: in it
    /// again as they were ([`back`]). At most its two people.
    pub back: Vec<String>,
}

/// The ways a person of the roster has into a conversation now, the one
/// they are in through first when it still holds.
fn way_in(l: &Loaded, r: &Roster, person: &str, now_through: Option<&str>) -> Option<Way> {
    let mut ways: Vec<Way> = l
        .groups()
        .filter(|g| r.groups.get(&g.id).is_some_and(|p| p.contains(person)))
        .map(|g| Way::Group(g.id.clone()))
        .collect();
    if l.has(store::RESIDENTS, store::RESIDENTS) && r.people.get(person).is_some_and(|s| s.lives_here) {
        ways.push(Way::Residents);
    }
    if let Some(t) = now_through
        && let Some(i) = ways.iter().position(|w| w.through().as_deref() == Some(t))
    {
        return Some(ways.swap_remove(i));
    }
    ways.into_iter().next()
}

/// Works a conversation out against the roster: who is out, who joins,
/// who is not added, who runs it. `here_since` says since when a person
/// lives here, for Family's rule.
pub fn plan(l: &Loaded, r: &Roster, here_since: &dyn Fn(&str) -> i64) -> Plan {
    let mut p = Plan {
        groups_gone: l
            .groups()
            .filter(|g| !r.groups.contains_key(&g.id))
            .map(|g| g.id.clone())
            .collect(),
        ..Plan::default()
    };
    let family = l.conv.kind == store::FAMILY;
    let direct = l.conv.kind == store::DIRECT;
    // Those in it now, by when they joined.
    let mut kept: Vec<&Member> = Vec::new();
    for m in l.people() {
        if !r.has(&m.id) {
            let how = if r.without.contains(&m.id) {
                store::NO_CHAT
            } else {
                store::GONE
            };
            p.outs.push((m.id.clone(), how, m.through.clone(), None));
            continue;
        }
        if m.own || direct {
            kept.push(m);
            continue;
        }
        match way_in(l, r, &m.id, m.through.as_deref()) {
            Some(w) => {
                if w.through() != m.through {
                    p.retags.push((m.id.clone(), w));
                }
                kept.push(m);
            }
            None => p
                .outs
                .push((m.id.clone(), store::THROUGH, m.through.clone(), None)),
        }
    }
    if direct {
        // Nobody else joins a direct conversation, and two who may no longer
        // talk keep it to read. One of its two who was out of it while they
        // had no chat or were no member of the home (a flat's membership
        // that ended) is in it again once they may chat here again; until
        // then the other reads it and writes nothing (`may::read_only`).
        p.back = l
            .members
            .iter()
            .filter(|m| {
                m.kind == store::PERSON
                    && !m.is_in()
                    && matches!(m.left_how.as_deref(), Some(store::NO_CHAT | store::GONE))
                    && r.has(&m.id)
            })
            .map(|m| m.id.clone())
            .collect();
        return p;
    }
    // In Family, where each of two leaves the other out, the one who came to
    // live here later is out: its first people all joined at one time.
    kept.sort_by(|a, b| {
        let here = if family {
            here_since(&a.id).cmp(&here_since(&b.id))
        } else {
            std::cmp::Ordering::Equal
        };
        here.then_with(|| a.since.cmp(&b.since))
            .then_with(|| a.id.cmp(&b.id))
    });
    // Who would join: the people of its groups and `residents` who are not
    // in it and did not leave it or were not taken out.
    let mut joiners: BTreeMap<String, Way> = BTreeMap::new();
    for id in r.people.keys() {
        if l.is_in(id) {
            continue;
        }
        if l.person(id)
            .and_then(|m| m.left_how.as_deref())
            .is_some_and(store::blocks)
        {
            continue;
        }
        if let Some(w) = way_in(l, r, id, None) {
            joiners.insert(id.clone(), w);
        }
    }
    let mut new: Vec<(String, Way)> = joiners.into_iter().collect();
    new.sort_by(|a, b| {
        here_since(&a.0)
            .cmp(&here_since(&b.0))
            .then_with(|| a.0.cmp(&b.0))
    });
    // Who may stay with whom, those in it first, by when they joined.
    let mut stay: Vec<String> = Vec::new();
    let mut out_now: BTreeSet<String> = BTreeSet::new();
    let candidates = kept
        .iter()
        .map(|m| (m.id.clone(), None))
        .chain(new.into_iter().map(|(id, w)| (id, Some(w))));
    for (id, way) in candidates {
        let conflicts: Vec<String> = stay.iter().filter(|k| !r.may_talk(&id, k)).cloned().collect();
        let joining = way.is_some();
        if conflicts.is_empty() {
            if joining && stay.len() >= MAX_PEOPLE {
                p.not_added.push((id, None));
                continue;
            }
            stay.push(id.clone());
            if let Some(w) = way {
                p.joins.push((id, w));
            }
            continue;
        }
        // Of two who may not talk, the one whom the other's list does not
        // name is out; where each leaves the other out, the later one. A
        // joiner never takes the place of someone in it, but in Family,
        // where the rule holds for whoever comes to live here.
        let wins = (family || !joining)
            && conflicts
                .iter()
                .all(|k| r.leaves_out(&id, k) && !r.leaves_out(k, &id));
        if wins {
            for k in &conflicts {
                stay.retain(|x| x != k);
                out_now.insert(k.clone());
                if let Some(i) = p.joins.iter().position(|(j, _)| j == k) {
                    p.joins.remove(i);
                    p.not_added.push((k.clone(), Some(id.clone())));
                } else {
                    p.outs.push((k.clone(), store::LEFT_OUT, None, Some(id.clone())));
                }
            }
            stay.push(id.clone());
            if let Some(w) = way {
                p.joins.push((id, w));
            }
        } else if joining {
            p.not_added.push((id, conflicts.first().cloned()));
        } else {
            out_now.insert(id.clone());
            p.outs
                .push((id, store::LEFT_OUT, None, conflicts.first().cloned()));
        }
    }
    p.retags.retain(|(id, _)| !out_now.contains(id));
    // A group conversation whose runner is out is run by the one in it
    // longest, in their own name or through a group.
    if l.conv.kind == store::GROUP_KIND {
        let runner_stays = kept.iter().any(|m| m.runs() && stay.contains(&m.id));
        if !runner_stays {
            p.runs = kept
                .iter()
                .find(|m| stay.contains(&m.id))
                .map(|m| m.id.clone())
                .or_else(|| p.joins.first().map(|(id, _)| id.clone()));
        }
    }
    p
}

// ------------------------------------------------------------------ applying

/// A person's alerts from the start: everything in direct and
/// group conversations; in Family, everything when it has at most
/// [`FAMILY_ALL_UP_TO`] people as they join, else mentions.
pub fn alerts_from_start(kind: &str, people: usize) -> &'static str {
    if kind == store::FAMILY && people > FAMILY_ALL_UP_TO {
        "mentions"
    } else {
        "all"
    }
}

/// A new person row: in it, from `start`.
fn row(id: &str, way: &Way, start: i64, now: i64, alerts: &str, was: Option<&Member>) -> Member {
    Member {
        kind: store::PERSON.to_owned(),
        id: id.to_owned(),
        role: "member".to_owned(),
        since: now,
        own: *way == Way::Own,
        through: way.through(),
        start: Some(start),
        read: None,
        // A start value is the person's from then on.
        alerts: was
            .and_then(|m| m.alerts.clone())
            .or_else(|| Some(alerts.to_owned())),
        muted: was.and_then(|m| m.muted),
        left: None,
        left_how: None,
        left_note: None,
    }
}

/// A person joins: the line that says so, unless `quiet`, and their start
/// from it (or `start` when given: earlier messages shown, or a new
/// conversation); their start.
#[allow(clippy::too_many_arguments)]
pub fn join(
    conn: &Connection,
    held: &mut Held,
    l: &Loaded,
    id: &str,
    way: &Way,
    start: Option<i64>,
    quiet: bool,
    people: usize,
    now: i64,
) -> Result<i64, String> {
    let line = if quiet {
        None
    } else {
        Some(store::line(
            conn,
            held,
            &l.conv.id,
            now,
            &store::event("joined", Some(id), None, way.group(), None),
        )?)
    };
    let start = start.or(line).unwrap_or(0);
    let alerts = alerts_from_start(&l.conv.kind, people + 1);
    store::put(conn, &l.conv.id, &row(id, way, start, now, alerts, l.person(id)))?;
    Ok(start)
}

/// A person who is in a conversation is out: their row keeps why, and the
/// line that says so takes a number, which is answered.
#[allow(clippy::too_many_arguments)]
pub fn leave(
    conn: &Connection,
    held: &mut Held,
    cv: &str,
    was: &Member,
    how: &str,
    by: Option<&str>,
    with: Option<&str>,
    now: i64,
) -> Result<i64, String> {
    let (event, through, by) = match how {
        store::TAKEN_OUT => ("taken_out", None, by),
        store::LEFT_OUT => ("taken_out", None, None),
        store::THROUGH => (
            "left",
            was.through.as_deref().filter(|t| t.starts_with("g_")),
            None,
        ),
        _ => ("left", None, None),
    };
    let seq = store::line(
        conn,
        held,
        cv,
        now,
        &store::event(event, Some(&was.id), by, through, None),
    )?;
    let mut m = was.clone();
    m.role = "member".to_owned();
    m.left = Some(now);
    m.left_how = Some(how.to_owned());
    m.left_note = note(by, with);
    store::put(conn, cv, &m)?;
    Ok(seq)
}

/// One of a direct conversation's two in it again ([`Plan::back`]), as they
/// were: their start, read mark, alerts and mute kept, since nothing was
/// written there while they were out; the line that says so takes a
/// number, which is answered.
fn back(conn: &Connection, held: &mut Held, cv: &str, was: &Member, now: i64) -> Result<i64, String> {
    let seq = store::line(
        conn,
        held,
        cv,
        now,
        &store::event("joined", Some(&was.id), None, None, None),
    )?;
    let mut m = was.clone();
    m.left = None;
    m.left_how = None;
    m.left_note = None;
    store::put(conn, cv, &m)?;
    Ok(seq)
}

/// Someone who would be in a conversation but is not: their row says why,
/// with no line, since they were never in it. A row already saying so is
/// kept as it is.
fn not_added(conn: &Connection, l: &Loaded, id: &str, with: Option<&str>, now: i64) -> Result<bool, String> {
    let was = l.person(id);
    if was.is_some_and(|m| m.left_how.as_deref() == Some(store::LEFT_OUT)) {
        return Ok(false);
    }
    let m = Member {
        kind: store::PERSON.to_owned(),
        id: id.to_owned(),
        role: "member".to_owned(),
        since: was.map_or(now, |m| m.since),
        own: false,
        through: None,
        start: was.and_then(|m| m.start),
        read: was.and_then(|m| m.read),
        alerts: was.and_then(|m| m.alerts.clone()),
        muted: was.and_then(|m| m.muted),
        left: Some(now),
        left_how: Some(store::LEFT_OUT.to_owned()),
        left_note: note(None, with),
    };
    store::put(conn, &l.conv.id, &m)?;
    Ok(true)
}

/// Who would be in a group conversation through one of its groups or
/// `residents` and is not, because it was full or they may not talk with
/// someone in it, with whom they may not talk (none when it was
/// full): for who runs it, as Family's left-out people are. Only people who
/// have chat and a way in now; at most [`MAX_PEOPLE`].
pub fn not_added_of(l: &Loaded, r: &Roster) -> Vec<(String, Option<String>)> {
    l.members
        .iter()
        .filter(|m| {
            m.kind == store::PERSON
                && !m.is_in()
                && m.left_how.as_deref() == Some(store::LEFT_OUT)
                && r.has(&m.id)
                && way_in(l, r, &m.id, None).is_some()
        })
        .take(MAX_PEOPLE)
        .map(|m| {
            let with = m
                .left_note
                .as_deref()
                .and_then(|n| serde_json::from_str::<serde_json::Value>(n).ok())
                .and_then(|n| n.get("with").and_then(|w| w.as_str()).map(str::to_owned));
            (m.id.clone(), with)
        })
        .collect()
}

/// `left_note`: by whom, and with whom they may not talk.
fn note(by: Option<&str>, with: Option<&str>) -> Option<String> {
    let mut v = json!({});
    if let Some(b) = by {
        v["by"] = json!(b);
    }
    if let Some(w) = with {
        v["with"] = json!(w);
    }
    (v != json!({})).then(|| v.to_string())
}

/// Who runs a group conversation from now: their role, and the line.
pub fn runs(conn: &Connection, held: &mut Held, l: &Loaded, id: &str, now: i64) -> Result<(), String> {
    if let Some(m) = l.person(id) {
        let mut m = m.clone();
        m.role = "admin".to_owned();
        store::put(conn, &l.conv.id, &m)?;
        store::line(
            conn,
            held,
            &l.conv.id,
            now,
            &store::event("runs", Some(id), None, None, None),
        )?;
    }
    Ok(())
}

/// Applies a plan to a conversation, in the step being written.
fn apply(
    conn: &Connection,
    held: &mut Held,
    l: &Loaded,
    p: &Plan,
    now: i64,
    notes: &mut Notes,
) -> Result<(), String> {
    let cv = &l.conv.id;
    let family = l.conv.kind == store::FAMILY;
    // Family's first people read its welcome and are told nothing: no
    // person was ever in it.
    let first = family && !l.members.iter().any(|m| m.kind == store::PERSON);
    for (id, how, _, with) in &p.outs {
        if let Some(m) = l.person(id) {
            let seq = leave(conn, held, cv, m, how, None, with.as_deref(), now)?;
            notes.out.push(Out {
                conversation: cv.clone(),
                person: id.clone(),
                seq,
            });
            if family
                && *how == store::LEFT_OUT
                && let Some(w) = with
            {
                notes.left_out.push((id.clone(), w.clone()));
            }
        }
    }
    for (id, way) in &p.retags {
        if let Some(m) = l.person(id) {
            let mut m = m.clone();
            m.through = way.through();
            store::put(conn, cv, &m)?;
        }
    }
    for id in &p.back {
        if let Some(m) = l.person(id) {
            back(conn, held, cv, m, now)?;
        }
    }
    let people = l.people().count().saturating_sub(p.outs.len());
    for (i, (id, way)) in p.joins.iter().enumerate() {
        join(conn, held, l, id, way, first.then_some(1), first, people + i, now)?;
    }
    let mut not_added_now = false;
    for (id, with) in &p.not_added {
        let wrote = not_added(conn, l, id, with.as_deref(), now)?;
        not_added_now |= wrote;
        if wrote
            && family
            && let Some(w) = with
        {
            notes.left_out.push((id.clone(), w.clone()));
        }
    }
    if let Some(id) = &p.runs {
        let fresh = store::load(conn, cv)?.ok_or("chat: a conversation went in a step")?;
        runs(conn, held, &fresh, id, now)?;
    }
    for g in &p.groups_gone {
        store::remove(conn, cv, store::GROUP, g)?;
    }
    // Being out, coming back, joining and who runs it are lines, each with
    // its number. A change of the header that writes none (a group the home
    // no longer has, someone in it another way, someone not added) takes a
    // number of its own ([`numbered`]); Family's first people join with its
    // welcome, which no page holds yet.
    let lined =
        !p.outs.is_empty() || !p.back.is_empty() || p.runs.is_some() || (!p.joins.is_empty() && !first);
    let header =
        lined || !p.joins.is_empty() || !p.groups_gone.is_empty() || !p.retags.is_empty() || not_added_now;
    if header && !lined && !first {
        numbered(conn, held, cv)?;
    }
    if header {
        notes.changed.insert(cv.clone(), held.seq(conn, cv)?);
    }
    Ok(())
}

/// A change of a conversation's header that writes no line (a group added
/// whose people are all in it already, a group taken out or gone from the
/// home while its people stay in another way, someone in it another way or
/// not added) takes the conversation's next number, as hiding and pinning
/// a message do, kept with the conversation so that it holds after the file
/// closes (`held::counted`): every page that holds the conversation gets
/// the header with that number and applies it. Its number.
pub fn numbered(conn: &Connection, held: &mut Held, cv: &str) -> Result<i64, String> {
    let n = held.next(conn, cv)?;
    conn.execute(
        "UPDATE conversation SET seq = max(seq, ?2) WHERE id = ?1",
        rusqlite::params![cv, n],
    )
    .map_err(|e| e.to_string())?;
    Ok(n)
}

/// Works every conversation of an open file out against the roster, in one
/// step, when it was last worked out from another; what is to be told.
pub fn settle(
    f: &mut ChatFile,
    r: &Roster,
    here_since: &dyn Fn(&str) -> i64,
    now: i64,
) -> Result<Notes, String> {
    let mut notes = Notes::default();
    // A roster made before the one the file was last worked out from (a
    // request that took it just before a change) never works it back.
    if f.held.settled.is_some_and(|s| s >= r.version) {
        return Ok(notes);
    }
    let ChatFile { conn, held, .. } = f;
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    let all = store::all(&tx)?;
    let done = (|| -> Result<(), String> {
        for c in &all {
            let Some(l) = store::load(&tx, &c.id)? else {
                continue;
            };
            let p = plan(&l, r, here_since);
            apply(&tx, held, &l, &p, now, &mut notes)?;
        }
        Ok(())
    })();
    match done.and_then(|()| tx.commit().map_err(|e| e.to_string())) {
        Ok(()) => {
            held.settled = Some(r.version);
            Ok(notes)
        }
        Err(e) => {
            for c in &all {
                held.forget(&c.id);
            }
            Err(e)
        }
    }
}

/// Works one conversation out again after a change by hand (someone taken
/// out, a group taken out, someone leaving): who is out through it, and who
/// runs it from now.
pub fn settle_one(
    conn: &Connection,
    held: &mut Held,
    cv: &str,
    r: &Roster,
    now: i64,
    notes: &mut Notes,
) -> Result<(), String> {
    if let Some(l) = store::load(conn, cv)? {
        let p = plan(&l, r, &|_| i64::MAX);
        apply(conn, held, &l, &p, now, notes)?;
    }
    Ok(())
}

/// Who of those added by hand joins a conversation, and who is not added
/// because they may not talk with someone in it or added before them (the
/// first such, `ChatNotAdded`). Someone added in their own name comes in
/// whatever they did before; someone who left or was taken out does not
/// come back through a group. Those in it already in their own name are
/// left out; those in it through a group are made members in their own
/// name ([`Admitted::own`]).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Admitted {
    pub joins: Vec<(String, Way)>,
    pub own: Vec<String>,
    pub not_added: Vec<(String, String)>,
}

impl Admitted {
    /// The people it would have, those in it now with those who join.
    pub fn people(&self, l: &Loaded) -> usize {
        l.people().count() + self.joins.len()
    }
}

/// [`Admitted`] for people asked for in order.
pub fn admit(l: &Loaded, r: &Roster, asked: &[(String, Way)]) -> Admitted {
    let mut a = Admitted::default();
    let mut with: Vec<String> = l.people().map(|m| m.id.clone()).collect();
    for (id, way) in asked {
        if l.is_in(id) {
            if *way == Way::Own && l.person(id).is_some_and(|m| !m.own) && !a.own.contains(id) {
                a.own.push(id.clone());
            }
            continue;
        }
        if a.joins.iter().any(|(j, _)| j == id) || a.not_added.iter().any(|(n, _)| n == id) {
            continue;
        }
        if *way != Way::Own
            && l.person(id)
                .and_then(|m| m.left_how.as_deref())
                .is_some_and(store::blocks)
        {
            continue;
        }
        match with.iter().find(|k| !r.may_talk(id, k)) {
            Some(k) => a.not_added.push((id.clone(), k.clone())),
            None => {
                with.push(id.clone());
                a.joins.push((id.clone(), way.clone()));
            }
        }
    }
    a
}

// ------------------------------------------------------------------ on the writer

/// Since when each person lives here in a household, from `home.db`
/// (`person.created`); a building's are in the roster.
fn created(home: &Connection) -> Result<BTreeMap<String, i64>, String> {
    let mut st = home
        .prepare("SELECT id, created FROM person")
        .map_err(|e| e.to_string())?;
    let rows = st
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        .map_err(|e| e.to_string())?;
    rows.collect::<rusqlite::Result<BTreeMap<_, _>>>()
        .map_err(|e| e.to_string())
}

/// On the writer: a home's chat file, opened as `want` says and worked out
/// against the roster before anything is done with it; none when there is
/// no such file.
pub fn open<'a>(
    dbs: &'a mut Dbs,
    home: &str,
    want: Want,
    r: &Roster,
    now: i64,
    notes: &mut Notes,
) -> Result<Option<&'a mut ChatFile>, String> {
    match want {
        Want::Make => {
            super::family::open(dbs, home, now)?;
        }
        Want::IfOpen if !dbs.chat_is_open(home) => return Ok(None),
        _ => {}
    }
    let due = match dbs.chat(home, ChatOpen::Existing, now)? {
        Some(f) => !f.held.settled.is_some_and(|s| s >= r.version),
        None => return Ok(None),
    };
    let since = if due { created(&dbs.home)? } else { BTreeMap::new() };
    let Some(f) = dbs.chat(home, ChatOpen::Existing, now)? else {
        return Ok(None);
    };
    let here_since = |p: &str| -> i64 {
        r.people
            .get(p)
            .and_then(|s| s.since)
            .or_else(|| since.get(p).copied())
            .unwrap_or(i64::MAX)
    };
    let n = settle(f, r, &here_since, now)?;
    notes.left_out.extend(n.left_out);
    notes.out.extend(n.out);
    notes.changed.extend(n.changed);
    Ok(Some(f))
}

/// What a step on a home's chat file is given: the open file, worked out,
/// the roster it was worked out from, the time, and the notes it adds to.
pub struct On<'a> {
    pub file: &'a mut ChatFile,
    pub roster: &'a Arc<Roster>,
    pub now: i64,
    pub notes: &'a mut Notes,
}

/// Runs `f` on a home's chat file on the writer, opened as `want` says and
/// worked out against the home's people first; then tells what is to be
/// told. `None` when there is no such file.
///
/// Every step of chat comes here, each with a closure and an answer of its
/// own: `f` and its answer are boxed, so that the code around them, its
/// future and the writer's job are made once for all of them and not once
/// for each. That costs two small allocations and one indirect
/// call a step, however many messages it stores, and none per reader.
pub async fn on_file<T, F>(core: &Arc<Core>, home: &str, want: Want, f: F) -> Result<Option<T>, ApiError>
where
    T: Send + 'static,
    F: FnOnce(On<'_>) -> Result<Result<T, ApiError>, String> + Send + 'static,
{
    let job: Job = Box::new(move |on| Ok(f(on)?.map(|t| Box::new(t) as Answer)));
    match on_file_boxed(core.clone(), home.to_owned(), want, job).await? {
        None => Ok(None),
        Some(a) => a
            .downcast::<T>()
            .map(|t| Some(*t))
            .map_err(|_| ApiError::internal("chat: a step answered another kind")),
    }
}

/// A step's answer, of the kind its caller of [`on_file`] knows.
type Answer = Box<dyn std::any::Any + Send>;
/// A step of [`on_file`], its answer boxed.
type Job = Box<dyn FnOnce(On<'_>) -> Result<Result<Answer, ApiError>, String> + Send>;

/// [`on_file`]'s work, the same for every step: a future of its own, so
/// that the futures of the routes that await it hold a pointer to it.
fn on_file_boxed(
    core: Arc<Core>,
    home: String,
    want: Want,
    f: Job,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Option<Answer>, ApiError>> + Send>> {
    Box::pin(async move { on_file_with(&core, &home, want, f).await })
}

async fn on_file_with(core: &Arc<Core>, home: &str, want: Want, f: Job) -> Result<Option<Answer>, ApiError> {
    let r = roster::get(&mut lock(&core.model), home);
    let (h, now) = (home.to_owned(), homesm_base::time::now_ms());
    let (r2, c2) = (r.clone(), core.clone());
    let done = core
        .db
        .call(move |dbs| {
            let mut notes = Notes::default();
            // The switch reaches memory in the writer's order: asked
            // here, nothing is opened or written after a step that turned
            // chat off, whatever the route or the queue saw before.
            if matches!(want, Want::Make | Want::WhileOn) && !lock(&c2.model).chat.on(&h) {
                let off = (want == Want::Make).then(|| Ok(Err(ApiError::chat_off())));
                return Ok((off, notes, super::rules::Followed::default(), false));
            }
            let Some(file) = open(dbs, &h, want, &r2, now, &mut notes)? else {
                return Ok((None, notes, super::rules::Followed::default(), false));
            };
            let restored = std::mem::take(&mut file.restored);
            // Buttons of waits that ended while chat was off are settled at
            // the first step with chat on.
            super::rules::settle_ended_off(&c2, &h, file, &mut notes, now);
            // A file the rules have not read yet (the first since the core
            // started or chat was turned on, made anew, restored) is read
            // before the step, which may ask them (a button's press).
            let first = super::rules::follow(&c2, &h, file, &BTreeSet::new());
            // A step's notes hold only what its steps put on the disk: a
            // read for its answer that fails after a commit still has the
            // change told live and followed by the rules, before its error
            // goes back.
            let out = f(On {
                file: &mut *file,
                roster: &r2,
                now,
                notes: &mut notes,
            });
            // What the rules know of the conversations follows the file, in
            // the order the writer wrote it.
            let touched: BTreeSet<String> = notes
                .changed
                .keys()
                .cloned()
                .chain(notes.out.iter().map(|o| o.conversation.clone()))
                .collect();
            let followed = first.and(super::rules::follow(&c2, &h, file, &touched));
            // Live changes are told from the writer, in its order.
            super::live::emit(&c2, &h, file, &r2, &mut notes, now);
            Ok((Some(out), notes, followed, restored))
        })
        .await?;
    let (out, notes, followed, restored) = done;
    tell(core, home, &r, notes);
    super::rules::followed(core, home, followed);
    if restored {
        // A file a restore brought back has a new epoch: every chat topic
        // of the home loads again and finds it, and chat's timer looks at
        // the file anew (its size, its last night, its pins).
        super::live::reset(core, home);
        super::night::changed(core, home);
    }
    match out {
        None => Ok(None),
        Some(r) => r.map_err(ApiError::from)?.map(Some),
    }
}

/// Runs `f` as one step of the file: written whole or not at all; the
/// counters of the conversations it touched are worked out again when it is
/// not.
pub fn step<T>(
    file: &mut ChatFile,
    cv: &str,
    f: impl FnOnce(&Connection, &mut Held) -> Result<Result<T, ApiError>, String>,
) -> Result<Result<T, ApiError>, String> {
    let ChatFile { conn, held, .. } = file;
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    let r = f(&tx, held);
    match r {
        Ok(Ok(v)) => match tx.commit() {
            Ok(()) => Ok(Ok(v)),
            Err(e) => {
                held.forget(cv);
                Err(e.to_string())
            }
        },
        other => {
            held.forget(cv);
            other
        }
    }
}

/// Tells what a step left to tell off the writer: the administrators of
/// people left out of Family. What the event connection is told went from
/// the writer itself (`live::emit`).
pub fn tell(core: &Arc<Core>, home: &str, r: &Roster, notes: Notes) {
    if !notes.left_out.is_empty() {
        tell_left_out(core, home, r, &notes.left_out);
    }
}

/// The home's administrators are told who was left out of Family and why,
/// by a notification of the core's own that names the people and holds no
/// message's words, each in their own language. Nothing is told
/// while chat is off in the home, and only of people who still live here.
fn tell_left_out(core: &Arc<Core>, home: &str, r: &Roster, left_out: &[(String, String)]) {
    let told: Vec<(String, String, String)> = {
        let m = lock(&core.model);
        if !m.chat.on(home) {
            return;
        }
        let name = |id: &str| m.people.get(id).map_or_else(|| id.to_owned(), |p| p.name.clone());
        let mut out = Vec::new();
        for (who, with) in left_out.iter().filter(|(who, _)| r.lives_here(who)) {
            for (admin, _) in r.people.iter().filter(|(_, s)| s.chat.admin) {
                let w = super::words::of(&m, admin);
                let (a, b) = (name(who), name(with));
                let message = super::words::fill(w.left_out, &[("who", &a), ("with", &b)]);
                out.push((admin.clone(), w.left_out_title.to_owned(), message));
            }
        }
        out
    };
    let cause = homesm_base::Cause::new(homesm_base::CauseBy::System, "chat");
    let now = homesm_base::time::now_ms();
    for (admin, title, message) in told {
        crate::automation::notify_one(
            core,
            home,
            &admin,
            Some(&title),
            &message,
            "normal",
            &[],
            &cause,
            now,
        );
    }
}

/// What was renamed ([`renamed`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Named {
    Person,
    Group,
}

/// A person or a group was renamed (`PATCH /people/{id}`,
/// `PATCH /people/groups/{id}`): in every home with chat on, each
/// conversation whose header shows the name (the person among its people,
/// out of it or not added; the group among its members) takes a number of
/// its own ([`numbered`]), so that every page that holds it gets its header
/// with the new name. A home with chat off is left closed; its pages hold
/// no conversation.
pub fn renamed(core: &Arc<Core>, what: Named, id: &str) {
    let homes: Vec<String> = {
        let m = lock(&core.model);
        // A group is of the homes whose groups it is among.
        let group_of = match what {
            Named::Group => m.groups.by_id.get(id).map(|g| g.home.clone()),
            Named::Person => None,
        };
        m.chat
            .homes
            .iter()
            .filter(|(h, c)| {
                c.settings.on
                    && (what == Named::Person
                        || group_of.as_deref() == Some(crate::groups::scope(&m, h).as_str()))
            })
            .map(|(h, _)| h.clone())
            .collect()
    };
    if homes.is_empty() {
        return;
    }
    let Ok(rt) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let (core, id) = (core.clone(), id.to_owned());
    rt.spawn(async move {
        for h in homes {
            let id2 = id.clone();
            let r = on_file(&core, &h, Want::WhileOn, move |on| {
                for cv in showing(&on.file.conn, what, &id2)? {
                    let n = step(&mut *on.file, &cv, |conn, held| numbered(conn, held, &cv).map(Ok))?;
                    if let Ok(n) = n {
                        on.notes.changed.insert(cv, n);
                    }
                }
                Ok(Ok(()))
            })
            .await;
            if let Err(e) = r {
                tracing::warn!(
                    "chat: the conversations of {h} were not told a new name: {}",
                    e.message
                );
            }
        }
    });
}

/// The conversations of a file whose header shows a person's or a group's
/// name: every one they have a member's row in, at most a file's
/// conversations.
fn showing(conn: &Connection, what: Named, id: &str) -> Result<Vec<String>, String> {
    let kind = match what {
        Named::Person => store::PERSON,
        Named::Group => store::GROUP,
    };
    let mut st = conn
        .prepare("SELECT DISTINCT conversation FROM member WHERE kind = ?1 AND id = ?2 LIMIT ?3")
        .map_err(|e| e.to_string())?;
    let most = i64::try_from(super::conversations::MAX_CONVERSATIONS).unwrap_or(i64::MAX);
    let rows = st
        .query_map(rusqlite::params![kind, id, most], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|e| e.to_string())
}

/// People, groups or rights changed (`groups::changed`): every home's
/// conversations are worked out again, right after for a file that is
/// open, when next opened for one that is not. Nothing at all for an
/// installation where no home turned chat on.
pub fn people_changed(core: &Arc<Core>) {
    let homes: Vec<String> = {
        let mut m = lock(&core.model);
        if m.chat.homes.is_empty() {
            return;
        }
        m.chat.version += 1;
        let mut on = Vec::new();
        for (h, c) in &mut m.chat.homes {
            if let Some(l) = c.live.as_mut() {
                l.roster = None;
                on.push(h.clone());
            }
        }
        on
    };
    if core.db.chat_files_open() == 0 || homes.is_empty() {
        return;
    }
    let Ok(rt) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let core = core.clone();
    rt.spawn(async move {
        for h in homes {
            if let Err(e) = on_file(&core, &h, Want::IfOpen, |_| Ok(Ok(()))).await {
                tracing::warn!(
                    "chat: the conversations of {h} were not worked out again: {}",
                    e.message
                );
            }
        }
    });
}

#[cfg(test)]
mod tests;
