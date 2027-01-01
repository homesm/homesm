//! Keys. An identity of Remote Link is a pair of keys of two unrelated
//! kinds, and whoever checks one checks both halves:
//!
//! | Who | Classical half | Post-quantum half |
//! |---|---|---|
//! | a home (the hub key), a relay (the relay key) | ECDSA P-384 | ML-DSA-65 |
//! | the account service's keys, the service root | ECDSA P-384 | ML-DSA-87 |
//!
//! A home's and a relay's pair travel as one public form, `{"ec","ml"}`,
//! and are named by one thumbprint over both halves. The account service's
//! keys and the service root are listed one key at a time, each with its
//! own `kid` and `alg`; their halves are the same two kinds.
//!
//! Signatures are made and checked by `aws-lc-rs`: ECDSA P-384 with SHA-384
//! in its fixed form (r and s, 48 bytes each, big-endian, as JOSE writes
//! them), and ML-DSA (FIPS 204, ML-DSA.Sign, not pre-hashed, with an empty
//! context). Each algorithm is named once here, as a constant; no other
//! module of the crate names the library.

use std::fmt;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{
    ECDSA_P384_SHA384_FIXED, ECDSA_P384_SHA384_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _, ML_DSA_65,
    ML_DSA_65_SIGNING, ML_DSA_87, ML_DSA_87_SIGNING, ParsedPublicKey, PqdsaKeyPair, PqdsaSigningAlgorithm,
    PqdsaVerificationAlgorithm,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::text::{b64url, from_b64url, is_b64url_text};

/// The classical half of every key: ECDSA on P-384 with SHA-384.
pub const EC_ALGORITHM: &str = "ECDSA P-384 with SHA-384";
/// Bytes of a P-384 public key: the uncompressed point, 0x04, x, y.
pub const EC_PUBLIC_KEY_LEN: usize = 97;
/// Bytes of a P-384 signature: r and s, 48 bytes each, big-endian.
pub const EC_SIGNATURE_LEN: usize = 96;
/// Bytes of a P-384 private scalar.
pub const EC_SCALAR_LEN: usize = 48;
/// Bytes of the seed an ML-DSA key is made from (FIPS 204).
pub const ML_SEED_LEN: usize = 32;
/// The first line of what a pair's thumbprint is the hash of.
pub const THUMBPRINT_DOMAIN: &str = "homesm-key-pair-v1";
/// Characters of a thumbprint: 32 bytes in base64url without padding.
pub const THUMBPRINT_LEN: usize = 43;

/// What comes before the 97 bytes of the point in a P-384 key's
/// SubjectPublicKeyInfo (RFC 5480): id-ecPublicKey, secp384r1.
pub const EC_SPKI_PREFIX: [u8; 23] = [
    0x30, 0x76, 0x30, 0x10, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x05, 0x2b, 0x81,
    0x04, 0x00, 0x22, 0x03, 0x62, 0x00,
];

/// The post-quantum half's algorithm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MlDsa {
    /// ML-DSA-65: the hub key and the relay key, which sign on small
    /// machines and in headers.
    Dsa65,
    /// ML-DSA-87: the account service's keys and the service root.
    Dsa87,
}

impl MlDsa {
    /// The name FIPS 204 and RFC 9964 give it.
    pub const fn name(self) -> &'static str {
        match self {
            MlDsa::Dsa65 => "ML-DSA-65",
            MlDsa::Dsa87 => "ML-DSA-87",
        }
    }

    /// Bytes of a public key, as FIPS 204 encodes it.
    pub const fn public_key_len(self) -> usize {
        match self {
            MlDsa::Dsa65 => 1952,
            MlDsa::Dsa87 => 2592,
        }
    }

    /// Bytes of a signature.
    pub const fn signature_len(self) -> usize {
        match self {
            MlDsa::Dsa65 => 3309,
            MlDsa::Dsa87 => 4627,
        }
    }

    fn verifying(self) -> &'static PqdsaVerificationAlgorithm {
        match self {
            MlDsa::Dsa65 => &ML_DSA_65,
            MlDsa::Dsa87 => &ML_DSA_87,
        }
    }

    fn signing(self) -> &'static PqdsaSigningAlgorithm {
        match self {
            MlDsa::Dsa65 => &ML_DSA_65_SIGNING,
            MlDsa::Dsa87 => &ML_DSA_87_SIGNING,
        }
    }
}

