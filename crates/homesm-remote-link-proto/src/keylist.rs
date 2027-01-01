//! The list of the account service's keys (`GET /keys`): a signed file, its
//! payload in base64url with the signatures over it.
//!
//! ```json
//! { "format": 1, "payload": "<base64url>", "signatures": [
//!     { "kid": "root-ec-2027", "alg": "ES384",     "sig": "…" },
//!     { "kid": "root-ml-2027", "alg": "ML-DSA-87", "sig": "…" } ] }
//! ```
//!
//! - **The statement** every signature is made over: `homesm-service-keys-v1`,
//!   a line feed, the 128 lower-case hexadecimal characters of the SHA-512 of
//!   the payload's bytes, a line feed.
//! - **The rule:** for each of the two algorithms, one signature verifies by a
//!   service root key of that algorithm that is not past its `not_after`. A
//!   signature is looked at only when its `kid` names a root key and its
//!   `alg` is that key's. Two to four signatures.
//! - **The payload:** `kind` `service-keys`, `seq` (a number that only grows),
//!   `issued`, and at most 16 keys.
//!
//! A list does not expire: it is good until a later one takes its place. A
//! reader (a home, a relay) refuses a list whose `seq` is lower than the
//! highest it has accepted, and keeps that number where it keeps the list. The
//! service root's public keys are built into the
//! programs ([`builtin_roots`]); the account service serves the file it was
//! given and cannot sign one.

use std::fmt;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha512};

use crate::service::{Alg, ListedKey, PublicKey, is_root_kid};
use crate::text::{b64url, from_b64url, is_b64url_text};

/// The envelope's format.
pub const FORMAT: u32 = 1;
/// The first line of the statement every signature is made over.
pub const DOMAIN: &str = "homesm-service-keys-v1";
/// The payload's `kind`.
pub const KIND: &str = "service-keys";
/// The fewest signatures in a list.
pub const MIN_SIGNATURES: usize = 2;
/// The most signatures in a list: two of each algorithm while a root key is
/// replaced.
pub const MAX_SIGNATURES: usize = 4;
/// The most keys a list names.
pub const MAX_KEYS: usize = 16;
/// The most bytes of the signed file a reader takes.
pub const MAX_LEN: usize = 128 * 1024;
/// The most root keys built into a program.
pub const MAX_ROOT_KEYS: usize = 8;

/// Why a list was not accepted, or could not be made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListError {
    /// Not the envelope, a payload not of its shape, or too long.
    Malformed,
    /// For one of the two algorithms, no signature verifies by a root key of
    /// that algorithm that is still accepted.
    Signature,
    /// `seq` is lower than the highest the reader has accepted.
    Older { seq: u64, highest: u64 },
    /// `iss` is not the issuer the reader is set up for.
    Issuer,
    /// The reader's clock is not set and it has accepted no list before: it
    /// takes none, and asks again later.
    NoClock,
    /// The program holds no root key: it accepts no list.
    NoRootKey,
    /// The list cannot be made; the text says why.
    NotIssuable(&'static str),
}

impl fmt::Display for ListError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ListError::Malformed => f.write_str("not a signed list of the account service's keys"),
            ListError::Signature => f.write_str("the list is not signed by the service root"),
            ListError::Older { seq, highest } => {
                write!(
                    f,
                    "the list's number {seq} is lower than {highest}, which was accepted before"
                )
            }
            ListError::Issuer => f.write_str("the list of keys is another issuer's"),
            ListError::NoClock => {
                f.write_str("this machine's clock is not set: it takes a first list of keys only once it is")
            }
            ListError::NoRootKey => f.write_str("this program holds no key of the service root"),
            ListError::NotIssuable(why) => write!(f, "the list cannot be made: {why}"),
        }
    }
}

impl std::error::Error for ListError {}

/// The signed file as it travels.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedList {
    pub format: u32,
    pub payload: String,
    pub signatures: Vec<ListSignature>,
}

/// One signature of the list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListSignature {
    pub kid: String,
    pub alg: String,
    pub sig: String,
}

