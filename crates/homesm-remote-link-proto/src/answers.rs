//! The account service's signed answers: `GET /services` answers a JWS in
//! its JSON form (`jws`) signed with the two answers keys, of type
//! `homesm-services+jwt`. Its claims are the issuer, the installation it is
//! for, when it was issued and when it expires (at most 6 hours later), and
//! what the answer holds: the home's group, its relays with their keys, the
//! certificate authorities and the account pages.
//!
//! A home checks it as it checks a licence token, with the keys whose use is
//! `answers`, and refuses one for another installation. Licence keys sign
//! nothing but tokens, answers keys nothing but answers.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::api::{Invalid, Services};
use crate::jws::{self, Jws, JwsError, Unsigned};
use crate::licence::{CLOCK_SKEW_S, InstallationId};
use crate::service::{KeyUse, ListedKey};

/// The protected headers' `typ`.
pub const TYPE: &str = "homesm-services+jwt";
/// The longest time between `iat` and `exp`: 6 hours.
pub const MAX_LIFETIME_S: u64 = 6 * 3600;

/// Why a signed answer was not accepted, or could not be made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnswerError {
    /// The document or one of its signatures did not pass ([`jws::verify`]).
    Jws(JwsError),
    /// The claims are not the answer's shape, or break its rules.
    Malformed,
    /// `iss` is not the issuer the home is set up for.
    Issuer,
    /// `sub` is another installation.
    Installation,
    /// `exp` is not after `iat`, or more than 6 hours after it.
    Lifetime,
    /// `iat` is more than 5 minutes ahead of the reader's time.
    NotYetValid,
    /// `exp` has passed.
    Expired,
    /// A key's `not_after` has passed.
    KeyExpired,
    /// The answer cannot be made; the text says why.
    NotIssuable(&'static str),
}

impl From<JwsError> for AnswerError {
    fn from(e: JwsError) -> Self {
        AnswerError::Jws(e)
    }
}

impl fmt::Display for AnswerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AnswerError::Jws(e) => write!(f, "the signed answer: {e}"),
            AnswerError::Malformed => f.write_str("not a signed answer of the home's services"),
            AnswerError::Issuer => f.write_str("the answer is from another issuer"),
            AnswerError::Installation => f.write_str("the answer is for another installation"),
            AnswerError::Lifetime => f.write_str("the answer's lifetime is not allowed"),
            AnswerError::NotYetValid => f.write_str("the answer is from the future"),
            AnswerError::Expired => f.write_str("the answer has expired"),
            AnswerError::KeyExpired => f.write_str("the answer's key is no longer accepted"),
            AnswerError::NotIssuable(why) => write!(f, "the answer cannot be made: {why}"),
        }
    }
}

impl std::error::Error for AnswerError {}

/// The claims of a signed `GET /services` answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServicesClaims {
    /// The account service that signed it: `https://api.home-sm.com`.
    pub iss: String,
    /// The installation it is for.
    pub sub: InstallationId,
    /// Issued at, seconds since 1970.
    pub iat: u64,
    /// Expires at, at most 6 hours after `iat`.
    pub exp: u64,
    /// What the answer holds.
    #[serde(flatten)]
    pub services: Services,
}

impl ServicesClaims {
    fn check(&self) -> Result<(), Invalid> {
        self.services.check()
    }
}

/// The answer before it is signed, by the answers keys `ec_kid`
/// (`ans-ec-YYYY-MM`) and `ml_kid` (`ans-ml-YYYY-MM`).
pub fn prepare(claims: &ServicesClaims, ec_kid: &str, ml_kid: &str) -> Result<Unsigned, AnswerError> {
    if claims.exp <= claims.iat || claims.exp - claims.iat > MAX_LIFETIME_S {
        return Err(AnswerError::NotIssuable("exp"));
    }
    claims.check().map_err(|_| AnswerError::NotIssuable("services"))?;
    let payload = serde_json::to_vec(claims).map_err(|_| AnswerError::NotIssuable("claims"))?;
    Ok(Unsigned::new(TYPE, KeyUse::Answers, ec_kid, ml_kid, &payload)?)
}

