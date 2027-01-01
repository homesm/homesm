//! HTTP devices: polls at the description's intervals, commands as
//! requests. HTTP/1.1, plain or over TLS, one connection per request,
//! answers up to 64 KiB.
//!
//! The module resolves a device's host itself, once for each connection,
//! checks every address it resolves to as the description's origin wants
//! ([`crate::guard::resolve`]), and connects to an address it checked. Over
//! HTTPS the name goes into the handshake and the `Host` header:
//!
//! - an address the person entered is accepted with the certificate the
//!   device showed when it was added, by its SHA-256, and the handshake's
//!   signature is checked with that certificate's key (the kit's
//!   [`homesm_modkit::local`] verifier); while a device is added or tried,
//!   any certificate is accepted and its SHA-256 recorded;
//! - a host written out is checked against the machine's root certificates.
//!
//! Nothing of a request leaves before the handshake is done and the
//! certificate accepted. A redirect is never followed: an answer 3xx is an
//! error like any answer that is not a success. The kit's general HTTPS
//! client, which follows redirects and connects by name, is not used.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use homesm_base::Data;
use homesm_modkit::https::Stream;
use homesm_modkit::local;
use http_body_util::{BodyExt, Full, Limited};
use hyper::header::{
    AUTHORIZATION, CONNECTION, CONTENT_TYPE, HOST, HeaderName, HeaderValue, RETRY_AFTER, USER_AGENT,
};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use tokio::net::TcpStream;
use tokio::time::Instant;

use crate::convert;
use crate::desc::{Auth, CommandBinding, HttpMethod, Sink, Source};
use crate::device::{Ack, Ctx, Instance, next_due};
use crate::guard::{self, Check};
use crate::limits;

/// What an error says when a device shows another certificate than the one
/// remembered for it, when none is remembered for a device its description
/// now reaches over HTTPS, and when a device that has one is now reached
/// over plain HTTP. The module's health names the device with it, and
/// Reconnect is offered for it: nothing is sent to it until the person
/// accepts.
pub const OTHER_CERTIFICATE: &str = "it shows another certificate than when it was added";
pub const NO_CERTIFICATE: &str =
    "its description now reaches it over HTTPS, and no certificate of it is remembered yet";
pub const NO_LONGER_HTTPS: &str = "its description no longer reaches it over HTTPS";
/// What an error and the module's health say when a secure connection
/// failed for another reason than another certificate: the remembered one
/// shown without its key, a broken handshake. Nothing is sent; the device
/// is one that does not answer.
pub const SECURE_FAILED: &str = "its secure connection failed";

/// Which of the three a device's certificate problem is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    /// It shows another certificate than the one remembered.
    Other,
    /// Its description now says `https://`, and it was added over HTTP.
    None,
    /// Its description now says `http://`, and it was added over HTTPS.
    Plain,
}

impl Trouble {
    /// The problem the device is named with, in the module's health and on
    /// its way to Reconnect.
    pub fn text(self) -> String {
        match self {
            Trouble::Other => format!(
                "{OTHER_CERTIFICATE}; this happens after a reset or a firmware update. Reconnect on its page \
                 accepts the new one"
            ),
            Trouble::None => format!("{NO_CERTIFICATE}; Reconnect on its page accepts the one it shows"),
            Trouble::Plain => format!(
                "{NO_LONGER_HTTPS}, so what is sent to it could be read on the network; nothing is sent to it \
                 until Reconnect on its page confirms it"
            ),
        }
    }
}

/// Which certificate problem an error is, if it is one.
pub fn trouble(e: &str) -> Option<Trouble> {
    if e.contains(OTHER_CERTIFICATE) {
        Some(Trouble::Other)
    } else if e.contains(NO_CERTIFICATE) {
        Some(Trouble::None)
    } else if e.contains(NO_LONGER_HTTPS) {
        Some(Trouble::Plain)
    } else {
        None
    }
}

/// Whether an error is about the device's certificate: another one than
/// remembered, none remembered, or HTTPS given up. Reconnect mends it.
pub fn is_certificate_problem(e: &str) -> bool {
    trouble(e).is_some()
}

/// Where the SHA-256 of a certificate accepted while a device is added or
/// tried is recorded: only once a handshake with it is complete.
pub type Learned = Arc<Mutex<Option<String>>>;

/// When a device may be asked again: after the floor of its last request
/// (5 s over HTTPS, a minute to a host written out), and after what an
/// answer 429 asked for. Kept by the module for each device across a new
/// start of its task (a new certificate, a changed description).
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    pub floor: Instant,
    pub asked_later: Instant,
}

pub type Paced = Arc<Mutex<Pace>>;

/// What a device answered to every poll when it was added or reconnected,
/// and when: its task starts from these answers, so the device is not asked
/// again before its floor (5 s over HTTPS, a minute to a host written out).
#[derive(Debug, Clone)]
pub struct Asked {
    pub at: Instant,
    pub answers: Vec<Value>,
}

/// Why a device may not be asked now, when it may not: an answer 429 asked
/// for a wait that still holds, or `fixed`, a host written out, was asked
/// less than a minute ago. `at` names it as a sentence does.
pub fn held(pace: &Paced, at: &str, fixed: bool) -> Option<String> {
    let now = Instant::now();
    let p = pace.lock().ok().map(|p| *p)?;
    let secs = |t: Instant| t.saturating_duration_since(now).as_secs_f64().ceil();
    if p.asked_later > now {
        Some(format!(
            "{at} asked to be asked less often (HTTP 429); it is asked again in {} s",
            secs(p.asked_later)
        ))
    } else if fixed && p.floor > now {
        Some(format!(
            "{at} is asked at most once a minute; it is asked again in {} s",
            secs(p.floor)
        ))
    } else {
        None
    }
}

/// After a request: the floor from now on (`None` for none), and what an
/// answer 429 asked for.
pub fn note(pace: &Paced, floor: Option<Duration>, wait: Option<Duration>) {
    let now = Instant::now();
    if let Ok(mut p) = pace.lock() {
        if let Some(f) = floor {
            p.floor = p.floor.max(now + f);
        }
        if let Some(w) = wait {
            p.asked_later = p.asked_later.max(now + w);
        }
    }
}

/// A device's pace, free to be asked now.
pub fn pace() -> Paced {
    let now = Instant::now();
    Arc::new(Mutex::new(Pace {
        floor: now,
        asked_later: now,
    }))
}

/// The certificate a TLS connection accepts.
#[derive(Debug, Clone)]
pub enum Tls {
    /// The device's own, remembered when it was added: only this SHA-256.
    Pin(String),
    /// Any certificate, its SHA-256 recorded here: while a device is added
    /// or tried. Once one is recorded, the target accepts only that one.
    Learn(Learned),
    /// A host written out: the machine's root certificates.
    Roots,
}