/// What the list says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Payload {
    /// Always [`KIND`].
    pub kind: String,
    /// The account service whose keys these are: `https://api.home-sm.com`.
    pub iss: String,
    /// A number that only grows from one list to the next.
    pub seq: u64,
    /// When the list was signed, seconds since 1970. For people: nothing is
    /// decided by it.
    pub issued: u64,
    pub keys: Vec<ListedKey>,
}

/// A public key of the service root, as a program has it built in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootKey {
    /// `root-ec-2027`, `root-ml-reserve-2027`, `root-ec-test-<name>`.
    pub kid: String,
    /// `ES384` or `ML-DSA-87`.
    pub alg: String,
    /// The public key in base64url without padding.
    pub public_key: String,
    /// No list is accepted on this key's signature after this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_after: Option<u64>,
}

impl RootKey {
    /// The key, when its algorithm, its id and its text agree.
    pub fn key(&self) -> Option<PublicKey> {
        let alg = Alg::from_name(&self.alg)?;
        if !is_root_kid(&self.kid, alg) {
            return None;
        }
        PublicKey::parse(alg, &self.public_key).ok()
    }
}

/// The root keys file (`contracts/keys/service-root-keys.json`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootKeysFile {
    pub keys: Vec<RootKey>,
}

mod built {
    pub struct Entry {
        pub kid: &'static str,
        pub alg: &'static str,
        pub public_key: &'static str,
        pub not_after: Option<u64>,
    }
    pub const KEYS: &[Entry] = include!(concat!(env!("OUT_DIR"), "/service_root_keys.rs"));
}

/// The service root's public keys built into this program: the file
/// `HOMESM_SERVICE_ROOT_KEYS` named when it was built, or
/// `contracts/keys/service-root-keys.json`, which holds those of the HomeSM
/// project's own service. A program built without keys accepts no list.
pub fn builtin_roots() -> Vec<RootKey> {
    built::KEYS
        .iter()
        .map(|entry| RootKey {
            kid: entry.kid.into(),
            alg: entry.alg.into(),
            public_key: entry.public_key.into(),
            not_after: entry.not_after,
        })
        .collect()
}

/// The statement every signature of a list is made over:
/// `homesm-service-keys-v1`, a line feed, the SHA-512 of the payload's bytes
/// in lower-case hexadecimal, a line feed.
pub fn statement(payload: &[u8]) -> Vec<u8> {
    let digest = Sha512::digest(payload);
    let mut text = String::with_capacity(DOMAIN.len() + 130);
    text.push_str(DOMAIN);
    text.push('\n');
    for byte in digest {
        text.push_str(&format!("{byte:02x}"));
    }
    text.push('\n');
    text.into_bytes()
}

/// A list a reader accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accepted {
    pub payload: Payload,
}

/// Checks a list: the envelope, the rule over `roots` (with `now`, a root
/// key past its `not_after` signs nothing), the payload's shape, that it is
/// `issuer`'s, and with `highest` that its `seq` is not lower than the
/// highest the reader accepted before. A machine whose clock is not set passes `None` for
/// `now`: it takes no first list (`NoClock`), and a later one only by its
/// `seq`.
pub fn verify(
    list: &SignedList,
    roots: &[RootKey],
    issuer: &str,
    now: Option<u64>,
    highest: Option<u64>,
) -> Result<Accepted, ListError> {
    if list.format != FORMAT
        || !(MIN_SIGNATURES..=MAX_SIGNATURES).contains(&list.signatures.len())
        || !is_b64url_text(&list.payload)
        || list.payload.len() > MAX_LEN
    {
        return Err(ListError::Malformed);
    }
    let roots: Vec<(&RootKey, PublicKey)> = roots.iter().filter_map(|r| Some((r, r.key()?))).collect();
    if roots.is_empty() {
        return Err(ListError::NoRootKey);
    }
    let payload_bytes = from_b64url(&list.payload).ok_or(ListError::Malformed)?;
    let statement = statement(&payload_bytes);
    for alg in Alg::BOTH {
        let verified = list.signatures.iter().any(|signature| {
            if signature.alg != alg.name() {
                return false;
            }
            let Some(bytes) = from_b64url(&signature.sig) else {
                return false;
            };
            roots.iter().any(|(root, key)| {
                root.kid == signature.kid
                    && key.alg() == alg
                    && root
                        .not_after
                        .is_none_or(|not_after| now.is_none_or(|now| now <= not_after))
                    && key.verify(&statement, &bytes).is_ok()
            })
        });
        if !verified {
            return Err(ListError::Signature);
        }
    }
    // Nothing of the payload is read before both have verified.
    let payload: Payload = serde_json::from_slice(&payload_bytes).map_err(|_| ListError::Malformed)?;
    if payload.kind != KIND || payload.keys.len() > MAX_KEYS {
        return Err(ListError::Malformed);
    }
    if payload.iss != issuer {
        return Err(ListError::Issuer);
    }
    match (now, highest) {
        (_, Some(highest)) if payload.seq < highest => {
            return Err(ListError::Older {
                seq: payload.seq,
                highest,
            });
        }
        (None, None) => return Err(ListError::NoClock),
        _ => {}
    }
    Ok(Accepted { payload })
}

