//! homesm-noise: the Noise pattern NNpsk0 of the Noise Protocol Framework
//! (revision 34), built from its primitives as the framework defines them:
//! X25519, ChaCha20-Poly1305 with Noise's nonces, and a hash that is a
//! choice ([`Hash`]) with HKDF from its HMAC.
//!
//! - `Noise_NNpsk0_25519_ChaChaPoly_SHA256`: the ESPHome module's encrypted
//!   connection to a device's native API.
//! - `Noise_NNpsk0_25519_ChaChaPoly_SHA512`: the inside layer of the app's
//!   link (docs/contracts/app-link.md, the crate `homesm-link`).
//!
//! The pattern is `-> psk, e` then `<- e, ee`: the initiator proves it knows
//! the pre-shared key in its first message, the responder answers with its
//! own ephemeral key, and both derive the two transport keys. The prologue
//! is the caller's: ESPHome's own, or the app's link's, which binds the
//! handshake to the TLS connection around it.
//!
//! Every key, chaining key and pre-shared key this crate holds is wiped
//! when it is dropped (`zeroize`); X25519's secrets are wiped by
//! `x25519-dalek`'s own `zeroize` feature.

use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{ChaCha20Poly1305, KeyInit, Nonce};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256, Sha512};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroize;

/// The length of a public key and of an authentication tag.
pub const DH_LEN: usize = 32;
pub const TAG_LEN: usize = 16;
/// The longest Noise message (the framework's limit, 65535 bytes).
pub const MAX_MESSAGE: usize = 65_535;
/// The most plaintext one transport message carries.
pub const MAX_PLAINTEXT: usize = MAX_MESSAGE - TAG_LEN;
/// The longest hash output (SHA-512's).
const MAX_HASH: usize = 64;

/// The hash of a protocol, which names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hash {
    /// `Noise_NNpsk0_25519_ChaChaPoly_SHA256` (ESPHome).
    Sha256,
    /// `Noise_NNpsk0_25519_ChaChaPoly_SHA512` (the app's link).
    Sha512,
}

impl Hash {
    /// The protocol's full name, which the handshake hash starts from.
    pub fn protocol_name(self) -> &'static [u8] {
        match self {
            Hash::Sha256 => b"Noise_NNpsk0_25519_ChaChaPoly_SHA256",
            Hash::Sha512 => b"Noise_NNpsk0_25519_ChaChaPoly_SHA512",
        }
    }

    /// HASHLEN: 32 or 64 bytes.
    pub fn output_len(self) -> usize {
        match self {
            Hash::Sha256 => 32,
            Hash::Sha512 => 64,
        }
    }

    fn digest(self, parts: &[&[u8]]) -> Out {
        let mut out = Out::new(self.output_len());
        match self {
            Hash::Sha256 => {
                let mut h = Sha256::new();
                for p in parts {
                    h.update(p);
                }
                out.b[..32].copy_from_slice(h.finalize().as_slice());
            }
            Hash::Sha512 => {
                let mut h = Sha512::new();
                for p in parts {
                    h.update(p);
                }
                out.b[..64].copy_from_slice(h.finalize().as_slice());
            }
        }
        out
    }

    fn hmac(self, key: &[u8], parts: &[&[u8]]) -> Result<Out, NoiseError> {
        let mut out = Out::new(self.output_len());
        match self {
            Hash::Sha256 => {
                let mut m = <Hmac<Sha256> as KeyInit>::new_from_slice(key).map_err(|_| NoiseError::Key)?;
                for p in parts {
                    m.update(p);
                }
                out.b[..32].copy_from_slice(m.finalize().into_bytes().as_slice());
            }
            Hash::Sha512 => {
                let mut m = <Hmac<Sha512> as KeyInit>::new_from_slice(key).map_err(|_| NoiseError::Key)?;
                for p in parts {
                    m.update(p);
                }
                out.b[..64].copy_from_slice(m.finalize().into_bytes().as_slice());
            }
        }
        Ok(out)
    }

    /// Noise's HKDF: `n` outputs of HASHLEN bytes (2 or 3).
    fn hkdf<const N: usize>(self, ck: &Out, ikm: &[u8]) -> Result<[Out; N], NoiseError> {
        let temp = self.hmac(ck.as_slice(), &[ikm])?;
        let mut outs = [Out::new(self.output_len()); N];
        let mut previous: Option<Out> = None;
        for (i, out) in outs.iter_mut().enumerate() {
            let counter = [u8::try_from(i + 1).map_err(|_| NoiseError::Key)?];
            *out = match &previous {
                None => self.hmac(temp.as_slice(), &[&counter])?,
                Some(p) => self.hmac(temp.as_slice(), &[p.as_slice(), &counter])?,
            };
            previous = Some(*out);
        }
        if let Some(mut p) = previous {
            p.zeroize();
        }
        let mut temp = temp;
        temp.zeroize();
        Ok(outs)
    }
}

