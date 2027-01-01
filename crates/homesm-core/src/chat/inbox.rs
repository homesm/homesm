//! What waits to go out on one event connection beside the core's bus
//! (docs/contracts/api.md, "The event connection", "Delivery to chosen
//! connections"): a short queue for each connection,
//! filled by chat's steps and alerts, emptied by the connection's own task.
//!
//! - Writing marks and read marks: at most [`MARKS`], the oldest dropped.
//!   A read mark dropped is made good by the next answer; no amount of
//!   typing makes a page load anything again.
//! - The person's overview (`chats`) and badge (`chat_count`): at most
//!   [`TOPIC_FRAMES`]; a summary of a conversation replaces the one of the
//!   same conversation that still waits, and a count the count that waits.
//!   When it overflows, the oldest is dropped and that topic alone is told
//!   to load again (`{"type": "reload", "topic": ...}`): the connection
//!   holds it no more until the page subscribes to it again.
//!   An overview or badge whose state could not be read waits as its error
//!   in the place of its state, and the connection holds it no more:
//!   its reads are the writer's, never the connection's.
//! - Alerts and what settles them (`chat_alert`, `chat_clear`): at most
//!   [`ALERTS`], the oldest dropped.
//! - The frames of a change too large for the bus: made once on
//!   the writer and put here before its pointer goes on the bus, each taken
//!   by the connection's task when the pointer reaches it, in the bus's
//!   order; at most [`LARGE`] and [`LARGE_BYTES`], the oldest dropped, and a
//!   change whose frame was dropped is read from the disk. They are not
//!   drained with the rest.

use super::live::Text;
use std::collections::VecDeque;

use serde_json::json;

/// Writing marks and read marks that wait for one connection.
pub const MARKS: usize = 8;
/// Frames of `chats` and `chat_count` that wait for one connection: one
/// state, the summaries of a few conversations and a count.
pub const TOPIC_FRAMES: usize = 8;
/// Alerts and clears that wait for one connection: a burst of messages in
/// a few conversations, while the page is slow to read.
pub const ALERTS: usize = 32;

/// Frames of large changes that wait for one connection beside the bus:
/// the changes of a few seconds at the installation's pace (120 messages a
/// minute) while the connection's task comes to their pointers.
pub const LARGE: usize = 16;
/// Their bytes for one connection: two of the largest frame of chat
/// (256 KiB). A frame is made once and shared by the connections it is
/// for, so this bounds what one connection keeps alive.
pub const LARGE_BYTES: usize = 512 * 1024;

/// The topic of the person's overview.
pub const CHATS: &str = "chats";
/// The topic of the menu's badge.
pub const COUNT: &str = "chat_count";

/// What a frame of `chats` or `chat_count` is: a state, a conversation's
/// summary, or a count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Slot {
    /// The topic's whole state.
    State(&'static str),
    /// One conversation's summary on `chats`.
    Summary(String),
    /// The count on `chat_count`.
    Count,
}

impl Slot {
    fn topic(&self) -> &'static str {
        match self {
            Slot::State(t) => t,
            Slot::Summary(_) => CHATS,
            Slot::Count => COUNT,
        }
    }
}

/// The frames that wait for one connection, as text made once.
#[derive(Debug, Default)]
pub struct Inbox {
    marks: VecDeque<Text>,
    topics: VecDeque<(Slot, Text)>,
    alerts: VecDeque<Text>,
    /// Topics told to load again, in the order they overflowed.
    reload: Vec<&'static str>,
    /// Topics refused, their error among `topics`: at most the two, `chats`
    /// and `chat_count`.
    refused: Vec<&'static str>,
    /// Frames of large changes, by conversation and number.
    large: VecDeque<(String, i64, Text)>,
}

impl Inbox {
    /// A writing mark or a read mark; the oldest goes when [`MARKS`] wait.
    pub fn mark(&mut self, frame: Text) {
        if self.marks.len() >= MARKS {
            self.marks.pop_front();
        }
        self.marks.push_back(frame);
    }

