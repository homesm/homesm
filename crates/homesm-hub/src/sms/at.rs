//! AT commands on the modem's port (3GPP TS 27.007 and 27.005): one
//! command at a time, its lines until the final result, and what the modem
//! says by itself in between (unsolicited results such as `+CMTI`) kept for
//! later.

use std::collections::VecDeque;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::{Instant, timeout_at};

/// Bytes kept of what has not made a line yet, at most; a longer run
/// without a line end is dropped.
const MAX_BUFFER: usize = 4096;
/// Unsolicited results waiting to be handled, at most; past it the oldest
/// go, and `overflowed` says so.
pub const MAX_UNSOLICITED: usize = 32;
/// How long the modem may take to ask for a message's PDU.
const PROMPT: Duration = Duration::from_secs(5);

/// Results the modem gives by itself, without a `+NAME:` of their own.
const PLAIN_UNSOLICITED: &[&str] = &[
    "RING",
    "NO CARRIER",
    "BUSY",
    "NO ANSWER",
    "NO DIALTONE",
    "RDY",
    "SMS DONE",
    "PB DONE",
    "SMS Ready",
    "Call Ready",
    "VOICE CALL:",
    "MISSED_CALL:",
    "*ATREADY:",
];

#[derive(Debug)]
pub enum AtError {
    /// The port failed or closed: the modem went away.
    Io(std::io::Error),
    /// No final result in time.
    Timeout,
    /// `ERROR`, `+CME ERROR: <n>` or `+CMS ERROR: <n>`, as the modem said it.
    Refused(String),
}

impl From<std::io::Error> for AtError {
    fn from(e: std::io::Error) -> Self {
        AtError::Io(e)
    }
}

impl std::fmt::Display for AtError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AtError::Io(e) => write!(f, "the modem's port failed: {e}"),
            AtError::Timeout => write!(f, "the modem did not answer in time"),
            AtError::Refused(e) => write!(f, "the modem answered {e}"),
        }
    }
}

/// The number in `+CME ERROR: 16` or `+CMS ERROR: 332`.
pub fn error_code(e: &str) -> Option<u32> {
    e.rsplit(':').next().and_then(|n| n.trim().parse().ok())
}

enum Kind {
    Ok,
    Final(String),
    Unsolicited,
    Info,
}

/// What a line is while the command `name` runs (`+CPIN` for `AT+CPIN?`).
fn kind(line: &str, name: Option<&str>, dialling: bool) -> Kind {
    if line == "OK" {
        return Kind::Ok;
    }
    if line == "ERROR" || line.starts_with("+CME ERROR") || line.starts_with("+CMS ERROR") {
        return Kind::Final(line.to_owned());
    }
    if dialling && ["NO CARRIER", "BUSY", "NO ANSWER", "NO DIALTONE"].contains(&line) {
        return Kind::Final(line.to_owned());
    }
    if let Some(rest) = line.strip_prefix('+')
        && let Some((prefix, _)) = rest.split_once(':')
    {
        return if name.is_some_and(|n| n.get(1..) == Some(prefix)) {
            Kind::Info
        } else {
            Kind::Unsolicited
        };
    }
    if PLAIN_UNSOLICITED.iter().any(|p| line.starts_with(p)) {
        return Kind::Unsolicited;
    }
    Kind::Info
}

/// `+CPIN` for `AT+CPIN?`, `+CMGR` for `AT+CMGR=3`; none for `ATI`.
fn name_of(cmd: &str) -> Option<&str> {
    let rest = cmd.get(2..)?;
    if !rest.starts_with('+') {
        return None;
    }
    let end = rest.find(['=', '?']).unwrap_or(rest.len());
    rest.get(..end)
}

pub struct At<T> {
    io: T,
    buf: Vec<u8>,
    /// Unsolicited results seen and not handled yet.
    pub unsolicited: VecDeque<String>,
    pub overflowed: bool,
}

impl<T: AsyncRead + AsyncWrite + Unpin> At<T> {
    pub fn new(io: T) -> At<T> {
        At {
            io,
            buf: Vec::with_capacity(512),
            unsolicited: VecDeque::new(),
            overflowed: false,
        }
    }

