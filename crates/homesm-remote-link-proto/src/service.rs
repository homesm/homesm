//! The account service's keys and the service root's, one key at a time:
//! each has a `kid`, an `alg` (`ES384` or `ML-DSA-87`, as RFC 9964 and
//! RFC 7518 name them for JOSE) and its public key. A signature of the
//! account service is accepted only as one of two, one of each algorithm
//! (`jws`, `keylist`), so that no single kind of mathematics stands
//! between an attacker and a forged token, answer or list.
//!
//! | Key | `kid` | Signs |
//! |---|---|---|
//! | licence keys | `lic-ec-YYYY-MM`, `lic-ml-YYYY-MM` | licence tokens, nothing else |
//! | answers keys | `ans-ec-YYYY-MM`, `ans-ml-YYYY-MM` | the account service's signed answers, nothing else |
//! | the service root | `root-ec-YYYY`, `root-ml-YYYY`; reserve `root-ec-reserve-YYYY`, `root-ml-reserve-YYYY`; tests `root-ec-test-<name>`, `root-ml-test-<name>` | the list of the account service's keys |

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::key::{EcPublicKey, EcSigningKey, KeyError, MlPublicKey, MlSigningKey, SERVICE_ML};

/// An algorithm of the account service's keys and of the service root.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Alg {
    /// ECDSA on P-384 with SHA-384, r and s (RFC 7518).
    Es384,
    /// ML-DSA-87 (RFC 9964).
    MlDsa87,
}

impl Alg {
    /// Both, in the order a document lists their signatures.
    pub const BOTH: [Alg; 2] = [Alg::Es384, Alg::MlDsa87];

    /// The name JOSE gives it.
    pub const fn name(self) -> &'static str {
        match self {
            Alg::Es384 => "ES384",
            Alg::MlDsa87 => "ML-DSA-87",
        }
    }

    /// The part of a key id that names the kind: `ec` or `ml`.
    pub const fn kid_part(self) -> &'static str {
        match self {
            Alg::Es384 => "ec",
            Alg::MlDsa87 => "ml",
        }
    }

    pub fn from_name(name: &str) -> Option<Alg> {
        Alg::BOTH.into_iter().find(|alg| alg.name() == name)
    }

    /// Bytes of a signature.
    pub const fn signature_len(self) -> usize {
        match self {
            Alg::Es384 => crate::key::EC_SIGNATURE_LEN,
            Alg::MlDsa87 => SERVICE_ML.signature_len(),
        }
    }
}

impl fmt::Display for Alg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// What an account service's key may sign. A key is never used for both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyUse {
    /// Licence tokens (`lic-…`).
    Licence,
    /// The account service's signed answers (`ans-…`).
    Answers,
}

impl KeyUse {
    /// The first part of a key id of this use.
    pub const fn kid_prefix(self) -> &'static str {
        match self {
            KeyUse::Licence => "lic",
            KeyUse::Answers => "ans",
        }
    }
}

/// A public key of one of the two algorithms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublicKey {
    Ec(EcPublicKey),
    Ml(MlPublicKey),
}

impl PublicKey {
    /// From its text in base64url, for `alg`.
    pub fn parse(alg: Alg, text: &str) -> Result<PublicKey, KeyError> {
        Ok(match alg {
            Alg::Es384 => PublicKey::Ec(EcPublicKey::from_base64url(text)?),
            Alg::MlDsa87 => PublicKey::Ml(MlPublicKey::from_base64url(SERVICE_ML, text)?),
        })
    }

    pub fn alg(&self) -> Alg {
        match self {
            PublicKey::Ec(_) => Alg::Es384,
            PublicKey::Ml(_) => Alg::MlDsa87,
        }
    }

    pub fn to_base64url(&self) -> String {
        match self {
            PublicKey::Ec(key) => key.to_base64url(),
            PublicKey::Ml(key) => key.to_base64url(),
        }
    }

    pub fn verify(&self, message: &[u8], signature: &[u8]) -> Result<(), KeyError> {
        match self {
            PublicKey::Ec(key) => key.verify(message, signature),
            PublicKey::Ml(key) => key.verify(message, signature),
        }
    }
}

/// A signing key of one of the two algorithms, where it is a file: tests,
/// a developer's PC, the reserve keys. In production the account service's
/// keys and the root live in AWS KMS and sign at a distance.
pub enum SigningKey {
    Ec(EcSigningKey),
    Ml(MlSigningKey),
}

