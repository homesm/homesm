//! An internet speed test against Cloudflare's speed test service
//! (`speed.cloudflare.com`), measured as Cloudflare's own published test
//! measures it: `GET /__down?bytes=N` sends N bytes, `POST /__up` takes
//! them, and each answer's `Server-Timing: cfRequestDuration;dur=…` says
//! how long the server itself took.
//!
//! One connection is kept for the whole test, so that the latency is the
//! time a request takes to come back and not a new connection's handshake.
//! Latency: [`Plan::pings`] empty downloads, less the server's own time;
//! the jitter is the mean difference between two in a row. Then downloads
//! of growing size until one lasts [`Plan::enough`] or the sizes run out,
//! and the same for uploads; the speed is the last transfer's. Nothing is
//! kept in memory: a download is counted as it arrives, an upload made as
//! it is sent from one buffer of [`CHUNK`] bytes.

use std::convert::Infallible;
use std::time::Duration;

use bytes::Bytes;
use homesm_modkit::https;
use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, Empty, StreamBody};
use hyper::body::Frame;
use hyper::client::conn::http1::SendRequest;
use hyper::header::{CONTENT_LENGTH, CONTENT_TYPE, HOST, USER_AGENT};
use hyper_util::rt::TokioIo;
use tokio::time::Instant;

/// The service's address.
pub const SERVER: &str = "https://speed.cloudflare.com";
/// The bytes an upload's body is made of, sent again and again.
pub const CHUNK: usize = 64 * 1024;
/// The longest a whole test may take.
pub const TOTAL: Duration = Duration::from_secs(90);
/// The longest one request may take.
const REQUEST: Duration = Duration::from_secs(30);

type Body = UnsyncBoxBody<Bytes, Infallible>;

/// How much a test measures.
#[derive(Debug, Clone)]
pub struct Plan {
    /// Empty downloads for the latency.
    pub pings: usize,
    /// Download sizes in bytes, tried in order.
    pub down: Vec<u64>,
    /// Upload sizes in bytes, tried in order.
    pub up: Vec<u64>,
    /// A transfer that lasts this long ends its direction.
    pub enough: Duration,
}

impl Default for Plan {
    fn default() -> Plan {
        Plan {
            pings: 10,
            down: vec![100_000, 1_000_000, 10_000_000, 25_000_000, 100_000_000],
            up: vec![100_000, 1_000_000, 10_000_000, 25_000_000, 50_000_000],
            enough: Duration::from_secs(2),
        }
    }
}

/// What a test found.
#[derive(Debug, Clone, PartialEq)]
pub struct Measured {
    /// Bits per second.
    pub download: f64,
    pub upload: f64,
    /// Seconds.
    pub latency: f64,
    pub jitter: f64,
    /// Bytes moved in all, both ways.
    pub received: u64,
    pub sent: u64,
}

/// The server's own time from `Server-Timing`, its `cfRequestDuration`.
pub fn server_time(header: Option<&str>) -> Duration {
    let Some(h) = header else {
        return Duration::ZERO;
    };
    h.split(',')
        .map(str::trim)
        .filter(|e| e.starts_with("cfRequestDuration"))
        .flat_map(|e| e.split(';'))
        .find_map(|p| p.trim().strip_prefix("dur=")?.parse::<f64>().ok())
        .and_then(|ms| Duration::try_from_secs_f64(ms / 1000.0).ok())
        .unwrap_or_default()
}

/// The middle of the samples, and the mean difference between two in a row.
pub fn latency_and_jitter(samples: &[Duration]) -> (f64, f64) {
    if samples.is_empty() {
        return (0.0, 0.0);
    }
    let mut sorted: Vec<f64> = samples.iter().map(Duration::as_secs_f64).collect();
    sorted.sort_by(f64::total_cmp);
    let mid = sorted.len() / 2;
    let median = if sorted.len().is_multiple_of(2) {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    } else {
        sorted[mid]
    };
    let jitter = if samples.len() < 2 {
        0.0
    } else {
        samples
            .windows(2)
            .map(|w| (w[1].as_secs_f64() - w[0].as_secs_f64()).abs())
            .sum::<f64>()
            / (samples.len() - 1) as f64
    };
    (median, jitter)
}