/// Where an HTTP device is and how to sign in to it.
#[derive(Debug, Clone)]
pub struct Target {
    host: String,
    port: u16,
    /// The host and port as the address writes them: the `Host` header.
    authority: String,
    prefix: String,
    /// The sign-in's header and its value, which is never shown.
    sign_in: Option<(HeaderName, HeaderValue)>,
    timeout: Duration,
    /// How the addresses the host resolves to are checked.
    check: Check,
    /// TLS, and the certificate it accepts; `None` for plain HTTP.
    tls: Option<Tls>,
    /// Where it is, as a sentence names it: "the device at <address>", or
    /// "the host <name>" for a host written out. A host name is never the
    /// first word of a sentence, so it is never given a capital letter.
    at: String,
    /// What the person entered for the sign-in, as an answer 401 or 403
    /// names it ([`sign_in_named`]).
    entered: String,
    /// Root certificates (DER) trusted beside the machine's: the tests'
    /// own authority; none in the program.
    roots: Vec<Vec<u8>>,
}

/// A device's answer: its status and its body as JSON (or as a JSON string
/// of the text when it is not JSON), and how long it asks to be left alone
/// when it answered 429 with `Retry-After`.
#[derive(Debug)]
pub struct Answer {
    pub status: u16,
    pub body: Value,
    pub retry_after: Option<Duration>,
}

/// A value of the sign-in as a header value: refused, before anything is
/// sent, when it holds a line end or another control character.
fn header_value(value: &str, what: &str) -> Result<HeaderValue, String> {
    if value.chars().any(char::is_control) {
        return Err(format!(
            "the {what} holds a line end or another control character, so nothing is sent"
        ));
    }
    let mut v = HeaderValue::from_str(value).map_err(|_| format!("the {what} cannot be sent in a header"))?;
    v.set_sensitive(true);
    Ok(v)
}

impl Target {
    /// The target of a device that runs: over HTTPS to an address the
    /// person entered, only the certificate remembered for it.
    pub fn new(inst: &Instance) -> Result<Target, String> {
        Target::build(inst, None)
    }

    /// The target of a device being added or tried, or of one whose new
    /// certificate is being learnt: over HTTPS to an address the person
    /// entered, the certificate it shows is accepted, whatever is remembered
    /// for it, and recorded in the slot answered beside it once a handshake
    /// with it is complete; only that one from then on.
    pub fn learning(inst: &Instance) -> Result<(Target, Learned), String> {
        let slot = Arc::new(Mutex::new(None));
        Target::build(inst, Some(slot.clone())).map(|t| (t, slot))
    }

    fn build(inst: &Instance, learn: Option<Learned>) -> Result<Target, String> {
        let conn = inst
            .model
            .desc
            .connection
            .as_ref()
            .and_then(|c| c.http.as_ref())
            .ok_or("the description has no HTTP connection")?;
        let base = inst.fill(&conn.base)?;
        let (https, rest) = match (base.strip_prefix("https://"), base.strip_prefix("http://")) {
            (Some(rest), _) => (true, rest),
            (None, Some(rest)) => (false, rest),
            (None, None) => return Err(format!("{base} does not start with http:// or https://")),
        };
        let (authority, prefix) = match rest.find('/') {
            Some(i) => (&rest[..i], rest[i..].trim_end_matches('/')),
            None => (rest, ""),
        };
        if !convert::valid_host(authority) {
            return Err(format!(
                "the address {authority} is not a host name or an address"
            ));
        }
        let (host, port) = convert::host_port(authority, if https { 443 } else { 80 })
            .ok_or_else(|| format!("the address {authority} has no valid port"))?;
        let filled = |v: &Option<String>| v.as_ref().map(|t| inst.fill(t)).transpose();
        let sign_in = match conn.auth.unwrap_or(Auth::None) {
            Auth::None => None,
            Auth::Basic => {
                let user = filled(&conn.user)?.unwrap_or_default();
                let password = filled(&conn.password)?.unwrap_or_default();
                if user.is_empty() && password.is_empty() {
                    None
                } else {
                    let value = format!(
                        "Basic {}",
                        convert::base64(format!("{user}:{password}").as_bytes())
                    );
                    Some((AUTHORIZATION, header_value(&value, "sign-in")?))
                }
            }
            Auth::Bearer => match filled(&conn.token)?.filter(|t| !t.is_empty()) {
                Some(t) => Some((AUTHORIZATION, header_value(&format!("Bearer {t}"), "token")?)),
                None => None,
            },
            Auth::Header => {
                let name = conn.header.as_deref().unwrap_or_default();
                if !crate::desc::header_allowed(name) {
                    return Err(format!("{name} cannot carry the key"));
                }
                let key = filled(&conn.key)?.unwrap_or_default();
                // An empty setting sends no header, as an empty password
                // sends no sign-in.
                let empty = convert::placeholders(conn.key.as_deref().unwrap_or_default())
                    .iter()
                    .all(|n| inst.setting(n).is_none_or(|v| v.is_empty()));
                if empty {
                    None
                } else {
                    let name = HeaderName::from_bytes(name.as_bytes())
                        .map_err(|_| format!("{name} is not a header's name"))?;
                    Some((name, header_value(&key, "key")?))
                }
            }
        };
        let written_out = conn.host_written_out();
        let at = if written_out {
            format!("the host {authority}")
        } else {
            format!("the device at {authority}")
        };
        let check = match (inst.model.guarded, written_out) {
            (false, _) => Check::None,
            (true, false) => Check::NotThisMachine,
            (true, true) => Check::Public,
        };
        let tls = match (https, written_out, learn) {
            // A device added over HTTPS is not asked over plain HTTP until
            // the person confirms it (Reconnect), whatever the description
            // says now.
            (false, false, None) if inst.pin.is_some() => return Err(Trouble::Plain.text()),
            (false, ..) => None,
            (true, true, _) => Some(Tls::Roots),
            (true, false, Some(slot)) => Some(Tls::Learn(slot)),
            (true, false, None) => match &inst.pin {
                Some(pin) => Some(Tls::Pin(pin.clone())),
                None => return Err(Trouble::None.text()),
            },
        };
        Ok(Target {
            host,
            port,
            authority: authority.to_owned(),
            prefix: prefix.to_owned(),
            sign_in,
            timeout: inst.model.http_timeout,
            check,
            tls,
            at,
            entered: sign_in_named(inst),
            roots: Vec::new(),
        })
    }

    /// What an answer that is not a success means, in plain words: a
    /// refused sign-in names what the person entered for it.
    pub fn status_text(&self, status: u16) -> String {
        match status {
            401 | 403 => format!("the device did not accept {} (HTTP {status})", self.entered),
            s => status_text(s),
        }
    }

    /// Trusts a root certificate of the tests' own beside the machine's.
    #[cfg(test)]
    fn with_root(mut self, der: &[u8]) -> Target {
        self.roots.push(der.to_vec());
        self
    }

    /// Where it is, as a sentence names it: "the device at <address>" or
    /// "the host <name>".
    pub fn at(&self) -> &str {
        &self.at
    }

    /// The host as the address names it, for messages.
    pub fn authority(&self) -> &str {
        &self.authority
    }

    /// Whether the certificate is checked against the machine's root
    /// certificates (a host written out).
    pub fn by_roots(&self) -> bool {
        matches!(self.tls, Some(Tls::Roots))
    }

