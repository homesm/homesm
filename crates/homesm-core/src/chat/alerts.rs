//! Alerts of chat (docs/contracts/api.md, "Chat kept in HomeSM", "Alerts"):
//! whom a stored message
//! alerts, `chat_alert` to their connections, and the outside channel told
//! without the words.
//!
//! What it is given ([`stored`]), once the message is on the disk and
//! before its `todo` is cleared: the home, the message as stored, its
//! conversation as it was then, whom it may alert (`todo::Handed::alerts`:
//! everyone by their own setting, or only the people an edit newly
//! mentions), the members its mentions alert (`Handed::mentioned`), and
//! whose message it replies to (`todo::REPLY`).
//!
//! - **Who is alerted** ([`why`]): a member in it now, never its writer
//!   (at a wall panel neither the sign-in's person nor the one chosen
//!   under "Who is writing?"), never for a message from before their
//!   start or one they read, nobody in a muted conversation, and by their
//!   setting for it: everything, only mentions and replies to them, or
//!   nothing.
//! - **`chat_alert`** goes to every connection of the person in the
//!   installation, naming the home, whatever topics it holds (the page
//!   leaves out its own browser alert for a conversation it really has
//!   open, and a Chat card does not count), never to a page in panel mode,
//!   each judged by where it was opened from as a request is: their
//!   hours, the home network only, their sign-in. It carries what a phone
//!   needs to show it: the conversation's name as this reader sees it, the
//!   writer's name as the message shows them (at a wall panel the person
//!   chosen under "Who is writing?"), the words as they may see them
//!   cut to [`TEXT`] characters, in their stored language, why it
//!   alerts and whether it arrives silently (quiet hours, where the home's
//!   notifications then arrive silently).
//! - **An outside channel**: a mention or a direct message is told to
//!   the person's chosen channel, "Amy wrote to you in Family" and never the
//!   words, only when they have no event connection open that could have
//!   shown it (a page in panel mode shows none), judged as away (someone
//!   held to the home network gets none), not during quiet hours that
//!   silence the home's notifications, and at most once in
//!   [`TOLD_EVERY_MS`] for a person and a conversation. It is in no
//!   activity entry and its operation carries no `text` ([`CAUSE_ID`]).
//!
//! Whether a member read the message already counts their read mark that
//! waits to be written (`Handed::marks`), so an edit that newly mentions
//! someone who just read it does not alert them.

use std::collections::HashMap;
use std::sync::Arc;

use homesm_base::time::{MINUTE, format_rfc3339, now_ms};
use serde_json::{Value as Json, json};

use crate::core::{Core, lock};
use crate::model::Model;

use super::body;
use super::may::{self, Act, Asker};
use super::message::Reader;
use super::roster::{self, Roster};
use super::store::{self, Member};
use super::todo::{Alerts, Handed, REPLY};
use super::words::{self, Words};

/// The cause of what chat tells an outside channel (`System`, "chat"): its
/// command is in no activity entry and its operation carries no `text`,
/// as Adaptive Lighting's steps stay out of the log.
pub const CAUSE_ID: &str = "chat";
/// An alert's words, in characters.
pub const TEXT: usize = 300;
/// An alert's name of the conversation, in characters.
pub const NAME: usize = 100;
/// A person is told of a conversation through an outside channel at most
/// once in this.
pub const TOLD_EVERY_MS: i64 = 10 * MINUTE;
/// People and conversations told within [`TOLD_EVERY_MS`] held at once:
/// beyond it, those whose time passed go, and while it is still full nobody
/// more is told until one does.
pub const MAX_TOLD: usize = 1_024;

/// Why a message alerts a person (`ChatAlert.why`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// They are alerted for everything there.
    All,
    /// It mentions them.
    Mention,
    /// It replies to them.
    Reply,
}

impl Why {
    fn as_str(self) -> &'static str {
        match self {
            Why::All => "all",
            Why::Mention => "mention",
            Why::Reply => "reply",
        }
    }
}

/// When each person was last told of each conversation through an outside
/// channel: nothing is held once its time has passed but until the next
/// one needs the room.
#[derive(Debug, Default)]
pub struct Told {
    at: HashMap<(String, String, String), i64>,
}

