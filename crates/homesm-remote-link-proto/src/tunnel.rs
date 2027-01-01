//! The tunnel's control messages (`contracts/schemas/tunnel.schema.json`):
//! eight messages, each one line of JSON of at most 64 KiB, and the proof
//! each end gives of its pair's post-quantum half.
//!
//! The tunnel's TLS proves each end's P-384 half: each presents a
//! self-signed certificate of it. The control stream then starts with
//! `hello` (home: its pair and its proof), `proof` (relay: its pair and its
//! proof) or `refused`, `token` (home: the licence token, only once the
//! relay's proof verified), and `welcome` or `refused`. A proof is an
//! ML-DSA-65 signature over a statement that names the sender's role, both
//! ends' thumbprints and a value that belongs to this one TLS connection
//! (its exporter value, RFC 8446, section 7.5): an attacker in the middle
//! has another connection on each side, and a proof made for one does not
//! fit the other ([`proof_statement`]).
//!
//! Decoding is strict: a line with a field or a value its version of the
//! messages does not have is refused, as is a number out of its range.
//! [`decode`] accepts exactly what the schema does, lengths counted in
//! characters as the schema counts them. After `welcome` both ends have
//! agreed on that version. `hello` and `refused` are read before, or when no
//! version is agreed at all, so they keep the shape of version 1 in every
//! version: a relay of any version reads a home's `hello`, and a home of any
//! version reads the `refused` that tells it why.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};

use crate::key::{EcPublicKey, KeyError, PAIR_ML, PublicPair, SigningPair, Thumbprint};
use crate::licence::Token as LicenceToken;
use crate::text::{b64url, from_b64url, is_b64url_text};

/// The ALPN protocol a home offers when it opens a tunnel.
pub const ALPN: &[u8] = b"homesm-tunnel/1";
/// The versions of the control messages this crate speaks.
pub const VERSIONS: &[u16] = &[1];
/// The port relays listen on, for homes and visitors alike.
pub const PORT: u16 = 443;
/// The most bytes of one message, its line feed included: 64 KiB.
pub const MAX_LINE: usize = 64 * 1024;
/// The first line of a proof's statement.
pub const PROOF_DOMAIN: &str = "homesm-tunnel-proof-v1";
/// The label of the TLS exporter value a proof is bound to.
pub const EXPORTER_LABEL: &[u8] = b"EXPORTER-homesm-tunnel-proof-v1";
/// Bytes of the exporter value; its context is empty.
pub const EXPORTER_LEN: usize = 32;
/// Characters of a proof: an ML-DSA-65 signature in base64url.
pub const PROOF_TEXT_LEN: usize = (PAIR_ML.signature_len() * 4).div_ceil(3);
/// The most versions a `hello` lists.
pub const MAX_VERSIONS: usize = 16;
/// The most relays a `refused` names.
pub const MAX_TRY: usize = 4;
/// The most characters of `hello.client`, `welcome.session` and `stream.remote`.
pub const MAX_LABEL_CHARS: usize = 64;
/// The most characters of a host name.
pub const MAX_HOST_CHARS: usize = 253;
/// The interval of keep-alive pings unless `welcome` says otherwise, in seconds.
pub const DEFAULT_KEEPALIVE_S: u32 = 30;
/// The shortest keep-alive interval a relay may ask for.
pub const MIN_KEEPALIVE_S: u32 = 10;
/// The longest keep-alive interval a relay may ask for.
pub const MAX_KEEPALIVE_S: u32 = 300;
/// The most visitor streams open on one tunnel unless `welcome` says otherwise.
pub const DEFAULT_MAX_STREAMS: u32 = 256;
/// The most visitor streams a relay may allow on one tunnel.
pub const MAX_STREAMS_LIMIT: u32 = 1024;
/// The longest a `goaway` gives open streams to finish, in seconds.
pub const MAX_WITHIN_S: u32 = 3600;
/// The longest a `refused` asks a home to stay away, in seconds.
pub const MAX_RETRY_AFTER_S: u32 = 86_400;
/// The first pause before a home connects again to a relay it lost, in
/// seconds; the pause doubles with every failure.
pub const RECONNECT_FIRST_S: u32 = 1;
/// The longest pause before a home connects again, in seconds.
pub const RECONNECT_MAX_S: u32 = 60;
/// New visitor connections a relay passes to one name in a minute; beyond
/// them it closes new ones until the minute is over.
pub const VISITOR_CONNECTIONS_PER_MINUTE: u32 = 120;
/// The share of the month's fair use at which a relay sends `fair_use_near`.
pub const FAIR_USE_NEAR_PERCENT: u32 = 80;
/// The rate a relay limits a tunnel to once the month's fair use is spent,
/// in bits per second, both ways together: 1 Mbit/s.
pub const FAIR_USE_RATE_BITS_PER_S: u64 = 1_000_000;
/// A relay sends `token_expires_soon` when the tunnel's token ends within
/// this many seconds and no renewed one has come: a day.
pub const TOKEN_EXPIRES_SOON_S: u64 = 24 * 3600;

