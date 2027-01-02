//! What chat holds in memory (`Model::chat`): an entry only for a home that
//! turned chat on once, whose row `chat_home` holds; in it, what chat holds
//! while it is on, which is `None` while it is off (P1). No message's text
//! is held (P2).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::pace::Pace;
use super::roster::Roster;
use super::settings::Settings;

/// Chat of every home of the installation that turned it on once: at most
/// the installation's homes (`installation::MAX_HOMES`), one entry each.
#[derive(Debug, Default)]
pub struct Chat {
    /// Each home boxed: a node of the map holds pointers, so that one home
    /// with chat costs one home, not a node of eleven.
    pub homes: BTreeMap<String, Box<Home>>,
    /// Counts the changes of people, groups and rights (`members::
    /// people_changed`): a home's conversations are worked out again when
    /// the roster they were worked out from is of another.
    pub version: u64,
    /// The installation's pace of messages, of every home together
    /// ([`super::pace::INSTALLATION_A_MINUTE`]): nothing is held once a
    /// window has passed.
    pub pace: Pace,
    /// Each person's own chat settings, for those who changed one
    /// (`chat_person`): at most the installation's people, an entry each.
    pub people: BTreeMap<String, super::person::Own>,
    /// The homes being removed (`DELETE /installation/homes/{id}`), from
    /// the removal's chat step to its end, where chat is not turned on
    /// meanwhile ([`super::gone::Removing`]): at most the
    /// installation's homes (`installation::MAX_HOMES`), each once.
    pub removing: BTreeSet<String>,
    /// The installation's cap of the disk for all of chat, as it was read
    /// last ([`super::night::room`]): the disk's size is read at most once a
    /// second.
    pub cap: Option<super::night::CapRead>,
    /// How many times what chat holds while it is on ([`Live`]) was made,
    /// in any home: each is told by its number ([`Live::id`]).
    pub(super) lives: u64,
    /// The calendar events its messages link, as they are now.
    pub(super) events: super::events::Events,
    /// Tests that write more than a person's pace in a minute leave it out.
    #[cfg(test)]
    pub unpaced: bool,
}

/// One home's chat.
#[derive(Debug)]
pub struct Home {
    /// As `chat_home` keeps them.
    pub settings: Settings,
    /// What chat holds while it is on in this home; `None` while it is off.
    pub live: Option<Live>,
    /// What the night and chat's one timer know of the home's file, with
    /// chat on or off ([`super::night::Due`]).
    pub night: super::night::Due,
    /// Messages whose work is handed over and not yet cleared, by
    /// conversation, place and the wording their work was written at, noted
    /// on the writer by the step that stored them ([`super::todo::noted`]):
    /// the step that turns chat off clears them as it closes the file, when
    /// their own clearing would come after it. At most
    /// [`super::todo::MAX_GIVEN`].
    pub given: Vec<super::held::Given>,
    /// The keys of a rule's messages whose wait ended while chat was off,
    /// whose buttons are settled the next time the file is used with chat
    /// on ([`super::rules::wait_over`]). At most
    /// [`super::rules::MAX_ENDED_OFF`].
    pub ended_off: Vec<String>,
}

/// What chat holds for a home while it is on; nothing of a message's text.
/// The conversations' counters are held by the writer with the open file
/// (`held::Held`).
#[derive(Debug, Default)]
pub struct Live {
    /// Its number, new each time chat is turned on in the home: what works
    /// for it (the queue's drain) ends with it and never serves the next.
    pub id: u64,
    /// The home's people as chat's members are worked out from them, made
    /// again after a change of people ([`super::roster::get`]).
    pub roster: Option<Arc<Roster>>,
    /// Its people's pace ([`super::pace`]).
    pub pace: Pace,
    /// Its messages that wait to be stored together ([`super::write`]).
    pub queue: super::write::Queue,
    /// What the rules know of its conversations and documents
    /// ([`super::rules::Index`]): the engine's view of the home answers
    /// from it.
    pub rules: super::rules::Index,
}

impl Chat {
    /// Whether chat is on in a home.
    pub fn on(&self, home: &str) -> bool {
        self.homes.get(home).is_some_and(|h| h.settings.on)
    }

    /// A home's settings, when it turned chat on once.
    pub fn settings(&self, home: &str) -> Option<&Settings> {
        self.homes.get(home).map(|h| &h.settings)
    }

    /// A home's settings are as `home.db` keeps them now: what chat holds
    /// while on is made when it is turned on, and dropped when it is turned
    /// off.
    pub fn set(&mut self, home: &str, settings: Settings) {
        let on = settings.on;
        let h = self.homes.entry(home.to_owned()).or_insert_with(|| {
            Box::new(Home {
                settings: settings.clone(),
                live: None,
                night: Default::default(),
                given: Vec::new(),
                ended_off: Vec::new(),
            })
        });
        h.settings = settings;
        if on {
            if h.live.is_none() {
                self.lives = self.lives.wrapping_add(1);
                h.live = Some(Live {
                    id: self.lives,
                    ..Default::default()
                });
            }
        } else {
            h.live = None;
        }
    }
}