struct Conn {
    sender: SendRequest<Body>,
    host: String,
    driver: tokio::task::JoinHandle<()>,
}

impl Drop for Conn {
    fn drop(&mut self) {
        self.driver.abort();
    }
}

fn empty() -> Body {
    Empty::<Bytes>::new().boxed_unsync()
}

/// A body of `n` bytes, made as it is sent.
fn zeros(n: u64) -> Body {
    let chunk = Bytes::from(vec![0u8; CHUNK]);
    let full = n / CHUNK as u64;
    let rest = (n % CHUNK as u64) as usize;
    let frames = (0..full)
        .map(move |_| chunk.clone())
        .chain((rest > 0).then(|| Bytes::from(vec![0u8; rest])))
        .map(|b| Ok::<_, Infallible>(Frame::data(b)));
    StreamBody::new(futures_util::stream::iter(frames)).boxed_unsync()
}

impl Conn {
    async fn open(base: &str) -> Result<Conn, String> {
        let url = https::parse_url(base)?;
        let host = if (url.tls && url.port == 443) || (!url.tls && url.port == 80) {
            url.host.clone()
        } else {
            format!("{}:{}", url.host, url.port)
        };
        let stream = https::Client::new(Vec::new()).connect(base).await?;
        let (sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .map_err(|e| format!("{}: {e}", url.host))?;
        let driver = tokio::spawn(async move {
            let _ = conn.await;
        });
        Ok(Conn { sender, host, driver })
    }

    /// Sends one request; gives the time it was sent, the time its answer's
    /// head came, the server's own time, and the answer.
    async fn ask(
        &mut self,
        method: hyper::Method,
        target: &str,
        body: Body,
        length: u64,
    ) -> Result<(Instant, Instant, Duration, hyper::Response<hyper::body::Incoming>), String> {
        self.sender
            .ready()
            .await
            .map_err(|e| format!("the connection to the test server closed: {e}"))?;
        let mut req = hyper::Request::builder()
            .method(method.clone())
            .uri(target)
            .header(HOST, self.host.as_str())
            .header(USER_AGENT, https::user_agent());
        if method == hyper::Method::POST {
            req = req
                .header(CONTENT_TYPE, "application/octet-stream")
                .header(CONTENT_LENGTH, length);
        }
        let req = req
            .body(body)
            .map_err(|_| "the request could not be built".to_owned())?;
        let sent = Instant::now();
        let res = tokio::time::timeout(REQUEST, self.sender.send_request(req))
            .await
            .map_err(|_| format!("the test server did not answer {target} in time"))?
            .map_err(|e| format!("the test server: {e}"))?;
        let head = Instant::now();
        if !res.status().is_success() {
            return Err(format!(
                "the test server answered {target} with HTTP {}",
                res.status().as_u16()
            ));
        }
        let server = server_time(res.headers().get("server-timing").and_then(|v| v.to_str().ok()));
        Ok((sent, head, server, res))
    }

    /// Reads a body to its end, counting it; gives the bytes and when the
    /// last arrived.
    async fn drain(
        res: hyper::Response<hyper::body::Incoming>,
        limit: u64,
    ) -> Result<(u64, Instant), String> {
        let mut body = res.into_body();
        let mut n: u64 = 0;
        let until = Instant::now() + REQUEST;
        loop {
            match tokio::time::timeout_at(until, body.frame()).await {
                Err(_) => return Err("a download from the test server did not end in time".into()),
                Ok(None) => break,
                Ok(Some(Err(e))) => return Err(format!("a download from the test server broke off: {e}")),
                Ok(Some(Ok(f))) => {
                    if let Some(d) = f.data_ref() {
                        n += d.len() as u64;
                        if n > limit {
                            return Err("the test server sent more than it was asked for".into());
                        }
                    }
                }
            }
        }
        Ok((n, Instant::now()))
    }
}

/// Runs a whole test against the service at `base`.
pub async fn measure(base: &str, plan: &Plan) -> Result<Measured, String> {
    tokio::time::timeout(TOTAL, measure_inner(base, plan))
        .await
        .map_err(|_| format!("the test did not end within {} s", TOTAL.as_secs()))?
}

async fn measure_inner(base: &str, plan: &Plan) -> Result<Measured, String> {
    let mut c = Conn::open(base).await?;
    let mut received: u64 = 0;
    let mut sent: u64 = 0;
    let mut samples = Vec::with_capacity(plan.pings);
    for _ in 0..plan.pings {
        let (at, head, server, res) = c.ask(hyper::Method::GET, "/__down?bytes=0", empty(), 0).await?;
        let (n, _) = Conn::drain(res, 1024).await?;
        received += n;
        samples.push(head.saturating_duration_since(at).saturating_sub(server));
    }
    let (latency, jitter) = latency_and_jitter(&samples);
    let fastest = samples.iter().min().copied().unwrap_or_default();

    let mut download = 0.0;
    for &size in &plan.down {
        let (_, head, _, res) = c
            .ask(hyper::Method::GET, &format!("/__down?bytes={size}"), empty(), 0)
            .await?;
        let (n, end) = Conn::drain(res, size + 1024).await?;
        received += n;
        let took = end.saturating_duration_since(head);
        if took > Duration::from_millis(1) {
            download = n as f64 * 8.0 / took.as_secs_f64();
        }
        if took >= plan.enough {
            break;
        }
    }

    let mut upload = 0.0;
    for &size in &plan.up {
        let (at, head, _, res) = c.ask(hyper::Method::POST, "/__up", zeros(size), size).await?;
        let (n, _) = Conn::drain(res, 64 * 1024).await?;
        received += n;
        sent += size;
        let took = head.saturating_duration_since(at).saturating_sub(fastest);
        if took > Duration::from_millis(1) {
            upload = size as f64 * 8.0 / took.as_secs_f64();
        }
        if took >= plan.enough {
            break;
        }
    }
    if download <= 0.0 || upload <= 0.0 {
        return Err("the test server's answers came too fast to be measured".into());
    }
    Ok(Measured {
        download,
        upload,
        latency,
        jitter,
        received,
        sent,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn the_server_says_its_own_time() {
        assert_eq!(
            server_time(Some("cfL4;desc=\"?proto=TCP\", cfRequestDuration;dur=12.5")),
            Duration::from_micros(12_500)
        );
        for none in ["abc", "-1", "nan", "inf", "1e300"] {
            let header = format!("cfRequestDuration;dur={none}");
            assert_eq!(server_time(Some(&header)), Duration::ZERO, "{none}");
        }
        assert_eq!(server_time(None), Duration::ZERO);
    }

    #[test]
    fn latency_is_the_middle_and_jitter_the_mean_change() {
        let ms = |v: &[u64]| v.iter().map(|m| Duration::from_millis(*m)).collect::<Vec<_>>();
        let (l, j) = latency_and_jitter(&ms(&[10, 30, 20]));
        assert!((l - 0.020).abs() < 1e-9);
        assert!((j - 0.015).abs() < 1e-9);
        let (l, _) = latency_and_jitter(&ms(&[10, 20, 30, 40]));
        assert!((l - 0.025).abs() < 1e-9);
        assert_eq!(latency_and_jitter(&[]), (0.0, 0.0));
    }

    #[tokio::test]
    async fn an_upload_body_is_as_long_as_asked() {
        let body = zeros(CHUNK as u64 * 2 + 10);
        let bytes = body.collect().await.unwrap().to_bytes();
        assert_eq!(bytes.len(), CHUNK * 2 + 10);
    }
}
