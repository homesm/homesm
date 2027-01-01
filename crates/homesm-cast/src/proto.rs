//! The Cast channel's messages (CastV2). On the TLS connection each message
//! is a protobuf `CastMessage` after its length, four bytes, big-endian.
//! The messages this module sends and reads carry JSON text on one of the
//! namespaces below; binary payloads are skipped.

use prost::Message;
use serde_json::Value;

/// Opening and closing virtual connections: to the receiver, to an app.
pub const NS_CONNECTION: &str = "urn:x-cast:com.google.cast.tp.connection";
/// `PING` and `PONG`.
pub const NS_HEARTBEAT: &str = "urn:x-cast:com.google.cast.tp.heartbeat";
/// The receiver: its status, its volume, starting and stopping apps.
pub const NS_RECEIVER: &str = "urn:x-cast:com.google.cast.receiver";
/// An app's media session: what plays, and playback commands.
pub const NS_MEDIA: &str = "urn:x-cast:com.google.cast.media";
/// The receiver's own id on every device.
pub const RECEIVER: &str = "receiver-0";
/// This module's id as a sender.
pub const SENDER: &str = "sender-0";
/// The longest message kept, in bytes; a longer one is skipped unread.
pub const MAX_MESSAGE: usize = 64 * 1024;

const STRING: i32 = 0;

/// `CastMessage` as the Cast channel defines it (protocol buffers, version
/// 2 syntax): every field but the payloads is required, so the version and
/// the payload type are written even when they are 0.
#[derive(Clone, PartialEq, Message)]
pub struct CastMessage {
    /// 0: CASTV2_1_0.
    #[prost(int32, required, tag = "1")]
    pub protocol_version: i32,
    #[prost(string, required, tag = "2")]
    pub source_id: String,
    #[prost(string, required, tag = "3")]
    pub destination_id: String,
    #[prost(string, required, tag = "4")]
    pub namespace: String,
    /// 0: text (`payload_utf8`), 1: binary (`payload_binary`).
    #[prost(int32, required, tag = "5")]
    pub payload_type: i32,
    #[prost(string, optional, tag = "6")]
    pub payload_utf8: Option<String>,
    #[prost(bytes = "vec", optional, tag = "7")]
    pub payload_binary: Option<Vec<u8>>,
}

impl CastMessage {
    /// A text message with JSON from this module to `destination`.
    pub fn json(destination: &str, namespace: &str, payload: &Value) -> CastMessage {
        CastMessage {
            protocol_version: 0,
            source_id: SENDER.into(),
            destination_id: destination.into(),
            namespace: namespace.into(),
            payload_type: STRING,
            payload_utf8: Some(payload.to_string()),
            payload_binary: None,
        }
    }

    /// The message as it goes on the connection: its length, then itself.
    pub fn frame(&self) -> Vec<u8> {
        let len = self.encoded_len();
        let mut out = Vec::with_capacity(4 + len);
        out.extend((len as u32).to_be_bytes());
        // Writing into a Vec cannot run out of room.
        let _ = self.encode(&mut out);
        out
    }

    /// The JSON a text message carries; `None` for a binary one or text
    /// that is not a JSON object.
    pub fn payload(&self) -> Option<Value> {
        if self.payload_type != STRING {
            return None;
        }
        let v: Value = serde_json::from_str(self.payload_utf8.as_deref()?).ok()?;
        v.is_object().then_some(v)
    }
}

/// Collects what the connection delivers and cuts it into messages: kept
/// in memory up to one message of [`MAX_MESSAGE`]; a longer one is read
/// past and dropped, and so is one that is not a `CastMessage`.
#[derive(Debug, Default)]
pub struct Reader {
    buf: Vec<u8>,
    /// Bytes of a message too long to keep that are still to come.
    skip: usize,
    /// Messages dropped so far, for the log.
    pub dropped: u64,
}

/// What the buffer holds when it is idle; more is given back.
const IDLE_CAPACITY: usize = 4096;

impl Reader {
    /// Where the next bytes from the connection go.
    pub fn buffer(&mut self) -> &mut Vec<u8> {
        if self.buf.capacity() < IDLE_CAPACITY {
            self.buf.reserve(IDLE_CAPACITY - self.buf.len());
        }
        &mut self.buf
    }

