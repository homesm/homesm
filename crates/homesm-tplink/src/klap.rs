//! KLAP, the protocol of newer Kasa firmware and of Tapo: HTTP on port 80.
//!
//! 1. `POST /app/handshake1` with 16 random bytes (the local seed); the
//!    device answers its own 16 (the remote seed) and a SHA-256 that proves
//!    it knows the account's hash, and sets the session's cookie.
//! 2. `POST /app/handshake2` with the cookie and a SHA-256 that proves the
//!    same of this side; the device answers 200.
//! 3. `POST /app/request?seq=N`: the request in AES-128-CBC, after a
//!    SHA-256 signature; the answer the same way.
//!
//! Two forms exist. Tapo's (and Kasa's on Tapo's JSON): the account's hash
//! is SHA-256(SHA-1(e-mail) ‖ SHA-1(password)), the device proves
//! SHA-256(local ‖ remote ‖ hash) and this side SHA-256(remote ‖ local ‖
//! hash). Kasa's first form proves SHA-256(local ‖ hash) and SHA-256(remote
//! ‖ hash), with that hash or with MD5(MD5(e-mail) ‖ MD5(password)). The
//! device's proof tells which form and which account it holds, so every
//! candidate is tried against the one answer: the person's account, an
//! empty one (a device never linked to an account) and the two that
//! TP-Link's firmware is set up with. Nothing is sent per candidate.
//!
//! The keys come from local ‖ remote ‖ hash: the AES key the first 16
//! bytes of SHA-256("lsk" ‖ …), the signing key the first 28 of
//! SHA-256("ldk" ‖ …), and from SHA-256("iv" ‖ …) the first 12 bytes of
//! each request's IV and, in its last 4 read as a signed big-endian number,
//! the sequence the requests count up from. A request's IV ends in its
//! number; its signature is SHA-256(signing key ‖ number ‖ ciphertext).

use std::time::{Duration, Instant};

use crate::crypto::{self, cbc_decrypt, cbc_encrypt, md5, sha1, sha256};
use crate::http::{self, Answer};
use crate::link::{Account, Fail};

const OCTETS: &str = "application/octet-stream";
/// A session is made again this long before the device's `TIMEOUT`, and
/// after this long when the device gives none.
const EARLY: Duration = Duration::from_secs(120);
const DEFAULT_LIFE: Duration = Duration::from_secs(20 * 60);
/// The longest a session is kept, whatever the device's `TIMEOUT` says.
const MAX_LIFE: Duration = Duration::from_secs(24 * 3600);
/// The shortest, so that no device is asked to begin again all the time.
const MIN_LIFE: Duration = Duration::from_secs(30);

/// How long a session is used that the device lets last `timeout` seconds.
fn life(timeout: Option<u64>) -> Duration {
    timeout.map(Duration::from_secs).map_or(DEFAULT_LIFE, |l| {
        l.saturating_sub(EARLY).clamp(MIN_LIFE, MAX_LIFE)
    })
}

/// The accounts TP-Link's firmware is set up with before a person links
/// the device to theirs.
const KASA_SETUP: (&str, &str) = ("kasa@tp-link.net", "kasaSetup");
const TAPO_SETUP: (&str, &str) = ("test@tp-link.net", "test");

/// Which form of the handshake the device took.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// Kasa's: the proofs hold one seed each.
    Kasa,
    /// Tapo's: the proofs hold both seeds.
    Tapo,
}

/// Whose account the device holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Whose {
    /// The person's.
    Account,
    /// None, or the firmware's own: no account is needed.
    Own,
}

/// The account's hash in Tapo's form.
pub fn hash_sha(user: &str, password: &str) -> [u8; 32] {
    sha256(&[&sha1(user.as_bytes()), &sha1(password.as_bytes())])
}

/// The account's hash in Kasa's first form.
pub fn hash_md5(user: &str, password: &str) -> [u8; 16] {
    let mut both = [0u8; 32];
    both[..16].copy_from_slice(&md5(user.as_bytes()));
    both[16..].copy_from_slice(&md5(password.as_bytes()));
    md5(&both)
}

/// What the device proves in its answer to handshake 1.
pub fn device_proof(form: Form, local: &[u8], remote: &[u8], hash: &[u8]) -> [u8; 32] {
    match form {
        Form::Tapo => sha256(&[local, remote, hash]),
        Form::Kasa => sha256(&[local, hash]),
    }
}

