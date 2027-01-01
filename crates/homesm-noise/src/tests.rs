#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn key32(s: &str) -> [u8; 32] {
    let mut k = [0u8; 32];
    k.copy_from_slice(&hex(s));
    k
}

/// A vector of the cacophony set, as the `snow` crate ships it
/// (`tests/vectors/cacophony.txt`): fixed ephemeral keys, a prologue, one
/// pre-shared key and a payload in every message.
struct Vector {
    hash: Hash,
    handshake_hash: &'static str,
    /// Payload and ciphertext of each message, in order.
    messages: [(&'static str, &'static str); 6],
}

const PROLOGUE: &str = "4a6f686e2047616c74";
const PSK: &str = "54686973206973206d7920417573747269616e20706572737065637469766521";
const INIT_E: &str = "893e28b9dc6ca8d611ab664754b8ceb7bac5117349a4439a6b0569da977c464a";
const RESP_E: &str = "bbdb4cdbd309f1a1f2e1456967fe288cadd6f712d65dc7b7793d5e63da6b375b";

/// `Noise_NNpsk0_25519_ChaChaPoly_SHA256`.
const SHA256: Vector = Vector {
    hash: Hash::Sha256,
    handshake_hash: "f4d03dc34495c95729ea6de9e1b59004b59733102488b3e24bc441e0be208eaf",
    messages: [
        (
            "4c756477696720766f6e204d69736573",
            "ca35def5ae56cec33dc2036731ab14896bc4c75dbb07a61f879f8e3afa4c794479b962b8aff8485742ac32f905ba45369e2465fb59e138a93d67a0d1266b6a54",
        ),
        (
            "4d757272617920526f746862617264",
            "95ebc60d2b1fa672c1f46a8aa265ef51bfe38e7ccb39ec5be34069f144808843d6062704d5a9c422a8e834423f8c1feada7e8d0d910a1a2cd030fb584221e3",
        ),
        (
            "462e20412e20486179656b",
            "e632c3763d7669067383433197a3baddf146e9e70ad4b4e9e59e0f",
        ),
        (
            "4361726c204d656e676572",
            "64c6bee32ea91c8474bb4c21d7a700109ad45af77b29764ba5eb1e",
        ),
        (
            "4a65616e2d426170746973746520536179",
            "e2fa0bed0603b62d3ccac2ecabbf3fe33f3e86514909b323361626266cb2471cc8",
        ),
        (
            "457567656e2042f6686d20766f6e2042617765726b",
            "0c01dc9cec1fe4ddd692e8dd32188aa351088dc91183639a53b57aa4692b5ebdef8b8ca111",
        ),
    ],
};

/// `Noise_NNpsk0_25519_ChaChaPoly_SHA512`.
const SHA512: Vector = Vector {
    hash: Hash::Sha512,
    handshake_hash: "20747c2d6e39075ff1d468a0cc43a29f59217d41032e093341739713acf575f27fa3d47c4960cae660f07de84ac450429d9db318cd49fb2fe1625933f298828c",
    messages: [
        (
            "4c756477696720766f6e204d69736573",
            "ca35def5ae56cec33dc2036731ab14896bc4c75dbb07a61f879f8e3afa4c7944d6950b5145b4067a58a0692dc0f114b368c3769275d30efc88c48aeaa82a91b2",
        ),
        (
            "4d757272617920526f746862617264",
            "95ebc60d2b1fa672c1f46a8aa265ef51bfe38e7ccb39ec5be34069f144808843270979b50a80b94def87f09f53e0407dcfdbcf99daa2ff53ae7cf8b356ec1e",
        ),
        (
            "462e20412e20486179656b",
            "ee068282e99e581b2cc395353e40df23a62b4d3f171e51be36f9be",
        ),
        (
            "4361726c204d656e676572",
            "9de46567c24635ad9a0c74742340b850e4f347ee5784c79115e36f",
        ),
        (
            "4a65616e2d426170746973746520536179",
            "7ac5e36fb474838f58adb69bc00b1c5297033f429d819636fcbbd66a9c2cfdef29",
        ),
        (
            "457567656e2042f6686d20766f6e2042617765726b",
            "760415b528bc3ae7638ae2e999b30db6bb200dd4b437a53b44bbe64994d27b54731066bfa4",
        ),
    ],
};

