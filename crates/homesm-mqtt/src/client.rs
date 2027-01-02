//! An MQTT 3.1.1 client for HomeSM's modules (feature `client`): one
//! connection to a broker, at QoS 0, kept up by itself.
//!
//! [`start`] spawns the connection's task and returns a [`Client`] to send
//! with and [`Events`] to read: [`Event::Connected`] after each CONNACK (the
//! owner then subscribes again: a new connection has no subscriptions),
//! [`Event::Message`] for each PUBLISH, and [`Event::Lost`] with why the
//! connection went, after which the task connects again by itself after 1 s,
//! doubling to 60 s. Events go through a bounded channel: an owner that reads
//! slowly slows the socket, never fills memory. The task ends, with a
//! DISCONNECT, when every [`Client`] is dropped.

use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep_until, timeout};

use crate::{
    Ack, Connect, Packet, Properties, Publish, QoS, SubOptions, Subscribe, SubscribeFilter, Unsubscribe,
    Version, decode, encode, frame_len, reason,
};

/// Where the broker is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Address {
    Tcp {
        host: String,
        port: u16,
    },
    /// The machine's own socket, such as mqttsm's `mqttsm.sock` (Unix only).
    Unix(std::path::PathBuf),
}

impl std::fmt::Display for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Address::Tcp { host, port } => write!(f, "{host}:{port}"),
            Address::Unix(p) => write!(f, "{}", p.display()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Options {
    pub client_id: String,
    pub address: Address,
    pub username: Option<String>,
    pub password: Option<String>,
    pub keep_alive: Duration,
    /// The largest packet taken from the broker; a larger one ends the
    /// connection, since the client cannot read past it.
    pub max_packet: usize,
    pub connect_timeout: Duration,
}

impl Options {
    pub fn new(client_id: impl Into<String>, address: Address) -> Options {
        Options {
            client_id: client_id.into(),
            address,
            username: None,
            password: None,
            keep_alive: Duration::from_secs(30),
            max_packet: 128 * 1024,
            connect_timeout: Duration::from_secs(5),
        }
    }

    /// A user name and password; both empty means none.
    pub fn credentials(mut self, user: &str, password: &str) -> Options {
        if !user.is_empty() || !password.is_empty() {
            self.username = Some(user.to_owned());
            self.password = Some(password.to_owned());
        }
        self
    }
}

/// Why a connection could not be made or went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The broker's CONNACK refused it, with its return code.
    Refused(u8),
    /// The network: the address, the connection, a read or a write.
    Io(String),
    /// The broker did not answer in time.
    Timeout,
    /// The broker sent something that is not MQTT, or too large, or closed.
    Protocol(String),
}

impl Error {
    /// What it means, in plain words, for the broker `place` names as it
    /// stands in a sentence: "the broker at 192.168.1.5:1883", "HomeSM's
    /// MQTT broker".
    pub fn plain(&self, place: &str) -> String {
        match self {
            Error::Refused(reason::v311::BAD_USER_NAME_OR_PASSWORD | reason::v311::NOT_AUTHORIZED) => {
                format!("{place} refused the user name or password")
            }
            Error::Refused(code) => {
                format!("{place} refused the connection (return code {code})")
            }
            Error::Io(e) => format!("could not connect to {place}: {e}"),
            Error::Timeout => format!("{place} did not answer"),
            Error::Protocol(e) => format!("the connection to {place} failed: {e}"),
        }
    }
}

/// A message from the broker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub topic: String,
    pub payload: Vec<u8>,
    pub retain: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Connected,
    Message(Message),
    Lost(Error),
}

enum Request {
    Subscribe(Vec<String>),
    Unsubscribe(Vec<String>),
    Publish {
        topic: String,
        payload: Vec<u8>,
        retain: bool,
    },
    Disconnect,
}

/// The queue to the connection is full.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Full;

/// Sends through the connection. Requests made while it is down are dropped:
/// the owner subscribes again on [`Event::Connected`].
#[derive(Clone)]
pub struct Client {
    tx: mpsc::Sender<Request>,
}

