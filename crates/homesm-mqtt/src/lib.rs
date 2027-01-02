//! homesm-mqtt: the packets of MQTT 3.1.1 and MQTT 5, how they are read and
//! written, and the rules of topic names and filters.
//!
//! It is shared by HomeSM's broker, mqttsm, and HomeSM's MQTT clients, so the
//! protocol is in the program once (`docs/modules/mqttsm.md`).
//!
//! - **Reading** never copies: [`decode`] takes one whole packet (see
//!   [`frame_len`]) and returns a [`Packet`] whose strings and payloads borrow
//!   from it. Every rule of the encoding is checked, and a broken packet is an
//!   [`Error`], never a panic.
//! - **Writing** appends to a `Vec<u8>`: [`encode`] for any packet, and
//!   [`encode_publish`] for the one a broker writes most, whose forwarded
//!   properties are already encoded.
//! - **Topics**: [`topic`] validates names and filters, matches them and reads
//!   shared subscriptions.
//! - **A client** (feature `client`): [`client`], an MQTT 3.1.1 connection for
//!   HomeSM's modules, kept up by itself.

#[cfg(feature = "client")]
pub mod client;
mod packet;
mod properties;
pub mod topic;
mod wire;

pub use packet::{
    Ack, Auth, ConnAck, Connect, Disconnect, Packet, Publish, PublishOut, SubAck, SubOptions, Subscribe,
    SubscribeFilter, UnsubAck, Unsubscribe, Will, decode, encode, encode_publish, frame_len, publish_len,
};
pub use properties::{Properties, encode_forwardable};

/// mqttsm's control topic, on which HomeSM's own modules (on the machine's
/// socket) ask for accounts for the devices and bridges they add
/// (`docs/modules/mqttsm.md#accounts-for-devices`).
pub mod control {
    /// Requests: JSON with `request` (an id), `reply` (a topic under
    /// [`REPLY`]), `command` (`set_account`, `remove_account`) and its fields.
    pub const TOPIC: &str = "$CONTROL/mqttsm/v1";
    /// Answers go to the topic a request names under this prefix.
    pub const REPLY: &str = "$CONTROL/mqttsm/v1/response/";
}

/// The largest remaining length MQTT can express (268,435,455 bytes).
pub const MAX_REMAINING: u32 = 268_435_455;

/// The protocol version a connection speaks, from its CONNECT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Version {
    /// MQTT 3.1.1, protocol level 4.
    V311,
    /// MQTT 5, protocol level 5.
    V5,
}

impl Version {
    /// The protocol level written in CONNECT.
    pub fn level(self) -> u8 {
        match self {
            Version::V311 => 4,
            Version::V5 => 5,
        }
    }
}

/// A quality of service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum QoS {
    AtMostOnce = 0,
    AtLeastOnce = 1,
    ExactlyOnce = 2,
}

impl QoS {
    /// The QoS of its number, none for 3.
    pub fn from_u8(v: u8) -> Option<QoS> {
        match v {
            0 => Some(QoS::AtMostOnce),
            1 => Some(QoS::AtLeastOnce),
            2 => Some(QoS::ExactlyOnce),
            _ => None,
        }
    }
}