    /// An alert or a clear; the oldest goes when [`ALERTS`] wait.
    pub fn alert(&mut self, frame: Text) {
        if self.alerts.len() >= ALERTS {
            self.alerts.pop_front();
        }
        self.alerts.push_back(frame);
    }

    /// A frame of `chats` or `chat_count`. A summary or a count that waits
    /// after the topic's last state is replaced where it stands. Beyond
    /// [`TOPIC_FRAMES`] the oldest is dropped with every frame of its topic,
    /// and that topic is to load again: answered so that the connection holds
    /// it no more.
    pub fn topic(&mut self, slot: Slot, frame: Text) -> Option<&'static str> {
        if !matches!(slot, Slot::State(_)) {
            let t = slot.topic();
            let last_state = self
                .topics
                .iter()
                .rposition(|(s, _)| *s == Slot::State(t))
                .map_or(0, |i| i + 1);
            if let Some(i) = self.topics.iter().skip(last_state).position(|(s, _)| *s == slot) {
                if let Some(x) = self.topics.get_mut(last_state + i) {
                    x.1 = frame;
                }
                return None;
            }
        }
        self.topics.push_back((slot, frame));
        if self.topics.len() <= TOPIC_FRAMES {
            return None;
        }
        let t = self.topics.front().map(|(s, _)| s.topic())?;
        self.topics.retain(|(s, _)| s.topic() != t);
        if !self.reload.contains(&t) {
            self.reload.push(t);
        }
        Some(t)
    }

    /// The frame of a large change of a conversation, at its number; the
    /// oldest go while [`LARGE`] or [`LARGE_BYTES`] would be passed, and a
    /// frame larger than the bytes alone waits nowhere.
    pub fn large(&mut self, cv: &str, seq: i64, frame: Text) {
        if frame.len() > LARGE_BYTES {
            return;
        }
        let mut bytes: usize = self.large.iter().map(|(_, _, f)| f.len()).sum();
        while self.large.len() >= LARGE || bytes + frame.len() > LARGE_BYTES {
            match self.large.pop_front() {
                Some((_, _, f)) => bytes -= f.len(),
                None => break,
            }
        }
        self.large.push_back((cv.to_owned(), seq, frame));
    }

    /// Takes the frame of a large change when it waits; those of the same
    /// conversation before it go too (their pointers have passed).
    pub fn take_large(&mut self, cv: &str, seq: i64) -> Option<Text> {
        let mut found = None;
        self.large.retain(|(c, s, f)| {
            if c != cv || *s > seq {
                return true;
            }
            if *s == seq {
                found = Some(f.clone());
            }
            false
        });
        if self.large.is_empty() {
            self.large = VecDeque::new();
        }
        found
    }

    /// Drops the frames of large changes of a conversation the connection
    /// no longer holds, or of every one.
    pub fn forget_large(&mut self, cv: Option<&str>) {
        self.large.retain(|(c, _, _)| cv.is_some_and(|x| x != c));
        if self.large.is_empty() {
            self.large = VecDeque::new();
        }
    }

    /// Frames of large changes waiting now.
    pub fn large_waiting(&self) -> usize {
        self.large.len()
    }

    /// `chats` or `chat_count` refused, its state not read: what waits of
    /// it goes, its error waits in the place of its state, and the
    /// connection holds it no more once it is sent. Gives the other topic
    /// when its frames overflowed meanwhile, as [`Inbox::topic`] does.
    pub fn refused(&mut self, topic: &'static str, frame: Text) -> Option<&'static str> {
        self.forget(topic);
        let over = self.topic(Slot::State(topic), frame);
        if !self.refused.contains(&topic) {
            self.refused.push(topic);
        }
        over
    }

    /// Drops what waits of a topic the connection no longer holds.
    pub fn forget(&mut self, topic: &str) {
        self.topics.retain(|(s, _)| s.topic() != topic);
        self.reload.retain(|t| *t != topic);
        self.refused.retain(|t| *t != topic);
    }

    /// Whether a reload or a refusal of `topic` waits to go: the page holds
    /// the topic until it is sent.
    pub fn waits(&self, topic: &str) -> bool {
        self.reload.contains(&topic) || self.refused.contains(&topic)
    }

    /// The topics the connection holds no more once what waits is sent:
    /// told to load again, or refused.
    pub fn let_go(&self) -> Vec<&'static str> {
        self.reload.iter().chain(&self.refused).copied().collect()
    }

    /// Whether nothing waits.
    pub fn is_empty(&self) -> bool {
        self.marks.is_empty()
            && self.topics.is_empty()
            && self.alerts.is_empty()
            && self.reload.is_empty()
            && self.refused.is_empty()
    }

    /// Everything that waits, in the order it goes: the topics' frames, the
    /// topics to load again, the alerts, the marks. The queues are taken
    /// whole, so that an idle connection holds no room for them.
    pub fn drain(&mut self) -> Vec<Text> {
        let mut out: Vec<Text> = std::mem::take(&mut self.topics)
            .into_iter()
            .map(|(_, f)| f)
            .collect();
        for t in std::mem::take(&mut self.reload) {
            out.push(json!({ "type": "reload", "topic": t }).to_string().into());
        }
        self.refused = Vec::new();
        out.extend(std::mem::take(&mut self.alerts));
        out.extend(std::mem::take(&mut self.marks));
        out
    }

    /// The room its queues hold, in frames.
    #[cfg(test)]
    pub fn room(&self) -> usize {
        self.marks.capacity()
            + self.topics.capacity()
            + self.alerts.capacity()
            + self.reload.capacity()
            + self.refused.capacity()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(s: &str) -> Text {
        s.into()
    }

    #[test]
    fn a_refused_overview_waits_as_its_error_and_is_let_go_once_sent() {
        let mut i = Inbox::default();
        i.topic(Slot::Summary("cv_a".into()), f("summary"));
        i.topic(Slot::Count, f("count"));
        // Refused twice before it went: one error, the summary gone.
        assert_eq!(i.refused(CHATS, f("error 1")), None);
        assert_eq!(i.refused(CHATS, f("error 2")), None);
        assert!(!i.is_empty());
        assert_eq!(i.let_go(), [CHATS]);
        assert_eq!(i.drain(), [f("count"), f("error 2")]);
        assert!(i.is_empty() && i.let_go().is_empty());
        assert_eq!(i.room(), 0);
        // Let go by the page before it went: nothing of it goes.
        i.refused(COUNT, f("error"));
        i.forget(COUNT);
        assert!(i.is_empty() && i.let_go().is_empty());
        // Within the queue's bound: the other topic overflowed meanwhile.
        for n in 0..TOPIC_FRAMES {
            i.topic(Slot::Summary(format!("cv_{n}")), f("summary"));
        }
        assert_eq!(i.refused(COUNT, f("error")), Some(CHATS));
        assert_eq!(i.let_go(), [CHATS, COUNT]);
        assert_eq!(i.drain().len(), 2, "the error and the reload of the overview");
    }

    #[test]
    fn a_drained_queue_holds_no_room() {
        let mut i = Inbox::default();
        assert_eq!(i.room(), 0);
        for n in 0..ALERTS {
            i.alert(f(&format!("alert {n}")));
            i.mark(f("mark"));
        }
        i.topic(Slot::State(CHATS), f("chats"));
        assert!(i.room() >= ALERTS + MARKS);
        assert_eq!(i.drain().len(), ALERTS + MARKS + 1);
        assert_eq!(i.room(), 0, "an idle connection holds nothing of its queues");
    }

    #[test]
    fn large_frames_wait_within_their_bounds_until_their_pointer_takes_them() {
        let mut i = Inbox::default();
        for n in 0..LARGE + 2 {
            i.large("cv_a", i64::try_from(n).unwrap(), f(&format!("frame {n}")));
        }
        assert_eq!(i.large_waiting(), LARGE, "the oldest went");
        assert!(i.is_empty() && i.drain().is_empty(), "not among what is drained");
        assert_eq!(i.take_large("cv_a", 0), None, "dropped: read from the disk");
        assert_eq!(i.take_large("cv_a", 5).as_deref(), Some("frame 5"));
        assert_eq!(i.large_waiting(), LARGE + 2 - 6, "those before it went too");
        // In bytes: a frame is never kept past them, nor one larger alone.
        let half: Text = "x".repeat(LARGE_BYTES / 2).into();
        for n in 1..=3 {
            i.large("cv_b", n, half.clone());
        }
        let bytes: usize = i.large.iter().map(|(_, _, f)| f.len()).sum();
        assert!(bytes <= LARGE_BYTES, "{bytes}");
        assert_eq!(i.take_large("cv_b", 1), None);
        i.large("cv_c", 1, "y".repeat(LARGE_BYTES + 1).into());
        assert_eq!(i.take_large("cv_c", 1), None, "larger than the bound alone");
        i.forget_large(Some("cv_b"));
        assert!(i.large.iter().all(|(c, _, _)| c != "cv_b"));
        i.forget_large(None);
        assert_eq!(
            (i.large_waiting(), i.large.capacity()),
            (0, 0),
            "nothing held once none waits"
        );
    }

    #[test]
    fn marks_keep_the_newest_eight_and_never_reload_anything() {
        let mut i = Inbox::default();
        for n in 0..20 {
            i.mark(f(&format!("typing {n}")));
        }
        let out = i.drain();
        assert_eq!(out.len(), MARKS);
        assert_eq!(&*out[0], "typing 12", "the oldest were dropped");
        assert!(out.iter().all(|x| !x.contains("reload")));
        assert!(i.is_empty());
    }

    #[test]
    fn a_summary_replaces_the_one_that_waits_and_an_overflow_reloads_that_topic_alone() {
        let mut i = Inbox::default();
        assert_eq!(i.topic(Slot::State(CHATS), f("chats state")), None);
        assert_eq!(i.topic(Slot::Summary("cv_a".into()), f("a 1")), None);
        assert_eq!(i.topic(Slot::Summary("cv_a".into()), f("a 2")), None);
        assert_eq!(i.topic(Slot::Count, f("count 1")), None);
        assert_eq!(i.topic(Slot::Count, f("count 2")), None);
        let out = i.drain();
        assert_eq!(
            out.iter().map(|x| x.to_string()).collect::<Vec<_>>(),
            ["chats state", "a 2", "count 2"],
            "the newest of each, where the first stood"
        );
        // A summary after a later state is not folded into one before it.
        i.topic(Slot::Summary("cv_a".into()), f("a 3"));
        i.topic(Slot::State(CHATS), f("chats again"));
        i.topic(Slot::Summary("cv_a".into()), f("a 4"));
        assert_eq!(i.drain().len(), 3);
        // Beyond eight: the topic of the oldest is dropped whole and loads
        // again; the other stays.
        i.topic(Slot::Count, f("count"));
        for n in 0..TOPIC_FRAMES {
            let r = i.topic(Slot::Summary(format!("cv_{n}")), f(&format!("s {n}")));
            if n + 1 < TOPIC_FRAMES {
                assert_eq!(r, None);
            } else {
                assert_eq!(r, Some(COUNT), "the count was the oldest");
            }
        }
        let out = i.drain();
        assert_eq!(out.len(), TOPIC_FRAMES + 1);
        assert!(out.iter().all(|x| !x.starts_with("count")));
        assert_eq!(
            &*out[TOPIC_FRAMES],
            json!({ "type": "reload", "topic": "chat_count" }).to_string()
        );
    }

    #[test]
    fn alerts_keep_the_newest_and_go_after_the_topics_before_the_marks() {
        let mut i = Inbox::default();
        i.mark(f("mark"));
        for n in 0..ALERTS + 3 {
            i.alert(f(&format!("alert {n}")));
        }
        i.topic(Slot::Count, f("count"));
        let out = i.drain();
        assert_eq!(out.len(), 1 + ALERTS + 1);
        assert_eq!(&*out[0], "count");
        assert_eq!(&*out[1], "alert 3");
        assert_eq!(out.last().map(|x| x.to_string()), Some("mark".to_owned()));
        // What waits of a topic let go of is dropped.
        i.topic(Slot::Summary("cv_a".into()), f("a"));
        i.forget(CHATS);
        assert!(i.is_empty());
    }
}
