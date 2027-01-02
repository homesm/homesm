//! The one function that decides every chat action
//! (docs/development/security.md, "What protects chat"): may this person do
//! this in this conversation now. Requests, the event connection and saved
//! files ask it; no person reaches chat around it.
//!
//! It is built on the access check every request passes: an [`Asker`] is
//! made only from a request's `Principal`, which `api::of_token` judged by
//! the person's hours, the home network only and an ended session, or for
//! what no request carries (an alert, the rules) by [`Asker::now`], which
//! judges the same. It takes a person's session only: a token of the kinds
//! `tool`, `ai_assistant` and `home_link` is refused. In a demo chat
//! is off.

use std::net::IpAddr;

use crate::api::{ApiError, Principal};
use crate::core::{Core, lock};
use crate::model::{Model, Right};

use super::rights::{self, Chat, Level};
use super::roster::Roster;
use super::store::{self, Loaded};

/// Who asks, judged by the access check, with their chat in the home.
#[derive(Debug, Clone)]
pub struct Asker {
    pub person: String,
    pub home: String,
    pub chat: Chat,
    /// Chat is on in the home (never in a demo without chat).
    pub on: bool,
}

impl Asker {
    /// The asker of a request, or of an event connection (`api::still`
    /// judges it again when its access changes).
    pub fn of(core: &Core, p: &Principal) -> Result<Asker, ApiError> {
        if !p.is_person() {
            return Err(ApiError::forbidden("chat takes a person's session, not a token"));
        }
        if core.demo_without_chat() {
            return Err(ApiError::chat_off());
        }
        let m = lock(&core.model);
        Ok(Asker {
            person: p.person.clone(),
            home: p.home.clone(),
            chat: rights::of(&m, &p.home, &p.person),
            on: m.chat.on(&p.home),
        })
    }

    /// A person in a home at `now`, where no request asks: judged by their
    /// rights there, their hours and the home network only (`peer` none is
    /// away), as a request is.
    pub fn now(
        core: &Core,
        m: &Model,
        home: &str,
        person: &str,
        peer: Option<IpAddr>,
        now: i64,
    ) -> Result<Asker, ApiError> {
        if core.demo_without_chat() {
            return Err(ApiError::chat_off());
        }
        let p = m.people.get(person).ok_or_else(ApiError::unauthorized)?;
        if p.user.is_none() {
            return Err(ApiError::unauthorized());
        }
        let r = crate::building::rights_in(m, p, home).ok_or_else(ApiError::unauthorized)?;
        let tz = m.tz_of(home);
        if let Some(why) = crate::access::refusal(&r, tz, peer, crate::demo::judged_at(core, &r, tz, now)) {
            return Err(ApiError::refused(why));
        }
        Ok(Asker {
            person: person.to_owned(),
            home: home.to_owned(),
            chat: rights::of(m, home, person),
            on: m.chat.on(home),
        })
    }
}

/// A conversation as the one function sees it, for one asker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    pub kind: String,
    /// The asker is in it now.
    pub member: bool,
    /// The asker runs it: in Family an administrator of the home who is in
    /// it; in a group the one marked so; nobody in a direct conversation.
    pub runs: bool,
    /// A direct conversation between two who may no longer talk, or while
    /// one of its two is out of it ([`read_only`]).
    pub read_only: bool,
}

impl View {
    /// A conversation, for `asker`, by the roster it was worked out from.
    pub fn of(l: &Loaded, r: &Roster, asker: &str) -> View {
        let member = l.is_in(asker);
        View {
            kind: l.conv.kind.clone(),
            member,
            runs: member && runs(l, r, asker),
            read_only: read_only(l, r),
        }
    }
}

/// Whether a person runs a conversation.
pub fn runs(l: &Loaded, r: &Roster, person: &str) -> bool {
    match l.conv.kind.as_str() {
        store::FAMILY => l.is_in(person) && r.people.get(person).is_some_and(|s| s.chat.admin),
        store::DIRECT => false,
        _ => l.person(person).is_some_and(|m| m.is_in() && m.runs()),
    }
}