    fn keep(&mut self, line: String) {
        if self.unsolicited.len() >= MAX_UNSOLICITED {
            self.unsolicited.pop_front();
            self.overflowed = true;
        }
        self.unsolicited.push_back(line);
    }

    fn take_line(&mut self) -> Option<String> {
        loop {
            let end = self.buf.iter().position(|b| *b == b'\n' || *b == b'\r')?;
            let line = String::from_utf8_lossy(&self.buf[..end]).trim().to_owned();
            self.buf.drain(..=end);
            if !line.is_empty() {
                return Some(line);
            }
        }
    }

    /// Reads more of the port. Cancel safe: nothing read is lost when the
    /// future is dropped before it ends.
    async fn fill(&mut self) -> std::io::Result<()> {
        let mut chunk = [0u8; 256];
        let n = self.io.read(&mut chunk).await?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "the port closed",
            ));
        }
        self.buf.extend_from_slice(&chunk[..n]);
        if self.buf.len() > MAX_BUFFER {
            self.buf.clear();
        }
        Ok(())
    }

    /// The next line the modem sends by itself. Cancel safe.
    pub async fn line(&mut self) -> std::io::Result<String> {
        loop {
            if let Some(l) = self.take_line() {
                return Ok(l);
            }
            self.fill().await?;
        }
    }

    async fn result(
        &mut self,
        echo: &str,
        name: Option<&str>,
        dialling: bool,
        deadline: Instant,
    ) -> Result<Vec<String>, AtError> {
        let mut info = Vec::new();
        loop {
            let line = match self.take_line() {
                Some(l) => l,
                None => {
                    timeout_at(deadline, self.fill())
                        .await
                        .map_err(|_| AtError::Timeout)??;
                    continue;
                }
            };
            if line == echo {
                continue;
            }
            match kind(&line, name, dialling) {
                Kind::Ok => return Ok(info),
                Kind::Final(e) => return Err(AtError::Refused(e)),
                Kind::Unsolicited => self.keep(line),
                Kind::Info => info.push(line),
            }
        }
    }

    /// Sends one command and gives its lines before `OK`.
    pub async fn command(&mut self, cmd: &str, wait: Duration) -> Result<Vec<String>, AtError> {
        // What came before the command belongs to nobody but the modem.
        while let Some(l) = self.take_line() {
            self.keep(l);
        }
        self.io.write_all(format!("{cmd}\r").as_bytes()).await?;
        self.io.flush().await?;
        self.result(cmd, name_of(cmd), cmd.starts_with("ATD"), Instant::now() + wait)
            .await
    }

    /// Sends one part of a message: `AT+CMGS=<length>`, then, at the
    /// modem's prompt, the PDU and Ctrl-Z. Gives the lines before `OK`
    /// (`+CMGS: <reference>`).
    pub async fn submit(&mut self, length: usize, pdu: &str, wait: Duration) -> Result<Vec<String>, AtError> {
        while let Some(l) = self.take_line() {
            self.keep(l);
        }
        let cmd = format!("AT+CMGS={length}");
        self.io.write_all(format!("{cmd}\r").as_bytes()).await?;
        self.io.flush().await?;
        let prompt_by = Instant::now() + PROMPT;
        loop {
            // The prompt is "> " with no line end after it.
            let trimmed = self.buf.iter().position(|b| !b.is_ascii_whitespace());
            if let Some(i) = trimmed
                && self.buf[i] == b'>'
            {
                self.buf.drain(..=i);
                break;
            }
            if let Some(line) = self.take_line() {
                if line == cmd {
                    continue;
                }
                match kind(&line, Some("+CMGS"), false) {
                    Kind::Final(e) => return Err(AtError::Refused(e)),
                    Kind::Unsolicited => self.keep(line),
                    Kind::Ok | Kind::Info => {}
                }
                continue;
            }
            if timeout_at(prompt_by, self.fill()).await.is_err() {
                // Escape leaves the modem's text entry without sending.
                self.io.write_all(&[0x1B]).await?;
                return Err(AtError::Timeout);
            }
        }
        self.io.write_all(pdu.as_bytes()).await?;
        self.io.write_all(&[0x1A]).await?;
        self.io.flush().await?;
        self.result(pdu, Some("+CMGS"), false, Instant::now() + wait)
            .await
    }
}