/// Checks a signed answer: both signatures by answers keys of `keys`, the
/// issuer, that it is for `installation`, its lifetime, and with `now` the
/// time. A machine whose clock is not set passes `None` and is checked in
/// everything but the times.
pub fn verify(
    answer: &Jws,
    keys: &[ListedKey],
    issuer: &str,
    installation: &InstallationId,
    now: Option<u64>,
) -> Result<Services, AnswerError> {
    let verified = jws::verify(answer, keys, TYPE, KeyUse::Answers)?;
    let claims: ServicesClaims =
        serde_json::from_slice(&verified.payload).map_err(|_| AnswerError::Malformed)?;
    claims.check().map_err(|_| AnswerError::Malformed)?;
    if claims.iss != issuer {
        return Err(AnswerError::Issuer);
    }
    if claims.sub != *installation {
        return Err(AnswerError::Installation);
    }
    if claims.exp <= claims.iat || claims.exp - claims.iat > MAX_LIFETIME_S {
        return Err(AnswerError::Lifetime);
    }
    if let Some(now) = now {
        if verified.not_after.is_some_and(|not_after| now > not_after) {
            return Err(AnswerError::KeyExpired);
        }
        if claims.iat > now.saturating_add(CLOCK_SKEW_S) {
            return Err(AnswerError::NotYetValid);
        }
        if now >= claims.exp {
            return Err(AnswerError::Expired);
        }
    }
    Ok(claims.services)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{Acme, Relay};
    use crate::jws::tests::{ec, list, ml};
    use crate::key::tests::pair;
    use crate::name::GroupId;
    use crate::service::Alg;

    const ISSUER: &str = "https://api.brand.test";
    const IAT: u64 = 1_794_009_600;

    fn installation() -> InstallationId {
        InstallationId::parse("h_7xq2m9k4c8v1z6p3t5w0r2").unwrap()
    }

    fn claims() -> ServicesClaims {
        ServicesClaims {
            iss: ISSUER.into(),
            sub: installation(),
            iat: IAT,
            exp: IAT + MAX_LIFETIME_S,
            services: Services {
                host: "k7f2q9.mybrand.test".into(),
                group: GroupId::parse("eu1").unwrap(),
                relays: vec![Relay {
                    id: "a.eu1".into(),
                    host: "a.eu1.relay.brand.test".into(),
                    port: 443,
                    key: pair(31).thumbprint(),
                    ec: pair(31).public().ec().clone(),
                }],
                acme: Acme {
                    directory: "https://acme.example/directory".into(),
                    fallback: None,
                },
                account: "https://account.brand.test".into(),
            },
        }
    }

    fn sign(claims: &ServicesClaims, key_use: KeyUse, n: u8) -> Jws {
        let p = key_use.kid_prefix();
        let payload = serde_json::to_vec(claims).unwrap();
        let unsigned = Unsigned::new(
            TYPE,
            key_use,
            &format!("{p}-ec-2027-01"),
            &format!("{p}-ml-2027-01"),
            &payload,
        )
        .unwrap();
        let e = ec(n).sign(unsigned.signing_input(Alg::Es384).as_bytes()).unwrap();
        let m = ml(n)
            .sign(unsigned.signing_input(Alg::MlDsa87).as_bytes())
            .unwrap();
        unsigned.assemble(&e, &m).unwrap()
    }

    /// Four relays with long names and every address long still fit what a
    /// key signs, with each relay's P-384 half beside its thumbprint.
    #[test]
    fn a_long_answer_fits_what_a_key_signs() {
        let mut largest = claims();
        let relay = largest.services.relays[0].clone();
        largest.services.relays = (0..crate::api::MAX_RELAYS)
            .map(|i| crate::api::Relay {
                id: format!("{i}{}", "r".repeat(31)),
                host: format!("{}.relay.example", "h".repeat(86)),
                ..relay.clone()
            })
            .collect();
        largest.services.host = format!("k7f2q9.{}.example", "d".repeat(86));
        largest.services.acme.directory = format!("https://{}", "a".repeat(92));
        largest.services.acme.fallback = Some(format!("https://{}", "b".repeat(92)));
        largest.services.account = format!("https://{}", "c".repeat(92));
        prepare(&largest, "ans-ec-2027-01", "ans-ml-2027-01").unwrap();
        // Four relays of names near the longest a host name may be: still
        // within what a key signs.
        for relay in &mut largest.services.relays {
            relay.host = format!("{}.relay.example", "h".repeat(230));
        }
        prepare(&largest, "ans-ec-2027-01", "ans-ml-2027-01").unwrap();
    }

    #[test]
    fn a_signed_answer_round_trips_and_is_refused_where_it_must_be() {
        let keys = [list(KeyUse::Answers, 5, None), list(KeyUse::Licence, 5, None)].concat();
        let answer = sign(&claims(), KeyUse::Answers, 5);
        assert_eq!(
            verify(&answer, &keys, ISSUER, &installation(), Some(IAT + 60)).unwrap(),
            claims().services
        );
        let unsigned = prepare(&claims(), "ans-ec-2027-01", "ans-ml-2027-01").unwrap();
        assert!(unsigned.signing_input(Alg::Es384).len() <= jws::MAX_SIGNING_INPUT_LEN);
        // For another installation.
        let other = InstallationId::parse("h_4wd9r1n6b3y8f5j2g7s0h4").unwrap();
        assert_eq!(
            verify(&answer, &keys, ISSUER, &other, Some(IAT)),
            Err(AnswerError::Installation)
        );
        // Another issuer, expired, from the future.
        assert_eq!(
            verify(
                &answer,
                &keys,
                "https://api.brand.example",
                &installation(),
                Some(IAT)
            ),
            Err(AnswerError::Issuer)
        );
        assert_eq!(
            verify(
                &answer,
                &keys,
                ISSUER,
                &installation(),
                Some(IAT + MAX_LIFETIME_S)
            ),
            Err(AnswerError::Expired)
        );
        assert_eq!(
            verify(
                &answer,
                &keys,
                ISSUER,
                &installation(),
                Some(IAT - CLOCK_SKEW_S - 1)
            ),
            Err(AnswerError::NotYetValid)
        );
        verify(&answer, &keys, ISSUER, &installation(), None).unwrap();
        // Signed by the licence keys: they sign nothing but tokens.
        let by_licence = sign(&claims(), KeyUse::Licence, 5);
        assert_eq!(
            verify(&by_licence, &keys, ISSUER, &installation(), Some(IAT)),
            Err(AnswerError::Jws(JwsError::Malformed))
        );
        // A licence token's type under the answers keys.
        let payload = serde_json::to_vec(&claims()).unwrap();
        let unsigned = Unsigned::new(
            crate::licence::TYPE,
            KeyUse::Answers,
            "ans-ec-2027-01",
            "ans-ml-2027-01",
            &payload,
        )
        .unwrap();
        let e = ec(5).sign(unsigned.signing_input(Alg::Es384).as_bytes()).unwrap();
        let m = ml(5)
            .sign(unsigned.signing_input(Alg::MlDsa87).as_bytes())
            .unwrap();
        let typed = unsigned.assemble(&e, &m).unwrap();
        assert_eq!(
            verify(&typed, &keys, ISSUER, &installation(), Some(IAT)),
            Err(AnswerError::Jws(JwsError::Type))
        );
        // One signature missing.
        let mut one = answer.clone();
        one.signatures.pop();
        assert_eq!(
            verify(&one, &keys, ISSUER, &installation(), Some(IAT)),
            Err(AnswerError::Jws(JwsError::Malformed))
        );
        // Too long a life.
        let mut long = claims();
        long.exp = long.iat + MAX_LIFETIME_S + 1;
        assert_eq!(
            prepare(&long, "ans-ec-2027-01", "ans-ml-2027-01"),
            Err(AnswerError::NotIssuable("exp"))
        );
        assert_eq!(
            verify(
                &sign(&long, KeyUse::Answers, 5),
                &keys,
                ISSUER,
                &installation(),
                Some(IAT)
            ),
            Err(AnswerError::Lifetime)
        );
    }
}
