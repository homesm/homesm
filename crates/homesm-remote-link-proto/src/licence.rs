//! The licence token (`contracts/schemas/licence-token.schema.json`): a JWS
//! in its JSON form with two signatures, `ES384` and `ML-DSA-87`, by the
//! account service's licence keys (`jws`), that says what a home may use.
//!
//! A reader checks a token with [`verify`]: against the keys of the signed
//! list it holds (`keylist`), the issuer it is set up for and the time the
//! caller gives. The account service makes one in two steps, because its
//! keys live in a key service that signs at a distance: [`prepare`] gives
//! the document before it is signed, whose `signing_input` each key signs
//! and whose `assemble` puts the two signatures in.
//!
//! The schema says what the account service writes. A reader ignores a claim,
//! a feature or a state it does not know, so a token of a newer service still
//! opens an older home's tunnel.
//!
//! **A token is never enough by itself.** A relay sees the tokens of its
//! homes, so a service acts on a token only in a call that carries the
//! home's two signatures (`httpsig`), or, at a relay, in a tunnel whose
//! home proved its pair.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::jws::{self, Jws, JwsError, Unsigned};
use crate::key::{PublicPair, Thumbprint};
use crate::name::HomeName;
use crate::service::{KeyUse, ListedKey};
use crate::text::{is_lower_alnum, is_uri};
use crate::tunnel::RefusedReason;

/// The header's `typ`.
pub const TYPE: &str = "homesm-licence+jwt";
/// The claim `aud`: every service that acts on a licence.
pub const AUDIENCE: &str = "homesm-remote-link";
/// The longest time between `iat` and `exp`: 4 days.
pub const MAX_LIFETIME_S: u64 = 4 * 24 * 3600;
/// How far ahead of the reader's clock `iat` may be: 5 minutes.
pub const CLOCK_SKEW_S: u64 = 300;
/// The most bytes of a token written out as JSON: 16 KiB.
pub const MAX_TOKEN_LEN: usize = jws::MAX_LEN;
/// The most bytes a licence key signs: a protected header, the dot and the
/// payload. The key service signs nothing longer.
pub const MAX_SIGNING_INPUT_LEN: usize = jws::MAX_SIGNING_INPUT_LEN;
/// How long the home renews in vain before it tells its people: 2 days.
pub const RENEWAL_FAILING_TOLD_AFTER_S: u64 = 2 * 24 * 3600;
/// How long a key that has stopped signing stays in the list, counted from
/// its last token: as long as that token can live.
pub const RETIRED_KEY_KEPT_S: u64 = MAX_LIFETIME_S;
/// How often a reader asks for the key list again when a token names a key
/// it does not have: at most once in this many seconds.
pub const KEYS_ASK_AGAIN_S: u64 = 60;
/// Relay traffic per calendar month before the relays limit a tunnel's rate,
/// unless the token says otherwise: 50 GB.
pub const DEFAULT_FAIR_USE_BYTES: u64 = 50_000_000_000;
/// How long a licence stays in `grace` after a failed payment: 14 days.
pub const GRACE_S: u64 = 14 * 24 * 3600;

/// The licence token as it travels: a JWS in its JSON form.
pub type Token = Jws;

/// Why a token was not accepted, or could not be made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LicenceError {
    /// Not the JSON form with two signatures, a header that is not exactly
    /// `alg`, `typ` and `kid`, claims not in the token's shape, or too long.
    Malformed,
    /// A header's `alg` is neither `ES384` nor `ML-DSA-87`, or both
    /// signatures are of one algorithm.
    Algorithm,
    /// A header's `typ` is not a licence token's.
    Type,
    /// The reader holds no usable licence key of this `kid`. It asks the
    /// account service for the key list again, at most once a minute.
    UnknownKey(String),
    /// A key's `not_after` has passed.
    KeyExpired,
    /// A signature does not verify.
    Signature,
    /// The claim `iss` is not the issuer the reader is set up for.
    Issuer,
    /// The claim `aud` is not `homesm-remote-link`.
    Audience,
    /// `exp` is not after `iat`, or more than 4 days after it.
    Lifetime,
    /// `iat` is more than 5 minutes ahead of the reader's time.
    NotYetValid,
    /// `exp` has passed.
    Expired,
    /// The account service asked for a token the schema does not allow; the
    /// text names the claim.
    NotIssuable(&'static str),
}

