//! A device reached at home: one TCP connection to its port 6668, held
//! open, with the session key of 3.4 and 3.5 agreed first; its values
//! asked once, then pushed by the device; a heartbeat every 10 seconds,
//! which the devices need to keep the connection (`docs/modules/tuya.md`,
//! "At home"). And the broadcasts by which devices say where they are.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::crypto::Key;
use crate::frame::{Codec, DecodeError, Frame, Version, cmd, decode_broadcast};

/// The devices' port.
pub const PORT: u16 = 6668;
/// The broadcast ports: 3.1 in the clear, 3.3 and later encrypted, and 3.5's
/// answers to a question.
pub const BROADCAST_PORTS: [u16; 3] = [6666, 6667, 7000];
pub const HEARTBEAT: Duration = Duration::from_secs(10);
/// Nothing heard for this long: the connection is gone.
pub const SILENCE: Duration = Duration::from_secs(30);
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Commands waiting for one device's connection.
pub const QUEUE: usize = 16;

#[derive(Clone)]
pub struct Target {
    pub id: String,
    pub addr: SocketAddr,
    pub version: Version,
    pub key: Key,
    /// The local numbers the device has, for devices that must be asked for
    /// them by name.
    pub dps: Vec<u32>,
}

/// A command for the device: values by local number.
#[derive(Debug)]
pub struct Set {
    pub op: String,
    pub dps: Map<String, Value>,
}

#[derive(Debug)]
pub enum Note {
    Up {
        id: String,
    },
    /// Values by local number; `pushed` when the device sent them by itself
    /// (not as the answer to a question).
    Values {
        id: String,
        values: Vec<(u32, Value)>,
        pushed: bool,
    },
    /// A command went out (`Ok`), or the device refused it.
    Sent {
        op: String,
        result: Result<(), String>,
    },
    Down {
        id: String,
        why: String,
        key: bool,
    },
}

fn secs() -> i64 {
    homesm_base::time::now_ms() / 1000
}

fn query(t: &Target, device22: bool) -> (u32, Vec<u8>) {
    let id = &t.id;
    match t.version {
        Version::V33 if device22 => {
            let dps: Map<String, Value> = t.dps.iter().map(|d| (d.to_string(), Value::Null)).collect();
            let j = json!({ "devId": id, "uid": id, "t": secs().to_string(), "dps": dps });
            (cmd::CONTROL_NEW, j.to_string().into_bytes())
        }
        Version::V33 => {
            let j = json!({ "gwId": id, "devId": id, "uid": id, "t": secs().to_string() });
            (cmd::DP_QUERY, j.to_string().into_bytes())
        }
        _ => (cmd::DP_QUERY_NEW, b"{}".to_vec()),
    }
}

fn control(t: &Target, dps: &Map<String, Value>) -> (u32, Vec<u8>) {
    let id = &t.id;
    match t.version {
        Version::V33 => {
            let j = json!({ "devId": id, "uid": id, "t": secs().to_string(), "dps": dps });
            (cmd::CONTROL, j.to_string().into_bytes())
        }
        _ => {
            let j = json!({ "protocol": 5, "t": secs(), "data": { "dps": dps } });
            (cmd::CONTROL_NEW, j.to_string().into_bytes())
        }
    }
}

fn heartbeat(t: &Target) -> Vec<u8> {
    json!({ "gwId": t.id, "devId": t.id }).to_string().into_bytes()
}

/// The values in a device's JSON: `dps` at the top (3.3) or in `data`.
pub fn values(payload: &[u8]) -> Option<Vec<(u32, Value)>> {
    let v: Value = serde_json::from_slice(payload).ok()?;
    let dps = v
        .get("dps")
        .or_else(|| v.get("data").and_then(|d| d.get("dps")))?
        .as_object()?;
    Some(
        dps.iter()
            .take(128)
            .filter_map(|(k, v)| Some((k.parse::<u32>().ok()?, v.clone())))
            .collect(),
    )
}

struct Conn {
    stream: TcpStream,
    codec: Codec,
    buf: Vec<u8>,
}

impl Conn {
    async fn send(&mut self, command: u32, payload: &[u8]) -> Result<(), String> {
        let f = self.codec.encode(command, payload);
        self.stream
            .write_all(&f)
            .await
            .map_err(|e| format!("the connection broke: {e}"))
    }

