//! One client's connection: a task that reads packets, hands them to the
//! state, and writes what is queued for the client as fast as its socket takes
//! it. The read buffer grows to the packet being read and shrinks back; the
//! write buffer is refilled only when the socket has taken what was in it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use homesm_mqtt::{
    self as mqtt, Ack, Disconnect, Error, Packet, Properties, Publish, QoS, SubAck, UnsubAck, Version, reason,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::Semaphore;
use tokio::time::{Duration, Instant, sleep_until, timeout};

use crate::auth::{self, Grant};
use crate::config::Limits;
use crate::state::{Connected, SessionId, State, connack, refusal};

/// What every connection shares: the state, the gate for Argon2 checks, and
/// how many connections have not sent CONNECT yet.
pub(crate) struct Shared {
    pub state: RefCell<State>,
    pub gate: Semaphore,
    pub handshaking: Cell<usize>,
}

/// Connections waiting for their CONNECT, at most.
const HANDSHAKES: usize = 64;
/// The room an empty write buffer keeps, in bytes; more is given back, so
/// that an idle connection holds little after a burst.
const IDLE_BUFFER: usize = 4 * 1024;

/// Where a connection came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Peer {
    /// The network: a login is needed unless anonymous clients are allowed.
    Network,
    /// The machine's own socket: HomeSM's modules, with every right.
    Local,
}

/// How the connection ends.
enum Next {
    Go,
    /// `clean`: a DISCONNECT that asked for no will. `code`: the MQTT 5 reason
    /// to send in the broker's DISCONNECT, if one is sent.
    Close {
        clean: bool,
        code: Option<u8>,
    },
}

fn close(code: u8) -> Next {
    Next::Close {
        clean: false,
        code: Some(code),
    }
}

/// Writes what is queued, as much as the stream takes; with nothing queued,
/// flushes what was written (`None`).
async fn write_or_flush<W: AsyncWrite + Unpin>(wr: &mut W, out: &[u8]) -> std::io::Result<Option<usize>> {
    if out.is_empty() {
        wr.flush().await.map(|()| None)
    } else {
        wr.write(out).await.map(Some)
    }
}

/// Reads until one whole packet is in `buf`; its length, or `None` when the
/// connection ended or sent something that is not a packet.
async fn read_frame<R: AsyncRead + Unpin>(rd: &mut R, buf: &mut Vec<u8>, max: usize) -> Option<usize> {
    loop {
        match mqtt::frame_len(buf, max) {
            Ok(Some(n)) if n <= buf.len() => return Some(n),
            Ok(Some(n)) => buf.reserve(n - buf.len()),
            Ok(None) => buf.reserve(64),
            Err(_) => return None,
        }
        match rd.read_buf(buf).await {
            Ok(0) | Err(_) => return None,
            Ok(_) => {}
        }
    }
}

/// Serves one connection until it ends.
pub(crate) async fn serve<S>(stream: S, peer: Peer, shared: Rc<Shared>)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    if shared.handshaking.get() >= HANDSHAKES {
        return;
    }
    shared.handshaking.set(shared.handshaking.get() + 1);
    let started = handshake(stream, peer, &shared).await;
    shared.handshaking.set(shared.handshaking.get().saturating_sub(1));
    let Some((conn, rd, wr, rbuf)) = started else {
        return;
    };
    conn.run(rd, wr, rbuf).await;
}

type Halves<S> = (tokio::io::ReadHalf<S>, tokio::io::WriteHalf<S>);

