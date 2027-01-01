//! A signed-in session with a console: its local account, the cookie the
//! console sets (`TOKEN` on UniFi OS, `unifises` on a Network application of
//! its own) and the CSRF token it asks for on every change, over TLS with
//! the console's certificate pinned (`homesm_modkit::local`). A session that
//! has run out is signed in again once, at the next request that is refused
//! with HTTP 401. Neither the password, the cookie nor the token is ever
//! logged or put into an error.

use std::io;
use std::time::Duration;

use bytes::Bytes;
use homesm_modkit::local::{self, Answer, Call, Method, Stream, Target, Trust};
use serde_json::{Value, json};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::store::Login;

/// The largest answer read from the Network application or from Protect: a
/// home's clients, devices with their port tables, Protect's bootstrap.
pub const MAX_ANSWER: usize = 4 * 1024 * 1024;
/// The largest answer to a sign-in or a command.
const MAX_SMALL: usize = 64 * 1024;
/// The largest message read from an event WebSocket.
pub const MAX_MESSAGE: usize = 1024 * 1024;
/// The time a request may take; a still picture or the bootstrap may take
/// longer.
const TIMEOUT: Duration = Duration::from_secs(10);
const LONG: Duration = Duration::from_secs(20);

pub type Ws = WebSocketStream<Stream>;

/// Why a request failed, in plain words.
#[derive(Debug, Clone, PartialEq)]
pub enum Fault {
    /// The console does not answer.
    Unreachable(String),
    /// It answered, and refused: the user name and password, a right the
    /// account lacks, an id it does not know.
    Refused(String),
    /// It shows another certificate than when it was added.
    Untrusted,
    /// It answered something this module does not read.
    Failed(String),
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Fault::Unreachable(s) | Fault::Refused(s) | Fault::Failed(s) => f.write_str(s),
            Fault::Untrusted => f.write_str(local::OTHER_CERTIFICATE),
        }
    }
}

fn from_io(e: io::Error) -> Fault {
    if local::is_other_certificate(&e) {
        Fault::Untrusted
    } else {
        Fault::Unreachable(e.to_string())
    }
}

/// What the console says when it does not take the user name and password.
pub const WRONG_LOGIN: &str = "The console did not accept the user name and password.";

pub struct Session {
    target: Target,
    /// A UniFi OS console: the applications under `/proxy/…`.
    os: bool,
    site: String,
    login: Login,
    /// The `Cookie` header that carries the session.
    cookie: Option<String>,
    csrf: Option<String>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("console", &self.target.authority())
            .field("os", &self.os)
            .field("site", &self.site)
            .field("signed_in", &self.cookie.is_some())
            .finish_non_exhaustive()
    }
}

/// A site's path in the Network application: `/proxy/network/api/s/default/stat/sta`.
pub fn network_path(os: bool, site: &str, path: &str) -> String {
    let prefix = if os { "/proxy/network" } else { "" };
    format!("{prefix}/api/s/{site}/{}", path.trim_start_matches('/'))
}

/// The Network application's event WebSocket of a site.
pub fn events_path(os: bool, site: &str) -> String {
    let prefix = if os { "/proxy/network" } else { "" };
    format!("{prefix}/wss/s/{site}/events?clients=v2")
}

impl Session {
    pub fn new(target: Target, os: bool, site: &str, login: Login) -> Session {
        Session {
            target,
            os,
            site: site.to_owned(),
            login,
            cookie: None,
            csrf: None,
        }
    }

    pub fn site(&self) -> &str {
        &self.site
    }

    pub fn set_site(&mut self, site: &str) {
        self.site = site.to_owned();
    }

    pub fn os(&self) -> bool {
        self.os
    }

    /// Signs in. On a console whose kind is not known yet, UniFi OS's
    /// sign-in is tried first and the Network application's own after it
    /// when the console does not have the first (HTTP 404).
    pub async fn sign_in(&mut self) -> Result<(), Fault> {
        let (path, body) = if self.os {
            (
                "/api/auth/login",
                json!({"username": self.login.user, "password": self.login.password, "rememberMe": true}),
            )
        } else {
            (
                "/api/login",
                json!({"username": self.login.user, "password": self.login.password, "remember": true}),
            )
        };
        let call = Call::post(path, MAX_SMALL).json(&body).timeout(TIMEOUT);
        let a = local::send(&self.target, &call).await.map_err(from_io)?;
        match a.status {
            200 => {}
            400 | 401 | 403 => return Err(Fault::Refused(WRONG_LOGIN.into())),
            404 | 405 => {
                return Err(Fault::Failed(
                    "The console has no UniFi sign-in at this address.".into(),
                ));
            }
            429 => {
                return Err(Fault::Refused(
                    "The console refuses sign-ins for a while after too many wrong ones.".into(),
                ));
            }
            499 => {
                return Err(Fault::Refused(
                    "The account asks for two-step sign-in; use a local account without it.".into(),
                ));
            }
            s => {
                return Err(Fault::Failed(format!(
                    "The console answered its sign-in with HTTP {s}."
                )));
            }
        }
        if self.os {
            let token = a
                .cookie("TOKEN")
                .ok_or_else(|| Fault::Failed("The console set no session after signing in.".into()))?;
            self.cookie = Some(format!("TOKEN={token}"));
            self.csrf = a
                .header("x-updated-csrf-token")
                .or_else(|| a.header("x-csrf-token"))
                .map(str::to_owned);
        } else {
            let session = a
                .cookie("unifises")
                .ok_or_else(|| Fault::Failed("The console set no session after signing in.".into()))?;
            let csrf = a.cookie("csrf_token");
            self.cookie = Some(match &csrf {
                Some(c) => format!("unifises={session}; csrf_token={c}"),
                None => format!("unifises={session}"),
            });
            self.csrf = csrf;
        }
        Ok(())
    }

