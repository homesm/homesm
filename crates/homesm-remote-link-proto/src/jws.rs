//! A JWS in its JSON form (RFC 7515, section 7.2.1) with exactly two
//! signatures, one `ES384` and one `ML-DSA-87`, each over its own protected
//! header, a dot, and the payload. The licence token and the account
//! service's signed answers are such documents; they differ in their `typ`
//! and in the use of the keys that sign them.
//!
//! ```json
//! { "payload": "<base64url>",
//!   "signatures": [
//!     { "protected": "<base64url of {\"alg\":\"ES384\",\"typ\":…,\"kid\":…}>", "signature": "<96 bytes>" },
//!     { "protected": "<base64url of {\"alg\":\"ML-DSA-87\",\"typ\":…,\"kid\":…}>", "signature": "<4,627 bytes>" } ] }
//! ```
//!
//! No unprotected header and no other member: a reader never follows a
//! header to a key or a rule of the sender's choosing. A document is
//! accepted only when both signatures verify, each by a key of the list
//! with its algorithm and the use the document asks for.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::service::{Alg, KeyUse, ListedKey, is_service_kid};
use crate::text::{b64url, from_b64url, is_b64url_text};

/// The most bytes of a document written out as JSON: 16 KiB.
pub const MAX_LEN: usize = 16 * 1024;
/// The most bytes one key signs: a protected header, the dot and the
/// payload. The key service signs nothing longer.
pub const MAX_SIGNING_INPUT_LEN: usize = 4096;

/// Why a document was not accepted, or could not be made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JwsError {
    /// Not the JSON form with two signatures, a header that is not exactly
    /// `alg`, `typ` and `kid`, or too long.
    Malformed,
    /// A header's `alg` is neither `ES384` nor `ML-DSA-87`, or both
    /// signatures are of one algorithm.
    Algorithm,
    /// A header's `typ` is not the document's.
    Type,
    /// The list holds no usable key of this `kid` with the header's
    /// algorithm and the document's use.
    UnknownKey(String),
    /// A signature does not verify.
    Signature,
    /// The document cannot be made; the text says why.
    NotIssuable(&'static str),
}

impl fmt::Display for JwsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JwsError::Malformed => f.write_str("not a document of two signatures"),
            JwsError::Algorithm => f.write_str("the signatures are not one ES384 and one ML-DSA-87"),
            JwsError::Type => f.write_str("the document's type is not the one expected"),
            JwsError::UnknownKey(kid) => write!(f, "no key {kid}"),
            JwsError::Signature => f.write_str("a signature does not verify"),
            JwsError::NotIssuable(why) => write!(f, "the document cannot be made: {why}"),
        }
    }
}

impl std::error::Error for JwsError {}

/// The document as it travels.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Jws {
    pub payload: String,
    pub signatures: Vec<Signature>,
}

/// One signature with its protected header.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Signature {
    pub protected: String,
    pub signature: String,
}

/// A protected header: these three members and no other.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Header {
    pub alg: String,
    pub typ: String,
    pub kid: String,
}

impl Jws {
    /// The bytes of the document written out as JSON.
    pub fn written_len(&self) -> usize {
        serde_json::to_vec(self).map_or(usize::MAX, |v| v.len())
    }

    /// Whether the document has the shape the schema gives it: two
    /// signatures, every part base64url, at most [`MAX_LEN`] written out.
    /// Nothing is verified.
    pub fn is_shaped(&self) -> bool {
        self.signatures.len() == 2
            && is_b64url_text(&self.payload)
            && self
                .signatures
                .iter()
                .all(|s| is_b64url_text(&s.protected) && is_b64url_text(&s.signature))
            && self.written_len() <= MAX_LEN
    }
}

/// What verified: the payload's bytes, and the earliest `not_after` of the
/// two keys that signed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verified {
    pub payload: Vec<u8>,
    pub headers: [Header; 2],
    pub not_after: Option<u64>,
}

