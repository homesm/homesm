//! Roborock's broker: one MQTT 3.1.1 connection over TLS for the account,
//! subscribed to each robot's topic `rr/m/o/<u>/<user>/<duid>`; requests
//! through the cloud are published to `rr/m/i/<u>/<user>/<duid>`. QoS 0, a
//! ping every 45 seconds. The packets are homesm-mqtt's, the same as the
//! broker's and HomeSM's own client's, on the module kit's TLS connection.

use std::time::Duration;

use homesm_modkit::https::Client;
use homesm_mqtt::{
    Ack, Connect, Packet, Properties, Publish, QoS, SubOptions, Subscribe, SubscribeFilter, Version, decode,
    encode, frame_len,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::Instant;

/// Seconds between pings when nothing else is sent.
pub const KEEP_ALIVE: u16 = 45;
/// The largest message taken.
pub const MAX_PACKET: usize = 64 * 1024;

/// Where and as whom the session connects.
#[derive(Debug, Clone)]
pub struct Login {
    pub url: String,
    pub client_id: String,
    pub username: String,
    pub password: String,
}

#[derive(Debug)]
pub enum Up {
    Connected,
    Message { topic: String, payload: Vec<u8> },
}

/// Why a session ended.
#[derive(Debug, PartialEq, Eq)]
pub enum End {
    /// The broker refused the login.
    Refused(String),
    /// The connection failed or broke.
    Broken(String),
}

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

fn parse(url: &str) -> Result<(bool, String, u16), String> {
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
    if !tls && !homesm_modkit::https::is_loopback(host) {
        return Err(format!("{host} must be reached over TLS"));
    }
    Ok((tls, host.to_owned(), port))
}

/// One session: connects, subscribes `topics`, passes messages on, and
/// publishes what `out` gives.
pub async fn session(
    login: &Login,
    topics: Vec<String>,
    mut out: mpsc::Receiver<(String, Vec<u8>)>,
    up: mpsc::Sender<Up>,
) -> End {
    let (tls, host, port) = match parse(&login.url) {
        Ok(a) => a,
        Err(e) => return End::Broken(e),
    };
    let tcp = match tokio::time::timeout(Duration::from_secs(10), TcpStream::connect((host.as_str(), port)))
        .await
    {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => return End::Broken(format!("{host} cannot be reached: {e}")),
        Err(_) => return End::Broken(format!("{host} did not answer")),
    };
    let _ = tcp.set_nodelay(true);
    let mut io: Box<dyn Io> = if tls {
        match Client::new(Vec::new()).secure(&host, tcp).await {
            Ok(s) => Box::new(s),
            Err(e) => return End::Broken(e),
        }
    } else {
        Box::new(tcp)
    };
    let connect = Connect {
        version: Version::V311,
        clean_start: true,
        keep_alive: KEEP_ALIVE,
        properties: Properties::default(),
        client_id: &login.client_id,
        will: None,
        username: Some(&login.username),
        password: Some(login.password.as_bytes()),
    };
    if let Err(e) = send(&mut io, &Packet::Connect(Box::new(connect))).await {
        return End::Broken(e);
    }
    let mut buf: Vec<u8> = Vec::with_capacity(4096);
    match tokio::time::timeout(Duration::from_secs(10), read(&mut io, &mut buf)).await {
        Ok(Ok(In::ConnAck(0))) => {}
        Ok(Ok(In::ConnAck(code))) => {
            return End::Refused(format!(
                "Roborock's broker refused the login (return code {code})"
            ));
        }
        Ok(Ok(_)) => return End::Broken("Roborock's broker did not acknowledge the login".into()),
        Ok(Err(e)) => return End::Broken(e),
        Err(_) => return End::Broken("Roborock's broker did not answer the login".into()),
    }
    let mut pkid: u16 = 0;
    for chunk in topics.chunks(10) {
        pkid = pkid.wrapping_add(1).max(1);
        let s = Subscribe {
            packet_id: pkid,
            properties: Properties::default(),
            filters: chunk
                .iter()
                .map(|t| SubscribeFilter {
                    filter: t,
                    options: SubOptions::qos(QoS::AtMostOnce),
                })
                .collect(),
        };
        if let Err(e) = send(&mut io, &Packet::Subscribe(s)).await {
            return End::Broken(e);
        }
    }
    let _ = up.send(Up::Connected).await;
    let keep = Duration::from_secs(KEEP_ALIVE as u64);
    let mut last_sent = Instant::now();
    let mut last_heard = Instant::now();
    loop {
        let ping_at = last_sent + keep;
        let dead_at = last_heard + keep + keep / 2;
        tokio::select! {
            r = read(&mut io, &mut buf) => match r {
                Ok(In::Publish { qos, packet_id, topic, payload }) => {
                    last_heard = Instant::now();
                    if qos != QoS::AtMostOnce
                        && packet_id != 0
                        && let Err(e) = send(&mut io, &Packet::PubAck(Ack::new(packet_id))).await
                    {
                        return End::Broken(e);
                    }
                    let m = Up::Message { topic, payload };
                    if up.send(m).await.is_err() {
                        return End::Broken("the module stopped".into());
                    }
                }
                Ok(In::Disconnect) => return End::Broken("Roborock's broker closed the connection".into()),
                Ok(_) => last_heard = Instant::now(),
                Err(e) => return End::Broken(e),
            },
            m = out.recv() => {
                let Some((topic, payload)) = m else { return End::Broken("the module stopped".into()) };
                let p = Publish {
                    dup: false,
                    qos: QoS::AtMostOnce,
                    retain: false,
                    topic: &topic,
                    packet_id: 0,
                    properties: Properties::default(),
                    payload: &payload,
                };
                if let Err(e) = send(&mut io, &Packet::Publish(p)).await {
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
                return End::Broken("Roborock's broker stopped answering".into());
            }
        }
    }
}

async fn send(io: &mut Box<dyn Io>, p: &Packet<'_>) -> Result<(), String> {
    let mut b = Vec::with_capacity(64);
    encode(p, Version::V311, &mut b).map_err(|e| format!("an MQTT packet could not be written: {e}"))?;
    io.write_all(&b)
        .await
        .map_err(|e| format!("Roborock's broker: {e}"))?;
    io.flush().await.map_err(|e| format!("Roborock's broker: {e}"))
}

/// What the session reads, owned: a packet borrows from the buffer, which
/// moves on.
enum In {
    ConnAck(u8),
    Publish {
        qos: QoS,
        packet_id: u16,
        topic: String,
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
                        topic: p.topic.to_owned(),
                        payload: p.payload.to_vec(),
                    },
                    Ok(Packet::Disconnect(_)) => In::Disconnect,
                    Ok(_) => In::Other,
                    Err(e) => return Err(format!("Roborock's broker sent what is not MQTT: {e}")),
                };
                buf.drain(..n);
                return Ok(got);
            }
            Ok(_) => {}
            Err(homesm_mqtt::Error::TooLarge) => {
                return Err("Roborock's broker sent a message larger than 64 KiB".into());
            }
            Err(e) => return Err(format!("Roborock's broker sent what is not MQTT: {e}")),
        }
        let mut chunk = [0u8; 4096];
        let n = io
            .read(&mut chunk)
            .await
            .map_err(|e| format!("Roborock's broker: {e}"))?;
        if n == 0 {
            return Err("Roborock's broker closed the connection".into());
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(
            parse("ssl://mqtt-eu-3.roborock.com:8883"),
            Ok((true, "mqtt-eu-3.roborock.com".into(), 8883))
        );
        assert_eq!(
            parse("tcp://127.0.0.1:1884"),
            Ok((false, "127.0.0.1".into(), 1884))
        );
        assert!(
            parse("tcp://mqtt.example.com:1883").is_err(),
            "plain only on this machine"
        );
        assert!(parse("http://x").is_err());
    }
}