    /// A connection to the device: the host resolved once and checked, the
    /// first of its addresses that accepts within 3 s, and over HTTPS the
    /// handshake within 3 s more. Nothing of the request is sent here.
    pub async fn connect(&self) -> Result<Stream, String> {
        let addresses = guard::resolve(&self.host, self.port, self.check).await?;
        let tcp = tokio::time::timeout(limits::CONNECT, async {
            let mut last = None;
            for a in &addresses {
                match TcpStream::connect(a).await {
                    Ok(s) => return Ok(s),
                    Err(e) => last = Some(e),
                }
            }
            Err(last.map_or_else(|| "no address".to_owned(), |e| e.to_string()))
        })
        .await
        .map_err(|_| format!("{} did not accept a connection within 3 s", self.at))?
        .map_err(|e| format!("could not connect to {}: {e}", self.at))?;
        let _ = tcp.set_nodelay(true);
        let Some(tls) = &self.tls else {
            return Ok(Stream::Plain(tcp));
        };
        // While learning: the slot is filled from the completed handshake
        // below, never by the verifier, which sees a certificate before its
        // holder has signed the handshake with its key.
        let mut learning = None;
        let connector = match tls {
            Tls::Pin(pin) => local::connector(&local::Trust::Pin(pin.clone())).map_err(|e| e.to_string())?,
            Tls::Learn(slot) => {
                // One certificate for the whole try: the first one shown by
                // a peer that held its key.
                let learned = slot.lock().ok().and_then(|s| s.clone());
                let trust = match learned {
                    Some(pin) => local::Trust::Pin(pin),
                    None => {
                        learning = Some(slot.clone());
                        local::Trust::Learn(Arc::new(Mutex::new(None)))
                    }
                };
                local::connector(&trust).map_err(|e| e.to_string())?
            }
            Tls::Roots => {
                homesm_modkit::https::root_connector(homesm_tls::Link::DeviceClient, self.roots.clone())?
            }
        };
        let name = match self.host.parse::<std::net::IpAddr>() {
            Ok(ip) => tokio_rustls::rustls::pki_types::ServerName::IpAddress(ip.into()),
            Err(_) => tokio_rustls::rustls::pki_types::ServerName::try_from(self.host.clone())
                .map_err(|_| format!("the name {} is not one a certificate can carry", self.host))?,
        };
        let stream = tokio::time::timeout(limits::CONNECT, connector.connect(name, tcp))
            .await
            .map_err(|_| format!("{} did not finish TLS within 3 s", self.at))?
            .map_err(|e| {
                let e = local::named(e);
                if local::is_other_certificate(&e) {
                    OTHER_CERTIFICATE.to_owned()
                } else if e.get_ref().is_some_and(|i| i.is::<tokio_rustls::rustls::Error>()) {
                    // TLS itself failed (the remembered certificate shown
                    // without its key, a broken handshake): the library's
                    // words go to the log only.
                    tracing::warn!("{}: TLS: {e}", self.authority);
                    format!("{} answered, but {SECURE_FAILED}", self.at)
                } else {
                    format!("{} closed the connection during TLS: {e}", self.at)
                }
            })?;
        if let Some(slot) = learning {
            let shown = stream
                .get_ref()
                .1
                .peer_certificates()
                .and_then(|c| c.first())
                .map(|c| local::fingerprint(c))
                .ok_or_else(|| format!("{} showed no certificate", self.at))?;
            if let Ok(mut s) = slot.lock() {
                *s = Some(shown);
            }
        }
        Ok(Stream::Tls(Box::new(stream)))
    }

    /// One request; `body` is sent as JSON, or as text when it is a string.
    pub async fn request(
        &self,
        method: HttpMethod,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Answer, String> {
        let uri = format!("{}{path}", self.prefix);
        let (bytes, content_type) = match body {
            None => (Bytes::new(), None),
            Some(Value::String(s)) => (Bytes::from(s.clone()), Some("text/plain; charset=utf-8")),
            Some(v) => (Bytes::from(v.to_string()), Some("application/json")),
        };
        let method = match method {
            HttpMethod::Get => hyper::Method::GET,
            HttpMethod::Post => hyper::Method::POST,
            HttpMethod::Put => hyper::Method::PUT,
        };
        let mut builder = hyper::Request::builder()
            .method(method)
            .uri(uri.as_str())
            .header(HOST, self.authority.as_str())
            .header(USER_AGENT, "homesm")
            .header(CONNECTION, "close");
        if let Some((name, value)) = &self.sign_in {
            builder = builder.header(name.clone(), value.clone());
        }
        if let Some(t) = content_type {
            builder = builder.header(CONTENT_TYPE, t);
        }
        let req = builder
            .body(Full::new(bytes))
            .map_err(|e| format!("{uri} is not a valid request: {e}"))?;
        let exchange = async {
            let stream = self.connect().await?;
            let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
                .await
                .map_err(|e| format!("{} did not answer: {e}", self.at))?;
            let ask = async move {
                let res = sender
                    .send_request(req)
                    .await
                    .map_err(|e| format!("{} did not answer: {e}", self.at))?;
                let status = res.status().as_u16();
                let retry_after = (status == 429)
                    .then(|| {
                        res.headers()
                            .get(RETRY_AFTER)
                            .and_then(|v| v.to_str().ok())
                            .and_then(retry_after)
                    })
                    .flatten();
                let body = Limited::new(res.into_body(), limits::HTTP_BODY)
                    .collect()
                    .await
                    .map_err(|e| format!("the answer broke off or is larger than 64 KiB: {e}"))?
                    .to_bytes();
                Ok::<_, String>((status, retry_after, body))
            };
            // The connection is driven beside the request and ends with it.
            let (answer, _) = tokio::join!(ask, conn);
            answer
        };
        let (status, retry_after, body) =
            tokio::time::timeout(self.timeout, exchange).await.map_err(|_| {
                format!(
                    "{} did not answer within {} s",
                    self.at,
                    self.timeout.as_secs_f64()
                )
            })??;
        Ok(Answer {
            status,
            body: convert::parse_payload(&body),
            retry_after,
        })
    }
}

/// A `Retry-After` in seconds or as an HTTP date, at most
/// [`limits::RETRY_AFTER_MAX`].
fn retry_after(text: &str) -> Option<Duration> {
    let text = text.trim();
    let wait = if text.bytes().all(|b| b.is_ascii_digit()) && !text.is_empty() {
        Duration::from_secs(
            text.parse::<u64>()
                .unwrap_or(u64::MAX)
                .min(limits::RETRY_AFTER_MAX.as_secs()),
        )
    } else {
        let at = homesm_modkit::https::parse_http_date(text)?;
        let ms = at.saturating_sub(homesm_base::time::now_ms()).max(0);
        Duration::from_millis(u64::try_from(ms).unwrap_or(0))
    };
    Some(wait.min(limits::RETRY_AFTER_MAX))
}

/// What the person entered for a device's sign-in, as an answer 401 or 403
/// names it: "the <title>" of the setting the sign-in holds, both titles
/// joined by "or" when it holds two (a user name and a password), and "the
/// sign-in" when it holds no setting.
pub fn sign_in_named(inst: &Instance) -> String {
    let Some(h) = inst.model.desc.connection.as_ref().and_then(|c| c.http.as_ref()) else {
        return "the sign-in".into();
    };
    let fields: Vec<&Option<String>> = match h.auth.unwrap_or(Auth::None) {
        Auth::None => Vec::new(),
        Auth::Basic => vec![&h.user, &h.password],
        Auth::Bearer => vec![&h.token],
        Auth::Header => vec![&h.key],
    };
    let mut titles: Vec<&str> = Vec::new();
    for name in fields
        .into_iter()
        .flatten()
        .flat_map(|t| convert::placeholders(t))
    {
        if let Some(s) = inst.model.desc.settings.get(name)
            && !titles.contains(&s.title.as_str())
        {
            titles.push(&s.title);
        }
    }
    match titles.as_slice() {
        [] => "the sign-in".into(),
        [one] => format!("the {one}"),
        [first, second, ..] => format!("the {first} or {second}"),
    }
}

/// What a status that is not a success means, in plain words; a refused
/// sign-in as [`Target::status_text`] names it, where the device is known.
pub fn status_text(status: u16) -> String {
    match status {
        300..=399 => format!("the device answered with a redirect (HTTP {status}), which is never followed"),
        401 | 403 => format!("the device did not accept the sign-in (HTTP {status})"),
        404 => "the device does not know this request (HTTP 404); is it the model described?".into(),
        429 => "the device asks to be asked less often (HTTP 429)".into(),
        s => format!("the device answered HTTP {s}"),
    }
}

/// A path with its `{name}` placeholders filled from the command's
/// arguments, then the settings, URL-encoded.
pub fn path(inst: &Instance, path: &str, args: &BTreeMap<String, Data>) -> Result<String, String> {
    convert::fill(path, |name| {
        let text = match args.get(name) {
            Some(Data::Number(n)) => convert::num(*n).to_string(),
            Some(Data::Bool(b)) => b.to_string(),
            Some(Data::Text(t)) => t.clone(),
            Some(_) => return None,
            None => inst.setting(name)?,
        };
        Some(convert::url_encode(&text))
    })
}

struct Scheduled {
    due: Instant,
    every: Duration,
}

pub struct HttpDriver {
    target: Target,
    polls: Vec<Scheduled>,
    failures: u32,
    /// No poll before the floor after the last request, nor before what a
    /// 429 asked for; shared with the module so that a new start of the
    /// device's task keeps it.
    pace: Paced,
    /// The answers the device gave when it was added or reconnected: read
    /// when the task starts, in place of a first round of polls.
    first: Option<Asked>,
}

impl HttpDriver {
    /// A driver; with `first`, one that starts from what the device answered
    /// when it was added or reconnected: those requests count as its last ones, so its
    /// polls keep the floor after them, and a host written out is not
    /// asked twice within a minute.
    pub fn starting(inst: &Instance, pace: Paced, first: Option<Asked>) -> Result<HttpDriver, String> {
        let now = Instant::now();
        let first = first.filter(|a| a.answers.len() == inst.model.polls.len());
        if let Some(a) = &first
            && let Ok(mut p) = pace.lock()
        {
            p.floor = p.floor.max(a.at + inst.model.poll_floor);
        }
        Ok(HttpDriver {
            target: Target::new(inst)?,
            polls: inst
                .model
                .polls
                .iter()
                .map(|p| Scheduled {
                    due: first.as_ref().map_or(now, |a| a.at + p.every),
                    every: p.every,
                })
                .collect(),
            failures: 0,
            pace,
            first,
        })
    }

