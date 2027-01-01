//! The pairing code: one line of text that Settings › Phones shows as a QR
//! code, good once and for five minutes.
//!
//! `homesm-pair:1?f=<fingerprint>&s=<secret>&p=<phone>&a=<address>,<address>`
//!
//! - `f`: the link key's fingerprint ([`crate::key::fingerprint`]), 43
//!   characters of base64url;
//! - `s`: the code's secret, 32 random bytes in base64url (43 characters);
//! - `p`: the id of the phone's entry, 1 to [`MAX_ID`] characters of
//!   `A-Z a-z 0-9 _ -`;
//! - `a`: the home's addresses for the link, comma-separated, 1 to
//!   [`MAX_ADDRESSES`]: a host (an IPv4 address, an IPv6 address in square
//!   brackets, or a name) and a port.
//!
//! The four fields come in this order, each once; nothing else is read.
//! The whole is at most [`MAX_CODE`] characters, what `POST /qr` draws.

use crate::{Error, Secret};

/// What the code starts with: the scheme and the code's version.
pub const PREFIX: &str = "homesm-pair:1?";
/// The longest code.
pub const MAX_CODE: usize = 500;
/// The longest id of a phone's entry.
pub const MAX_ID: usize = 64;
/// The most addresses a code carries.
pub const MAX_ADDRESSES: usize = 4;

/// A pairing code, read or to be written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Code {
    /// The link key's fingerprint.
    pub fingerprint: String,
    pub secret: Secret,
    /// The id of the phone's entry.
    pub phone: String,
    /// `host:port`, as written in the code.
    pub addresses: Vec<String>,
}

/// Whether `id` is an id a code may carry.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Splits `host:port`: the host (an IPv6 one without its brackets) and the
/// port. None for anything else.
pub fn split_address(address: &str) -> Option<(String, u16)> {
    let (host, port) = if let Some(rest) = address.strip_prefix('[') {
        let (v6, port) = rest.split_once("]:")?;
        v6.parse::<std::net::Ipv6Addr>().ok()?;
        (v6.to_owned(), port)
    } else {
        let (host, port) = address.rsplit_once(':')?;
        if host.is_empty()
            || host.len() > 253
            || !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        {
            return None;
        }
        (host.to_ascii_lowercase(), port)
    };
    if port.is_empty() || port.len() > 5 || !port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port: u16 = port.parse().ok().filter(|p| *p != 0)?;
    Some((host, port))
}

fn is_fingerprint(text: &str) -> bool {
    text.len() == 43 && crate::from_b64(text).is_some_and(|b| b.len() == 32)
}

impl Code {
    /// The code's text.
    ///
    /// # Errors
    /// A field that the code cannot carry, or a code longer than [`MAX_CODE`].
    pub fn to_text(&self) -> Result<String, Error> {
        if !is_fingerprint(&self.fingerprint) {
            return Err(Error::Code("the fingerprint is not one".into()));
        }
        if !valid_id(&self.phone) {
            return Err(Error::Code("the phone's id is not one".into()));
        }
        if self.addresses.is_empty() || self.addresses.len() > MAX_ADDRESSES {
            return Err(Error::Code(format!("1 to {MAX_ADDRESSES} addresses")));
        }
        if self.addresses.iter().any(|a| split_address(a).is_none()) {
            return Err(Error::Code("an address is not a host and a port".into()));
        }
        let text = format!(
            "{PREFIX}f={}&s={}&p={}&a={}",
            self.fingerprint,
            self.secret.to_b64(),
            self.phone,
            self.addresses.join(",")
        );
        if text.len() > MAX_CODE {
            return Err(Error::Code(format!("longer than {MAX_CODE} characters")));
        }
        Ok(text)
    }

    /// Reads a code's text.
    ///
    /// # Errors
    /// Anything but a code as the module's text says.
    pub fn parse(text: &str) -> Result<Code, Error> {
        let bad = |why: &str| Error::Code(why.to_owned());
        let text = text.trim();
        if text.len() > MAX_CODE {
            return Err(bad("too long"));
        }
        let rest = text
            .strip_prefix(PREFIX)
            .ok_or_else(|| bad("not a HomeSM pairing code of version 1"))?;
        let mut fields = rest.split('&');
        let mut take = |name: &str| -> Result<&str, Error> {
            let field = fields.next().ok_or_else(|| bad("a field is missing"))?;
            field
                .strip_prefix(name)
                .and_then(|f| f.strip_prefix('='))
                .ok_or_else(|| Error::Code(format!("`{name}` is not where it belongs")))
        };
        let fingerprint = take("f")?.to_owned();
        let secret = take("s")?;
        let phone = take("p")?.to_owned();
        let addresses: Vec<String> = take("a")?.split(',').map(str::to_owned).collect();
        if fields.next().is_some() {
            return Err(bad("more fields than a code has"));
        }
        if !is_fingerprint(&fingerprint) {
            return Err(bad("the fingerprint is not one"));
        }
        let secret = (secret.len() == 43)
            .then(|| Secret::from_b64(secret))
            .flatten()
            .ok_or_else(|| bad("the secret is not 32 bytes of base64url"))?;
        if !valid_id(&phone) {
            return Err(bad("the phone's id is not one"));
        }
        if addresses.is_empty()
            || addresses.len() > MAX_ADDRESSES
            || addresses.iter().any(|a| split_address(a).is_none())
        {
            return Err(bad("the addresses are not hosts and ports"));
        }
        Ok(Code {
            fingerprint,
            secret,
            phone,
            addresses,
        })
    }
}