/// The post-quantum half of a home's pair and of a relay's.
pub const PAIR_ML: MlDsa = MlDsa::Dsa65;
/// The post-quantum half of the account service's keys and of the service root.
pub const SERVICE_ML: MlDsa = MlDsa::Dsa87;

/// Why a key, a thumbprint or a signature was not accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyError {
    /// Not the right number of bytes or characters.
    Length,
    /// Not base64url, not the DER this crate reads, or no member it needs.
    Encoding,
    /// Bytes of the right length that are no key of the algorithm (a point
    /// that is not on the curve).
    NotAKey,
    /// The signature is not this key's signature of the message.
    Signature,
    /// A key could not be made.
    Generate,
}

impl fmt::Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            KeyError::Length => "wrong length",
            KeyError::Encoding => "wrong encoding",
            KeyError::NotAKey => "not a key of its algorithm",
            KeyError::Signature => "the signature does not verify",
            KeyError::Generate => "a key could not be made",
        })
    }
}

impl std::error::Error for KeyError {}

/// A P-384 signature in DER (`SEQUENCE { INTEGER r, INTEGER s }`, as AWS
/// KMS and TLS write it) in the fixed form this crate checks: r and s, 48
/// bytes each, big-endian. Refuses DER that is not exactly that: a length
/// in more than one form, a number with a needless leading zero, a negative
/// number, zero, one of more than 48 bytes, or bytes after it.
pub fn ecdsa_der_to_fixed(der: &[u8]) -> Result<[u8; EC_SIGNATURE_LEN], KeyError> {
    fn length(input: &[u8]) -> Option<(usize, &[u8])> {
        let (&first, rest) = input.split_first()?;
        match first {
            0..=0x7f => Some((usize::from(first), rest)),
            0x81 => {
                let (&n, rest) = rest.split_first()?;
                (n >= 0x80).then_some((usize::from(n), rest))
            }
            _ => None,
        }
    }
    fn integer(input: &[u8]) -> Option<(&[u8], &[u8])> {
        let (&tag, rest) = input.split_first()?;
        if tag != 0x02 {
            return None;
        }
        let (len, rest) = length(rest)?;
        if len == 0 || rest.len() < len {
            return None;
        }
        let (mut number, rest) = rest.split_at(len);
        // Positive, and in its shortest form.
        if number[0] & 0x80 != 0 {
            return None;
        }
        if number[0] == 0 {
            if number.len() == 1 || number[1] & 0x80 == 0 {
                return None;
            }
            number = &number[1..];
        }
        Some((number, rest))
    }
    let bad = KeyError::Encoding;
    let (&tag, rest) = der.split_first().ok_or(bad)?;
    if tag != 0x30 {
        return Err(bad);
    }
    let (len, body) = length(rest).ok_or(bad)?;
    if len != body.len() {
        return Err(bad);
    }
    let (r, rest) = integer(body).ok_or(bad)?;
    let (s, rest) = integer(rest).ok_or(bad)?;
    if !rest.is_empty() || r.len() > EC_SCALAR_LEN || s.len() > EC_SCALAR_LEN {
        return Err(bad);
    }
    let mut fixed = [0u8; EC_SIGNATURE_LEN];
    fixed[EC_SCALAR_LEN - r.len()..EC_SCALAR_LEN].copy_from_slice(r);
    fixed[EC_SIGNATURE_LEN - s.len()..].copy_from_slice(s);
    Ok(fixed)
}

/// A P-384 public key: the 97 bytes of its uncompressed point, checked to be
/// a point of the curve when it is read.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct EcPublicKey([u8; EC_PUBLIC_KEY_LEN]);

