//! homesm-remote-link-proto: Remote Link's public protocol as plain data and checks
//! (`docs/contracts/remote-access-protocol.md`). The home and Remote Link's
//! programs (the account service, the relays, the account pages) all use
//! this crate, so they cannot drift apart.
//!
//! Nothing here opens a connection, waits or reads a clock: a caller passes
//! the time, the random bytes and the bytes that arrived.
//!
//! - [`key`]: key pairs (the hub key, a relay key): ECDSA P-384 and ML-DSA,
//!   their public form and their thumbprint.
//! - [`service`]: the account service's keys and the service root's, one key
//!   at a time, with their use.
//! - [`jws`]: a JWS in its JSON form with two signatures, one of each kind.
//! - [`licence`]: the licence token: its claims, checking one, and making
//!   one from signatures made elsewhere.
//! - [`answers`]: the account service's signed answers (`GET /services`).
//! - [`keylist`]: the signed list of the account service's keys (`GET /keys`)
//!   and the service root's keys built into the program.
//! - [`name`]: a home's name under the homes' domain, and a relay group's.
//! - [`tunnel`]: the eight control messages of the tunnel, one JSON line
//!   each, and each end's proof of its pair.
//! - [`httpsig`]: the two signatures on every call to the account service
//!   (RFC 9421, one profile).
//! - [`api`]: the bodies of the account service's calls
//!   (`contracts/remote-link/openapi.yaml`).

pub mod answers;
pub mod api;
pub mod httpsig;
pub mod jws;
pub mod key;
pub mod keylist;
pub mod licence;
pub mod name;
pub mod service;
pub mod tunnel;

mod text;