    /// One request with the session, signed in again once when it ran out.
    async fn send(
        &mut self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        limit: usize,
    ) -> Result<Answer, Fault> {
        if self.cookie.is_none() {
            self.sign_in().await?;
        }
        for attempt in 0..2 {
            let mut call = Call::new(method.clone(), path, limit).timeout(if limit > MAX_SMALL {
                LONG
            } else {
                TIMEOUT
            });
            if let Some(b) = body {
                call = call.json(b);
            }
            if let Some(c) = &self.cookie {
                call = call.header("cookie", c.clone());
            }
            if method != Method::GET
                && let Some(t) = &self.csrf
            {
                call = call.header("x-csrf-token", t.clone());
            }
            let a = local::send(&self.target, &call).await.map_err(from_io)?;
            if let Some(t) = a.header("x-updated-csrf-token") {
                self.csrf = Some(t.to_owned());
            }
            if a.status == 401 && attempt == 0 {
                self.cookie = None;
                self.sign_in().await?;
                continue;
            }
            return Ok(a);
        }
        Err(Fault::Refused(WRONG_LOGIN.into()))
    }

    /// A request of the Network application, at a path under the site or
    /// (starting with `/api/`) of the application itself; its `data`.
    pub async fn network(
        &mut self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, Fault> {
        let full = if let Some(rest) = path.strip_prefix("/api/") {
            let prefix = if self.os { "/proxy/network" } else { "" };
            format!("{prefix}/api/{rest}")
        } else {
            network_path(self.os, &self.site, path)
        };
        // A device's change answers with the whole device, as large as a read.
        let limit = if method == Method::GET || method == Method::PUT {
            MAX_ANSWER
        } else {
            MAX_SMALL
        };
        let a = self.send(method, &full, body, limit).await?;
        let shown = full.split('?').next().unwrap_or_default().to_owned();
        let v = a.json();
        let msg = v
            .as_ref()
            .and_then(|v| v["meta"]["msg"].as_str())
            .unwrap_or_default()
            .to_owned();
        match a.status {
            200 => {}
            401 | 403 => {
                return Err(Fault::Refused(format!(
                    "The account may not do this on the console ({}).",
                    if msg.is_empty() {
                        format!("HTTP {}", a.status)
                    } else {
                        msg
                    }
                )));
            }
            404 => return Err(Fault::Refused(format!("The console has no {shown}."))),
            s if msg.is_empty() => {
                return Err(Fault::Failed(format!(
                    "The console answered {shown} with HTTP {s}."
                )));
            }
            _ => return Err(Fault::Refused(format!("The console refused it ({msg})."))),
        }
        let v = v.ok_or_else(|| Fault::Failed(format!("The console's answer to {shown} is not JSON.")))?;
        if v["meta"]["rc"]
            .as_str()
            .is_some_and(|rc| !rc.eq_ignore_ascii_case("ok"))
        {
            return Err(Fault::Refused(format!("The console refused it ({msg}).")));
        }
        Ok(v.get("data").cloned().unwrap_or(Value::Null))
    }

    /// A request of Protect (`/proxy/protect/api/…`), answered with JSON.
    pub async fn protect(
        &mut self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, Fault> {
        let full = format!("/proxy/protect/api/{}", path.trim_start_matches('/'));
        let a = self.send(method, &full, body, MAX_ANSWER).await?;
        let shown = full.split('?').next().unwrap_or_default().to_owned();
        match a.status {
            200 => a
                .json()
                .ok_or_else(|| Fault::Failed(format!("The console's answer to {shown} is not JSON."))),
            401 | 403 => Err(Fault::Refused(
                "The account may not use Protect on the console.".into(),
            )),
            404 => Err(Fault::Refused(format!("The console has no {shown}."))),
            s => Err(Fault::Failed(format!(
                "The console answered {shown} with HTTP {s}."
            ))),
        }
    }

    /// Bytes from Protect: a still picture.
    pub async fn protect_bytes(&mut self, path: &str, limit: usize) -> Result<Bytes, Fault> {
        let full = format!("/proxy/protect/api/{}", path.trim_start_matches('/'));
        let a = self.send(Method::GET, &full, None, limit).await?;
        match a.status {
            200 => Ok(a.body),
            s => Err(Fault::Failed(format!(
                "The console answered the picture with HTTP {s}."
            ))),
        }
    }

    /// Opens a WebSocket of the console with the session.
    pub async fn websocket(&mut self, path: &str) -> Result<Ws, Fault> {
        if self.cookie.is_none() {
            self.sign_in().await?;
        }
        let stream = local::connect(&self.target).await.map_err(from_io)?;
        let mut req = format!("wss://{}{path}", self.target.authority())
            .into_client_request()
            .map_err(|e| Fault::Failed(e.to_string()))?;
        if let Some(c) = &self.cookie {
            let v =
                HeaderValue::from_str(c).map_err(|_| Fault::Failed("the session cannot be sent".into()))?;
            req.headers_mut().insert("cookie", v);
        }
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_MESSAGE))
            .max_frame_size(Some(MAX_MESSAGE));
        let open = tokio_tungstenite::client_async_with_config(req, stream, Some(config));
        match tokio::time::timeout(TIMEOUT, open).await {
            Err(_) => Err(Fault::Unreachable("The console did not open its events.".into())),
            Ok(Ok((ws, _))) => Ok(ws),
            Ok(Err(tokio_tungstenite::tungstenite::Error::Http(res))) if res.status().as_u16() == 401 => {
                // The session ran out: the next attempt signs in again.
                self.cookie = None;
                Err(Fault::Unreachable("The console asked to sign in again.".into()))
            }
            Ok(Err(e)) => Err(Fault::Unreachable(format!(
                "The console's events cannot be opened: {e}"
            ))),
        }
    }
}