impl EcPublicKey {
    /// From the uncompressed point. Refuses a point that is not on the curve.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, KeyError> {
        let bytes: [u8; EC_PUBLIC_KEY_LEN] = bytes.try_into().map_err(|_| KeyError::Length)?;
        if bytes[0] != 0x04 {
            return Err(KeyError::Encoding);
        }
        ParsedPublicKey::new(&ECDSA_P384_SHA384_FIXED, bytes).map_err(|_| KeyError::NotAKey)?;
        Ok(EcPublicKey(bytes))
    }

    pub fn as_bytes(&self) -> &[u8; EC_PUBLIC_KEY_LEN] {
        &self.0
    }

    /// From base64url without padding.
    pub fn from_base64url(text: &str) -> Result<Self, KeyError> {
        Self::from_bytes(&from_b64url(text).ok_or(KeyError::Encoding)?)
    }

    pub fn to_base64url(&self) -> String {
        b64url(&self.0)
    }

    /// From a certificate's SubjectPublicKeyInfo in DER: how each end of the
    /// tunnel reads the key the other presented, taking nothing else from
    /// the certificate.
    pub fn from_spki_der(der: &[u8]) -> Result<Self, KeyError> {
        match der.strip_prefix(&EC_SPKI_PREFIX) {
            Some(point) => Self::from_bytes(point),
            None => Err(KeyError::Encoding),
        }
    }

    /// The SubjectPublicKeyInfo in DER (RFC 5480).
    pub fn to_spki_der(&self) -> Vec<u8> {
        [&EC_SPKI_PREFIX[..], &self.0[..]].concat()
    }

    /// Checks a signature of `message`: r and s, 48 bytes each.
    pub fn verify(&self, message: &[u8], signature: &[u8]) -> Result<(), KeyError> {
        if signature.len() != EC_SIGNATURE_LEN {
            return Err(KeyError::Length);
        }
        let key = ParsedPublicKey::new(&ECDSA_P384_SHA384_FIXED, self.0).map_err(|_| KeyError::NotAKey)?;
        key.verify_sig(message, signature)
            .map_err(|_| KeyError::Signature)
    }
}

/// As text: the 97 bytes in base64url without padding.
impl Serialize for EcPublicKey {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_base64url())
    }
}

impl<'de> Deserialize<'de> for EcPublicKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::from_base64url(&text).map_err(serde::de::Error::custom)
    }
}

impl fmt::Debug for EcPublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "EcPublicKey({})", self.to_base64url())
    }
}

/// An ML-DSA public key of one of the two levels, as FIPS 204 encodes it.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct MlPublicKey {
    level: MlDsa,
    bytes: Vec<u8>,
}

impl MlPublicKey {
    /// From the key's bytes; their number must be the level's.
    pub fn from_bytes(level: MlDsa, bytes: &[u8]) -> Result<Self, KeyError> {
        if bytes.len() != level.public_key_len() {
            return Err(KeyError::Length);
        }
        ParsedPublicKey::new(level.verifying(), bytes).map_err(|_| KeyError::NotAKey)?;
        Ok(MlPublicKey {
            level,
            bytes: bytes.to_vec(),
        })
    }

    pub fn from_base64url(level: MlDsa, text: &str) -> Result<Self, KeyError> {
        Self::from_bytes(level, &from_b64url(text).ok_or(KeyError::Encoding)?)
    }

    pub fn level(&self) -> MlDsa {
        self.level
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn to_base64url(&self) -> String {
        b64url(&self.bytes)
    }

    /// Checks a signature of `message` (ML-DSA.Verify, empty context).
    pub fn verify(&self, message: &[u8], signature: &[u8]) -> Result<(), KeyError> {
        if signature.len() != self.level.signature_len() {
            return Err(KeyError::Length);
        }
        let key = ParsedPublicKey::new(self.level.verifying(), &self.bytes).map_err(|_| KeyError::NotAKey)?;
        key.verify_sig(message, signature)
            .map_err(|_| KeyError::Signature)
    }
}

impl fmt::Debug for MlPublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "MlPublicKey({}, {} bytes)",
            self.level.name(),
            self.bytes.len()
        )
    }
}

/// The public form of a home's pair or a relay's: its P-384 half and its
/// ML-DSA-65 half. In JSON `{"ec":"<97 bytes>","ml":"<1952 bytes>"}`, each
/// in base64url without padding, and no other member.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct PublicPair {
    ec: EcPublicKey,
    ml: MlPublicKey,
}

impl PublicPair {
    /// From its two halves; the post-quantum half must be ML-DSA-65.
    pub fn new(ec: EcPublicKey, ml: MlPublicKey) -> Result<Self, KeyError> {
        if ml.level != PAIR_ML {
            return Err(KeyError::Length);
        }
        Ok(PublicPair { ec, ml })
    }

    pub fn ec(&self) -> &EcPublicKey {
        &self.ec
    }

    pub fn ml(&self) -> &MlPublicKey {
        &self.ml
    }

