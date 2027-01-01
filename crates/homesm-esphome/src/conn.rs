//! A connection to a device's native API on TCP port 6053, plain or
//! encrypted, and the start of a session: `Hello`, `Connect`, `DeviceInfo`
//! and the entity list.
//!
//! - **Plain frames:** a zero byte, the message's length and type as
//!   varints, the message.
//! - **Encrypted frames:** the byte 1 and a two-byte length (big-endian),
//!   then the frame. The client starts with an empty hello frame and the
//!   first handshake message (after a zero byte); the device answers with
//!   its own hello (the byte 1, its name and its MAC address, each ended by
//!   a zero byte) and the second handshake message (after a zero byte), or
//!   a refusal (the byte 1 and a reason). Afterwards each frame holds one
//!   encrypted message: its type and its length, two bytes each, then the
//!   message.
//!
//! A device that speaks the other kind answers with a frame of its own kind
//! and closes: that is how a missing or an unneeded key is told apart from
//! a device that is not there.

use std::fmt;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::noise::{self, Initiator, Transport};
use crate::proto::{self, DeviceInfo, Entity, HelloResponse, Service, id};

pub const DEFAULT_PORT: u16 = 6053;
/// The largest message read from a device; ESPHome's own are a few KiB.
pub const MAX_MESSAGE: usize = 64 * 1024;
/// Entities read from one device, at most.
pub const MAX_ENTITIES: usize = 256;
/// Opening the TCP connection, and writing one batch of messages.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a device with an API password has to answer `Connect`.
const CONNECT_ANSWER: Duration = Duration::from_secs(1);
/// How the module names itself in `HelloRequest`.
pub const CLIENT_INFO: &str = "homesm";

/// Why a connection or a session failed, in words a person can act on.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// Nothing answered: a wrong address or port, or the device is off.
    Unreachable(String),
    /// The device uses encryption and no key was given.
    NeedsKey,
    /// A key was given, but the device does not use encryption.
    NotEncrypted,
    /// The device refused the key.
    WrongKey,
    /// The device refused the API password.
    WrongPassword,
    /// An API password was given, and the device no longer has them.
    PasswordsGone,
    /// The device ended the connection.
    Closed,
    TimedOut,
    /// The device's encrypted handshake failed for another reason.
    Handshake(String),
    /// What came back is not ESPHome's native API.
    Protocol(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Unreachable(why) => write!(f, "nothing answered ({why})"),
            Error::NeedsKey => write!(f, "the device uses encryption and needs its key"),
            Error::NotEncrypted => write!(f, "the device does not use encryption"),
            Error::WrongKey => write!(f, "the device refused the encryption key"),
            Error::WrongPassword => write!(f, "the device refused the API password"),
            Error::PasswordsGone => write!(
                f,
                "this device no longer uses API passwords; use its encryption key"
            ),
            Error::Closed => write!(f, "the device closed the connection"),
            Error::TimedOut => write!(f, "the device did not answer in time"),
            Error::Handshake(why) => write!(f, "the encrypted handshake failed: {why}"),
            Error::Protocol(why) => write!(f, "not ESPHome's native API: {why}"),
        }
    }
}

impl From<proto::DecodeError> for Error {
    fn from(e: proto::DecodeError) -> Self {
        Error::Protocol(e.to_string())
    }
}

/// `host` or `host:port`, with 6053 as the port when none is given. An IPv6
/// address goes in brackets: `[fd00::5]:6053`.
pub fn with_port(host: &str) -> String {
    let h = host.trim();
    if h.starts_with('[') {
        return if h.contains("]:") {
            h.to_owned()
        } else {
            format!("{h}:{DEFAULT_PORT}")
        };
    }
    if h.matches(':').count() > 1 {
        // A bare IPv6 address.
        return format!("[{h}]:{DEFAULT_PORT}");
    }
    match h.split_once(':') {
        Some((_, port)) if port.parse::<u16>().is_ok() => h.to_owned(),
        _ => format!("{h}:{DEFAULT_PORT}"),
    }
}

