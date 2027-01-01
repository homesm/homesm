//! homesm-link-android: the Android app's end of the app's link
//! (docs/contracts/app-link.md), a shared library the app loads
//! (`libhomesm_link_android.so`, for `arm64-v8a` and `armeabi-v7a`), with
//! the JNI functions of the app's class `io.github.homesm.link.LinkNative`
//! ([`jni`]). It builds and runs on Linux too, where its tests pair with a
//! real core.
//!
//! - **Pairing** from a code's text ([`Link::pair`]): the link to the code's
//!   address at home, the six digits of the comparison code for the app to
//!   show, and the home's answer once the person confirmed on the page.
//! - **What a paired phone keeps** ([`keep`]): the home's addresses and
//!   public name, the link key's fingerprint, the phone's id, the
//!   generation, the current secret and the next one while a move is
//!   pending, in one file the app names, sealed with AES-256-GCM under a key
//!   the app passes in. Wiped from memory when the library stops.
//! - **The proxy** ([`proxy`]) on the phone's loopback address: each
//!   connection is carried through a link of its own, byte for byte, once
//!   its first request showed the secret of this start.
//! - **The address** ([`route`]): the home network's first when the phone
//!   is on one, the public name through the relay otherwise; the other when
//!   one fails.
//! - **The secret moves forward** once it is 24 hours old, as a phone does
//!   by the contract, the next secret kept before the home is asked.
//! - **The state** ([`State`]) for the app, never a secret.

pub mod jni;
pub mod keep;
mod library;
pub mod proxy;
pub mod route;

pub use library::{
    ADVANCE_AFTER_MS, LINK_WAIT, LINKS, Link, PAIR_WAIT, PairError, PairStep, REFUSALS, REFUSALS_OVER_MS,
    ROUND_EVERY_MS, StartError, State, Status, advance_due, home_address, is_home_address,
};

/// A link's connection inside, as the proxy carries it.
pub type LinkStream = homesm_link::framed::Framed<tokio_rustls::client::TlsStream<tokio::net::TcpStream>>;

#[cfg(test)]
mod tests;