    /// The next whole message, if one has arrived.
    pub fn take(&mut self) -> Option<CastMessage> {
        loop {
            if self.skip > 0 {
                let n = self.skip.min(self.buf.len());
                self.buf.drain(..n);
                self.skip -= n;
                if self.skip > 0 {
                    return None;
                }
            }
            let head: [u8; 4] = self.buf.get(..4)?.try_into().ok()?;
            let len = u32::from_be_bytes(head) as usize;
            if len > MAX_MESSAGE {
                self.buf.drain(..4);
                self.skip = len;
                self.dropped += 1;
                continue;
            }
            if self.buf.len() < 4 + len {
                return None;
            }
            let decoded = CastMessage::decode(&self.buf[4..4 + len]);
            self.buf.drain(..4 + len);
            if self.buf.is_empty() && self.buf.capacity() > 4 * IDLE_CAPACITY {
                self.buf = Vec::with_capacity(IDLE_CAPACITY);
            }
            match decoded {
                Ok(m) => return Some(m),
                Err(_) => self.dropped += 1,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;
    use serde_json::json;

    /// The bytes of a PING to the receiver, written out from the protocol
    /// buffers encoding: each field's number and wire type, then its value.
    fn ping_bytes() -> Vec<u8> {
        let mut m = vec![0x08, 0x00]; // 1: version 0 (varint)
        m.extend([0x12, 8]);
        m.extend(b"sender-0"); // 2: source
        m.extend([0x1a, 10]);
        m.extend(b"receiver-0"); // 3: destination
        m.extend([0x22, NS_HEARTBEAT.len() as u8]);
        m.extend(NS_HEARTBEAT.as_bytes()); // 4: namespace
        m.extend([0x28, 0x00]); // 5: text
        m.extend([0x32, 15]);
        m.extend(br#"{"type":"PING"}"#); // 6: the text
        let mut f = (m.len() as u32).to_be_bytes().to_vec();
        f.extend(m);
        f
    }

    #[test]
    fn a_message_is_framed_as_the_protocol_has_it() {
        let ping = CastMessage::json(RECEIVER, NS_HEARTBEAT, &json!({"type": "PING"}));
        assert_eq!(ping.frame(), ping_bytes());
    }

    #[test]
    fn messages_are_read_as_they_arrive() {
        let mut r = Reader::default();
        let one = ping_bytes();
        let two =
            CastMessage::json("web-5", NS_MEDIA, &json!({"type": "GET_STATUS", "requestId": 7})).frame();
        // A message split over two reads, and two in one.
        r.buffer().extend(&one[..10]);
        assert!(r.take().is_none());
        r.buffer().extend(&one[10..]);
        r.buffer().extend(&two);
        let a = r.take().unwrap();
        assert_eq!(a.namespace, NS_HEARTBEAT);
        assert_eq!(a.payload().unwrap()["type"], "PING");
        let b = r.take().unwrap();
        assert_eq!(b.destination_id, "web-5");
        assert_eq!(b.payload().unwrap()["requestId"], 7);
        assert!(r.take().is_none());
    }

    #[test]
    fn a_message_too_long_or_unreadable_is_skipped() {
        let mut r = Reader::default();
        let len = MAX_MESSAGE + 10;
        r.buffer().extend((len as u32).to_be_bytes());
        r.buffer().extend(vec![0u8; 3000]);
        assert!(r.take().is_none());
        r.buffer().extend(vec![0u8; len - 3000]);
        // Not a CastMessage: a field number 0.
        r.buffer().extend([0, 0, 0, 2, 0x00, 0x00]);
        r.buffer().extend(ping_bytes());
        assert_eq!(r.take().unwrap().payload().unwrap()["type"], "PING");
        assert_eq!(r.dropped, 2);
        assert!(r.buf.capacity() <= 4 * IDLE_CAPACITY, "the buffer is given back");
    }

    #[test]
    fn payloads_that_are_not_json_objects_are_none() {
        let mut m = CastMessage::json(RECEIVER, NS_RECEIVER, &json!({}));
        m.payload_utf8 = Some("[1]".into());
        assert!(m.payload().is_none());
        m.payload_utf8 = Some("{not json".into());
        assert!(m.payload().is_none());
        m.payload_type = 1;
        m.payload_utf8 = None;
        m.payload_binary = Some(vec![1, 2]);
        assert!(m.payload().is_none());
        // Fields a newer device adds are passed over.
        let mut bytes = m.encode_to_vec();
        bytes.extend([0x40, 0x05]); // 8: a varint
        assert_eq!(CastMessage::decode(bytes.as_slice()).unwrap(), m);
    }
}