impl From<JwsError> for LicenceError {
    fn from(e: JwsError) -> Self {
        match e {
            JwsError::Malformed => LicenceError::Malformed,
            JwsError::Algorithm => LicenceError::Algorithm,
            JwsError::Type => LicenceError::Type,
            JwsError::UnknownKey(kid) => LicenceError::UnknownKey(kid),
            JwsError::Signature => LicenceError::Signature,
            JwsError::NotIssuable(why) => LicenceError::NotIssuable(why),
        }
    }
}

impl LicenceError {
    /// What a relay answers a home whose token it refuses for this reason.
    pub fn refusal(&self) -> RefusedReason {
        match self {
            LicenceError::Expired => RefusedReason::TokenExpired,
            _ => RefusedReason::TokenInvalid,
        }
    }
}

impl fmt::Display for LicenceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LicenceError::Malformed => f.write_str("not a licence token"),
            LicenceError::Algorithm => {
                f.write_str("the token's signatures are not one ES384 and one ML-DSA-87")
            }
            LicenceError::Type => f.write_str("the token's type is not a licence token's"),
            LicenceError::UnknownKey(kid) => write!(f, "no key {kid}"),
            LicenceError::KeyExpired => f.write_str("the token's key is no longer accepted"),
            LicenceError::Signature => f.write_str("the token's signature does not verify"),
            LicenceError::Issuer => f.write_str("the token is from another issuer"),
            LicenceError::Audience => f.write_str("the token is for another audience"),
            LicenceError::Lifetime => f.write_str("the token's lifetime is not allowed"),
            LicenceError::NotYetValid => f.write_str("the token is from the future"),
            LicenceError::Expired => f.write_str("the token has expired"),
            LicenceError::NotIssuable(claim) => write!(f, "the token cannot be issued: {claim}"),
        }
    }
}

impl std::error::Error for LicenceError {}

/// An installation's id in the account service: `h_` and 20 to 40 lower-case
/// letters and digits.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct InstallationId(String);

impl InstallationId {
    /// From its text, checked against the contract's pattern.
    pub fn parse(text: &str) -> Option<Self> {
        let rest = text.strip_prefix("h_")?;
        ((20..=40).contains(&rest.len()) && is_lower_alnum(rest)).then(|| InstallationId(text.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for InstallationId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for InstallationId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for InstallationId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).ok_or_else(|| serde::de::Error::custom("not an installation id"))
    }
}

/// The token's claims.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claims {
    /// The account service that issued the token: `https://api.home-sm.com`.
    pub iss: String,
    /// The installation.
    pub sub: InstallationId,
    /// Always [`AUDIENCE`].
    pub aud: String,
    /// Issued at, seconds since 1970.
    pub iat: u64,
    /// Expires at, seconds since 1970.
    pub exp: u64,
    /// The token's own id, for logs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jti: Option<String>,
    /// The home's name under the homes' domain.
    pub name: HomeName,
    /// The thumbprint of the home's pair (the hub key).
    pub hub_key: Thumbprint,
    pub licence: Licence,
}

impl Claims {
    /// Whether the licence switches `feature` on.
    pub fn has(&self, feature: &Feature) -> bool {
        self.licence.features.contains(feature)
    }

    /// What a relay asks of a verified token before it opens a tunnel: the
    /// token is for the pair the home proved, its P-384 half in TLS and its
    /// ML-DSA half by its proof, and the licence gives remote access. The
    /// error is the reason the relay refuses with.
    pub fn admits_tunnel(&self, proved: &PublicPair) -> Result<(), RefusedReason> {
        if self.hub_key != proved.thumbprint() {
            return Err(RefusedReason::KeyMismatch);
        }
        if !self.has(&Feature::RemoteAccess) {
            return Err(RefusedReason::LicenceEnded);
        }
        Ok(())
    }

    /// What a relay asks of a renewed token (a `token` message) besides
    /// [`Claims::admits_tunnel`]: it is for the home the tunnel was opened
    /// for, the same installation, name and hub key as `current`. A renewed
    /// token that fails a check changes nothing: the tunnel keeps the last
    /// token that passed, until that one expires.
    pub fn continues(&self, current: &Claims) -> bool {
        self.sub == current.sub && self.name == current.name && self.hub_key == current.hub_key
    }