/// Whether `host` is a usable address: a host name or an IP address, with
/// an optional port, and nothing else.
pub fn valid_host(host: &str) -> bool {
    let h = host.trim();
    if h.is_empty() || h.len() > 253 + 6 || h.contains(char::is_whitespace) || h.contains('/') {
        return false;
    }
    if h.starts_with('[') || h.matches(':').count() > 1 {
        return h.parse::<std::net::SocketAddr>().is_ok()
            || h.parse::<std::net::Ipv6Addr>().is_ok()
            || h.trim_start_matches('[')
                .trim_end_matches(']')
                .parse::<std::net::Ipv6Addr>()
                .is_ok();
    }
    match h.split_once(':') {
        Some((name, port)) => !name.is_empty() && port.parse::<u16>().is_ok_and(|p| p > 0),
        None => true,
    }
}

/// An open connection, plain or encrypted.
pub struct Conn {
    stream: TcpStream,
    noise: Option<Transport>,
    /// Received bytes not yet read as messages: at most one message and one
    /// read's worth more.
    buf: Vec<u8>,
}

/// Reads a varint at the start of `buf`: `Ok(None)` when it is not all
/// there yet.
fn frame_varint(buf: &[u8]) -> Result<Option<(u64, usize)>, Error> {
    let mut v: u64 = 0;
    for i in 0..10 {
        let Some(b) = buf.get(i) else {
            return Ok(None);
        };
        v |= u64::from(b & 0x7f) << (7 * i);
        if b & 0x80 == 0 {
            return Ok(Some((v, i + 1)));
        }
    }
    Err(Error::Protocol("a frame header is too long".into()))
}

fn plain_frame(out: &mut Vec<u8>, msg_type: u32, data: &[u8]) {
    out.push(0);
    proto::put_varint(out, data.len() as u64);
    proto::put_varint(out, u64::from(msg_type));
    out.extend_from_slice(data);
}

pub(crate) fn noise_frame(out: &mut Vec<u8>, parts: &[&[u8]]) -> Result<(), Error> {
    let len: usize = parts.iter().map(|p| p.len()).sum();
    let len = u16::try_from(len).map_err(|_| Error::Protocol("a frame is too long".into()))?;
    out.push(1);
    out.extend_from_slice(&len.to_be_bytes());
    for p in parts {
        out.extend_from_slice(p);
    }
    Ok(())
}