    async fn read(&mut self) -> Result<Frame, DecodeError> {
        loop {
            if let Some(n) = Codec::frame_len(&self.buf)?
                && self.buf.len() >= n
            {
                let f: Vec<u8> = self.buf.drain(..n).collect();
                return self.codec.decode(&f);
            }
            let mut chunk = [0u8; 2048];
            let n = self
                .stream
                .read(&mut chunk)
                .await
                .map_err(|_| DecodeError::Broken("the connection broke"))?;
            if n == 0 {
                return Err(DecodeError::Broken("the device closed the connection"));
            }
            self.buf.extend_from_slice(&chunk[..n]);
        }
    }
}

/// Connects, agrees the session key, asks for the values, and then keeps
/// the connection until it breaks or the module drops `rx`.
pub async fn run(t: Target, mut rx: mpsc::Receiver<Set>, up: mpsc::Sender<Note>) {
    let id = t.id.clone();
    let end = |why: String, key: bool| Note::Down {
        id: id.clone(),
        why,
        key,
    };
    let stream = match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(t.addr)).await {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            let _ = up
                .send(end(format!("{} cannot be reached: {e}", t.addr.ip()), false))
                .await;
            return;
        }
        Err(_) => {
            let _ = up
                .send(end(format!("{} did not answer", t.addr.ip()), false))
                .await;
            return;
        }
    };
    let _ = stream.set_nodelay(true);
    let mut c = Conn {
        stream,
        codec: Codec::new(t.version, t.key),
        buf: Vec::with_capacity(1024),
    };
    if t.version.negotiates() {
        let nonce: [u8; 16] = crate::crypto::random();
        let start = c.codec.start(&nonce);
        let r = async {
            c.stream
                .write_all(&start)
                .await
                .map_err(|_| DecodeError::Broken("the connection broke"))?;
            let answer = c.read().await?;
            let fin = c.codec.finish(&nonce, &answer)?;
            c.stream
                .write_all(&fin)
                .await
                .map_err(|_| DecodeError::Broken("the connection broke"))
        };
        match tokio::time::timeout(CONNECT_TIMEOUT, r).await {
            Ok(Ok(())) => {}
            Ok(Err(DecodeError::Key(why))) => {
                let _ = up.send(end(why.to_owned(), true)).await;
                return;
            }
            Ok(Err(DecodeError::Broken(why))) => {
                let _ = up.send(end(why.to_owned(), false)).await;
                return;
            }
            Err(_) => {
                let _ = up
                    .send(end(
                        "the device did not finish the session handshake".into(),
                        false,
                    ))
                    .await;
                return;
            }
        }
    }
    let mut device22 = false;
    let (qc, qp) = query(&t, device22);
    if let Err(e) = c.send(qc, &qp).await {
        let _ = up.send(end(e, false)).await;
        return;
    }
    let mut announced = false;
    let mut waiting: Vec<(u32, String)> = Vec::new();
    let mut last_heard = Instant::now();
    let mut next_beat = Instant::now() + HEARTBEAT;
    loop {
        tokio::select! {
            f = c.read() => {
                let f = match f {
                    Ok(f) => f,
                    Err(DecodeError::Key(why)) => {
                        let _ = up.send(end(why.to_owned(), true)).await;
                        return;
                    }
                    Err(DecodeError::Broken(why)) => {
                        let _ = up.send(end(why.to_owned(), false)).await;
                        return;
                    }
                };
                last_heard = Instant::now();
                if !announced {
                    announced = true;
                    let _ = up.send(Note::Up { id: id.clone() }).await;
                }
                if t.version == Version::V33 && !device22 && f.payload.windows(12).any(|w| w == b"data unvalid") {
                    // Devices of this kind are asked for their values by name.
                    device22 = true;
                    let (qc, qp) = query(&t, true);
                    if let Err(e) = c.send(qc, &qp).await {
                        let _ = up.send(end(e, false)).await;
                        return;
                    }
                    continue;
                }
                // 3.3 and 3.4 answer with the command's sequence number;
                // 3.5 counts its own, so its answers go to the oldest command.
                if matches!(f.cmd, cmd::CONTROL | cmd::CONTROL_NEW)
                    && let Some(i) = waiting.iter().position(|(seq, _)| *seq == f.seq).or((!waiting.is_empty()).then_some(0))
                {
                    let (_, op) = waiting.remove(i);
                    let result = match f.retcode {
                        Some(0) | None => Ok(()),
                        Some(r) => Err(format!("the device refused it (code {r})")),
                    };
                    let _ = up.send(Note::Sent { op, result }).await;
                }
                if let Some(v) = values(&f.payload).filter(|v| !v.is_empty()) {
                    let pushed = f.cmd == cmd::STATUS;
                    let _ = up.send(Note::Values { id: id.clone(), values: v, pushed }).await;
                }
            }
            s = rx.recv() => {
                let Some(s) = s else { return };
                let (cc, cp) = control(&t, &s.dps);
                let seq = c.codec_seq();
                match c.send(cc, &cp).await {
                    Ok(()) => {
                        waiting.push((seq, s.op));
                        if waiting.len() > QUEUE {
                            let (_, op) = waiting.remove(0);
                            let _ = up.send(Note::Sent { op, result: Ok(()) }).await;
                        }
                    }
                    Err(e) => {
                        let _ = up.send(Note::Sent { op: s.op, result: Err(e.clone()) }).await;
                        let _ = up.send(end(e, false)).await;
                        return;
                    }
                }
                next_beat = Instant::now() + HEARTBEAT;
            }
            _ = tokio::time::sleep_until(next_beat) => {
                if let Err(e) = c.send(cmd::HEART_BEAT, &heartbeat(&t)).await {
                    let _ = up.send(end(e, false)).await;
                    return;
                }
                next_beat = Instant::now() + HEARTBEAT;
            }
            _ = tokio::time::sleep_until(last_heard + SILENCE) => {
                let _ = up.send(end("the device stopped answering".into(), false)).await;
                return;
            }
        }
    }
}