impl Told {
    /// Whether a person may be told of a conversation now; when so, it is
    /// counted.
    pub fn take(&mut self, person: &str, home: &str, cv: &str, now: i64) -> bool {
        let key = (person.to_owned(), home.to_owned(), cv.to_owned());
        if self.at.get(&key).is_some_and(|t| now - t < TOLD_EVERY_MS) {
            return false;
        }
        if self.at.len() >= MAX_TOLD && !self.at.contains_key(&key) {
            self.at.retain(|_, t| now - *t < TOLD_EVERY_MS);
            if self.at.len() >= MAX_TOLD {
                return false;
            }
        }
        self.at.insert(key, now);
        true
    }
}

/// Whether, and why, a message at `place` alerts a member at `now`: in it
/// now, from their start, not yet read, not muted, and by their setting.
pub fn why(member: &Member, place: i64, mentioned: bool, replied: bool, now: i64) -> Option<Why> {
    if !member.is_in() {
        return None;
    }
    let start = member.start.unwrap_or(0);
    if place < start || member.read.unwrap_or(start).max(start) >= place {
        return None;
    }
    match member.muted {
        Some(-1) => return None,
        Some(until) if until > now => return None,
        _ => {}
    }
    match member.alerts.as_deref().unwrap_or("all") {
        "none" => None,
        _ if mentioned => Some(Why::Mention),
        _ if replied => Some(Why::Reply),
        "all" => Some(Why::All),
        _ => None,
    }
}

/// Whether the home's notifications arrive silently now: during its quiet
/// hours, where they silence notifications.
pub fn quiet(m: &Model, home: &str, now: i64) -> bool {
    m.quiet
        .homes
        .get(home)
        .is_some_and(|s| s.silent_notifications && s.on_at(m.tz_of(home), now))
}

/// Whether a person may be alerted now, judged from `peer` as a request
/// from there is: their hours, the home network only, their
/// sign-in, and chat of their own in the home, through the one function.
fn may_now(
    core: &Core,
    m: &Model,
    home: &str,
    person: &str,
    peer: Option<std::net::IpAddr>,
    now: i64,
) -> bool {
    Asker::now(core, m, home, person, peer, now).is_ok_and(|a| may::before(&a, &Act::Open).is_ok())
}

/// At most `max` characters.
fn cut(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// A person's name as chat says it, the home's in the reader's language.
fn name_of(m: &Model, w: &Words, kind: &str, id: Option<&str>) -> String {
    if kind == store::HOME {
        return w.home.to_owned();
    }
    id.and_then(|i| m.people.get(i))
        .map_or_else(|| w.someone.to_owned(), |p| p.name.clone())
}

/// Whom a person's message never alerts: the sign-in's person it was
/// written on and, at a wall panel, the person chosen under "Who is
/// writing?" (`via.as`), whom the message shows as its writer. None
/// for a message of the home.
fn writers<'a>(kind: &str, author: Option<&'a str>, via: Option<&'a Json>) -> [Option<&'a str>; 2] {
    if kind != store::PERSON {
        return [None, None];
    }
    [author, via.and_then(|v| v.get("as")).and_then(Json::as_str)]
}

/// The writer as a message shows them: written at a wall panel, the
/// person chosen under "Who is writing?" when one was (`via.as`), else the
/// sign-in's person; the home in the reader's language.
fn writer_of(m: &Model, w: &Words, row: &super::message::Row) -> String {
    let chosen = row
        .via
        .as_ref()
        .and_then(|v| v.get("as"))
        .and_then(Json::as_str)
        .filter(|p| m.people.contains_key(*p));
    match chosen {
        Some(p) if row.author_kind == store::PERSON => name_of(m, w, store::PERSON, Some(p)),
        _ => name_of(m, w, &row.author_kind, row.author_id.as_deref()),
    }
}

/// The conversation's name as a reader sees it: its own, Family's in their
/// language, the other person's in a direct one (by the name the file kept
/// once they were removed), else the first names of its other
/// people.
pub fn conversation_name(m: &Model, w: &Words, l: &store::Loaded, reader: &str) -> String {
    if let Some(n) = &l.conv.name {
        return cut(n, NAME);
    }
    if l.conv.kind == store::FAMILY {
        return w.family.to_owned();
    }
    let others: Vec<String> = l
        .members
        .iter()
        .filter(|x| x.kind == store::PERSON && x.id != reader && (x.is_in() || l.conv.kind == store::DIRECT))
        .map(|x| match l.gone.get(&x.id).and_then(|k| k["name"].as_str()) {
            Some(kept) if !m.people.contains_key(&x.id) => kept.to_owned(),
            _ => name_of(m, w, store::PERSON, Some(&x.id)),
        })
        .collect();
    let s = if l.conv.kind == store::DIRECT {
        others.into_iter().next().unwrap_or_else(|| w.someone.to_owned())
    } else {
        others
            .iter()
            .map(|n| n.split_whitespace().next().unwrap_or(n))
            .collect::<Vec<_>>()
            .join(", ")
    };
    cut(&s, NAME)
}