/// What this side proves in handshake 2.
pub fn own_proof(form: Form, local: &[u8], remote: &[u8], hash: &[u8]) -> [u8; 32] {
    match form {
        Form::Tapo => sha256(&[remote, local, hash]),
        Form::Kasa => sha256(&[remote, hash]),
    }
}

/// The account a device's proof shows it holds, with the form and the
/// hash: the first candidate that matches.
pub fn find(
    proof: &[u8],
    local: &[u8],
    remote: &[u8],
    account: Option<&Account>,
) -> Option<(Form, Vec<u8>, Whose)> {
    let mut candidates: Vec<(&str, &str, Whose)> = Vec::new();
    if let Some(a) = account {
        candidates.push((&a.email, &a.password, Whose::Account));
    }
    candidates.push(("", "", Whose::Own));
    candidates.push((KASA_SETUP.0, KASA_SETUP.1, Whose::Own));
    candidates.push((TAPO_SETUP.0, TAPO_SETUP.1, Whose::Own));
    for (user, password, whose) in candidates {
        let sha = hash_sha(user, password);
        if device_proof(Form::Tapo, local, remote, &sha) == proof {
            return Some((Form::Tapo, sha.to_vec(), whose));
        }
        if device_proof(Form::Kasa, local, remote, &sha) == proof {
            return Some((Form::Kasa, sha.to_vec(), whose));
        }
        let md = hash_md5(user, password);
        if device_proof(Form::Kasa, local, remote, &md) == proof {
            return Some((Form::Kasa, md.to_vec(), whose));
        }
    }
    None
}

/// The keys of a session.
#[derive(Clone, PartialEq, Eq)]
pub struct Keys {
    pub key: [u8; 16],
    pub iv: [u8; 12],
    pub sign: [u8; 28],
    /// The last request's number.
    pub seq: i32,
}

impl Keys {
    pub fn derive(local: &[u8], remote: &[u8], hash: &[u8]) -> Keys {
        let k = sha256(&[b"lsk", local, remote, hash]);
        let i = sha256(&[b"iv", local, remote, hash]);
        let s = sha256(&[b"ldk", local, remote, hash]);
        let mut key = [0u8; 16];
        key.copy_from_slice(&k[..16]);
        let mut iv = [0u8; 12];
        iv.copy_from_slice(&i[..12]);
        let mut sign = [0u8; 28];
        sign.copy_from_slice(&s[..28]);
        Keys {
            key,
            iv,
            sign,
            seq: i32::from_be_bytes([i[28], i[29], i[30], i[31]]),
        }
    }

    fn iv_for(&self, seq: i32) -> [u8; 16] {
        let mut iv = [0u8; 16];
        iv[..12].copy_from_slice(&self.iv);
        iv[12..].copy_from_slice(&seq.to_be_bytes());
        iv
    }

    /// The next request: its number, and its body (signature, then the
    /// ciphertext).
    pub fn seal(&mut self, plain: &[u8]) -> (i32, Vec<u8>) {
        self.seq = self.seq.wrapping_add(1);
        let seq = self.seq;
        let ct = cbc_encrypt(&self.key, &self.iv_for(seq), plain);
        let mut out = sha256(&[&self.sign, &seq.to_be_bytes(), &ct]).to_vec();
        out.extend(ct);
        (seq, out)
    }

    /// The answer to request `seq`, its signature checked.
    pub fn open(&self, seq: i32, body: &[u8]) -> Result<Vec<u8>, &'static str> {
        if body.len() < 32 + 16 {
            return Err("the answer is too short");
        }
        let (signature, ct) = body.split_at(32);
        if sha256(&[&self.sign, &seq.to_be_bytes(), ct]) != signature {
            return Err("the answer's signature is wrong");
        }
        cbc_decrypt(&self.key, &self.iv_for(seq), ct)
    }
}

/// An open session with a device.
pub struct Session {
    pub form: Form,
    cookie: Option<String>,
    keys: Keys,
    /// When to make a new one.
    until: Instant,
}

fn unreachable(e: std::io::Error) -> Fail {
    Fail::Unreachable(e.to_string())
}