impl Conn {
    fn codec_seq(&self) -> u32 {
        self.codec.next_seq()
    }
}

/// A device that said where it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heard {
    pub id: String,
    pub ip: IpAddr,
    pub version: Option<Version>,
}

/// Reads one broadcast.
pub fn heard(data: &[u8], from: IpAddr) -> Option<Heard> {
    let json = decode_broadcast(data)?;
    let v: Value = serde_json::from_slice(&json).ok()?;
    let id = v["gwId"].as_str().or_else(|| v["devId"].as_str())?.to_owned();
    if !crate::cloud::valid_id(&id) {
        return None;
    }
    // The address the device gives, where it is one; else the sender's.
    let ip = v["ip"].as_str().and_then(|s| s.parse().ok()).unwrap_or(from);
    Some(Heard {
        id,
        ip,
        version: v["version"].as_str().and_then(Version::parse),
    })
}

/// A socket for broadcasts on a port other programs may also listen on.
pub fn broadcast_socket(port: u16) -> std::io::Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.set_reuse_address(true)?;
    #[cfg(all(unix, not(target_os = "solaris"), not(target_os = "illumos")))]
    s.set_reuse_port(true)?;
    s.set_broadcast(true)?;
    s.set_nonblocking(true)?;
    s.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)).into())?;
    UdpSocket::from_std(s.into())
}

/// Listens on a broadcast port and passes on what is heard.
pub async fn listen(sock: UdpSocket, up: mpsc::Sender<Heard>) {
    let mut buf = [0u8; 2048];
    loop {
        let Ok((n, from)) = sock.recv_from(&mut buf).await else {
            tokio::time::sleep(Duration::from_secs(1)).await;
            continue;
        };
        if let Some(h) = heard(&buf[..n], from.ip())
            && up.send(h).await.is_err()
        {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn values_in_both_shapes() {
        assert_eq!(
            values(br#"{"devId":"x","dps":{"1":true,"20":5}}"#).unwrap(),
            vec![(1, json!(true)), (20, json!(5))]
        );
        assert_eq!(
            values(br#"{"protocol":4,"t":1,"data":{"dps":{"1":false}}}"#).unwrap(),
            vec![(1, json!(false))]
        );
        assert!(values(b"not json").is_none());
    }

    #[test]
    fn broadcasts_name_the_device() {
        let key = crate::crypto::md5(b"yGAdlopoPVldABfn");
        let json = br#"{"ip":"192.168.1.40","gwId":"bf0123456789abcdefgh","active":2,"encrypt":true,"productKey":"k","version":"3.4"}"#;
        let f = crate::frame::frame_55aa(
            0,
            cmd::UDP_NEW,
            Some(0),
            &crate::crypto::ecb_encrypt(&key, json),
            None,
        );
        let h = heard(&f, "10.0.0.9".parse().unwrap()).unwrap();
        assert_eq!(h.id, "bf0123456789abcdefgh");
        assert_eq!(h.ip, "192.168.1.40".parse::<IpAddr>().unwrap());
        assert_eq!(h.version, Some(Version::V34));
    }
}
