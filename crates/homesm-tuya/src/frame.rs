//! The devices' own protocol on the home network, versions 3.3, 3.4 and
//! 3.5: frames, their encryption, and the session key of 3.4 and 3.5
//! (`docs/modules/tuya.md`, "At home").
//!
//! - **3.3:** a `55AA` frame with a CRC-32; the JSON encrypted with the
//!   device's local key (AES-128 ECB), and a clear `3.3` header of 15 bytes
//!   before it on most commands.
//! - **3.4:** a `55AA` frame with an HMAC-SHA256 instead of the CRC; the
//!   header and the JSON encrypted together with a session key.
//! - **3.5:** a `6699` frame encrypted with AES-128-GCM (a new IV in every
//!   frame, the header fields as associated data) with a session key.
//!
//! A session key is agreed in three messages after the connection opens:
//! the client's random nonce, the device's nonce with an HMAC of the
//! client's, and an HMAC of the device's.

use crate::crypto::{self, Key};

pub const PREFIX_55AA: u32 = 0x0000_55AA;
pub const SUFFIX_55AA: u32 = 0x0000_AA55;
pub const PREFIX_6699: u32 = 0x0000_6699;
pub const SUFFIX_6699: u32 = 0x0000_9966;

/// The largest frame read from a device. Devices send at most a few
/// hundred bytes; a larger length is a broken stream.
pub const MAX_FRAME: usize = 8 * 1024;

pub mod cmd {
    pub const SESS_KEY_NEG_START: u32 = 0x03;
    pub const SESS_KEY_NEG_RESP: u32 = 0x04;
    pub const SESS_KEY_NEG_FINISH: u32 = 0x05;
    pub const CONTROL: u32 = 0x07;
    pub const STATUS: u32 = 0x08;
    pub const HEART_BEAT: u32 = 0x09;
    pub const DP_QUERY: u32 = 0x0a;
    pub const CONTROL_NEW: u32 = 0x0d;
    pub const DP_QUERY_NEW: u32 = 0x10;
    pub const UPDATEDPS: u32 = 0x12;
    #[cfg(test)]
    pub const UDP_NEW: u32 = 0x13;
    #[cfg(test)]
    pub const BOARDCAST_LPV34: u32 = 0x23;
    pub const REQ_DEVINFO: u32 = 0x25;
}

/// Commands sent without the version header.
fn no_header(c: u32) -> bool {
    matches!(
        c,
        cmd::DP_QUERY
            | cmd::DP_QUERY_NEW
            | cmd::UPDATEDPS
            | cmd::HEART_BEAT
            | cmd::SESS_KEY_NEG_START
            | cmd::SESS_KEY_NEG_RESP
            | cmd::SESS_KEY_NEG_FINISH
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Version {
    V33,
    V34,
    V35,
}

impl Version {
    pub fn parse(s: &str) -> Option<Version> {
        match s.trim() {
            "3.3" => Some(Version::V33),
            "3.4" => Some(Version::V34),
            "3.5" => Some(Version::V35),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Version::V33 => "3.3",
            Version::V34 => "3.4",
            Version::V35 => "3.5",
        }
    }
    fn header(self) -> [u8; 15] {
        let mut h = [0u8; 15];
        h[..3].copy_from_slice(self.as_str().as_bytes());
        h
    }
    /// Whether a session key is agreed first.
    pub fn negotiates(self) -> bool {
        !matches!(self, Version::V33)
    }
}

/// A frame from a device, decrypted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub seq: u32,
    pub cmd: u32,
    /// The device's return code, where the frame has one (0 is success).
    pub retcode: Option<u32>,
    /// The plain payload: JSON, a nonce, or nothing.
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// Not a frame: the stream is out of step or not this protocol.
    Broken(&'static str),
    /// A frame whose check or decryption failed: a wrong key.
    Key(&'static str),
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DecodeError::Broken(s) | DecodeError::Key(s) => f.write_str(s),
        }
    }
}

/// One connection's codec: the version, the device's local key, the
/// session key once agreed, and the next sequence number.
#[derive(Clone)]
pub struct Codec {
    pub version: Version,
    local_key: Key,
    session: Option<Key>,
    seq: u32,
}

impl std::fmt::Debug for Codec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Codec")
            .field("version", &self.version)
            .field("seq", &self.seq)
            .finish_non_exhaustive()
    }
}

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