    /// When the task starts: the values of the answers the device gave
    /// when it was added or reconnected, without asking it again.
    pub fn start(&mut self, ctx: &mut Ctx) {
        let Some(first) = self.first.take() else {
            return;
        };
        ctx.set_online(true);
        ctx.set_problem(None);
        for (i, body) in first.answers.iter().enumerate() {
            self.read(ctx, i, body);
        }
    }

    /// Reads the values that come from poll `i` out of its answer.
    fn read(&self, ctx: &mut Ctx, i: usize, body: &Value) {
        let model = ctx.inst.model.clone();
        for (idx, b) in model.values.iter().enumerate() {
            if let Source::Http { poll, pointer } = &b.source
                && *poll == i
                && let Some(raw) = convert::pointer(body, Some(pointer))
            {
                ctx.read(idx, raw);
            }
        }
    }

    /// The earliest time the device may be asked again.
    fn earliest(&self) -> Instant {
        self.pace
            .lock()
            .map(|p| p.floor.max(p.asked_later))
            .unwrap_or_else(|_| Instant::now())
    }

    pub fn next_due(&self) -> Option<Instant> {
        let earliest = self.earliest();
        self.polls
            .iter()
            .map(|p| p.due)
            .min()
            .map(|due| due.max(earliest))
    }

    pub async fn poll_due(&mut self, ctx: &mut Ctx, now: Instant) {
        for i in 0..self.polls.len() {
            // One poll after another keeps the floor between them too.
            if self.polls[i].due <= now && Instant::now() >= self.earliest() {
                self.poll(ctx, i).await;
            }
        }
    }

    /// After a request: the floor from now on, and what an answer 429 asked
    /// for. `floor` is `None` for a command, which the floor of the polls
    /// does not hold back (a command goes only to an address the person
    /// entered: a description that writes its host out has none).
    fn paced(&self, floor: Option<Duration>, wait: Option<Duration>) {
        note(&self.pace, floor, wait);
    }

    async fn poll(&mut self, ctx: &mut Ctx, i: usize) {
        let model = ctx.inst.model.clone();
        let Some(poll) = model.polls.get(i) else {
            return;
        };
        let mut wait = None;
        let result = match path(&ctx.inst, &poll.request.path, &BTreeMap::new()) {
            Ok(p) => {
                let body = poll
                    .request
                    .body
                    .as_ref()
                    .and_then(|b| convert::render(b, &BTreeMap::new(), &[]).ok().flatten());
                match self.target.request(poll.request.method, &p, body.as_ref()).await {
                    Ok(a) if (200..300).contains(&a.status) => Ok(a.body),
                    Ok(a) => {
                        wait = a.retry_after;
                        Err(self.target.status_text(a.status))
                    }
                    Err(e) => Err(e),
                }
            }
            Err(e) => Err(e),
        };
        let now = Instant::now();
        self.paced(Some(model.poll_floor), wait);
        let ok = result.is_ok();
        match result {
            Ok(body) => {
                if self.failures >= 2 {
                    // Back: every poll runs again at once.
                    for p in self.polls.iter_mut() {
                        p.due = now;
                    }
                }
                self.failures = 0;
                ctx.set_online(true);
                ctx.set_problem(None);
                self.read(ctx, i, &body);
            }
            Err(e) if is_certificate_problem(&e) => {
                // Offline at once, with the problem: nothing is sent to it
                // until the person accepts the certificate it shows.
                if self.failures < 2 {
                    tracing::warn!("{}: {e}", ctx.id());
                }
                self.failures = self.failures.max(2).saturating_add(1);
                ctx.set_online(false);
                ctx.set_problem(Some(Trouble::Other.text()));
            }
            Err(e) => {
                self.failures += 1;
                if self.failures == 2 {
                    tracing::warn!("{} cannot be reached: {e}", ctx.id());
                }
                // A secure connection that failed is named in the module's
                // health; the device is one that does not answer, and
                // nothing was sent to it.
                let secure = e.contains(SECURE_FAILED);
                if secure {
                    self.failures = self.failures.max(2);
                    ctx.set_problem(Some(SECURE_FAILED.to_owned()));
                } else if ctx.problem().is_some_and(|p| p == SECURE_FAILED) {
                    ctx.set_problem(None);
                }
                if self.failures >= 2 {
                    ctx.set_online(false);
                }
            }
        }
        let s = &mut self.polls[i];
        s.due = next_due(s.due, s.every, now, ok, self.failures);
    }

