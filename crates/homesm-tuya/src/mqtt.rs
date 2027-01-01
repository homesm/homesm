//! Tuya's push service: one MQTT 3.1.1 connection over TLS, subscribed to
//! the person's homes and devices, QoS 0. The packets are homesm-mqtt's, the
//! same as the broker's and HomeSM's own client's; the connection itself is
//! this module's, on the same rustls as its HTTPS.
//!
//! A session lasts as long as the login Tuya gave (about two hours); it
//! ends a minute before, and the module connects again with a new login.

use std::sync::Arc;
use std::time::Duration;

use homesm_mqtt::{
    Ack, Connect, Disconnect, Packet, Properties, QoS, SubOptions, Subscribe, SubscribeFilter, Version,
    decode, encode, frame_len,
};
use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::cloud::PushConfig;
use crate::https::is_local;

/// Seconds between pings when nothing else is sent.
pub const KEEP_ALIVE: u16 = 60;
/// The largest message taken.
pub const MAX_PACKET: usize = 64 * 1024;
/// Topics in one SUBSCRIBE, as Tuya's SDK sends them.
pub const TOPICS_PER_SUBSCRIBE: usize = 20;
/// Topics at most: two per home and one per device.
pub const MAX_TOPICS: usize = 512;

/// What the session tells the module.
#[derive(Debug)]
pub enum Up {
    Connected,
    Message(Vec<u8>),
}

/// Why a session ended.
#[derive(Debug, PartialEq, Eq)]
pub enum End {
    /// The login is about to run out: connect again at once.
    Renew,
    /// The broker refused the login: a new one is needed.
    Refused(String),
    /// The connection failed or broke: wait, then connect again.
    Broken(String),
}

struct Addr {
    tls: bool,
    host: String,
    port: u16,
}

fn parse(url: &str) -> Result<Addr, String> {
    let (tls, rest) = if let Some(r) = url
        .strip_prefix("ssl://")
        .or_else(|| url.strip_prefix("mqtts://"))
    {
        (true, r)
    } else if let Some(r) = url.strip_prefix("tcp://").or_else(|| url.strip_prefix("mqtt://")) {
        (false, r)
    } else {
        return Err(format!("{url} is not an MQTT address"));
    };
    let rest = rest.trim_end_matches('/');
    let (host, port) = match rest.rsplit_once(':') {
        Some((h, p)) => (h, p.parse().map_err(|_| format!("{url} has no valid port"))?),
        None => (rest, if tls { 8883 } else { 1883 }),
    };
    if host.is_empty()
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return Err(format!("{url} has no valid host"));
    }
    if !tls && !is_local(host) {
        return Err(format!("{host} must be reached over TLS"));
    }
    Ok(Addr {
        tls,
        host: host.to_owned(),
        port,
    })
}

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

