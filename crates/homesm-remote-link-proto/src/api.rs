//! The bodies of the account service's calls (`contracts/remote-link/openapi.yaml`),
//! the paths, the limits and the error codes with their statuses.
//!
//! Decoding is tolerant: a reader ignores a field it does not know, so a
//! newer service can say more to an older home. What a value must hold beyond
//! its type is asked by each body's `check`, which names the field that
//! breaks its rule.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use crate::key::{EcPublicKey, PublicPair, Thumbprint};
use crate::licence::{InstallationId, Token, is_token};
use crate::name::{GroupId, HomeName};
use crate::text::{is_b64url_text, is_host, is_uri};

/// The account service's address unless a program is told another.
pub const DEFAULT_BASE: &str = "https://api.home-sm.com/v1";

/// The paths of the calls, under the service's base address.
pub mod path {
    use super::Code;

    pub const LINK_CODES: &str = "/link-codes";
    pub const TOKENS: &str = "/tokens";
    pub const SERVICES: &str = "/services";
    pub const UNLINK: &str = "/unlink";
    pub const KEYS: &str = "/keys";
    pub const RELAYS_ENROL: &str = "/relays/enrol";
    pub const RELAYS_USAGE: &str = "/relays/usage";
    pub const STRIPE_EVENTS: &str = "/stripe/events";
    pub const HEALTH: &str = "/health";

    /// `/link-codes/{code}/wait`.
    pub fn wait(code: &Code) -> String {
        format!("{LINK_CODES}/{code}/wait")
    }
}

/// The most bytes of the body of a home's call, and of a relay's enrolment.
pub const MAX_BODY: usize = 16 * 1024;
/// The most bytes of an answer of the account service that a home or a
/// relay reads: the signed list of keys is the largest.
pub const MAX_ANSWER: usize = 160 * 1024;
/// The most bytes of a usage report.
pub const MAX_USAGE_BODY: usize = 512 * 1024;
/// The most bytes of a Stripe event.
pub const MAX_STRIPE_BODY: usize = 256 * 1024;
/// How long a link code is valid, in seconds: 15 minutes.
pub const LINK_CODE_LIFETIME_S: u64 = 15 * 60;
/// Link codes a home may ask for in an hour.
pub const LINK_CODES_PER_HOUR: u32 = 5;
/// How long a wait is held unless the service is set otherwise, in seconds.
/// The service announces the time it holds in `wait_s`, and holds less where
/// what stands in front of it ends a silent connection sooner.
pub const DEFAULT_WAIT_S: u32 = 55;
/// The longest wait the service may announce, in seconds.
pub const MAX_WAIT_S: u32 = 300;
/// How often a home renews its token, in seconds: once a day.
pub const TOKEN_RENEWAL_S: u64 = 24 * 3600;
/// How often a home asks again because a person opened its Remote Link page: at
/// most once in this many seconds.
pub const ASK_AGAIN_S: u64 = 60;
/// The most relays in a group's list.
pub const MAX_RELAYS: usize = 4;
/// The most installations in one usage report.
pub const MAX_USAGE_ENTRIES: usize = 5000;
/// How often a relay reports usage, in seconds: every hour.
pub const USAGE_REPORT_S: u64 = 3600;
/// How long a sign-in code of the account pages is valid, in seconds: 10 minutes.
pub const EMAIL_CODE_LIFETIME_S: u64 = 10 * 60;
/// How long before its certificate expires a home starts to renew it, in
/// seconds: 30 days.
pub const CERTIFICATE_RENEWAL_BEFORE_S: u64 = 30 * 24 * 3600;

/// A value of a body that breaks its rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Invalid {
    /// A JSON Pointer to the value.
    pub field: &'static str,
    /// What is wrong with it, in English, for logs.
    pub reason: &'static str,
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.field, self.reason)
    }
}

impl std::error::Error for Invalid {}

fn invalid(field: &'static str, reason: &'static str) -> Result<(), Invalid> {
    Err(Invalid { field, reason })
}

/// A link code: eight capital letters in two groups, `WDJB-MJHT`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Code(String);

