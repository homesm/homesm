//! The ciphers and checks Tuya uses: AES-128 in ECB mode with PKCS#7
//! padding (the local protocol 3.3 and 3.4), AES-128-GCM (3.5, the cloud's
//! request bodies), HMAC-SHA256 (3.4's frames, the session handshake, the
//! cloud's signatures), MD5 (the cloud's signature key) and CRC-32 (3.3's
//! frames).

use aes::Aes128;
use aes::cipher::{BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use aws_lc_rs::aead::{AES_128_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use aws_lc_rs::hmac;
use md5::{Digest, Md5};

/// A 16-byte AES key.
pub type Key = [u8; 16];

fn cipher(key: &Key) -> Aes128 {
    Aes128::new(&(*key).into())
}

/// AES-128 ECB with PKCS#7 padding: always at least one byte of padding.
pub fn ecb_encrypt(key: &Key, data: &[u8]) -> Vec<u8> {
    let c = cipher(key);
    let pad = 16 - data.len() % 16;
    let mut out = Vec::with_capacity(data.len() + pad);
    out.extend_from_slice(data);
    out.extend(std::iter::repeat_n(pad as u8, pad));
    for block in out.as_chunks_mut::<16>().0 {
        c.encrypt_block(block.into());
    }
    out
}

/// One block, without padding (3.4's session key).
pub fn ecb_block(key: &Key, block: &[u8; 16]) -> [u8; 16] {
    let mut b = *block;
    cipher(key).encrypt_block((&mut b).into());
    b
}

/// Decrypts AES-128 ECB and removes PKCS#7 padding, which is checked.
pub fn ecb_decrypt(key: &Key, data: &[u8]) -> Result<Vec<u8>, &'static str> {
    if data.is_empty() || !data.len().is_multiple_of(16) {
        return Err("the encrypted part is not whole blocks");
    }
    let c = cipher(key);
    let mut out = data.to_vec();
    for block in out.as_chunks_mut::<16>().0 {
        c.decrypt_block(block.into());
    }
    let pad = *out.last().unwrap_or(&0) as usize;
    if pad == 0 || pad > 16 || pad > out.len() || out[out.len() - pad..].iter().any(|b| *b as usize != pad) {
        return Err("the padding is wrong: the key is not this device's");
    }
    out.truncate(out.len() - pad);
    Ok(out)
}

fn gcm(key: &[u8]) -> Result<LessSafeKey, &'static str> {
    UnboundKey::new(&AES_128_GCM, key)
        .map(LessSafeKey::new)
        .map_err(|_| "the key is not 16 bytes")
}

/// AES-128-GCM: the ciphertext and then the 16-byte tag.
pub fn gcm_seal(key: &[u8], iv: &[u8; 12], aad: &[u8], data: &[u8]) -> Result<Vec<u8>, &'static str> {
    let k = gcm(key)?;
    let mut out = data.to_vec();
    let tag = k
        .seal_in_place_separate_tag(Nonce::assume_unique_for_key(*iv), Aad::from(aad), &mut out)
        .map_err(|_| "the message is too long to encrypt")?;
    out.extend_from_slice(tag.as_ref());
    Ok(out)
}

/// Checks the tag at the end of `data` and decrypts the rest.
pub fn gcm_open(key: &[u8], iv: &[u8; 12], aad: &[u8], data: &[u8]) -> Result<Vec<u8>, &'static str> {
    let k = gcm(key)?;
    let mut buf = data.to_vec();
    let n = k
        .open_in_place(Nonce::assume_unique_for_key(*iv), Aad::from(aad), &mut buf)
        .map_err(|_| "the message's tag does not match: the key is not this one's")?
        .len();
    buf.truncate(n);
    Ok(buf)
}

pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let k = hmac::Key::new(hmac::HMAC_SHA256, key);
    let tag = hmac::sign(&k, data);
    let mut out = [0u8; 32];
    out.copy_from_slice(tag.as_ref());
    out
}

/// Compares in constant time.
pub fn hmac_check(key: &[u8], data: &[u8], tag: &[u8]) -> bool {
    hmac::verify(&hmac::Key::new(hmac::HMAC_SHA256, key), data, tag).is_ok()
}

