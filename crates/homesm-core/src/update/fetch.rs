//! Fetching a release's file: a piece at a time into a file, never more bytes than the
//! channel file states, with its SHA-512 worked out as it arrives.
//!
//! The address was checked before (mod.rs, `release_files`), and what arrives is held against
//! the checksum in the channel file, so a redirect may lead to any host, over `https` only:
//! release files are kept where a download is passed on to a storage service.

use std::path::Path;
use std::time::Duration;

use bytes::Bytes;
use homesm_modkit::https::{Client, parse_url, user_agent};
use http_body_util::{BodyExt, Empty};
use hyper::header::{ACCEPT, CONNECTION, CONTENT_LENGTH, HOST, LOCATION, USER_AGENT};
use hyper_util::rt::TokioIo;
use sha2::{Digest, Sha512};
use tokio::io::AsyncWriteExt;

/// Redirects followed, at most.
const MAX_REDIRECTS: usize = 3;
/// The longest address a redirect may name.
const MAX_LOCATION: usize = 2048;
/// The time a server has to answer with its head.
const HEAD_TIMEOUT: Duration = Duration::from_secs(30);
/// The longest wait for the next piece of the file.
const STALL_TIMEOUT: Duration = Duration::from_secs(60);
/// The longest a download may take in all.
pub const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(2 * 3600);

/// Why a file was not fetched.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// The server sent, or announced, more bytes than the file may have.
    TooLarge,
    /// The file could not be fetched.
    Fetch(String),
    /// It could not be written.
    Storage(String),
}

/// Fetches `url` into the file `into`, at most `most` bytes, and answers the SHA-512 and the
/// length of what arrived. `progress` is told the bytes so far, after each piece.
pub async fn download(
    client: &Client,
    url: &str,
    into: &Path,
    most: u64,
    mut progress: impl FnMut(u64),
) -> Result<([u8; 64], u64), Refused> {
    match tokio::time::timeout(DOWNLOAD_TIMEOUT, fetch(client, url, into, most, &mut progress)).await {
        Ok(r) => r,
        Err(_) => Err(Refused::Fetch(format!(
            "the download did not end within {} minutes",
            DOWNLOAD_TIMEOUT.as_secs() / 60
        ))),
    }
}

async fn fetch(
    client: &Client,
    url: &str,
    into: &Path,
    most: u64,
    progress: &mut impl FnMut(u64),
) -> Result<([u8; 64], u64), Refused> {
    let mut url = url.to_owned();
    for _ in 0..=MAX_REDIRECTS {
        let at = parse_url(&url).map_err(Refused::Fetch)?;
        if !at.tls {
            return Err(Refused::Fetch(format!("{} is not an https address", at.host)));
        }
        let stream = client.connect(&url).await.map_err(Refused::Fetch)?;
        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .map_err(|e| Refused::Fetch(format!("{}: {e}", at.host)))?;
        let driver = tokio::spawn(async move {
            let _ = conn.await;
        });
        let _closes = Abort(driver);
        let host = if at.port == 443 {
            at.host.clone()
        } else {
            format!("{}:{}", at.host, at.port)
        };
        let request = hyper::Request::builder()
            .method(hyper::Method::GET)
            .uri(at.target.as_str())
            .header(HOST, host)
            .header(USER_AGENT, user_agent())
            .header(ACCEPT, "*/*")
            .header(CONNECTION, "close")
            .body(Empty::<Bytes>::new())
            .map_err(|_| Refused::Fetch(format!("{}: the request could not be built", at.host)))?;
        let res = tokio::time::timeout(HEAD_TIMEOUT, sender.send_request(request))
            .await
            .map_err(|_| Refused::Fetch(format!("{} did not answer", at.host)))?
            .map_err(|e| Refused::Fetch(format!("{}: {e}", at.host)))?;
        let status = res.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let next = res
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .filter(|v| v.len() <= MAX_LOCATION)
                .ok_or_else(|| {
                    Refused::Fetch(format!("{} sent the request on without an address", at.host))
                })?;
            url = if next.starts_with('/') {
                format!("https://{}:{}{next}", at.host, at.port)
            } else {
                next.to_owned()
            };
            continue;
        }
        if status != 200 {
            return Err(Refused::Fetch(format!("{} answered HTTP {status}", at.host)));
        }
        let announced = res
            .headers()
            .get(CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok());
        if announced.is_some_and(|n| n > most) {
            return Err(Refused::TooLarge);
        }
        let mut file = tokio::fs::File::create(into)
            .await
            .map_err(|e| Refused::Storage(format!("{}: {e}", into.display())))?;
        let mut hash = Sha512::new();
        let mut size = 0u64;
        let mut body = res.into_body();
        loop {
            let frame = tokio::time::timeout(STALL_TIMEOUT, body.frame())
                .await
                .map_err(|_| Refused::Fetch(format!("{} stopped sending", at.host)))?;
            let Some(frame) = frame else {
                break;
            };
            let frame =
                frame.map_err(|e| Refused::Fetch(format!("{}: the download broke off: {e}", at.host)))?;
            let Ok(data) = frame.into_data() else {
                continue;
            };
            size += data.len() as u64;
            if size > most {
                return Err(Refused::TooLarge);
            }
            hash.update(&data);
            file.write_all(&data)
                .await
                .map_err(|e| Refused::Storage(format!("{}: {e}", into.display())))?;
            progress(size);
        }
        file.sync_all()
            .await
            .map_err(|e| Refused::Storage(format!("{}: {e}", into.display())))?;
        let mut sha512 = [0u8; 64];
        sha512.copy_from_slice(&hash.finalize());
        return Ok((sha512, size));
    }
    Err(Refused::Fetch("the download was sent on too many times".into()))
}

/// Ends the connection's task when the request is over.
struct Abort(tokio::task::JoinHandle<()>);

impl Drop for Abort {
    fn drop(&mut self) {
        self.0.abort();
    }
}