impl Code {
    /// From its text, checked against the contract's pattern.
    pub fn parse(text: &str) -> Option<Self> {
        let b = text.as_bytes();
        (b.len() == 9
            && b.iter().enumerate().all(|(i, c)| {
                if i == 4 {
                    *c == b'-'
                } else {
                    c.is_ascii_uppercase()
                }
            }))
        .then(|| Code(text.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for Code {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Code {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).ok_or_else(|| serde::de::Error::custom("not a link code"))
    }
}

/// `POST /link-codes`, the request: a home introduces its hub key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkCodeRequest {
    /// The public form of the home's pair. The call is signed with both halves.
    pub public_key: PublicPair,
    /// What the people of the home call it.
    pub home_name: String,
    /// HomeSM's version on the machine.
    pub version: String,
    /// The machine's model.
    pub model: String,
    /// The installation's id, when this home's data was linked before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installation: Option<InstallationId>,
}

impl LinkCodeRequest {
    pub fn check(&self) -> Result<(), Invalid> {
        if !(1..=64).contains(&self.home_name.chars().count()) {
            return invalid("/home_name", "1 to 64 characters");
        }
        if !(1..=32).contains(&self.version.chars().count()) {
            return invalid("/version", "1 to 32 characters");
        }
        if !(1..=64).contains(&self.model.chars().count()) {
            return invalid("/model", "1 to 64 characters");
        }
        Ok(())
    }
}

/// `POST /link-codes`, the answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkCode {
    pub code: Code,
    /// The address the person opens: the account pages' `/link/<code>`.
    pub link: String,
    /// When the code ends, seconds since 1970.
    pub ends_at: u64,
    /// How long a wait is held before it answers `waiting`, in seconds.
    pub wait_s: u32,
}

impl LinkCode {
    pub fn check(&self) -> Result<(), Invalid> {
        if !is_uri(&self.link) {
            return invalid("/link", "an address of at most 255 characters");
        }
        if !(1..=MAX_WAIT_S).contains(&self.wait_s) {
            return invalid("/wait_s", "1 to 300");
        }
        Ok(())
    }
}

/// `GET /link-codes/{code}/wait`, the answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum WaitAnswer {
    /// The person has not linked the home yet; the home calls again.
    Waiting,
    /// The home is linked.
    Linked(Linked),
}

/// What a home learns when it is linked: the first licence token, and
/// nothing else. The answer is not signed, the token is: a home takes its
/// installation and its name from the token, and its address, its group and
/// its relays from the signed `GET /services`, which it asks at once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Linked {
    /// The first licence token.
    pub token: Token,
}

impl Linked {
    pub fn check(&self) -> Result<(), Invalid> {
        if !is_token(&self.token) {
            return invalid("/token", "a licence token");
        }
        Ok(())
    }
}

/// One relay of a group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Relay {
    /// The relay's short name: `a.eu1`.
    pub id: String,
    /// Its host name.
    pub host: String,
    pub port: u16,
    /// The thumbprint of the relay's pair: the only pair the home accepts a
    /// tunnel to this relay with, checked on the relay's proof.
    pub key: Thumbprint,
    /// The pair's P-384 half: the one key whose certificate the home's TLS
    /// takes from this relay, so that another server fails in the handshake.
    pub ec: EcPublicKey,
}

fn is_relay_id(text: &str) -> bool {
    text.len() <= 32 && is_host(text)
}

fn check_relays(relays: &[Relay]) -> Result<(), Invalid> {
    if relays.is_empty() || relays.len() > MAX_RELAYS {
        return invalid("/relays", "1 to 4 relays");
    }
    for relay in relays {
        if !is_relay_id(&relay.id) {
            return invalid("/relays", "a relay's id");
        }
        if !is_host(&relay.host) {
            return invalid("/relays", "a relay's host");
        }
        if relay.port == 0 {
            return invalid("/relays", "a relay's port");
        }
    }
    Ok(())
}

/// `POST /tokens`, the answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenAnswer {
    /// A licence token.
    pub token: Token,
}

impl TokenAnswer {
    pub fn check(&self) -> Result<(), Invalid> {
        if !is_token(&self.token) {
            return invalid("/token", "a licence token");
        }
        Ok(())
    }
}