/// The payload of a list, read without checking a signature: for the account
/// service's check, at its start, that the list it serves names its keys,
/// and for the operator's tool. Nothing read this way is trusted.
pub fn read_unverified(list: &SignedList) -> Result<Payload, ListError> {
    let bytes = from_b64url(&list.payload).ok_or(ListError::Malformed)?;
    serde_json::from_slice(&bytes).map_err(|_| ListError::Malformed)
}

/// The list before it is signed: its payload, and the statement each root
/// key signs. The operator's tool signs it with key files in tests and with
/// AWS KMS for the root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsignedList {
    payload: String,
    statement: Vec<u8>,
}

impl UnsignedList {
    /// After checking that the payload is one a reader takes.
    pub fn new(payload: &Payload) -> Result<UnsignedList, ListError> {
        if payload.kind != KIND {
            return Err(ListError::NotIssuable("kind"));
        }
        if !crate::text::is_uri(&payload.iss) {
            return Err(ListError::NotIssuable("iss"));
        }
        if payload.keys.len() > MAX_KEYS {
            return Err(ListError::NotIssuable("keys"));
        }
        if payload.keys.iter().any(|key| key.key().is_none()) {
            return Err(ListError::NotIssuable("a key"));
        }
        let bytes = serde_json::to_vec(payload).map_err(|_| ListError::NotIssuable("payload"))?;
        Ok(UnsignedList {
            statement: statement(&bytes),
            payload: b64url(&bytes),
        })
    }

    /// What every root key signs.
    pub fn statement(&self) -> &[u8] {
        &self.statement
    }

