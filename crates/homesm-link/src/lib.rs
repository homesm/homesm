//! homesm-link: the app's link, both ends (docs/contracts/app-link.md).
//!
//! One way for a phone with the HomeSM app to reach its home, the same at
//! home and from outside:
//!
//! 1. **The outside layer** ([`tls`]): TLS 1.3 with the rules of
//!    `homesm_tls::Link::Own` (the hybrid key exchange X25519MLKEM768 alone,
//!    256-bit ciphers), the ALPN name [`ALPN`], to the self-signed
//!    certificate of the home's link key ([`key`]), which the phone pins by
//!    its fingerprint.
//! 2. **The inside layer** ([`inside`]): one line of JSON that names the
//!    phone or the pairing code ([`Preface`]), then the Noise protocol
//!    `Noise_NNpsk0_25519_ChaChaPoly_SHA512`, keyed with a secret the phone
//!    and the home share, its prologue bound to the TLS connection by the
//!    connection's exporter value ([`exporter`]); then a stream of Noise
//!    transport messages ([`framed::Framed`]).
//! 3. **Inside that:** plain HTTP/1.1, served by the core's own server; or,
//!    on a pairing connection, the two messages of pairing ([`inside::Hello`],
//!    [`inside::Welcome`]).
//!
//! The pairing code ([`code`]) carries the link key's fingerprint, a secret
//! of 32 random bytes, the id of the phone's entry and the home's addresses.
//! The phone's first secret is derived from the code's secret and the
//! pairing connection's exporter value ([`pairing_secret`]); it moves
//! forward with each day's connection ([`advance`]).
//!
//! Every derivation here is HKDF-SHA-512 (RFC 5869) by `aws-lc-rs`, each
//! with a label of its own ([`labels`]). Secrets ([`Secret`]) are compared
//! in constant time, never printed, and wiped when dropped.

pub mod client;
pub mod code;
pub mod framed;
pub mod inside;
pub mod key;
pub mod tls;

use aws_lc_rs::hkdf;
use base64::Engine;
use zeroize::Zeroize;

/// The ALPN name of the link's TLS.
pub const ALPN: &[u8] = b"homesm-link/1";

/// Every label of the link, in one place: no other use shares one.
pub mod labels {
    /// The TLS exporter's label (RFC 8446, 7.5), with an empty context.
    pub const EXPORTER: &[u8] = b"EXPORTER-homesm-link-v1";
    /// The prologue's first line on a paired phone's link.
    pub const PROLOGUE_LINK: &[u8] = b"homesm-link-v1";
    /// The prologue's first line on a pairing connection.
    pub const PROLOGUE_PAIR: &[u8] = b"homesm-link-pair-v1";
    /// HKDF info: the pairing secret from the code's secret.
    pub const PAIRING_SECRET: &[u8] = b"homesm-link-pairing-secret-v1";
    /// HKDF info: the Noise key of a link from the phone's secret.
    pub const PSK: &[u8] = b"homesm-link-psk-v1";
    /// HKDF info: the next secret, when the secret moves forward.
    pub const ADVANCE: &[u8] = b"homesm-link-advance-v1";
    /// HKDF info: the comparison code of a pairing, from its handshake hash.
    pub const COMPARE: &[u8] = b"homesm-link-pairing-compare-v1";
    /// HKDF info: the key of notifications from outside (designed, not built).
    pub const NOTIFY: &[u8] = b"homesm-link-notify-v1";
    /// HKDF info: the key of the phone's beacon (designed, not built).
    pub const BEACON: &[u8] = b"homesm-link-beacon-v1";
}

/// The length of every secret and key of the link.
pub const SECRET_LEN: usize = 32;
/// The length of the exporter value.
pub const EXPORTER_LEN: usize = 32;

/// 32 secret bytes: a code's secret, a phone's secret, a key derived from
/// one. Compared in constant time, never printed, wiped when dropped.
#[derive(Clone)]
pub struct Secret([u8; SECRET_LEN]);

impl Secret {
    pub fn from_bytes(bytes: [u8; SECRET_LEN]) -> Secret {
        Secret(bytes)
    }

    /// The bytes, from a slice of exactly [`SECRET_LEN`].
    pub fn from_slice(bytes: &[u8]) -> Option<Secret> {
        let b: [u8; SECRET_LEN] = bytes.try_into().ok()?;
        Some(Secret(b))
    }

    /// 32 bytes from the system's random source.
    pub fn random() -> Result<Secret, Error> {
        let mut b = [0u8; SECRET_LEN];
        getrandom::fill(&mut b).map_err(|_| Error::Random)?;
        Ok(Secret(b))
    }

    pub fn expose(&self) -> &[u8; SECRET_LEN] {
        &self.0
    }

    /// Base64url without padding, as the pairing code carries it.
    pub fn to_b64(&self) -> String {
        b64(&self.0)
    }

    pub fn from_b64(text: &str) -> Option<Secret> {
        let mut bytes = from_b64(text)?;
        let s = Secret::from_slice(&bytes);
        bytes.zeroize();
        s
    }
}

impl PartialEq for Secret {
    fn eq(&self, other: &Secret) -> bool {
        aws_lc_rs::constant_time::verify_slices_are_equal(&self.0, &other.0).is_ok()
    }
}

impl Eq for Secret {}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(..)")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// A TLS connection's exporter value for [`labels::EXPORTER`]: what binds
/// the inside layer, the pairing secret and a secret's move forward to
/// that one connection.
#[derive(Clone)]
pub struct Exporter([u8; EXPORTER_LEN]);