/// What a `GET /services` answer holds: where a linked home connects. The
/// answer itself is a signed document ([`crate::answers`]) whose claims
/// carry these members beside `iss`, `sub`, `iat` and `exp`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Services {
    /// The home's public host name: `k7f2q9.mybrand.example`. Its first
    /// label is the token's `name`. The home's address is `https://` and
    /// this name, and its certificate is for it.
    pub host: String,
    pub group: GroupId,
    /// Every relay of the group; the home keeps a tunnel to each.
    pub relays: Vec<Relay>,
    pub acme: Acme,
    /// The account pages.
    pub account: String,
}

impl Services {
    pub fn check(&self) -> Result<(), Invalid> {
        if !is_host(&self.host) || !self.host.contains('.') {
            return invalid("/host", "a host name under a domain");
        }
        check_relays(&self.relays)?;
        if !is_uri(&self.acme.directory) {
            return invalid("/acme/directory", "an address of at most 255 characters");
        }
        if self.acme.fallback.as_ref().is_some_and(|f| !is_uri(f)) {
            return invalid("/acme/fallback", "an address of at most 255 characters");
        }
        if !is_uri(&self.account) {
            return invalid("/account", "an address of at most 255 characters");
        }
        Ok(())
    }
}

/// Whether `host` is the home `name` under a domain: `<name>.<domain>`, a
/// host name of at least two labels after the name's.
pub fn is_host_of(host: &str, name: &HomeName) -> bool {
    host.strip_prefix(name.as_str())
        .and_then(|rest| rest.strip_prefix('.'))
        .is_some_and(|domain| is_host(domain) && domain.contains('.'))
        && is_host(host)
}

/// The certificate authorities a home orders its certificate from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Acme {
    /// The ACME directory of the first authority.
    pub directory: String,
    /// A second authority's, used when the first refuses or does not answer.
    /// Like the first, it must take a new account with nothing but the
    /// account's key: the contract carries no binding to an account of the
    /// authority's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
}

/// `POST /relays/enrol`, the request: a relay introduces its key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnrolRequest {
    /// The one-time enrolment code the operator made for this relay.
    pub code: String,
    /// The public form of the relay's pair. The call is signed with both halves.
    pub public_key: PublicPair,
    pub group: GroupId,
    pub host: String,
    /// The port homes and visitors reach the relay on; 443 when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

impl EnrolRequest {
    pub fn check(&self) -> Result<(), Invalid> {
        if !is_opaque_id(&self.code) {
            return invalid("/code", "16 to 64 letters, digits, hyphens and underscores");
        }
        if !is_host(&self.host) {
            return invalid("/host", "a host name");
        }
        if self.port == Some(0) {
            return invalid("/port", "1 to 65535");
        }
        Ok(())
    }
}

/// 16 to 64 characters of the base64url alphabet: an enrolment code, a
/// usage report's id.
fn is_opaque_id(text: &str) -> bool {
    (16..=64).contains(&text.len()) && is_b64url_text(text)
}

/// `POST /relays/enrol`, the answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Enrolled {
    /// The relay's short name in `GET /services`.
    pub id: String,
}

impl Enrolled {
    pub fn check(&self) -> Result<(), Invalid> {
        if !is_relay_id(&self.id) {
            return invalid("/id", "a relay's id");
        }
        Ok(())
    }
}

/// `POST /relays/usage`, the request: what a relay carried since its last report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageReport {
    /// The report's own id, random, the same when the report is sent again.
    pub id: String,
    /// The start of what the report covers, seconds since 1970.
    pub from: u64,
    /// The end of what the report covers.
    pub to: u64,
    pub usage: Vec<Usage>,
}

impl UsageReport {
    pub fn check(&self) -> Result<(), Invalid> {
        if !is_opaque_id(&self.id) {
            return invalid("/id", "16 to 64 letters, digits, hyphens and underscores");
        }
        if self.to < self.from {
            return invalid("/to", "not before from");
        }
        if self.usage.len() > MAX_USAGE_ENTRIES {
            return invalid("/usage", "at most 5000 installations");
        }
        Ok(())
    }
}

/// One installation's part of a usage report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub installation: InstallationId,
    /// Bytes passed for the home's visitors, both ways together.
    pub bytes: u64,
    /// Visitor connections passed to the home.
    pub connections: u64,
}