impl Codec {
    pub fn new(version: Version, local_key: Key) -> Codec {
        Codec {
            version,
            local_key,
            session: None,
            seq: 1,
        }
    }

    /// The key frames are encrypted with now: the session key once agreed,
    /// the local key before.
    fn key(&self) -> Key {
        self.session.unwrap_or(self.local_key)
    }

    /// The sequence number the next frame gets.
    pub fn next_seq(&self) -> u32 {
        self.seq
    }

    #[cfg(test)]
    pub fn has_session(&self) -> bool {
        self.session.is_some()
    }

    /// Encodes a frame for the device: `payload` is the plain JSON (or a
    /// nonce), the header is added where the command takes one.
    pub fn encode(&mut self, command: u32, payload: &[u8]) -> Vec<u8> {
        let iv = crypto::random::<12>();
        self.encode_with_iv(command, payload, &iv)
    }

    /// As [`Codec::encode`], with a given IV (3.5), for tests.
    pub fn encode_with_iv(&mut self, command: u32, payload: &[u8], iv: &[u8; 12]) -> Vec<u8> {
        let seq = self.seq;
        self.seq = self.seq.wrapping_add(1);
        let key = self.key();
        let mut plain = Vec::with_capacity(payload.len() + 15);
        let header = !no_header(command);
        match self.version {
            Version::V33 => {
                let enc = crypto::ecb_encrypt(&key, payload);
                if header {
                    plain.extend_from_slice(&self.version.header());
                }
                plain.extend_from_slice(&enc);
                frame_55aa(seq, command, None, &plain, None)
            }
            Version::V34 => {
                if header {
                    plain.extend_from_slice(&self.version.header());
                }
                plain.extend_from_slice(payload);
                let enc = crypto::ecb_encrypt(&key, &plain);
                frame_55aa(seq, command, None, &enc, Some(&key))
            }
            Version::V35 => {
                if header {
                    plain.extend_from_slice(&self.version.header());
                }
                plain.extend_from_slice(payload);
                frame_6699(seq, command, None, &plain, &key, iv)
            }
        }
    }

    /// The length of the frame at the start of `buf`, once its header is
    /// there; an error for a stream that is out of step.
    pub fn frame_len(buf: &[u8]) -> Result<Option<usize>, DecodeError> {
        if buf.len() < 4 {
            return Ok(None);
        }
        match be32(buf, 0) {
            PREFIX_55AA => {
                if buf.len() < 16 {
                    return Ok(None);
                }
                let len = be32(buf, 12) as usize;
                if !(8..=MAX_FRAME).contains(&len) {
                    return Err(DecodeError::Broken("a frame with an impossible length"));
                }
                Ok(Some(16 + len))
            }
            PREFIX_6699 => {
                if buf.len() < 18 {
                    return Ok(None);
                }
                let len = be32(buf, 14) as usize;
                if !(28..=MAX_FRAME).contains(&len) {
                    return Err(DecodeError::Broken("a frame with an impossible length"));
                }
                Ok(Some(18 + len + 4))
            }
            _ => Err(DecodeError::Broken("not a Tuya frame")),
        }
    }

    /// Decodes one whole frame from the device (as long as
    /// [`Codec::frame_len`] said).
    pub fn decode(&self, frame: &[u8]) -> Result<Frame, DecodeError> {
        decode_with(self.version, &self.key(), frame)
    }

    /// The first message of the session handshake: the client's nonce.
    pub fn start(&mut self, nonce: &[u8; 16]) -> Vec<u8> {
        self.session = None;
        self.encode(cmd::SESS_KEY_NEG_START, nonce)
    }

    /// Reads the device's answer to [`Codec::start`], checks it, and gives
    /// the last message of the handshake; the session key is in use from
    /// then on.
    pub fn finish(&mut self, nonce: &[u8; 16], answer: &Frame) -> Result<Vec<u8>, DecodeError> {
        if answer.cmd != cmd::SESS_KEY_NEG_RESP || answer.payload.len() < 48 {
            return Err(DecodeError::Broken(
                "the device did not answer the session handshake",
            ));
        }
        let mut remote = [0u8; 16];
        remote.copy_from_slice(&answer.payload[..16]);
        if !crypto::hmac_check(&self.local_key, nonce, &answer.payload[16..48]) {
            return Err(DecodeError::Key(
                "the device's handshake does not match the local key",
            ));
        }
        let reply = crypto::hmac_sha256(&self.local_key, &remote);
        let out = self.encode(cmd::SESS_KEY_NEG_FINISH, &reply);
        self.session = Some(session_key(self.version, &self.local_key, nonce, &remote));
        Ok(out)
    }
}