/// Whether a direct conversation is only to read: one of two who may no
/// longer talk, which both read, or one whose other person is out of it
/// (their chat `none`, no member of the flat, removed from the home), which
/// the one left reads. Either way it takes no new message.
pub fn read_only(l: &Loaded, r: &Roster) -> bool {
    if l.conv.kind != store::DIRECT {
        return false;
    }
    let people: Vec<&str> = l.people().map(|m| m.id.as_str()).collect();
    match people.as_slice() {
        [a, b] => !r.may_be_direct(a, b),
        _ => true,
    }
}

/// Why a direct conversation is only to read, as a refusal says it.
const ONLY_TO_READ: &str =
    "this conversation is only to read: you two may no longer talk, or the other is out of it";

/// What is asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act<'a> {
    /// The asker's conversations; their names while chat is off.
    List,
    /// Start a new conversation: a direct one, with `with_admin` when the
    /// other is an administrator of the home and `talk` when the two may be
    /// in one conversation ([`Roster::may_talk`]), or a group. Asked only
    /// when no conversation is found again: an existing direct one is
    /// opened with [`Act::Open`].
    Start {
        direct: bool,
        with_admin: bool,
        talk: bool,
    },
    /// Read a conversation, and set one's own alerts for it.
    Open,
    /// Write in it.
    Write,
    /// Name it and change its settings.
    Run,
    /// Add people, groups or the home: who runs it, and never to a direct
    /// conversation, which gains no third member.
    Add,
    /// Add a group of people: as [`Act::Add`], and only a group they may
    /// see.
    AddGroup { group: &'a str, sees: bool },
    /// Take a member out: who runs it; the asker themselves (`own`) as
    /// [`Act::Leave`].
    TakeOut { own: bool },
    /// Leave it: a group conversation only; nobody leaves Family or a
    /// direct conversation.
    Leave,
    /// Mention `everyone` in it, which has this many people.
    Everyone { people: usize },
    /// Edit a message, from a wall panel when `panel` is given, at `now`.
    Edit {
        msg: Msg<'a>,
        panel: Option<&'a str>,
        now: i64,
    },
    /// Remove a message for everyone, from a wall panel when `panel` is
    /// given, at `now`.
    Remove {
        msg: Msg<'a>,
        panel: Option<&'a str>,
        now: i64,
    },
    /// Remove a message for oneself, or bring it back.
    Hide { msg: Msg<'a> },
    /// React to a message, or pin one.
    React,
    /// Press a button of a message of the home, from a wall panel when
    /// `panel`.
    Answer { panel: bool },
    /// Upload a picture for a message one writes.
    Upload,
    /// See a message's picture: for a camera's still, whether the asker may
    /// see that camera now ([`sees_camera`]; at a wall panel, also whether
    /// the camera's card is on the screen the panel shows).
    Picture { seen: Option<bool> },
    /// Erase all of one's own messages (`DELETE /chat/mine`): while chat is
    /// off too, and whatever the asker's chat is now, since what a person
    /// wrote is theirs to erase; it touches only their own messages and the
    /// home's that hold their words.
    EraseMine,
    /// Save a conversation one is in (`GET .../export`), or all of one's own
    /// (`GET /chat/export`, asked with no conversation): while chat is off
    /// too.
    Save,
    /// Move one's read mark (`POST .../read`) or pass one's writing mark
    /// (the op `typing`): never from a page in panel mode (`panel`), which
    /// moves no read mark and sends no writing mark.
    Mark { panel: bool },
    /// Follow one's overview (`chats`) and badge (`chat_count`): never on a
    /// page in panel mode, which shows nothing else of the person's chat.
    Follow { panel: bool },
}

/// How long what was written at a wall panel is changed and removed there.
pub const PANEL_MS: i64 = 5 * homesm_base::time::MINUTE;

/// A message as the one function sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Msg<'a> {
    /// `person` or `home` (an open set).
    pub author_kind: &'a str,
    pub author: Option<&'a str>,
    /// A message of the home that holds a person's words: that person.
    pub source: Option<&'a str>,
    /// Written at a wall panel: the panel, and when it was stored.
    pub via: Option<(&'a str, i64)>,
}

impl Msg<'_> {
    fn by_home(&self) -> bool {
        self.author_kind == store::HOME
    }
    fn by(&self, person: &str) -> bool {
        self.author_kind == store::PERSON && self.author == Some(person)
    }
    /// At its panel, within [`PANEL_MS`] of when it was written there.
    fn at_panel(&self, panel: Option<&str>, now: i64) -> bool {
        matches!((self.via, panel), (Some((p, at)), Some(q)) if p == q && now - at <= PANEL_MS)
    }
}