/// `POST /relays/usage`, the answer: the month's bytes of every installation
/// the report named, over all relays, this report included.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageAnswer {
    pub totals: Vec<UsageTotal>,
}

/// One installation's bytes in the calendar month.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageTotal {
    pub installation: InstallationId,
    pub bytes: u64,
}

/// `POST /stripe/events`, the request: what the service reads first of
/// Stripe's event. The rest of the event is Stripe's and is not named here;
/// the signature is checked over the body's bytes as they came.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StripeEvent {
    /// The event's id; the service handles an id once.
    pub id: String,
    /// The event's type: `invoice.paid`.
    #[serde(rename = "type")]
    pub kind: String,
    /// When Stripe made the event, seconds since 1970.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<u64>,
    /// The object the event is about, as Stripe sent it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// `POST /stripe/events`, the answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StripeAnswer {
    /// False for an event seen before, and for a type the service does not act on.
    pub handled: bool,
}

/// `GET /health`, the answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Health {
    /// `ok`.
    pub status: String,
    /// The commit the service was built from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
}

impl Health {
    /// The body of a service that works.
    pub fn ok(build: Option<&str>) -> Self {
        Health {
            status: "ok".into(),
            build: build.map(str::to_string),
        }
    }

    pub fn is_ok(&self) -> bool {
        self.status == "ok"
    }
}

/// The body of every answer that is an error: the shape the home's own API
/// uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Error {
    pub error: ErrorBody,
}

/// What went wrong.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: ErrorCode,
    /// English, for logs; the home shows its own text for the code.
    pub message: String,
    /// With `bad_request`: a JSON Pointer to the place in the request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// With `too_many_requests` and `service_unavailable`: not before this many seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_s: Option<u64>,
    /// With `signature_expired`: the service's time, seconds since 1970.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub now: Option<u64>,
    /// With `licence_ended`: the licence's state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<EndedState>,
}

impl Error {
    /// An error of `code` with a message for logs.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Error {
            error: ErrorBody {
                code,
                message: message.into(),
                field: None,
                retry_after_s: None,
                now: None,
                state: None,
            },
        }
    }

    /// `bad_request` for a value that breaks its rule.
    pub fn invalid(invalid: Invalid) -> Self {
        let mut error = Self::new(ErrorCode::BadRequest, invalid.to_string());
        error.error.field = Some(invalid.field.to_string());
        error
    }

    /// `signature_expired`, with the service's time.
    pub fn signature_expired(now: u64) -> Self {
        let mut error = Self::new(
            ErrorCode::SignatureExpired,
            "created is more than 5 minutes from the service's time",
        );
        error.error.now = Some(now);
        error
    }

    /// `licence_ended`, with the licence's state.
    pub fn licence_ended(state: EndedState) -> Self {
        let mut error = Self::new(
            ErrorCode::LicenceEnded,
            "the home has no licence that gives a token",
        );
        error.error.state = Some(state);
        error
    }

    /// The same error, asking the caller to wait.
    pub fn retry_after(mut self, seconds: u64) -> Self {
        self.error.retry_after_s = Some(seconds);
        self
    }

    /// The HTTP status the error is answered with.
    pub fn status(&self) -> u16 {
        self.error.code.status()
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.error.code, self.error.message)
    }
}

impl std::error::Error for Error {}

/// The error codes of the account service. A reader keeps a code it does not
/// know as it came.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ErrorCode {
    BadRequest,
    SignatureInvalid,
    SignatureExpired,
    NonceReused,
    UnknownKey,
    Forbidden,
    NotFound,
    CodeEnded,
    LicenceEnded,
    TooLarge,
    TooManyRequests,
    Internal,
    ServiceUnavailable,
    Other(String),
}

impl ErrorCode {
    /// Every code the contract names.
    pub const ALL: [ErrorCode; 13] = [
        ErrorCode::BadRequest,
        ErrorCode::SignatureInvalid,
        ErrorCode::SignatureExpired,
        ErrorCode::NonceReused,
        ErrorCode::UnknownKey,
        ErrorCode::Forbidden,
        ErrorCode::NotFound,
        ErrorCode::CodeEnded,
        ErrorCode::LicenceEnded,
        ErrorCode::TooLarge,
        ErrorCode::TooManyRequests,
        ErrorCode::Internal,
        ErrorCode::ServiceUnavailable,
    ];