/// One session: connects, subscribes `topics`, passes messages on, and
/// takes more topics from `more` while it runs.
pub async fn session(
    cfg: &PushConfig,
    tls: Option<Arc<rustls::ClientConfig>>,
    topics: Vec<String>,
    mut more: mpsc::Receiver<Vec<String>>,
    up: mpsc::Sender<Up>,
) -> End {
    let addr = match parse(&cfg.url) {
        Ok(a) => a,
        Err(e) => return End::Broken(e),
    };
    let tcp = match tokio::time::timeout(
        Duration::from_secs(10),
        TcpStream::connect((addr.host.as_str(), addr.port)),
    )
    .await
    {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => return End::Broken(format!("{} cannot be reached: {e}", addr.host)),
        Err(_) => return End::Broken(format!("{} did not answer", addr.host)),
    };
    let _ = tcp.set_nodelay(true);
    let mut io: Box<dyn Io> = if addr.tls {
        let Some(config) = tls else {
            return End::Broken("no root certificates for TLS".into());
        };
        let Ok(name) = ServerName::try_from(addr.host.clone()) else {
            return End::Broken(format!("{} is not a host name", addr.host));
        };
        match tokio_rustls::TlsConnector::from(config).connect(name, tcp).await {
            Ok(s) => Box::new(s),
            Err(e) => return End::Broken(format!("a secure connection to {} failed: {e}", addr.host)),
        }
    } else {
        Box::new(tcp)
    };
    let connect = Connect {
        version: Version::V311,
        clean_start: true,
        keep_alive: KEEP_ALIVE,
        properties: Properties::default(),
        client_id: &cfg.client_id,
        will: None,
        username: Some(&cfg.username),
        password: Some(cfg.password.as_bytes()),
    };
    if let Err(e) = send(&mut io, &Packet::Connect(Box::new(connect))).await {
        return End::Broken(e);
    }
    let mut buf: Vec<u8> = Vec::with_capacity(4096);
    match tokio::time::timeout(Duration::from_secs(10), read(&mut io, &mut buf)).await {
        Ok(Ok(In::ConnAck(0))) => {}
        Ok(Ok(In::ConnAck(code))) => {
            return End::Refused(format!(
                "Tuya's push service refused the login (return code {code})"
            ));
        }
        Ok(Ok(_)) => return End::Broken("Tuya's push service did not acknowledge the login".into()),
        Ok(Err(e)) => return End::Broken(e),
        Err(_) => return End::Broken("Tuya's push service did not answer the login".into()),
    }
    let mut pkid: u16 = 0;
    let mut subscribed = 0usize;
    if let Err(e) = subscribe(&mut io, &mut pkid, &topics, &mut subscribed).await {
        return End::Broken(e);
    }
    let _ = up.send(Up::Connected).await;
    let renew_at = Instant::now() + Duration::from_secs(cfg.expire_s.saturating_sub(60).max(60));
    let keep = Duration::from_secs(KEEP_ALIVE as u64);
    let mut last_sent = Instant::now();
    let mut last_heard = Instant::now();
    loop {
        let ping_at = last_sent + keep;
        let dead_at = last_heard + keep + keep / 2;
        tokio::select! {
            r = read(&mut io, &mut buf) => match r {
                Ok(In::Publish { qos, packet_id, payload }) => {
                    last_heard = Instant::now();
                    if qos != QoS::AtMostOnce
                        && packet_id != 0
                        && let Err(e) = send(&mut io, &Packet::PubAck(Ack::new(packet_id))).await
                    {
                        return End::Broken(e);
                    }
                    if up.send(Up::Message(payload)).await.is_err() {
                        return End::Broken("the module stopped".into());
                    }
                }
                Ok(In::Disconnect) => return End::Broken("Tuya's push service closed the connection".into()),
                Ok(_) => last_heard = Instant::now(),
                Err(e) => return End::Broken(e),
            },
            Some(t) = more.recv() => {
                if let Err(e) = subscribe(&mut io, &mut pkid, &t, &mut subscribed).await {
                    return End::Broken(e);
                }
                last_sent = Instant::now();
            }
            _ = tokio::time::sleep_until(ping_at) => {
                if let Err(e) = send(&mut io, &Packet::PingReq).await {
                    return End::Broken(e);
                }
                last_sent = Instant::now();
            }
            _ = tokio::time::sleep_until(dead_at) => {
                return End::Broken("Tuya's push service stopped answering".into());
            }
            _ = tokio::time::sleep_until(renew_at) => {
                let _ = send(&mut io, &Packet::Disconnect(Disconnect { code: 0, properties: Properties::default() })).await;
                return End::Renew;
            }
        }
    }
}

async fn subscribe(
    io: &mut Box<dyn Io>,
    pkid: &mut u16,
    topics: &[String],
    count: &mut usize,
) -> Result<(), String> {
    for chunk in topics.chunks(TOPICS_PER_SUBSCRIBE) {
        let room = MAX_TOPICS.saturating_sub(*count);
        let chunk = &chunk[..chunk.len().min(room)];
        if chunk.is_empty() {
            break;
        }
        *pkid = pkid.wrapping_add(1).max(1);
        let s = Subscribe {
            packet_id: *pkid,
            properties: Properties::default(),
            filters: chunk
                .iter()
                .map(|t| SubscribeFilter {
                    filter: t,
                    options: SubOptions::qos(QoS::AtMostOnce),
                })
                .collect(),
        };
        send(io, &Packet::Subscribe(s)).await?;
        *count += chunk.len();
    }
    Ok(())
}