impl Client {
    pub fn try_subscribe_many(&self, filters: Vec<String>) -> Result<(), Full> {
        self.tx.try_send(Request::Subscribe(filters)).map_err(|_| Full)
    }

    pub fn try_unsubscribe(&self, filter: String) -> Result<(), Full> {
        self.tx
            .try_send(Request::Unsubscribe(vec![filter]))
            .map_err(|_| Full)
    }

    /// Publishes at QoS 0.
    pub fn try_publish(&self, topic: String, payload: Vec<u8>, retain: bool) -> Result<(), Full> {
        self.tx
            .try_send(Request::Publish {
                topic,
                payload,
                retain,
            })
            .map_err(|_| Full)
    }

    /// Ends the connection; the task stops.
    pub fn try_disconnect(&self) -> Result<(), Full> {
        self.tx.try_send(Request::Disconnect).map_err(|_| Full)
    }
}

/// The connection's events.
pub struct Events {
    rx: mpsc::Receiver<Event>,
}

impl Events {
    /// The next event; `None` once the connection's task has stopped.
    pub async fn recv(&mut self) -> Option<Event> {
        self.rx.recv().await
    }
}

/// Starts a connection with room for `queue` requests and events.
pub fn start(opts: Options, queue: usize) -> (Client, Events) {
    let (tx, rx) = mpsc::channel(queue.max(1));
    let (etx, erx) = mpsc::channel(queue.max(1));
    tokio::spawn(run(opts, rx, etx));
    (Client { tx }, Events { rx: erx })
}

/// Connects once, waits for the CONNACK and disconnects: to try a broker
/// before it is saved.
pub async fn try_connect(opts: &Options) -> Result<(), Error> {
    let mut io = open(opts).await?;
    io.write_all(&connect_packet(opts))
        .await
        .map_err(|e| Error::Io(e.to_string()))?;
    let mut buf = Vec::with_capacity(64);
    let n = timeout(
        opts.connect_timeout,
        read_frame(&mut io, &mut buf, opts.max_packet),
    )
    .await
    .map_err(|_| Error::Timeout)??;
    let result = connack(&buf[..n]);
    if result.is_ok() {
        let _ = io.write_all(&[0xe0, 0]).await;
    }
    result
}

trait Duplex: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Duplex for T {}

async fn open(opts: &Options) -> Result<Box<dyn Duplex>, Error> {
    let io = |e: std::io::Error| Error::Io(e.to_string());
    match &opts.address {
        Address::Tcp { host, port } => {
            let s = timeout(
                opts.connect_timeout,
                tokio::net::TcpStream::connect((host.as_str(), *port)),
            )
            .await
            .map_err(|_| Error::Timeout)?
            .map_err(io)?;
            let _ = s.set_nodelay(true);
            Ok(Box::new(s))
        }
        #[cfg(unix)]
        Address::Unix(path) => {
            let s = timeout(opts.connect_timeout, tokio::net::UnixStream::connect(path))
                .await
                .map_err(|_| Error::Timeout)?
                .map_err(io)?;
            Ok(Box::new(s))
        }
        #[cfg(not(unix))]
        Address::Unix(_) => Err(Error::Io("Unix sockets are not available here".into())),
    }
}

fn connect_packet(opts: &Options) -> Vec<u8> {
    let c = Connect {
        version: Version::V311,
        clean_start: true,
        keep_alive: u16::try_from(opts.keep_alive.as_secs()).unwrap_or(u16::MAX),
        properties: Properties::default(),
        client_id: &opts.client_id,
        will: None,
        username: opts.username.as_deref(),
        password: opts.password.as_deref().map(str::as_bytes),
    };
    let mut out = Vec::with_capacity(64);
    let _ = encode(&Packet::Connect(Box::new(c)), Version::V311, &mut out);
    out
}