    pub fn as_str(&self) -> &str {
        match self {
            ErrorCode::BadRequest => "bad_request",
            ErrorCode::SignatureInvalid => "signature_invalid",
            ErrorCode::SignatureExpired => "signature_expired",
            ErrorCode::NonceReused => "nonce_reused",
            ErrorCode::UnknownKey => "unknown_key",
            ErrorCode::Forbidden => "forbidden",
            ErrorCode::NotFound => "not_found",
            ErrorCode::CodeEnded => "code_ended",
            ErrorCode::LicenceEnded => "licence_ended",
            ErrorCode::TooLarge => "too_large",
            ErrorCode::TooManyRequests => "too_many_requests",
            ErrorCode::Internal => "internal",
            ErrorCode::ServiceUnavailable => "service_unavailable",
            ErrorCode::Other(text) => text,
        }
    }

    /// The HTTP status that goes with the code; 500 for a code this crate
    /// does not know.
    pub fn status(&self) -> u16 {
        match self {
            ErrorCode::BadRequest => 400,
            ErrorCode::SignatureInvalid
            | ErrorCode::SignatureExpired
            | ErrorCode::NonceReused
            | ErrorCode::UnknownKey => 401,
            ErrorCode::Forbidden => 403,
            ErrorCode::NotFound => 404,
            ErrorCode::CodeEnded | ErrorCode::LicenceEnded => 410,
            ErrorCode::TooLarge => 413,
            ErrorCode::TooManyRequests => 429,
            ErrorCode::Internal | ErrorCode::Other(_) => 500,
            ErrorCode::ServiceUnavailable => 503,
        }
    }
}

impl From<String> for ErrorCode {
    fn from(text: String) -> Self {
        match ErrorCode::ALL.into_iter().find(|code| code.as_str() == text) {
            Some(code) => code,
            None => ErrorCode::Other(text),
        }
    }
}

/// The state of a licence that gives no token.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum EndedState {
    /// The home has no licence.
    None,
    /// A paid period or a grace period ran out, or the licence was cancelled.
    Ended,
    Other(String),
}

impl EndedState {
    pub fn as_str(&self) -> &str {
        match self {
            EndedState::None => "none",
            EndedState::Ended => "ended",
            EndedState::Other(text) => text,
        }
    }
}

impl From<String> for EndedState {
    fn from(text: String) -> Self {
        match text.as_str() {
            "none" => EndedState::None,
            "ended" => EndedState::Ended,
            _ => EndedState::Other(text),
        }
    }
}