/// Why a line was not accepted, or a message could not be written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TunnelError {
    /// More than 64 KiB with its line feed, or a message that would be longer.
    TooLong,
    /// More than one line where one message was expected.
    NotOneLine,
    /// Not JSON of one of the seven messages; the text says what was wrong.
    Shape(String),
    /// A value outside what the schema allows; the text names the field.
    Value(&'static str),
}

impl fmt::Display for TunnelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TunnelError::TooLong => f.write_str("a tunnel message of more than 64 KiB"),
            TunnelError::NotOneLine => f.write_str("a tunnel message is one line"),
            TunnelError::Shape(what) => write!(f, "not a tunnel message: {what}"),
            TunnelError::Value(field) => write!(f, "a tunnel message with a wrong {field}"),
        }
    }
}

impl std::error::Error for TunnelError {}

/// One control message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Message {
    Hello(Hello),
    Proof(Proof),
    Welcome(Welcome),
    Refused(Refused),
    Token(Token),
    Notice(Notice),
    Goaway(Goaway),
    Stream(Stream),
}

/// Home to relay, the first line of the control stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hello {
    /// Every version of these messages the home speaks.
    pub version: Vec<u16>,
    /// The program that opens the tunnel and its version, for the relay's log.
    pub client: String,
    /// The home's pair: its `ec` is the key of the certificate the home
    /// presented in TLS.
    pub key: PublicPair,
    /// The home's proof ([`prove`]).
    pub proof: String,
}

/// Relay to home, the answer to `hello` when the home's proof verified.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proof {
    /// The relay's pair: its `ec` is the key of the relay's certificate.
    pub key: PublicPair,
    /// The relay's proof.
    pub proof: String,
}

/// Relay to home: the tunnel is open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Welcome {
    /// The version both ends speak from here on.
    pub version: u16,
    /// The relay's host name.
    pub relay: String,
    /// The relay's name for this tunnel, for both ends' logs.
    pub session: String,
    /// The interval of keep-alive pings, in seconds.
    pub keepalive_s: u32,
    /// The most visitor streams the relay opens on this tunnel at one time.
    pub max_streams: u32,
}

/// Relay to home: the tunnel is not opened, or is closed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Refused {
    pub reason: RefusedReason,
    /// Not before this many seconds.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub retry_after_s: Option<u32>,
    /// Other relays of the home's group to use meanwhile, by host.
    #[serde(
        rename = "try",
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub try_relays: Option<Vec<String>>,
}

/// Why a relay refuses or closes a tunnel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefusedReason {
    /// The relay speaks none of the versions `hello` lists.
    Version,
    /// The token's signature, issuer, shape or key is not accepted.
    TokenInvalid,
    /// The token's time has passed.
    TokenExpired,
    /// The token's `hub_key` is not the thumbprint of the pair the home proved.
    KeyMismatch,
    /// A proof that does not verify, or a `key` whose `ec` is not the key of
    /// the certificate presented in TLS.
    ProofInvalid,
    /// The licence does not give remote access.
    LicenceEnded,
    /// Another tunnel for the same name opened on this relay.
    Replaced,
    /// The relay takes no more tunnels now.
    Overloaded,
}