    /// The pair's thumbprint: SHA-256, in base64url without padding, of
    /// `homesm-key-pair-v1`, a line feed, the length of the `ec` bytes as
    /// four bytes big-endian, the `ec` bytes, the length of the `ml` bytes
    /// the same way, the `ml` bytes.
    pub fn thumbprint(&self) -> Thumbprint {
        let mut hash = Sha256::new();
        hash.update(THUMBPRINT_DOMAIN.as_bytes());
        hash.update(b"\n");
        for half in [&self.ec.0[..], &self.ml.bytes[..]] {
            // A key is a few kilobytes: its length fits four bytes.
            hash.update(u32::try_from(half.len()).unwrap_or(u32::MAX).to_be_bytes());
            hash.update(half);
        }
        Thumbprint(b64url(&hash.finalize()))
    }
}

impl fmt::Debug for PublicPair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PublicPair({})", self.thumbprint())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PairText {
    ec: String,
    ml: String,
}

impl Serialize for PublicPair {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        PairText {
            ec: self.ec.to_base64url(),
            ml: self.ml.to_base64url(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for PublicPair {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = PairText::deserialize(deserializer)?;
        let ec = EcPublicKey::from_base64url(&text.ec).map_err(serde::de::Error::custom)?;
        let ml = MlPublicKey::from_base64url(PAIR_ML, &text.ml).map_err(serde::de::Error::custom)?;
        PublicPair::new(ec, ml).map_err(serde::de::Error::custom)
    }
}

/// A pair's thumbprint in base64url: what the licence token's `hub_key`, a
/// signature's `keyid` and a relay's `key` hold.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Thumbprint(String);

impl Thumbprint {
    /// From its text: 43 characters of the base64url alphabet.
    pub fn parse(text: &str) -> Result<Self, KeyError> {
        if text.len() != THUMBPRINT_LEN {
            return Err(KeyError::Length);
        }
        if !is_b64url_text(text) {
            return Err(KeyError::Encoding);
        }
        Ok(Thumbprint(text.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Thumbprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for Thumbprint {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Thumbprint {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).map_err(serde::de::Error::custom)
    }
}

/// A P-384 signing key. Its secret lives inside the library, which wipes
/// it when the key is dropped; what this crate hands out of it is wiped too.
pub struct EcSigningKey {
    key: EcdsaKeyPair,
    public: EcPublicKey,
}

impl EcSigningKey {
    /// A new key from the system's random source.
    pub fn generate() -> Result<Self, KeyError> {
        let key = EcdsaKeyPair::generate(&ECDSA_P384_SHA384_FIXED_SIGNING).map_err(|_| KeyError::Generate)?;
        Self::of(key)
    }

    /// From a PKCS#8 private key in DER: the form a key file holds and a TLS
    /// library takes.
    pub fn from_pkcs8_der(der: &[u8]) -> Result<Self, KeyError> {
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P384_SHA384_FIXED_SIGNING, der)
            .map_err(|_| KeyError::Encoding)?;
        Self::of(key)
    }

    /// From the 48 bytes of the private scalar. For keys a test writes down.
    pub fn from_scalar(scalar: &[u8; EC_SCALAR_LEN]) -> Result<Self, KeyError> {
        // ECPrivateKey (RFC 5915): version 1, the scalar, the curve; the
        // library works out the public point.
        let mut der = Zeroizing::new(vec![0x30, 0x3e, 0x02, 0x01, 0x01, 0x04, 0x30]);
        der.extend_from_slice(scalar);
        der.extend_from_slice(&[0xa0, 0x07, 0x06, 0x05, 0x2b, 0x81, 0x04, 0x00, 0x22]);
        let key = EcdsaKeyPair::from_private_key_der(&ECDSA_P384_SHA384_FIXED_SIGNING, &der)
            .map_err(|_| KeyError::NotAKey)?;
        Self::of(key)
    }

    fn of(key: EcdsaKeyPair) -> Result<Self, KeyError> {
        let public = EcPublicKey::from_bytes(key.public_key().as_ref())?;
        Ok(EcSigningKey { key, public })
    }

    /// The key as PKCS#8 v1 in DER. Secret: wiped when dropped.
    pub fn to_pkcs8_der(&self) -> Result<Zeroizing<Vec<u8>>, KeyError> {
        let der = self.key.to_pkcs8v1().map_err(|_| KeyError::Encoding)?;
        Ok(Zeroizing::new(der.as_ref().to_vec()))
    }

    pub fn public(&self) -> &EcPublicKey {
        &self.public
    }

    /// Signs `message`: r and s, 48 bytes each. ECDSA signatures are random:
    /// the same message gives another signature each time.
    pub fn sign(&self, message: &[u8]) -> Result<[u8; EC_SIGNATURE_LEN], KeyError> {
        let signature = self
            .key
            .sign(&SystemRandom::new(), message)
            .map_err(|_| KeyError::Signature)?;
        signature.as_ref().try_into().map_err(|_| KeyError::Length)
    }
}

impl fmt::Debug for EcSigningKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "EcSigningKey({:?})", self.public)
    }
}

/// An ML-DSA signing key of one of the two levels. Its secret lives inside
/// the library, which wipes it when the key is dropped.
pub struct MlSigningKey {
    key: PqdsaKeyPair,
    public: MlPublicKey,
}

impl MlSigningKey {
    /// A new key from the system's random source.
    pub fn generate(level: MlDsa) -> Result<Self, KeyError> {
        let key = PqdsaKeyPair::generate(level.signing()).map_err(|_| KeyError::Generate)?;
        Self::of(level, key)
    }

