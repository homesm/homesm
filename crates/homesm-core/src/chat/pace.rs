//! Pace (docs/contracts/api.md, "Chat kept in HomeSM", "Pace"):
//! how many of a kind of thing someone did in a window of time, counted in
//! memory only. A window starts with its first count and ends a fixed time
//! later; nothing is held once it has passed, and nothing while chat is off,
//! since each home's counts live in what chat holds while it is on
//! (`state::Live`). Beyond a rate the answer is `429 limit_reached` with
//! `chat_pace` and when to try again.
//!
//! The first release counts new conversations here; messages (a person's
//! and the installation's) use the same counts.

use std::collections::BTreeMap;

use homesm_base::time::{DAY, MINUTE};

use crate::api::{ApiError, Limit};

/// A rate: at most `max` in a window of `window_ms`, by its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rate {
    pub name: &'static str,
    pub max: u32,
    pub window_ms: i64,
}

/// New conversations a person makes in a day.
pub const CONVERSATIONS_A_DAY: Rate = Rate {
    name: "conversations_day",
    max: 10,
    window_ms: DAY,
};
/// A person's messages in a minute.
pub const MESSAGES_A_MINUTE: Rate = Rate {
    name: "messages_minute",
    max: 30,
    window_ms: MINUTE,
};
/// A person's messages in a day.
pub const MESSAGES_A_DAY: Rate = Rate {
    name: "messages_day",
    max: 1_000,
    window_ms: DAY,
};

/// The installation's messages in a minute, from people and automations.
pub const INSTALLATION_A_MINUTE: Rate = Rate {
    name: "installation_minute",
    max: 120,
    window_ms: MINUTE,
};
/// The installation's messages in a day.
pub const INSTALLATION_A_DAY: Rate = Rate {
    name: "installation_day",
    max: 20_000,
    window_ms: DAY,
};
/// Whom the installation's counts are kept under.
pub const INSTALLATION: &str = "";

/// A person's message in a home at `now`: counted against their pace and
/// the installation's, all or none; beyond either, `429` with when to try
/// again. Chat off in the home: `chat_off`.
pub fn take_message(chat: &mut super::Chat, home: &str, person: &str, now: i64) -> Result<(), ApiError> {
    #[cfg(test)]
    if chat.unpaced {
        return Ok(());
    }
    let super::Chat { homes, pace, .. } = chat;
    let live = homes
        .get_mut(home)
        .and_then(|h| h.live.as_mut())
        .ok_or_else(ApiError::chat_off)?;
    let mut taken: Vec<(bool, Rate)> = Vec::new();
    let give_back = |live: &mut super::state::Live, pace: &mut Pace, taken: &[(bool, Rate)]| {
        for (mine, r) in taken {
            if *mine {
                live.pace.give_back(person, *r);
            } else {
                pace.give_back(INSTALLATION, *r);
            }
        }
    };
    for (mine, r) in [
        (true, MESSAGES_A_MINUTE),
        (true, MESSAGES_A_DAY),
        (false, INSTALLATION_A_MINUTE),
        (false, INSTALLATION_A_DAY),
    ] {
        let got = if mine {
            live.pace.take(person, r, now)
        } else {
            pace.take(INSTALLATION, r, now)
        };
        match got {
            Ok(()) => taken.push((mine, r)),
            Err(s) => {
                give_back(live, pace, &taken);
                return Err(too_many(s));
            }
        }
    }
    Ok(())
}

/// A message of the home in a home at `now`: counted against the
/// installation's pace, which counts people and automations together; the
/// rules' own pace is the engine's. Chat off in the home: `chat_off`.
pub fn take_home_message(chat: &mut super::Chat, home: &str, now: i64) -> Result<(), ApiError> {
    #[cfg(test)]
    if chat.unpaced {
        return Ok(());
    }
    if !chat.homes.get(home).is_some_and(|h| h.live.is_some()) {
        return Err(ApiError::chat_off());
    }
    chat.pace
        .take(INSTALLATION, INSTALLATION_A_MINUTE, now)
        .map_err(too_many)?;
    if let Err(s) = chat.pace.take(INSTALLATION, INSTALLATION_A_DAY, now) {
        chat.pace.give_back(INSTALLATION, INSTALLATION_A_MINUTE);
        return Err(too_many(s));
    }
    Ok(())
}

/// A message counted by [`take_home_message`] was not stored after all.
pub fn give_back_home_message(chat: &mut super::Chat) {
    #[cfg(test)]
    if chat.unpaced {
        return;
    }
    chat.pace.give_back(INSTALLATION, INSTALLATION_A_MINUTE);
    chat.pace.give_back(INSTALLATION, INSTALLATION_A_DAY);
}

/// A message counted by [`take_message`] was not stored after all: a
/// retry of one stored before, or one refused.
pub fn give_back_message(chat: &mut super::Chat, home: &str, person: &str) {
    #[cfg(test)]
    if chat.unpaced {
        return;
    }
    if let Some(live) = chat.homes.get_mut(home).and_then(|h| h.live.as_mut()) {
        live.pace.give_back(person, MESSAGES_A_MINUTE);
        live.pace.give_back(person, MESSAGES_A_DAY);
    }
    chat.pace.give_back(INSTALLATION, INSTALLATION_A_MINUTE);
    chat.pace.give_back(INSTALLATION, INSTALLATION_A_DAY);
}

/// Counts held for one home: its at most 100 people, each with the rates
/// above, and room to spare. When every one is in a window that has not
/// passed, someone new is told to wait for the earliest to end.
pub const HOME_COUNTS: usize = 512;