crate::text::text_serde!(ErrorCode, EndedState);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::key::tests::pair;
    use serde_json::json;

    /// A token of the right shape; nothing here verifies it.
    fn a_token() -> Token {
        serde_json::from_value(json!({ "payload": "e30", "signatures": [
            { "protected": "e30", "signature": "c2ln" }, { "protected": "e30", "signature": "c2ln" } ] }))
        .unwrap()
    }

    fn relay() -> Relay {
        Relay {
            id: "a.eu1".into(),
            host: "a.eu1.relay.brand.example".into(),
            port: 443,
            key: pair(31).thumbprint(),
            ec: pair(31).public().ec().clone(),
        }
    }

    fn installation() -> InstallationId {
        InstallationId::parse("h_7xq2m9k4c8v1z6p3t5w0r2").unwrap()
    }

    #[test]
    fn a_homes_host() {
        let name = HomeName::parse("k7f2q9").unwrap();
        assert!(is_host_of("k7f2q9.mybrand.example", &name));
        assert!(is_host_of("k7f2q9.eu2.mybrand.example", &name));
        assert!(!is_host_of("k7f2q9x.mybrand.example", &name));
        assert!(!is_host_of("k7f2q9.example", &name));
        assert!(!is_host_of("k7f2q9", &name));
        assert!(!is_host_of("a.k7f2q9.mybrand.example", &name));
        assert!(!is_host_of("k7f2q9.Mybrand.example", &name));
    }

    #[test]
    fn link_codes() {
        assert_eq!(Code::parse("WDJB-MJHT").unwrap().as_str(), "WDJB-MJHT");
        for bad in [
            "wdjb-mjht",
            "WDJBMJHT",
            "WDJB-MJH",
            "WDJB-MJHTX",
            "WDJ8-MJHT",
            "WDJB_MJHT",
            "",
        ] {
            assert!(Code::parse(bad).is_none(), "{bad}");
        }
        assert!(serde_json::from_value::<Code>(json!("WDJB-MJHT")).is_ok());
        assert!(serde_json::from_value::<Code>(json!("nope")).is_err());
        assert_eq!(
            path::wait(&Code::parse("WDJB-MJHT").unwrap()),
            "/link-codes/WDJB-MJHT/wait"
        );
    }

    #[test]
    fn a_link_request_is_checked_field_by_field() {
        let good = LinkCodeRequest {
            public_key: pair(32).public().clone(),
            home_name: "Our home".into(),
            version: "0.5.0".into(),
            model: "SMHUB".into(),
            installation: None,
        };
        assert_eq!(good.check(), Ok(()));
        let json = serde_json::to_value(&good).unwrap();
        assert!(json.get("installation").is_none());
        assert_eq!(
            serde_json::from_value::<LinkCodeRequest>(json.clone()).unwrap(),
            good
        );
        let field = |r: LinkCodeRequest| r.check().unwrap_err().field;
        assert_eq!(
            field(LinkCodeRequest {
                home_name: String::new(),
                ..good.clone()
            }),
            "/home_name"
        );
        assert_eq!(
            field(LinkCodeRequest {
                home_name: "x".repeat(65),
                ..good.clone()
            }),
            "/home_name"
        );
        // Characters are counted, not bytes: 64 letters with accents fit.
        assert_eq!(
            LinkCodeRequest {
                home_name: "\u{e9}".repeat(64),
                ..good.clone()
            }
            .check(),
            Ok(())
        );
        assert_eq!(
            field(LinkCodeRequest {
                version: "v".repeat(33),
                ..good.clone()
            }),
            "/version"
        );
        assert_eq!(
            field(LinkCodeRequest {
                model: String::new(),
                ..good.clone()
            }),
            "/model"
        );
        // A key that is no key, an installation id that is none: refused when read.
        let mut bad = json.clone();
        bad["public_key"] = json!("AAAA");
        assert!(serde_json::from_value::<LinkCodeRequest>(bad).is_err());
        let mut bad = json.clone();
        bad["installation"] = json!("h_1");
        assert!(serde_json::from_value::<LinkCodeRequest>(bad).is_err());
        let mut more = json;
        more["something_new"] = json!(true);
        assert_eq!(serde_json::from_value::<LinkCodeRequest>(more).unwrap(), good);
    }

    #[test]
    fn the_wait_answer_has_two_forms() {
        assert_eq!(
            serde_json::from_value::<WaitAnswer>(json!({ "state": "waiting" })).unwrap(),
            WaitAnswer::Waiting
        );
        assert_eq!(
            serde_json::to_value(WaitAnswer::Waiting).unwrap(),
            json!({ "state": "waiting" })
        );
        let linked = Linked { token: a_token() };
        assert_eq!(linked.check(), Ok(()));
        let json = serde_json::to_value(WaitAnswer::Linked(linked.clone())).unwrap();
        assert_eq!(json["state"], "linked");
        assert_eq!(json.as_object().unwrap().len(), 2);
        assert_eq!(
            serde_json::from_value::<WaitAnswer>(json).unwrap(),
            WaitAnswer::Linked(linked.clone())
        );
        assert!(serde_json::from_value::<WaitAnswer>(json!({ "state": "paid" })).is_err());
        assert!(serde_json::from_value::<WaitAnswer>(json!({ "state": "linked" })).is_err());
        assert_eq!(
            Linked {
                token: crate::jws::Jws {
                    payload: "e30".into(),
                    signatures: Vec::new(),
                },
            }
            .check()
            .unwrap_err()
            .field,
            "/token"
        );
    }

    #[test]
    fn services_and_relays() {
        let good = Services {
            host: "k7f2q9.mybrand.example".into(),
            group: GroupId::parse("eu1").unwrap(),
            relays: vec![
                relay(),
                Relay {
                    id: "b.eu1".into(),
                    host: "b.eu1.relay.brand.example".into(),
                    ..relay()
                },
            ],
            acme: Acme {
                directory: "https://acme.example/directory".into(),
                fallback: None,
            },
            account: "https://account.brand.example".into(),
        };
        assert_eq!(good.check(), Ok(()));
        let field = |s: Services| s.check().unwrap_err().field;
        for host in ["k7f2q9", "K7f2q9.mybrand.example", ""] {
            assert_eq!(
                field(Services {
                    host: host.into(),
                    ..good.clone()
                }),
                "/host"
            );
        }
        assert_eq!(
            field(Services {
                relays: vec![Relay {
                    host: "Not A Host".into(),
                    ..relay()
                }],
                ..good.clone()
            }),
            "/relays"
        );
        assert_eq!(
            field(Services {
                relays: vec![Relay {
                    id: String::new(),
                    ..relay()
                }],
                ..good.clone()
            }),
            "/relays"
        );
        assert_eq!(
            field(Services {
                relays: vec![Relay { port: 0, ..relay() }],
                ..good.clone()
            }),
            "/relays"
        );
        assert_eq!(
            field(Services {
                account: "account".into(),
                ..good.clone()
            }),
            "/account"
        );
        let acme = Acme {
            directory: "nowhere".into(),
            fallback: None,
        };
        assert_eq!(field(Services { acme, ..good.clone() }), "/acme/directory");
        let acme = Acme {
            directory: "https://acme.example/directory".into(),
            fallback: Some("nowhere".into()),
        };
        assert_eq!(field(Services { acme, ..good.clone() }), "/acme/fallback");
        let json = serde_json::to_value(&good).unwrap();
        assert!(json["acme"].get("fallback").is_none());
        assert_eq!(serde_json::from_value::<Services>(json).unwrap(), good);
    }

    #[test]
    fn a_relays_bodies() {
        let enrol = EnrolRequest {
            code: "example-enrolment-code-0001".into(),
            public_key: pair(33).public().clone(),
            group: GroupId::parse("eu1").unwrap(),
            host: "a.eu1.relay.brand.example".into(),
            port: None,
        };
        assert_eq!(enrol.check(), Ok(()));
        assert_eq!(
            EnrolRequest {
                code: "short".into(),
                ..enrol.clone()
            }
            .check()
            .unwrap_err()
            .field,
            "/code"
        );
        assert_eq!(
            EnrolRequest {
                code: "has spaces in the code".into(),
                ..enrol.clone()
            }
            .check()
            .unwrap_err()
            .field,
            "/code"
        );
        assert_eq!(
            EnrolRequest {
                host: "A".into(),
                ..enrol.clone()
            }
            .check()
            .unwrap_err()
            .field,
            "/host"
        );
        assert_eq!(
            EnrolRequest {
                port: Some(0),
                ..enrol
            }
            .check()
            .unwrap_err()
            .field,
            "/port"
        );
        assert_eq!(Enrolled { id: "a.eu1".into() }.check(), Ok(()));
        assert_eq!(Enrolled { id: "x".repeat(33) }.check().unwrap_err().field, "/id");

        let usage = Usage {
            installation: installation(),
            bytes: 73_400_320,
            connections: 41,
        };
        let report = UsageReport {
            id: "0123456789abcdef".into(),
            from: 100,
            to: 3700,
            usage: vec![usage.clone()],
        };
        assert_eq!(report.check(), Ok(()));
        assert_eq!(
            UsageReport {
                id: "short".into(),
                ..report.clone()
            }
            .check()
            .unwrap_err()
            .field,
            "/id"
        );
        assert_eq!(
            UsageReport {
                to: 99,
                ..report.clone()
            }
            .check()
            .unwrap_err()
            .field,
            "/to"
        );
        let many = UsageReport {
            usage: vec![usage; MAX_USAGE_ENTRIES + 1],
            ..report.clone()
        };
        assert_eq!(many.check().unwrap_err().field, "/usage");
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(serde_json::from_value::<UsageReport>(json).unwrap(), report);
        assert!(
            serde_json::from_value::<Usage>(
                json!({ "installation": "h_7xq2m9k4c8v1z6p3t5w0r2", "bytes": -1, "connections": 0 })
            )
            .is_err()
        );
    }

    #[test]
    fn errors_carry_their_status_and_their_extras() {
        let statuses = [400, 401, 401, 401, 401, 403, 404, 410, 410, 413, 429, 500, 503];
        for (code, status) in ErrorCode::ALL.iter().zip(statuses) {
            assert_eq!(code.status(), status, "{code}");
            let json = serde_json::to_value(Error::new(code.clone(), "why")).unwrap();
            assert_eq!(
                json,
                json!({ "error": { "code": code.as_str(), "message": "why" } })
            );
            assert_eq!(serde_json::from_value::<Error>(json).unwrap().error.code, *code);
            assert_eq!(ErrorCode::from(code.as_str().to_string()), *code);
        }
        let error = Error::invalid(Invalid {
            field: "/version",
            reason: "1 to 32 characters",
        });
        assert_eq!(
            serde_json::to_value(&error).unwrap()["error"]["field"],
            "/version"
        );
        assert_eq!(error.status(), 400);
        assert_eq!(error.to_string(), "bad_request: /version: 1 to 32 characters");
        let error = Error::signature_expired(1_794_009_600);
        assert_eq!(
            serde_json::to_value(&error).unwrap()["error"]["now"],
            1_794_009_600u64
        );
        let error = Error::licence_ended(EndedState::Ended);
        assert_eq!(serde_json::to_value(&error).unwrap()["error"]["state"], "ended");
        assert_eq!(error.status(), 410);
        let error = Error::new(ErrorCode::TooManyRequests, "5 link codes an hour").retry_after(1800);
        assert_eq!(
            serde_json::to_value(&error).unwrap()["error"]["retry_after_s"],
            1800
        );
        // A code and a state of a newer service are kept as they came.
        let newer =
            json!({ "error": { "code": "account_closed", "message": "m", "state": "paused", "more": 1 } });
        let error: Error = serde_json::from_value(newer).unwrap();
        assert_eq!(error.error.code, ErrorCode::Other("account_closed".into()));
        assert_eq!(error.error.state, Some(EndedState::Other("paused".into())));
        assert_eq!(error.status(), 500);
        assert_eq!(
            serde_json::to_value(&error).unwrap()["error"]["code"],
            "account_closed"
        );
    }

    #[test]
    fn the_small_bodies() {
        assert!(Health::ok(None).is_ok());
        assert_eq!(
            serde_json::to_value(Health::ok(Some("a1b2c3d"))).unwrap(),
            json!({ "status": "ok", "build": "a1b2c3d" })
        );
        assert!(
            !Health {
                status: "starting".into(),
                build: None,
            }
            .is_ok()
        );
        assert_eq!(TokenAnswer { token: a_token() }.check(), Ok(()));
        let mut one = a_token();
        one.signatures.pop();
        assert_eq!(TokenAnswer { token: one }.check().unwrap_err().field, "/token");
        let code = LinkCode {
            code: Code::parse("WDJB-MJHT").unwrap(),
            link: "https://account.brand.example/link/WDJB-MJHT".into(),
            ends_at: 1,
            wait_s: DEFAULT_WAIT_S,
        };
        assert_eq!(code.check(), Ok(()));
        assert_eq!(
            LinkCode {
                wait_s: 0,
                ..code.clone()
            }
            .check()
            .unwrap_err()
            .field,
            "/wait_s"
        );
        assert_eq!(
            LinkCode {
                link: "link".into(),
                ..code
            }
            .check()
            .unwrap_err()
            .field,
            "/link"
        );
        let event: StripeEvent = serde_json::from_value(json!({
            "id": "evt_example_0001", "object": "event", "type": "invoice.paid", "created": 5, "data": { "object": { "id": "in_1" } }
        }))
        .unwrap();
        assert_eq!(event.kind, "invoice.paid");
        assert_eq!(event.data.unwrap()["object"]["id"], "in_1");
        assert_eq!(
            serde_json::to_value(StripeAnswer { handled: false }).unwrap(),
            json!({ "handled": false })
        );
    }
}