    pub async fn send(
        &mut self,
        ctx: &mut Ctx,
        cmd: &CommandBinding,
        args: &BTreeMap<String, Data>,
    ) -> Result<Ack, String> {
        let Sink::Http(req) = &cmd.sink else {
            return Err("not an HTTP command".into());
        };
        // What the device asked for with an answer 429 holds for commands
        // too. (A command goes when it is sent otherwise: the floor holds
        // polls, and a description that writes its host out has no
        // commands.)
        let now = Instant::now();
        let later = self.pace.lock().map(|p| p.asked_later).unwrap_or(now);
        if later > now {
            return Err(format!(
                "the device asked to be asked less often (HTTP 429); it is asked again in {} s",
                later.saturating_duration_since(now).as_secs_f64().ceil()
            ));
        }
        let p = path(&ctx.inst, &req.path, args)?;
        let body = match &req.body {
            Some(t) => convert::render(t, args, &cmd.def.args)?,
            None => None,
        };
        let a = match self.target.request(req.method, &p, body.as_ref()).await {
            Ok(a) => a,
            Err(e) if is_certificate_problem(&e) => {
                ctx.set_online(false);
                ctx.set_problem(Some(Trouble::Other.text()));
                return Err(Trouble::Other.text());
            }
            Err(e) => {
                if e.contains(SECURE_FAILED) {
                    ctx.set_problem(Some(SECURE_FAILED.to_owned()));
                }
                return Err(e);
            }
        };
        self.paced(None, a.retry_after);
        if !(200..300).contains(&a.status) {
            return Err(self.target.status_text(a.status));
        }

        self.failures = 0;
        ctx.set_online(true);
        // The answer often carries the new state: read it with the
        // pointers of the capability's values.
        let model = ctx.inst.model.clone();
        for (idx, b) in model.values.iter().enumerate() {
            if b.part == cmd.part
                && b.capability == cmd.capability
                && let Source::Http { pointer, .. } = &b.source
                && !pointer.is_empty()
                && let Some(raw) = a.body.pointer(pointer)
            {
                ctx.read(idx, raw);
            }
        }
        Ok(Ack::Device(format!("the device answered HTTP {}", a.status)))
    }