/// The session key from both nonces: 3.4 encrypts their XOR with the local
/// key in ECB; 3.5 with GCM, the IV being the client nonce's first 12
/// bytes, and keeps the 16 bytes of ciphertext.
pub fn session_key(version: Version, local_key: &Key, local: &[u8; 16], remote: &[u8; 16]) -> Key {
    let mut x = [0u8; 16];
    for i in 0..16 {
        x[i] = local[i] ^ remote[i];
    }
    match version {
        Version::V33 | Version::V34 => crypto::ecb_block(local_key, &x),
        Version::V35 => {
            let mut iv = [0u8; 12];
            iv.copy_from_slice(&local[..12]);
            let sealed = crypto::gcm_seal(local_key, &iv, &[], &x).unwrap_or_default();
            let mut k = [0u8; 16];
            if sealed.len() >= 16 {
                k.copy_from_slice(&sealed[..16]);
            }
            k
        }
    }
}

/// A `55AA` frame: prefix, sequence, command, length, the return code (from
/// a device), the payload, a CRC-32 or an HMAC-SHA256 over everything
/// before it, and the suffix.
pub fn frame_55aa(
    seq: u32,
    command: u32,
    retcode: Option<u32>,
    payload: &[u8],
    hmac: Option<&Key>,
) -> Vec<u8> {
    let check = if hmac.is_some() { 32 } else { 4 };
    let len = retcode.map_or(0, |_| 4) + payload.len() + check + 4;
    let mut out = Vec::with_capacity(16 + len);
    out.extend(PREFIX_55AA.to_be_bytes());
    out.extend(seq.to_be_bytes());
    out.extend(command.to_be_bytes());
    out.extend((len as u32).to_be_bytes());
    if let Some(r) = retcode {
        out.extend(r.to_be_bytes());
    }
    out.extend_from_slice(payload);
    match hmac {
        Some(k) => {
            let tag = crypto::hmac_sha256(k, &out);
            out.extend_from_slice(&tag);
        }
        None => {
            let crc = crypto::crc32(&out);
            out.extend(crc.to_be_bytes());
        }
    }
    out.extend(SUFFIX_55AA.to_be_bytes());
    out
}

/// A `6699` frame: prefix, two reserved bytes, sequence, command, length,
/// the IV, the ciphertext of (return code and) payload, the GCM tag, and the
/// suffix. The associated data is the 14 bytes after the prefix.
pub fn frame_6699(
    seq: u32,
    command: u32,
    retcode: Option<u32>,
    payload: &[u8],
    key: &[u8],
    iv: &[u8; 12],
) -> Vec<u8> {
    let mut plain = Vec::with_capacity(payload.len() + 4);
    if let Some(r) = retcode {
        plain.extend(r.to_be_bytes());
    }
    plain.extend_from_slice(payload);
    let len = 12 + plain.len() + 16;
    let mut out = Vec::with_capacity(18 + len + 4);
    out.extend(PREFIX_6699.to_be_bytes());
    out.extend([0u8, 0]);
    out.extend(seq.to_be_bytes());
    out.extend(command.to_be_bytes());
    out.extend((len as u32).to_be_bytes());
    let sealed = crypto::gcm_seal(key, iv, &out[4..18], &plain).unwrap_or_default();
    out.extend_from_slice(iv);
    out.extend_from_slice(&sealed);
    out.extend(SUFFIX_6699.to_be_bytes());
    out
}

/// Removes a version header (`3.x` and 12 bytes) from the start.
fn strip_header(version: Version, mut p: Vec<u8>) -> Vec<u8> {
    if p.len() >= 15 && p.starts_with(version.as_str().as_bytes()) {
        p.drain(..15);
    }
    p
}