async fn send(io: &mut Box<dyn Io>, p: &Packet<'_>) -> Result<(), String> {
    let mut b = Vec::with_capacity(64);
    encode(p, Version::V311, &mut b).map_err(|e| format!("an MQTT packet could not be written: {e}"))?;
    io.write_all(&b)
        .await
        .map_err(|e| format!("Tuya's push service: {e}"))?;
    io.flush().await.map_err(|e| format!("Tuya's push service: {e}"))
}

/// What the session reads, owned: a packet borrows from the buffer, which
/// moves on.
enum In {
    ConnAck(u8),
    Publish {
        qos: QoS,
        packet_id: u16,
        payload: Vec<u8>,
    },
    Disconnect,
    Other,
}

async fn read(io: &mut Box<dyn Io>, buf: &mut Vec<u8>) -> Result<In, String> {
    loop {
        // The packet's header and topic around a message of MAX_PACKET.
        match frame_len(buf, MAX_PACKET + 1024) {
            Ok(Some(n)) if n <= buf.len() => {
                let got = match decode(buf.get(..n).unwrap_or_default(), Some(Version::V311)) {
                    Ok(Packet::ConnAck(a)) => In::ConnAck(a.code),
                    Ok(Packet::Publish(p)) => In::Publish {
                        qos: p.qos,
                        packet_id: p.packet_id,
                        payload: p.payload.to_vec(),
                    },
                    Ok(Packet::Disconnect(_)) => In::Disconnect,
                    Ok(_) => In::Other,
                    Err(e) => return Err(format!("Tuya's push service sent what is not MQTT: {e}")),
                };
                buf.drain(..n);
                return Ok(got);
            }
            Ok(_) => {}
            Err(homesm_mqtt::Error::TooLarge) => {
                return Err("Tuya's push service sent a message larger than 64 KiB".into());
            }
            Err(e) => return Err(format!("Tuya's push service sent what is not MQTT: {e}")),
        }
        let mut chunk = [0u8; 4096];
        let n = io
            .read(&mut chunk)
            .await
            .map_err(|e| format!("Tuya's push service: {e}"))?;
        if n == 0 {
            return Err("Tuya's push service closed the connection".into());
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

/// The topics for some homes and devices: a device whose values come by
/// local number has `/pen`, the others `/sta`.
pub fn topics(cfg: &PushConfig, homes: &[String], devices: &[(String, bool)]) -> Vec<String> {
    let mut t: Vec<String> = homes
        .iter()
        .map(|h| cfg.home_topic.replace("{ownerId}", h))
        .collect();
    for (d, by_number) in devices {
        t.push(format!(
            "{}/{}",
            cfg.device_topic.replace("{devId}", d),
            if *by_number { "pen" } else { "sta" }
        ));
    }
    t
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn addresses_and_topics() {
        assert!(parse("ssl://m1.tuyaeu.com:8883").unwrap().tls);
        assert_eq!(parse("ssl://m1.tuyaeu.com").unwrap().port, 8883);
        assert!(parse("tcp://127.0.0.1:1883").is_ok());
        assert!(
            parse("tcp://m1.tuyaeu.com:1883").is_err(),
            "plain MQTT only on this machine"
        );
        let cfg = PushConfig {
            url: "ssl://x:8883".into(),
            client_id: "c".into(),
            username: "u".into(),
            password: "p".into(),
            expire_s: 7200,
            home_topic: "cloud/token/in/{ownerId}".into(),
            device_topic: "cloud/token/in/{devId}".into(),
        };
        assert_eq!(
            topics(&cfg, &["h1".into()], &[("d1".into(), true), ("d2".into(), false)]),
            [
                "cloud/token/in/h1",
                "cloud/token/in/d1/pen",
                "cloud/token/in/d2/sta"
            ]
        );
    }
}
