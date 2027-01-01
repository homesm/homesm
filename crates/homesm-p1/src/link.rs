//! A meter's connection, a task of its own: a serial port or a bridge read
//! as a stream of telegrams, or HomeWizard's API asked on an exact timer
//! (API v2 on one TLS connection kept open).
//! Each telegram that passes its check goes to the module as a measurement;
//! each that fails is counted; a connection that is lost, cannot be opened
//! or brings no telegram for a while is told, and tried again after 5 s,
//! then 30 s, then every minute.

use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::dsmr::{self, Bad, Framer};
use crate::homewizard;
use crate::measure::Measurement;
use crate::store::Link;

/// The pauses before a connection is tried again, as many times the first
/// (5 s): the first, the second, and every one after them.
const PAUSES: [u32; 3] = [1, 6, 12];
/// A read of the stream at most.
const CHUNK: usize = 4096;

/// What a connection tells the module.
#[derive(Debug)]
pub enum FromLink {
    Telegram { id: String, m: Box<Measurement> },
    Dropped { id: String, bad: Bad, n: u32 },
    Down { id: String, why: String },
}

/// How long things take (shorter in tests).
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// No telegram for this long and the connection is opened again.
    pub silence: Duration,
    /// The first pause before trying again; later ones as [`PAUSES`] say.
    pub retry: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            silence: Duration::from_secs(60),
            retry: Duration::from_secs(5),
        }
    }
}

impl Timing {
    fn pause(&self, failures: usize) -> Duration {
        self.retry * PAUSES[failures.clamp(1, PAUSES.len()) - 1]
    }
}

/// Starts a meter's connection; `token` is a HomeWizard P1 meter's API v2
/// token, none when it is missing.
pub fn spawn(
    id: String,
    link: Link,
    token: Option<String>,
    tx: mpsc::Sender<FromLink>,
    timing: Timing,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        match link.way(token) {
            Some(way) => poll(id, way, tx, timing).await,
            None => stream(id, link, tx, timing).await,
        }
    })
}

/// Opens the stream of a serial port or a bridge.
async fn open(link: &Link) -> Result<Box<dyn AsyncRead + Send + Unpin>, String> {
    match link {
        Link::Serial { port, baud, framing } => {
            let path = std::path::Path::new(port);
            let settings = homesm_serial::Settings::parse(*baud, framing)
                .ok_or_else(|| format!("{baud} baud {framing} is not a framing a port is opened with"))?;
            // Never a port another program holds (a Zigbee or Z-Wave stick's),
            // and held alone while it is read.
            homesm_serial::open_exclusive(path, settings)
                .map(|s| Box::new(s) as Box<dyn AsyncRead + Send + Unpin>)
                .map_err(|e| homesm_serial::explain(path, &e))
        }
        Link::Bridge { host, port } => {
            let at = homesm_modkit::local::Target::plain(host.clone(), *port).authority();
            match tokio::time::timeout(
                Duration::from_secs(5),
                tokio::net::TcpStream::connect((host.as_str(), *port)),
            )
            .await
            {
                Ok(Ok(s)) => Ok(Box::new(s)),
                Ok(Err(e)) => Err(format!("the bridge at {at} cannot be reached: {e}")),
                Err(_) => Err(format!("the bridge at {at} did not answer within 5 seconds")),
            }
        }
        Link::HomeWizard { .. } => Err("HomeWizard's API is no stream".into()),
    }
}

/// Reads telegrams from a serial port or a bridge until the task is stopped.
async fn stream(id: String, link: Link, tx: mpsc::Sender<FromLink>, timing: Timing) {
    let mut failures = 0usize;
    loop {
        let why = match open(&link).await {
            Err(why) => why,
            Ok(mut r) => {
                let why = read(&id, &mut r, &tx, timing.silence, &mut failures).await;
                if tx.is_closed() {
                    return;
                }
                why
            }
        };
        failures += 1;
        if tx.send(FromLink::Down { id: id.clone(), why }).await.is_err() {
            return;
        }
        tokio::time::sleep(timing.pause(failures)).await;
    }
}