/// The part of [`may`] that needs no conversation: asked before a home's
/// chat file is opened, so that a file is opened only for what may be
/// done; [`may`] asks it again.
pub fn before(a: &Asker, act: &Act<'_>) -> Result<(), ApiError> {
    if *act == Act::EraseMine {
        return Ok(());
    }
    if !a.on && *act != Act::List && *act != Act::Save {
        return Err(ApiError::chat_off());
    }
    if !a.chat.has_chat() {
        return Err(ApiError::forbidden("you have no chat in this home"));
    }
    match act {
        Act::Mark { panel: true } => Err(ApiError::forbidden(
            "a wall panel moves no read mark and sends no writing mark",
        )),
        Act::Follow { panel: true } => Err(ApiError::forbidden(
            "a wall panel shows no overview and no count of chat",
        )),
        _ => Ok(()),
    }
}

/// The one function: may the asker do this, in this conversation, now.
pub fn may(a: &Asker, act: &Act<'_>, cv: Option<&View>) -> Result<(), ApiError> {
    before(a, act)?;
    match act {
        Act::List => Ok(()),
        Act::Start {
            direct,
            with_admin,
            talk,
        } => {
            match a.chat.level {
                Level::Full => {}
                Level::Invited if *direct && *with_admin => {}
                _ => {
                    return Err(ApiError::forbidden(
                        "you take part where someone adds you, and start only a direct conversation with an administrator",
                    ));
                }
            }
            // An administrator of the home is in no one's `with`: anyone who
            // has chat starts a direct conversation with them. Their own
            // `with` still limits whom they start one with.
            if *direct && !talk && !with_admin {
                return Err(ApiError::forbidden("you two may not talk"));
            }
            Ok(())
        }
        Act::Open => member(cv).map(|_| ()),
        Act::Write => writable(member(cv)?),
        Act::Run => run(cv).map(|_| ()),
        Act::Add => add(cv).map(|_| ()),
        Act::TakeOut { own: true } => may(a, &Act::Leave, cv),
        Act::TakeOut { own: false } => run(cv).map(|_| ()),
        Act::AddGroup { group, sees } => {
            add(cv)?;
            if !sees {
                return Err(ApiError::invalid(
                    "/members",
                    format!("{group} is not a group you may see"),
                ));
            }
            Ok(())
        }
        Act::Leave => {
            let v = member(cv)?;
            if v.kind != store::GROUP_KIND {
                return Err(ApiError::conflict(
                    "nobody leaves Family or a direct conversation: mute it instead",
                ));
            }
            Ok(())
        }
        Act::Everyone { people } => {
            let v = member(cv)?;
            if *people > super::body::EVERYONE_UP_TO && !v.runs {
                return Err(ApiError::forbidden(
                    "in a conversation of more than 20 people only who runs it mentions everyone",
                ));
            }
            Ok(())
        }
        Act::Edit { msg, panel, now } => {
            writable(member(cv)?)?;
            if !msg.by(&a.person) {
                return Err(ApiError::forbidden("only its writer edits a message"));
            }
            if (msg.via.is_some() || panel.is_some()) && !msg.at_panel(*panel, *now) {
                return Err(ApiError::forbidden(
                    "what was written at a wall panel is changed only there, within 5 minutes",
                ));
            }
            Ok(())
        }
        Act::Remove { msg, panel, now } => {
            let v = member(cv)?;
            // At a wall panel only the sign-in that wrote a message there
            // removes it there, within its 5 minutes: another member's
            // request that names the panel gains nothing.
            if panel.is_some() {
                return if msg.at_panel(*panel, *now) && msg.by(&a.person) {
                    Ok(())
                } else {
                    Err(ApiError::forbidden(
                        "at a wall panel only what was written there in the last 5 minutes is removed",
                    ))
                };
            }
            let may = if msg.by_home() {
                a.chat.admin || msg.source == Some(a.person.as_str())
            } else if msg.via.is_some() {
                (v.runs && v.kind != store::DIRECT) || (v.kind == store::DIRECT && msg.by(&a.person))
            } else {
                msg.by(&a.person) || (v.runs && v.kind != store::DIRECT)
            };
            if !may {
                return Err(ApiError::forbidden("you may not remove this message"));
            }
            Ok(())
        }
        Act::Hide { msg } => {
            member(cv)?;
            if !msg.by_home() {
                return Err(ApiError::invalid(
                    "",
                    "only a message of the home is removed for oneself",
                ));
            }
            Ok(())
        }
        Act::React => writable(member(cv)?),
        Act::Answer { panel } => {
            writable(member(cv)?)?;
            if *panel {
                return Err(ApiError::forbidden("a wall panel presses no button"));
            }
            Ok(())
        }
        Act::Upload => Ok(()),
        Act::Picture { seen } => {
            member(cv)?;
            if *seen == Some(false) {
                return Err(ApiError::forbidden("a picture from a camera you cannot see"));
            }
            Ok(())
        }
        Act::EraseMine => Ok(()),
        Act::Save => match cv {
            Some(_) => member(cv).map(|_| ()),
            None => Ok(()),
        },
        Act::Mark { .. } => member(cv).map(|_| ()),
        Act::Follow { .. } => Ok(()),
    }
}