impl Conn {
    /// Opens a connection; with a key, it also runs the encrypted handshake.
    pub async fn open(host: &str, key: Option<&[u8; 32]>) -> Result<Conn, Error> {
        let addr = with_port(host);
        let stream = match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(&addr)).await {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => return Err(Error::Unreachable(e.to_string())),
            Err(_) => return Err(Error::Unreachable("no answer within 3 s".into())),
        };
        let _ = stream.set_nodelay(true);
        let mut c = Conn {
            stream,
            noise: None,
            buf: Vec::new(),
        };
        if let Some(psk) = key {
            c.handshake(psk).await?;
        }
        Ok(c)
    }

    pub fn encrypted(&self) -> bool {
        self.noise.is_some()
    }

    /// The device's side of a connection, for the fake device in the tests.
    #[cfg(any(test, feature = "fake"))]
    pub fn accepted(stream: TcpStream) -> Conn {
        Conn {
            stream,
            noise: None,
            buf: Vec::new(),
        }
    }

    /// Reads what is whole in `bytes`, as messages and as frames of the
    /// encrypted protocol, for the test of broken input.
    #[cfg(test)]
    pub fn read_from(&mut self, bytes: &[u8]) {
        self.buf = bytes.to_vec();
        while let Ok(Some(_)) = self.take() {}
        self.buf = bytes.to_vec();
        while let Ok(Some(_)) = self.take_noise_frame() {}
    }

    #[cfg(any(test, feature = "fake"))]
    pub fn set_transport(&mut self, t: Transport) {
        self.noise = Some(t);
    }

    pub(crate) async fn write(&mut self, bytes: &[u8]) -> Result<(), Error> {
        match tokio::time::timeout(WRITE_TIMEOUT, self.stream.write_all(bytes)).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err(Error::Closed),
            Err(_) => Err(Error::TimedOut),
        }
    }

    /// Reads more bytes into the buffer. Cancel-safe: a read that does not
    /// finish takes nothing.
    async fn fill(&mut self) -> Result<(), Error> {
        let mut chunk = [0u8; 4096];
        let n = self.stream.read(&mut chunk).await.map_err(|_| Error::Closed)?;
        if n == 0 {
            return Err(Error::Closed);
        }
        self.buf.extend_from_slice(&chunk[..n]);
        Ok(())
    }

    /// The payload of the next encrypted-protocol frame, as it is on the
    /// wire (during the handshake, and the encrypted messages after it).
    fn take_noise_frame(&mut self) -> Result<Option<Vec<u8>>, Error> {
        let Some(&first) = self.buf.first() else {
            return Ok(None);
        };
        if first == 0 {
            return Err(Error::NotEncrypted);
        }
        if first != 1 {
            return Err(Error::Protocol(format!("a frame starts with {first}")));
        }
        if self.buf.len() < 3 {
            return Ok(None);
        }
        let len = usize::from(u16::from_be_bytes([self.buf[1], self.buf[2]]));
        if self.buf.len() < 3 + len {
            return Ok(None);
        }
        let frame = self.buf[3..3 + len].to_vec();
        self.buf.drain(..3 + len);
        Ok(Some(frame))
    }

    pub(crate) async fn read_noise_frame(&mut self) -> Result<Vec<u8>, Error> {
        loop {
            if let Some(f) = self.take_noise_frame()? {
                return Ok(f);
            }
            self.fill().await?;
        }
    }

    async fn handshake(&mut self, psk: &[u8; 32]) -> Result<(), Error> {
        let mut e = [0u8; 32];
        homesm_base::ids::fill(&mut e)
            .map_err(|why| Error::Handshake(format!("no random numbers: {why}")))?;
        let mut hs = Initiator::new(noise::HASH, psk, noise::PROLOGUE, e);
        e.fill(0);
        let m1 = hs
            .write_message(&[])
            .map_err(|why| Error::Handshake(why.to_string()))?;
        let mut out = Vec::with_capacity(64);
        noise_frame(&mut out, &[])?;
        noise_frame(&mut out, &[&[0], &m1])?;
        self.write(&out).await?;
        // The device's hello: the protocol it chose, then its name and MAC.
        let hello = self.read_noise_frame().await?;
        match hello.first() {
            Some(1) => {}
            Some(p) => return Err(Error::Handshake(format!("the device chose protocol {p}"))),
            None => return Err(Error::Handshake("the device's hello is empty".into())),
        }
        let answer = self.read_noise_frame().await?;
        match answer.first() {
            Some(0) => {}
            Some(_) => {
                let why = String::from_utf8_lossy(&answer[1..]).into_owned();
                return Err(if why.contains("MAC failure") {
                    Error::WrongKey
                } else {
                    Error::Handshake(proto::truncate(&why, 120))
                });
            }
            None => return Err(Error::Handshake("the device's answer is empty".into())),
        }
        let (_, transport) = hs.read_message(&answer[1..]).map_err(|e| match e {
            noise::NoiseError::Decrypt => Error::WrongKey,
            other => Error::Handshake(other.to_string()),
        })?;
        self.noise = Some(transport);
        Ok(())
    }

    /// The next whole message in the buffer, if there is one.
    fn take(&mut self) -> Result<Option<(u32, Vec<u8>)>, Error> {
        if self.noise.is_some() {
            let Some(frame) = self.take_noise_frame()? else {
                return Ok(None);
            };
            let Some(t) = self.noise.as_mut() else {
                return Ok(None);
            };
            let plain = t.decrypt(&frame).map_err(|e| Error::Protocol(e.to_string()))?;
            if plain.len() < 4 {
                return Err(Error::Protocol("an encrypted message is too short".into()));
            }
            let msg_type = u32::from(u16::from_be_bytes([plain[0], plain[1]]));
            let len = usize::from(u16::from_be_bytes([plain[2], plain[3]]));
            let data = plain
                .get(4..4 + len)
                .ok_or_else(|| Error::Protocol("an encrypted message is shorter than it says".into()))?;
            return Ok(Some((msg_type, data.to_vec())));
        }
        let Some(&first) = self.buf.first() else {
            return Ok(None);
        };
        if first == 1 {
            // An encrypted-protocol frame: the device wants a key.
            return Err(Error::NeedsKey);
        }
        if first != 0 {
            return Err(Error::Protocol(format!("a frame starts with {first}")));
        }
        let Some((len, a)) = frame_varint(&self.buf[1..])? else {
            return Ok(None);
        };
        let Some((msg_type, b)) = frame_varint(&self.buf[1 + a..])? else {
            return Ok(None);
        };
        let len = len as usize;
        if len > MAX_MESSAGE {
            return Err(Error::Protocol(format!("a message of {len} bytes")));
        }
        let start = 1 + a + b;
        if self.buf.len() < start + len {
            return Ok(None);
        }
        let data = self.buf[start..start + len].to_vec();
        self.buf.drain(..start + len);
        Ok(Some((msg_type as u32, data)))
    }

    /// The next message: its type and its bytes. Cancel-safe, so it can wait
    /// in a `select!` beside other work.
    pub async fn read(&mut self) -> Result<(u32, Vec<u8>), Error> {
        loop {
            if let Some(m) = self.take()? {
                return Ok(m);
            }
            self.fill().await?;
        }
    }

    /// Sends messages in one write.
    pub async fn send(&mut self, msgs: &[(u32, &[u8])]) -> Result<(), Error> {
        let mut out = Vec::new();
        for (msg_type, data) in msgs {
            match self.noise.as_mut() {
                Some(t) => {
                    let ty =
                        u16::try_from(*msg_type).map_err(|_| Error::Protocol("a message type".into()))?;
                    let len =
                        u16::try_from(data.len()).map_err(|_| Error::Protocol("a long message".into()))?;
                    let mut plain = Vec::with_capacity(4 + data.len());
                    plain.extend_from_slice(&ty.to_be_bytes());
                    plain.extend_from_slice(&len.to_be_bytes());
                    plain.extend_from_slice(data);
                    let c = t.encrypt(&plain).map_err(|e| Error::Protocol(e.to_string()))?;
                    noise_frame(&mut out, &[&c])?;
                }
                None => plain_frame(&mut out, *msg_type, data),
            }
        }
        self.write(&out).await
    }

    /// Says goodbye: a `DisconnectRequest`, without waiting for the answer.
    pub async fn close(mut self) {
        let _ = tokio::time::timeout(
            Duration::from_millis(500),
            self.send(&[(id::DISCONNECT_REQUEST, &[])]),
        )
        .await;
        let _ = self.stream.shutdown().await;
    }
}