    /// Runs the polls the given values come from: now, or, while the floor
    /// or an answer 429 holds the device, as soon as they let it be asked.
    pub async fn refresh(&mut self, ctx: &mut Ctx, values: &[usize]) {
        let model = ctx.inst.model.clone();
        let mut polls: Vec<usize> = values
            .iter()
            .filter_map(|i| match model.values.get(*i).map(|b| &b.source) {
                Some(Source::Http { poll, .. }) => Some(*poll),
                _ => None,
            })
            .collect();
        polls.sort_unstable();
        polls.dedup();
        for p in polls {
            if Instant::now() >= self.earliest() {
                self.poll(ctx, p).await;
            } else if let Some(s) = self.polls.get_mut(p) {
                // Due now: the device's task asks it once the device may be
                // asked ([`HttpDriver::next_due`]).
                s.due = s.due.min(Instant::now());
            }
        }
    }
}

/// Tries a device: every poll must answer, and at least one of the
/// description's values must be in the answers. Over HTTPS to an address
/// the person entered, a device with a certificate remembered for it
/// (`inst.pin`) is asked with that one accepted and no other; one without
/// (being added) with the first certificate it shows, whose SHA-256 is
/// answered, to be remembered for it. Answers too what the device answered
/// and when: a device added or reconnected starts from that
/// ([`HttpDriver::starting`]). `pace` is the device's, or the address's
/// while it is added: nothing is asked while an answer 429's wait holds, or
/// within a minute of the last request to a host written out, and each
/// request sets both anew.
pub async fn ask(inst: &Instance, pace: &Paced) -> Result<(Option<String>, Asked), String> {
    let (target, learned) = match &inst.pin {
        Some(pin) => (Target::new(inst)?, Arc::new(Mutex::new(Some(pin.clone())))),
        None => Target::learning(inst)?,
    };
    if let Some(why) = held(pace, &target.at, written_out(inst)) {
        return Err(why);
    }
    let mut answers = Vec::with_capacity(inst.model.polls.len());
    let mut found = false;
    for (i, poll) in inst.model.polls.iter().enumerate() {
        let p = path(inst, &poll.request.path, &BTreeMap::new())?;
        let body = poll
            .request
            .body
            .as_ref()
            .and_then(|b| convert::render(b, &BTreeMap::new(), &[]).ok().flatten());
        let a = target.request(poll.request.method, &p, body.as_ref()).await;
        note(
            pace,
            Some(inst.model.poll_floor),
            a.as_ref().ok().and_then(|a| a.retry_after),
        );
        let a = a?;
        if !(200..300).contains(&a.status) {
            return Err(target.status_text(a.status));
        }
        found |= inst.model.values.iter().any(|b| match &b.source {
            Source::Http { poll, pointer } => {
                *poll == i
                    && convert::pointer(&a.body, Some(pointer))
                        .is_some_and(|raw| convert::to_catalogue(raw, &b.transform, b.def).is_some())
            }
            _ => false,
        });
        answers.push(a.body);
    }
    let at = Instant::now();
    if !found && !inst.model.polls.is_empty() {
        return Err(format!(
            "{} answered, but none of the values a {} reports were in its answers",
            target.at,
            inst.model.label()
        ));
    }
    let pin = learned.lock().ok().and_then(|s| s.clone());
    Ok((pin, Asked { at, answers }))
}

/// Learns the certificate a device shows, by the handshake alone: nothing of
/// a request and no secret is sent. Answers its SHA-256; for a description
/// over plain HTTP, or to a host written out, none.
pub async fn learn_certificate(inst: &Instance) -> Result<Option<String>, String> {
    let (target, learned) = Target::learning(inst)?;
    if !matches!(target.tls, Some(Tls::Learn(_))) {
        return Ok(None);
    }
    let stream = tokio::time::timeout(target.timeout, target.connect())
        .await
        .map_err(|_| {
            format!(
                "{} did not answer within {} s",
                target.at,
                target.timeout.as_secs_f64()
            )
        })??;
    drop(stream);
    Ok(learned.lock().ok().and_then(|s| s.clone()))
}

/// Reconnect, once the person accepted: over HTTPS, the certificate the
/// device shows now is learnt by a handshake alone, then the device is
/// asked with only that certificate accepted, so that whoever answers the
/// asking is the one whose certificate is kept. A device whose description
/// now reaches it over plain HTTP is asked so, as the person confirmed.
/// Answers the certificate to remember (none over plain HTTP) and what the
/// device answered, which its task starts from.
pub async fn accept_anew(inst: &Instance, pace: &Paced) -> Result<(Option<String>, Asked), String> {
    let https = inst
        .model
        .desc
        .connection
        .as_ref()
        .and_then(|c| c.http.as_ref())
        .is_some_and(|h| h.https());
    let pin = if https {
        Some(
            learn_certificate(inst)
                .await?
                .ok_or("the device is not reached over HTTPS at an address that was entered")?,
        )
    } else {
        None
    };
    let asked = Instance {
        id: inst.id.clone(),
        model: inst.model.clone(),
        settings: inst.settings.clone(),
        pin: pin.clone(),
    };
    let (_, answered) = ask(&asked, pace).await?;
    Ok((pin, answered))
}

/// Whether a device is asked at a host its description writes out.
pub fn written_out(inst: &Instance) -> bool {
    inst.model
        .desc
        .connection
        .as_ref()
        .and_then(|c| c.http.as_ref())
        .is_some_and(|h| h.host_written_out())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use super::*;
    use crate::desc;
    use crate::device::Settings;
    use crate::testdevice::{Authority, Device, Identity, Mode};

    const EXAMPLE: &str =
        include_str!("../../../contracts/examples/device-descriptions/example-https-plug.device.yaml");
    const KEY: &str = "k3y-of-the-plug";

    /// The example description with its address and port as given.
    fn instance(base: &str, key: &str, pin: Option<String>) -> Instance {
        let text = EXAMPLE.replace("https://{host}:8443", base);
        let model = desc::parse(&text, "test").unwrap().unwrap();
        Instance {
            id: "dev_t".into(),
            model: Arc::new(model),
            settings: [
                ("host".to_string(), Value::from("127.0.0.1")),
                ("api_key".to_string(), Value::from(key)),
            ]
            .into(),
            pin,
        }
    }

    fn base(d: &Device) -> String {
        format!("https://{{host}}:{}", d.addr.port())
    }

    #[tokio::test]
    async fn a_pinned_certificate_is_taken_only_from_the_one_who_holds_its_key() {
        let own = Identity::own(&["plug.local"]);
        let other = Identity::own(&["plug.local"]);
        let device = Device::start("127.0.0.1:0", &own, KEY).await;
        let inst = instance(&base(&device), KEY, Some(own.sha256()));
        let target = Target::new(&inst).unwrap();
        let a = target.request(HttpMethod::Get, "/api/state", None).await.unwrap();
        assert_eq!(a.status, 200);
        assert_eq!(device.seen().len(), 1);
        assert_eq!(device.seen()[0].headers["x-api-key"], KEY);

        // The remembered certificate, shown by a peer that does not hold its
        // key: the handshake's signature fails, and nothing is sent.
        device.show_stolen(&own, &other);
        let e = target
            .request(HttpMethod::Get, "/api/state", None)
            .await
            .unwrap_err();
        assert!(!is_certificate_problem(&e), "{e}");
        assert!(
            e.contains(SECURE_FAILED) && !e.contains("TLS"),
            "the library's words go to the log only: {e}"
        );
        assert_eq!(device.seen().len(), 1, "no request reached it");

        // Another certificate, with its own key: refused as one.
        device.show(&other);
        let e = target
            .request(HttpMethod::Get, "/api/state", None)
            .await
            .unwrap_err();
        assert!(e.contains(OTHER_CERTIFICATE), "{e}");
        assert_eq!(device.seen().len(), 1, "no request reached it");

        // Without a remembered certificate a device is not asked at all.
        let e = Target::new(&instance(&base(&device), KEY, None)).unwrap_err();
        assert!(is_certificate_problem(&e), "{e}");
    }

    #[tokio::test]
    async fn a_certificate_is_learnt_by_the_handshake_alone() {
        let own = Identity::own(&["plug.local"]);
        let device = Device::start("127.0.0.1:0", &own, KEY).await;
        let inst = instance(&base(&device), KEY, None);
        assert_eq!(learn_certificate(&inst).await.unwrap(), Some(own.sha256()));
        assert_eq!(device.state.connections.load(Ordering::SeqCst), 1);
        assert!(device.seen().is_empty(), "no request, no key");
        // Adding a device: the certificate it showed, and only that one.
        assert_eq!(ask(&inst, &pace()).await.unwrap().0, Some(own.sha256()));
        assert_eq!(device.seen().len(), 1);
    }

    #[tokio::test]
    async fn a_refused_sign_in_is_named_by_what_the_person_entered() {
        let own = Identity::own(&["plug.local"]);
        let device = Device::start("127.0.0.1:0", &own, KEY).await;
        let inst = instance(&base(&device), "a wrong key", Some(own.sha256()));
        let e = ask(&inst, &pace()).await.unwrap_err();
        assert_eq!(e, "the device did not accept the API key (HTTP 401)");
        // Two settings in the sign-in: both titles, joined by "or"; none:
        // the sign-in.
        let basic = EXAMPLE
            .replace(
                "auth: header, header: X-Api-Key, key: \"{api_key}\"",
                "auth: basic, user: \"{user}\", password: \"{api_key}\"",
            )
            .replace(
                "  api_key: {type: string, format: password, title: API key}\n",
                "  api_key: {type: string, format: password, title: Password}\n  user: {type: string, title: User name}\n",
            );
        let model = desc::parse(&basic, "test").unwrap().unwrap();
        let named = |model: desc::Model| {
            sign_in_named(&Instance {
                id: "dev_t".into(),
                model: Arc::new(model),
                settings: Settings::new(),
                pin: None,
            })
        };
        assert_eq!(named(model), "the User name or Password");
        let fixed_user = basic.replace("user: \"{user}\"", "user: admin");
        assert_eq!(
            named(desc::parse(&fixed_user, "test").unwrap().unwrap()),
            "the Password"
        );
        let none = written_out("localhost", 1, false);
        assert_eq!(sign_in_named(&none), "the sign-in");
        // A host name is never the first word of a sentence: no capital.
        let e = Target::new(&instance("https://{host}:1", KEY, Some(own.sha256())))
            .unwrap()
            .request(HttpMethod::Get, "/", None)
            .await
            .unwrap_err();
        assert!(
            e.starts_with("could not connect to the device at 127.0.0.1:1"),
            "{e}"
        );
    }

    #[tokio::test]
    async fn a_key_with_a_line_end_or_a_control_character_is_never_sent() {
        let own = Identity::own(&["plug.local"]);
        let device = Device::start("127.0.0.1:0", &own, KEY).await;
        for key in ["k\r\nX-Evil: 1", "k\nx", "k\tx", "k\u{7f}x", "k\u{85}x"] {
            let inst = instance(&base(&device), key, Some(own.sha256()));
            let e = Target::new(&inst).unwrap_err();
            assert!(e.contains("control character"), "{key:?}: {e}");
            assert!(!e.contains(key), "the key is not shown");
            assert!(ask(&inst, &pace()).await.is_err());
        }
        assert_eq!(
            device.state.connections.load(Ordering::SeqCst),
            0,
            "nothing was sent"
        );
        // A token of the bearer sign-in alike.
        let bearer = EXAMPLE.replace("https://{host}:8443", &base(&device)).replace(
            "auth: header, header: X-Api-Key, key: \"{api_key}\"",
            "auth: bearer, token: \"{api_key}\"",
        );
        let model = desc::parse(&bearer, "test").unwrap().unwrap();
        let inst = Instance {
            id: "dev_t".into(),
            model: Arc::new(model),
            settings: [
                ("host".to_string(), Value::from("127.0.0.1")),
                ("api_key".to_string(), Value::from("t\r\nX: y")),
            ]
            .into(),
            pin: Some(own.sha256()),
        };
        assert!(Target::new(&inst).unwrap_err().contains("control character"));
    }

    #[tokio::test]
    async fn a_redirect_is_never_followed() {
        let own = Identity::own(&["plug.local"]);
        let device = Device::start("127.0.0.1:0", &own, KEY).await;
        let elsewhere = Device::start("127.0.0.1:0", &own, KEY).await;
        device.answer(Mode::Redirect(format!(
            "https://127.0.0.1:{}/api/state",
            elsewhere.addr.port()
        )));
        let inst = instance(&base(&device), KEY, Some(own.sha256()));
        let a = Target::new(&inst)
            .unwrap()
            .request(HttpMethod::Get, "/api/state", None)
            .await
            .unwrap();
        assert_eq!(a.status, 302);
        assert!(status_text(a.status).contains("never followed"));
        let e = ask(&instance(&base(&device), KEY, None), &pace())
            .await
            .unwrap_err();
        assert!(e.contains("redirect"), "{e}");
        assert_eq!(
            elsewhere.state.connections.load(Ordering::SeqCst),
            0,
            "nothing at its Location"
        );
    }

    #[tokio::test]
    async fn an_answer_429_says_how_long_to_wait() {
        let own = Identity::own(&["plug.local"]);
        let device = Device::start("127.0.0.1:0", &own, KEY).await;
        device.answer(Mode::TooMany(7));
        let inst = instance(&base(&device), KEY, Some(own.sha256()));
        let a = Target::new(&inst)
            .unwrap()
            .request(HttpMethod::Get, "/api/state", None)
            .await
            .unwrap();
        assert_eq!((a.status, a.retry_after), (429, Some(Duration::from_secs(7))));
        assert_eq!(retry_after("120"), Some(Duration::from_secs(120)));
        assert_eq!(retry_after("99999999"), Some(limits::RETRY_AFTER_MAX));
        assert_eq!(retry_after("Thu, 01 Jan 1970 00:00:00 GMT"), Some(Duration::ZERO));
        assert_eq!(retry_after("soon"), None);
    }

    #[tokio::test]
    async fn a_device_that_says_nothing_is_given_up_within_the_time_out() {
        let own = Identity::own(&["plug.local"]);
        let device = Device::start("127.0.0.1:0", &own, KEY).await;
        device.answer(Mode::Silent);
        let inst = instance(&base(&device), KEY, Some(own.sha256()));
        let started = Instant::now();
        let e = Target::new(&inst)
            .unwrap()
            .request(HttpMethod::Get, "/api/state", None)
            .await
            .unwrap_err();
        assert!(e.contains("TLS within 3 s"), "{e}");
        assert!(started.elapsed() < Duration::from_millis(4500));
    }

    #[tokio::test]
    async fn polls_keep_the_floor_and_what_an_answer_429_asks_for() {
        let own = Identity::own(&["plug.local"]);
        let device = Device::start("127.0.0.1:0", &own, KEY).await;
        // A poll every second, over HTTPS: at most every 5 s.
        let text = EXAMPLE
            .replace("https://{host}:8443", &base(&device))
            .replace("every: PT10S", "every: PT1S");
        let model = desc::parse(&text, "test").unwrap().unwrap();
        let inst = Arc::new(Instance {
            id: "dev_t".into(),
            model: Arc::new(model),
            settings: [
                ("host".to_string(), Value::from("127.0.0.1")),
                ("api_key".to_string(), Value::from(KEY)),
            ]
            .into(),
            pin: Some(own.sha256()),
        });
        let (notifier, _requests, _runner) = homesm_modkit::start(crate::info());
        let mut ctx = Ctx::new(inst.clone(), notifier);
        let paced = pace();
        let mut driver = HttpDriver::starting(&inst, paced.clone(), None).unwrap();
        let t0 = Instant::now();
        driver.poll_due(&mut ctx, t0).await;
        assert_eq!(device.seen().len(), 1);
        assert!(driver.next_due().unwrap() >= t0 + limits::HTTPS_EVERY);
        // Due again at once: nothing is asked before the floor.
        driver
            .poll_due(&mut ctx, Instant::now() + Duration::from_secs(60))
            .await;
        assert_eq!(device.seen().len(), 1);
        // A refresh after a command waits for the floor too.
        driver.refresh(&mut ctx, &[0]).await;
        assert_eq!(device.seen().len(), 1);
        // The device's task started anew (a new certificate, a changed
        // description) keeps the floor.
        let mut again = HttpDriver::starting(&inst, paced.clone(), None).unwrap();
        again.poll_due(&mut ctx, Instant::now()).await;
        assert_eq!(device.seen().len(), 1);
        // 429 with Retry-After: 30 puts the next poll off by as much.
        device.answer(Mode::TooMany(30));
        let mut driver = HttpDriver::starting(&inst, pace(), None).unwrap();
        let t1 = Instant::now();
        driver.poll_due(&mut ctx, t1).await;
        assert_eq!(device.seen().len(), 2);
        assert!(driver.next_due().unwrap() >= t1 + Duration::from_secs(30));
        // A command too waits what the device asked for, and is not sent.
        let model = inst.model.clone();
        let cmd = model.command("main", "onoff", "turn_on").unwrap();
        let e = driver.send(&mut ctx, cmd, &BTreeMap::new()).await.unwrap_err();
        assert!(e.contains("HTTP 429"), "{e}");
        assert_eq!(device.seen().len(), 2);
    }

    #[tokio::test]
    async fn a_device_added_starts_from_its_answers_and_is_not_asked_again_before_the_floor() {
        // A local device over HTTPS: the add flow's asking counts as its
        // last request, and its task reads the answers it gave then.
        let own = Identity::own(&["plug.local"]);
        let device = Device::start("127.0.0.1:0", &own, KEY).await;
        let inst = Arc::new(instance(&base(&device), KEY, None));
        let (pin, asked) = ask(&inst, &pace()).await.unwrap();
        assert_eq!(pin, Some(own.sha256()));
        assert_eq!(device.seen().len(), 1);
        let added = Arc::new(Instance {
            id: "dev_t".into(),
            model: inst.model.clone(),
            settings: inst.settings.clone(),
            pin,
        });
        let (notifier, _requests, _runner) = homesm_modkit::start(crate::info());
        let mut ctx = Ctx::new(added.clone(), notifier);
        let at = asked.at;
        let mut driver = HttpDriver::starting(&added, pace(), Some(asked)).unwrap();
        driver.start(&mut ctx);
        assert!(driver.next_due().unwrap() >= at + limits::HTTPS_EVERY);
        driver.poll_due(&mut ctx, Instant::now()).await;
        driver.refresh(&mut ctx, &[0]).await;
        assert_eq!(device.seen().len(), 1, "asked once when added");

        // A host written out: the next request a minute after the add's.
        let authority = Authority::new();
        let named = authority.issue(&["localhost"]);
        let cloud = Device::start("127.0.0.1:0", &named, KEY).await;
        let inst = Arc::new(written_out("localhost", cloud.addr.port(), false));
        let asked = Asked {
            at: Instant::now(),
            answers: vec![serde_json::json!({}); inst.model.polls.len()],
        };
        let at = asked.at;
        let (notifier, _requests2, _runner2) = homesm_modkit::start(crate::info());
        let mut ctx = Ctx::new(inst.clone(), notifier);
        let mut driver = HttpDriver::starting(&inst, pace(), Some(asked)).unwrap();
        driver.target = driver.target.clone().with_root(&authority.der);
        driver.start(&mut ctx);
        assert!(driver.next_due().unwrap() >= at + limits::FIXED_HOST_EVERY);
        driver.poll_due(&mut ctx, Instant::now()).await;
        driver.refresh(&mut ctx, &[0]).await;
        assert!(cloud.seen().is_empty(), "nothing within the minute after the add");
    }

    #[tokio::test]
    async fn reconnect_keeps_the_certificate_of_the_one_it_asks() {
        let old = Identity::own(&["plug.local"]);
        let new = Identity::own(&["plug.local"]);
        let other = Identity::own(&["plug.local"]);
        let device = Device::start("127.0.0.1:0", &new, KEY).await;
        // Something else answers the asking after the handshake that learnt
        // the device's new certificate: the key never reaches it.
        device.show_after_next(&other);
        let inst = instance(&base(&device), KEY, Some(old.sha256()));
        let e = accept_anew(&inst, &pace()).await.unwrap_err();
        assert!(e.contains(OTHER_CERTIFICATE), "{e}");
        assert!(device.seen().is_empty(), "the key went nowhere");
        // When the one that showed it answers, its certificate is kept.
        device.show(&new);
        assert_eq!(accept_anew(&inst, &pace()).await.unwrap().0, Some(new.sha256()));
        assert_eq!(device.seen().len(), 1);
        assert_eq!(device.seen()[0].headers["x-api-key"], KEY);
    }

    #[tokio::test]
    async fn a_certificate_is_learnt_only_from_a_completed_handshake() {
        let own = Identity::own(&["plug.local"]);
        let thief = Identity::own(&["plug.local"]);
        let device = Device::start("127.0.0.1:0", &own, KEY).await;
        // A peer that shows a certificate without holding its key leaves
        // nothing learnt behind it.
        let shown = Identity::own(&["plug.local"]);
        device.show_stolen(&shown, &thief);
        let inst = instance(&base(&device), KEY, None);
        let (target, learned) = Target::learning(&inst).unwrap();
        assert!(target.request(HttpMethod::Get, "/api/state", None).await.is_err());
        assert_eq!(*learned.lock().unwrap(), None);
        // The device itself, next: its own certificate is the one learnt.
        device.show(&own);
        let a = target.request(HttpMethod::Get, "/api/state", None).await.unwrap();
        assert_eq!(a.status, 200);
        assert_eq!(*learned.lock().unwrap(), Some(own.sha256()));
    }

    #[tokio::test]
    async fn a_device_added_over_https_is_not_asked_over_plain_http_unasked() {
        let own = Identity::own(&["plug.local"]);
        let device = Device::start("127.0.0.1:0", &own, KEY).await;
        let plain = format!("http://{{host}}:{}", device.addr.port());
        let inst = instance(&plain, KEY, Some(own.sha256()));
        let e = Target::new(&inst).unwrap_err();
        assert_eq!(trouble(&e), Some(Trouble::Plain), "{e}");
        assert!(ask(&inst, &pace()).await.is_err());
        assert_eq!(device.state.connections.load(Ordering::SeqCst), 0);
        // A device added over HTTP whose description now says https://.
        let e = Target::new(&instance(&base(&device), KEY, None)).unwrap_err();
        assert_eq!(trouble(&e), Some(Trouble::None), "{e}");
    }

    /// A description that writes its host out, with no sign-in and no
    /// commands: a host written out is only read.
    fn written_out(host: &str, port: u16, guarded: bool) -> Instance {
        let commands = "        commands:\n          turn_on:\n            http: {method: POST, path: /api/state, body: {\"on\": true}}\n          turn_off:\n            http: {method: POST, path: /api/state, body: {\"on\": false}}\n"; // text-spaces: meant
        assert!(EXAMPLE.contains(commands));
        let text = crate::desc::tests::without_match(EXAMPLE)
            .replace("https://{host}:8443", &format!("https://{host}:{port}"))
            .replace(", auth: header, header: X-Api-Key, key: \"{api_key}\"", "")
            .replace(
                "  api_key: {type: string, format: password, title: API key}\n",
                "",
            )
            .replace(commands, "");
        let mut model = desc::parse(&text, "test").unwrap().unwrap();
        model.guarded = guarded;
        Instance {
            id: "dev_t".into(),
            model: Arc::new(model),
            settings: [("host".to_string(), Value::from("unused"))].into(),
            pin: None,
        }
    }

    #[tokio::test]
    async fn a_host_written_out_is_checked_by_its_name_against_the_root_certificates() {
        let authority = Authority::new();
        let named = authority.issue(&["localhost"]);
        let device = Device::start("127.0.0.1:0", &named, KEY).await;
        let inst = written_out("localhost", device.addr.port(), false);
        assert_eq!(inst.model.poll_floor, limits::FIXED_HOST_EVERY);
        let target = Target::new(&inst).unwrap().with_root(&authority.der);
        assert!(target.by_roots());
        let a = target.request(HttpMethod::Get, "/api/state", None).await.unwrap();
        // No key goes there: the device refuses without it.
        assert_eq!(a.status, 401);
        let seen = device.seen();
        assert_eq!(
            seen[0].headers["host"],
            format!("localhost:{}", device.addr.port())
        );
        assert!(!seen[0].headers.contains_key("x-api-key"));
        assert_eq!(device.state.names.lock().unwrap().as_slice(), ["localhost"]);
        // A certificate for another name, or one the authority did not issue.
        for wrong in [authority.issue(&["other.example"]), Identity::own(&["localhost"])] {
            device.show(&wrong);
            let e = target
                .request(HttpMethod::Get, "/api/state", None)
                .await
                .unwrap_err();
            assert!(e.contains(SECURE_FAILED), "{e}");
        }
        assert_eq!(device.seen().len(), 1);
        // From the marketplace: every address it resolves to is checked
        // before a connection is made, and this machine's is refused.
        let before = device.state.connections.load(Ordering::SeqCst);
        let guarded = Target::new(&written_out("localhost", device.addr.port(), true))
            .unwrap()
            .with_root(&authority.der);
        let e = guarded
            .request(HttpMethod::Get, "/api/state", None)
            .await
            .unwrap_err();
        assert!(e.contains("this machine itself"), "{e}");
        assert_eq!(device.state.connections.load(Ordering::SeqCst), before);
    }
}
