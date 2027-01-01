//! A published message, stored once: one allocation holds its topic, its
//! forwarded MQTT 5 properties and its payload, shared by every queue that
//! holds it and by the retained store.

use std::borrow::Borrow;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use homesm_mqtt::QoS;
use tokio::time::Instant;

use crate::state::SessionId;

pub(crate) struct Message {
    /// topic | forwarded properties | payload.
    data: Box<[u8]>,
    topic_len: u16,
    forwarded_len: u32,
    pub qos: QoS,
    pub retain: bool,
    /// The session that published it, for MQTT 5's no-local; none for a will
    /// whose session is gone, or a message read back from the store.
    pub from: Option<SessionId>,
    pub expires: Option<Instant>,
}

impl Message {
    pub(crate) fn new(
        topic: &str,
        forwarded: &[u8],
        payload: &[u8],
        qos: QoS,
        retain: bool,
        from: Option<SessionId>,
        expires: Option<Instant>,
    ) -> Option<Message> {
        let topic_len = u16::try_from(topic.len()).ok()?;
        let forwarded_len = u32::try_from(forwarded.len()).ok()?;
        let mut data = Vec::with_capacity(topic.len() + forwarded.len() + payload.len());
        data.extend_from_slice(topic.as_bytes());
        data.extend_from_slice(forwarded);
        data.extend_from_slice(payload);
        Some(Message {
            data: data.into_boxed_slice(),
            topic_len,
            forwarded_len,
            qos,
            retain,
            from,
            expires,
        })
    }

    pub(crate) fn topic(&self) -> &str {
        let raw = self.data.get(..usize::from(self.topic_len)).unwrap_or_default();
        // Built from a `&str`, so this never fails.
        std::str::from_utf8(raw).unwrap_or_default()
    }

    pub(crate) fn forwarded(&self) -> &[u8] {
        let start = usize::from(self.topic_len);
        self.data
            .get(start..start + self.forwarded_len as usize)
            .unwrap_or_default()
    }

    pub(crate) fn payload(&self) -> &[u8] {
        let start = usize::from(self.topic_len) + self.forwarded_len as usize;
        self.data.get(start..).unwrap_or_default()
    }

    /// The bytes it counts against a queue's and the retained store's limits.
    pub(crate) fn size(&self) -> usize {
        self.data.len()
    }

    /// Whether the store would keep the same for both: the same topic,
    /// payload, properties and QoS. Never for one that expires, whose time
    /// begins again.
    pub(crate) fn keeps_the_same(&self, other: &Message) -> bool {
        self.expires.is_none()
            && other.expires.is_none()
            && self.qos == other.qos
            && self.topic_len == other.topic_len
            && self.forwarded_len == other.forwarded_len
            && self.data == other.data
    }

    /// Seconds left before it expires (at least 1), `None` when it never does,
    /// `Some(0)` when it has.
    pub(crate) fn remaining(&self, now: Instant) -> Option<u32> {
        let at = self.expires?;
        let left = at.saturating_duration_since(now);
        if left.is_zero() {
            return Some(0);
        }
        Some(u32::try_from(left.as_secs().max(1)).unwrap_or(u32::MAX))
    }
}

/// A retained message in the store, found by its topic.
#[derive(Clone)]
pub(crate) struct Retained(pub Rc<Message>);

impl PartialEq for Retained {
    fn eq(&self, other: &Self) -> bool {
        self.0.topic() == other.0.topic()
    }
}

impl Eq for Retained {}

impl Hash for Retained {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.topic().hash(state);
    }
}

impl Borrow<str> for Retained {
    fn borrow(&self) -> &str {
        self.0.topic()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn a_message_keeps_its_parts_apart() {
        let m = Message::new("a/b", &[1, 2], b"hello", QoS::AtLeastOnce, true, None, None).unwrap();
        assert_eq!(m.topic(), "a/b");
        assert_eq!(m.forwarded(), &[1, 2]);
        assert_eq!(m.payload(), b"hello");
        assert_eq!(m.size(), 10);
    }

    #[test]
    fn retained_messages_are_found_by_topic() {
        let mut set = HashSet::new();
        let m = Rc::new(Message::new("x/y", &[], b"1", QoS::AtMostOnce, true, None, None).unwrap());
        set.insert(Retained(m));
        assert!(set.contains("x/y"));
        assert!(!set.contains("x"));
    }
}