/// A session that has said hello and listed its entities.
pub struct Session {
    pub conn: Conn,
    pub hello: HelloResponse,
    pub info: DeviceInfo,
    pub entities: Vec<Entity>,
    /// The device's user-defined actions (`api: actions:`).
    pub services: Vec<Service>,
}

/// Connects and starts a session, within `within` in all.
pub async fn establish(
    host: String,
    key: Option<[u8; 32]>,
    password: String,
    within: Duration,
) -> Result<Session, Error> {
    match tokio::time::timeout(within, start(&host, key.as_ref(), &password)).await {
        Ok(r) => r,
        Err(_) => Err(Error::TimedOut),
    }
}

/// Current versions of ESPHome have no API passwords and authenticate at
/// `Hello`: the session goes straight on to the device's description. With
/// an API password, `Connect` goes first and must be answered within 1 s.
/// A device from before that closes the connection when it is asked for its
/// entities without `Connect`; it gets a second session that sends one
/// without a password.
async fn start(host: &str, key: Option<&[u8; 32]>, password: &str) -> Result<Session, Error> {
    if !password.is_empty() {
        return session(host, key, Some(password)).await;
    }
    match session(host, key, None).await {
        Err(Error::Closed) => session(host, key, Some("")).await,
        r => r,
    }
}