impl SigningKey {
    /// A new key from the system's random source.
    pub fn generate(alg: Alg) -> Result<SigningKey, KeyError> {
        Ok(match alg {
            Alg::Es384 => SigningKey::Ec(EcSigningKey::generate()?),
            Alg::MlDsa87 => SigningKey::Ml(MlSigningKey::generate(SERVICE_ML)?),
        })
    }

    /// From a PKCS#8 private key in DER, for `alg`.
    pub fn from_pkcs8_der(alg: Alg, der: &[u8]) -> Result<SigningKey, KeyError> {
        Ok(match alg {
            Alg::Es384 => SigningKey::Ec(EcSigningKey::from_pkcs8_der(der)?),
            Alg::MlDsa87 => SigningKey::Ml(MlSigningKey::from_pkcs8_der(SERVICE_ML, der)?),
        })
    }

    /// A key of a test or an example, from a byte: anyone can make it again,
    /// so nobody may trust it.
    pub fn for_tests(alg: Alg, n: u8) -> Result<SigningKey, KeyError> {
        Ok(match alg {
            Alg::Es384 => {
                let mut scalar = [n; crate::key::EC_SCALAR_LEN];
                scalar[0] = 1;
                SigningKey::Ec(EcSigningKey::from_scalar(&scalar)?)
            }
            Alg::MlDsa87 => SigningKey::Ml(MlSigningKey::from_seed(
                SERVICE_ML,
                &[n; crate::key::ML_SEED_LEN],
            )?),
        })
    }

    pub fn alg(&self) -> Alg {
        match self {
            SigningKey::Ec(_) => Alg::Es384,
            SigningKey::Ml(_) => Alg::MlDsa87,
        }
    }

    pub fn public(&self) -> PublicKey {
        match self {
            SigningKey::Ec(key) => PublicKey::Ec(key.public().clone()),
            SigningKey::Ml(key) => PublicKey::Ml(key.public().clone()),
        }
    }

    /// The key as PKCS#8 in DER. Secret: wiped when dropped.
    pub fn to_pkcs8_der(&self) -> Result<zeroize::Zeroizing<Vec<u8>>, KeyError> {
        match self {
            SigningKey::Ec(key) => key.to_pkcs8_der(),
            SigningKey::Ml(key) => key.to_pkcs8_der(),
        }
    }

    pub fn sign(&self, message: &[u8]) -> Result<Vec<u8>, KeyError> {
        match self {
            SigningKey::Ec(key) => key.sign(message).map(|s| s.to_vec()),
            SigningKey::Ml(key) => key.sign(message),
        }
    }
}

impl fmt::Debug for SigningKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SigningKey({})", self.alg())
    }
}

/// One key of the account service's list, as the list carries it. The key
/// is kept as text: a reader skips an entry it cannot use and still uses
/// the others.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListedKey {
    /// `lic-ec-2027-01`.
    pub kid: String,
    /// `ES384` or `ML-DSA-87`.
    pub alg: String,
    /// What it may sign.
    #[serde(rename = "use")]
    pub key_use: KeyUse,
    /// The public key in base64url: for `ES384` the 97-byte point, for
    /// `ML-DSA-87` its 2,592 bytes.
    pub public_key: String,
    /// A verifier accepts nothing signed with this key after this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_after: Option<u64>,
}

impl ListedKey {
    /// An entry for a key.
    pub fn new(kid: &str, key_use: KeyUse, key: &PublicKey, not_after: Option<u64>) -> ListedKey {
        ListedKey {
            kid: kid.into(),
            alg: key.alg().name().into(),
            key_use,
            public_key: key.to_base64url(),
            not_after,
        }
    }

    /// The key, when its algorithm, its id and its text agree.
    pub fn key(&self) -> Option<PublicKey> {
        let alg = Alg::from_name(&self.alg)?;
        if !is_service_kid(&self.kid, self.key_use, alg) {
            return None;
        }
        PublicKey::parse(alg, &self.public_key).ok()
    }
}

/// `<lic|ans>-<ec|ml>-YYYY-MM`.
pub fn is_service_kid(kid: &str, key_use: KeyUse, alg: Alg) -> bool {
    let Some(rest) = kid
        .strip_prefix(key_use.kid_prefix())
        .and_then(|r| r.strip_prefix('-'))
        .and_then(|r| r.strip_prefix(alg.kid_part()))
        .and_then(|r| r.strip_prefix('-'))
    else {
        return false;
    };
    is_year_month(rest)
}

