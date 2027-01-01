//! Who may use chat, and with whom (`Rights.chat`, docs/contracts/api.md,
//! "Groups of people"): the type, how a person's groups and their own join
//! for it, the ready-made groups' defaults that cost no row, and who may be
//! in one conversation with whom. The one rights function for
//! conversations is built on [`of`] and [`may_talk`].

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::api::ApiError;
use crate::groups::{Group, Groups, MAX_GROUPS, Preset};
use crate::model::{Model, Rights};

/// How far a person may use chat. Ordered: the widest counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// No chat.
    None,
    /// Takes part where someone added them; starts only a direct
    /// conversation with an administrator of the home.
    Invited,
    /// Starts conversations and is added to them.
    Full,
}

/// `Rights.chat`: both parts optional. Left out on a group or a person, it
/// sets nothing, but a ready-made group left out has the core's default
/// ([`preset_default`]); `{}` sets nothing on any. `with` left out is no
/// limit; `with: []` leaves only the home's administrators.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatRights {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<Level>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub with: Option<Vec<String>>,
}

/// What a ready-made group has for chat while nothing is written: Hosts and
/// Inner circle `full`; Young ones `full`, with Hosts, Inner circle and
/// Young ones of the same home; Guests `invited`.
pub fn preset_default(groups: &Groups, scope: &str, preset: Preset) -> ChatRights {
    let full = Some(Level::Full);
    match preset {
        Preset::Hosts | Preset::InnerCircle => ChatRights {
            level: full,
            with: None,
        },
        Preset::YoungOnes => {
            let with = [Preset::Hosts, Preset::InnerCircle, Preset::YoungOnes]
                .into_iter()
                .filter_map(|p| {
                    groups
                        .by_id
                        .values()
                        .find(|g| g.home == scope && g.preset == Some(p))
                        .map(|g| g.id.clone())
                })
                .collect();
            ChatRights {
                level: full,
                with: Some(with),
            }
        }
        Preset::Guests => ChatRights {
            level: Some(Level::Invited),
            with: None,
        },
    }
}

/// A ready-made group's chat right as it is to be stored: none when it
/// equals the core's default for that group (the same level, the same
/// groups in `with` in any order), so that "no row" holds and a later
/// default reaches the home; else as given.
pub fn to_store(
    groups: &Groups,
    scope: &str,
    preset: Option<Preset>,
    c: Option<ChatRights>,
) -> Option<ChatRights> {
    let (Some(p), Some(given)) = (preset, c.as_ref()) else {
        return c;
    };
    let d = preset_default(groups, scope, p);
    let set = |w: &Option<Vec<String>>| w.as_ref().map(|l| l.iter().cloned().collect::<BTreeSet<_>>());
    if given.level == d.level && set(&given.with) == set(&d.with) {
        None
    } else {
        c
    }
}

/// A group's chat as it counts: its own; a ready-made group's default when
/// it has none; a `with` without the groups that are no longer the home's.
pub fn of_group(groups: &Groups, g: &Group) -> Option<ChatRights> {
    let mut c = match (&g.rights.chat, g.preset) {
        (Some(c), _) => c.clone(),
        (None, Some(p)) => preset_default(groups, &g.home, p),
        (None, None) => return None,
    };
    keep_groups_of(&mut c, groups, &g.home);
    Some(c)
}

/// A `with` loses the groups that are not, or no longer, the home's.
fn keep_groups_of(c: &mut ChatRights, groups: &Groups, scope: &str) {
    if let Some(w) = c.with.as_mut() {
        w.retain(|id| groups.by_id.get(id).is_some_and(|x| x.home == scope));
    }
}

/// Two settings of chat as one: the widest level of those that set
/// one; `with` as soon as either sets one, the lists added together.
pub fn join(a: Option<&ChatRights>, b: Option<&ChatRights>) -> Option<ChatRights> {
    match (a, b) {
        (None, None) => None,
        (Some(x), None) | (None, Some(x)) => Some(x.clone()),
        (Some(x), Some(y)) => Some(ChatRights {
            level: x.level.max(y.level),
            with: match (&x.with, &y.with) {
                (None, None) => None,
                (Some(l), None) | (None, Some(l)) => Some(l.clone()),
                (Some(l), Some(n)) => {
                    let mut all = l.clone();
                    for id in n {
                        if !all.contains(id) {
                            all.push(id.clone());
                        }
                    }
                    Some(all)
                }
            },
        }),
    }
}