/// Whether a line, read while no command runs, is a final result left over
/// (an `OK` that came late): such lines are dropped.
pub fn is_stray(line: &str) -> bool {
    matches!(kind(line, None, false), Kind::Ok | Kind::Final(_))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use tokio::io::{AsyncBufReadExt, BufReader};

    #[test]
    fn names_and_kinds() {
        assert_eq!(name_of("AT+CPIN?"), Some("+CPIN"));
        assert_eq!(name_of("AT+CMGR=3"), Some("+CMGR"));
        assert_eq!(name_of("ATI"), None);
        assert!(matches!(kind("+CPIN: READY", Some("+CPIN"), false), Kind::Info));
        assert!(matches!(
            kind("+CMTI: \"SM\",3", Some("+CPIN"), false),
            Kind::Unsolicited
        ));
        assert!(matches!(kind("RING", None, false), Kind::Unsolicited));
        assert!(matches!(kind("A7670E-LASE", Some("+CGMM"), false), Kind::Info));
        assert!(matches!(kind("NO CARRIER", None, true), Kind::Final(_)));
        assert!(matches!(
            kind("+CMS ERROR: 332", Some("+CMGS"), false),
            Kind::Final(_)
        ));
        assert_eq!(error_code("+CME ERROR: 16"), Some(16));
        assert_eq!(error_code("ERROR"), None);
        assert!(is_stray("OK"));
        assert!(!is_stray("+CMTI: \"SM\",1"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_command_its_lines_and_what_came_between() {
        let (ours, theirs) = tokio::io::duplex(1024);
        let mut at = At::new(ours);
        let fake = tokio::spawn(async move {
            let (r, mut w) = tokio::io::split(theirs);
            let mut r = BufReader::new(r);
            let mut cmd = Vec::new();
            r.read_until(b'\r', &mut cmd).await.unwrap();
            assert_eq!(cmd, b"AT+CPIN?\r");
            w.write_all(b"AT+CPIN?\r\r\n+CMTI: \"SM\",4\r\n\r\n+CPIN: READY\r\n\r\nOK\r\n")
                .await
                .unwrap();
            cmd.clear();
            r.read_until(b'\r', &mut cmd).await.unwrap();
            assert_eq!(cmd, b"AT+CMGS=23\r");
            w.write_all(b"\r\n> ").await.unwrap();
            let mut pdu = Vec::new();
            r.read_until(0x1A, &mut pdu).await.unwrap();
            assert_eq!(pdu, b"00AB\x1a");
            w.write_all(b"\r\n+CMGS: 12\r\n\r\nOK\r\n").await.unwrap();
            w.write_all(b"\r\n+CMTI: \"SM\",5\r\n").await.unwrap();
            (r, w)
        });
        let lines = at.command("AT+CPIN?", Duration::from_secs(1)).await.unwrap();
        assert_eq!(lines, ["+CPIN: READY"]);
        assert_eq!(at.unsolicited.pop_front().as_deref(), Some("+CMTI: \"SM\",4"));
        let lines = at.submit(23, "00AB", Duration::from_secs(1)).await.unwrap();
        assert_eq!(lines, ["+CMGS: 12"]);
        assert_eq!(at.line().await.unwrap(), "+CMTI: \"SM\",5");
        let _keep = fake.await.unwrap();
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn a_modem_that_does_not_answer() {
        let (ours, _theirs) = tokio::io::duplex(64);
        let mut at = At::new(ours);
        assert!(matches!(
            at.command("AT", Duration::from_secs(1)).await,
            Err(AtError::Timeout)
        ));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn refusals_and_a_closed_port() {
        let (ours, theirs) = tokio::io::duplex(256);
        let mut at = At::new(ours);
        let (_r, mut w) = tokio::io::split(theirs);
        w.write_all(b"\r\n+CME ERROR: 16\r\n").await.unwrap();
        match at.command("AT+CPIN=\"1111\"", Duration::from_secs(1)).await {
            Err(AtError::Refused(e)) => assert_eq!(error_code(&e), Some(16)),
            other => panic!("{other:?}"),
        }
        drop(w);
        drop(_r);
        assert!(matches!(
            at.command("AT", Duration::from_secs(1)).await,
            Err(AtError::Io(_))
        ));
    }
}