/// One window of one rate for one person.
#[derive(Debug, Clone, Copy)]
struct Window {
    ends: i64,
    count: u32,
}

/// The counts of one home, at most [`Pace::cap`].
#[derive(Debug)]
pub struct Pace {
    windows: BTreeMap<(String, &'static str), Window>,
    cap: usize,
}

impl Default for Pace {
    fn default() -> Self {
        Pace::with_cap(HOME_COUNTS)
    }
}

impl Pace {
    /// Counts of at most `cap` windows.
    pub fn with_cap(cap: usize) -> Pace {
        Pace {
            windows: BTreeMap::new(),
            cap,
        }
    }

    /// Windows held now.
    pub fn len(&self) -> usize {
        self.windows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.windows.is_empty()
    }

    /// Drops every window that has passed at `now`.
    pub fn sweep(&mut self, now: i64) {
        self.windows.retain(|_, w| w.ends > now);
    }

    /// Counts one for `who` at `now` when it fits; else the seconds until it
    /// does, at least 1.
    pub fn take(&mut self, who: &str, rate: Rate, now: i64) -> Result<(), i64> {
        let key = (who.to_owned(), rate.name);
        if let Some(w) = self.windows.get_mut(&key) {
            if w.ends > now {
                if w.count >= rate.max {
                    return Err(seconds(w.ends - now));
                }
                w.count += 1;
                return Ok(());
            }
            self.windows.remove(&key);
        }
        if self.windows.len() >= self.cap {
            self.sweep(now);
        }
        if self.windows.len() >= self.cap {
            let soonest = self.windows.values().map(|w| w.ends).min().unwrap_or(now);
            return Err(seconds(soonest - now));
        }
        self.windows.insert(
            key,
            Window {
                ends: now + rate.window_ms,
                count: 1,
            },
        );
        Ok(())
    }

    /// Gives back one counted by [`Pace::take`] for what was not done after
    /// all (a direct conversation found again).
    pub fn give_back(&mut self, who: &str, rate: Rate) {
        let key = (who.to_owned(), rate.name);
        if let Some(w) = self.windows.get_mut(&key) {
            w.count = w.count.saturating_sub(1);
            if w.count == 0 {
                self.windows.remove(&key);
            }
        }
    }
}

fn seconds(ms: i64) -> i64 {
    ((ms + 999) / 1000).max(1)
}

/// The answer beyond a rate: `429 limit_reached`, `chat_pace`, with when to
/// try again.
pub fn too_many(retry_after_s: i64) -> ApiError {
    let mut e = ApiError::limit_reached(Limit::ChatPace, "too many at once: try again later");
    e.retry_after_s = Some(retry_after_s);
    e
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_new_conversations_a_day_then_wait_until_the_window_ends() {
        let mut p = Pace::default();
        let t0 = 1_000_000;
        for i in 0..10 {
            assert_eq!(p.take("u_amy", CONVERSATIONS_A_DAY, t0 + i), Ok(()));
        }
        assert_eq!(
            p.take("u_amy", CONVERSATIONS_A_DAY, t0 + 60_000),
            Err((DAY - 60_000) / 1000)
        );
        // Another person and another rate are counted apart.
        assert_eq!(p.take("u_bob", CONVERSATIONS_A_DAY, t0), Ok(()));
        assert_eq!(p.take("u_amy", MESSAGES_A_MINUTE, t0), Ok(()));
        // Once the window has passed, it starts anew.
        assert_eq!(p.take("u_amy", CONVERSATIONS_A_DAY, t0 + DAY), Ok(()));
        // What was not done after all is given back.
        p.give_back("u_amy", CONVERSATIONS_A_DAY);
        assert_eq!(p.len(), 2, "u_amy's new window held nothing, and went");
    }

    #[test]
    fn nothing_is_held_once_a_window_has_passed() {
        let mut p = Pace::default();
        p.take("u_amy", MESSAGES_A_MINUTE, 0).unwrap();
        p.take("u_bob", CONVERSATIONS_A_DAY, 0).unwrap();
        p.sweep(MINUTE - 1);
        assert_eq!(p.len(), 2);
        p.sweep(MINUTE);
        assert_eq!(p.len(), 1, "the minute has passed");
        p.sweep(DAY);
        assert!(p.is_empty());
    }

    #[test]
    fn the_counts_are_bounded_and_someone_new_waits_for_the_soonest_to_end() {
        let mut p = Pace::with_cap(3);
        p.take("u_a", MESSAGES_A_MINUTE, 0).unwrap();
        p.take("u_b", MESSAGES_A_MINUTE, 10_000).unwrap();
        p.take("u_c", CONVERSATIONS_A_DAY, 0).unwrap();
        assert_eq!(p.take("u_d", MESSAGES_A_MINUTE, 30_000), Err(30));
        assert_eq!(p.len(), 3);
        // A window that has passed makes room.
        assert_eq!(p.take("u_d", MESSAGES_A_MINUTE, MINUTE), Ok(()));
        assert_eq!(p.len(), 3);
        // Someone already counted goes on within their window.
        assert_eq!(p.take("u_b", MESSAGES_A_MINUTE, MINUTE), Ok(()));
    }

    #[test]
    fn a_person_beyond_the_pace_is_told_when_to_try_again() {
        let e = too_many(42);
        assert_eq!(
            (e.status.as_u16(), e.code, e.limit, e.retry_after_s),
            (429, "limit_reached", Some(Limit::ChatPace), Some(42))
        );
        assert_eq!(Limit::ChatPace.as_str(), "chat_pace");
    }
}