/// The CONNECT, its login and its CONNACK.
async fn handshake<S>(
    stream: S,
    peer: Peer,
    shared: &Rc<Shared>,
) -> Option<(Conn, tokio::io::ReadHalf<S>, tokio::io::WriteHalf<S>, Vec<u8>)>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (mut rd, mut wr): Halves<S> = tokio::io::split(stream);
    let (limits, anonymous) = {
        let st = shared.state.borrow();
        (st.limits.clone(), st.rules.anonymous)
    };
    let mut rbuf: Vec<u8> = Vec::with_capacity(512);
    let n = timeout(
        limits.connect_timeout,
        read_frame(&mut rd, &mut rbuf, limits.packet as usize),
    )
    .await
    .ok()??;
    let frame = rbuf.get(..n)?;
    let c = match mqtt::decode(frame, None) {
        Ok(Packet::Connect(c)) => c,
        Err(Error::UnsupportedVersion(level)) => {
            // MQTT 3.1 gets 3.1.1's return code 1; a later version than 5 gets
            // MQTT 5's reason 0x84 (MQTT-3.1.2-2). Then the connection closes.
            let bytes = if level > 5 {
                connack(
                    Version::V5,
                    false,
                    reason::UNSUPPORTED_PROTOCOL_VERSION,
                    Properties::default(),
                )
            } else {
                connack(
                    Version::V311,
                    false,
                    reason::v311::UNACCEPTABLE_PROTOCOL_VERSION,
                    Properties::default(),
                )
            };
            let _ = wr.write_all(&bytes).await;
            let _ = wr.flush().await;
            return None;
        }
        _ => return None,
    };
    let version = c.version;
    let refused = |code: u8| connack(version, false, refusal(version, code), Properties::default());
    let grant = match (peer, c.username, c.password) {
        (Peer::Local, _, _) => Some(Grant::local(limits.packet_account_max)),
        (Peer::Network, Some(user), Some(password)) => {
            let account = shared.state.borrow().accounts.get(user);
            match account {
                // Where anonymous clients are let in, a user name without an
                // account is one of them; a wrong password for an account is not.
                None if anonymous => Some(Grant::all(limits.packet)),
                account => auth::check(account, password, &shared.gate)
                    .await
                    .map(|a| Grant::for_account(&a, c.client_id, limits.packet, limits.packet_account_max)),
            }
        }
        (Peer::Network, _, _) if anonymous => Some(Grant::all(limits.packet)),
        (Peer::Network, _, _) => None,
    };
    let Some(grant) = grant else {
        shared
            .state
            .borrow_mut()
            .login_refused(c.username, c.client_id, Instant::now());
        let code = if c.username.is_some() {
            reason::BAD_USER_NAME_OR_PASSWORD
        } else {
            reason::NOT_AUTHORIZED
        };
        let _ = wr.write_all(&refused(code)).await;
        let _ = wr.flush().await;
        return None;
    };
    let max_in = grant.max_packet;
    let outcome = shared.state.borrow_mut().connect(&c, grant, Instant::now());
    let Connected::Accepted {
        sid,
        session_present,
        serial,
        notify,
        kick,
        connack,
        keep_alive,
    } = outcome
    else {
        if let Connected::Refused(bytes) = outcome {
            let _ = wr.write_all(&bytes).await;
            let _ = wr.flush().await;
        }
        return None;
    };
    drop(c);
    rbuf.drain(..n);
    let mut wbuf = connack;
    if session_present {
        shared.state.borrow_mut().resend(sid, &mut wbuf, Instant::now());
    }
    let conn = Conn {
        shared: shared.clone(),
        limits,
        sid,
        serial,
        version,
        notify,
        kick,
        peer,
        keep_alive,
        max_in,
        wbuf,
        wpos: 0,
        aliases: Vec::new(),
        tokens: 0,
        refilled: Instant::now(),
        flooding_since: None,
    };
    Some((
        Conn {
            tokens: conn.limits.burst,
            ..conn
        },
        rd,
        wr,
        rbuf,
    ))
}

struct Conn {
    shared: Rc<Shared>,
    limits: Limits,
    sid: SessionId,
    serial: u64,
    version: Version,
    notify: Rc<tokio::sync::Notify>,
    kick: Rc<Cell<Option<u8>>>,
    /// The machine's own clients are not held to a rate.
    peer: Peer,
    keep_alive: u16,
    max_in: u32,
    wbuf: Vec<u8>,
    wpos: usize,
    /// Topic aliases the client set, by number less one.
    aliases: Vec<Option<Box<str>>>,
    tokens: u32,
    refilled: Instant,
    flooding_since: Option<Instant>,
}