/// Checks a document: its shape, each protected header (`alg`, `typ`, `kid`
/// and nothing else), that `kid` names a key of `keys` with that algorithm
/// and `key_use`, and that both signatures verify. Times are the caller's:
/// [`Verified::not_after`].
pub fn verify(jws: &Jws, keys: &[ListedKey], typ: &str, key_use: KeyUse) -> Result<Verified, JwsError> {
    if !jws.is_shaped() {
        return Err(JwsError::Malformed);
    }
    let mut seen: Vec<Alg> = Vec::with_capacity(2);
    let mut headers = Vec::with_capacity(2);
    let mut not_after: Option<u64> = None;
    // Every header is read before any signature is checked.
    let mut parts = Vec::with_capacity(2);
    for signature in &jws.signatures {
        let bytes = from_b64url(&signature.protected).ok_or(JwsError::Malformed)?;
        let header: Header = serde_json::from_slice(&bytes).map_err(|_| JwsError::Malformed)?;
        let alg = Alg::from_name(&header.alg).ok_or(JwsError::Algorithm)?;
        if header.typ != typ {
            return Err(JwsError::Type);
        }
        if !is_service_kid(&header.kid, key_use, alg) {
            return Err(JwsError::Malformed);
        }
        if seen.contains(&alg) {
            return Err(JwsError::Algorithm);
        }
        seen.push(alg);
        parts.push((alg, header.kid.clone(), signature));
        headers.push(header);
    }
    for (alg, kid, signature) in parts {
        let listed = keys
            .iter()
            .filter(|k| k.kid == kid && k.key_use == key_use && k.alg == alg.name())
            .find_map(|k| Some((k, k.key()?)));
        let Some((listed, key)) = listed else {
            return Err(JwsError::UnknownKey(kid));
        };
        let bytes = from_b64url(&signature.signature).ok_or(JwsError::Malformed)?;
        if bytes.len() != alg.signature_len() {
            return Err(JwsError::Malformed);
        }
        let input = format!("{}.{}", signature.protected, jws.payload);
        key.verify(input.as_bytes(), &bytes)
            .map_err(|_| JwsError::Signature)?;
        not_after = match (not_after, listed.not_after) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
    }
    let payload = from_b64url(&jws.payload).ok_or(JwsError::Malformed)?;
    let [first, second]: [Header; 2] = headers.try_into().map_err(|_| JwsError::Malformed)?;
    Ok(Verified {
        payload,
        headers: [first, second],
        not_after,
    })
}

/// A document before it is signed: its payload and one protected header for
/// each algorithm. The keys live in a key service that signs at a distance,
/// so it is signed in two steps: [`Unsigned::signing_input`] gives what each
/// key signs, [`Unsigned::assemble`] puts the signatures that came back in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsigned {
    payload: String,
    /// `ES384`'s protected header, then `ML-DSA-87`'s, in base64url.
    protected: [String; 2],
}

impl Unsigned {
    /// The document for `payload` (JSON), signed by the keys `ec_kid` and
    /// `ml_kid` of `key_use`, of type `typ`.
    pub fn new(
        typ: &str,
        key_use: KeyUse,
        ec_kid: &str,
        ml_kid: &str,
        payload: &[u8],
    ) -> Result<Unsigned, JwsError> {
        if !is_service_kid(ec_kid, key_use, Alg::Es384) || !is_service_kid(ml_kid, key_use, Alg::MlDsa87) {
            return Err(JwsError::NotIssuable("kid"));
        }
        let header = |alg: Alg, kid: &str| {
            serde_json::to_vec(&Header {
                alg: alg.name().into(),
                typ: typ.into(),
                kid: kid.into(),
            })
            .map(|bytes| b64url(&bytes))
            .map_err(|_| JwsError::NotIssuable("header"))
        };
        let unsigned = Unsigned {
            payload: b64url(payload),
            protected: [header(Alg::Es384, ec_kid)?, header(Alg::MlDsa87, ml_kid)?],
        };
        if Alg::BOTH
            .iter()
            .any(|alg| unsigned.signing_input(*alg).len() > MAX_SIGNING_INPUT_LEN)
        {
            return Err(JwsError::NotIssuable("size"));
        }
        Ok(unsigned)
    }