/// MD5 as lower-case hexadecimal.
pub fn md5_hex(data: &[u8]) -> String {
    hex(&Md5::digest(data))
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
        // Never expected; a nonce must still differ between uses.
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
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap_or(0))
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn aes_is_fips_197() {
        // FIPS-197, appendix C.1 (AES-128).
        let key: Key = unhex("000102030405060708090a0b0c0d0e0f").try_into().unwrap();
        let plain: [u8; 16] = unhex("00112233445566778899aabbccddeeff").try_into().unwrap();
        assert_eq!(hex(&ecb_block(&key, &plain)), "69c4e0d86a7b0430d8cdb78070b4c55a");
        // With padding: a whole block of 16s follows a full block.
        let enc = ecb_encrypt(&key, &plain);
        assert_eq!(enc.len(), 32);
        assert_eq!(hex(&enc[..16]), "69c4e0d86a7b0430d8cdb78070b4c55a");
        assert_eq!(ecb_decrypt(&key, &enc).unwrap(), plain);
        let short = ecb_encrypt(&key, b"{\"dps\":{}}");
        assert_eq!(short.len(), 16);
        assert_eq!(ecb_decrypt(&key, &short).unwrap(), b"{\"dps\":{}}");
        let other: Key = *b"0123456789abcdef";
        assert!(
            ecb_decrypt(&other, &short).is_err(),
            "another key gives bad padding"
        );
        assert!(ecb_decrypt(&key, &short[..15]).is_err());
    }

    #[test]
    fn gcm_is_the_published_test_cases() {
        // The GCM specification (McGrew and Viega), test cases 3 and 4.
        let key = unhex("feffe9928665731c6d6a8f9467308308");
        let iv: [u8; 12] = unhex("cafebabefacedbaddecaf888").try_into().unwrap();
        let p = unhex(
            "d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b391aafd255",
        );
        let c = gcm_seal(&key, &iv, &[], &p).unwrap();
        assert_eq!(
            hex(&c),
            "42831ec2217774244b7221b784d0d49ce3aa212f2c02a4e035c17e2329aca12e21d514b25466931c7d8f6a5aac84aa051ba30b396a0aac973d58e091473f5985\
             4d5c2af327cd64a62cf35abd2ba6fab4"
        );
        assert_eq!(gcm_open(&key, &iv, &[], &c).unwrap(), p);
        let aad = unhex("feedfacedeadbeeffeedfacedeadbeefabaddad2");
        let p4 = &p[..60];
        let c4 = gcm_seal(&key, &iv, &aad, p4).unwrap();
        assert_eq!(
            hex(&c4),
            "42831ec2217774244b7221b784d0d49ce3aa212f2c02a4e035c17e2329aca12e21d514b25466931c7d8f6a5aac84aa051ba30b396a0aac973d58e091\
             5bc94fbc3221a5db94fae95ae7121a47"
        );
        assert_eq!(gcm_open(&key, &iv, &aad, &c4).unwrap(), p4);
        let mut bad = c4.clone();
        bad[0] ^= 1;
        assert!(gcm_open(&key, &iv, &aad, &bad).is_err());
        assert!(gcm_open(&key, &iv, b"other", &c4).is_err());
    }

    #[test]
    fn hmac_md5_and_crc_are_the_published_vectors() {
        // RFC 4231, test case 2.
        let t = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            hex(&t),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        assert!(hmac_check(b"Jefe", b"what do ya want for nothing?", &t));
        assert!(!hmac_check(b"Jeff", b"what do ya want for nothing?", &t));
        // RFC 1321, appendix A.5.
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"message digest"), "f96b697d7cb7938d525a2f31aaf161d0");
        // The well-known key of the devices' broadcasts.
        assert_eq!(hex(&md5(b"yGAdlopoPVldABfn")), "6c1ec8e2bb9bb59ab50b0daf649b410a");
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        let a: [u8; 12] = random();
        let b: [u8; 12] = random();
        assert_ne!(a, b);
    }
}