/// Decodes a frame as a client reads it from a device of this version.
pub fn decode_with(version: Version, key: &Key, f: &[u8]) -> Result<Frame, DecodeError> {
    let total = Codec::frame_len(f)?.ok_or(DecodeError::Broken("a frame cut short"))?;
    if f.len() < total {
        return Err(DecodeError::Broken("a frame cut short"));
    }
    let f = &f[..total];
    let prefix = be32(f, 0);
    match (version, prefix) {
        (Version::V33 | Version::V34, PREFIX_55AA) => {
            let check = if version == Version::V34 { 32 } else { 4 };
            if total < 16 + check + 4 {
                return Err(DecodeError::Broken("a frame too short for its check"));
            }
            if be32(f, total - 4) != SUFFIX_55AA {
                return Err(DecodeError::Broken("a frame without its end"));
            }
            let body_end = total - 4 - check;
            let ok = if version == Version::V34 {
                crypto::hmac_check(key, &f[..body_end], &f[body_end..total - 4])
            } else {
                crypto::crc32(&f[..body_end]) == be32(f, body_end)
            };
            if !ok {
                return Err(if version == Version::V34 {
                    DecodeError::Key("the frame's HMAC does not match the key")
                } else {
                    DecodeError::Broken("the frame's CRC is wrong")
                });
            }
            let data = &f[16..body_end];
            let (retcode, rest) = split_retcode(version, data);
            let payload = if rest.is_empty() {
                Vec::new()
            } else if version == Version::V33 {
                let enc = if rest.starts_with(b"3.3") && rest.len() >= 15 {
                    &rest[15..]
                } else {
                    rest
                };
                if enc.is_empty() {
                    Vec::new()
                } else if enc.first() == Some(&b'{') && !enc.len().is_multiple_of(16) {
                    // A few answers (an error text) come unencrypted.
                    enc.to_vec()
                } else {
                    crypto::ecb_decrypt(key, enc).map_err(DecodeError::Key)?
                }
            } else {
                strip_header(version, crypto::ecb_decrypt(key, rest).map_err(DecodeError::Key)?)
            };
            Ok(Frame {
                seq: be32(f, 4),
                cmd: be32(f, 8),
                retcode,
                payload,
            })
        }
        (Version::V35, PREFIX_6699) => {
            if be32(f, total - 4) != SUFFIX_6699 {
                return Err(DecodeError::Broken("a frame without its end"));
            }
            let mut iv = [0u8; 12];
            iv.copy_from_slice(&f[18..30]);
            let plain = crypto::gcm_open(key, &iv, &f[4..18], &f[30..total - 4]).map_err(DecodeError::Key)?;
            let (retcode, rest) = if plain.len() >= 4 && plain.first() != Some(&b'{') {
                (Some(be32(&plain, 0)), plain[4..].to_vec())
            } else {
                (None, plain)
            };
            Ok(Frame {
                seq: be32(f, 6),
                cmd: be32(f, 10),
                retcode,
                payload: strip_header(version, rest),
            })
        }
        _ => Err(DecodeError::Broken("a frame of another protocol version")),
    }
}

/// A device's frame starts with a 4-byte return code, except some that
/// carry only the payload. The encrypted part is whole AES blocks (after a
/// clear `3.3` header), so the length tells which.
fn split_retcode(version: Version, data: &[u8]) -> (Option<u32>, &[u8]) {
    if data.len() < 4 {
        return (None, data);
    }
    let with = &data[4..];
    let has = match version {
        Version::V33 => {
            if with.starts_with(b"3.3") {
                true
            } else if data.starts_with(b"3.3") {
                false
            } else if with.len().is_multiple_of(16) {
                true
            } else if data.len().is_multiple_of(16) {
                false
            } else {
                with.first() == Some(&b'{')
            }
        }
        _ => with.len().is_multiple_of(16),
    };
    if has {
        (Some(be32(data, 0)), with)
    } else {
        (None, data)
    }
}

/// The plain JSON of a device's broadcast on UDP ports 6666, 6667 or 7000:
/// `55AA` frames with plain or encrypted JSON (3.1 to 3.4), `6699` frames
/// encrypted with GCM (3.5), all with the well-known key.
pub fn decode_broadcast(data: &[u8]) -> Option<Vec<u8>> {
    let key = crypto::md5(b"yGAdlopoPVldABfn");
    let total = Codec::frame_len(data).ok()??;
    let data = data.get(..total)?;
    match be32(data, 0) {
        PREFIX_55AA => {
            if total < 16 + 4 + 4 + 4 {
                return None;
            }
            let body = &data[20..total - 8];
            if body.first() == Some(&b'{') {
                return Some(body.to_vec());
            }
            crypto::ecb_decrypt(&key, body).ok()
        }
        PREFIX_6699 => {
            let mut iv = [0u8; 12];
            iv.copy_from_slice(data.get(18..30)?);
            let plain = crypto::gcm_open(&key, &iv, &data[4..18], data.get(30..total - 4)?).ok()?;
            let start = plain.iter().position(|b| *b == b'{')?;
            let mut p = plain[start..].to_vec();
            while p.last() == Some(&0) {
                p.pop();
            }
            Some(p)
        }
        _ => None,
    }
}

