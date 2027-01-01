//! The way to one device, whichever protocol it speaks: Kasa's legacy
//! protocol on TCP port 9999, KLAP or Tapo's secure passthrough over HTTP.
//! A session is opened when it is first needed, made again before the
//! device's own time runs out, and once more when the device no longer
//! knows it.

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{klap, legacy, passthrough};

/// The person's TP-Link account: the e-mail and password of the Kasa or
/// Tapo app. Never logged: its `Debug` shows the e-mail only.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    pub email: String,
    pub password: String,
}

impl fmt::Debug for Account {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Account {{ email: {:?}, password: \"…\" }}", self.email)
    }
}

/// Why a request did not get its answer.
#[derive(Debug, Clone, PartialEq)]
pub enum Fail {
    /// The device could not be reached.
    Unreachable(String),
    /// It does not speak this protocol.
    Unsupported(String),
    /// It holds an account, and the module has none.
    NeedsAccount,
    /// It did not accept the module's account.
    Refused,
    /// It no longer knows the session.
    Expired,
    /// It answered, but not as expected, or refused the request.
    Protocol(String),
}

impl Fail {
    /// Plain words for a person.
    pub fn words(&self) -> String {
        match self {
            Fail::Unreachable(e) => format!("it could not be reached: {e}"),
            Fail::Unsupported(e) | Fail::Protocol(e) => e.clone(),
            Fail::NeedsAccount => "it needs the TP-Link account it was set up with".into(),
            Fail::Refused => "it did not accept the TP-Link account".into(),
            Fail::Expired => "it ended the session".into(),
        }
    }
}

/// The protocol a device is reached with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Way {
    #[default]
    Legacy,
    Klap,
    Passthrough,
}

impl Way {
    pub fn words(self) -> &'static str {
        match self {
            Way::Legacy => "Kasa's legacy protocol",
            Way::Klap => "KLAP",
            Way::Passthrough => "Tapo's secure passthrough",
        }
    }

    /// The port it uses when the address names none.
    pub fn port(self) -> u16 {
        match self {
            Way::Legacy => legacy::PORT,
            Way::Klap | Way::Passthrough => 80,
        }
    }
}

enum Open {
    None,
    Klap(klap::Session),
    Passthrough(passthrough::Session),
}

/// The way to one device and its session.
pub struct Link {
    pub host: String,
    pub port: u16,
    pub way: Way,
    account: Option<Account>,
    open: Open,
}

impl Link {
    pub fn new(host: &str, port: u16, way: Way, account: Option<Account>) -> Link {
        Link {
            host: host.to_owned(),
            port,
            way,
            account,
            open: Open::None,
        }
    }

    /// The device is at a new address, or the account changed: the next
    /// request opens a new session.
    pub fn moved(&mut self, host: &str, port: u16) {
        self.host = host.to_owned();
        self.port = port;
        self.open = Open::None;
    }

    pub fn set_account(&mut self, account: Option<Account>) {
        self.account = account;
        self.open = Open::None;
    }

    /// Whether the open KLAP session uses Tapo's form (Tapo's JSON).
    pub fn klap_form(&self) -> Option<klap::Form> {
        match &self.open {
            Open::Klap(s) => Some(s.form),
            _ => None,
        }
    }

    /// Opens the session when there is none, or makes a new one when its
    /// time is up.
    pub async fn ready(&mut self) -> Result<(), Fail> {
        let expired = match &self.open {
            Open::None => true,
            Open::Klap(s) => s.expired(),
            Open::Passthrough(s) => s.expired(),
        };
        if !expired {
            return Ok(());
        }
        self.open = Open::None;
        let account = self.account.as_ref();
        self.open = match self.way {
            Way::Legacy => Open::None,
            Way::Klap => Open::Klap(klap::Session::open(&self.host, self.port, account).await?),
            Way::Passthrough => {
                Open::Passthrough(passthrough::Session::open(&self.host, self.port, account).await?)
            }
        };
        Ok(())
    }

    async fn once(&mut self, request: &Value) -> Result<Value, Fail> {
        self.ready().await?;
        match &mut self.open {
            Open::None => legacy::call(&self.host, self.port, request)
                .await
                .map_err(|e| match e.kind() {
                    std::io::ErrorKind::InvalidData => Fail::Unsupported(e.to_string()),
                    _ => Fail::Unreachable(e.to_string()),
                }),
            Open::Klap(s) => {
                let plain = s
                    .request(&self.host, self.port, request.to_string().as_bytes())
                    .await?;
                serde_json::from_slice(&plain).map_err(|_| Fail::Protocol("the answer is not JSON".into()))
            }
            Open::Passthrough(s) => s.request(&self.host, self.port, request).await,
        }
    }

    /// One request and its answer; a session the device no longer knows is
    /// opened again once.
    pub async fn call(&mut self, request: &Value) -> Result<Value, Fail> {
        match self.once(request).await {
            Err(Fail::Expired) => {
                self.open = Open::None;
                let r = self.once(request).await;
                if r.is_err() {
                    self.open = Open::None;
                }
                r
            }
            Err(e) => {
                self.open = Open::None;
                Err(e)
            }
            ok => ok,
        }
    }
}
