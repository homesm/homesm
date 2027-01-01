//! What every service's code shares: a sent message, why a message did not
//! go, and how an answer from a service is read as one of those.

use homesm_modkit::https::{Client, Request, Response};

/// A message the service took.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sent {
    /// The service's id of the message, where replies and presses name it:
    /// a Telegram message id, a Slack `ts`, a Matrix event id.
    pub key: Option<String>,
    /// What the outcome rests on, in plain words.
    pub evidence: String,
}

impl Sent {
    pub fn new(key: Option<String>, evidence: impl Into<String>) -> Sent {
        Sent {
            key,
            evidence: evidence.into(),
        }
    }
}

/// Why a message did not go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendError {
    /// Worth trying again: no connection, an error of the server, too many
    /// requests (with how long the service asks to wait).
    Retry { after_ms: Option<i64>, why: String },
    /// The service refused it: trying again would not help.
    Refused(String),
}

impl SendError {
    pub fn why(&self) -> &str {
        match self {
            SendError::Retry { why, .. } | SendError::Refused(why) => why,
        }
    }
    pub fn retry(why: impl Into<String>) -> SendError {
        SendError::Retry {
            after_ms: None,
            why: why.into(),
        }
    }
}

/// An answer that is not a success, as a `SendError`: 429 and 5xx are
/// tried again, the rest refused. `detail` is what the service said.
pub fn from_status(service: &str, r: &Response, detail: Option<String>, now: i64) -> SendError {
    let said = detail.map(|d| format!(": {d}")).unwrap_or_default();
    match r.status {
        429 => SendError::Retry {
            after_ms: r.retry_after_ms(now),
            why: format!("{service} asks to wait (too many messages){said}"),
        },
        500..=599 => SendError::retry(format!(
            "{service} answered with an error (HTTP {}){said}",
            r.status
        )),
        401 | 403 => SendError::Refused(format!(
            "{service} refused the login or the address (HTTP {}){said}",
            r.status
        )),
        404 | 410 => SendError::Refused(format!(
            "{service} does not know this address (HTTP {}){said}",
            r.status
        )),
        s => SendError::Refused(format!("{service} refused the message (HTTP {s}){said}")),
    }
}

/// The largest picture fetched, and how long fetching it may take.
pub const MAX_PICTURE: usize = 2 * 1024 * 1024;
const PICTURE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Fetches a still picture from its address on this machine: a JPEG of at
/// most [`MAX_PICTURE`].
pub async fn fetch_picture(client: &Client, address: &str) -> Result<Vec<u8>, String> {
    let req = Request::get(address, MAX_PICTURE)
        .private()
        .accept("image/jpeg")
        .timeout(PICTURE_TIMEOUT);
    let r = client
        .send(&req)
        .await
        .map_err(|e| format!("the picture could not be fetched: {e}"))?;
    if r.status != 200 {
        return Err(format!("the picture is no longer there (HTTP {})", r.status));
    }
    if !r.body.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Err("the picture is no JPEG".into());
    }
    Ok(r.body)
}

/// A `multipart/form-data` body (RFC 7578): fields, and files.
pub struct Form {
    boundary: String,
    body: Vec<u8>,
}

impl Form {
    pub fn new() -> Form {
        Form {
            boundary: format!("homesm-{}", homesm_base::ids::random(24)),
            body: Vec::new(),
        }
    }

    fn head(&mut self, disposition: &str, content_type: Option<&str>) {
        self.body.extend_from_slice(
            format!("--{}\r\nContent-Disposition: {disposition}\r\n", self.boundary).as_bytes(),
        );
        if let Some(t) = content_type {
            self.body
                .extend_from_slice(format!("Content-Type: {t}\r\n").as_bytes());
        }
        self.body.extend_from_slice(b"\r\n");
    }

    /// A text field; its name is one of ours, without quotes.
    pub fn text(mut self, name: &str, value: &str) -> Form {
        self.head(&format!("form-data; name=\"{name}\""), None);
        self.body.extend_from_slice(value.as_bytes());
        self.body.extend_from_slice(b"\r\n");
        self
    }

    /// A file.
    pub fn file(mut self, name: &str, filename: &str, content_type: &str, data: &[u8]) -> Form {
        self.body.reserve(data.len() + 200);
        self.head(
            &format!("form-data; name=\"{name}\"; filename=\"{filename}\""),
            Some(content_type),
        );
        self.body.extend_from_slice(data);
        self.body.extend_from_slice(b"\r\n");
        self
    }

    /// The content type with its boundary, and the body.
    pub fn finish(mut self) -> (String, Vec<u8>) {
        self.body
            .extend_from_slice(format!("--{}--\r\n", self.boundary).as_bytes());
        (
            format!("multipart/form-data; boundary={}", self.boundary),
            self.body,
        )
    }
}

/// The pauses before a listener tries again after a failure, then the
/// last one each time.
pub const LISTEN_RETRY_S: [u64; 6] = [2, 5, 15, 30, 60, 300];
/// A listener whose login is refused tries again after this long.
pub const REFUSED_RETRY_S: u64 = 6 * 3600;

pub fn listen_pause(failures: usize) -> std::time::Duration {
    let i = failures.saturating_sub(1).min(LISTEN_RETRY_S.len() - 1);
    std::time::Duration::from_secs(LISTEN_RETRY_S[i])
}

/// The longest pause of a listener that a service asked for.
const ASKED_LONGEST_MS: i64 = 3_600_000;

/// The pause a service asked a listener for, in milliseconds: at least a
/// second, so that it is not asked without a break, and at most an hour, so
/// that a number gone wrong does not silence it for good.
pub fn asked_pause(ms: i64) -> std::time::Duration {
    std::time::Duration::from_millis(ms.clamp(1_000, ASKED_LONGEST_MS) as u64)
}

/// A short form of what a service said, for health and errors: one line,
/// at most 200 characters.
pub fn said(body: &[u8]) -> String {
    let s = String::from_utf8_lossy(body);
    let line = s.lines().next().unwrap_or_default().trim();
    crate::text::shorten(line, 200)
}