/// Why a packet could not be read or written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// It breaks the encoding: MQTT 5 reason 0x81 (Malformed Packet).
    Malformed(&'static str),
    /// It is well formed but breaks a rule of the protocol: reason 0x82 (Protocol Error).
    Protocol(&'static str),
    /// It is larger than the limit: reason 0x95 (Packet Too Large).
    TooLarge,
    /// A CONNECT for a protocol level that is not spoken (3 is MQTT 3.1): CONNACK
    /// return code 1, reason 0x84 (Unsupported Protocol Version).
    UnsupportedVersion(u8),
    /// A value that cannot be written: a string longer than 65,535 bytes, a packet
    /// longer than MQTT allows, a packet the version does not have.
    Encode(&'static str),
}

impl Error {
    /// The MQTT 5 reason code a DISCONNECT or CONNACK carries for it.
    pub fn reason(self) -> u8 {
        match self {
            Error::Malformed(_) | Error::Encode(_) => reason::MALFORMED_PACKET,
            Error::Protocol(_) => reason::PROTOCOL_ERROR,
            Error::TooLarge => reason::PACKET_TOO_LARGE,
            Error::UnsupportedVersion(_) => reason::UNSUPPORTED_PROTOCOL_VERSION,
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Malformed(why) => write!(f, "malformed packet: {why}"),
            Error::Protocol(why) => write!(f, "protocol error: {why}"),
            Error::TooLarge => f.write_str("packet too large"),
            Error::UnsupportedVersion(level) => write!(f, "unsupported protocol level {level}"),
            Error::Encode(why) => write!(f, "cannot encode: {why}"),
        }
    }
}

impl std::error::Error for Error {}

/// MQTT 5 reason codes, and the MQTT 3.1.1 return codes they replace where the
/// number is the same.
pub mod reason {
    pub const SUCCESS: u8 = 0x00;
    pub const GRANTED_QOS_1: u8 = 0x01;
    pub const GRANTED_QOS_2: u8 = 0x02;
    pub const DISCONNECT_WITH_WILL: u8 = 0x04;
    pub const NO_MATCHING_SUBSCRIBERS: u8 = 0x10;
    pub const NO_SUBSCRIPTION_EXISTED: u8 = 0x11;
    pub const UNSPECIFIED_ERROR: u8 = 0x80;
    pub const MALFORMED_PACKET: u8 = 0x81;
    pub const PROTOCOL_ERROR: u8 = 0x82;
    pub const IMPLEMENTATION_SPECIFIC_ERROR: u8 = 0x83;
    pub const UNSUPPORTED_PROTOCOL_VERSION: u8 = 0x84;
    pub const CLIENT_IDENTIFIER_NOT_VALID: u8 = 0x85;
    pub const BAD_USER_NAME_OR_PASSWORD: u8 = 0x86;
    pub const NOT_AUTHORIZED: u8 = 0x87;
    pub const SERVER_UNAVAILABLE: u8 = 0x88;
    pub const SERVER_BUSY: u8 = 0x89;
    pub const BANNED: u8 = 0x8A;
    pub const SERVER_SHUTTING_DOWN: u8 = 0x8B;
    pub const BAD_AUTHENTICATION_METHOD: u8 = 0x8C;
    pub const KEEP_ALIVE_TIMEOUT: u8 = 0x8D;
    pub const SESSION_TAKEN_OVER: u8 = 0x8E;
    pub const TOPIC_FILTER_INVALID: u8 = 0x8F;
    pub const TOPIC_NAME_INVALID: u8 = 0x90;
    pub const PACKET_IDENTIFIER_IN_USE: u8 = 0x91;
    pub const PACKET_IDENTIFIER_NOT_FOUND: u8 = 0x92;
    pub const RECEIVE_MAXIMUM_EXCEEDED: u8 = 0x93;
    pub const TOPIC_ALIAS_INVALID: u8 = 0x94;
    pub const PACKET_TOO_LARGE: u8 = 0x95;
    pub const MESSAGE_RATE_TOO_HIGH: u8 = 0x96;
    pub const QUOTA_EXCEEDED: u8 = 0x97;
    pub const ADMINISTRATIVE_ACTION: u8 = 0x98;
    pub const PAYLOAD_FORMAT_INVALID: u8 = 0x99;
    pub const RETAIN_NOT_SUPPORTED: u8 = 0x9A;
    pub const QOS_NOT_SUPPORTED: u8 = 0x9B;
    pub const USE_ANOTHER_SERVER: u8 = 0x9C;
    pub const SERVER_MOVED: u8 = 0x9D;
    pub const SHARED_SUBSCRIPTIONS_NOT_SUPPORTED: u8 = 0x9E;
    pub const CONNECTION_RATE_EXCEEDED: u8 = 0x9F;
    pub const MAXIMUM_CONNECT_TIME: u8 = 0xA0;
    pub const SUBSCRIPTION_IDENTIFIERS_NOT_SUPPORTED: u8 = 0xA1;
    pub const WILDCARD_SUBSCRIPTIONS_NOT_SUPPORTED: u8 = 0xA2;

    /// MQTT 3.1.1 CONNACK return codes.
    pub mod v311 {
        pub const ACCEPTED: u8 = 0;
        pub const UNACCEPTABLE_PROTOCOL_VERSION: u8 = 1;
        pub const IDENTIFIER_REJECTED: u8 = 2;
        pub const SERVER_UNAVAILABLE: u8 = 3;
        pub const BAD_USER_NAME_OR_PASSWORD: u8 = 4;
        pub const NOT_AUTHORIZED: u8 = 5;
        /// SUBACK's failure code.
        pub const SUBSCRIBE_FAILURE: u8 = 0x80;
    }
}