/// What a person may do carries chat always (`Person.effective`,
/// `Session.rights`): what their groups and their own set, `{}` when
/// nothing does, `none` without a sign-in; their own `with` without the
/// groups that are no longer the home's.
pub fn settle(r: &mut Rights, groups: &Groups, scope: &str, signs_in: bool) {
    if !signs_in {
        r.chat = Some(ChatRights {
            level: Some(Level::None),
            with: None,
        });
        return;
    }
    let mut c = r.chat.take().unwrap_or_default();
    keep_groups_of(&mut c, groups, scope);
    r.chat = Some(c);
}

/// A `with` as the API takes it, on a group's rights or a person's own:
/// groups of the home, each once, at most [`MAX_GROUPS`].
pub fn check(m: &Model, scope: &str, r: &Rights, at: &str) -> Result<(), ApiError> {
    let Some(w) = r.chat.as_ref().and_then(|c| c.with.as_ref()) else {
        return Ok(());
    };
    let field = format!("{at}/chat/with");
    if w.len() > MAX_GROUPS {
        return Err(ApiError::invalid(field, format!("at most {MAX_GROUPS} groups")));
    }
    let mut seen = BTreeSet::new();
    for (i, id) in w.iter().enumerate() {
        if !seen.insert(id.as_str()) {
            return Err(ApiError::invalid(format!("{field}/{i}"), "each group once"));
        }
        if !m.groups.by_id.get(id).is_some_and(|g| g.home == scope) {
            return Err(ApiError::invalid(
                format!("{field}/{i}"),
                "not a group of this home",
            ));
        }
    }
    Ok(())
}

/// A person's chat in a home, as every check of chat reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chat {
    pub level: Level,
    /// The groups whose people they may be in a conversation with; `None`:
    /// no limit.
    pub with: Option<BTreeSet<String>>,
    /// An administrator of the home: anyone who has chat may be in a
    /// conversation with them, whatever `with` says.
    pub admin: bool,
}

impl Chat {
    fn none() -> Chat {
        Chat {
            level: Level::None,
            with: None,
            admin: false,
        }
    }
    pub fn has_chat(&self) -> bool {
        self.level > Level::None
    }
}

/// A person's chat in a home: from what they may do there, and when nobody
/// set a level, `full` for someone who lives here, else `invited`.
/// None without a sign-in, and none for anyone a building does not make a
/// member of the home (an operator sees nothing of a flat's chat).
pub fn of(m: &Model, home: &str, person: &str) -> Chat {
    let Some(p) = m.people.get(person) else {
        return Chat::none();
    };
    if p.user.is_none() || (m.building.on && m.building.membership(home, person).is_none()) {
        return Chat::none();
    }
    let Some(r) = crate::building::rights_in(m, p, home) else {
        return Chat::none();
    };
    let c = r.chat.clone().unwrap_or_default();
    let level = c.level.unwrap_or_else(|| {
        if crate::presence::lives_here(m, home, person) {
            Level::Full
        } else {
            Level::Invited
        }
    });
    let scope = crate::groups::scope(m, home);
    Chat {
        level,
        with: c.with.map(|w| {
            w.into_iter()
                .filter(|id| m.groups.by_id.get(id).is_some_and(|g| g.home == scope))
                .collect()
        }),
        admin: r.is_admin(),
    }
}

/// Whether a `with` names a person: no limit, or one of their groups,
/// directly or through a group inside one.
fn names(m: &Model, scope: &str, with: Option<&BTreeSet<String>>, person: &str) -> bool {
    match with {
        None => true,
        Some(w) => m.groups.all_of(scope, person).iter().any(|g| w.contains(&g.id)),
    }
}

/// Whether two people may be in one conversation: neither one's `with`
/// leaves the other out, where an administrator of the home is left out by
/// none. Levels are not looked at here.
pub fn may_talk(m: &Model, home: &str, a: &str, b: &str) -> bool {
    let (ca, cb) = (of(m, home, a), of(m, home, b));
    may_talk_as(m, home, (a, &ca), (b, &cb))
}

/// [`may_talk`] for chats already worked out.
pub fn may_talk_as(m: &Model, home: &str, a: (&str, &Chat), b: (&str, &Chat)) -> bool {
    let scope = crate::groups::scope(m, home);
    (b.1.admin || names(m, &scope, a.1.with.as_ref(), b.0))
        && (a.1.admin || names(m, &scope, b.1.with.as_ref(), a.0))
}

/// Whether `a`'s `with` leaves `b` out, for people already worked out with
/// the groups each is in (`Groups::all_of`): an administrator of the home
/// is left out by none. Two people may talk when neither leaves the other
/// out, as [`may_talk_as`] says.
pub fn leaves_out(a: &Chat, b: &Chat, b_groups: &BTreeSet<String>) -> bool {
    !b.admin
        && a.with
            .as_ref()
            .is_some_and(|w| !b_groups.iter().any(|g| w.contains(g)))
}
