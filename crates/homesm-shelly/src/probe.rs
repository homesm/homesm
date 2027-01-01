//! Looking a device up: what `GET /rpc/Shelly.GetDeviceInfo` says (open to
//! everyone, also on protected devices), or for the first generation what
//! `GET /shelly` says; and for the `add` conversation a first connection
//! that reads the device's configuration and status, with its password
//! when it has one.

use serde_json::json;

use crate::api::{CompKind, Info, Profile};
use crate::device1::{self, Fail as Fail1};
use crate::gen1::{self, Basic, Gen1, Info1};
use crate::http;
use crate::rpc::{Fail, Secret, Session};

/// `Shelly.GetDeviceInfo` and `/shelly` answers are a few hundred bytes.
const MAX_INFO_BYTES: usize = 8 * 1024;
/// The user name of a first-generation login when none is given.
pub const DEFAULT_USER: &str = "admin";

/// What a device says it is.
#[derive(Debug, Clone, PartialEq)]
pub enum Ident {
    /// The second generation and later.
    Rpc(Info),
    /// The first generation.
    Gen1(Info1),
}

impl Ident {
    /// Twelve hexadecimal digits.
    pub fn mac(&self) -> &str {
        match self {
            Ident::Rpc(i) => &i.mac,
            Ident::Gen1(i) => &i.mac,
        }
    }

    /// What a person calls it: its own name, or its model.
    pub fn title(&self) -> String {
        match self {
            Ident::Rpc(i) => i.title(),
            Ident::Gen1(i) => format!("Shelly {}", i.model_name()),
        }
    }

    pub fn model_name(&self) -> String {
        match self {
            Ident::Rpc(i) => crate::api::model_name(&i.app, &i.model),
            Ident::Gen1(i) => i.model_name(),
        }
    }

    /// It is protected by a password.
    pub fn auth(&self) -> bool {
        match self {
            Ident::Rpc(i) => i.auth_en,
            Ident::Gen1(i) => i.auth,
        }
    }

    pub fn is_gen1(&self) -> bool {
        matches!(self, Ident::Gen1(_))
    }
}

/// What a device is, in plain words when it is not one this module serves.
pub async fn lookup(host: &str) -> Result<Ident, String> {
    match http::get_json(host, "/rpc/Shelly.GetDeviceInfo", MAX_INFO_BYTES).await {
        Ok(v) => Info::parse(&v).map(Ident::Rpc).ok_or_else(|| not_served(host)),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
            ) =>
        {
            // The first generation has no RPC (and asks for its login for
            // anything but `/shelly`); it answers `/shelly`.
            match http::get_json(host, "/shelly", MAX_INFO_BYTES).await {
                Ok(v) => Info1::parse(&v).map(Ident::Gen1).ok_or_else(|| not_served(host)),
                Err(_) => Err(not_served(host)),
            }
        }
        Err(e) => Err(format!("No device answered at {host}: {e}.")),
    }
}

fn not_served(host: &str) -> String {
    format!("{host} answered, but not as a Shelly device.")
}

/// A device ready to be added.
#[derive(Debug, Clone)]
pub struct Probed {
    pub host: String,
    pub ident: Ident,
    /// Its own name, or its model.
    pub title: String,
    pub profile: Profile,
    pub gen1: Option<Gen1>,
    pub secret: Option<Secret>,
    pub basic: Option<Basic>,
}

#[derive(Debug, Clone)]
pub enum ProbeError {
    /// The device is protected and no password was given.
    NeedsPassword(Box<Ident>),
    Failed(String),
}

/// Connects to a device as the `add` conversation does.
pub async fn probe(
    host: String,
    password: Option<String>,
    user: Option<String>,
) -> Result<Probed, ProbeError> {
    match lookup(&host).await.map_err(ProbeError::Failed)? {
        Ident::Rpc(info) => probe_rpc(host, info, password).await,
        Ident::Gen1(info) => probe_gen1(host, info, password, user).await,
    }
}