async fn session(host: &str, key: Option<&[u8; 32]>, connect: Option<&str>) -> Result<Session, Error> {
    let mut conn = Conn::open(host, key).await?;
    conn.send(&[(id::HELLO_REQUEST, &proto::hello_request(CLIENT_INFO))])
        .await?;
    let hello = loop {
        let (t, data) = conn.read().await?;
        match t {
            id::HELLO_RESPONSE => break HelloResponse::decode(&data)?,
            id::PING_REQUEST => conn.send(&[(id::PING_RESPONSE, &[])]).await?,
            id::DISCONNECT_REQUEST => return Err(Error::Closed),
            _ => {}
        }
    };
    match connect {
        Some(password) if !password.is_empty() => {
            conn.send(&[(id::CONNECT_REQUEST, &proto::connect_request(password))])
                .await?;
            let by = tokio::time::Instant::now() + CONNECT_ANSWER;
            loop {
                let (t, data) = match tokio::time::timeout_at(by, conn.read()).await {
                    Ok(m) => m?,
                    Err(_) => return Err(Error::PasswordsGone),
                };
                match t {
                    id::CONNECT_RESPONSE if proto::connect_response_invalid(&data)? => {
                        return Err(Error::WrongPassword);
                    }
                    id::CONNECT_RESPONSE => break,
                    id::PING_REQUEST => conn.send(&[(id::PING_RESPONSE, &[])]).await?,
                    id::DISCONNECT_REQUEST => return Err(Error::Closed),
                    _ => {}
                }
            }
        }
        // An older device without a password: `Connect` with none, answered
        // in the loop below.
        Some(_) => {
            conn.send(&[(id::CONNECT_REQUEST, &proto::connect_request(""))])
                .await?
        }
        None => {}
    }
    conn.send(&[(id::DEVICE_INFO_REQUEST, &[]), (id::LIST_ENTITIES_REQUEST, &[])])
        .await?;
    let mut info = None;
    let mut entities = Vec::new();
    let mut services = Vec::new();
    loop {
        let (t, data) = match conn.read().await {
            Ok(m) => m,
            // A device that wants a password closes the connection when the
            // entities are asked for without one.
            Err(Error::Closed) if info.as_ref().is_some_and(|i: &DeviceInfo| i.uses_password) => {
                return Err(Error::WrongPassword);
            }
            Err(e) => return Err(e),
        };
        match t {
            id::CONNECT_RESPONSE => {
                if proto::connect_response_invalid(&data)? {
                    return Err(Error::WrongPassword);
                }
            }
            id::DEVICE_INFO_RESPONSE => info = Some(DeviceInfo::decode(&data)?),
            id::LIST_DONE => break,
            id::PING_REQUEST => conn.send(&[(id::PING_RESPONSE, &[])]).await?,
            id::DISCONNECT_REQUEST => return Err(Error::Closed),
            id::LIST_SERVICE => {
                // An action that cannot be read is left out, as an unknown entity is.
                if services.len() < proto::MAX_SERVICES
                    && let Ok(s) = Service::decode(&data)
                {
                    services.push(s);
                }
            }
            t => {
                if let Some(e) = Entity::decode(t, &data)?
                    && entities.len() < MAX_ENTITIES
                {
                    entities.push(e);
                }
            }
        }
    }
    let info = info.ok_or_else(|| Error::Protocol("the device did not describe itself".into()))?;
    Ok(Session {
        conn,
        hello,
        info,
        entities,
        services,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;
    use crate::fake::{Fake, Setup};

    #[test]
    fn ports() {
        assert_eq!(with_port("192.168.1.5"), "192.168.1.5:6053");
        assert_eq!(with_port(" plug.local:6000 "), "plug.local:6000");
        assert_eq!(with_port("fd00::5"), "[fd00::5]:6053");
        assert_eq!(with_port("[fd00::5]"), "[fd00::5]:6053");
        assert_eq!(with_port("[fd00::5]:7000"), "[fd00::5]:7000");
        assert!(valid_host("192.168.1.5") && valid_host("plug.local:6000"));
        assert!(valid_host("fd00::5") && valid_host("[fd00::5]:7000"));
        assert!(!valid_host("") && !valid_host("plug.local:x") && !valid_host("a b"));
        assert!(!valid_host("http://plug") && !valid_host(":6053"));
    }

    #[test]
    fn plain_frames_are_read_whole_or_not_at_all() {
        let mut out = Vec::new();
        plain_frame(&mut out, 300, b"abc");
        assert_eq!(out, [0, 3, 0xac, 0x02, b'a', b'b', b'c']);
        for cut in 1..out.len() {
            assert_eq!(frame_varint(&out[1..cut]).ok().flatten().is_some(), cut >= 2);
        }
        let mut f = Vec::new();
        noise_frame(&mut f, &[&[0], &[1, 2]]).unwrap();
        assert_eq!(f, [1, 0, 3, 0, 1, 2]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_plain_session_starts() {
        let fake = Fake::start(Setup::plain()).await;
        let s = establish(fake.host(), None, String::new(), Duration::from_secs(5))
            .await
            .unwrap();
        assert!(!s.conn.encrypted());
        assert_eq!(s.hello.name, "test-node");
        assert_eq!(s.info.mac_address, fake.setup.mac);
        // All but the text sensor, a kind this module does not read.
        assert_eq!(s.entities.len(), fake.setup.entities.len() - 1);
        // The client named itself and asked for the API it speaks.
        let got = fake.received();
        assert_eq!(got[0].0, id::HELLO_REQUEST);
        assert_eq!(got[0].1, proto::hello_request("homesm"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_encrypted_session_starts_with_the_key() {
        let fake = Fake::start(Setup::encrypted()).await;
        let key = fake.setup.key;
        let s = establish(fake.host(), key, String::new(), Duration::from_secs(5))
            .await
            .unwrap();
        assert!(s.conn.encrypted());
        assert_eq!(s.info.friendly_name, "Test node");
        assert!(s.entities.iter().any(|e| e.object_id == "lamp"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn keys_are_told_apart() {
        let enc = Fake::start(Setup::encrypted()).await;
        let plain = Fake::start(Setup::plain()).await;
        let within = Duration::from_secs(5);
        let e = establish(enc.host(), None, String::new(), within).await.err();
        assert_eq!(e, Some(Error::NeedsKey));
        let e = establish(enc.host(), Some([9; 32]), String::new(), within)
            .await
            .err();
        assert_eq!(e, Some(Error::WrongKey));
        let e = establish(plain.host(), Some([9; 32]), String::new(), within)
            .await
            .err();
        assert_eq!(e, Some(Error::NotEncrypted));
        let e = establish("127.0.0.1:1".into(), None, String::new(), within)
            .await
            .err();
        assert!(matches!(e, Some(Error::Unreachable(_))), "{e:?}");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_older_device_checks_its_password() {
        let mut setup = Setup::plain();
        setup.legacy = true;
        setup.password = Some("secret".into());
        let fake = Fake::start(setup).await;
        let within = Duration::from_secs(5);
        let e = establish(fake.host(), None, "wrong".into(), within).await.err();
        assert_eq!(e, Some(Error::WrongPassword));
        let e = establish(fake.host(), None, String::new(), within).await.err();
        assert_eq!(e, Some(Error::WrongPassword));
        assert!(
            establish(fake.host(), None, "secret".into(), within)
                .await
                .is_ok()
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_older_device_without_a_password_gets_connect() {
        let mut setup = Setup::plain();
        setup.legacy = true;
        let fake = Fake::start(setup).await;
        let s = establish(fake.host(), None, String::new(), Duration::from_secs(5))
            .await
            .unwrap();
        assert!(!s.entities.is_empty());
        let connects = fake
            .received()
            .iter()
            .filter(|(t, _)| *t == id::CONNECT_REQUEST)
            .count();
        assert_eq!(connects, 1, "the second session");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_current_device_gets_no_connect() {
        let fake = Fake::start(Setup::plain()).await;
        let within = Duration::from_secs(5);
        assert!(establish(fake.host(), None, String::new(), within).await.is_ok());
        assert!(fake.received().iter().all(|(t, _)| *t != id::CONNECT_REQUEST));
        // A password for a device that has none any more: told in words.
        let started = tokio::time::Instant::now();
        let e = establish(fake.host(), None, "secret".into(), within).await.err();
        assert_eq!(e, Some(Error::PasswordsGone));
        assert!(started.elapsed() < Duration::from_secs(3));
        assert_eq!(
            Error::PasswordsGone.to_string(),
            "this device no longer uses API passwords; use its encryption key"
        );
    }
}