    /// From a PKCS#8 private key in DER, the seed form or the expanded one.
    pub fn from_pkcs8_der(level: MlDsa, der: &[u8]) -> Result<Self, KeyError> {
        let key = PqdsaKeyPair::from_pkcs8(level.signing(), der).map_err(|_| KeyError::Encoding)?;
        Self::of(level, key)
    }

    /// From the 32-byte seed FIPS 204 makes a key from. For keys a test
    /// writes down.
    pub fn from_seed(level: MlDsa, seed: &[u8; ML_SEED_LEN]) -> Result<Self, KeyError> {
        let key = PqdsaKeyPair::from_seed(level.signing(), seed).map_err(|_| KeyError::NotAKey)?;
        Self::of(level, key)
    }

    fn of(level: MlDsa, key: PqdsaKeyPair) -> Result<Self, KeyError> {
        let public = MlPublicKey::from_bytes(level, key.public_key().as_ref())?;
        Ok(MlSigningKey { key, public })
    }

    /// The key as PKCS#8 v1 in DER, in its seed form. Secret: wiped when
    /// dropped.
    pub fn to_pkcs8_der(&self) -> Result<Zeroizing<Vec<u8>>, KeyError> {
        let der = self.key.to_pkcs8v1().map_err(|_| KeyError::Encoding)?;
        Ok(Zeroizing::new(der.as_ref().to_vec()))
    }

    pub fn public(&self) -> &MlPublicKey {
        &self.public
    }

    pub fn level(&self) -> MlDsa {
        self.public.level
    }

    /// Signs `message` (ML-DSA.Sign, empty context).
    pub fn sign(&self, message: &[u8]) -> Result<Vec<u8>, KeyError> {
        let mut signature = vec![0; self.level().signature_len()];
        let len = self
            .key
            .sign(message, &mut signature)
            .map_err(|_| KeyError::Signature)?;
        signature.truncate(len);
        Ok(signature)
    }
}

impl fmt::Debug for MlSigningKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MlSigningKey({:?})", self.public)
    }
}

/// The pair a home or a relay signs with: the hub key on a home, the relay
/// key on a relay. Made where it is used and never sent anywhere.
pub struct SigningPair {
    ec: EcSigningKey,
    ml: MlSigningKey,
    public: PublicPair,
}

impl SigningPair {
    /// A new pair from the system's random source.
    pub fn generate() -> Result<Self, KeyError> {
        Self::of(EcSigningKey::generate()?, MlSigningKey::generate(PAIR_ML)?)
    }

    /// From the two halves; the post-quantum half must be ML-DSA-65.
    pub fn of(ec: EcSigningKey, ml: MlSigningKey) -> Result<Self, KeyError> {
        let public = PublicPair::new(ec.public.clone(), ml.public.clone())?;
        Ok(SigningPair { ec, ml, public })
    }

    /// From the two halves as PKCS#8 in DER.
    pub fn from_pkcs8_der(ec: &[u8], ml: &[u8]) -> Result<Self, KeyError> {
        Self::of(
            EcSigningKey::from_pkcs8_der(ec)?,
            MlSigningKey::from_pkcs8_der(PAIR_ML, ml)?,
        )
    }