    /// The signed file, with a signature `(kid, alg, signature)` of each
    /// root key that signed.
    pub fn assemble(self, signatures: &[(&str, Alg, &[u8])]) -> Result<SignedList, ListError> {
        if !(MIN_SIGNATURES..=MAX_SIGNATURES).contains(&signatures.len()) {
            return Err(ListError::NotIssuable("signatures"));
        }
        let list = SignedList {
            format: FORMAT,
            payload: self.payload,
            signatures: signatures
                .iter()
                .map(|(kid, alg, sig)| ListSignature {
                    kid: (*kid).into(),
                    alg: alg.name().into(),
                    sig: b64url(sig),
                })
                .collect(),
        };
        Ok(list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::{KeyUse, SigningKey};

    const NOW: u64 = 1_794_009_600;
    const ISSUER: &str = "https://api.brand.test";

    fn root(alg: Alg, n: u8) -> SigningKey {
        SigningKey::for_tests(alg, n).unwrap()
    }

    fn roots() -> Vec<RootKey> {
        vec![
            RootKey {
                kid: "root-ec-test-a".into(),
                alg: "ES384".into(),
                public_key: root(Alg::Es384, 40).public().to_base64url(),
                not_after: None,
            },
            RootKey {
                kid: "root-ml-test-a".into(),
                alg: "ML-DSA-87".into(),
                public_key: root(Alg::MlDsa87, 40).public().to_base64url(),
                not_after: None,
            },
        ]
    }

    fn payload(seq: u64) -> Payload {
        let mut keys = crate::jws::tests::list(KeyUse::Licence, 1, None);
        keys.extend(crate::jws::tests::list(KeyUse::Answers, 2, None));
        Payload {
            kind: KIND.into(),
            iss: ISSUER.into(),
            seq,
            issued: NOW,
            keys,
        }
    }

    fn sign(payload: &Payload, ec: (&str, u8), ml: (&str, u8)) -> SignedList {
        let unsigned = UnsignedList::new(payload).unwrap();
        let e = root(Alg::Es384, ec.1).sign(unsigned.statement()).unwrap();
        let m = root(Alg::MlDsa87, ml.1).sign(unsigned.statement()).unwrap();
        unsigned
            .assemble(&[(ec.0, Alg::Es384, &e), (ml.0, Alg::MlDsa87, &m)])
            .unwrap()
    }

    fn list(seq: u64) -> SignedList {
        sign(&payload(seq), ("root-ec-test-a", 40), ("root-ml-test-a", 40))
    }

    #[test]
    fn a_list_round_trips() {
        let list = list(3);
        let accepted = verify(&list, &roots(), ISSUER, Some(NOW), Some(3)).unwrap();
        assert_eq!(accepted.payload, payload(3));
        verify(&list, &roots(), ISSUER, Some(NOW), None).unwrap();
        verify(&list, &roots(), ISSUER, None, Some(1)).unwrap();
        let json = serde_json::to_value(&list).unwrap();
        assert_eq!(json["format"], 1);
        assert_eq!(serde_json::from_value::<SignedList>(json).unwrap(), list);
        // The largest list fits what a reader takes.
        let mut big = payload(3);
        let key = crate::jws::tests::list(KeyUse::Licence, 1, Some(u64::MAX))[1].clone();
        big.keys = vec![key; MAX_KEYS];
        let signed = sign(&big, ("root-ec-test-a", 40), ("root-ml-test-a", 40));
        assert!(serde_json::to_vec(&signed).unwrap().len() <= MAX_LEN);
    }

    #[test]
    fn the_statement_is_as_the_contract_says() {
        let statement = statement(b"abc");
        assert_eq!(statement.len(), DOMAIN.len() + 1 + 128 + 1);
        // SHA-512 of "abc" (FIPS 180-2, appendix C.1).
        let want = "homesm-service-keys-v1\nddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f\n";
        assert_eq!(statement, want.as_bytes());
    }

    #[test]
    fn a_list_with_one_half_missing_or_wrong_is_refused() {
        let list = list(3);
        // One signature alone.
        for keep in 0..2 {
            let mut one = list.clone();
            one.signatures.remove(1 - keep);
            assert_eq!(
                verify(&one, &roots(), ISSUER, Some(NOW), None),
                Err(ListError::Malformed)
            );
        }
        // Two signatures of one algorithm.
        let mut twice = list.clone();
        twice.signatures[1] = twice.signatures[0].clone();
        assert_eq!(
            verify(&twice, &roots(), ISSUER, Some(NOW), None),
            Err(ListError::Signature)
        );
        // A signature by a key that is not the root's, of either kind.
        let other_ec = sign(&payload(3), ("root-ec-test-a", 41), ("root-ml-test-a", 40));
        assert_eq!(
            verify(&other_ec, &roots(), ISSUER, Some(NOW), None),
            Err(ListError::Signature)
        );
        let other_ml = sign(&payload(3), ("root-ec-test-a", 40), ("root-ml-test-a", 41));
        assert_eq!(
            verify(&other_ml, &roots(), ISSUER, Some(NOW), None),
            Err(ListError::Signature)
        );
        // Another payload under the same signatures.
        let mut forged = list.clone();
        forged.payload = list_payload_of(4);
        assert_eq!(
            verify(&forged, &roots(), ISSUER, Some(NOW), None),
            Err(ListError::Signature)
        );
        // A signature labelled with the other algorithm's name.
        let mut labelled = list.clone();
        labelled.signatures[0].alg = "ML-DSA-87".into();
        assert_eq!(
            verify(&labelled, &roots(), ISSUER, Some(NOW), None),
            Err(ListError::Signature)
        );
        // A kid that names no root key.
        let mut unnamed = list.clone();
        unnamed.signatures[0].kid = "root-ec-2027".into();
        assert_eq!(
            verify(&unnamed, &roots(), ISSUER, Some(NOW), None),
            Err(ListError::Signature)
        );
        // A root key past its time.
        let mut retired = roots();
        retired[1].not_after = Some(NOW - 1);
        assert_eq!(
            verify(&list, &retired, ISSUER, Some(NOW), None),
            Err(ListError::Signature)
        );
        // No root key at all.
        assert_eq!(
            verify(&list, &[], ISSUER, Some(NOW), None),
            Err(ListError::NoRootKey)
        );
        // Five signatures.
        let mut many = list.clone();
        for _ in 0..3 {
            many.signatures.push(list.signatures[0].clone());
        }
        assert_eq!(
            verify(&many, &roots(), ISSUER, Some(NOW), None),
            Err(ListError::Malformed)
        );
        // Four, two of each while a root key is replaced: accepted.
        let mut four = list.clone();
        four.signatures.extend(list.signatures.clone());
        verify(&four, &roots(), ISSUER, Some(NOW), None).unwrap();
    }

    fn list_payload_of(seq: u64) -> String {
        b64url(&serde_json::to_vec(&payload(seq)).unwrap())
    }

    #[test]
    fn an_older_list_is_refused_and_age_ends_none() {
        let list = list(3);
        assert_eq!(
            verify(&list, &roots(), ISSUER, Some(NOW), Some(4)),
            Err(ListError::Older { seq: 3, highest: 4 })
        );
        // Signed once, ten years ago: it is still the list.
        verify(&list, &roots(), ISSUER, Some(NOW + 3650 * 86_400), Some(3)).unwrap();
        let mut wrong = payload(3);
        wrong.kind = "release".into();
        assert_eq!(UnsignedList::new(&wrong), Err(ListError::NotIssuable("kind")));
        let mut bad = payload(3);
        bad.keys[0].kid = "lic-ml-2027-01".into();
        assert_eq!(UnsignedList::new(&bad), Err(ListError::NotIssuable("a key")));
    }

    #[test]
    fn another_issuers_list_and_a_first_list_without_a_clock_are_refused() {
        let list = list(3);
        assert_eq!(
            verify(&list, &roots(), "https://api.brand.example", Some(NOW), None),
            Err(ListError::Issuer)
        );
        // No clock and no list before: none is taken.
        assert_eq!(
            verify(&list, &roots(), ISSUER, None, None),
            Err(ListError::NoClock)
        );
        // No clock and a list before: by its number alone.
        verify(&list, &roots(), ISSUER, None, Some(3)).unwrap();
        assert_eq!(
            verify(&list, &roots(), ISSUER, None, Some(4)),
            Err(ListError::Older { seq: 3, highest: 4 })
        );
        let mut nameless = payload(3);
        nameless.iss = "api.brand.test".into();
        assert_eq!(UnsignedList::new(&nameless), Err(ListError::NotIssuable("iss")));
        assert_eq!(read_unverified(&list).unwrap(), payload(3));
    }

    #[test]
    fn the_built_in_roots_of_the_repository_are_the_services_own() {
        // Those of contracts/keys/service-root-keys.json, unless the build
        // named another file.
        if option_env!("HOMESM_SERVICE_ROOT_KEYS").is_none_or(|named| named.trim().is_empty()) {
            let roots = builtin_roots();
            for alg in ["ES384", "ML-DSA-87"] {
                assert!(roots.iter().any(|root| root.alg == alg), "no root key of {alg}");
            }
            assert!(
                !roots
                    .iter()
                    .any(|root| crate::service::is_root_test_kid(&root.kid))
            );
        }
    }
}
