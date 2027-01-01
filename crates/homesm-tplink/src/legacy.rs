//! Kasa's legacy protocol: JSON on TCP port 9999, each message in the XOR
//! autokey cipher and prefixed by its length (4 bytes, big-endian). One
//! connection per request, as the devices close it after their answer.

use std::io;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::crypto;
use crate::http::authority;

pub const PORT: u16 = 9999;
/// The time a device has to accept a connection; and to answer in all.
pub const CONNECT: Duration = Duration::from_secs(3);
pub const TIMEOUT: Duration = Duration::from_secs(5);
/// The largest answer read: a power strip's `get_sysinfo` with its
/// outlets.
pub const MAX_ANSWER: usize = 64 * 1024;

/// Sends one request and reads its answer.
pub async fn call(host: &str, port: u16, request: &Value) -> io::Result<Value> {
    tokio::time::timeout(TIMEOUT, exchange(host, port, request))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "the device took too long to answer"))?
}

async fn exchange(host: &str, port: u16, request: &Value) -> io::Result<Value> {
    let addr = authority(host, port);
    let mut s = tokio::time::timeout(CONNECT, TcpStream::connect(&addr))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("{addr} did not answer")))??;
    let _ = s.set_nodelay(true);
    let text = serde_json::to_vec(request).map_err(io::Error::other)?;
    s.write_all(&crypto::frame(&text)).await?;
    let mut len = [0u8; 4];
    s.read_exact(&mut len).await?;
    let n = u32::from_be_bytes(len) as usize;
    if n == 0 || n > MAX_ANSWER {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the answer is not the legacy protocol's",
        ));
    }
    let mut body = vec![0u8; n];
    s.read_exact(&mut body).await?;
    serde_json::from_slice(&crypto::xor_decrypt(&body)).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "the answer is not the legacy protocol's",
        )
    })
}