impl Conn {
    async fn run<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
        mut self,
        mut rd: R,
        mut wr: W,
        mut rbuf: Vec<u8>,
    ) {
        let mut deadline = self.deadline(Instant::now());
        let mut paused_until: Option<Instant> = None;
        // Written since the last flush: over TLS the last record may wait in
        // the session until the stream is flushed (over TCP flushing is free).
        let mut unflushed = false;
        // Packets read with the CONNECT are handled first.
        let mut end = self.frames(&mut rbuf);
        while matches!(end, Next::Go) {
            if self.wpos >= self.wbuf.len() {
                self.wbuf.clear();
                self.wpos = 0;
                if self.wbuf.capacity() > 4 * self.limits.write_chunk {
                    self.wbuf.shrink_to(self.limits.write_chunk);
                }
                self.shared
                    .state
                    .borrow_mut()
                    .fill(self.sid, &mut self.wbuf, Instant::now());
                // With nothing to write, an idle connection keeps no buffer:
                // after a burst to many subscribers each would keep about two
                // write chunks.
                if self.wbuf.is_empty() && self.wbuf.capacity() > IDLE_BUFFER {
                    self.wbuf = Vec::new();
                }
            }
            if let Some(code) = self.kick.get() {
                end = Next::Close {
                    clean: false,
                    code: Some(code),
                };
                break;
            }
            let writing = self.wpos < self.wbuf.len();
            if rbuf.capacity() - rbuf.len() < 256 {
                rbuf.reserve(1024);
            }
            tokio::select! {
                biased;
                () = self.notify.notified() => {}
                r = write_or_flush(&mut wr, self.wbuf.get(self.wpos..).unwrap_or_default()),
                    if writing || unflushed => match r {
                    Ok(Some(0)) | Err(_) => end = Next::Close { clean: false, code: None },
                    Ok(Some(n)) => {
                        self.wpos += n;
                        unflushed = true;
                    }
                    Ok(None) => unflushed = false,
                },
                r = rd.read_buf(&mut rbuf), if paused_until.is_none() => match r {
                    Ok(0) | Err(_) => end = Next::Close { clean: false, code: None },
                    Ok(_) => {
                        deadline = self.deadline(Instant::now());
                        end = self.frames(&mut rbuf);
                        paused_until = self.rate_pause(Instant::now());
                    }
                },
                () = sleep_until(deadline.unwrap_or_else(Instant::now)), if deadline.is_some() => {
                    end = close(reason::KEEP_ALIVE_TIMEOUT);
                }
                () = sleep_until(paused_until.unwrap_or_else(Instant::now)), if paused_until.is_some() => {
                    if self.flooding_since.is_some_and(|s| s.elapsed() > self.limits.flood_grace) {
                        tracing::warn!(client = %self.client_id(), "disconnected for publishing too fast");
                        end = close(reason::MESSAGE_RATE_TOO_HIGH);
                    } else {
                        end = self.frames(&mut rbuf);
                        paused_until = self.rate_pause(Instant::now());
                    }
                }
            }
        }
        let Next::Close { clean, code } = end else { return };
        // Whatever is buffered, then the broker's DISCONNECT (MQTT 5), briefly.
        if let Some(code) = code.filter(|_| self.version == Version::V5) {
            let mut bye = Vec::new();
            let _ = mqtt::encode(
                &Packet::Disconnect(Disconnect {
                    code,
                    properties: Properties::default(),
                }),
                self.version,
                &mut bye,
            );
            let rest = self.wbuf.get(self.wpos..).unwrap_or_default().to_vec();
            let _ = timeout(Duration::from_secs(1), async {
                let _ = wr.write_all(&rest).await;
                let _ = wr.write_all(&bye).await;
            })
            .await;
        }
        let _ = timeout(Duration::from_secs(1), wr.shutdown()).await;
        // Read off what the client still sends, briefly: closing a socket with
        // bytes unread makes the kernel reset it, and the client could lose the
        // DISCONNECT before it reads it.
        let _ = timeout(Duration::from_secs(1), async {
            let mut sink = [0u8; 1024];
            let mut total = 0usize;
            while total < 256 * 1024 {
                match rd.read(&mut sink).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => total += n,
                }
            }
        })
        .await;
        self.shared
            .state
            .borrow_mut()
            .disconnected(self.sid, self.serial, clean, Instant::now());
    }

    fn client_id(&self) -> String {
        self.shared
            .state
            .borrow()
            .session_ref(self.sid)
            .map(|s| s.client_id.to_string())
            .unwrap_or_default()
    }

    /// 1.5 times the keep alive after the last packet (MQTT-3.1.2-22).
    fn deadline(&self, now: Instant) -> Option<Instant> {
        (self.keep_alive > 0).then(|| now + Duration::from_millis(u64::from(self.keep_alive) * 1500))
    }

    /// Handles every whole packet in `rbuf`, then keeps what is left.
    fn frames(&mut self, rbuf: &mut Vec<u8>) -> Next {
        let mut at = 0;
        let mut next = Next::Go;
        while matches!(next, Next::Go) {
            let avail = rbuf.get(at..).unwrap_or_default();
            match mqtt::frame_len(avail, self.max_in as usize) {
                Ok(None) => break,
                Ok(Some(n)) if n > avail.len() => {
                    rbuf.reserve(n - avail.len());
                    break;
                }
                Ok(Some(n)) => {
                    let now = Instant::now();
                    // A PUBLISH needs a token; without one it waits in the buffer.
                    if self.peer == Peer::Network
                        && avail.first().is_some_and(|b| b >> 4 == 3)
                        && !self.take_token(now)
                    {
                        break;
                    }
                    next = self.handle(avail.get(..n).unwrap_or_default(), now);
                    at += n;
                }
                Err(e) => next = close(e.reason()),
            }
        }
        rbuf.drain(..at);
        // Kept while it is not much larger than a burst needs: a publisher
        // sending fast reads many packets at once.
        if rbuf.capacity() > 64 * 1024 && rbuf.len() < 1024 {
            rbuf.shrink_to(1024);
        }
        next
    }

    /// The client's rate (`docs/modules/mqttsm.md`): `None` while it may go on,
    /// else when its next token comes.
    fn rate_pause(&mut self, now: Instant) -> Option<Instant> {
        self.refill(now);
        if self.tokens > 0 {
            self.flooding_since = None;
            return None;
        }
        self.flooding_since.get_or_insert(now);
        Some(now + self.per_token())
    }

    fn per_token(&self) -> Duration {
        Duration::from_micros(1_000_000 / u64::from(self.limits.rate.max(1)))
    }

    fn refill(&mut self, now: Instant) {
        let per = self.per_token().as_micros().max(1);
        let elapsed = now.saturating_duration_since(self.refilled).as_micros();
        let add = u32::try_from(elapsed / per).unwrap_or(u32::MAX);
        if add > 0 {
            self.tokens = self.tokens.saturating_add(add).min(self.limits.burst);
            self.refilled += self.per_token() * add;
            if self.tokens == self.limits.burst {
                self.refilled = now;
            }
        }
    }

    /// Takes a token for one PUBLISH; false when there is none.
    fn take_token(&mut self, now: Instant) -> bool {
        self.refill(now);
        if self.tokens == 0 {
            return false;
        }
        self.tokens -= 1;
        true
    }

    fn write(&mut self, p: &Packet<'_>) {
        let _ = mqtt::encode(p, self.version, &mut self.wbuf);
    }

    fn handle(&mut self, frame: &[u8], now: Instant) -> Next {
        let packet = match mqtt::decode(frame, Some(self.version)) {
            Ok(p) => p,
            Err(e) => return close(e.reason()),
        };
        let sid = self.sid;
        match packet {
            Packet::Publish(p) => self.publish(&p, now),
            Packet::PubAck(a) => {
                self.shared.state.borrow_mut().puback(sid, a.packet_id);
                Next::Go
            }
            Packet::PubRec(a) => {
                let rel = self.shared.state.borrow_mut().pubrec(sid, a.packet_id, a.code);
                if let Some(rel) = rel {
                    self.write(&Packet::PubRel(rel));
                }
                Next::Go
            }
            Packet::PubRel(a) => {
                let found = self.shared.state.borrow_mut().pubrel(sid, a.packet_id);
                let code = if found {
                    0
                } else {
                    reason::PACKET_IDENTIFIER_NOT_FOUND
                };
                self.write(&Packet::PubComp(Ack {
                    packet_id: a.packet_id,
                    code,
                    properties: Properties::default(),
                }));
                Next::Go
            }
            Packet::PubComp(a) => {
                self.shared.state.borrow_mut().pubcomp(sid, a.packet_id);
                Next::Go
            }
            Packet::Subscribe(s) => {
                let codes = self.shared.state.borrow_mut().subscribe(sid, &s, now);
                match codes {
                    Ok(codes) => {
                        self.write(&Packet::SubAck(SubAck {
                            packet_id: s.packet_id,
                            properties: Properties::default(),
                            codes: &codes,
                        }));
                        Next::Go
                    }
                    Err(code) => close(code),
                }
            }
            Packet::Unsubscribe(u) => {
                let codes = self.shared.state.borrow_mut().unsubscribe(sid, &u);
                self.write(&Packet::UnsubAck(UnsubAck {
                    packet_id: u.packet_id,
                    properties: Properties::default(),
                    codes: &codes,
                }));
                Next::Go
            }
            Packet::PingReq => {
                self.write(&Packet::PingResp);
                Next::Go
            }
            Packet::Disconnect(d) => {
                if let Some(e) = d.properties.session_expiry_interval
                    && let Err(code) = self.shared.state.borrow_mut().set_expiry_on_disconnect(sid, e)
                {
                    return close(code);
                }
                Next::Close {
                    clean: d.code != reason::DISCONNECT_WITH_WILL,
                    code: None,
                }
            }
            // A second CONNECT, enhanced authentication, or a packet only a server sends.
            _ => close(reason::PROTOCOL_ERROR),
        }
    }

    fn publish(&mut self, p: &Publish<'_>, now: Instant) -> Next {
        let v5 = self.version == Version::V5;
        // Topic aliases (MQTT 5, 3.3.2.3.4).
        let alias = p.properties.topic_alias;
        if let Some(a) = alias {
            if a == 0 || a > self.limits.topic_aliases {
                return close(reason::TOPIC_ALIAS_INVALID);
            }
            if !p.topic.is_empty() {
                let i = usize::from(a - 1);
                if self.aliases.len() <= i {
                    self.aliases.resize(i + 1, None);
                }
                if let Some(slot) = self.aliases.get_mut(i) {
                    *slot = Some(p.topic.into());
                }
            }
        }
        let topic_name: &str = if p.topic.is_empty() {
            match alias
                .and_then(|a| self.aliases.get(usize::from(a - 1)))
                .and_then(Option::as_deref)
            {
                Some(t) => t,
                None => return close(reason::PROTOCOL_ERROR),
            }
        } else {
            p.topic
        };
        let sid = self.sid;
        let pid = p.packet_id;
        match p.qos {
            QoS::AtMostOnce => match self.shared.state.borrow_mut().publish(sid, p, topic_name, now) {
                Ok(_) => Next::Go,
                Err(code) => close(code),
            },
            QoS::AtLeastOnce => {
                let r = self.shared.state.borrow_mut().publish(sid, p, topic_name, now);
                match r {
                    Ok(code) => {
                        let code = if v5 { code } else { 0 };
                        self.write(&Packet::PubAck(Ack {
                            packet_id: pid,
                            code,
                            properties: Properties::default(),
                        }));
                        Next::Go
                    }
                    Err(code) => close(code),
                }
            }
            QoS::ExactlyOnce => {
                let fresh = self.shared.state.borrow_mut().incoming_qos2(sid, pid);
                let code = match fresh {
                    Err(code) => return close(code),
                    Ok(false) => 0,
                    Ok(true) => {
                        let r = self.shared.state.borrow_mut().publish(sid, p, topic_name, now);
                        match r {
                            Err(code) => return close(code),
                            // A refusal ends the exchange: no PUBREL is to follow.
                            Ok(code) if code >= 0x80 => {
                                self.shared.state.borrow_mut().pubrel(sid, pid);
                                code
                            }
                            Ok(code) => code,
                        }
                    }
                };
                let code = if v5 { code } else { 0 };
                self.write(&Packet::PubRec(Ack {
                    packet_id: pid,
                    code,
                    properties: Properties::default(),
                }));
                Next::Go
            }
        }
    }
}