    /// What every reader asks of the times: `exp` after `iat`, at most 4 days.
    fn check_lifetime(&self) -> Result<(), LicenceError> {
        if self.exp <= self.iat || self.exp - self.iat > MAX_LIFETIME_S {
            return Err(LicenceError::Lifetime);
        }
        Ok(())
    }

    /// What the schema asks of a token the account service writes.
    fn check_issuable(&self) -> Result<(), LicenceError> {
        let no = LicenceError::NotIssuable;
        if !is_uri(&self.iss) {
            return Err(no("iss"));
        }
        if self.aud != AUDIENCE {
            return Err(no("aud"));
        }
        if self.check_lifetime().is_err() {
            return Err(no("exp"));
        }
        if self
            .jti
            .as_ref()
            .is_some_and(|jti| jti.is_empty() || jti.len() > 64)
        {
            return Err(no("jti"));
        }
        let licence = &self.licence;
        let plan = licence.plan.as_bytes();
        if !(1..=32).contains(&plan.len())
            || !plan.first().is_some_and(u8::is_ascii_lowercase)
            || !plan
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
        {
            return Err(no("licence.plan"));
        }
        let features = &licence.features;
        if features.is_empty()
            || features.iter().any(|f| matches!(f, Feature::Other(_)))
            || features
                .iter()
                .enumerate()
                .any(|(i, f)| features.iter().skip(i + 1).any(|g| g == f))
        {
            return Err(no("licence.features"));
        }
        if matches!(licence.state, State::Other(_)) {
            return Err(no("licence.state"));
        }
        // A grace period ends at `grace_until`, and no token outlives it: this
        // is what ends the service then, with no rule of the relays' own.
        if licence.state == State::Grace {
            match licence.grace_until {
                None => return Err(no("licence.grace_until")),
                Some(until) if self.exp > until => return Err(no("exp")),
                Some(_) => {}
            }
        }
        Ok(())
    }
}

/// What the licence gives.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Licence {
    /// The plan's id in the account service. Never acted on.
    pub plan: String,
    /// What the licence switches on.
    pub features: Vec<Feature>,
    /// The end of the paid period, or of the trial, seconds since 1970.
    pub paid_until: u64,
    pub state: State,
    /// With `grace`: when the licence ends unless a payment arrives.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grace_until: Option<u64>,
    /// Relay traffic per calendar month before the relays limit the tunnel's rate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fair_use_bytes: Option<u64>,
}

/// A feature a licence switches on. The account service issues
/// `remote_access`; a reader keeps a feature it does not know as it came.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Feature {
    RemoteAccess,
    PushNotifications,
    OffsiteBackup,
    Voice,
    AiDrafts,
    Other(String),
}

impl Feature {
    pub fn as_str(&self) -> &str {
        match self {
            Feature::RemoteAccess => "remote_access",
            Feature::PushNotifications => "push_notifications",
            Feature::OffsiteBackup => "offsite_backup",
            Feature::Voice => "voice",
            Feature::AiDrafts => "ai_drafts",
            Feature::Other(text) => text,
        }
    }
}

impl From<String> for Feature {
    fn from(text: String) -> Self {
        match text.as_str() {
            "remote_access" => Feature::RemoteAccess,
            "push_notifications" => Feature::PushNotifications,
            "offsite_backup" => Feature::OffsiteBackup,
            "voice" => Feature::Voice,
            "ai_drafts" => Feature::AiDrafts,
            _ => Feature::Other(text),
        }
    }
}

/// A licence's state in a token. No token is issued for a licence that has
/// none or has ended; a reader keeps a state it does not know as it came.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum State {
    Active,
    Trial,
    Grace,
    Other(String),
}

impl State {
    pub fn as_str(&self) -> &str {
        match self {
            State::Active => "active",
            State::Trial => "trial",
            State::Grace => "grace",
            State::Other(text) => text,
        }
    }
}

impl From<String> for State {
    fn from(text: String) -> Self {
        match text.as_str() {
            "active" => State::Active,
            "trial" => State::Trial,
            "grace" => State::Grace,
            _ => State::Other(text),
        }
    }
}