/// What a console turned out to be while it was added.
#[derive(Debug)]
pub struct Probed {
    pub session: Session,
    pub pin: String,
    pub site: String,
    pub name: String,
    pub protect: bool,
}

/// Signs in to a console being added, accepting and recording its
/// certificate, and finds what it runs: UniFi OS or a Network application
/// of its own, its site (`default`, else its first), its own name, and
/// whether it has Protect.
pub async fn probe(host: &str, port: u16, login: Login) -> Result<Probed, Fault> {
    let (trust, slot) = Trust::learn();
    let target = Target::secure(host, port, trust);
    // A Network application of its own answers on 8443; a UniFi OS console
    // on 443.
    let first = port != 8443;
    let mut session = Session::new(target.clone(), first, "default", login.clone());
    match session.sign_in().await {
        Ok(()) => {}
        Err(Fault::Failed(_)) => {
            session = Session::new(target.clone(), !first, "default", login);
            session.sign_in().await?;
        }
        Err(e) => return Err(e),
    }
    let pin = slot
        .lock()
        .ok()
        .and_then(|s| s.clone())
        .ok_or_else(|| Fault::Failed("The console showed no certificate.".into()))?;
    let pinned = Target::secure(host, port, Trust::Pin(pin.clone()));
    session.target = pinned;
    let sites = session.network(Method::GET, "/api/self/sites", None).await?;
    let site = sites
        .as_array()
        .and_then(|a| {
            a.iter()
                .find(|s| s["name"] == "default")
                .or_else(|| a.first())
                .and_then(|s| s["name"].as_str())
        })
        .unwrap_or("default")
        .to_owned();
    session.set_site(&site);
    let info = session
        .network(Method::GET, "stat/sysinfo", None)
        .await
        .unwrap_or(Value::Null);
    let mut name = info[0]["name"]
        .as_str()
        .or_else(|| info[0]["hostname"].as_str())
        .unwrap_or_default()
        .trim()
        .chars()
        .take(60)
        .collect::<String>();
    let mut protect = false;
    if session.os() {
        match session.protect(Method::GET, "nvr", None).await {
            Ok(nvr) => {
                protect = true;
                if name.is_empty() {
                    name = nvr["name"]
                        .as_str()
                        .unwrap_or_default()
                        .chars()
                        .take(60)
                        .collect();
                }
            }
            Err(Fault::Unreachable(e)) => return Err(Fault::Unreachable(e)),
            Err(_) => {}
        }
    }
    Ok(Probed {
        session,
        pin,
        site,
        name,
        protect,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_follow_the_console() {
        assert_eq!(
            network_path(true, "default", "stat/sta"),
            "/proxy/network/api/s/default/stat/sta"
        );
        assert_eq!(network_path(false, "x1", "/cmd/stamgr"), "/api/s/x1/cmd/stamgr");
        assert_eq!(
            events_path(true, "default"),
            "/proxy/network/wss/s/default/events?clients=v2"
        );
        assert_eq!(events_path(false, "default"), "/wss/s/default/events?clients=v2");
    }

    #[test]
    fn a_session_shows_no_secret() {
        let mut s = Session::new(
            Target::plain("192.168.1.1", 443),
            true,
            "default",
            Login {
                user: "homesm".into(),
                password: "hunter2".into(),
            },
        );
        s.cookie = Some("TOKEN=abc.def".into());
        s.csrf = Some("csrf-123".into());
        let shown = format!("{s:?}");
        assert!(!shown.contains("hunter2") && !shown.contains("abc.def") && !shown.contains("csrf-123"));
        assert!(shown.contains("signed_in: true"));
    }
}