impl Exporter {
    pub fn from_bytes(bytes: [u8; EXPORTER_LEN]) -> Exporter {
        Exporter(bytes)
    }
    pub fn as_bytes(&self) -> &[u8; EXPORTER_LEN] {
        &self.0
    }
}

impl std::fmt::Debug for Exporter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Exporter(..)")
    }
}

impl Drop for Exporter {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// The exporter value of a TLS connection whose handshake is done: 32
/// bytes for [`labels::EXPORTER`] with an empty context.
pub fn exporter<D>(connection: &rustls::ConnectionCommon<D>) -> Result<Exporter, Error> {
    let out = connection
        .export_keying_material([0u8; EXPORTER_LEN], labels::EXPORTER, Some(&[]))
        .map_err(|_| Error::Tls("the connection gives no exporter value".into()))?;
    Ok(Exporter(out))
}

/// The prologue of the inside layer: the label's ASCII bytes, a line feed,
/// the 32 bytes of the exporter value.
pub fn prologue(pairing: bool, exporter: &Exporter) -> Vec<u8> {
    let label = if pairing {
        labels::PROLOGUE_PAIR
    } else {
        labels::PROLOGUE_LINK
    };
    let mut p = Vec::with_capacity(label.len() + 1 + EXPORTER_LEN);
    p.extend_from_slice(label);
    p.push(b'\n');
    p.extend_from_slice(&exporter.0);
    p
}

struct Len(usize);

impl hkdf::KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}

/// HKDF-SHA-512 (RFC 5869): 32 bytes of `ikm` with `salt` and `info`.
fn hkdf_sha512(ikm: &[u8], salt: &[u8], info: &[u8]) -> Result<Secret, Error> {
    Ok(Secret(hkdf_sha512_n::<SECRET_LEN>(ikm, salt, info)?))
}

/// HKDF-SHA-512 (RFC 5869): `N` bytes.
pub(crate) fn hkdf_sha512_n<const N: usize>(ikm: &[u8], salt: &[u8], info: &[u8]) -> Result<[u8; N], Error> {
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA512, salt).extract(ikm);
    let infos = [info];
    let okm = prk.expand(&infos, Len(N)).map_err(|_| Error::Derive)?;
    let mut out = [0u8; N];
    okm.fill(&mut out).map_err(|_| Error::Derive)?;
    Ok(out)
}

/// The pairing secret: HKDF-SHA-512 with the code's secret as the input
/// key, the pairing connection's exporter value as the salt and
/// [`labels::PAIRING_SECRET`] as the info. The phone's first secret.
pub fn pairing_secret(code_secret: &Secret, exporter: &Exporter) -> Result<Secret, Error> {
    hkdf_sha512(&code_secret.0, &exporter.0, labels::PAIRING_SECRET)
}

/// The Noise key of a paired phone's link: HKDF-SHA-512 of the phone's
/// secret, empty salt, info [`labels::PSK`].
pub fn link_key(secret: &Secret) -> Result<Secret, Error> {
    hkdf_sha512(&secret.0, &[], labels::PSK)
}

/// The next secret: HKDF-SHA-512 with the current secret as the input key,
/// the connection's exporter value as the salt and [`labels::ADVANCE`] as
/// the info.
pub fn advance(secret: &Secret, exporter: &Exporter) -> Result<Secret, Error> {
    hkdf_sha512(&secret.0, &exporter.0, labels::ADVANCE)
}

/// The key of notifications from outside (designed, not built).
pub fn notify_key(secret: &Secret) -> Result<Secret, Error> {
    hkdf_sha512(&secret.0, &[], labels::NOTIFY)
}

/// The key of the phone's beacon (designed, not built).
pub fn beacon_key(secret: &Secret) -> Result<Secret, Error> {
    hkdf_sha512(&secret.0, &[], labels::BEACON)
}

/// Bytes as base64url without padding.
pub fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// Base64url without padding, read; none for anything else.
pub fn from_b64(text: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(text).ok()
}

/// What fails on the link. A message names no secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The system's random source failed.
    Random,
    /// HKDF refused (it does not with 32 bytes).
    Derive,
    /// The outside layer: TLS failed, or the certificate is not the pinned one.
    Tls(String),
    /// The pinned certificate's fingerprint differs.
    Pin,
    /// The preface line is not one, or names nothing the home knows.
    Preface(String),
    /// The inside layer's handshake failed: another key or another
    /// prologue (the connection was ended by someone in the middle).
    Inside,
    /// The other side broke a rule of the inside layer's framing.
    Framing(String),
    /// The pairing code is not one.
    Code(String),
    /// The home refused, or the connection ended.
    Refused(String),
    /// Not finished in time.
    Timeout,
    /// The connection failed.
    Io(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Random => write!(f, "the system's random source failed"),
            Error::Derive => write!(f, "a key could not be derived"),
            Error::Tls(why) => write!(f, "TLS: {why}"),
            Error::Pin => write!(f, "the home's certificate is not the one paired with"),
            Error::Preface(why) => write!(f, "the link's first line: {why}"),
            Error::Inside => write!(f, "the inside layer's handshake failed"),
            Error::Framing(why) => write!(f, "the inside layer: {why}"),
            Error::Code(why) => write!(f, "the pairing code: {why}"),
            Error::Refused(why) => write!(f, "refused: {why}"),
            Error::Timeout => write!(f, "not finished in time"),
            Error::Io(why) => write!(f, "the connection: {why}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::Io(e.to_string())
    }
}

#[cfg(test)]
mod tests;
