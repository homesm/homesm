//! A camera added by the address of its still picture, of its video stream,
//! or both (`docs/modules/camera.md`, "A camera by its address"): any
//! camera, or anything else, that gives a still picture at an `http://` or
//! `https://` address, or a stream at an `rtsp://`, `rtsps://`, `http://` or
//! `https://` address (MJPEG, HLS).
//!
//! - **The picture** is a `GET` of its address with HTTP digest
//!   authentication, or HTTP Basic, when the camera asks for one; over HTTPS
//!   with the camera's own certificate pinned, or one this machine's
//!   authorities vouch for. It must be a JPEG of at most 2 MiB; a PNG or
//!   another picture is refused with what it is, as notifications carry
//!   JPEG pictures.
//! - **The stream's address** becomes the value `stream`, without the user
//!   name and password of its authority and without the query parameters
//!   that carry a login (`user=`, `pwd=` …). The module never plays it.
//! - **Online** is a connection accepted at the picture's (or the stream's)
//!   host and port, opened and closed without a byte sent, on an exact
//!   timer; and each picture asked for, which is taken whether the camera
//!   was found online or not. No password crosses the network for it, and
//!   no failed login is counted by the camera.
//!
//! The picture address may carry a password in its query, so it is kept in
//! `secrets.json` and never shown: steps, logs and health name its host and
//! port only.

use std::io;

use bytes::Bytes;
use serde_json::{Map, Value};
use tokio::net::TcpStream;

use crate::http::{self, Call, DigestLogin};
use crate::store::Login;
use crate::tls::{self, Expect};
use crate::url::{self, MAX_URL, Url};
use homesm_modkit::pictures::{self, MAX_PICTURE};

/// The longest name taken for the camera, in characters.
pub const MAX_NAME: usize = 60;

/// Query parameters that carry a login or stand for one, in lower case:
/// they are taken out of the stream's value.
const LOGIN_PARAMS: &[&str] = &[
    "user",
    "username",
    "usr",
    "login",
    "loginuse",
    "pwd",
    "pass",
    "passwd",
    "password",
    "loginpas",
    "token",
    "access_token",
];

/// What a person entered to add a camera by its address, checked.
#[derive(Clone)]
pub struct Form {
    /// The picture's address, without a login in its authority.
    pub picture: Option<Url>,
    /// The stream's address as it is reported: without a login.
    pub stream: Option<Stream>,
    /// The user name and password; empty when the camera asks for none.
    pub user: String,
    pub password: String,
    /// An HTTPS picture address's certificate is checked against this
    /// machine's authorities, rather than the camera's own pinned.
    pub checked: bool,
    /// The name the person gave, sent once as the device's suggested name.
    pub name: Option<String>,
}

impl std::fmt::Debug for Form {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The picture's address may carry a password in its query, and the
        // password is never written anywhere: hosts only.
        f.debug_struct("Form")
            .field("picture", &self.picture.as_ref().map(Url::authority))
            .field(
                "stream",
                &self.stream.as_ref().map(|s| format!("{}:{}", s.host, s.port)),
            )
            .field("user", &self.user)
            .field("checked", &self.checked)
            .finish_non_exhaustive()
    }
}

impl Form {
    /// The host the camera is added with: the picture's, else the stream's.
    pub fn host(&self) -> String {
        self.picture
            .as_ref()
            .map(|u| u.host.clone())
            .or_else(|| self.stream.as_ref().map(|s| s.host.clone()))
            .unwrap_or_default()
    }

    /// The form's fields again, with what was entered, for a form shown
    /// again: never the password, and a picture address only when it
    /// carries no login in its query.
    pub fn defaults(&self) -> Map<String, Value> {
        let mut m = Map::new();
        if let Some(p) = &self.picture
            && !has_login_params(&p.path)
        {
            m.insert("picture".into(), Value::String(p.to_string()));
        }
        if let Some(s) = &self.stream {
            m.insert("stream".into(), Value::String(s.shown.clone()));
        }
        m.insert("user".into(), Value::String(self.user.clone()));
        m.insert("check_certificate".into(), Value::Bool(self.checked));
        if let Some(n) = &self.name {
            m.insert("name".into(), Value::String(n.clone()));
        }
        m
    }
}