impl Session {
    /// The two handshakes. A device that does not speak KLAP is
    /// [`Fail::Unsupported`]; one whose proof matches no candidate needs
    /// the account ([`Fail::NeedsAccount`]) or refuses the one given
    /// ([`Fail::Refused`]).
    pub async fn open(host: &str, port: u16, account: Option<&Account>) -> Result<Session, Fail> {
        let local: [u8; 16] = crypto::random();
        let a = http::post(host, port, "/app/handshake1", OCTETS, local.to_vec(), None)
            .await
            .map_err(unreachable)?;
        if a.status != 200 || a.body.len() != 48 {
            return Err(Fail::Unsupported(format!(
                "it does not answer KLAP's handshake (HTTP {})",
                a.status
            )));
        }
        let (remote, proof) = a.body.split_at(16);
        let Some((form, hash, whose)) = find(proof, &local, remote, account) else {
            return Err(if account.is_some() {
                Fail::Refused
            } else {
                Fail::NeedsAccount
            });
        };
        let b: Answer = http::post(
            host,
            port,
            "/app/handshake2",
            OCTETS,
            own_proof(form, &local, remote, &hash).to_vec(),
            a.cookie.as_deref(),
        )
        .await
        .map_err(unreachable)?;
        if b.status != 200 {
            return Err(if whose == Whose::Account {
                Fail::Refused
            } else {
                Fail::Protocol(format!("the second handshake was refused (HTTP {})", b.status))
            });
        }
        Ok(Session {
            form,
            cookie: a.cookie,
            keys: Keys::derive(&local, remote, &hash),
            until: Instant::now() + life(a.lasts),
        })
    }

    pub fn expired(&self) -> bool {
        Instant::now() >= self.until
    }