/// Reads one opened stream until it ends, fails or is silent too long: why.
async fn read<R: AsyncRead + Unpin>(
    id: &str,
    r: &mut R,
    tx: &mpsc::Sender<FromLink>,
    silence: Duration,
    failures: &mut usize,
) -> String {
    let mut framer = Framer::default();
    let mut buf = vec![0u8; CHUNK];
    let mut last = Instant::now();
    loop {
        let left = silence.saturating_sub(last.elapsed());
        let n = match tokio::time::timeout(left, r.read(&mut buf)).await {
            Err(_) => return format!("no telegram came for {} seconds", silence.as_secs().max(1)),
            Ok(Ok(0)) => return "the connection was closed".into(),
            Ok(Err(e)) => return format!("reading failed: {e}"),
            Ok(Ok(n)) => n,
        };
        for f in framer.push(&buf[..n]) {
            match dsmr::check(&f) {
                Ok(m) => {
                    last = Instant::now();
                    *failures = 0;
                    if m.is_empty() {
                        continue;
                    }
                    let sent = tx
                        .send(FromLink::Telegram {
                            id: id.to_owned(),
                            m: Box::new(m),
                        })
                        .await;
                    if sent.is_err() {
                        return "stopped".into();
                    }
                }
                Err(bad) => {
                    let _ = tx
                        .send(FromLink::Dropped {
                            id: id.to_owned(),
                            bad,
                            n: 1,
                        })
                        .await;
                }
            }
        }
        let lost = framer.take_lost();
        if lost > 0 {
            let _ = tx
                .send(FromLink::Dropped {
                    id: id.to_owned(),
                    bad: Bad::Damaged,
                    n: lost,
                })
                .await;
        }
    }
}

/// How often HomeWizard's P1 meter is asked: every second for a DSMR 5
/// meter, which tells its power every second, every 10 s for an older one.
pub fn interval_for(m: &Measurement) -> Duration {
    let five = m
        .version
        .as_deref()
        .and_then(|v| v.split('.').next())
        .and_then(|v| v.parse::<u32>().ok())
        .is_none_or(|v| v >= 5);
    if five {
        Duration::from_secs(1)
    } else {
        Duration::from_secs(10)
    }
}

/// Asks HomeWizard's API (v2 with its token on one connection kept open,
/// else v1) on an exact timer until the task is stopped.
async fn poll(id: String, way: homewizard::Way, tx: mpsc::Sender<FromLink>, timing: Timing) {
    let at = way.at();
    let mut reader = homewizard::Reader::new(way);
    let mut every = Duration::from_secs(1);
    let mut next = Instant::now();
    let mut failures = 0usize;
    let mut last_ok = Instant::now();
    loop {
        tokio::time::sleep_until(next).await;
        // A meter of API v2 whose token is missing (restored from a backup,
        // which holds none) is refused without being asked.
        let read = if reader.way.is_v2() && reader.way.token.is_none() {
            Err(homewizard::Failure::Refused)
        } else {
            reader.read().await
        };
        match read {
            Ok(m) => {
                failures = 0;
                last_ok = Instant::now();
                every = interval_for(&m);
                if !m.is_empty()
                    && tx
                        .send(FromLink::Telegram {
                            id: id.clone(),
                            m: Box::new(m),
                        })
                        .await
                        .is_err()
                {
                    return;
                }
                next += every;
                if next < Instant::now() {
                    next = Instant::now() + every;
                }
            }
            Err(e) => {
                failures += 1;
                // One failed read is tried again at the next tick; a meter
                // that refuses (its API off, the token or the certificate
                // not taken) or stays silent is told.
                let told = e.lasting() || failures >= 3 || last_ok.elapsed() > timing.silence;
                if told
                    && tx
                        .send(FromLink::Down {
                            id: id.clone(),
                            why: e.words(&at),
                        })
                        .await
                        .is_err()
                {
                    return;
                }
                let pause = if told {
                    timing.pause(failures.saturating_sub(2))
                } else {
                    every
                };
                next = Instant::now() + pause;
            }
        }
    }
}

/// What listening for a first telegram found.
#[derive(Debug)]
pub enum Heard {
    Telegram(Box<Measurement>),
    /// Telegrams came, but none passed its check.
    OnlyBad(Bad, u32),
    /// Bytes came, but no telegram.
    Noise,
    Nothing,
    Failed(String),
}

/// Listens on a stream for `wait` for one telegram that passes its check.
pub async fn listen<R: AsyncRead + Unpin>(r: &mut R, wait: Duration) -> Heard {
    let deadline = Instant::now() + wait;
    let mut framer = Framer::default();
    let mut buf = vec![0u8; CHUNK];
    let mut bad: Option<(Bad, u32)> = None;
    let mut bytes = 0usize;
    loop {
        let n = match tokio::time::timeout_at(deadline, r.read(&mut buf)).await {
            Err(_) => break,
            Ok(Ok(0)) => return Heard::Failed("the connection was closed".into()),
            Ok(Err(e)) => return Heard::Failed(format!("reading failed: {e}")),
            Ok(Ok(n)) => n,
        };
        bytes += n;
        for f in framer.push(&buf[..n]) {
            match dsmr::check(&f) {
                Ok(m) if !m.is_empty() => return Heard::Telegram(Box::new(m)),
                Ok(_) => {}
                Err(b) => {
                    let n = bad.map_or(0, |x| x.1) + 1;
                    bad = Some((b, n));
                }
            }
        }
    }
    match bad {
        Some((b, n)) => Heard::OnlyBad(b, n),
        None if bytes > 0 => Heard::Noise,
        None => Heard::Nothing,
    }
}