/// What was entered in a form that could not be read, to show it again:
/// never the password, nor an address that carries a login.
pub fn entered(input: &Map<String, Value>) -> Map<String, Value> {
    let mut m = Map::new();
    for key in ["picture", "stream", "user", "name"] {
        let Some(v) = input.get(key).and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        let carries_login = key != "user" && (v.contains('@') || has_login_params(v));
        if !v.is_empty() && !carries_login && v.len() <= MAX_URL {
            m.insert(key.into(), Value::String(v.to_owned()));
        }
    }
    if let Some(b) = input.get("check_certificate").and_then(Value::as_bool) {
        m.insert("check_certificate".into(), Value::Bool(b));
    }
    m
}

/// A stream's address, and where it is reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stream {
    /// The address reported as the value `stream`.
    pub shown: String,
    pub host: String,
    pub port: u16,
}

/// An address's scheme, `scheme://`, its authority, and the rest from the
/// first `/` or `?` on. `None` without a scheme.
fn pieces(s: &str) -> Option<(&str, &str, &str)> {
    let i = s.find("://")?;
    let (scheme, rest) = (&s[..i], &s[i + 3..]);
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    Some((scheme, &rest[..end], &rest[end..]))
}

/// An address without the `user:password@` of its authority, and that
/// login, percent-decoded.
fn split_login(s: &str) -> Option<(String, Option<(String, String)>)> {
    let (scheme, authority, rest) = pieces(s)?;
    match authority.rsplit_once('@') {
        Some((login, host)) => {
            let (user, password) = login.split_once(':').unwrap_or((login, ""));
            Some((
                format!("{scheme}://{host}{rest}"),
                Some((url::decode(user), url::decode(password))),
            ))
        }
        None => Some((s.to_owned(), None)),
    }
}

fn is_login_param(kv: &str) -> bool {
    let name = url::decode(kv.split('=').next().unwrap_or_default()).to_ascii_lowercase();
    LOGIN_PARAMS.contains(&name.as_str())
}

/// Whether an address's query carries a login (`?user=…&pwd=…`).
fn has_login_params(address: &str) -> bool {
    address
        .split_once('?')
        .is_some_and(|(_, q)| q.split('&').any(is_login_param))
}

/// An address without the query parameters that carry a login.
pub fn without_login_params(address: &str) -> String {
    let Some((base, query)) = address.split_once('?') else {
        return address.to_owned();
    };
    let kept: Vec<&str> = query
        .split('&')
        .filter(|kv| !kv.is_empty() && !is_login_param(kv))
        .collect();
    if kept.is_empty() {
        base.to_owned()
    } else {
        format!("{base}?{}", kept.join("&"))
    }
}

/// Reads a picture's address: `http://` or `https://`, a name or an IPv4
/// address, and the login it carries in its authority, if any.
pub fn parse_picture(s: &str) -> Result<(Url, Option<(String, String)>), String> {
    let bad = || {
        "The picture's address starts with http:// or https://, such as http://192.168.1.40/snapshot.jpg."
            .to_owned()
    };
    let s = s.trim();
    if s.len() > MAX_URL || s.chars().any(char::is_whitespace) {
        return Err(format!(
            "The picture's address has at most {MAX_URL} characters and no spaces."
        ));
    }
    let (rest, login) = split_login(s).ok_or_else(bad)?;
    Url::parse(&rest).map(|u| (u, login)).ok_or_else(bad)
}