async fn probe_rpc(host: String, info: Info, password: Option<String>) -> Result<Probed, ProbeError> {
    let ident = Ident::Rpc(info.clone());
    let secret = match (info.auth_en, password) {
        (true, None) => return Err(ProbeError::NeedsPassword(Box::new(ident))),
        (true, Some(pw)) => Some(Secret::new(&info.realm(), &pw)),
        (false, _) => None,
    };
    let title = info.title();
    let given = secret.is_some();
    let fail = |e: Fail| match e {
        Fail::Auth(_) if given => ProbeError::Failed(format!("{title} did not accept the password.")),
        Fail::Auth(_) => ProbeError::NeedsPassword(Box::new(ident.clone())),
        e => ProbeError::Failed(format!(
            "{title} answered at {host}, but its RPC connection failed: {e}."
        )),
    };
    let mut s = Session::open(&host, "homesm-setup".into(), secret.clone())
        .await
        .map_err(fail)?;
    let mut early = Vec::new();
    let config = s
        .call("Shelly.GetConfig", json!({}), &mut early)
        .await
        .map_err(fail)?;
    let status = s
        .call("Shelly.GetStatus", json!({}), &mut early)
        .await
        .map_err(fail)?;
    let _ = futures_util::SinkExt::close(&mut s.ws).await;
    let profile = Profile::build(&info, &config, &status);
    Ok(Probed {
        host,
        title: title.clone(),
        ident: Ident::Rpc(info),
        profile,
        gen1: None,
        secret,
        basic: None,
    })
}

/// A first-generation device: its settings, status and CoIoT description
/// over HTTP, with its login when it has one, and a check that its CoIoT
/// reports reach this machine.
async fn probe_gen1(
    host: String,
    info: Info1,
    password: Option<String>,
    user: Option<String>,
) -> Result<Probed, ProbeError> {
    let ident = Ident::Gen1(info.clone());
    let basic = match (info.auth, password) {
        (true, None) => return Err(ProbeError::NeedsPassword(Box::new(ident))),
        (true, Some(password)) => Some(Basic {
            user: user
                .map(|u| u.trim().to_owned())
                .filter(|u| !u.is_empty())
                .unwrap_or_else(|| DEFAULT_USER.to_owned()),
            password,
        }),
        (false, _) => None,
    };
    let model = format!("Shelly {}", info.model_name());
    let auth = basic.as_ref().map(Basic::header);
    let fresh = match device1::read(&host, auth.as_deref()).await {
        Ok(f) => f,
        Err(Fail1::Auth) if basic.is_some() => {
            return Err(ProbeError::Failed(format!(
                "{model} did not accept the user name and password."
            )));
        }
        Err(Fail1::Auth) => return Err(ProbeError::NeedsPassword(Box::new(ident))),
        Err(Fail1::Other(why)) => {
            return Err(ProbeError::Failed(format!(
                "{model} answered at {host}, but {why}."
            )));
        }
    };
    let title = fresh.settings["name"]
        .as_str()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map_or_else(|| model.clone(), str::to_owned);
    let local = http::local_ip(&host).await.ok().map(|ip| ip.to_string());
    gen1::check_coiot(&title, &fresh.settings, local.as_deref()).map_err(ProbeError::Failed)?;
    let (profile, g) = gen1::build(&fresh.info, &fresh.settings, &fresh.status, &fresh.desc);
    // A battery alone says nothing of what the device does.
    if profile.components.iter().all(|c| c.kind == CompKind::DevicePower) {
        return Err(ProbeError::Failed(format!(
            "{title} ({model}, {}) has nothing this module reads.",
            info.kind
        )));
    }
    Ok(Probed {
        host,
        title,
        ident,
        profile,
        gen1: Some(g),
        secret: None,
        basic,
    })
}

/// Whether a value says something about a device's type (for tests).
#[cfg(test)]
fn is_gen1_answer(v: &serde_json::Value) -> bool {
    Info1::parse(v).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_generation_is_recognised() {
        let gen1 =
            json!({"type": "SHSW-1", "mac": "A4CF12F45678", "auth": false, "fw": "20230913-112003/v1.14.0"});
        assert!(is_gen1_answer(&gen1));
        assert!(!is_gen1_answer(&json!({"hello": 1})));
        assert!(not_served("10.0.0.5").contains("not as a Shelly"));
        let i = Ident::Gen1(Info1::parse(&gen1).unwrap());
        assert_eq!(i.title(), "Shelly 1");
        assert!(i.is_gen1() && !i.auth());
    }
}