fn connack(frame: &[u8]) -> Result<(), Error> {
    match decode(frame, Some(Version::V311)) {
        Ok(Packet::ConnAck(a)) if a.code == 0 => Ok(()),
        Ok(Packet::ConnAck(a)) => Err(Error::Refused(a.code)),
        Ok(_) => Err(Error::Protocol(
            "the broker answered CONNECT with something else".into(),
        )),
        Err(e) => Err(Error::Protocol(e.to_string())),
    }
}

async fn read_frame<R: AsyncRead + Unpin + ?Sized>(
    rd: &mut R,
    buf: &mut Vec<u8>,
    max: usize,
) -> Result<usize, Error> {
    loop {
        match frame_len(buf, max) {
            Ok(Some(n)) if n <= buf.len() => return Ok(n),
            Ok(Some(n)) => buf.reserve(n - buf.len()),
            Ok(None) => buf.reserve(64),
            Err(e) => return Err(Error::Protocol(e.to_string())),
        }
        match rd.read_buf(buf).await {
            Ok(0) => return Err(Error::Protocol("the broker closed the connection".into())),
            Ok(_) => {}
            Err(e) => return Err(Error::Io(e.to_string())),
        }
    }
}

async fn run(opts: Options, mut rx: mpsc::Receiver<Request>, events: mpsc::Sender<Event>) {
    let mut pause = Duration::from_secs(1);
    loop {
        let (end, was_up) = session(&opts, &mut rx, &events).await;
        match end {
            None => return,
            Some(e) => {
                if events.send(Event::Lost(e)).await.is_err() {
                    return;
                }
            }
        }
        if was_up {
            pause = Duration::from_secs(1);
        }
        // Wait before the next try; requests made meanwhile are dropped,
        // and a dropped client ends the task.
        let until = Instant::now() + pause;
        loop {
            tokio::select! {
                () = sleep_until(until) => break,
                r = rx.recv() => match r {
                    None | Some(Request::Disconnect) => return,
                    Some(_) => {}
                },
            }
        }
        pause = (pause * 2).min(Duration::from_secs(60));
    }
}