/// Home to relay: the licence token. The first opens the tunnel; later
/// ones renew it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Token {
    pub token: LicenceToken,
}

/// Relay to home: something the people of the home should be told.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Notice {
    pub kind: NoticeKind,
    /// Traffic counted for the home this calendar month.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub used_bytes: Option<u64>,
    /// The token's fair use.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub limit_bytes: Option<u64>,
}

/// What a notice is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeKind {
    /// 80 % of the month's fair use is spent.
    FairUseNear,
    /// All of it: the tunnel is limited to 1 Mbit/s until the month ends.
    FairUseReached,
    /// No renewed token has come and the current one ends within a day.
    TokenExpiresSoon,
    /// The relay will stop speaking this version of the messages.
    ClientOutdated,
}

/// Relay to home: the relay is going down.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Goaway {
    pub reason: GoawayReason,
    /// The relay to open a tunnel to in this one's place, by host.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub reconnect_to: Option<String>,
    /// How long streams open on this tunnel have to finish, in seconds.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub within_s: Option<u32>,
}

/// Why a relay sends a home away.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoawayReason {
    Maintenance,
    Rebalance,
}

/// Relay to home, the first line of each forwarded connection. The bytes
/// after its line feed are the visitor's, from the first, unread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stream {
    /// The visitor's address and port.
    pub remote: String,
    /// The name the visitor asked for.
    pub sni: String,
}

/// A field that is left out when it has no value, and is never `null`.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

impl Message {
    /// The message's `type`.
    pub fn kind(&self) -> &'static str {
        match self {
            Message::Hello(_) => "hello",
            Message::Proof(_) => "proof",
            Message::Welcome(_) => "welcome",
            Message::Refused(_) => "refused",
            Message::Token(_) => "token",
            Message::Notice(_) => "notice",
            Message::Goaway(_) => "goaway",
            Message::Stream(_) => "stream",
        }
    }

    /// Checks the lengths, ranges and patterns of the schema that the types
    /// do not hold by themselves.
    pub fn check(&self) -> Result<(), TunnelError> {
        let bad = TunnelError::Value;
        match self {
            Message::Hello(m) => {
                let versions = &m.version;
                if versions.is_empty()
                    || versions.len() > MAX_VERSIONS
                    || versions.contains(&0)
                    || versions
                        .iter()
                        .enumerate()
                        .any(|(i, v)| versions.iter().skip(i + 1).any(|w| w == v))
                {
                    return Err(bad("version"));
                }
                if chars(&m.client) > MAX_LABEL_CHARS {
                    return Err(bad("client"));
                }
                if !is_proof_text(&m.proof) {
                    return Err(bad("proof"));
                }
            }
            Message::Proof(m) => {
                if !is_proof_text(&m.proof) {
                    return Err(bad("proof"));
                }
            }
            Message::Welcome(m) => {
                if m.version == 0 {
                    return Err(bad("version"));
                }
                if !is_host_text(&m.relay) {
                    return Err(bad("relay"));
                }
                if !(1..=MAX_LABEL_CHARS).contains(&chars(&m.session)) {
                    return Err(bad("session"));
                }
                if !(MIN_KEEPALIVE_S..=MAX_KEEPALIVE_S).contains(&m.keepalive_s) {
                    return Err(bad("keepalive_s"));
                }
                if !(1..=MAX_STREAMS_LIMIT).contains(&m.max_streams) {
                    return Err(bad("max_streams"));
                }
            }
            Message::Refused(m) => {
                if m.retry_after_s.is_some_and(|s| s > MAX_RETRY_AFTER_S) {
                    return Err(bad("retry_after_s"));
                }
                if m.try_relays
                    .as_ref()
                    .is_some_and(|t| t.len() > MAX_TRY || !t.iter().all(|h| is_host_text(h)))
                {
                    return Err(bad("try"));
                }
            }
            Message::Token(m) => {
                if !crate::licence::is_token(&m.token) {
                    return Err(bad("token"));
                }
            }
            Message::Notice(_) => {}
            Message::Goaway(m) => {
                if m.reconnect_to.as_ref().is_some_and(|h| !is_host_text(h)) {
                    return Err(bad("reconnect_to"));
                }
                if m.within_s.is_some_and(|s| s > MAX_WITHIN_S) {
                    return Err(bad("within_s"));
                }
            }
            Message::Stream(m) => {
                if !(1..=MAX_LABEL_CHARS).contains(&chars(&m.remote)) {
                    return Err(bad("remote"));
                }
                if !is_host_text(&m.sni) {
                    return Err(bad("sni"));
                }
            }
        }
        Ok(())
    }
}