/// A hash output: HASHLEN bytes of a buffer for the longest.
#[derive(Clone, Copy)]
struct Out {
    b: [u8; MAX_HASH],
    n: usize,
}

impl Out {
    fn new(n: usize) -> Out {
        Out { b: [0; MAX_HASH], n }
    }
    fn as_slice(&self) -> &[u8] {
        &self.b[..self.n]
    }
    /// The first 32 bytes, as a cipher key (Noise truncates a 64-byte output).
    fn key(&self) -> [u8; 32] {
        let mut k = [0u8; 32];
        k.copy_from_slice(&self.b[..32]);
        k
    }
}

impl Zeroize for Out {
    fn zeroize(&mut self) {
        self.b.zeroize();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoiseError {
    /// A message failed its authentication: another key, another prologue,
    /// or tampering.
    Decrypt,
    /// A message is shorter than the pattern needs.
    Short,
    /// A message is longer than Noise allows ([`MAX_MESSAGE`]).
    Long,
    /// Too many messages for one key (2^64 - 1).
    Exhausted,
    /// The primitives refused a key (does not happen with 32-byte keys).
    Key,
}

impl std::fmt::Display for NoiseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NoiseError::Decrypt => write!(f, "a message failed its authentication"),
            NoiseError::Short => write!(f, "a handshake message is too short"),
            NoiseError::Long => write!(f, "a message is longer than Noise allows"),
            NoiseError::Exhausted => write!(f, "the session used up its nonces"),
            NoiseError::Key => write!(f, "a key was refused"),
        }
    }
}

impl std::error::Error for NoiseError {}

/// A key and its message counter.
pub struct CipherState {
    k: Option<[u8; 32]>,
    n: u64,
}

impl CipherState {
    fn empty() -> Self {
        CipherState { k: None, n: 0 }
    }
    fn with_key(k: [u8; 32]) -> Self {
        CipherState { k: Some(k), n: 0 }
    }

    /// Noise's nonce: four zero bytes and the counter, little-endian.
    fn nonce(&self) -> Nonce {
        let mut n = [0u8; 12];
        n[4..].copy_from_slice(&self.n.to_le_bytes());
        Nonce::from(n)
    }

    fn cipher(k: &[u8; 32]) -> Result<ChaCha20Poly1305, NoiseError> {
        ChaCha20Poly1305::new_from_slice(k).map_err(|_| NoiseError::Key)
    }

