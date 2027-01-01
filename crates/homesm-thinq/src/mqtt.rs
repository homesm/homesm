//! LG's push service: one MQTT 3.1.1 connection over TLS to the server LG
//! names (AWS IoT, port 8883), with the client certificate LG signed for
//! this installation, subscribed at QoS 1 to the one topic LG gave it. The
//! packets are homesm-mqtt's, the same as the broker's and HomeSM's own
//! client's; the connection is this module's own, on the same rustls as its
//! HTTPS.

use std::sync::Arc;
use std::time::Duration;

use homesm_mqtt::{
    Ack, Connect, Packet, Properties, QoS, SubOptions, Subscribe, SubscribeFilter, Version, decode, encode,
    frame_len,
};
use rustls::pki_types::{PrivateKeyDer, ServerName};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::Instant;

/// Seconds between pings when nothing else is sent.
pub const KEEP_ALIVE: u16 = 60;
/// The largest message taken.
pub const MAX_PACKET: usize = 64 * 1024;

/// What the session tells the module.
#[derive(Debug)]
pub enum Up {
    Connected,
    Message(Vec<u8>),
}

/// Why a session ended.
#[derive(Debug, PartialEq, Eq)]
pub enum End {
    /// The server refused this client (its certificate): a new one is needed.
    Refused(String),
    /// The connection failed or broke: wait, then connect again.
    Broken(String),
}

struct Addr {
    tls: bool,
    host: String,
    port: u16,
}

fn is_local(host: &str) -> bool {
    host == "localhost" || host.starts_with("127.")
}

fn parse(url: &str) -> Result<Addr, String> {
    let (tls, rest) = if let Some(r) = url
        .strip_prefix("mqtts://")
        .or_else(|| url.strip_prefix("ssl://"))
    {
        (true, r)
    } else if let Some(r) = url.strip_prefix("mqtt://").or_else(|| url.strip_prefix("tcp://")) {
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

/// TLS with the machine's root certificates and the client certificate.
pub fn tls(certificates: Vec<Vec<u8>>, key: Vec<u8>) -> Result<Arc<rustls::ClientConfig>, String> {
    let found = rustls_native_certs::load_native_certs();
    let mut roots = rustls::RootCertStore::empty();
    let (added, _) = roots.add_parsable_certificates(found.certs);
    if added == 0 {
        return Err(
            "this machine has no root certificates (a package such as ca-certificates gives them)".into(),
        );
    }
    if certificates.is_empty() {
        return Err("LG's client certificate cannot be read".into());
    }
    let certs = certificates.into_iter().map(Into::into).collect();
    homesm_tls::Link::Outside
        .client()
        .map_err(|e| format!("TLS cannot be set up: {e}"))?
        .with_root_certificates(roots)
        .with_client_auth_cert(certs, PrivateKeyDer::Pkcs8(key.into()))
        .map(Arc::new)
        .map_err(|e| format!("the client certificate was refused: {e}"))
}

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

/// One session: connects, subscribes the topic, passes messages on.
pub async fn session(
    url: &str,
    tls: Option<Arc<rustls::ClientConfig>>,
    client_id: &str,
    topic: &str,
    up: mpsc::Sender<Up>,
) -> End {
    let addr = match parse(url) {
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
            return End::Broken("no client certificate for LG's push service".into());
        };
        let Ok(name) = ServerName::try_from(addr.host.clone()) else {
            return End::Broken(format!("{} is not a host name", addr.host));
        };
        match tokio::time::timeout(
            Duration::from_secs(20),
            tokio_rustls::TlsConnector::from(config).connect(name, tcp),
        )
        .await
        {
            Ok(Ok(s)) => Box::new(s),
            Ok(Err(e)) => return End::Refused(format!("LG's push service refused the connection: {e}")),
            Err(_) => return End::Broken(format!("{} did not finish the secure connection", addr.host)),
        }
    } else {
        Box::new(tcp)
    };
    // A lasting session, so that messages sent while it was away still come.
    let connect = Connect {
        version: Version::V311,
        clean_start: false,
        keep_alive: KEEP_ALIVE,
        properties: Properties::default(),
        client_id,
        will: None,
        username: None,
        password: None,
    };
    if let Err(e) = send(&mut io, &Packet::Connect(Box::new(connect))).await {
        return End::Broken(e);
    }
    let mut buf: Vec<u8> = Vec::with_capacity(4096);
    match tokio::time::timeout(Duration::from_secs(10), read(&mut io, &mut buf)).await {
        Ok(Ok(In::ConnAck(0))) => {}
        Ok(Ok(In::ConnAck(code))) => {
            return End::Refused(format!(
                "LG's push service refused the client (return code {code})"
            ));
        }
        Ok(Ok(_)) => return End::Broken("LG's push service did not acknowledge the connection".into()),
        Ok(Err(e)) => return End::Broken(e),
        Err(_) => return End::Broken("LG's push service did not answer".into()),
    }
    let s = Subscribe {
        packet_id: 1,
        properties: Properties::default(),
        filters: vec![SubscribeFilter {
            filter: topic,
            options: SubOptions::qos(QoS::AtLeastOnce),
        }],
    };
    if let Err(e) = send(&mut io, &Packet::Subscribe(s)).await {
        return End::Broken(e);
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
                Ok(In::Publish { qos, packet_id, payload }) => {
                    last_heard = Instant::now();
                    if qos != QoS::AtMostOnce && packet_id != 0 {
                        if let Err(e) = send(&mut io, &Packet::PubAck(Ack::new(packet_id))).await {
                            return End::Broken(e);
                        }
                        last_sent = Instant::now();
                    }
                    if up.send(Up::Message(payload)).await.is_err() {
                        return End::Broken("the module stopped".into());
                    }
                }
                Ok(In::Disconnect) => return End::Broken("LG's push service closed the connection".into()),
                Ok(_) => last_heard = Instant::now(),
                Err(e) => return End::Broken(e),
            },
            _ = tokio::time::sleep_until(ping_at) => {
                if let Err(e) = send(&mut io, &Packet::PingReq).await {
                    return End::Broken(e);
                }
                last_sent = Instant::now();
            }
            _ = tokio::time::sleep_until(dead_at) => {
                return End::Broken("LG's push service stopped answering".into());
            }
        }
    }
}