/// A text's length as JSON Schema counts it: in characters, not bytes.
fn chars(text: &str) -> usize {
    text.chars().count()
}

/// The schema's `host`: 1 to 253 characters.
fn is_host_text(text: &str) -> bool {
    (1..=MAX_HOST_CHARS).contains(&chars(text))
}

/// A proof's text: an ML-DSA-65 signature in base64url without padding.
fn is_proof_text(text: &str) -> bool {
    text.len() == PROOF_TEXT_LEN && is_b64url_text(text)
}

/// The sender of a proof.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Home,
    Relay,
}

impl Role {
    pub const fn as_str(self) -> &'static str {
        match self {
            Role::Home => "home",
            Role::Relay => "relay",
        }
    }
}

/// What a proof signs: `homesm-tunnel-proof-v1`, a line feed; the sender's
/// role, `home` or `relay`, a line feed; the home's thumbprint, a line feed;
/// the relay's thumbprint, a line feed; the 64 lower-case hexadecimal
/// characters of this TLS connection's exporter value for the label
/// [`EXPORTER_LABEL`] with an empty context, a line feed.
pub fn proof_statement(
    role: Role,
    home: &Thumbprint,
    relay: &Thumbprint,
    exporter: &[u8; EXPORTER_LEN],
) -> Vec<u8> {
    let mut text = format!("{PROOF_DOMAIN}\n{}\n{home}\n{relay}\n", role.as_str());
    for byte in exporter {
        text.push_str(&format!("{byte:02x}"));
    }
    text.push('\n');
    text.into_bytes()
}

/// The proof `pair` gives as `role` on the connection whose exporter value
/// is `exporter`: its ML-DSA-65 signature of the statement, in base64url.
pub fn prove(
    pair: &SigningPair,
    role: Role,
    home: &Thumbprint,
    relay: &Thumbprint,
    exporter: &[u8; EXPORTER_LEN],
) -> Result<String, KeyError> {
    let signature = pair.ml().sign(&proof_statement(role, home, relay, exporter))?;
    Ok(b64url(&signature))
}

/// What each end checks of the other's proof: the `ec` of the pair it sent
/// is `presented`, the key of the certificate it presented in TLS; and its
/// proof verifies, by its ML-DSA-65 half, over the statement for its role,
/// both thumbprints and this connection's exporter value. Then the caller
/// checks what it checks on the thumbprint: the home, that the relay's is
/// the one its list names; the relay, that the token is for the home's.
pub fn check_proof(
    key: &PublicPair,
    presented: &EcPublicKey,
    proof: &str,
    role: Role,
    home: &Thumbprint,
    relay: &Thumbprint,
    exporter: &[u8; EXPORTER_LEN],
) -> Result<(), RefusedReason> {
    if key.ec() != presented {
        return Err(RefusedReason::ProofInvalid);
    }
    let signature = from_b64url(proof).ok_or(RefusedReason::ProofInvalid)?;
    key.ml()
        .verify(&proof_statement(role, home, relay, exporter), &signature)
        .map_err(|_| RefusedReason::ProofInvalid)
}

/// Reads one message from one line, with or without its line feed. The
/// 64 KiB count the line feed either way: a line that came without it may
/// be one byte shorter.
pub fn decode(line: &[u8]) -> Result<Message, TunnelError> {
    let text = line.strip_suffix(b"\n").unwrap_or(line);
    if text.len() >= MAX_LINE {
        return Err(TunnelError::TooLong);
    }
    if text.contains(&b'\n') {
        return Err(TunnelError::NotOneLine);
    }
    // A message is a JSON object; the same fields as a list are not one.
    if text.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
        return Err(TunnelError::Shape("not a JSON object".into()));
    }
    let message: Message = serde_json::from_slice(text).map_err(|e| TunnelError::Shape(e.to_string()))?;
    message.check()?;
    Ok(message)
}