/// The message `chat_alert` for one reader (`ChatAlert`).
#[allow(clippy::too_many_arguments)]
fn alert_for(
    m: &Model,
    r: &Roster,
    home: &str,
    h: &Handed,
    epoch: &str,
    reader: &str,
    why: Why,
    quiet: bool,
    now: i64,
) -> Json {
    let w = words::of(m, reader);
    let row = &h.row;
    let start = h.loaded.person(reader).and_then(|x| x.start).unwrap_or(0);
    let mut text = row
        .parts
        .as_ref()
        .map(|p| body::words(m, r, home, reader, p))
        .unwrap_or_default();
    let mut hidden = false;
    if let Some(a) = &row.attachment {
        let rd = Reader {
            m,
            r,
            home,
            person: reader,
            start,
            now,
        };
        hidden = super::attach::for_reader(&rd, a).get("hidden") == Some(&json!(true));
        // A picture without words says so, in the reader's language.
        if text.trim().is_empty() {
            text = if hidden { w.camera_hidden } else { w.picture }.to_owned();
        }
    }
    let mut author = json!({ "kind": row.author_kind });
    if let Some(id) = &row.author_id {
        author["id"] = json!(id);
    }
    let mut v = json!({
        "home": home,
        "conversation": h.conversation,
        "name": conversation_name(m, &w, &h.loaded, reader),
        "kind": h.loaded.conv.kind,
        "message": row.id,
        "place": row.place,
        "epoch": epoch,
        "author": author,
        "author_name": writer_of(m, &w, row),
        "text": cut(&text, TEXT),
        "picture": row.attachment.is_some(),
        "why": why.as_str(),
        "at": format_rfc3339(row.at),
    });
    if hidden {
        v["picture_hidden"] = json!(true);
    }
    if quiet {
        v["quiet"] = json!(true);
    }
    v
}

/// What of an alert ([`alert_for`]) depends on its reader: readers with
/// the same lens get the same alert, made once for them all. It holds
/// everything of the reader that [`alert_for`] and what it calls read (the
/// tests make each reader's alert on their own as well, and compare).
#[derive(Debug, PartialEq, Eq)]
struct AlertLens {
    why: Why,
    /// How the reader reads ([`Model::locale_of`]): the home's name,
    /// someone, Family, a picture, a group, a value.
    words: String,
    /// For each group and each thing of the home the words name, in their
    /// order: whether the reader sees it.
    sees: Vec<bool>,
    /// A camera's still: whether the reader may see the camera now.
    camera: Option<bool>,
    /// The conversation's name as the reader sees it.
    name: String,
}

/// The [`AlertLens`] a reader reads a message's alert through.
fn alert_lens(m: &Model, r: &Roster, home: &str, h: &Handed, reader: &str, why: Why, now: i64) -> AlertLens {
    let mut sees = Vec::new();
    if let Some(p) = &h.row.parts {
        let mut any = false;
        body::lens(m, r, home, reader, p, &mut any, &mut sees);
    }
    let camera = h.row.attachment.as_ref().and_then(|a| {
        let rd = Reader {
            m,
            r,
            home,
            person: reader,
            start: h.loaded.person(reader).and_then(|x| x.start).unwrap_or(0),
            now,
        };
        super::attach::camera_seen(&rd, a)
    });
    AlertLens {
        why,
        words: m.locale_of(reader),
        sees,
        camera,
        name: conversation_name(m, &words::of(m, reader), &h.loaded, reader),
    }
}

/// In the tests, a reader given an alert made for those alike is made
/// their own as well, and must get the same: else the lens left out
/// something of the reader that the alert reads.
#[cfg(test)]
fn check_alert(made: &str, own: &Json, reader: &str) {
    let own = json!({ "type": "chat_alert", "data": own }).to_string();
    assert_eq!(
        own, made,
        "{reader} reads the alert otherwise than the one made for those alike"
    );
}

/// One person to tell through their outside channel.
struct Tell {
    person: String,
    device: String,
    part: String,
    text: String,
}

