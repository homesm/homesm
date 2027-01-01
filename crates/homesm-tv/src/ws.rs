//! The WebSocket client of LG's and Samsung's protocols: over TCP (`ws://`)
//! or over TLS with the TV's certificate checked as `tls.rs` says
//! (`wss://`), with a limit on every message.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::tls::{self, Expect};

/// The time to connect, shake hands and open the WebSocket, each.
pub const CONNECT: Duration = Duration::from_secs(4);

/// A TCP or a TLS connection.
pub enum Stream {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl AsyncRead for Stream {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_read(cx, buf),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Stream {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_write(cx, buf),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_write(cx, buf),
        }
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_flush(cx),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_flush(cx),
        }
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
        }
    }
}

pub type Ws = WebSocketStream<Stream>;

/// Why a connection failed.
#[derive(Debug)]
pub enum Fail {
    /// Nothing answers at that address and port.
    Net(io::Error),
    /// The TV showed another certificate than the one it was added with.
    Certificate,
    /// The TV refused this module's own certificate: it no longer knows it.
    Rejected(String),
    /// It answered, but not as a WebSocket.
    Protocol(String),
}

impl std::fmt::Display for Fail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Fail::Net(e) => write!(f, "{e}"),
            Fail::Certificate => f.write_str("it shows another certificate than when it was added"),
            Fail::Rejected(e) | Fail::Protocol(e) => f.write_str(e),
        }
    }
}

/// `scheme://host:port/path?query`: the scheme, the host, the port and the rest.
pub fn split_url(url: &str) -> Option<(&str, &str, u16, &str)> {
    let (scheme, rest) = url.split_once("://")?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = authority.rsplit_once(':')?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    Some((scheme, host, port.parse().ok()?, path))
}

/// Opens `url` (`ws://` or `wss://`, the host an address), each message at
/// most `max` bytes. Over TLS the certificate is checked as `expect` says,
/// and recorded when there is no expectation.
pub async fn connect(url: &str, expect: Option<Expect>, max: usize) -> Result<Ws, Fail> {
    let (scheme, host, port, _) =
        split_url(url).ok_or_else(|| Fail::Protocol(format!("not an address: {url}")))?;
    let stream = match (scheme, expect) {
        // TLS without a pinned certificate only where the connection beside it
        // has none either (an LG TV's pointer socket next to port 3000).
        ("wss", expect) => match tls::connect(
            host,
            port,
            expect.unwrap_or_else(|| Expect::learn().0),
            None,
            CONNECT,
        )
        .await
        {
            Ok(s) => Stream::Tls(Box::new(s)),
            Err(e) if tls::refused_certificate(&e) => return Err(Fail::Certificate),
            Err(e) => return Err(Fail::Net(e)),
        },
        ("ws", _) => Stream::Plain(tls::tcp(host, port, CONNECT).await.map_err(Fail::Net)?),
        _ => return Err(Fail::Protocol(format!("not a WebSocket address: {url}"))),
    };
    let config = WebSocketConfig::default()
        .max_message_size(Some(max))
        .max_frame_size(Some(max));
    let hs = tokio_tungstenite::client_async_with_config(url, stream, Some(config));
    match tokio::time::timeout(CONNECT, hs).await {
        Ok(Ok((ws, _))) => Ok(ws),
        Ok(Err(e)) => Err(Fail::Protocol(format!("the WebSocket was refused: {e}"))),
        Err(_) => Err(Fail::Protocol("the WebSocket was not opened in time".into())),
    }
}

/// Sends one JSON message as text.
pub async fn send_json(ws: &mut Ws, v: &Value) -> Result<(), String> {
    ws.send(Message::text(v.to_string()))
        .await
        .map_err(|e| format!("sending failed: {e}"))
}

/// The next text message as JSON; pings are answered on the way, other
/// frames skipped. `Err` when the connection ends.
pub async fn next_json(ws: &mut Ws) -> Result<Value, String> {
    loop {
        match ws.next().await {
            Some(Ok(Message::Text(t))) => match serde_json::from_str(t.as_str()) {
                Ok(v) => return Ok(v),
                Err(_) => continue,
            },
            Some(Ok(Message::Close(_))) | None => return Err("the TV closed the connection".into()),
            Some(Ok(_)) => continue,
            Some(Err(e)) => return Err(format!("the connection failed: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn urls_are_split() {
        assert_eq!(
            split_url("wss://192.168.1.20:3001/resources/x/netinput.pointer.sock"),
            Some(("wss", "192.168.1.20", 3001, "/resources/x/netinput.pointer.sock"))
        );
        assert_eq!(
            split_url("ws://10.0.0.2:3000"),
            Some(("ws", "10.0.0.2", 3000, "/"))
        );
        assert_eq!(split_url("ws://10.0.0.2/x"), None, "a port is needed");
        assert_eq!(split_url("10.0.0.2:3000"), None);
    }
}