crate::text::text_serde!(Feature, State);

/// A token whose signatures, issuer, audience and lifetime were checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verified {
    pub claims: Claims,
    /// The earliest `not_after` of the two keys that signed it.
    key_not_after: Option<u64>,
}

impl Verified {
    /// Checks the token against the time `now`, seconds since 1970: the keys
    /// are still accepted, the token is not from the future and has not expired.
    pub fn check_time(&self, now: u64) -> Result<(), LicenceError> {
        if self.key_not_after.is_some_and(|not_after| now > not_after) {
            return Err(LicenceError::KeyExpired);
        }
        if self.claims.iat > now.saturating_add(CLOCK_SKEW_S) {
            return Err(LicenceError::NotYetValid);
        }
        if now >= self.claims.exp {
            return Err(LicenceError::Expired);
        }
        Ok(())
    }
}

/// Checks a token: its shape, both protected headers, both signatures with
/// the licence keys of `keys` the headers name, the issuer, the audience,
/// the lifetime, and the time `now` (seconds since 1970).
pub fn verify(token: &Token, keys: &[ListedKey], issuer: &str, now: u64) -> Result<Verified, LicenceError> {
    let verified = verify_without_clock(token, keys, issuer)?;
    verified.check_time(now)?;
    Ok(verified)
}

/// As [`verify`], without the time: for a machine whose clock is not set,
/// which then takes the time from the token's `iat`, and for showing a token
/// that has expired.
pub fn verify_without_clock(
    token: &Token,
    keys: &[ListedKey],
    issuer: &str,
) -> Result<Verified, LicenceError> {
    let verified = jws::verify(token, keys, TYPE, KeyUse::Licence)?;
    let claims: Claims = serde_json::from_slice(&verified.payload).map_err(|_| LicenceError::Malformed)?;
    if claims.iss != issuer {
        return Err(LicenceError::Issuer);
    }
    if claims.aud != AUDIENCE {
        return Err(LicenceError::Audience);
    }
    claims.check_lifetime()?;
    Ok(Verified {
        claims,
        key_not_after: verified.not_after,
    })
}

/// The token before it is signed, after checking that it is one the schema
/// allows: signed by the licence keys `ec_kid` (`lic-ec-YYYY-MM`) and
/// `ml_kid` (`lic-ml-YYYY-MM`). What each key signs is at most
/// [`MAX_SIGNING_INPUT_LEN`] bytes.
pub fn prepare(claims: &Claims, ec_kid: &str, ml_kid: &str) -> Result<Unsigned, LicenceError> {
    claims.check_issuable()?;
    let payload = serde_json::to_vec(claims).map_err(|_| LicenceError::NotIssuable("claims"))?;
    Ok(Unsigned::new(TYPE, KeyUse::Licence, ec_kid, ml_kid, &payload)?)
}