/// Reads a stream's address: `rtsp://`, `rtsps://`, `http://` or `https://`,
/// without the login of its authority and of its query.
pub fn parse_stream(s: &str) -> Result<Stream, String> {
    let bad = || {
        "The stream's address starts with rtsp://, rtsps://, http:// or https://, such as rtsp://192.168.1.40:554/stream1."
            .to_owned()
    };
    let s = s.trim();
    if s.len() > MAX_URL || s.chars().any(char::is_whitespace) {
        return Err(format!(
            "The stream's address has at most {MAX_URL} characters and no spaces."
        ));
    }
    let (rest, _) = split_login(s).ok_or_else(bad)?;
    let (scheme, authority, path) = pieces(&rest).ok_or_else(bad)?;
    let scheme = scheme.to_ascii_lowercase();
    let usual = match scheme.as_str() {
        "rtsp" => 554,
        "rtsps" => 322,
        "http" => 80,
        "https" => 443,
        _ => return Err(bad()),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().ok().filter(|p| *p != 0).ok_or_else(bad)?),
        None => (authority, usual),
    };
    let host_ok = !host.is_empty()
        && host.len() <= 253
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
    if !host_ok {
        return Err(bad());
    }
    let host = host.to_ascii_lowercase();
    let path = path.split('#').next().unwrap_or_default();
    let shown = without_login_params(&format!(
        "{scheme}://{host}{}{path}",
        if port == usual {
            String::new()
        } else {
            format!(":{port}")
        }
    ));
    Ok(Stream { shown, host, port })
}

/// Reads the form "Enter a picture or stream address".
pub fn read_form(input: &Map<String, Value>, max_user: usize, max_password: usize) -> Result<Form, String> {
    let text = |k: &str| {
        input
            .get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let (picture, carried) = match text("picture") {
        Some(p) => {
            let (u, login) = parse_picture(p)?;
            (Some(u), login)
        }
        None => (None, None),
    };
    // A login in the stream's address is the player's business: it is
    // taken out of the address and not kept.
    let stream = text("stream").map(parse_stream).transpose()?;
    if picture.is_none() && stream.is_none() {
        return Err("The address of its picture, of its stream, or both is needed.".into());
    }
    let mut user = text("user").unwrap_or_default().to_owned();
    let mut password = input
        .get("password")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if user.is_empty()
        && let Some((u, p)) = carried
    {
        (user, password) = (u, p);
    }
    if user.chars().count() > max_user {
        return Err(format!("A user name has at most {max_user} characters."));
    }
    if password.chars().count() > max_password {
        return Err(format!("A password has at most {max_password} characters."));
    }
    if user.is_empty() && !password.is_empty() {
        return Err("A password needs its user name.".into());
    }
    if picture.is_none() {
        // Only the picture is fetched with the login.
        (user, password) = (String::new(), String::new());
    }
    let name = text("name").map(str::to_owned);
    if name.as_ref().is_some_and(|n| n.chars().count() > MAX_NAME) {
        return Err(format!("A name has at most {MAX_NAME} characters."));
    }
    Ok(Form {
        picture,
        stream,
        user,
        password,
        checked: input
            .get("check_certificate")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        name,
    })
}

/// Why no picture came.
#[derive(Debug)]
pub enum PicError {
    /// The camera could not be reached: it is away.
    Lost(String),
    /// It refused the user name or password; `asked`: it asks for one and
    /// was given none.
    Refused { asked: bool },
    /// Another certificate than the one pinned (`None`), or one this
    /// machine's authorities do not vouch for (why).
    Certificate(Option<String>),
    /// Anything else: no JPEG, too large, another answer.
    Bad(String),
}

impl PicError {
    /// In plain words, for a set-up step or a command's outcome.
    pub fn text(&self) -> String {
        match self {
            PicError::Lost(why) | PicError::Bad(why) => why.clone(),
            PicError::Refused { asked: true } => "The camera asks for a user name and password.".into(),
            PicError::Refused { asked: false } => "The camera refused the user name or password.".into(),
            PicError::Certificate(None) => {
                "The camera shows another certificate than when it was added: add it again if it was reset."
                    .into()
            }
            PicError::Certificate(Some(why)) => format!(
                "The address's certificate {why}: turn off \"Check the certificate\" to take the camera's own."
            ),
        }
    }

    /// What keeps the camera at `host` from working, for the module's
    /// health; `None` for what is no lasting fault.
    pub fn problem(&self, host: &str) -> Option<String> {
        match self {
            PicError::Refused { asked: true } => Some(format!(
                "{host} asks for a user name and password: add it again with them"
            )),
            PicError::Refused { asked: false } => Some(format!(
                "{host} refuses its user name or password: add it again with the right ones"
            )),
            PicError::Certificate(None) => Some(format!(
                "{host} shows another certificate than when it was added: add it again if it was reset"
            )),
            PicError::Certificate(Some(why)) => Some(format!("the certificate of {host} {why}")),
            PicError::Lost(_) | PicError::Bad(_) => None,
        }
    }
}

/// What a picture address gave when it is no JPEG, in plain words.
pub fn not_jpeg(body: &[u8], media_type: &str) -> String {
    if media_type == http::STREAM_TYPE {
        return "The address gives a video stream (MJPEG), not a still picture: enter it as the stream's address."
            .into();
    }
    let other = if body.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("PNG")
    } else if body.starts_with(b"GIF8") {
        Some("GIF")
    } else if body.len() >= 12 && body.starts_with(b"RIFF") && &body[8..12] == b"WEBP" {
        Some("WebP")
    } else {
        None
    };
    if let Some(kind) = other {
        return format!(
            "The address gives a {kind} picture; this module takes JPEG pictures only, which notifications carry."
        );
    }
    if body.is_empty() {
        return "The address gave an empty answer, not a picture.".into();
    }
    let start: String = String::from_utf8_lossy(&body[..body.len().min(64)])
        .trim_start()
        .to_ascii_lowercase();
    if media_type == "text/html" || start.starts_with("<!doctype html") || start.starts_with("<html") {
        return "The address gives a web page, not a picture.".into();
    }
    let shown: String = media_type
        .chars()
        .filter(|c| c.is_ascii_graphic())
        .take(60)
        .collect();
    if shown.is_empty() {
        "The address gives no picture.".into()
    } else {
        format!("The address gives no picture ({shown}).")
    }
}