/// A message's work to alert, handed over (`todo::give`). Called once for
/// each message stored new and for each edit that newly mentions someone,
/// on the core's runtime, never on the writer; it never waits for the
/// writer and returns at once.
pub fn stored(core: &Arc<Core>, home: &str, h: &Handed) {
    if matches!(h.alerts(), Alerts::Nobody) {
        return;
    }
    let Some(epoch) = core.chat_live.epoch(home) else {
        tracing::warn!("chat: no epoch of {home} is known: a message alerts nobody");
        return;
    };
    let now = now_ms();
    let sides = core.chat_live.sides();
    let replied = h.todo.get(REPLY).and_then(Json::as_str);
    let writers = writers(&h.row.author_kind, h.row.author_id.as_deref(), h.row.via.as_ref());
    let candidates: Vec<String> = match h.alerts() {
        Alerts::Everyone => h.loaded.people().map(|x| x.id.clone()).collect(),
        Alerts::Only(list) => list
            .iter()
            .filter_map(Json::as_str)
            .filter(|p| h.loaded.is_in(p))
            .map(str::to_owned)
            .collect(),
        Alerts::Nobody => Vec::new(),
    };
    let direct = h.loaded.conv.kind == store::DIRECT;
    let mut out: Vec<(Arc<super::live::Side>, super::live::Text)> = Vec::new();
    let mut tell: Vec<Tell> = Vec::new();
    {
        let mut m = lock(&core.model);
        if !m.chat.on(home) {
            return;
        }
        let r = roster::get(&mut m, home);
        let quiet = quiet(&m, home, now);
        // The alerts made, by how their readers read them: at most the
        // candidates.
        let mut made: Vec<(AlertLens, super::live::Text)> = Vec::new();
        for p in candidates.iter().filter(|p| !writers.contains(&Some(p.as_str()))) {
            let Some(member) = h.loaded.person(p) else {
                continue;
            };
            // A read mark that waits to be written counts as read.
            let mut member = member.clone();
            if let Some((_, w)) = h.marks.iter().find(|(q, _)| q == p) {
                member.read = Some(member.read.map_or(*w, |r| r.max(*w)));
            }
            let mentioned = h.mentioned.contains(p);
            let Some(why) = why(&member, h.place, mentioned, replied == Some(p.as_str()), now) else {
                continue;
            };
            // Every connection of the person, whatever topics it holds;
            // a page in panel mode shows no alert and could have
            // shown none.
            let theirs = |s: &&Arc<super::live::Side>| s.person == *p && !s.panel;
            let open = sides.iter().any(|s| theirs(&s));
            // The alert, made only for someone with a connection to get
            // it, and once for all who read it alike.
            let frame = if open {
                let lens = alert_lens(&m, &r, home, h, p, why, now);
                match made.iter().find(|(l, _)| *l == lens) {
                    Some((_, f)) => {
                        #[cfg(test)]
                        check_alert(f, &alert_for(&m, &r, home, h, &epoch, p, why, quiet, now), p);
                        f.clone()
                    }
                    None => {
                        let a = alert_for(&m, &r, home, h, &epoch, p, why, quiet, now);
                        let f: super::live::Text =
                            json!({ "type": "chat_alert", "data": a }).to_string().into();
                        made.push((lens, f.clone()));
                        f
                    }
                }
            } else {
                super::live::Text::default()
            };
            // Each place their connections were opened from, judged once:
            // at most their connections.
            let mut judged: Vec<(Option<std::net::IpAddr>, bool)> = Vec::new();
            for s in sides.iter().filter(theirs) {
                let may = match judged.iter().find(|(at, _)| *at == s.peer) {
                    Some((_, may)) => *may,
                    None => {
                        let may = may_now(core, &m, home, p, s.peer, now);
                        judged.push((s.peer, may));
                        may
                    }
                };
                if may {
                    out.push((s.clone(), frame.clone()));
                }
            }
            // Away: a mention or a direct message, told without the words.
            if open || quiet || !(why == Why::Mention || direct) {
                continue;
            }
            let Some(c) = m.chat.people.get(p).and_then(|o| o.channel.clone()) else {
                continue;
            };
            if !may_now(core, &m, home, p, None, now) {
                continue;
            }
            let w = words::of(&m, p);
            let who = writer_of(&m, &w, &h.row);
            let conversation = conversation_name(&m, &w, &h.loaded, p);
            tell.push(Tell {
                person: p.clone(),
                device: c.device,
                part: c.part,
                text: words::fill(w.told, &[("who", &who), ("conversation", &conversation)]),
            });
        }
    }
    for (s, f) in out {
        s.alert(f);
    }
    let cause = homesm_base::Cause::new(homesm_base::CauseBy::System, CAUSE_ID);
    for t in tell {
        let theirs = crate::messaging::channels_of(core, &t.person)
            .iter()
            .any(|(d, part)| *d == t.device && *part == t.part);
        if theirs && lock(&core.chat_live.told).take(&t.person, home, &h.conversation, now) {
            crate::messaging::tell(core, &t.device, &t.part, &t.text, &cause);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(alerts: &str) -> Member {
        Member {
            kind: store::PERSON.into(),
            id: "u_bob".into(),
            role: "member".into(),
            since: 0,
            own: true,
            through: None,
            start: Some(10),
            read: Some(12),
            alerts: Some(alerts.into()),
            muted: None,
            left: None,
            left_how: None,
            left_note: None,
        }
    }

    #[test]
    fn who_a_message_alerts_and_why() {
        let now = 1_000_000;
        assert_eq!(why(&member("all"), 13, false, false, now), Some(Why::All));
        assert_eq!(why(&member("all"), 13, true, false, now), Some(Why::Mention));
        assert_eq!(why(&member("all"), 13, false, true, now), Some(Why::Reply));
        assert_eq!(why(&member("mentions"), 13, false, false, now), None);
        assert_eq!(why(&member("mentions"), 13, true, false, now), Some(Why::Mention));
        assert_eq!(why(&member("mentions"), 13, false, true, now), Some(Why::Reply));
        assert_eq!(why(&member("none"), 13, true, true, now), None);
        // Read already, or from before their start.
        assert_eq!(why(&member("all"), 12, true, false, now), None);
        assert_eq!(why(&member("all"), 9, true, false, now), None);
        // A muted conversation alerts nobody, whatever the message, until
        // the mute ends.
        let mut m = member("all");
        m.muted = Some(-1);
        assert_eq!(why(&m, 13, true, true, now), None);
        m.muted = Some(now + 1);
        assert_eq!(why(&m, 13, true, false, now), None);
        m.muted = Some(now);
        assert_eq!(why(&m, 13, true, false, now), Some(Why::Mention));
        // Out of it: nothing.
        let mut m = member("all");
        m.left = Some(5);
        assert_eq!(why(&m, 13, true, false, now), None);
    }

    #[test]
    fn a_message_alerts_neither_its_sign_in_nor_the_person_chosen_at_a_wall_panel() {
        let via = json!({ "panel": "pn_kitchen", "as": "u_leo" });
        assert_eq!(
            writers(store::PERSON, Some("u_amy"), Some(&via)),
            [Some("u_amy"), Some("u_leo")]
        );
        // "Someone" chosen: the sign-in's person alone.
        let someone = json!({ "panel": "pn_kitchen" });
        assert_eq!(
            writers(store::PERSON, Some("u_amy"), Some(&someone)),
            [Some("u_amy"), None]
        );
        assert_eq!(writers(store::PERSON, Some("u_amy"), None), [Some("u_amy"), None]);
        // The home's message leaves nobody out.
        assert_eq!(writers(store::HOME, None, Some(&via)), [None, None]);
    }

    #[test]
    fn a_person_is_told_of_a_conversation_once_in_ten_minutes_and_the_count_is_bounded() {
        let mut t = Told::default();
        let now = 1_000_000_000;
        assert!(t.take("u_amy", "p_home", "cv_a", now));
        assert!(!t.take("u_amy", "p_home", "cv_a", now + TOLD_EVERY_MS - 1));
        assert!(t.take("u_amy", "p_home", "cv_b", now), "another conversation");
        assert!(t.take("u_amy", "p_home", "cv_a", now + TOLD_EVERY_MS));
        let mut t = Told::default();
        for i in 0..MAX_TOLD {
            assert!(t.take(&format!("u_{i}"), "p_home", "cv_a", now));
        }
        assert!(!t.take("u_x", "p_home", "cv_a", now + 1), "full: nobody more");
        assert!(
            t.take("u_x", "p_home", "cv_a", now + TOLD_EVERY_MS),
            "those whose time passed made room"
        );
        assert_eq!(t.at.len(), 1);
    }
}