fn known_answer(v: &Vector) {
    let prologue = hex(PROLOGUE);
    let psk = key32(PSK);
    let mut init = Initiator::new(v.hash, &psk, &prologue, key32(INIT_E));
    let mut resp = Responder::new(v.hash, &psk, &prologue, key32(RESP_E));
    let m = &v.messages;
    let m1 = init.write_message(&hex(m[0].0)).unwrap();
    assert_eq!(m1, hex(m[0].1), "message 1");
    assert_eq!(resp.read_message(&m1).unwrap(), hex(m[0].0));
    let (m2, mut rt) = resp.write_message(&hex(m[1].0)).unwrap();
    assert_eq!(m2, hex(m[1].1), "message 2");
    let (p2, mut it) = init.read_message(&m2).unwrap();
    assert_eq!(p2, hex(m[1].0));
    let hash = hex(v.handshake_hash);
    assert_eq!(it.handshake_hash(), hash, "handshake hash");
    assert_eq!(rt.handshake_hash(), hash);
    // Transport messages alternate: initiator, responder, initiator...
    for (i, (payload, cipher)) in m[2..].iter().enumerate() {
        let (from, to) = if i % 2 == 0 {
            (&mut it, &mut rt)
        } else {
            (&mut rt, &mut it)
        };
        let c = from.encrypt(&hex(payload)).unwrap();
        assert_eq!(c, hex(cipher), "message {}", i + 3);
        assert_eq!(to.decrypt(&c).unwrap(), hex(payload));
    }
}

/// The published vector of the ESPHome protocol, unchanged from the
/// module's own test.
#[test]
fn known_answer_vector_sha256() {
    known_answer(&SHA256);
}

/// The published vector of the app's link's protocol.
#[test]
fn known_answer_vector_sha512() {
    known_answer(&SHA512);
}

#[test]
fn the_two_hashes_name_their_protocols() {
    assert_eq!(
        Hash::Sha256.protocol_name(),
        b"Noise_NNpsk0_25519_ChaChaPoly_SHA256"
    );
    assert_eq!(
        Hash::Sha512.protocol_name(),
        b"Noise_NNpsk0_25519_ChaChaPoly_SHA512"
    );
    assert_eq!(Hash::Sha256.output_len(), 32);
    assert_eq!(Hash::Sha512.output_len(), 64);
}

fn pair(
    hash: Hash,
    ipsk: [u8; 32],
    rpsk: [u8; 32],
    ip: &[u8],
    rp: &[u8],
) -> Result<(Transport, Transport), NoiseError> {
    let mut init = Initiator::new(hash, &ipsk, ip, [7; 32]);
    let mut resp = Responder::new(hash, &rpsk, rp, [9; 32]);
    let m1 = init.write_message(&[])?;
    resp.read_message(&m1)?;
    let (m2, rt) = resp.write_message(&[])?;
    let (_, it) = init.read_message(&m2)?;
    Ok((it, rt))
}

#[test]
fn a_wrong_key_fails_the_first_message() {
    for hash in [Hash::Sha256, Hash::Sha512] {
        let mut init = Initiator::new(hash, &[1; 32], b"p", [7; 32]);
        let mut resp = Responder::new(hash, &[2; 32], b"p", [9; 32]);
        let m1 = init.write_message(&[]).unwrap();
        assert_eq!(m1.len(), DH_LEN + TAG_LEN);
        assert_eq!(resp.read_message(&m1), Err(NoiseError::Decrypt));
    }
}

#[test]
fn another_prologue_fails_the_first_message() {
    for hash in [Hash::Sha256, Hash::Sha512] {
        assert!(pair(hash, [1; 32], [1; 32], b"one", b"one").is_ok());
        assert_eq!(
            pair(hash, [1; 32], [1; 32], b"one", b"two").err(),
            Some(NoiseError::Decrypt)
        );
    }
}

#[test]
fn a_tampered_answer_fails() {
    for hash in [Hash::Sha256, Hash::Sha512] {
        let mut init = Initiator::new(hash, &[1; 32], b"p", [7; 32]);
        let mut resp = Responder::new(hash, &[1; 32], b"p", [9; 32]);
        let m1 = init.write_message(&[]).unwrap();
        resp.read_message(&m1).unwrap();
        let (mut m2, _) = resp.write_message(&[]).unwrap();
        m2[40] ^= 1;
        assert!(matches!(init.read_message(&m2), Err(NoiseError::Decrypt)));
        assert!(matches!(
            Initiator::new(hash, &[1; 32], b"p", [7; 32]).read_message(&[0; 10]),
            Err(NoiseError::Short)
        ));
    }
}

#[test]
fn transport_counts_nonces_and_refuses_replays() {
    for hash in [Hash::Sha256, Hash::Sha512] {
        let (mut it, mut rt) = pair(hash, [3; 32], [3; 32], b"p", b"p").unwrap();
        let a = it.encrypt(b"one").unwrap();
        let b = it.encrypt(b"one").unwrap();
        assert_ne!(a, b, "each message has its own nonce");
        assert_eq!(rt.decrypt(&a).unwrap(), b"one");
        assert_eq!(rt.decrypt(&b).unwrap(), b"one");
        assert_eq!(rt.decrypt(&a), Err(NoiseError::Decrypt), "a replay");
    }
}