/// Why a request to the picture address failed, without the address
/// itself, whose query may carry a password.
fn failed(url: &Url, e: io::Error) -> PicError {
    let at = url.authority();
    if http::too_large(&e) {
        return PicError::Bad(format!("The picture is larger than {} MiB.", MAX_PICTURE >> 20));
    }
    if tls::refused_certificate(&e) {
        return PicError::Certificate(None);
    }
    if let Some(why) = tls::authorities_refused(&e) {
        return PicError::Certificate(Some(why));
    }
    match e.kind() {
        io::ErrorKind::ConnectionRefused => {
            PicError::Lost(format!("Nothing answers at {at}: the connection was refused."))
        }
        // The text of a request that took too long names the whole address.
        io::ErrorKind::TimedOut => PicError::Lost(format!("Nothing answered at {at} in time.")),
        io::ErrorKind::InvalidData => {
            PicError::Bad(format!("{at} did not answer as a web server does ({e})."))
        }
        // HTTPS could not be set up on this machine (no root certificates).
        io::ErrorKind::Unsupported => PicError::Bad(format!("HTTPS cannot be checked: {e}.")),
        _ if e.to_string().contains("lookup") => {
            PicError::Lost(format!("The name {} is not known on this network.", url.host))
        }
        _ => PicError::Lost(format!("{at} cannot be reached: {e}.")),
    }
}