/// Whether a person may see a camera now, for its still in chat:
/// their right for that device in the home is at least to see it, as a
/// request of theirs is judged (a building's shared device by what the
/// common areas share of that part). A camera no longer there is seen by
/// nobody.
pub fn sees_camera(m: &Model, home: &str, person: &str, device: &str, part: &str) -> bool {
    let Some(p) = m.people.get(person) else {
        return false;
    };
    let Some(r) = crate::building::rights_in(m, p, home) else {
        return false;
    };
    let right = if m.device_home(device) == Some(home) {
        m.right_of(Some(person), &r, device)
    } else {
        crate::building::shared(m, home, device)
            .filter(|s| s.covers(part))
            .map_or(Right::None, |s| crate::building::shared_right(&r, s.right))
    };
    right >= Right::See
}

/// A conversation that takes changes: not a direct one that is only to
/// read ([`read_only`]).
fn writable(v: &View) -> Result<(), ApiError> {
    if v.read_only {
        return Err(ApiError::conflict(ONLY_TO_READ));
    }
    Ok(())
}

fn member(cv: Option<&View>) -> Result<&View, ApiError> {
    cv.filter(|v| v.member).ok_or_else(ApiError::not_member)
}

/// Adding members: never to a direct conversation, else as [`run`].
fn add(cv: Option<&View>) -> Result<&View, ApiError> {
    if member(cv)?.kind == store::DIRECT {
        return Err(ApiError::conflict(
            "a direct conversation gains no third member: start a group",
        ));
    }
    run(cv)
}

fn run(cv: Option<&View>) -> Result<&View, ApiError> {
    let v = member(cv)?;
    if v.kind == store::DIRECT {
        return Err(ApiError::forbidden("nobody runs a direct conversation"));
    }
    if !v.runs {
        return Err(ApiError::forbidden("only who runs this conversation may do this"));
    }
    Ok(v)
}

/// The groups the asker may see, for adding one: every group of the home
/// for an administrator, else those they are in.
pub fn sees(r: &Roster, person: &str, group: &str) -> bool {
    r.people.get(person).is_some_and(|s| s.sees(group))
}
