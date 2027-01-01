//! The ciphers and hashes TP-Link's local protocols use: the XOR "autokey"
//! cipher of Kasa's legacy protocol (initial key 171), AES-128-CBC with
//! PKCS#7 padding (KLAP and Tapo's secure passthrough), SHA-256, SHA-1 and
//! MD5 (KLAP's account hashes), and CRC-32 (the discovery probe on port
//! 20002).

use aes::Aes128;
use aes::cipher::{BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use md5::Md5;
use sha1::Sha1;
use sha2::{Digest, Sha256};

/// The legacy protocol's first key.
const XOR_KEY: u8 = 171;

/// The XOR autokey cipher: each byte is XORed with the previous encrypted
/// byte, the first with 171. Used as it is for the UDP discovery.
pub fn xor_encrypt(plain: &[u8]) -> Vec<u8> {
    let mut key = XOR_KEY;
    plain
        .iter()
        .map(|b| {
            key ^= b;
            key
        })
        .collect()
}

pub fn xor_decrypt(data: &[u8]) -> Vec<u8> {
    let mut key = XOR_KEY;
    data.iter()
        .map(|&c| {
            let b = key ^ c;
            key = c;
            b
        })
        .collect()
}

/// A message on TCP port 9999: its length (4 bytes, big-endian), then the
/// message in the XOR cipher.
pub fn frame(plain: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(plain.len() + 4);
    out.extend((plain.len() as u32).to_be_bytes());
    out.extend(xor_encrypt(plain));
    out
}

fn aes(key: &[u8; 16]) -> Aes128 {
    Aes128::new(&(*key).into())
}

/// AES-128-CBC with PKCS#7 padding: always at least one byte of padding.
pub fn cbc_encrypt(key: &[u8; 16], iv: &[u8; 16], data: &[u8]) -> Vec<u8> {
    let c = aes(key);
    let pad = 16 - data.len() % 16;
    let mut out = Vec::with_capacity(data.len() + pad);
    out.extend_from_slice(data);
    out.extend(std::iter::repeat_n(pad as u8, pad));
    let mut prev = *iv;
    for block in out.as_chunks_mut::<16>().0 {
        for (b, p) in block.iter_mut().zip(prev) {
            *b ^= p;
        }
        c.encrypt_block(block.into());
        prev = *block;
    }
    out
}

/// Decrypts AES-128-CBC and removes the PKCS#7 padding, which is checked.
pub fn cbc_decrypt(key: &[u8; 16], iv: &[u8; 16], data: &[u8]) -> Result<Vec<u8>, &'static str> {
    if data.is_empty() || !data.len().is_multiple_of(16) {
        return Err("the encrypted part is not whole blocks");
    }
    let c = aes(key);
    let mut out = data.to_vec();
    let mut prev = *iv;
    for block in out.as_chunks_mut::<16>().0 {
        let this = *block;
        c.decrypt_block(block.into());
        for (b, p) in block.iter_mut().zip(prev) {
            *b ^= p;
        }
        prev = this;
    }
    let pad = *out.last().unwrap_or(&0) as usize;
    if pad == 0 || pad > 16 || pad > out.len() || out[out.len() - pad..].iter().any(|b| *b as usize != pad) {
        return Err("the padding is wrong: the session's key is not the device's");
    }
    out.truncate(out.len() - pad);
    Ok(out)
}

/// SHA-256 of the parts one after another.
pub fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().into()
}

pub fn sha1(data: &[u8]) -> [u8; 20] {
    Sha1::digest(data).into()
}

pub fn md5(data: &[u8]) -> [u8; 16] {
    Md5::digest(data).into()
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// CRC-32 (IEEE 802.3), as zlib computes it.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// Random bytes from the operating system.
pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    if homesm_base::ids::fill(&mut b).is_err() {
        // Never expected; seeds must still differ between handshakes.
        let t = homesm_base::time::now_ms().to_le_bytes();
        for (i, x) in b.iter_mut().enumerate() {
            *x = t[i % 8] ^ (i as u8).wrapping_mul(151);
        }
    }
    b
}

#[cfg(test)]
pub(crate) fn unhex(s: &str) -> Vec<u8> {
    let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_legacy_cipher_is_the_autokey_one() {
        // `{"system":{"get_sysinfo":{}}}`: '{' 0x7b XOR 171 is 0xd0, then
        // each byte XOR the encrypted one before it.
        let plain = br#"{"system":{"get_sysinfo":{}}}"#;
        let enc = xor_encrypt(plain);
        assert_eq!(
            hex(&enc),
            "d0f281f88bff9af7d5ef94b6d1b4c09fec95e68fe187e8caf08bf68bf6"
        );
        assert_eq!(xor_decrypt(&enc), plain.to_vec());
        let f = frame(plain);
        assert_eq!(&f[..4], &[0, 0, 0, 29]);
        assert_eq!(&f[4..], &enc[..]);
    }

    #[test]
    fn cbc_is_sp_800_38a() {
        // NIST SP 800-38A, F.2.1 CBC-AES128.Encrypt, the first two blocks.
        let key: [u8; 16] = unhex("2b7e151628aed2a6abf7158809cf4f3c").try_into().unwrap();
        let iv: [u8; 16] = unhex("000102030405060708090a0b0c0d0e0f").try_into().unwrap();
        let plain = unhex("6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e51");
        let enc = cbc_encrypt(&key, &iv, &plain);
        assert_eq!(
            hex(&enc[..32]),
            "7649abac8119b246cee98e9b12e9197d5086cb9b507219ee95db113a917678b2"
        );
        assert_eq!(enc.len(), 48, "a whole block of padding");
        assert_eq!(cbc_decrypt(&key, &iv, &enc).unwrap(), plain);
        // Short input: one block, padded.
        let enc = cbc_encrypt(&key, &iv, b"hello");
        assert_eq!(hex(&enc), "d8666ea8aad65cc08354b4bc43d4ff56");
        assert_eq!(cbc_decrypt(&key, &iv, &enc).unwrap(), b"hello");
        assert!(cbc_decrypt(&key, &iv, &enc[..15]).is_err());
        let other = [7u8; 16];
        assert!(cbc_decrypt(&other, &iv, &enc).is_err());
    }

    #[test]
    fn crc_is_zlibs() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }
}