    /// One request. [`Fail::Expired`] when the device no longer knows the
    /// session.
    pub async fn request(&mut self, host: &str, port: u16, plain: &[u8]) -> Result<Vec<u8>, Fail> {
        let (seq, body) = self.keys.seal(plain);
        let a = http::post(
            host,
            port,
            &format!("/app/request?seq={seq}"),
            OCTETS,
            body,
            self.cookie.as_deref(),
        )
        .await
        .map_err(unreachable)?;
        if a.status != 200 {
            return Err(Fail::Expired);
        }
        self.keys
            .open(seq, &a.body)
            .map_err(|e| Fail::Protocol(e.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::{hex, unhex};

    // Vectors worked out from the description above (SHA-1, SHA-256, MD5 and
    // AES-128-CBC of Node.js's crypto), with these seeds and this account.
    const USER: &str = "person@example.com";
    const PASSWORD: &str = "not-a-real-password";

    fn seeds() -> ([u8; 16], [u8; 16]) {
        let mut local = [0u8; 16];
        let mut remote = [0u8; 16];
        for i in 0..16 {
            local[i] = i as u8;
            remote[i] = 16 + i as u8;
        }
        (local, remote)
    }

    fn account() -> Account {
        Account {
            email: USER.into(),
            password: PASSWORD.into(),
        }
    }

    #[test]
    fn a_session_lasts_no_longer_than_a_day() {
        assert_eq!(life(None), DEFAULT_LIFE);
        assert_eq!(life(Some(86_400)), Duration::from_secs(86_400 - 120));
        assert_eq!(life(Some(0)), MIN_LIFE);
        assert_eq!(life(Some(u64::MAX)), MAX_LIFE);
        let _ = Instant::now() + life(Some(u64::MAX));
    }

    #[test]
    fn the_account_hashes() {
        assert_eq!(
            hex(&hash_sha(USER, PASSWORD)),
            "8cbd1ae3fd791d080dabf4ef33b8f343e3a0bd4a7960aebb353a42b58261c1b9"
        );
        assert_eq!(hex(&hash_md5(USER, PASSWORD)), "e589fc307a81a3e49801947882db51cb");
        assert_eq!(
            hex(&hash_sha("", "")),
            "b8628ab91c74f531603f6d5b45e730e54c123a7247b8978272c03f1e13560cea"
        );
    }

    #[test]
    fn the_proofs_of_both_forms() {
        let (local, remote) = seeds();
        let sha = hash_sha(USER, PASSWORD);
        let md = hash_md5(USER, PASSWORD);
        assert_eq!(
            hex(&device_proof(Form::Tapo, &local, &remote, &sha)),
            "f2aab55350b66e998c2cc895b298587b9116969cfcb2822874ae3338fec4c959"
        );
        assert_eq!(
            hex(&own_proof(Form::Tapo, &local, &remote, &sha)),
            "b187a8dd4f46c98e18e41c7326247f7b0bc35eb0fbcb82b8def1dcd0c246ee5a"
        );
        assert_eq!(
            hex(&device_proof(Form::Kasa, &local, &remote, &md)),
            "6b3ea092ad8dd3cf4c058908276819f8bb0daa481dd1560dc49cc031909f2e24"
        );
        assert_eq!(
            hex(&own_proof(Form::Kasa, &local, &remote, &md)),
            "ccf8bfd5bee3f1694a3afd28f05878c0ac5b0aa5b8621d0591eb9ceb2d8ff396"
        );
    }

    #[test]
    fn the_proof_tells_the_form_and_the_account() {
        let (local, remote) = seeds();
        let a = account();
        let proof = device_proof(Form::Tapo, &local, &remote, &hash_sha(USER, PASSWORD));
        let (form, hash, whose) = find(&proof, &local, &remote, Some(&a)).unwrap();
        assert_eq!((form, whose), (Form::Tapo, Whose::Account));
        assert_eq!(hash, hash_sha(USER, PASSWORD).to_vec());
        assert!(
            find(&proof, &local, &remote, None).is_none(),
            "without the account"
        );
        let proof = device_proof(Form::Kasa, &local, &remote, &hash_md5(USER, PASSWORD));
        assert_eq!(find(&proof, &local, &remote, Some(&a)).unwrap().0, Form::Kasa);
        // A device never linked to an account holds the empty one.
        let proof = device_proof(Form::Tapo, &local, &remote, &hash_sha("", ""));
        let (_, _, whose) = find(&proof, &local, &remote, None).unwrap();
        assert_eq!(whose, Whose::Own);
        let proof = device_proof(Form::Kasa, &local, &remote, &hash_md5(KASA_SETUP.0, KASA_SETUP.1));
        assert!(find(&proof, &local, &remote, None).is_some());
        let wrong = Account {
            email: USER.into(),
            password: "another".into(),
        };
        let proof = device_proof(Form::Tapo, &local, &remote, &hash_sha(USER, PASSWORD));
        assert!(find(&proof, &local, &remote, Some(&wrong)).is_none());
    }

    #[test]
    fn the_session_keys_and_a_request() {
        let (local, remote) = seeds();
        let mut k = Keys::derive(&local, &remote, &hash_sha(USER, PASSWORD));
        assert_eq!(hex(&k.key), "96222c8f9c18bfa5327a7351f451e348");
        assert_eq!(hex(&k.iv), "7d8615fd76c74bc708576ad9");
        assert_eq!(
            hex(&k.sign),
            "8d104a21c3d53fefad6e9c1bf83a266c107174c1a3b13fa3f167ecd0"
        );
        assert_eq!(k.seq, 1_712_906_156);
        let (seq, body) = k.seal(br#"{"method":"get_device_info"}"#);
        assert_eq!(seq, 1_712_906_157);
        assert_eq!(
            body,
            unhex(
                "136bee666863fc35456648c5fc4a0fa8d91b82d0bbd9bbfbfbfc343468b08d5a\
                 3aad9c373bddfd0407594bbd475fcf659d161f70427ef2fbdcf633bcf74ae443"
            )
        );
        // The device answers the same way; this side reads it back.
        assert_eq!(k.open(seq, &body).unwrap(), br#"{"method":"get_device_info"}"#);
        let mut bad = body.clone();
        bad[40] ^= 1;
        assert!(k.open(seq, &bad).is_err());
        assert!(k.open(seq + 1, &body).is_err(), "another number");
    }

    #[test]
    fn kasas_form_counts_from_a_negative_number() {
        let (local, remote) = seeds();
        let mut k = Keys::derive(&local, &remote, &hash_md5(USER, PASSWORD));
        assert_eq!(hex(&k.key), "959a0f7599fb2c546714a3d3559da0f3");
        assert_eq!(k.seq, -285_163_372);
        let (seq, body) = k.seal(br#"{"system":{"get_sysinfo":{}}}"#);
        assert_eq!(seq, -285_163_371);
        assert_eq!(
            hex(&body),
            "aab423468d8506924652353359480d7c17b162401af766016497e6228e51b94b\
             83f0a3108750f6b98678700bd6f77ff61c52f8013b3f64ac169603bae26aef15"
                .replace(' ', "")
        );
        let mut wrap = k.clone();
        wrap.seq = i32::MAX;
        assert_eq!(wrap.seal(b"x").0, i32::MIN);
    }
}