    /// From a P-384 scalar and an ML-DSA seed: for the keys of tests and
    /// examples, which anyone can make again and nobody may trust.
    pub fn from_secrets(scalar: &[u8; EC_SCALAR_LEN], seed: &[u8; ML_SEED_LEN]) -> Result<Self, KeyError> {
        Self::of(
            EcSigningKey::from_scalar(scalar)?,
            MlSigningKey::from_seed(PAIR_ML, seed)?,
        )
    }

    pub fn public(&self) -> &PublicPair {
        &self.public
    }

    pub fn thumbprint(&self) -> Thumbprint {
        self.public.thumbprint()
    }

    pub fn ec(&self) -> &EcSigningKey {
        &self.ec
    }

    pub fn ml(&self) -> &MlSigningKey {
        &self.ml
    }

    /// The P-384 half as PKCS#8 in DER, for the tunnel's certificate. Secret.
    pub fn ec_pkcs8_der(&self) -> Result<Zeroizing<Vec<u8>>, KeyError> {
        self.ec.to_pkcs8_der()
    }

    /// The ML-DSA-65 half as PKCS#8 in DER. Secret.
    pub fn ml_pkcs8_der(&self) -> Result<Zeroizing<Vec<u8>>, KeyError> {
        self.ml.to_pkcs8_der()
    }
}

impl fmt::Debug for SigningPair {
    /// Names the pair by its thumbprint; no secret is ever printed.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SigningPair({})", self.thumbprint())
    }
}