    /// What the key of `alg` signs: its protected header, a dot, the payload.
    pub fn signing_input(&self, alg: Alg) -> String {
        let protected = match alg {
            Alg::Es384 => &self.protected[0],
            Alg::MlDsa87 => &self.protected[1],
        };
        format!("{protected}.{}", self.payload)
    }

    /// The document with the two signatures that came back.
    pub fn assemble(self, ec_signature: &[u8], ml_signature: &[u8]) -> Result<Jws, JwsError> {
        if ec_signature.len() != Alg::Es384.signature_len()
            || ml_signature.len() != Alg::MlDsa87.signature_len()
        {
            return Err(JwsError::NotIssuable("signature"));
        }
        let [ec, ml] = self.protected;
        let jws = Jws {
            payload: self.payload,
            signatures: vec![
                Signature {
                    protected: ec,
                    signature: b64url(ec_signature),
                },
                Signature {
                    protected: ml,
                    signature: b64url(ml_signature),
                },
            ],
        };
        if jws.written_len() > MAX_LEN {
            return Err(JwsError::NotIssuable("size"));
        }
        Ok(jws)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::service::SigningKey;

    pub(crate) const TYP: &str = "homesm-test+jwt";

    pub(crate) fn ec(n: u8) -> SigningKey {
        SigningKey::for_tests(Alg::Es384, n).unwrap()
    }

    pub(crate) fn ml(n: u8) -> SigningKey {
        SigningKey::for_tests(Alg::MlDsa87, n).unwrap()
    }

    pub(crate) fn list(key_use: KeyUse, n: u8, not_after: Option<u64>) -> Vec<ListedKey> {
        let p = key_use.kid_prefix();
        vec![
            ListedKey::new(&format!("{p}-ec-2027-01"), key_use, &ec(n).public(), not_after),
            ListedKey::new(&format!("{p}-ml-2027-01"), key_use, &ml(n).public(), None),
        ]
    }

    /// Signs with the keys of a test.
    pub(crate) fn sign(typ: &str, key_use: KeyUse, n: u8, payload: &[u8]) -> Jws {
        let p = key_use.kid_prefix();
        let unsigned = Unsigned::new(
            typ,
            key_use,
            &format!("{p}-ec-2027-01"),
            &format!("{p}-ml-2027-01"),
            payload,
        )
        .unwrap();
        let e = ec(n).sign(unsigned.signing_input(Alg::Es384).as_bytes()).unwrap();
        let m = ml(n)
            .sign(unsigned.signing_input(Alg::MlDsa87).as_bytes())
            .unwrap();
        unsigned.assemble(&e, &m).unwrap()
    }

    /// A signature with any header, by any key: what a forger may send.
    fn raw(header: &str, payload: &str, key: &SigningKey) -> Signature {
        let protected = b64url(header.as_bytes());
        let signature = key.sign(format!("{protected}.{payload}").as_bytes()).unwrap();
        Signature {
            protected,
            signature: b64url(&signature),
        }
    }

    const PAYLOAD: &[u8] = br#"{"a":1}"#;

    #[test]
    fn round_trip() {
        let jws = sign(TYP, KeyUse::Licence, 1, PAYLOAD);
        let keys = list(KeyUse::Licence, 1, Some(77));
        let verified = verify(&jws, &keys, TYP, KeyUse::Licence).unwrap();
        assert_eq!(verified.payload, PAYLOAD);
        assert_eq!(verified.not_after, Some(77));
        assert_eq!(verified.headers[0].alg, "ES384");
        assert_eq!(verified.headers[1].alg, "ML-DSA-87");
        let json = serde_json::to_value(&jws).unwrap();
        assert_eq!(json.as_object().unwrap().len(), 2);
        assert_eq!(serde_json::from_value::<Jws>(json).unwrap(), jws);
        // The header is written as the contract shows it.
        let header = from_b64url(&jws.signatures[0].protected).unwrap();
        assert_eq!(
            header,
            br#"{"alg":"ES384","typ":"homesm-test+jwt","kid":"lic-ec-2027-01"}"#
        );
        // The order of the two signatures does not matter.
        let mut swapped = jws.clone();
        swapped.signatures.reverse();
        verify(&swapped, &keys, TYP, KeyUse::Licence).unwrap();
    }

    #[test]
    fn one_half_missing_or_wrong_is_refused() {
        let jws = sign(TYP, KeyUse::Licence, 1, PAYLOAD);
        let keys = list(KeyUse::Licence, 1, None);
        // One signature alone, of either kind.
        for keep in 0..2 {
            let mut one = jws.clone();
            one.signatures.remove(1 - keep);
            assert_eq!(
                verify(&one, &keys, TYP, KeyUse::Licence),
                Err(JwsError::Malformed)
            );
        }
        // Either signature changed.
        for at in 0..2 {
            let mut wrong = jws.clone();
            let mut bytes = from_b64url(&wrong.signatures[at].signature).unwrap();
            bytes[5] ^= 1;
            wrong.signatures[at].signature = b64url(&bytes);
            assert_eq!(
                verify(&wrong, &keys, TYP, KeyUse::Licence),
                Err(JwsError::Signature)
            );
        }
        // Either key of another set: the halves of two pairs of keys.
        for at in 0..2 {
            let mut other = keys.clone();
            other[at] = list(KeyUse::Licence, 2, None)[at].clone();
            assert_eq!(
                verify(&jws, &other, TYP, KeyUse::Licence),
                Err(JwsError::Signature)
            );
        }
        // A signature of the other document under the same headers.
        let other = sign(TYP, KeyUse::Licence, 1, br#"{"a":2}"#);
        let mut mixed = jws.clone();
        mixed.signatures[1] = other.signatures[1].clone();
        assert_eq!(
            verify(&mixed, &keys, TYP, KeyUse::Licence),
            Err(JwsError::Signature)
        );
        // Two signatures of one kind.
        let mut twice = jws.clone();
        twice.signatures[1] = twice.signatures[0].clone();
        assert_eq!(
            verify(&twice, &keys, TYP, KeyUse::Licence),
            Err(JwsError::Algorithm)
        );
        // A third signature.
        let mut three = jws.clone();
        three.signatures.push(jws.signatures[0].clone());
        assert_eq!(
            verify(&three, &keys, TYP, KeyUse::Licence),
            Err(JwsError::Malformed)
        );
        // A key missing from the list.
        assert_eq!(
            verify(&jws, &keys[..1], TYP, KeyUse::Licence),
            Err(JwsError::UnknownKey("lic-ml-2027-01".into()))
        );
    }

    #[test]
    fn a_key_of_the_other_use_is_refused() {
        // Signed by the answers keys and presented as a licence token.
        let answers = sign(TYP, KeyUse::Answers, 1, PAYLOAD);
        let both: Vec<ListedKey> = [list(KeyUse::Licence, 1, None), list(KeyUse::Answers, 1, None)].concat();
        assert_eq!(
            verify(&answers, &both, TYP, KeyUse::Licence),
            Err(JwsError::Malformed)
        );
        verify(&answers, &both, TYP, KeyUse::Answers).unwrap();
        // A licence key listed for answers signs no answer.
        let jws = sign(TYP, KeyUse::Licence, 1, PAYLOAD);
        let mut relabelled = list(KeyUse::Licence, 1, None);
        for key in &mut relabelled {
            key.key_use = KeyUse::Answers;
        }
        assert!(matches!(
            verify(&jws, &relabelled, TYP, KeyUse::Licence),
            Err(JwsError::UnknownKey(_))
        ));
    }

    #[test]
    fn headers_are_read_strictly() {
        let keys = list(KeyUse::Licence, 1, None);
        let payload = b64url(PAYLOAD);
        let good_ml = raw(
            r#"{"alg":"ML-DSA-87","typ":"homesm-test+jwt","kid":"lic-ml-2027-01"}"#,
            &payload,
            &ml(1),
        );
        let with = |header: &str| Jws {
            payload: payload.clone(),
            signatures: vec![raw(header, &payload, &ec(1)), good_ml.clone()],
        };
        verify(
            &with(r#"{"alg":"ES384","typ":"homesm-test+jwt","kid":"lic-ec-2027-01"}"#),
            &keys,
            TYP,
            KeyUse::Licence,
        )
        .unwrap();
        for (header, error) in [
            (
                r#"{"alg":"ES256","typ":"homesm-test+jwt","kid":"lic-ec-2027-01"}"#,
                JwsError::Algorithm,
            ),
            (
                r#"{"alg":"none","typ":"homesm-test+jwt","kid":"lic-ec-2027-01"}"#,
                JwsError::Algorithm,
            ),
            (
                r#"{"alg":"EdDSA","typ":"homesm-test+jwt","kid":"lic-ec-2027-01"}"#,
                JwsError::Algorithm,
            ),
            (
                r#"{"alg":"ES384","typ":"JWT","kid":"lic-ec-2027-01"}"#,
                JwsError::Type,
            ),
            (
                r#"{"alg":"ES384","typ":"homesm-test+jwt","kid":"lic-ec-2027-01","jku":"https://elsewhere.example"}"#,
                JwsError::Malformed,
            ),
            (
                r#"{"alg":"ES384","typ":"homesm-test+jwt","kid":"lic-ml-2027-01"}"#,
                JwsError::Malformed,
            ),
            (r#"{"alg":"ES384","typ":"homesm-test+jwt"}"#, JwsError::Malformed),
        ] {
            assert_eq!(
                verify(&with(header), &keys, TYP, KeyUse::Licence),
                Err(error),
                "{header}"
            );
        }
        // An ML-DSA header on an ECDSA key's signature: the algorithm comes
        // from the header, the key must be of it.
        let labelled = Jws {
            payload: payload.clone(),
            signatures: vec![
                raw(
                    r#"{"alg":"ML-DSA-87","typ":"homesm-test+jwt","kid":"lic-ml-2027-01"}"#,
                    &payload,
                    &ec(1),
                ),
                good_ml.clone(),
            ],
        };
        assert_eq!(
            verify(&labelled, &keys, TYP, KeyUse::Licence),
            Err(JwsError::Algorithm)
        );
        // An unprotected header, or a member more.
        let jws = sign(TYP, KeyUse::Licence, 1, PAYLOAD);
        let mut value = serde_json::to_value(&jws).unwrap();
        value["signatures"][0]["header"] = serde_json::json!({ "kid": "x" });
        assert!(serde_json::from_value::<Jws>(value).is_err());
        let mut value = serde_json::to_value(&jws).unwrap();
        value["protected"] = "x".into();
        assert!(serde_json::from_value::<Jws>(value).is_err());
    }

    #[test]
    fn what_cannot_be_made_is_not_made() {
        assert_eq!(
            Unsigned::new(TYP, KeyUse::Licence, "lic-ml-2027-01", "lic-ml-2027-01", PAYLOAD),
            Err(JwsError::NotIssuable("kid"))
        );
        assert_eq!(
            Unsigned::new(TYP, KeyUse::Licence, "ans-ec-2027-01", "lic-ml-2027-01", PAYLOAD),
            Err(JwsError::NotIssuable("kid"))
        );
        let long = vec![b'a'; 3500];
        assert_eq!(
            Unsigned::new(TYP, KeyUse::Licence, "lic-ec-2027-01", "lic-ml-2027-01", &long),
            Err(JwsError::NotIssuable("size"))
        );
        let unsigned =
            Unsigned::new(TYP, KeyUse::Licence, "lic-ec-2027-01", "lic-ml-2027-01", PAYLOAD).unwrap();
        assert_eq!(
            unsigned.clone().assemble(&[0; 64], &[0; 4627]),
            Err(JwsError::NotIssuable("signature"))
        );
        // The largest that can be signed fits the size of a document.
        let largest = vec![b'a'; 2900];
        let unsigned =
            Unsigned::new(TYP, KeyUse::Licence, "lic-ec-2027-01", "lic-ml-2027-01", &largest).unwrap();
        let jws = unsigned.assemble(&[1; 96], &[1; 4627]).unwrap();
        assert!(jws.written_len() <= MAX_LEN, "{}", jws.written_len());
    }
}