/// One connection: `None` when the owner ended it, else why it went; and
/// whether it got as far as its CONNACK.
async fn session(
    opts: &Options,
    rx: &mut mpsc::Receiver<Request>,
    events: &mpsc::Sender<Event>,
) -> (Option<Error>, bool) {
    let io = match open(opts).await {
        Ok(io) => io,
        Err(e) => return (Some(e), false),
    };
    let (mut rd, mut wr) = tokio::io::split(io);
    if let Err(e) = wr.write_all(&connect_packet(opts)).await {
        return (Some(Error::Io(e.to_string())), false);
    }
    let mut buf: Vec<u8> = Vec::with_capacity(1024);
    let n = match timeout(
        opts.connect_timeout,
        read_frame(&mut rd, &mut buf, opts.max_packet),
    )
    .await
    {
        Err(_) => return (Some(Error::Timeout), false),
        Ok(Err(e)) => return (Some(e), false),
        Ok(Ok(n)) => n,
    };
    if let Err(e) = connack(buf.get(..n).unwrap_or_default()) {
        return (Some(e), false);
    }
    buf.drain(..n);
    if events.send(Event::Connected).await.is_err() {
        return (None, true);
    }
    let keep_alive = opts.keep_alive.max(Duration::from_secs(1));
    let mut ping_at = Instant::now() + keep_alive;
    let mut pong_by: Option<Instant> = None;
    let mut next_id: u16 = 0;
    let mut out: Vec<u8> = Vec::with_capacity(256);
    let mut id = || {
        next_id = next_id.wrapping_add(1).max(1);
        next_id
    };
    loop {
        // Every whole packet read so far.
        loop {
            let n = match frame_len(&buf, opts.max_packet) {
                Ok(Some(n)) if n <= buf.len() => n,
                Ok(_) => break,
                Err(e) => return (Some(Error::Protocol(e.to_string())), true),
            };
            match decode(buf.get(..n).unwrap_or_default(), Some(Version::V311)) {
                Ok(Packet::Publish(p)) => {
                    match p.qos {
                        QoS::AtMostOnce => {}
                        QoS::AtLeastOnce => {
                            let _ = encode(&Packet::PubAck(Ack::new(p.packet_id)), Version::V311, &mut out);
                        }
                        QoS::ExactlyOnce => {
                            let _ = encode(&Packet::PubRec(Ack::new(p.packet_id)), Version::V311, &mut out);
                        }
                    }
                    let m = Message {
                        topic: p.topic.to_owned(),
                        payload: p.payload.to_vec(),
                        retain: p.retain,
                    };
                    if events.send(Event::Message(m)).await.is_err() {
                        return (None, true);
                    }
                }
                Ok(Packet::PubRel(a)) => {
                    let _ = encode(&Packet::PubComp(Ack::new(a.packet_id)), Version::V311, &mut out);
                }
                Ok(Packet::PingResp) => pong_by = None,
                Ok(Packet::SubAck(_) | Packet::UnsubAck(_) | Packet::PubAck(_) | Packet::PubComp(_)) => {}
                Ok(_) => {
                    return (
                        Some(Error::Protocol(
                            "the broker sent a packet a client never gets".into(),
                        )),
                        true,
                    );
                }
                Err(e) => return (Some(Error::Protocol(e.to_string())), true),
            }
            buf.drain(..n);
        }
        if !out.is_empty() {
            if let Err(e) = wr.write_all(&out).await {
                return (Some(Error::Io(e.to_string())), true);
            }
            out.clear();
            ping_at = Instant::now() + keep_alive;
        }
        if buf.capacity() > 64 * 1024 && buf.len() < 1024 {
            buf.shrink_to(1024);
        }
        // Room for the packet being read, or for the next one.
        let need = match frame_len(&buf, opts.max_packet) {
            Ok(Some(n)) if n > buf.len() => n - buf.len(),
            _ => 1024,
        };
        if buf.capacity() - buf.len() < need {
            buf.reserve(need);
        }
        tokio::select! {
            r = rd.read_buf(&mut buf) => match r {
                Ok(0) => return (Some(Error::Protocol("the broker closed the connection".into())), true),
                Ok(_) => {}
                Err(e) => return (Some(Error::Io(e.to_string())), true),
            },
            r = rx.recv() => match r {
                None | Some(Request::Disconnect) => {
                    let _ = wr.write_all(&[0xe0, 0]).await;
                    let _ = wr.shutdown().await;
                    return (None, true);
                }
                Some(Request::Subscribe(filters)) => {
                    let filters = filters
                        .iter()
                        .map(|f| SubscribeFilter { filter: f, options: SubOptions::qos(QoS::AtMostOnce) })
                        .collect();
                    let s = Subscribe { packet_id: id(), properties: Properties::default(), filters };
                    let _ = encode(&Packet::Subscribe(s), Version::V311, &mut out);
                }
                Some(Request::Unsubscribe(filters)) => {
                    let u = Unsubscribe {
                        packet_id: id(),
                        properties: Properties::default(),
                        filters: filters.iter().map(String::as_str).collect(),
                    };
                    let _ = encode(&Packet::Unsubscribe(u), Version::V311, &mut out);
                }
                Some(Request::Publish { topic, payload, retain }) => {
                    let p = Publish {
                        dup: false,
                        qos: QoS::AtMostOnce,
                        retain,
                        topic: &topic,
                        packet_id: 0,
                        properties: Properties::default(),
                        payload: &payload,
                    };
                    let _ = encode(&Packet::Publish(p), Version::V311, &mut out);
                }
            },
            () = sleep_until(ping_at) => {
                if pong_by.is_some_and(|by| by <= Instant::now()) {
                    return (Some(Error::Timeout), true);
                }
                let _ = encode(&Packet::PingReq, Version::V311, &mut out);
                pong_by.get_or_insert(Instant::now() + keep_alive);
            }
            () = async {
                match pong_by {
                    Some(by) => sleep_until(by).await,
                    None => std::future::pending().await,
                }
            } => return (Some(Error::Timeout), true),
        }
    }
}
