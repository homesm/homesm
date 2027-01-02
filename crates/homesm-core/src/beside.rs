//! What runs beside HomeSM on its machine, both off until someone sets them
//! (Settings › Connection, or how HomeSM is started):
//!
//! - **a web server that passes visitors on to HomeSM** (nginx, Caddy, the
//!   one of a hub or a NAS). Every visitor then connects from this machine,
//!   and would count as at home. With the setting on, a request on the
//!   home's listener that comes from this machine counts as coming from the
//!   last address in its `X-Forwarded-For`, the one that web server added:
//!   those before it are the visitor's to write. The address takes the place
//!   of the connection's own before anything reads it ([`named`]), so the
//!   home network rule, the sign-in's limits and the AI connection all go by
//!   it. From any other machine the header is never read, and with the
//!   setting off it is read from none;
//! - **the machine's own page**: a name and where it is, which an
//!   administrator finds as a button in the menu ([`OwnPage`]).

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use axum::extract::{ConnectInfo, Request};
use axum::http::HeaderMap;
use serde::{Deserialize, Serialize};

use crate::core::{Core, lock};

/// Characters of the name of the machine's page.
pub const MAX_NAME: usize = 30;
/// Characters of its address.
pub const MAX_ADDRESS: usize = 200;

/// What was given when HomeSM was started (`--behind-web-server`,
/// `--own-page`): it stands in place of what the settings say, and they
/// cannot change it.
#[derive(Debug, Clone, Default)]
pub struct Options {
    pub behind_web_server: bool,
    pub own_page: Option<OwnPage>,
}

/// The machine's own page: what the button says, and where it leads: a port
/// of this machine, or an address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnPage {
    pub name: String,
    /// `8088`: that port at the address HomeSM itself was opened at, over
    /// http; else an http or https address.
    pub address: String,
}

impl OwnPage {
    /// The page as it is kept; else what is wrong, by its field.
    pub fn checked(self) -> Result<OwnPage, (&'static str, &'static str)> {
        let name = self.name.split_whitespace().collect::<Vec<_>>().join(" ");
        if name.is_empty() || name.chars().count() > MAX_NAME || name.chars().any(char::is_control) {
            return Err(("name", "a name of 1 to 30 characters is needed"));
        }
        let address = self.address.trim().to_owned();
        if !is_port(&address) && !is_web_address(&address) {
            return Err((
                "address",
                "a port such as 8088, or an address such as http://nas.local:5000",
            ));
        }
        Ok(OwnPage { name, address })
    }

    /// `SMHUB OS=8088`, as an option gives it.
    pub fn given(text: &str) -> Result<OwnPage, String> {
        let (name, address) = text
            .split_once('=')
            .ok_or("a name, '=' and a port or an address are needed, as in \"My NAS=5000\"")?;
        OwnPage {
            name: name.to_owned(),
            address: address.to_owned(),
        }
        .checked()
        .map_err(|(_, why)| why.to_owned())
    }

    /// As `home.db` keeps it.
    pub fn kept(text: &str) -> Option<OwnPage> {
        serde_json::from_str::<OwnPage>(text).ok()?.checked().ok()
    }
}

fn is_port(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_digit()) && !s.starts_with('0') && s.parse::<u16>().is_ok()
}

/// An http or https address with a host and no name or password in it. It is
/// only ever a link's target, so nothing else may pass for one
/// (`javascript:` above all).
fn is_web_address(s: &str) -> bool {
    let Some(rest) = s.strip_prefix("http://").or_else(|| s.strip_prefix("https://")) else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    s.len() <= MAX_ADDRESS
        && s.bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'<' | b'>' | b'\\' | b'`'))
        && !host.is_empty()
        && !host.starts_with(':')
        && !host.contains('@')
}

/// Whether a web server on this machine passes visitors on.
pub fn behind_web_server(core: &Core) -> bool {
    core.cfg.beside.behind_web_server || lock(&core.model).meta.behind_web_server
}

/// The request with its visitor's address in place of the connection's (see
/// the module's text): the home's listener alone passes its requests here.
pub fn named(core: &Core, mut request: Request) -> Request {
    let from_here = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .is_some_and(|c| c.0.ip().to_canonical().is_loopback());
    if from_here
        && let Some(visitor) = last_named(request.headers())
        && behind_web_server(core)
    {
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::new(visitor, 0)));
    }
    request
}

/// The last address `X-Forwarded-For` names, none without the header. One
/// that cannot be read is `0.0.0.0`, which is nobody's and not at home.
fn last_named(headers: &HeaderMap) -> Option<IpAddr> {
    let last = headers.get_all("x-forwarded-for").iter().next_back()?;
    Some(
        last.to_str()
            .ok()
            .and_then(|v| v.rsplit(',').next())
            .and_then(|v| address(v.trim()))
            .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED)),
    )
}

/// An address as web servers write it: alone, with a port, or in brackets.
fn address(s: &str) -> Option<IpAddr> {
    s.parse::<IpAddr>()
        .ok()
        .or_else(|| s.parse::<SocketAddr>().ok().map(|a| a.ip()))
        .or_else(|| s.strip_prefix('[')?.strip_suffix(']')?.parse().ok())
        .map(|a| a.to_canonical())
}

#[cfg(test)]
mod tests;