/// The question a 3.5 device answers on UDP port 7000 with its broadcast:
/// `{"from":"app","ip":"<this machine's address>"}`.
pub fn devinfo_request(ip: &str) -> Vec<u8> {
    let key = crypto::md5(b"yGAdlopoPVldABfn");
    let body = format!("{{\"from\":\"app\",\"ip\":\"{ip}\"}}");
    frame_6699(
        0,
        cmd::REQ_DEVINFO,
        None,
        body.as_bytes(),
        &key,
        &crypto::random::<12>(),
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]
    use super::*;
    use crate::crypto::{hex, unhex};

    const KEY: &Key = b"0123456789abcdef";

    /// A device's side of the session handshake, for tests: it answers
    /// the client's nonce with its own and the HMAC, and checks the last
    /// message.
    fn device_answer(version: Version, client_frame: &[u8], device_nonce: &[u8; 16]) -> (Vec<u8>, [u8; 16]) {
        let start = decode_device_side(version, KEY, client_frame);
        assert_eq!(start.cmd, cmd::SESS_KEY_NEG_START);
        let client_nonce: [u8; 16] = start.payload[..16].try_into().unwrap();
        let mut p = device_nonce.to_vec();
        p.extend(crypto::hmac_sha256(KEY, &client_nonce));
        let frame = match version {
            Version::V34 => frame_55aa(
                1,
                cmd::SESS_KEY_NEG_RESP,
                Some(0),
                &crypto::ecb_encrypt(KEY, &p),
                Some(KEY),
            ),
            Version::V35 => frame_6699(1, cmd::SESS_KEY_NEG_RESP, Some(0), &p, KEY, &[7; 12]),
            Version::V33 => unreachable!(),
        };
        (frame, client_nonce)
    }

    /// Reads a frame as a device does (no return code).
    pub(crate) fn decode_device_side(version: Version, key: &Key, f: &[u8]) -> Frame {
        match version {
            Version::V35 => {
                let total = Codec::frame_len(f).unwrap().unwrap();
                let iv: [u8; 12] = f[18..30].try_into().unwrap();
                let plain = crypto::gcm_open(key, &iv, &f[4..18], &f[30..total - 4]).unwrap();
                Frame {
                    seq: be32(f, 6),
                    cmd: be32(f, 10),
                    retcode: None,
                    payload: strip_header(version, plain),
                }
            }
            _ => {
                let total = Codec::frame_len(f).unwrap().unwrap();
                let check = if version == Version::V34 { 32 } else { 4 };
                let body = &f[16..total - 4 - check];
                let payload = if version == Version::V33 {
                    let enc = if body.starts_with(b"3.3") {
                        &body[15..]
                    } else {
                        body
                    };
                    crypto::ecb_decrypt(key, enc).unwrap()
                } else {
                    strip_header(version, crypto::ecb_decrypt(key, body).unwrap())
                };
                Frame {
                    seq: be32(f, 4),
                    cmd: be32(f, 8),
                    retcode: None,
                    payload,
                }
            }
        }
    }

    #[test]
    fn frames_3_3_are_the_known_bytes() {
        // A control frame of 3.3 with key 0123456789abcdef: the clear header,
        // the JSON in ECB, the CRC; the bytes as an independent
        // implementation of the published framing (Node's crypto) gives them.
        let mut c = Codec::new(Version::V33, *KEY);
        let f = c.encode(cmd::CONTROL, br#"{"devId":"bf0123456789abcdefgh","uid":"bf0123456789abcdefgh","t":"1700000000","dps":{"1":true}}"#);
        assert_eq!(hex(&f[..12]), "000055aa0000000100000007");
        assert_eq!(&f[16..19], b"3.3");
        assert_eq!(hex(&f), V33_CONTROL);
        // A device's status push: return code 0, header, JSON.
        let push = unhex(V33_STATUS);
        let fr = c.decode(&push).unwrap();
        assert_eq!((fr.cmd, fr.retcode), (cmd::STATUS, Some(0)));
        assert_eq!(
            fr.payload,
            br#"{"devId":"bf0123456789abcdefgh","dps":{"1":false},"t":1700000001}"#
        );
        let mut bad = push.clone();
        bad[30] ^= 1;
        assert!(c.decode(&bad).is_err(), "a changed byte fails the CRC");
        // A query has no header.
        let q = c.encode(cmd::DP_QUERY, b"{}");
        assert_eq!(q.len(), 16 + 16 + 8);
    }

    #[test]
    fn frames_3_4_and_the_session() {
        let mut c = Codec::new(Version::V34, *KEY);
        let nonce = *b"0123456789abcdef";
        let start = c.start(&nonce);
        assert_eq!(hex(&start), V34_START);
        let (answer, client_nonce) = device_answer(Version::V34, &start, b"fedcba9876543210");
        assert_eq!(client_nonce, nonce);
        let resp = c.decode(&answer).unwrap();
        assert_eq!(resp.retcode, Some(0));
        let finish = c.finish(&nonce, &resp).unwrap();
        let fin = decode_device_side(Version::V34, KEY, &finish);
        assert_eq!(fin.payload, crypto::hmac_sha256(KEY, b"fedcba9876543210"));
        let sk = session_key(Version::V34, KEY, &nonce, b"fedcba9876543210");
        assert_eq!(hex(&sk), V34_SESSION);
        assert!(c.has_session());
        // A control frame in the session: header and JSON in ECB, the HMAC.
        let f = c.encode(
            cmd::CONTROL_NEW,
            br#"{"protocol":5,"t":1700000000,"data":{"dps":{"1":true}}}"#,
        );
        let plain = decode_device_side(Version::V34, &sk, &f);
        assert_eq!(
            plain.payload,
            br#"{"protocol":5,"t":1700000000,"data":{"dps":{"1":true}}}"#
        );
        assert_eq!(hex(&f), V34_CONTROL);
        // The device's push in the session.
        let mut p = Version::V34.header().to_vec();
        p.extend_from_slice(br#"{"protocol":4,"t":1700000001,"data":{"dps":{"1":false}}}"#);
        let push = frame_55aa(9, cmd::STATUS, Some(0), &crypto::ecb_encrypt(&sk, &p), Some(&sk));
        let fr = c.decode(&push).unwrap();
        assert_eq!(
            fr.payload,
            br#"{"protocol":4,"t":1700000001,"data":{"dps":{"1":false}}}"#
        );
        // Signed with the local key instead: refused.
        let wrong = frame_55aa(9, cmd::STATUS, Some(0), &crypto::ecb_encrypt(&sk, &p), Some(KEY));
        assert!(matches!(c.decode(&wrong), Err(DecodeError::Key(_))));
        // A handshake answer with a wrong HMAC.
        let mut c2 = Codec::new(Version::V34, *b"another key 1234");
        let _ = c2.start(&nonce);
        let resp2 = Frame {
            seq: 1,
            cmd: cmd::SESS_KEY_NEG_RESP,
            retcode: Some(0),
            payload: resp.payload.clone(),
        };
        assert!(matches!(c2.finish(&nonce, &resp2), Err(DecodeError::Key(_))));
    }

    #[test]
    fn frames_3_5_and_the_session() {
        let mut c = Codec::new(Version::V35, *KEY);
        let nonce = *b"0123456789abcdef";
        c.session = None;
        let start = c.encode_with_iv(cmd::SESS_KEY_NEG_START, &nonce, b"0123456789ab");
        assert_eq!(hex(&start), V35_START);
        let (answer, _) = device_answer(Version::V35, &start, b"fedcba9876543210");
        let resp = c.decode(&answer).unwrap();
        assert_eq!(resp.retcode, Some(0));
        assert_eq!(&resp.payload[..16], b"fedcba9876543210");
        let finish = c.finish(&nonce, &resp).unwrap();
        let fin = decode_device_side(Version::V35, KEY, &finish);
        assert_eq!(fin.payload, crypto::hmac_sha256(KEY, b"fedcba9876543210"));
        let sk = session_key(Version::V35, KEY, &nonce, b"fedcba9876543210");
        assert_eq!(hex(&sk), V35_SESSION);
        let f = c.encode_with_iv(
            cmd::CONTROL_NEW,
            br#"{"protocol":5,"t":1700000000,"data":{"dps":{"1":true}}}"#,
            b"abcdefghijkl",
        );
        assert_eq!(hex(&f), V35_CONTROL);
        let mut p = Version::V35.header().to_vec();
        p.extend_from_slice(br#"{"protocol":4,"t":1700000001,"data":{"dps":{"1":false}}}"#);
        let push = frame_6699(77, cmd::STATUS, Some(0), &p, &sk, &[3; 12]);
        let fr = c.decode(&push).unwrap();
        assert_eq!((fr.seq, fr.cmd, fr.retcode), (77, cmd::STATUS, Some(0)));
        assert_eq!(
            fr.payload,
            br#"{"protocol":4,"t":1700000001,"data":{"dps":{"1":false}}}"#
        );
        let mut bad = push.clone();
        bad[12] ^= 1; // the command, in the associated data
        assert!(matches!(c.decode(&bad), Err(DecodeError::Key(_))));
    }

    #[test]
    fn lengths_and_broken_streams() {
        assert_eq!(Codec::frame_len(&[0, 0]), Ok(None));
        assert!(Codec::frame_len(b"GET / HTTP/1.1\r\n").is_err());
        let mut f = frame_55aa(1, 9, Some(0), b"", None);
        assert_eq!(Codec::frame_len(&f[..10]), Ok(None));
        assert_eq!(Codec::frame_len(&f), Ok(Some(f.len())));
        f[12..16].copy_from_slice(&(1_000_000u32).to_be_bytes());
        assert!(Codec::frame_len(&f).is_err());
        // A heartbeat answer: a return code and nothing else.
        let hb = frame_55aa(4, cmd::HEART_BEAT, Some(0), b"", None);
        let fr = Codec::new(Version::V33, *KEY).decode(&hb).unwrap();
        assert_eq!(
            (fr.cmd, fr.retcode, fr.payload.len()),
            (cmd::HEART_BEAT, Some(0), 0)
        );
    }

    #[test]
    fn broadcasts_are_read() {
        let key = crypto::md5(b"yGAdlopoPVldABfn");
        let json = br#"{"ip":"192.168.1.40","gwId":"bf0123456789abcdefgh","active":2,"ability":0,"mode":0,"encrypt":true,"productKey":"keyabc","version":"3.3"}"#;
        let f = frame_55aa(0, cmd::UDP_NEW, Some(0), &crypto::ecb_encrypt(&key, json), None);
        assert_eq!(decode_broadcast(&f).unwrap(), json);
        let f = frame_55aa(0, cmd::UDP_NEW, Some(0), json, None);
        assert_eq!(decode_broadcast(&f).unwrap(), json);
        let f = frame_6699(0, cmd::BOARDCAST_LPV34, Some(0), json, &key, &[1; 12]);
        assert_eq!(decode_broadcast(&f).unwrap(), json);
        assert!(decode_broadcast(b"hello").is_none());
        let q = devinfo_request("192.168.1.2");
        assert_eq!(&q[..4], &PREFIX_6699.to_be_bytes());
        let back = decode_broadcast(&q).unwrap();
        assert_eq!(back, br#"{"from":"app","ip":"192.168.1.2"}"#);
    }

    // The bytes below come from tools written apart from this module
    // (`crates/homesm-tuya/tests/vectors.mjs`, Node's own AES, GCM, HMAC
    // and CRC-32) from the framing as published.
    const V33_CONTROL: &str = include_str!("../tests/vectors/v33_control.hex");
    const V33_STATUS: &str = include_str!("../tests/vectors/v33_status.hex");
    const V34_START: &str = include_str!("../tests/vectors/v34_start.hex");
    const V34_SESSION: &str = include_str!("../tests/vectors/v34_session.hex");
    const V34_CONTROL: &str = include_str!("../tests/vectors/v34_control.hex");
    const V35_START: &str = include_str!("../tests/vectors/v35_start.hex");
    const V35_SESSION: &str = include_str!("../tests/vectors/v35_session.hex");
    const V35_CONTROL: &str = include_str!("../tests/vectors/v35_control.hex");
}