/// The DER of a P-384 key's SubjectPublicKeyInfo from what
/// `aws-lc-rs` gives: for tests that hold the two forms against each other.
#[cfg(test)]
fn library_spki(key: &EcSigningKey) -> Vec<u8> {
    use aws_lc_rs::encoding::AsDer;
    key.key
        .public_key()
        .as_der()
        .map(|der| der.as_ref().to_vec())
        .unwrap_or_default()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A pair of a test, from bytes written here.
    pub(crate) fn pair(n: u8) -> SigningPair {
        let mut scalar = [n; EC_SCALAR_LEN];
        scalar[0] = 1;
        SigningPair::from_secrets(&scalar, &[n; ML_SEED_LEN]).unwrap()
    }

    #[test]
    fn a_pair_signs_and_verifies_with_both_halves() {
        let pair = pair(7);
        let ec = pair.ec().sign(b"a message").unwrap();
        let ml = pair.ml().sign(b"a message").unwrap();
        assert_eq!(ec.len(), EC_SIGNATURE_LEN);
        assert_eq!(ml.len(), MlDsa::Dsa65.signature_len());
        pair.public().ec().verify(b"a message", &ec).unwrap();
        pair.public().ml().verify(b"a message", &ml).unwrap();
        assert_eq!(
            pair.public().ec().verify(b"another", &ec),
            Err(KeyError::Signature)
        );
        assert_eq!(
            pair.public().ml().verify(b"another", &ml),
            Err(KeyError::Signature)
        );
        // One half's signature is no signature of the other half.
        assert_eq!(
            pair.public().ec().verify(b"a message", &ml),
            Err(KeyError::Length)
        );
        assert_eq!(
            pair.public().ml().verify(b"a message", &ec),
            Err(KeyError::Length)
        );
        let mut tampered = ml.clone();
        tampered[100] ^= 1;
        assert_eq!(
            pair.public().ml().verify(b"a message", &tampered),
            Err(KeyError::Signature)
        );
        let mut tampered = ec;
        tampered[10] ^= 1;
        assert_eq!(
            pair.public().ec().verify(b"a message", &tampered),
            Err(KeyError::Signature)
        );
        // Another pair's halves.
        let other = super::tests::pair(8);
        assert_eq!(
            other
                .public()
                .ec()
                .verify(b"a message", &pair.ec().sign(b"a message").unwrap()),
            Err(KeyError::Signature)
        );
        assert_eq!(
            other.public().ml().verify(b"a message", &ml),
            Err(KeyError::Signature)
        );
    }

    #[test]
    fn keys_round_trip_through_their_forms() {
        let pair = pair(7);
        let ec = pair.ec_pkcs8_der().unwrap();
        let ml = pair.ml_pkcs8_der().unwrap();
        let again = SigningPair::from_pkcs8_der(&ec, &ml).unwrap();
        assert_eq!(again.public(), pair.public());
        // The same seed and scalar make the same pair.
        assert_eq!(super::tests::pair(7).thumbprint(), pair.thumbprint());
        // The SubjectPublicKeyInfo is the library's own.
        assert_eq!(pair.public().ec().to_spki_der(), library_spki(pair.ec()));
        assert_eq!(
            EcPublicKey::from_spki_der(&pair.public().ec().to_spki_der()).unwrap(),
            *pair.public().ec()
        );
        let json = serde_json::to_value(pair.public()).unwrap();
        assert_eq!(json.as_object().unwrap().len(), 2);
        assert_eq!(json["ec"].as_str().unwrap().len(), 130);
        assert_eq!(json["ml"].as_str().unwrap().len(), 2603);
        assert_eq!(
            serde_json::from_value::<PublicPair>(json).unwrap(),
            *pair.public()
        );
        assert_eq!(format!("{pair:?}"), format!("SigningPair({})", pair.thumbprint()));
        // A key made at random is another key each time.
        let a = SigningPair::generate().unwrap();
        let b = SigningPair::generate().unwrap();
        assert_ne!(a.thumbprint(), b.thumbprint());
        // A P-384 key of PKCS#8 is no ML-DSA key, and the reverse.
        assert!(SigningPair::from_pkcs8_der(&ml, &ec).is_err());
        assert!(MlSigningKey::from_pkcs8_der(MlDsa::Dsa87, &ml).is_err());
    }

    #[test]
    fn what_is_no_pair_is_refused() {
        let pair = pair(7);
        let json = serde_json::to_value(pair.public()).unwrap();
        let other = serde_json::to_value(super::tests::pair(8).public()).unwrap();
        let read = |value: serde_json::Value| serde_json::from_value::<PublicPair>(value);
        // One half missing.
        for half in ["ec", "ml"] {
            let mut less = json.clone();
            less.as_object_mut().unwrap().remove(half);
            assert!(read(less).is_err(), "without {half}");
        }
        // A member more.
        let mut more = json.clone();
        more["kty"] = "EC".into();
        assert!(read(more).is_err());
        // Halves from two pairs make a pair, and another one: its thumbprint
        // is neither's.
        let mut mixed = json.clone();
        mixed["ml"] = other["ml"].clone();
        let mixed = read(mixed).unwrap();
        assert_ne!(mixed.thumbprint(), pair.thumbprint());
        assert_ne!(mixed.thumbprint(), super::tests::pair(8).thumbprint());
        // An ML-DSA-87 key where the pair's ML-DSA-65 half goes.
        let big = MlSigningKey::from_seed(MlDsa::Dsa87, &[3; 32]).unwrap();
        let mut wrong = json.clone();
        wrong["ml"] = big.public().to_base64url().into();
        assert!(read(wrong).is_err());
        assert_eq!(
            PublicPair::new(pair.public().ec().clone(), big.public().clone()),
            Err(KeyError::Length)
        );
        // A point that is not on the curve, a compressed one, the wrong length.
        let mut off = *pair.public().ec().as_bytes();
        off[96] ^= 1;
        assert_eq!(EcPublicKey::from_bytes(&off), Err(KeyError::NotAKey));
        let mut compressed = [0u8; 49];
        compressed[0] = 0x02;
        assert_eq!(EcPublicKey::from_bytes(&compressed), Err(KeyError::Length));
        let mut prefix = *pair.public().ec().as_bytes();
        prefix[0] = 0x05;
        assert_eq!(EcPublicKey::from_bytes(&prefix), Err(KeyError::Encoding));
        assert_eq!(
            MlPublicKey::from_bytes(MlDsa::Dsa65, &[0; 100]),
            Err(KeyError::Length)
        );
        assert_eq!(EcPublicKey::from_spki_der(&[0; 120]), Err(KeyError::Encoding));
        assert!(EcPublicKey::from_base64url("not base64!").is_err());
    }

    #[test]
    fn the_thumbprint_is_written_as_the_contract_says() {
        let pair = pair(7);
        let ec = pair.public().ec().as_bytes();
        let ml = pair.public().ml().as_bytes();
        let mut input = b"homesm-key-pair-v1\n".to_vec();
        input.extend_from_slice(&97u32.to_be_bytes());
        input.extend_from_slice(ec);
        input.extend_from_slice(&1952u32.to_be_bytes());
        input.extend_from_slice(ml);
        let want = b64url(&Sha256::digest(&input));
        assert_eq!(pair.thumbprint().as_str(), want);
        assert_eq!(want.len(), THUMBPRINT_LEN);
        let print = pair.thumbprint();
        assert_eq!(Thumbprint::parse(print.as_str()).unwrap(), print);
        assert_eq!(Thumbprint::parse("short"), Err(KeyError::Length));
        assert_eq!(
            Thumbprint::parse("NzbLsXh8uDCcd-6MNwXF4W_7noWXFZAfHkxZsRGC9X="),
            Err(KeyError::Encoding)
        );
        assert!(serde_json::from_str::<Thumbprint>("\"short\"").is_err());
    }

    #[test]
    fn a_der_signature_becomes_r_and_s() {
        use aws_lc_rs::signature::{ECDSA_P384_SHA384_ASN1_SIGNING, EcdsaKeyPair};
        let pair = pair(7);
        let der_key =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P384_SHA384_ASN1_SIGNING, &pair.ec_pkcs8_der().unwrap()).unwrap();
        for i in 0..64u8 {
            let message = [i; 9];
            let der = der_key.sign(&SystemRandom::new(), &message).unwrap();
            let fixed = ecdsa_der_to_fixed(der.as_ref()).unwrap();
            pair.public().ec().verify(&message, &fixed).unwrap();
        }
        let der = der_key.sign(&SystemRandom::new(), b"m").unwrap();
        let der = der.as_ref();
        // Bytes after it, a part cut off, another tag.
        assert!(ecdsa_der_to_fixed(&[der, &[0]].concat()).is_err());
        assert!(ecdsa_der_to_fixed(&der[..der.len() - 1]).is_err());
        let mut other = der.to_vec();
        other[0] = 0x31;
        assert!(ecdsa_der_to_fixed(&other).is_err());
        // A negative number, a needless zero, zero length, a number too long.
        assert!(ecdsa_der_to_fixed(&[0x30, 0x06, 0x02, 0x01, 0x80, 0x02, 0x01, 0x01]).is_err());
        assert!(ecdsa_der_to_fixed(&[0x30, 0x07, 0x02, 0x02, 0x00, 0x01, 0x02, 0x01, 0x01]).is_err());
        assert!(ecdsa_der_to_fixed(&[0x30, 0x05, 0x02, 0x00, 0x02, 0x01, 0x01]).is_err());
        let mut long = vec![0x30, 0x37, 0x02, 0x31, 0x01];
        long.extend([0x11; 48]);
        long.extend([0x02, 0x02, 0x00, 0x80]);
        assert_eq!(long.len(), 0x37 + 2);
        assert!(ecdsa_der_to_fixed(&long).is_err());
        // Small numbers are padded: r = 1, s = 0x80.
        let fixed = ecdsa_der_to_fixed(&[0x30, 0x07, 0x02, 0x01, 0x01, 0x02, 0x02, 0x00, 0x80]).unwrap();
        assert_eq!(fixed[47], 1);
        assert_eq!(fixed[95], 0x80);
        assert!(fixed[..47].iter().all(|b| *b == 0));
    }

    #[test]
    fn service_keys_of_both_levels() {
        let key = MlSigningKey::from_seed(MlDsa::Dsa87, &[5; 32]).unwrap();
        let signature = key.sign(b"m").unwrap();
        assert_eq!(signature.len(), 4627);
        assert_eq!(key.public().as_bytes().len(), 2592);
        key.public().verify(b"m", &signature).unwrap();
        let pkcs8 = key.to_pkcs8_der().unwrap();
        let again = MlSigningKey::from_pkcs8_der(MlDsa::Dsa87, &pkcs8).unwrap();
        assert_eq!(again.public(), key.public());
        assert_eq!(MlDsa::Dsa65.name(), "ML-DSA-65");
        assert_eq!(MlDsa::Dsa87.name(), "ML-DSA-87");
        let ec = EcSigningKey::generate().unwrap();
        let again = EcSigningKey::from_pkcs8_der(&ec.to_pkcs8_der().unwrap()).unwrap();
        assert_eq!(again.public(), ec.public());
        // A scalar of nothing but zeros is no key.
        assert!(EcSigningKey::from_scalar(&[0; EC_SCALAR_LEN]).is_err());
    }
}