/// Writes one message as one line, line feed included, after checking it.
pub fn encode(message: &Message) -> Result<Vec<u8>, TunnelError> {
    message.check()?;
    let mut line = serde_json::to_vec(message).map_err(|e| TunnelError::Shape(e.to_string()))?;
    line.push(b'\n');
    if line.len() > MAX_LINE {
        return Err(TunnelError::TooLong);
    }
    Ok(line)
}

/// Takes the first message from bytes as they arrive on a stream. `Ok(None)`
/// when its line feed has not come yet; otherwise the message and how many
/// bytes it took, so that what follows a `stream` line is left untouched. A
/// caller therefore never holds more than 64 KiB for a line.
pub fn take_line(buffer: &[u8]) -> Result<Option<(Message, usize)>, TunnelError> {
    let window = buffer.get(..MAX_LINE).unwrap_or(buffer);
    match window.iter().position(|b| *b == b'\n') {
        Some(at) => Ok(Some((decode(&window[..=at])?, at + 1))),
        None if buffer.len() >= MAX_LINE => Err(TunnelError::TooLong),
        None => Ok(None),
    }
}

/// The version a relay answers a `hello` with: the highest of the home's
/// that the relay speaks too. `None` when there is none, and the relay
/// refuses with `version`.
pub fn choose_version(offered: &[u16], spoken: &[u16]) -> Option<u16> {
    offered.iter().copied().filter(|v| spoken.contains(v)).max()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::key::tests::pair;
    use serde_json::{Value, json};

    fn token() -> Value {
        json!({ "payload": "eyJhIjoxfQ", "signatures": [
            { "protected": "eyJhbGciOiJFUzM4NCJ9", "signature": "c2ln" },
            { "protected": "eyJhbGciOiJNTC1EU0EtODcifQ", "signature": "c2ln" } ] })
    }

    fn key() -> Value {
        serde_json::to_value(pair(1).public()).unwrap()
    }

    fn proof() -> String {
        "A".repeat(PROOF_TEXT_LEN)
    }

    fn hello(client: &str) -> Value {
        json!({ "type": "hello", "version": [1], "client": client, "key": key(), "proof": proof() })
    }

    fn every_message() -> Vec<Value> {
        vec![
            hello("homesm 0.5.0"),
            json!({ "type": "proof", "key": key(), "proof": proof() }),
            json!({ "type": "welcome", "version": 1, "relay": "a.eu1.relay.brand.example", "session": "s_1", "keepalive_s": 30, "max_streams": 256 }),
            json!({ "type": "refused", "reason": "overloaded", "retry_after_s": 30, "try": ["b.eu1.relay.brand.example"] }),
            json!({ "type": "refused", "reason": "proof_invalid" }),
            json!({ "type": "token", "token": token() }),
            json!({ "type": "notice", "kind": "fair_use_near", "used_bytes": 40_000_000_000u64, "limit_bytes": 50_000_000_000u64 }),
            json!({ "type": "notice", "kind": "client_outdated" }),
            json!({ "type": "goaway", "reason": "maintenance", "reconnect_to": "b.eu1.relay.brand.example", "within_s": 300 }),
            json!({ "type": "goaway", "reason": "rebalance" }),
            json!({ "type": "stream", "remote": "203.0.113.45:51822", "sni": "k7f2q9.mybrand.example" }),
        ]
    }

    fn line(value: &Value) -> Vec<u8> {
        let mut line = serde_json::to_vec(value).unwrap();
        line.push(b'\n');
        line
    }

    #[test]
    fn every_message_round_trips() {
        let mut kinds = std::collections::BTreeSet::new();
        for value in every_message() {
            let message = decode(&line(&value)).unwrap_or_else(|e| panic!("{value}: {e}"));
            kinds.insert(message.kind());
            assert_eq!(value["type"], message.kind());
            let written = encode(&message).unwrap();
            assert_eq!(written.iter().filter(|b| **b == b'\n').count(), 1);
            assert_eq!(serde_json::from_slice::<Value>(&written).unwrap(), value);
            assert_eq!(decode(&written[..written.len() - 1]).unwrap(), message);
        }
        assert_eq!(kinds.len(), 8);
    }

    #[test]
    fn an_unknown_field_is_refused_in_every_message() {
        for mut value in every_message() {
            value["extra"] = json!(1);
            assert!(
                matches!(decode(&line(&value)), Err(TunnelError::Shape(what)) if what.contains("extra")),
                "{value}"
            );
        }
        // Nor in the pair or the token a message carries.
        let mut value = hello("c");
        value["key"]["kty"] = json!("EC");
        assert!(matches!(decode(&line(&value)), Err(TunnelError::Shape(_))));
        let mut value = json!({ "type": "token", "token": token() });
        value["token"]["header"] = json!({});
        assert!(matches!(decode(&line(&value)), Err(TunnelError::Shape(_))));
    }

    #[test]
    fn a_missing_field_is_refused_in_every_message() {
        for value in every_message() {
            let fields: Vec<String> = value.as_object().unwrap().keys().cloned().collect();
            for field in fields {
                if matches!(
                    field.as_str(),
                    "retry_after_s" | "try" | "used_bytes" | "limit_bytes" | "reconnect_to" | "within_s"
                ) {
                    continue;
                }
                let mut less = value.clone();
                less.as_object_mut().unwrap().remove(&field);
                assert!(
                    matches!(decode(&line(&less)), Err(TunnelError::Shape(_))),
                    "{value} without {field}"
                );
            }
        }
        // A pair with one half.
        for half in ["ec", "ml"] {
            let mut value = hello("c");
            value["key"].as_object_mut().unwrap().remove(half);
            assert!(
                matches!(decode(&line(&value)), Err(TunnelError::Shape(_))),
                "{half}"
            );
        }
    }

    #[test]
    fn values_out_of_range_are_refused() {
        let with = |change: &dyn Fn(&mut Value)| {
            let mut value = hello("c");
            change(&mut value);
            value
        };
        let cases: Vec<(Value, &str)> = vec![
            (with(&|v| v["version"] = json!([])), "version"),
            (with(&|v| v["version"] = json!([0])), "version"),
            (with(&|v| v["version"] = json!([1, 1])), "version"),
            (
                with(&|v| v["version"] = json!((1..=17).collect::<Vec<u16>>())),
                "version",
            ),
            (with(&|v| v["client"] = json!("c".repeat(65))), "client"),
            (
                with(&|v| v["proof"] = json!("A".repeat(PROOF_TEXT_LEN - 1))),
                "proof",
            ),
            (
                with(&|v| v["proof"] = json!(format!("{}=", "A".repeat(PROOF_TEXT_LEN - 1)))),
                "proof",
            ),
            (
                json!({ "type": "proof", "key": key(), "proof": "short" }),
                "proof",
            ),
            (
                json!({ "type": "welcome", "version": 0, "relay": "r", "session": "s", "keepalive_s": 30, "max_streams": 256 }),
                "version",
            ),
            (
                json!({ "type": "welcome", "version": 1, "relay": "r", "session": "s", "keepalive_s": 9, "max_streams": 256 }),
                "keepalive_s",
            ),
            (
                json!({ "type": "welcome", "version": 1, "relay": "r", "session": "s", "keepalive_s": 30, "max_streams": 1025 }),
                "max_streams",
            ),
            (
                json!({ "type": "refused", "reason": "overloaded", "retry_after_s": 86_401 }),
                "retry_after_s",
            ),
            (
                json!({ "type": "refused", "reason": "overloaded", "try": ["a", "b", "c", "d", "e"] }),
                "try",
            ),
            (
                json!({ "type": "token", "token": { "payload": "a", "signatures": [ { "protected": "a", "signature": "b" } ] } }),
                "token",
            ),
            (
                json!({ "type": "token", "token": { "payload": "a+", "signatures": [ { "protected": "a", "signature": "b" }, { "protected": "a", "signature": "b" } ] } }),
                "token",
            ),
            (
                json!({ "type": "goaway", "reason": "maintenance", "within_s": 3601 }),
                "within_s",
            ),
            (
                json!({ "type": "stream", "remote": "", "sni": "k7f2q9.mybrand.example" }),
                "remote",
            ),
            (
                json!({ "type": "stream", "remote": "203.0.113.45:51822", "sni": "s".repeat(254) }),
                "sni",
            ),
        ];
        for (value, field) in cases {
            assert_eq!(decode(&line(&value)), Err(TunnelError::Value(field)), "{value}");
        }
        // A token as a string, the form of an earlier version: no such message.
        let compact = json!({ "type": "token", "token": "a.b.c" });
        assert!(matches!(decode(&line(&compact)), Err(TunnelError::Shape(_))));
        for value in [
            json!({ "type": "welcome", "version": 1.5, "relay": "r", "session": "s", "keepalive_s": 30, "max_streams": 256 }),
            with(&|v| v["version"] = json!([70_000])),
            json!({ "type": "notice", "kind": "fair_use_near", "used_bytes": -1 }),
            json!({ "type": "refused", "reason": "tired" }),
            json!({ "type": "ping" }),
            json!([1, 2, 3]),
        ] {
            assert!(
                matches!(decode(&line(&value)), Err(TunnelError::Shape(_))),
                "{value}"
            );
        }
    }

    #[test]
    fn the_64_kib_limit() {
        let frame = |sni_len: usize| {
            let mut line = format!(
                r#"{{"type":"stream","remote":"r","sni":"{}"}}"#,
                "s".repeat(sni_len)
            )
            .into_bytes();
            line.push(b'\n');
            line
        };
        let overhead = frame(0).len();
        assert_eq!(
            decode(&frame(MAX_LINE - overhead)),
            Err(TunnelError::Value("sni"))
        );
        assert_eq!(decode(&frame(MAX_LINE - overhead + 1)), Err(TunnelError::TooLong));
        let mut bare = frame(MAX_LINE - overhead + 1);
        bare.pop();
        assert_eq!(bare.len(), MAX_LINE);
        assert_eq!(decode(&bare), Err(TunnelError::TooLong));
        assert_eq!(
            decode(b"{\"type\":\"notice\",\n\"kind\":\"client_outdated\"}\n"),
            Err(TunnelError::NotOneLine)
        );
        // The largest hello and the largest token fit with room to spare.
        let hello: Message = serde_json::from_value(hello(&"c".repeat(MAX_LABEL_CHARS))).unwrap();
        assert!(encode(&hello).unwrap().len() < MAX_LINE / 4);
        let token = crate::jws::Jws {
            payload: "a".repeat(crate::jws::MAX_LEN - 7000),
            signatures: vec![
                crate::jws::Signature {
                    protected: "a".repeat(100),
                    signature: "a".repeat(128),
                },
                crate::jws::Signature {
                    protected: "a".repeat(100),
                    signature: "a".repeat(6170),
                },
            ],
        };
        assert!(token.written_len() <= crate::jws::MAX_LEN);
        let line = encode(&Message::Token(Token { token })).unwrap();
        assert!(line.len() <= MAX_LINE);
    }

    #[test]
    fn lines_are_taken_from_a_stream_as_they_arrive() {
        let first = line(
            &json!({ "type": "stream", "remote": "203.0.113.45:51822", "sni": "k7f2q9.mybrand.example" }),
        );
        let mut buffer = first.clone();
        buffer.extend_from_slice(b"\x16\x03\x01\x02\x00the visitor's bytes\nmore");
        for cut in 0..first.len() {
            assert_eq!(take_line(&buffer[..cut]), Ok(None), "{cut}");
        }
        let (message, taken) = take_line(&buffer).unwrap().unwrap();
        assert_eq!(message.kind(), "stream");
        assert_eq!(taken, first.len());
        assert_eq!(take_line(&vec![b' '; MAX_LINE - 1]), Ok(None));
        assert_eq!(take_line(&vec![b' '; MAX_LINE]), Err(TunnelError::TooLong));
    }

    #[test]
    fn the_relay_picks_the_highest_version_both_speak() {
        assert_eq!(choose_version(&[1], VERSIONS), Some(1));
        assert_eq!(choose_version(&[1, 2, 3], &[1, 2]), Some(2));
        assert_eq!(choose_version(&[2, 3], VERSIONS), None);
    }

    const EXPORTER: [u8; EXPORTER_LEN] = [0xab; EXPORTER_LEN];

    #[test]
    fn the_proof_statement_is_as_the_contract_says() {
        let home = pair(1).thumbprint();
        let relay = pair(2).thumbprint();
        let statement = proof_statement(Role::Home, &home, &relay, &EXPORTER);
        let want = format!(
            "homesm-tunnel-proof-v1\nhome\n{home}\n{relay}\n{}\n",
            "ab".repeat(32)
        );
        assert_eq!(statement, want.as_bytes());
        let statement = proof_statement(Role::Relay, &home, &relay, &[0x01; 32]);
        assert!(statement.starts_with(b"homesm-tunnel-proof-v1\nrelay\n"));
        assert!(statement.ends_with(format!("{}\n", "01".repeat(32)).as_bytes()));
    }

    #[test]
    fn a_proof_verifies_only_where_it_was_made() {
        let (home, relay) = (pair(1), pair(2));
        let (h, r) = (home.thumbprint(), relay.thumbprint());
        let proof = prove(&home, Role::Home, &h, &r, &EXPORTER).unwrap();
        assert_eq!(proof.len(), PROOF_TEXT_LEN);
        let check = |key: &PublicPair,
                     presented: &EcPublicKey,
                     proof: &str,
                     role,
                     h: &Thumbprint,
                     r: &Thumbprint,
                     x: &[u8; 32]| { check_proof(key, presented, proof, role, h, r, x) };
        let ec = home.public().ec();
        check(home.public(), ec, &proof, Role::Home, &h, &r, &EXPORTER).unwrap();
        let invalid = Err(RefusedReason::ProofInvalid);
        // A proof replayed on another connection: another exporter value.
        assert_eq!(
            check(home.public(), ec, &proof, Role::Home, &h, &r, &[0xac; 32]),
            invalid
        );
        // The other role's proof: a relay's taken for a home's.
        assert_eq!(
            check(home.public(), ec, &proof, Role::Relay, &h, &r, &EXPORTER),
            invalid
        );
        // Made for another relay, or another home.
        let other = pair(3).thumbprint();
        assert_eq!(
            check(home.public(), ec, &proof, Role::Home, &h, &other, &EXPORTER),
            invalid
        );
        assert_eq!(
            check(home.public(), ec, &proof, Role::Home, &other, &r, &EXPORTER),
            invalid
        );
        // A pair whose `ec` is not the certificate's.
        assert_eq!(
            check(
                home.public(),
                relay.public().ec(),
                &proof,
                Role::Home,
                &h,
                &r,
                &EXPORTER
            ),
            invalid
        );
        // Halves from two pairs: the certificate's P-384 half with another
        // pair's ML-DSA half, which signed the proof.
        let mixed = PublicPair::new(home.public().ec().clone(), relay.public().ml().clone()).unwrap();
        let by_other = prove(&relay, Role::Home, &mixed.thumbprint(), &r, &EXPORTER).unwrap();
        check(
            &mixed,
            ec,
            &by_other,
            Role::Home,
            &mixed.thumbprint(),
            &r,
            &EXPORTER,
        )
        .unwrap();
        // ... is a pair of its own, whose thumbprint is not the home's: the
        // relay refuses it on the token (`key_mismatch`), the home on its list.
        assert_ne!(mixed.thumbprint(), h);
        // The right pair with a proof by its other half's partner.
        assert_eq!(
            check(home.public(), ec, &by_other, Role::Home, &h, &r, &EXPORTER),
            invalid
        );
        // A proof with one bit changed, or that is no base64url.
        let mut bytes = from_b64url(&proof).unwrap();
        bytes[0] ^= 1;
        assert_eq!(
            check(home.public(), ec, &b64url(&bytes), Role::Home, &h, &r, &EXPORTER),
            invalid
        );
        assert_eq!(
            check(home.public(), ec, "!!", Role::Home, &h, &r, &EXPORTER),
            invalid
        );
    }
}