#[test]
fn a_message_longer_than_noise_allows_is_refused() {
    let (mut it, mut rt) = pair(Hash::Sha512, [3; 32], [3; 32], b"p", b"p").unwrap();
    assert_eq!(it.encrypt(&vec![0; MAX_PLAINTEXT + 1]), Err(NoiseError::Long));
    let full = it.encrypt(&vec![0; MAX_PLAINTEXT]).unwrap();
    assert_eq!(full.len(), MAX_MESSAGE);
    assert_eq!(rt.decrypt(&full).unwrap().len(), MAX_PLAINTEXT);
    assert_eq!(rt.decrypt(&vec![0; MAX_MESSAGE + 1]), Err(NoiseError::Long));
}

// ------------------------------------------------------------ against snow

fn random32() -> [u8; 32] {
    // The keys differ in each run: the interplay is tested, not one fixed exchange.
    let mut k = [0u8; 32];
    getrandom::fill(&mut k).unwrap();
    k
}

fn snow_builder<'a>(hash: Hash, psk: &'a [u8; 32], prologue: &'a [u8]) -> snow::Builder<'a> {
    let name = std::str::from_utf8(hash.protocol_name()).unwrap();
    snow::Builder::new(name.parse().unwrap())
        .psk(0, psk)
        .unwrap()
        .prologue(prologue)
        .unwrap()
}

/// This crate's initiator against snow's responder, then the other way
/// round, with transport messages both ways.
#[test]
fn both_roles_against_snow() {
    for hash in [Hash::Sha256, Hash::Sha512] {
        let psk = random32();
        let prologue = b"homesm-link-v1\nthe exporter value".to_vec();
        let mut buf = vec![0u8; MAX_MESSAGE];

        // Ours initiates, snow answers.
        let mut ours = Initiator::new(hash, &psk, &prologue, random32());
        let mut theirs = snow_builder(hash, &psk, &prologue).build_responder().unwrap();
        let m1 = ours.write_message(&[]).unwrap();
        theirs.read_message(&m1, &mut buf).unwrap();
        let n = theirs.write_message(b"answer", &mut buf).unwrap();
        let (payload, mut ot) = ours.read_message(&buf[..n]).unwrap();
        assert_eq!(payload, b"answer");
        assert_eq!(ot.handshake_hash(), theirs.get_handshake_hash());
        let mut tt = theirs.into_transport_mode().unwrap();
        let c = ot.encrypt(b"GET / HTTP/1.1").unwrap();
        let n = tt.read_message(&c, &mut buf).unwrap();
        assert_eq!(&buf[..n], b"GET / HTTP/1.1");
        let n = tt.write_message(b"HTTP/1.1 200 OK", &mut buf).unwrap();
        assert_eq!(ot.decrypt(&buf[..n]).unwrap(), b"HTTP/1.1 200 OK");

        // Snow initiates, ours answers.
        let mut theirs = snow_builder(hash, &psk, &prologue).build_initiator().unwrap();
        let mut ours = Responder::new(hash, &psk, &prologue, random32());
        let n = theirs.write_message(&[], &mut buf).unwrap();
        assert_eq!(ours.read_message(&buf[..n]).unwrap(), b"");
        let (m2, mut ot) = ours.write_message(&[]).unwrap();
        theirs.read_message(&m2, &mut buf).unwrap();
        assert_eq!(ot.handshake_hash(), theirs.get_handshake_hash());
        let mut tt = theirs.into_transport_mode().unwrap();
        let n = tt.write_message(b"request", &mut buf).unwrap();
        assert_eq!(ot.decrypt(&buf[..n]).unwrap(), b"request");
        let c = ot.encrypt(b"answer").unwrap();
        let n = tt.read_message(&c, &mut buf).unwrap();
        assert_eq!(&buf[..n], b"answer");

        // Snow with another key fails ours, and ours fails snow.
        let other = [psk[0] ^ 1; 32];
        let mut theirs = snow_builder(hash, &other, &prologue).build_initiator().unwrap();
        let n = theirs.write_message(&[], &mut buf).unwrap();
        let mut ours = Responder::new(hash, &psk, &prologue, random32());
        assert_eq!(ours.read_message(&buf[..n]), Err(NoiseError::Decrypt));
        let mut ours = Initiator::new(hash, &psk, &prologue, random32());
        let m1 = ours.write_message(&[]).unwrap();
        let mut theirs = snow_builder(hash, &other, &prologue).build_responder().unwrap();
        assert!(theirs.read_message(&m1, &mut buf).is_err());
    }
}