async fn send(io: &mut Box<dyn Io>, p: &Packet<'_>) -> Result<(), String> {
    let mut b = Vec::with_capacity(64);
    encode(p, Version::V311, &mut b).map_err(|e| format!("an MQTT packet could not be written: {e}"))?;
    io.write_all(&b)
        .await
        .map_err(|e| format!("LG's push service: {e}"))?;
    io.flush().await.map_err(|e| format!("LG's push service: {e}"))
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
                    Err(e) => return Err(format!("LG's push service sent what is not MQTT: {e}")),
                };
                buf.drain(..n);
                return Ok(got);
            }
            Ok(_) => {}
            Err(homesm_mqtt::Error::TooLarge) => {
                return Err("LG's push service sent a message larger than 64 KiB".into());
            }
            Err(e) => return Err(format!("LG's push service sent what is not MQTT: {e}")),
        }
        let mut chunk = [0u8; 4096];
        let n = io
            .read(&mut chunk)
            .await
            .map_err(|e| format!("LG's push service: {e}"))?;
        if n == 0 {
            return Err("LG's push service closed the connection".into());
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert!(
            parse("mqtts://a-ats.iot.eu-west-1.amazonaws.com:8883").is_ok_and(|a| a.tls && a.port == 8883)
        );
        assert!(parse("mqtts://a.example.com").is_ok_and(|a| a.port == 8883));
        assert!(parse("mqtt://127.0.0.1:1883").is_ok());
        assert!(
            parse("mqtt://broker.example.com:1883").is_err(),
            "plain MQTT only on this machine"
        );
        assert!(parse("https://x").is_err());
    }
}