/// Takes the still picture at `url`: a `GET`, with the login where the
/// camera asks for one, within 10 s; a JPEG of at most 2 MiB.
pub async fn fetch(url: &Url, expect: Option<&Expect>, login: &DigestLogin) -> Result<Bytes, PicError> {
    let call = Call {
        method: "GET",
        url,
        expect,
        headers: Vec::new(),
        body: Bytes::new(),
        limit: MAX_PICTURE,
        total: http::TOTAL,
    };
    let answer = if login.user.is_empty() {
        http::exchange(&call, None).await
    } else {
        http::with_login(&call, login).await
    };
    let a = answer.map_err(|e| failed(url, e))?;
    match a.status {
        200 if pictures::is_jpeg(&a.body) => Ok(a.body),
        200 => Err(PicError::Bad(not_jpeg(&a.body, &a.media_type()))),
        401 => Err(PicError::Refused {
            asked: login.user.is_empty(),
        }),
        403 => Err(PicError::Bad(
            "The camera refuses the picture to this user (HTTP 403).".into(),
        )),
        404 => Err(PicError::Bad(
            "There is no picture at this address (HTTP 404).".into(),
        )),
        s @ 300..=399 => Err(PicError::Bad(format!(
            "The address sends to another one (HTTP {s}): enter the address it sends to."
        ))),
        s => Err(PicError::Bad(format!(
            "The address answered HTTP {s}, not a picture."
        ))),
    }
}

/// Whether something accepts a connection at `host:port` within 3 s. The
/// connection is closed at once, without a byte sent.
pub async fn reachable(host: &str, port: u16) -> Result<(), String> {
    match tokio::time::timeout(http::CONNECT, TcpStream::connect((host, port))).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(e)) if e.kind() == io::ErrorKind::ConnectionRefused => Err(format!(
            "nothing answers at {host}:{port}: the connection was refused"
        )),
        Ok(Err(e)) => Err(format!("{host}:{port} cannot be reached: {e}")),
        Err(_) => Err(format!("nothing answered at {host}:{port} in time")),
    }
}

/// Where a camera added by its address is checked for a connection: its
/// picture's host and port, else its stream's.
pub fn check_at(login: &Login, stream: Option<&str>) -> Option<(String, u16)> {
    login
        .picture
        .as_deref()
        .and_then(Url::parse)
        .map(|u| (u.host, u.port))
        .or_else(|| {
            let s = parse_stream(stream?).ok()?;
            Some((s.host, s.port))
        })
}

/// What a set-up found at the addresses: the picture's certificate, and a
/// note for the person.
#[derive(Debug, Default)]
pub struct Checked {
    /// The SHA-256 of the camera's own certificate, for an HTTPS picture
    /// address whose certificate is not checked.
    pub certificate: Option<String>,
    /// The picture is fetched with HTTP Basic over plain HTTP.
    pub basic_in_clear: bool,
}

