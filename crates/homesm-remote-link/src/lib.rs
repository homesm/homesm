//! homesm-remote-link: the home's side of Remote Link
//! (docs/contracts/remote-access-protocol.md). Started by the core, inside
//! the core's process.
//!
//! - [`account`]: the account service's client, every call signed with both
//!   halves of the hub key (a pair: P-384 and ML-DSA-65) through the
//!   protocol crate.
//! - [`tunnel`]: one tunnel to every relay of the home's group.
//! - [`visitor`]: a visitor's connection: its `stream` line, then the end of
//!   its TLS with the home's own certificate; a certificate authority's
//!   check is answered on the same path.
//! - [`acme`]: the home's certificate, ordered and renewed through a tunnel.
//! - [`cert`]: the certificates the home writes itself, and what it reads
//!   from the one it was issued.
//! - [`http`]: HTTPS for the account service and the certificate authority.
//! - [`state`]: what is kept on disk, and the state the Remote Link page shows.
//! - [`limits`]: every limit, written down.
//! - [`Link`]: the link itself, which the core starts and asks.
//!
//! The protocol's messages, token, signatures, names and bodies are
//! `homesm-remote-link-proto`'s; nothing of them is written a second time here.
//!
//! **Nothing here ever stops the home** (architecture.md, A23): no function
//! of this crate ends the program or holds the core up. A failure of the
//! network, of the account service, of a relay or of a certificate authority
//! changes the link's [`state::Status`] and nothing else.

pub mod account;
pub mod acme;
pub mod cert;
pub mod http;
pub mod limits;
pub mod state;
pub mod tunnel;
pub mod visitor;

mod link;

/// The service root's public keys, which sign the list of the account
/// service's keys; [`builtin_roots`] are those built into the program.
pub use homesm_remote_link_proto::keylist::{RootKey, builtin_roots};
pub use link::{Host, Link, LinkError, Options, Part, Stored, Timing};
pub use state::Status;
pub use visitor::{Io, Visitor};

use base64::Engine;

/// The account service's address unless the program is told another
/// (`--remote-link`).
pub const DEFAULT_REMOTE_LINK: &str = homesm_remote_link_proto::api::DEFAULT_BASE;

/// Now, in seconds since 1970.
pub(crate) fn now_s() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Bytes as base64url without padding.
pub(crate) fn b64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// Base64url without padding, read.
pub(crate) fn from_b64url(text: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(text).ok()
}
