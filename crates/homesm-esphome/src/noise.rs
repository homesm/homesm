//! The encrypted transport of ESPHome's native API:
//! `Noise_NNpsk0_25519_ChaChaPoly_SHA256`, from the crate `homesm-noise`
//! (the pattern `-> psk, e` then `<- e, ee`, with SHA-256), with ESPHome's
//! own prologue and framing (conn.rs).
//!
//! ESPHome's prologue is `NoiseAPIInit` followed by the length (two bytes)
//! and the contents of the client's hello frame, which is empty.

#[cfg(any(test, feature = "fake"))]
pub use homesm_noise::Responder;
pub use homesm_noise::{Initiator, NoiseError, Transport};

/// ESPHome's protocol: Noise NNpsk0 with SHA-256.
pub const HASH: homesm_noise::Hash = homesm_noise::Hash::Sha256;
pub const PROLOGUE: &[u8] = b"NoiseAPIInit\x00\x00";