/// Opens a link and listens on it for a first telegram.
pub async fn listen_on(link: &Link, wait: Duration) -> Heard {
    match open(link).await {
        Err(why) => Heard::Failed(why),
        Ok(mut r) => listen(&mut r, wait).await,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]
    use super::*;
    use crate::dsmr::tests::{DSMR5, bytes};

    #[tokio::test(flavor = "current_thread")]
    async fn a_first_telegram_is_heard() {
        let mut all = b"noise\r\n".to_vec();
        all.extend(bytes(DSMR5));
        let mut r: &[u8] = &all;
        match listen(&mut r, Duration::from_secs(1)).await {
            Heard::Telegram(m) => assert_eq!(m.version.as_deref(), Some("5.0")),
            other => panic!("{other:?}"),
        }
        let bad = String::from_utf8(bytes(DSMR5)).unwrap().replace("!6EEE", "!6EEF");
        let (mut tx, mut rx) = tokio::io::duplex(64 * 1024);
        tokio::io::AsyncWriteExt::write_all(&mut tx, bad.as_bytes())
            .await
            .unwrap();
        match listen(&mut rx, Duration::from_millis(200)).await {
            Heard::OnlyBad(Bad::Checksum, 1) => {}
            other => panic!("{other:?}"),
        }
        tokio::io::AsyncWriteExt::write_all(&mut tx, b"no telegram here")
            .await
            .unwrap();
        assert!(matches!(
            listen(&mut rx, Duration::from_millis(100)).await,
            Heard::Noise
        ));
        assert!(matches!(
            listen(&mut rx, Duration::from_millis(100)).await,
            Heard::Nothing
        ));
    }

    #[test]
    fn homewizard_is_asked_as_often_as_its_meter_tells() {
        let five = Measurement {
            version: Some("5.0".into()),
            ..Default::default()
        };
        let four = Measurement {
            version: Some("4.2".into()),
            ..Default::default()
        };
        assert_eq!(interval_for(&five), Duration::from_secs(1));
        assert_eq!(interval_for(&four), Duration::from_secs(10));
        assert_eq!(interval_for(&Measurement::default()), Duration::from_secs(1));
    }

    /// API v2 is polled on one TLS connection kept open: two polls, one
    /// connection; one the meter closed is opened again, pinned as before.
    #[tokio::test(flavor = "current_thread")]
    async fn api_v2_is_polled_on_one_kept_connection() {
        use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicU32, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        let cert = rcgen::CertificateParams::new(vec!["p1".to_owned()])
            .unwrap()
            .self_signed(&key)
            .unwrap();
        let der = cert.der().to_vec();
        // A meter on the home network: a server anything may reach.
        let config = homesm_tls::Link::Outside
            .server()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(der.clone())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
            )
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let connections = Arc::new(AtomicU32::new(0));
        let counted = connections.clone();
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                counted.fetch_add(1, Ordering::SeqCst);
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    let Ok(mut tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let body = r#"{"protocol_version": 50, "power_w": -543}"#;
                    let answer = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    // Two requests on each connection (a GET has no body),
                    // then the meter closes it.
                    for _ in 0..2 {
                        let mut head = Vec::new();
                        let mut byte = [0u8; 1];
                        while !head.ends_with(b"\r\n\r\n") {
                            match tls.read(&mut byte).await {
                                Ok(1) => head.push(byte[0]),
                                _ => return,
                            }
                        }
                        if tls.write_all(answer.as_bytes()).await.is_err() {
                            return;
                        }
                    }
                    let _ = tls.shutdown().await;
                });
            }
        });
        let link = Link::HomeWizard {
            host: "127.0.0.1".into(),
            port,
            serial: "5c2fafaabbcc".into(),
            v2: true,
            certificate: homesm_modkit::local::fingerprint(&der),
        };
        let (tx, mut rx) = mpsc::channel(8);
        let task = spawn("p1_a".into(), link, Some("A".repeat(32)), tx, Timing::default());
        async fn polled(rx: &mut mpsc::Receiver<FromLink>) {
            match tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .unwrap()
            {
                Some(FromLink::Telegram { m, .. }) => assert_eq!(m.power, Some(-543.0)),
                other => panic!("{other:?}"),
            }
        }
        polled(&mut rx).await;
        polled(&mut rx).await;
        assert_eq!(connections.load(Ordering::SeqCst), 1);
        polled(&mut rx).await;
        assert_eq!(connections.load(Ordering::SeqCst), 2);
        task.abort();
    }

    #[test]
    fn pauses_grow() {
        let t = Timing::default();
        assert_eq!(t.pause(1), Duration::from_secs(5));
        assert_eq!(t.pause(2), Duration::from_secs(30));
        assert_eq!(t.pause(9), Duration::from_secs(60));
    }
}