/// Checks what was entered before the camera is added: the picture is
/// fetched once, and the stream's host and port must accept a connection.
pub async fn check(form: &Form) -> Result<Checked, String> {
    let mut out = Checked::default();
    if let Some(url) = &form.picture {
        let (expect, slot) = match (url.https, form.checked) {
            (false, _) => (None, None),
            (true, true) => (Some(Expect::Authorities), None),
            (true, false) => {
                let (e, s) = Expect::learn();
                (Some(e), Some(s))
            }
        };
        let login = DigestLogin::with_basic(&form.user, &form.password);
        fetch(url, expect.as_ref(), &login).await.map_err(|e| e.text())?;
        if let Some(slot) = slot {
            out.certificate = Some(tls::seen(&slot).ok_or("The camera's certificate could not be read.")?);
        }
        out.basic_in_clear = login.uses_basic() && !url.https;
    }
    if let Some(s) = &form.stream {
        reachable(&s.host, s.port)
            .await
            .map_err(|why| format!("The stream's address cannot be reached: {why}."))?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn form(v: Value) -> Result<Form, String> {
        read_form(v.as_object().unwrap(), 64, 128)
    }

    #[test]
    fn addresses_lose_their_login() {
        let (u, login) =
            parse_picture("http://admin:p%40ss@192.168.1.40:8080/cgi-bin/snapshot.cgi?chn=1").unwrap();
        assert_eq!(
            u.to_string(),
            "http://192.168.1.40:8080/cgi-bin/snapshot.cgi?chn=1"
        );
        assert_eq!(login, Some(("admin".into(), "p@ss".into())));
        let (u, login) = parse_picture("HTTPS://Cam.local/snap.jpg").unwrap();
        assert_eq!(
            (u.https, u.host.as_str(), u.port, login),
            (true, "cam.local", 443, None)
        );
        for bad in ["rtsp://h/x", "192.168.1.40/snap.jpg", "http://a b/", "ftp://h/"] {
            assert!(parse_picture(bad).is_err(), "{bad}");
        }
        let s =
            parse_stream("rtsp://admin:secret@192.168.1.40:554/live?user=admin&password=secret&channel=1")
                .unwrap();
        assert_eq!(s.shown, "rtsp://192.168.1.40/live?channel=1");
        assert_eq!((s.host.as_str(), s.port), ("192.168.1.40", 554));
        let s = parse_stream("http://Cam:8081/video.mjpg?usr=a&PWD=b").unwrap();
        assert_eq!(s.shown, "http://cam:8081/video.mjpg");
        assert_eq!(parse_stream("rtsps://cam/s").unwrap().port, 322);
        assert_eq!(parse_stream("https://cam/live.m3u8").unwrap().port, 443);
        for bad in [
            "udp://h/",
            "rtsp://:554/x",
            "rtsp://h:0/",
            "rtsp://[::1]/",
            "cam/live",
        ] {
            assert!(parse_stream(bad).is_err(), "{bad}");
        }
        assert_eq!(without_login_params("/a?x=1&pass=2&y=3"), "/a?x=1&y=3");
        assert_eq!(
            without_login_params("/live.m3u8?Token=abc&access_token=d&q=hd"),
            "/live.m3u8?q=hd"
        );
        assert!(has_login_params("/snap.cgi?usr=admin&pwd=x"));
        assert!(!has_login_params("/snap.cgi?channel=1"));
    }

    #[test]
    fn the_form_is_checked() {
        assert!(form(json!({})).unwrap_err().contains("is needed"));
        assert!(form(json!({"picture": " ", "stream": ""})).is_err());
        let f = form(json!({"picture": "http://u:p@cam/snap.jpg", "name": " Porch "})).unwrap();
        assert_eq!((f.user.as_str(), f.password.as_str()), ("u", "p"));
        assert_eq!(f.name.as_deref(), Some("Porch"));
        assert!(f.checked, "the certificate is checked unless the person says not");
        let f =
            form(json!({"picture": "http://u:p@cam/snap.jpg", "user": "admin", "password": "pw"})).unwrap();
        assert_eq!(f.user, "admin", "the fields win over the address's login");
        let f = form(json!({"stream": "rtsp://u:p@cam/live", "user": "admin", "password": "pw"})).unwrap();
        assert!(
            f.user.is_empty() && f.password.is_empty(),
            "no login is kept for a stream alone"
        );
        assert_eq!(f.host(), "cam");
        assert!(form(json!({"picture": "http://cam/", "password": "pw"})).is_err());
        assert!(form(json!({"picture": "http://cam/", "name": "x".repeat(61)})).is_err());
        assert!(form(json!({"picture": "http://cam/", "user": "u", "password": "x".repeat(129)})).is_err());
        let f = form(json!({"picture": "http://cam/s.cgi?usr=a&pwd=b", "stream": "rtsp://cam/live", "user": "a", "password": "b", "check_certificate": false})).unwrap();
        let d = f.defaults();
        assert!(
            d.get("picture").is_none(),
            "an address with a login in its query is not shown again"
        );
        assert!(d.get("password").is_none());
        assert_eq!(d["stream"], "rtsp://cam/live");
        assert_eq!(d["check_certificate"], false);
        let shown = format!("{f:?}");
        assert!(!shown.contains("pwd") && !shown.contains("\"b\""), "{shown}");
        let again = entered(
            json!({"picture": "http://u:p@cam/x", "stream": "rtsp://cam/live?pwd=1", "user": "a@b", "password": "pw", "name": "Porch", "check_certificate": false})
                .as_object()
                .unwrap(),
        );
        assert_eq!(
            Value::Object(again),
            json!({"user": "a@b", "name": "Porch", "check_certificate": false})
        );
    }

    #[test]
    fn what_is_not_a_jpeg_is_said() {
        assert!(not_jpeg(b"\x89PNG\r\n\x1a\n....", "image/png").contains("a PNG picture"));
        assert!(not_jpeg(b"GIF89a", "").contains("a GIF picture"));
        assert!(not_jpeg(b"RIFF\0\0\0\0WEBPVP8 ", "image/webp").contains("a WebP picture"));
        assert_eq!(
            not_jpeg(b"\n <!DOCTYPE html><html>", "text/plain"),
            "The address gives a web page, not a picture."
        );
        assert!(not_jpeg(b"", "multipart/x-mixed-replace").contains("video stream (MJPEG)"));
        assert!(not_jpeg(b"", "image/jpeg").contains("empty"));
        assert_eq!(
            not_jpeg(b"{}", "application/json"),
            "The address gives no picture (application/json)."
        );
        assert_eq!(not_jpeg(b"x", ""), "The address gives no picture.");
    }

    #[test]
    fn failures_are_said_without_the_address() {
        let u = Url::parse("http://192.168.1.40:8080/snap.cgi?pwd=hidden").unwrap();
        let refused = failed(&u, io::Error::from(io::ErrorKind::ConnectionRefused));
        assert_eq!(
            refused.text(),
            "Nothing answers at 192.168.1.40:8080: the connection was refused."
        );
        assert!(refused.problem("192.168.1.40").is_none(), "away is no fault");
        let late = failed(
            &u,
            io::Error::new(io::ErrorKind::TimedOut, format!("{u} took too long")),
        );
        assert!(!late.text().contains("hidden"), "{}", late.text());
        assert!(
            PicError::Refused { asked: false }
                .problem("cam")
                .unwrap()
                .contains("refuses its user name or password")
        );
        assert!(
            PicError::Certificate(Some("has expired".into()))
                .text()
                .contains("Check the certificate")
        );
        let cert = io::Error::other(rustls::Error::InvalidCertificate(
            rustls::CertificateError::ApplicationVerificationFailure,
        ));
        assert!(matches!(failed(&u, cert), PicError::Certificate(None)));
    }

    #[test]
    fn where_it_is_checked() {
        let login = Login {
            picture: Some("https://cam.local:8443/snap.jpg".into()),
            ..Login::default()
        };
        assert_eq!(
            check_at(&login, Some("rtsp://other/live")),
            Some(("cam.local".into(), 8443))
        );
        assert_eq!(
            check_at(&Login::default(), Some("rtsp://192.168.1.40/live")),
            Some(("192.168.1.40".into(), 554))
        );
        assert_eq!(check_at(&Login::default(), None), None);
    }

    #[tokio::test]
    async fn reachable_is_a_connection_and_nothing_more() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        assert!(reachable("127.0.0.1", port).await.is_ok());
        let (mut s, _) = l.accept().await.unwrap();
        let mut buf = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut s, &mut buf)
            .await
            .unwrap();
        assert!(buf.is_empty(), "no byte is sent");
        drop(l);
        assert!(
            reachable("127.0.0.1", port)
                .await
                .unwrap_err()
                .contains("refused")
        );
    }
}