fn is_year_month(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 7 && b.get(4) == Some(&b'-') && b.iter().enumerate().all(|(i, c)| i == 4 || c.is_ascii_digit())
}

/// A key id of the service root: `root-<ec|ml>-YYYY`, `root-<ec|ml>-reserve-YYYY`,
/// or a test key's `root-<ec|ml>-test-<name>` (a name of 1 to 32 lower-case
/// letters, digits and hyphens).
pub fn is_root_kid(kid: &str, alg: Alg) -> bool {
    let Some(rest) = kid
        .strip_prefix("root-")
        .and_then(|r| r.strip_prefix(alg.kid_part()))
        .and_then(|r| r.strip_prefix('-'))
    else {
        return false;
    };
    let year = |y: &str| y.len() == 4 && y.bytes().all(|b| b.is_ascii_digit());
    if let Some(name) = rest.strip_prefix("test-") {
        return (1..=32).contains(&name.len())
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    }
    year(rest.strip_prefix("reserve-").unwrap_or(rest))
}

/// Whether a root key id is a test key's.
pub fn is_root_test_kid(kid: &str) -> bool {
    kid.starts_with("root-ec-test-") || kid.starts_with("root-ml-test-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_ids() {
        assert!(is_service_kid("lic-ec-2027-01", KeyUse::Licence, Alg::Es384));
        assert!(is_service_kid("lic-ml-2027-01", KeyUse::Licence, Alg::MlDsa87));
        assert!(is_service_kid("ans-ml-2027-12", KeyUse::Answers, Alg::MlDsa87));
        assert!(!is_service_kid("lic-ml-2027-01", KeyUse::Licence, Alg::Es384));
        assert!(!is_service_kid("lic-ec-2027-01", KeyUse::Answers, Alg::Es384));
        assert!(!is_service_kid("lic-2027-01", KeyUse::Licence, Alg::Es384));
        assert!(!is_service_kid("lic-ec-27-01", KeyUse::Licence, Alg::Es384));
        assert!(!is_service_kid("lic-ec-2027-1a", KeyUse::Licence, Alg::Es384));
        assert!(is_root_kid("root-ec-2027", Alg::Es384));
        assert!(is_root_kid("root-ml-reserve-2027", Alg::MlDsa87));
        assert!(is_root_kid("root-ml-test-walk", Alg::MlDsa87));
        assert!(!is_root_kid("root-ml-2027", Alg::Es384));
        assert!(!is_root_kid("root-ec-27", Alg::Es384));
        assert!(!is_root_kid("root-ec-test-", Alg::Es384));
        assert!(!is_root_kid("root-ec-test-Big", Alg::Es384));
        assert!(is_root_test_kid("root-ec-test-a"));
        assert!(!is_root_test_kid("root-ec-2027"));
    }

    #[test]
    fn listed_keys() {
        let ec = SigningKey::for_tests(Alg::Es384, 4).unwrap();
        let ml = SigningKey::for_tests(Alg::MlDsa87, 4).unwrap();
        let entry = ListedKey::new("lic-ec-2027-01", KeyUse::Licence, &ec.public(), None);
        assert_eq!(entry.key(), Some(ec.public()));
        let json = serde_json::to_value(&entry).unwrap();
        assert_eq!(json["use"], "licence");
        assert_eq!(json["alg"], "ES384");
        assert!(json.get("not_after").is_none());
        // A key whose id says another algorithm or use, or whose text is
        // another algorithm's key, is no key.
        let wrong = ListedKey {
            kid: "lic-ml-2027-01".into(),
            ..entry.clone()
        };
        assert_eq!(wrong.key(), None);
        let wrong = ListedKey {
            key_use: KeyUse::Answers,
            ..entry.clone()
        };
        assert_eq!(wrong.key(), None);
        let wrong = ListedKey {
            public_key: ml.public().to_base64url(),
            ..entry.clone()
        };
        assert_eq!(wrong.key(), None);
        let mut more = json.clone();
        more["x5u"] = "https://elsewhere.example".into();
        assert!(serde_json::from_value::<ListedKey>(more).is_err());
        // Signatures of both.
        for key in [ec, ml] {
            let signature = key.sign(b"m").unwrap();
            assert_eq!(signature.len(), key.alg().signature_len());
            key.public().verify(b"m", &signature).unwrap();
            let again = SigningKey::from_pkcs8_der(key.alg(), &key.to_pkcs8_der().unwrap()).unwrap();
            assert_eq!(again.public(), key.public());
        }
    }
}