/// Whether a token has the shape the schema gives it, unverified: what a
/// message or a body that carries one checks.
pub fn is_token(token: &Token) -> bool {
    token.is_shaped()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jws::tests::{ec, list, ml};
    use crate::key::tests::pair;
    use crate::service::Alg;
    use crate::text::{b64url, from_b64url};

    const ISSUER: &str = "https://api.brand.test";
    const IAT: u64 = 1_794_009_600;
    const EC_KID: &str = "lic-ec-2027-01";
    const ML_KID: &str = "lic-ml-2027-01";

    fn keys() -> Vec<ListedKey> {
        list(KeyUse::Licence, 11, None)
    }

    fn claims() -> Claims {
        Claims {
            iss: ISSUER.into(),
            sub: InstallationId::parse("h_7xq2m9k4c8v1z6p3t5w0r2").unwrap(),
            aud: AUDIENCE.into(),
            iat: IAT,
            exp: IAT + MAX_LIFETIME_S,
            jti: Some("t_01JCA9QX0E5V".into()),
            name: HomeName::parse("k7f2q9").unwrap(),
            hub_key: pair(12).thumbprint(),
            licence: Licence {
                plan: "remote_link_monthly".into(),
                features: vec![Feature::RemoteAccess],
                paid_until: IAT + 30 * 86400,
                state: State::Active,
                grace_until: None,
                fair_use_bytes: Some(DEFAULT_FAIR_USE_BYTES),
            },
        }
    }

    /// A token signed by the licence keys of set `n`.
    fn issue(claims: &Claims, n: u8) -> Token {
        let unsigned = prepare(claims, EC_KID, ML_KID).unwrap();
        let e = ec(n).sign(unsigned.signing_input(Alg::Es384).as_bytes()).unwrap();
        let m = ml(n)
            .sign(unsigned.signing_input(Alg::MlDsa87).as_bytes())
            .unwrap();
        unsigned.assemble(&e, &m).unwrap()
    }

    fn token() -> Token {
        issue(&claims(), 11)
    }

    /// A token of any claims, signed by the right keys: what a service that
    /// ignores the schema, or someone with the keys, could send.
    fn raw(claims: &str) -> Token {
        let unsigned = Unsigned::new(TYPE, KeyUse::Licence, EC_KID, ML_KID, claims.as_bytes()).unwrap();
        let e = ec(11)
            .sign(unsigned.signing_input(Alg::Es384).as_bytes())
            .unwrap();
        let m = ml(11)
            .sign(unsigned.signing_input(Alg::MlDsa87).as_bytes())
            .unwrap();
        unsigned.assemble(&e, &m).unwrap()
    }

    #[test]
    fn round_trip() {
        let token = token();
        let verified = verify(&token, &keys(), ISSUER, IAT + 60).unwrap();
        assert_eq!(verified.claims, claims());
        assert!(verified.claims.has(&Feature::RemoteAccess));
        assert!(!verified.claims.has(&Feature::Voice));
        verify(&token, &keys(), ISSUER, IAT).unwrap();
        verify(&token, &keys(), ISSUER, IAT - CLOCK_SKEW_S).unwrap();
        verify(&token, &keys(), ISSUER, IAT + MAX_LIFETIME_S - 1).unwrap();
        assert!(is_token(&token));
        // Written out it is an object with two members.
        let json = serde_json::to_value(&token).unwrap();
        assert_eq!(json["signatures"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn an_expired_token_is_refused() {
        let token = token();
        assert_eq!(
            verify(&token, &keys(), ISSUER, IAT + MAX_LIFETIME_S),
            Err(LicenceError::Expired)
        );
        assert_eq!(LicenceError::Expired.refusal(), RefusedReason::TokenExpired);
        assert_eq!(
            verify_without_clock(&token, &keys(), ISSUER).unwrap().claims,
            claims()
        );
        assert_eq!(
            verify(&token, &keys(), ISSUER, IAT - CLOCK_SKEW_S - 1),
            Err(LicenceError::NotYetValid)
        );
    }

    #[test]
    fn a_token_with_one_half_missing_or_wrong_is_refused() {
        let token = token();
        for keep in 0..2 {
            let mut one = token.clone();
            one.signatures.remove(1 - keep);
            assert_eq!(verify(&one, &keys(), ISSUER, IAT), Err(LicenceError::Malformed));
        }
        // Other claims under the same signatures.
        let mut other = claims();
        other.licence.paid_until += 365 * 86400;
        let mut forged = token.clone();
        forged.payload = b64url(&serde_json::to_vec(&other).unwrap());
        assert_eq!(
            verify(&forged, &keys(), ISSUER, IAT),
            Err(LicenceError::Signature)
        );
        // One bit of either signature.
        for at in 0..2 {
            let mut forged = token.clone();
            let mut bytes = from_b64url(&forged.signatures[at].signature).unwrap();
            bytes[0] ^= 1;
            forged.signatures[at].signature = b64url(&bytes);
            assert_eq!(
                verify(&forged, &keys(), ISSUER, IAT),
                Err(LicenceError::Signature)
            );
        }
        // Signed by keys that are not the licence keys, all or half of them.
        assert_eq!(
            verify(&issue(&claims(), 12), &keys(), ISSUER, IAT),
            Err(LicenceError::Signature)
        );
        let mut halves = token.clone();
        halves.signatures[1] = issue(&claims(), 12).signatures[1].clone();
        assert_eq!(
            verify(&halves, &keys(), ISSUER, IAT),
            Err(LicenceError::Signature)
        );
        assert_eq!(LicenceError::Signature.refusal(), RefusedReason::TokenInvalid);
    }

    #[test]
    fn a_key_the_list_does_not_hold_is_refused() {
        assert_eq!(
            verify(&token(), &keys()[1..], ISSUER, IAT),
            Err(LicenceError::UnknownKey(EC_KID.into()))
        );
        assert_eq!(
            verify(&token(), &[], ISSUER, IAT),
            Err(LicenceError::UnknownKey(EC_KID.into()))
        );
        // A key of the right name and another use is no licence key.
        let answers = list(KeyUse::Answers, 11, None);
        assert!(matches!(
            verify(&token(), &answers, ISSUER, IAT),
            Err(LicenceError::UnknownKey(_))
        ));
    }

    #[test]
    fn a_wrong_issuer_audience_or_lifetime_is_refused() {
        assert_eq!(
            verify(&token(), &keys(), "https://api.brand.example", IAT),
            Err(LicenceError::Issuer)
        );
        let with = |change: &dyn Fn(&mut serde_json::Value)| {
            let mut value = serde_json::to_value(claims()).unwrap();
            change(&mut value);
            raw(&value.to_string())
        };
        let token = with(&|v| v["aud"] = "another".into());
        assert_eq!(verify(&token, &keys(), ISSUER, IAT), Err(LicenceError::Audience));
        let token = with(&|v| v["exp"] = (IAT + MAX_LIFETIME_S + 1).into());
        assert_eq!(verify(&token, &keys(), ISSUER, IAT), Err(LicenceError::Lifetime));
        let token = with(&|v| v["exp"] = IAT.into());
        assert_eq!(verify(&token, &keys(), ISSUER, IAT), Err(LicenceError::Lifetime));
        let token = with(&|v| v["exp"] = (IAT + 120).into());
        verify(&token, &keys(), ISSUER, IAT + 119).unwrap();
        let token = with(&|v| v["name"] = "Not A Name".into());
        assert_eq!(verify(&token, &keys(), ISSUER, IAT), Err(LicenceError::Malformed));
        let token = raw(r#"{"sub":"h_7xq2m9k4c8v1z6p3t5w0r2"}"#);
        assert_eq!(verify(&token, &keys(), ISSUER, IAT), Err(LicenceError::Malformed));
    }

    #[test]
    fn a_retired_key_is_refused_after_its_time() {
        let keys = list(KeyUse::Licence, 11, Some(IAT + 3600));
        verify(&token(), &keys, ISSUER, IAT + 3600).unwrap();
        assert_eq!(
            verify(&token(), &keys, ISSUER, IAT + 3601),
            Err(LicenceError::KeyExpired)
        );
    }

    #[test]
    fn a_reader_keeps_what_it_does_not_know() {
        let mut value = serde_json::to_value(claims()).unwrap();
        value["new_claim"] = serde_json::json!({ "anything": [1, 2, 3] });
        value["licence"]["features"] = serde_json::json!(["remote_access", "a_new_feature"]);
        value["licence"]["state"] = "paused".into();
        let verified = verify(&raw(&value.to_string()), &keys(), ISSUER, IAT).unwrap();
        assert!(verified.claims.has(&Feature::Other("a_new_feature".into())));
        assert_eq!(verified.claims.licence.state, State::Other("paused".into()));
    }

    #[test]
    fn the_relays_checks() {
        let claims = claims();
        assert_eq!(claims.admits_tunnel(pair(12).public()), Ok(()));
        assert_eq!(
            claims.admits_tunnel(pair(13).public()),
            Err(RefusedReason::KeyMismatch)
        );
        let mut other = claims.clone();
        other.licence.features = vec![Feature::Voice];
        assert_eq!(
            other.admits_tunnel(pair(12).public()),
            Err(RefusedReason::LicenceEnded)
        );
        let mut renewed = claims.clone();
        renewed.iat += 86400;
        renewed.exp += 86400;
        assert!(renewed.continues(&claims));
        let changed: [&dyn Fn(&mut Claims); 3] = [
            &|c| c.sub = InstallationId::parse("h_4wd9r1n6b3y8f5j2g7s0h4").unwrap(),
            &|c| c.name = HomeName::parse("w4n8c2tz").unwrap(),
            &|c| c.hub_key = pair(13).thumbprint(),
        ];
        for change in changed {
            let mut another = renewed.clone();
            change(&mut another);
            assert!(!another.continues(&claims));
        }
    }

    #[test]
    fn a_grace_token_ends_with_the_grace_period() {
        let mut grace = claims();
        grace.licence.state = State::Grace;
        assert_eq!(
            prepare(&grace, EC_KID, ML_KID),
            Err(LicenceError::NotIssuable("licence.grace_until"))
        );
        grace.licence.grace_until = Some(grace.exp - 1);
        assert_eq!(
            prepare(&grace, EC_KID, ML_KID),
            Err(LicenceError::NotIssuable("exp"))
        );
        grace.exp = grace.iat + 3600;
        grace.licence.grace_until = Some(grace.exp);
        let token = issue(&grace, 11);
        verify(&token, &keys(), ISSUER, grace.exp - 1).unwrap();
        assert_eq!(
            verify(&token, &keys(), ISSUER, grace.exp),
            Err(LicenceError::Expired)
        );
    }

    #[test]
    fn the_largest_token_fits() {
        let largest = Claims {
            iss: format!("https://{}", "a".repeat(255 - 8)),
            sub: InstallationId::parse(&format!("h_{}", "a".repeat(40))).unwrap(),
            aud: AUDIENCE.into(),
            iat: u64::MAX - MAX_LIFETIME_S,
            exp: u64::MAX,
            jti: Some("j".repeat(64)),
            name: HomeName::parse(&"a".repeat(crate::name::NAME_MAX)).unwrap(),
            hub_key: pair(12).thumbprint(),
            licence: Licence {
                plan: format!("p{}", "_".repeat(31)),
                features: vec![
                    Feature::RemoteAccess,
                    Feature::PushNotifications,
                    Feature::OffsiteBackup,
                    Feature::Voice,
                    Feature::AiDrafts,
                ],
                paid_until: u64::MAX,
                state: State::Grace,
                grace_until: Some(u64::MAX),
                fair_use_bytes: Some(u64::MAX),
            },
        };
        let unsigned = prepare(&largest, EC_KID, ML_KID).unwrap();
        for alg in Alg::BOTH {
            assert!(unsigned.signing_input(alg).len() <= MAX_SIGNING_INPUT_LEN);
        }
        let token = issue(&largest, 11);
        assert!(token.written_len() <= MAX_TOKEN_LEN, "{}", token.written_len());
        assert!(is_token(&token));
    }

    #[test]
    fn the_service_cannot_issue_what_the_schema_forbids() {
        let cannot = |change: &dyn Fn(&mut Claims), claim: &'static str| {
            let mut claims = claims();
            change(&mut claims);
            assert_eq!(
                prepare(&claims, EC_KID, ML_KID),
                Err(LicenceError::NotIssuable(claim))
            );
        };
        cannot(&|c| c.iss = "api.brand.test".into(), "iss");
        cannot(&|c| c.aud = "someone".into(), "aud");
        cannot(&|c| c.exp = c.iat + MAX_LIFETIME_S + 1, "exp");
        cannot(&|c| c.jti = Some(String::new()), "jti");
        cannot(&|c| c.licence.plan = "Cloud".into(), "licence.plan");
        cannot(&|c| c.licence.features.clear(), "licence.features");
        cannot(
            &|c| c.licence.state = State::Other("paused".into()),
            "licence.state",
        );
        assert_eq!(
            prepare(&claims(), "lic-2026-11", ML_KID),
            Err(LicenceError::NotIssuable("kid"))
        );
        assert_eq!(
            prepare(&claims(), "ans-ec-2027-01", ML_KID),
            Err(LicenceError::NotIssuable("kid"))
        );
    }

    #[test]
    fn installation_ids() {
        assert!(InstallationId::parse("h_7xq2m9k4c8v1z6p3t5w0r2").is_some());
        assert!(InstallationId::parse("h_short").is_none());
        assert!(InstallationId::parse("x_7xq2m9k4c8v1z6p3t5w0r2").is_none());
        assert!(InstallationId::parse("h_7XQ2M9K4C8V1Z6P3T5W0R2").is_none());
        assert!(serde_json::from_str::<InstallationId>("\"h_short\"").is_err());
    }
}