    pub fn encrypt_with_ad(&mut self, ad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, NoiseError> {
        let Some(k) = &self.k else {
            return Ok(plaintext.to_vec());
        };
        if plaintext.len() > MAX_PLAINTEXT {
            return Err(NoiseError::Long);
        }
        if self.n == u64::MAX {
            return Err(NoiseError::Exhausted);
        }
        let out = Self::cipher(k)?
            .encrypt(
                &self.nonce(),
                Payload {
                    msg: plaintext,
                    aad: ad,
                },
            )
            .map_err(|_| NoiseError::Key)?;
        self.n += 1;
        Ok(out)
    }

    pub fn decrypt_with_ad(&mut self, ad: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>, NoiseError> {
        let Some(k) = &self.k else {
            return Ok(ciphertext.to_vec());
        };
        if ciphertext.len() > MAX_MESSAGE {
            return Err(NoiseError::Long);
        }
        if self.n == u64::MAX {
            return Err(NoiseError::Exhausted);
        }
        let out = Self::cipher(k)?
            .decrypt(
                &self.nonce(),
                Payload {
                    msg: ciphertext,
                    aad: ad,
                },
            )
            .map_err(|_| NoiseError::Decrypt)?;
        self.n += 1;
        Ok(out)
    }
}

impl Drop for CipherState {
    fn drop(&mut self) {
        if let Some(k) = self.k.as_mut() {
            k.zeroize();
        }
    }
}

/// The chaining key, the handshake hash and the current cipher.
struct Symmetric {
    hash: Hash,
    ck: Out,
    h: Out,
    cs: CipherState,
}

impl Symmetric {
    fn new(hash: Hash, prologue: &[u8]) -> Self {
        // A name no longer than the hash is padded with zeros, a longer one
        // is hashed (Noise, 5.2).
        let name = hash.protocol_name();
        let h = if name.len() <= hash.output_len() {
            let mut h = Out::new(hash.output_len());
            h.b[..name.len()].copy_from_slice(name);
            h
        } else {
            hash.digest(&[name])
        };
        let mut s = Symmetric {
            hash,
            ck: h,
            h,
            cs: CipherState::empty(),
        };
        s.mix_hash(prologue);
        s
    }
    fn mix_hash(&mut self, data: &[u8]) {
        self.h = self.hash.digest(&[self.h.as_slice(), data]);
    }
    fn mix_key(&mut self, ikm: &[u8]) -> Result<(), NoiseError> {
        let [ck, mut k] = self.hash.hkdf::<2>(&self.ck, ikm)?;
        self.ck = ck;
        self.cs = CipherState::with_key(k.key());
        k.zeroize();
        Ok(())
    }
    fn mix_key_and_hash(&mut self, ikm: &[u8]) -> Result<(), NoiseError> {
        let [ck, h, mut k] = self.hash.hkdf::<3>(&self.ck, ikm)?;
        self.ck = ck;
        self.mix_hash(h.as_slice());
        self.cs = CipherState::with_key(k.key());
        k.zeroize();
        Ok(())
    }
    fn encrypt_and_hash(&mut self, plaintext: &[u8]) -> Result<Vec<u8>, NoiseError> {
        let h = self.h;
        let c = self.cs.encrypt_with_ad(h.as_slice(), plaintext)?;
        self.mix_hash(&c);
        Ok(c)
    }
    fn decrypt_and_hash(&mut self, ciphertext: &[u8]) -> Result<Vec<u8>, NoiseError> {
        let h = self.h;
        let p = self.cs.decrypt_with_ad(h.as_slice(), ciphertext)?;
        self.mix_hash(ciphertext);
        Ok(p)
    }
    /// The two transport keys: initiator to responder, and back.
    fn split(&self) -> Result<(CipherState, CipherState), NoiseError> {
        let [mut k1, mut k2] = self.hash.hkdf::<2>(&self.ck, &[])?;
        let pair = (CipherState::with_key(k1.key()), CipherState::with_key(k2.key()));
        k1.zeroize();
        k2.zeroize();
        Ok(pair)
    }
}

impl Drop for Symmetric {
    fn drop(&mut self) {
        self.ck.zeroize();
    }
}

/// The keys of an established session.
pub struct Transport {
    pub send: CipherState,
    pub recv: CipherState,
    /// The handshake hash, the same on both sides.
    hash: Vec<u8>,
}

impl Transport {
    pub fn encrypt(&mut self, plaintext: &[u8]) -> Result<Vec<u8>, NoiseError> {
        self.send.encrypt_with_ad(&[], plaintext)
    }
    pub fn decrypt(&mut self, ciphertext: &[u8]) -> Result<Vec<u8>, NoiseError> {
        self.recv.decrypt_with_ad(&[], ciphertext)
    }
    /// The handshake hash (Noise's `h` after the handshake): the same on
    /// both sides of one session.
    pub fn handshake_hash(&self) -> &[u8] {
        &self.hash
    }
}

/// The initiator's side of the handshake.
pub struct Initiator {
    sym: Symmetric,
    psk: [u8; 32],
    e: StaticSecret,
}

impl Initiator {
    /// `ephemeral` comes from the OS's random source; tests give a fixed one.
    pub fn new(hash: Hash, psk: &[u8; 32], prologue: &[u8], ephemeral: [u8; 32]) -> Self {
        let mut ephemeral = ephemeral;
        let e = StaticSecret::from(ephemeral);
        ephemeral.zeroize();
        Initiator {
            sym: Symmetric::new(hash, prologue),
            psk: *psk,
            e,
        }
    }

    /// The first message: `psk, e`, then the payload.
    pub fn write_message(&mut self, payload: &[u8]) -> Result<Vec<u8>, NoiseError> {
        self.sym.mix_key_and_hash(&self.psk)?;
        let e = PublicKey::from(&self.e);
        let mut out = e.as_bytes().to_vec();
        self.sym.mix_hash(e.as_bytes());
        // In a handshake with a pre-shared key, `e` also mixes the key.
        self.sym.mix_key(e.as_bytes())?;
        out.extend(self.sym.encrypt_and_hash(payload)?);
        Ok(out)
    }

    /// The responder's answer: `e, ee`, then its payload. Gives the payload
    /// and the session's keys.
    pub fn read_message(mut self, msg: &[u8]) -> Result<(Vec<u8>, Transport), NoiseError> {
        if msg.len() < DH_LEN + TAG_LEN {
            return Err(NoiseError::Short);
        }
        if msg.len() > MAX_MESSAGE {
            return Err(NoiseError::Long);
        }
        let mut re = [0u8; DH_LEN];
        re.copy_from_slice(&msg[..DH_LEN]);
        self.sym.mix_hash(&re);
        self.sym.mix_key(&re)?;
        let shared = self.e.diffie_hellman(&PublicKey::from(re));
        self.sym.mix_key(shared.as_bytes())?;
        let payload = self.sym.decrypt_and_hash(&msg[DH_LEN..])?;
        let (send, recv) = self.sym.split()?;
        Ok((
            payload,
            Transport {
                send,
                recv,
                hash: self.sym.h.as_slice().to_vec(),
            },
        ))
    }
}

impl Drop for Initiator {
    fn drop(&mut self) {
        self.psk.zeroize();
    }
}

/// The responder's side of the handshake.
pub struct Responder {
    sym: Symmetric,
    psk: [u8; 32],
    e: StaticSecret,
    re: [u8; 32],
}

impl Responder {
    /// `ephemeral` comes from the OS's random source; tests give a fixed one.
    pub fn new(hash: Hash, psk: &[u8; 32], prologue: &[u8], ephemeral: [u8; 32]) -> Self {
        let mut ephemeral = ephemeral;
        let e = StaticSecret::from(ephemeral);
        ephemeral.zeroize();
        Responder {
            sym: Symmetric::new(hash, prologue),
            psk: *psk,
            e,
            re: [0; 32],
        }
    }

    /// Reads the initiator's first message; gives its payload.
    pub fn read_message(&mut self, msg: &[u8]) -> Result<Vec<u8>, NoiseError> {
        if msg.len() < DH_LEN + TAG_LEN {
            return Err(NoiseError::Short);
        }
        if msg.len() > MAX_MESSAGE {
            return Err(NoiseError::Long);
        }
        self.sym.mix_key_and_hash(&self.psk)?;
        self.re.copy_from_slice(&msg[..DH_LEN]);
        let re = self.re;
        self.sym.mix_hash(&re);
        self.sym.mix_key(&re)?;
        self.sym.decrypt_and_hash(&msg[DH_LEN..])
    }

    /// The answer, and the session's keys from the responder's side.
    pub fn write_message(mut self, payload: &[u8]) -> Result<(Vec<u8>, Transport), NoiseError> {
        let e = PublicKey::from(&self.e);
        let mut out = e.as_bytes().to_vec();
        self.sym.mix_hash(e.as_bytes());
        self.sym.mix_key(e.as_bytes())?;
        let shared = self.e.diffie_hellman(&PublicKey::from(self.re));
        self.sym.mix_key(shared.as_bytes())?;
        out.extend(self.sym.encrypt_and_hash(payload)?);
        let (c1, c2) = self.sym.split()?;
        Ok((
            out,
            Transport {
                send: c2,
                recv: c1,
                hash: self.sym.h.as_slice().to_vec(),
            },
        ))
    }
}

impl Drop for Responder {
    fn drop(&mut self) {
        self.psk.zeroize();
    }
}

#[cfg(test)]
mod tests;
