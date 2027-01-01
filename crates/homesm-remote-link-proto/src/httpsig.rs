//! The signatures on every call a home or a relay makes to the account
//! service: HTTP Message Signatures (RFC 9421) in one profile, two
//! signatures in every call, one by each half of the caller's pair.
//!
//! - `sig1` is `ecdsa-p384-sha384` (r and s, 96 bytes); `sig2` is
//!   `ml-dsa-65` (ML-DSA.Sign, empty context). Neither `Signature-Input`
//!   names an algorithm: the profile leaves no choice.
//! - Both cover the same components with the same `created`, `keyid` (the
//!   pair's thumbprint) and `nonce`, so both are made over the same
//!   signature base. A verifier refuses a call where they differ, and one
//!   where either signature is missing or does not verify.
//! - The components are `"@method"` and `"@target-uri"`, and for a request
//!   with a body `"content-digest"` and `"content-type"` after them.
//! - The parameters are `created`, `keyid` (the signing key's thumbprint) and
//!   `nonce`, and no others.
//! - `Content-Digest` (RFC 9530) is `sha-256=:<base64>:`.
//!
//! A caller signs with [`sign`]. The service reads the two header fields with
//! [`parse`], finds the pair `keyid` names, and checks with [`verify`], which
//! also compares `created` with the time it is given. Remembering nonces is
//! the service's part, once for the call: it refuses a nonce it saw from the
//! same pair within [`NONCE_KEPT_S`].

use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha256};

use crate::api::ErrorCode;
use crate::key::{EC_SIGNATURE_LEN, PAIR_ML, PublicPair, SigningPair, Thumbprint};
use crate::text::{b64url, is_b64url_text};

/// The label of the P-384 half's signature in `Signature-Input` and `Signature`.
pub const LABEL: &str = "sig1";
/// The label of the ML-DSA-65 half's signature.
pub const LABEL_ML: &str = "sig2";
/// `sig1`'s algorithm as RFC 9421's registry names it. The one place it is
/// written; the profile fixes it, so no request sends it.
pub const ALGORITHM: &str = "ecdsa-p384-sha384";
/// `sig2`'s algorithm as the registry names it.
pub const ALGORITHM_ML: &str = "ml-dsa-65";
/// The digest algorithm of `Content-Digest`.
pub const DIGEST_ALGORITHM: &str = "sha-256";
/// The content type of every body.
pub const CONTENT_TYPE: &str = "application/json";
/// A signature whose `created` is further than this from the service's time,
/// either way, is refused: 5 minutes.
pub const MAX_AGE_S: u64 = 300;
/// How long the service remembers a nonce: as long as a signature with it
/// could still be accepted, 10 minutes.
pub const NONCE_KEPT_S: u64 = 2 * MAX_AGE_S;
/// Random bytes in a nonce.
pub const NONCE_BYTES: usize = 16;
/// The fewest characters of a nonce the service accepts.
pub const NONCE_MIN_LEN: usize = 16;
/// The most characters of a nonce the service accepts.
pub const NONCE_MAX_LEN: usize = 64;
/// The most bytes of a `Signature-Input` field.
pub const MAX_SIGNATURE_INPUT_LEN: usize = 1024;
/// The most bytes of a `Signature` field: the two signatures, the ML-DSA-65
/// one 3,309 bytes before base64.
pub const MAX_SIGNATURE_LEN: usize = 6144;
/// The most bytes of a `Content-Digest` field.
pub const MAX_FIELD_LEN: usize = 256;

/// The components of a request without a body.
const WITHOUT_BODY: [&str; 2] = ["@method", "@target-uri"];
/// The components of a request with a body.
const WITH_BODY: [&str; 4] = ["@method", "@target-uri", "content-digest", "content-type"];

/// Why a signature was not accepted, or a request could not be signed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SigError {
    /// A header field that cannot be read; the text says which part.
    Malformed(&'static str),
    /// No signature with the label `sig1`, or none with `sig2`.
    Label,
    /// The two signatures do not cover the same components with the same
    /// parameters.
    Mismatch,
    /// The covered components are not the profile's for this request.
    Components,
    /// A parameter is missing, is there twice, or is not of the profile.
    Parameters,
    /// `keyid` is not the thumbprint of the pair the signatures are checked with.
    Key,
    /// `Content-Digest` is missing or is not the body's.
    Digest,
    /// A body without a `Content-Type`.
    ContentType,
    /// Either signature is not the pair's signature of the request.
    Signature,
    /// `created` is more than 5 minutes from the time given, either way.
    Expired,
    /// The caller's own request cannot be signed; the text says which part.
    Request(&'static str),
}

impl SigError {
    /// The error code the account service answers with.
    pub fn code(&self) -> ErrorCode {
        match self {
            SigError::Expired => ErrorCode::SignatureExpired,
            _ => ErrorCode::SignatureInvalid,
        }
    }
}

impl fmt::Display for SigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SigError::Malformed(part) => write!(f, "the signature cannot be read: {part}"),
            SigError::Label => f.write_str("not both signatures, sig1 and sig2"),
            SigError::Mismatch => f.write_str("sig1 and sig2 do not cover the same"),
            SigError::Components => f.write_str("the signature does not cover what the profile asks"),
            SigError::Parameters => f.write_str("the signature's parameters are not the profile's"),
            SigError::Key => f.write_str("keyid does not name the signing key"),
            SigError::Digest => f.write_str("content-digest is not the body's"),
            SigError::ContentType => f.write_str("a body without a content type"),
            SigError::Signature => f.write_str("the signature does not verify"),
            SigError::Expired => f.write_str("created is more than 5 minutes from the service's time"),
            SigError::Request(part) => write!(f, "the request cannot be signed: {part}"),
        }
    }
}

impl std::error::Error for SigError {}

/// What of a request the signature covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request<'a> {
    /// The method, in capitals: `POST`.
    pub method: &'a str,
    /// The address the caller used, scheme, host, path and query:
    /// `https://api.home-sm.com/v1/tokens`.
    pub target_uri: &'a str,
    /// The `Content-Type` of a request with a body.
    pub content_type: Option<&'a str>,
    /// The body; empty when the request has none.
    pub body: &'a [u8],
}

/// The header fields a signed request carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signed {
    /// `Content-Digest`, for a request with a body.
    pub content_digest: Option<String>,
    /// `Signature-Input`.
    pub signature_input: String,
    /// `Signature`.
    pub signature: String,
}

impl Signed {
    /// The fields as name and value, names in lower case.
    pub fn headers(&self) -> Vec<(&'static str, &str)> {
        let mut headers = Vec::with_capacity(3);
        if let Some(digest) = &self.content_digest {
            headers.push(("content-digest", digest.as_str()));
        }
        headers.push(("signature-input", self.signature_input.as_str()));
        headers.push(("signature", self.signature.as_str()));
        headers
    }
}

/// A signature as a request presented it, read and not yet checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Presented {
    /// The thumbprint of the key that is said to have signed.
    pub keyid: Thumbprint,
    /// When it was signed, seconds since 1970.
    pub created: u64,
    /// The nonce; the service refuses one it has seen from this key.
    pub nonce: String,
    /// Whether the signature covers a body's digest and type.
    pub covers_body: bool,
    /// The components and parameters exactly as they came: the last line of
    /// the signature base.
    params: String,
    ec_signature: [u8; EC_SIGNATURE_LEN],
    ml_signature: Vec<u8>,
}

/// A nonce from 16 random bytes the caller supplies, new for every request.
pub fn nonce(random: &[u8; NONCE_BYTES]) -> String {
    b64url(random)
}

/// The `Content-Digest` of a body: `sha-256=:<base64 of its SHA-256>:`.
pub fn content_digest(body: &[u8]) -> String {
    format!("{DIGEST_ALGORITHM}=:{}:", STANDARD.encode(Sha256::digest(body)))
}

/// Checks that a `Content-Digest` field holds the SHA-256 of `body`.
pub fn check_content_digest(field: &str, body: &[u8]) -> Result<(), SigError> {
    if field.len() > MAX_FIELD_LEN {
        return Err(SigError::Digest);
    }
    let value = member(field, DIGEST_ALGORITHM)
        .map_err(|_| SigError::Digest)?
        .ok_or(SigError::Digest)?;
    let digest = byte_sequence(value).ok_or(SigError::Digest)?;
    if digest.as_slice() != Sha256::digest(body).as_slice() {
        return Err(SigError::Digest);
    }
    Ok(())
}

/// The components and parameters of a signature as `Signature-Input` and the
/// last line of the signature base write them:
/// `("@method" "@target-uri");created=1794009600;keyid="…";nonce="…"`.
pub fn signature_params(components: &[&str], created: u64, keyid: &str, nonce: Option<&str>) -> String {
    let mut text = String::from("(");
    for (i, component) in components.iter().enumerate() {
        if i > 0 {
            text.push(' ');
        }
        text.push('"');
        text.push_str(component);
        text.push('"');
    }
    text.push_str(&format!(");created={created};keyid=\"{}\"", quoted(keyid)));
    if let Some(nonce) = nonce {
        text.push_str(&format!(";nonce=\"{}\"", quoted(nonce)));
    }
    text
}

/// The inside of a quoted string: a backslash before `\` and `"`.
fn quoted(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

/// The signature base (RFC 9421, 2.5): one line `"name": value` for every
/// covered component, then `"@signature-params"` with the parameters. Its
/// bytes are what is signed.
pub fn signature_base(components: &[(&str, &str)], params: &str) -> String {
    let mut base = String::new();
    for (name, value) in components {
        base.push_str(&format!("\"{name}\": {value}\n"));
    }
    base.push_str(&format!("\"@signature-params\": {params}"));
    base
}

/// The base of a request in the profile.
fn profile_base(request: &Request<'_>, content_digest: Option<&str>, params: &str) -> String {
    let mut lines = vec![("@method", request.method), ("@target-uri", request.target_uri)];
    if let (Some(digest), Some(content_type)) = (content_digest, request.content_type) {
        lines.push(("content-digest", digest));
        lines.push(("content-type", content_type));
    }
    signature_base(&lines, params)
}

/// A value that can stand on one line of the base: printable, no line breaks.
fn one_line(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| (0x20..0x7f).contains(&b))
}

fn is_method(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_uppercase())
}

fn is_nonce(text: &str) -> bool {
    (NONCE_MIN_LEN..=NONCE_MAX_LEN).contains(&text.len()) && is_b64url_text(text)
}

/// Signs a request with both halves of `pair`: `created` is the caller's
/// time in seconds since 1970, `nonce` a fresh one ([`nonce`]).
pub fn sign(
    pair: &SigningPair,
    request: &Request<'_>,
    created: u64,
    nonce: &str,
) -> Result<Signed, SigError> {
    if !is_method(request.method) {
        return Err(SigError::Request("method"));
    }
    if !one_line(request.target_uri) || request.target_uri.contains(' ') {
        return Err(SigError::Request("target_uri"));
    }
    if !is_nonce(nonce) {
        return Err(SigError::Request("nonce"));
    }
    let keyid = pair.thumbprint();
    let (components, digest): (&[&str], _) = if request.body.is_empty() {
        (&WITHOUT_BODY[..], None)
    } else {
        if !request.content_type.is_some_and(one_line) {
            return Err(SigError::Request("content_type"));
        }
        (&WITH_BODY[..], Some(content_digest(request.body)))
    };
    let params = signature_params(components, created, keyid.as_str(), Some(nonce));
    let base = profile_base(request, digest.as_deref(), &params);
    let unsigned = |_| SigError::Request("the key cannot sign");
    let ec = pair.ec().sign(base.as_bytes()).map_err(unsigned)?;
    let ml = pair.ml().sign(base.as_bytes()).map_err(unsigned)?;
    Ok(Signed {
        content_digest: digest,
        signature_input: format!("{LABEL}={params}, {LABEL_ML}={params}"),
        signature: format!(
            "{LABEL}=:{}:, {LABEL_ML}=:{}:",
            STANDARD.encode(ec),
            STANDARD.encode(ml)
        ),
    })
}

/// Reads the `Signature-Input` and `Signature` fields of a request and
/// checks that they are of the profile. Nothing is verified yet: the caller
/// finds the key `keyid` names first.
pub fn parse(signature_input: &str, signature: &str) -> Result<Presented, SigError> {
    if signature_input.len() > MAX_SIGNATURE_INPUT_LEN {
        return Err(SigError::Malformed("signature-input is too long"));
    }
    if signature.len() > MAX_SIGNATURE_LEN {
        return Err(SigError::Malformed("signature is too long"));
    }
    let params = member(signature_input, LABEL)?.ok_or(SigError::Label)?;
    let params_ml = member(signature_input, LABEL_ML)?.ok_or(SigError::Label)?;
    if params != params_ml {
        return Err(SigError::Mismatch);
    }
    let value = member(signature, LABEL)?.ok_or(SigError::Label)?;
    let value_ml = member(signature, LABEL_ML)?.ok_or(SigError::Label)?;
    let bytes = byte_sequence(value).ok_or(SigError::Malformed("signature is not a byte sequence"))?;
    let ec_signature: [u8; EC_SIGNATURE_LEN] = bytes
        .try_into()
        .map_err(|_| SigError::Malformed("sig1 is not 96 bytes"))?;
    let ml_signature =
        byte_sequence(value_ml).ok_or(SigError::Malformed("signature is not a byte sequence"))?;
    if ml_signature.len() != PAIR_ML.signature_len() {
        return Err(SigError::Malformed("sig2 is not 3309 bytes"));
    }

    let mut cursor = Cursor {
        text: params.as_bytes(),
        at: 0,
    };
    if !cursor.eat(b'(') {
        return Err(SigError::Malformed("signature-input is not a list of components"));
    }
    let mut components: Vec<&str> = Vec::with_capacity(WITH_BODY.len());
    loop {
        if cursor.eat(b')') {
            break;
        }
        if components.len() == WITH_BODY.len() {
            return Err(SigError::Components);
        }
        if !components.is_empty() && !cursor.eat(b' ') {
            return Err(SigError::Malformed("components are separated by one space"));
        }
        if !cursor.eat(b'"') {
            return Err(SigError::Malformed("a component is a quoted name"));
        }
        let name = cursor.take(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'@' || b == b'-');
        if !cursor.eat(b'"') {
            return Err(SigError::Malformed("a component is a quoted name"));
        }
        components.push(name);
    }
    let covers_body = if components == WITH_BODY {
        true
    } else if components == WITHOUT_BODY {
        false
    } else {
        return Err(SigError::Components);
    };

    let (mut created, mut keyid, mut nonce) = (None, None, None);
    while cursor.eat(b';') {
        let name = cursor.take(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
        if !cursor.eat(b'=') {
            return Err(SigError::Malformed("a parameter is name=value"));
        }
        if cursor.eat(b'"') {
            let text = cursor.take(|b| (0x20..0x7f).contains(&b) && b != b'"' && b != b'\\');
            if !cursor.eat(b'"') {
                return Err(SigError::Malformed("a text parameter ends with a quote"));
            }
            let slot = match name {
                "keyid" => &mut keyid,
                "nonce" => &mut nonce,
                _ => return Err(SigError::Parameters),
            };
            if slot.replace(text).is_some() {
                return Err(SigError::Parameters);
            }
        } else {
            let digits = cursor.take(|b| b.is_ascii_digit());
            if name != "created" || digits.is_empty() || digits.len() > 15 {
                return Err(SigError::Parameters);
            }
            let Ok(number) = digits.parse::<u64>() else {
                return Err(SigError::Parameters);
            };
            if created.replace(number).is_some() {
                return Err(SigError::Parameters);
            }
        }
    }
    if cursor.at != cursor.text.len() {
        return Err(SigError::Malformed(
            "signature-input has something after its parameters",
        ));
    }
    let (Some(created), Some(keyid), Some(nonce)) = (created, keyid, nonce) else {
        return Err(SigError::Parameters);
    };
    let keyid = Thumbprint::parse(keyid).map_err(|_| SigError::Parameters)?;
    if !is_nonce(nonce) {
        return Err(SigError::Parameters);
    }
    Ok(Presented {
        keyid,
        created,
        nonce: nonce.to_string(),
        covers_body,
        params: params.to_string(),
        ec_signature,
        ml_signature,
    })
}

/// Checks the presented signatures against the request as it arrived:
/// `key` is the pair the service holds for `presented.keyid`, and both
/// halves must verify;
/// `content_digest` the `Content-Digest` field when there is one, `now` the
/// service's time in seconds since 1970. The nonce is the caller's to check.
pub fn verify(
    presented: &Presented,
    key: &PublicPair,
    request: &Request<'_>,
    content_digest: Option<&str>,
    now: u64,
) -> Result<(), SigError> {
    if presented.keyid != key.thumbprint() {
        return Err(SigError::Key);
    }
    if presented.covers_body == request.body.is_empty() {
        return Err(SigError::Components);
    }
    let content_digest = content_digest.map(str::trim);
    let request = Request {
        content_type: request.content_type.map(str::trim),
        ..*request
    };
    if presented.covers_body {
        check_content_digest(content_digest.ok_or(SigError::Digest)?, request.body)?;
        if !request.content_type.is_some_and(one_line) {
            return Err(SigError::ContentType);
        }
    }
    let digest = if presented.covers_body {
        content_digest
    } else {
        None
    };
    let base = profile_base(&request, digest, &presented.params);
    key.ec()
        .verify(base.as_bytes(), &presented.ec_signature)
        .map_err(|_| SigError::Signature)?;
    key.ml()
        .verify(base.as_bytes(), &presented.ml_signature)
        .map_err(|_| SigError::Signature)?;
    check_created(presented.created, now)
}

/// Whether a signature made at `created` is accepted at `now`: at most 5
/// minutes old, and at most 5 minutes ahead of the service's clock.
pub fn check_created(created: u64, now: u64) -> Result<(), SigError> {
    if now.abs_diff(created) > MAX_AGE_S {
        return Err(SigError::Expired);
    }
    Ok(())
}

/// The value of the member `label` of a dictionary field (RFC 8941), as it
/// was written. `Ok(None)` when the field has no such member.
fn member<'a>(field: &'a str, label: &str) -> Result<Option<&'a str>, SigError> {
    let mut found = None;
    let mut take = |piece: &'a str| {
        let piece = piece.trim_matches([' ', '\t']);
        match piece.split_once('=') {
            Some((name, value)) if name == label => match found.replace(value) {
                Some(_) => Err(SigError::Malformed("the label is there twice")),
                None => Ok(()),
            },
            _ => Ok(()),
        }
    };
    // Members are separated by commas that stand outside quoted strings.
    let mut start = 0;
    let (mut in_string, mut escaped) = (false, false);
    for (at, byte) in field.bytes().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        match byte {
            b'\\' if in_string => escaped = true,
            b'"' => in_string = !in_string,
            b',' if !in_string => {
                take(field.get(start..at).unwrap_or_default())?;
                start = at + 1;
            }
            _ => {}
        }
    }
    if in_string {
        return Err(SigError::Malformed("a quote is not closed"));
    }
    take(field.get(start..).unwrap_or_default())?;
    Ok(found)
}

/// The bytes of a byte sequence, `:<base64>:`.
fn byte_sequence(value: &str) -> Option<Vec<u8>> {
    STANDARD.decode(value.strip_prefix(':')?.strip_suffix(':')?).ok()
}

struct Cursor<'a> {
    text: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn eat(&mut self, byte: u8) -> bool {
        let is = self.text.get(self.at) == Some(&byte);
        if is {
            self.at += 1;
        }
        is
    }

    /// The longest run of bytes from here that `allowed` accepts. Only ASCII
    /// is ever accepted, so the run is text.
    fn take(&mut self, allowed: impl Fn(u8) -> bool) -> &'a str {
        let start = self.at;
        while self
            .text
            .get(self.at)
            .is_some_and(|b| b.is_ascii() && allowed(*b))
        {
            self.at += 1;
        }
        std::str::from_utf8(self.text.get(start..self.at).unwrap_or_default()).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_794_009_600;
    const URI: &str = "https://api.brand.test/v1/link-codes";
    const BODY: &[u8] = br#"{"public_key":"x"}"#;

    fn key() -> SigningPair {
        crate::key::tests::pair(21)
    }

    fn a_nonce() -> String {
        nonce(&[5; NONCE_BYTES])
    }

    fn with_body() -> Request<'static> {
        Request {
            method: "POST",
            target_uri: URI,
            content_type: Some(CONTENT_TYPE),
            body: BODY,
        }
    }

    fn without_body() -> Request<'static> {
        Request {
            method: "GET",
            target_uri: "https://api.brand.test/v1/services",
            content_type: None,
            body: b"",
        }
    }

    fn signed(request: &Request<'_>) -> (Signed, Presented) {
        let signed = sign(&key(), request, NOW, &a_nonce()).unwrap();
        let presented = parse(&signed.signature_input, &signed.signature).unwrap();
        (signed, presented)
    }

    #[test]
    fn a_request_with_a_body_round_trips() {
        let request = with_body();
        let (signed, presented) = signed(&request);
        let thumbprint = key().thumbprint();
        let params = format!(
            r#"("@method" "@target-uri" "content-digest" "content-type");created={NOW};keyid="{thumbprint}";nonce="{}""#,
            a_nonce()
        );
        assert_eq!(signed.signature_input, format!("sig1={params}, sig2={params}"));
        assert_eq!(
            signed.content_digest.as_deref(),
            Some(content_digest(BODY).as_str())
        );
        assert!(signed.signature.starts_with("sig1=:") && signed.signature.contains(":, sig2=:"));
        assert!(signed.signature.len() <= MAX_SIGNATURE_LEN);
        assert_eq!(signed.headers().len(), 3);
        assert_eq!(presented.keyid, thumbprint);
        assert_eq!(presented.created, NOW);
        assert_eq!(presented.nonce, a_nonce());
        assert!(presented.covers_body);
        verify(
            &presented,
            key().public(),
            &request,
            signed.content_digest.as_deref(),
            NOW,
        )
        .unwrap();
    }

    #[test]
    fn a_request_without_a_body_round_trips() {
        let request = without_body();
        let (signed, presented) = signed(&request);
        assert_eq!(signed.content_digest, None);
        assert_eq!(signed.headers().len(), 2);
        assert!(
            signed
                .signature_input
                .starts_with(r#"sig1=("@method" "@target-uri");created="#)
        );
        assert!(!presented.covers_body);
        verify(&presented, key().public(), &request, None, NOW).unwrap();
        // A content type on a request without a body is not covered and does not matter.
        let typed = Request {
            content_type: Some(CONTENT_TYPE),
            ..request
        };
        let again = sign(&key(), &typed, NOW, &a_nonce()).unwrap();
        assert_eq!(again.signature_input, signed.signature_input);
    }

    #[test]
    fn the_base_is_what_rfc_9421_says() {
        let params = signature_params(&["@method", "@target-uri"], 1, "k", Some("n"));
        assert_eq!(
            params,
            r#"("@method" "@target-uri");created=1;keyid="k";nonce="n""#
        );
        assert_eq!(
            signature_params(&[], 7, "a\"b\\c", None),
            r#"();created=7;keyid="a\"b\\c""#
        );
        let base = signature_base(&[("@method", "GET"), ("@target-uri", "https://h/p?q=1")], &params);
        assert_eq!(
            base,
            "\"@method\": GET\n\"@target-uri\": https://h/p?q=1\n\"@signature-params\": (\"@method\" \"@target-uri\");created=1;keyid=\"k\";nonce=\"n\""
        );
    }

    #[test]
    fn a_changed_request_does_not_verify() {
        let request = with_body();
        let (signed, presented) = signed(&request);
        let digest = signed.content_digest.as_deref();
        let key = key();
        let public = key.public();
        let check =
            |request: &Request<'_>, digest: Option<&str>| verify(&presented, public, request, digest, NOW);
        assert_eq!(
            check(
                &Request {
                    method: "PUT",
                    ..request
                },
                digest
            ),
            Err(SigError::Signature)
        );
        assert_eq!(
            check(
                &Request {
                    target_uri: "https://api.brand.test/v1/tokens",
                    ..request
                },
                digest
            ),
            Err(SigError::Signature)
        );
        assert_eq!(
            check(
                &Request {
                    target_uri: "http://api.brand.test/v1/link-codes",
                    ..request
                },
                digest
            ),
            Err(SigError::Signature)
        );
        assert_eq!(
            check(
                &Request {
                    content_type: Some("text/plain"),
                    ..request
                },
                digest
            ),
            Err(SigError::Signature)
        );
        assert_eq!(
            check(
                &Request {
                    content_type: None,
                    ..request
                },
                digest
            ),
            Err(SigError::ContentType)
        );
        // Another body under the old digest; another body with its own digest.
        let other = br#"{"public_key":"y"}"#;
        assert_eq!(
            check(
                &Request {
                    body: other,
                    ..request
                },
                digest
            ),
            Err(SigError::Digest)
        );
        assert_eq!(
            check(
                &Request {
                    body: other,
                    ..request
                },
                Some(&content_digest(other))
            ),
            Err(SigError::Signature)
        );
        assert_eq!(check(&request, None), Err(SigError::Digest));
        assert_eq!(check(&request, Some("sha-512=:AAAA:")), Err(SigError::Digest));
        assert_eq!(
            check(&request, Some("sha-256=:not base64:")),
            Err(SigError::Digest)
        );
        // The body dropped from a request that signed one, and the reverse.
        assert_eq!(
            check(&Request { body: b"", ..request }, digest),
            Err(SigError::Components)
        );
        let (_, bare) = self::signed(&without_body());
        let stuffed = Request {
            body: BODY,
            content_type: Some(CONTENT_TYPE),
            ..without_body()
        };
        assert_eq!(
            verify(&bare, public, &stuffed, digest, NOW),
            Err(SigError::Components)
        );
        // Header values as a server hands them over, with spaces around, still verify.
        let spaced = format!(" {} ", signed.content_digest.clone().unwrap());
        let loose = Request {
            content_type: Some(" application/json "),
            ..request
        };
        verify(&presented, public, &loose, Some(&spaced), NOW).unwrap();
    }

    #[test]
    fn another_pair_or_half_does_not_verify() {
        let request = with_body();
        let (signed, presented) = signed(&request);
        let digest = signed.content_digest.as_deref();
        let other = crate::key::tests::pair(22);
        assert_eq!(
            verify(&presented, other.public(), &request, digest, NOW),
            Err(SigError::Key)
        );
        // The other pair's signatures under this pair's name.
        let forged = sign(&other, &request, NOW, &a_nonce()).unwrap();
        let input = forged
            .signature_input
            .replace(other.thumbprint().as_str(), key().thumbprint().as_str());
        let presented_forged = parse(&input, &forged.signature).unwrap();
        assert_eq!(
            verify(&presented_forged, key().public(), &request, digest, NOW),
            Err(SigError::Signature)
        );
        // Halves from two pairs: this pair's sig1 with the other's sig2, and
        // the reverse.
        let (ours, theirs) = (split(&signed.signature), split(&forged.signature));
        for field in [
            format!("{}, {}", ours.0, theirs.1),
            format!("{}, {}", theirs.0, ours.1),
        ] {
            let mixed = parse(&signed.signature_input, &field).unwrap();
            assert_eq!(
                verify(&mixed, key().public(), &request, digest, NOW),
                Err(SigError::Signature),
                "{field}"
            );
        }
        // One half changed.
        for at in [0, 1] {
            let (mut ec, mut ml) = (ours.0.clone(), ours.1.clone());
            let target = if at == 0 { &mut ec } else { &mut ml };
            let start = target.find(":").unwrap() + 1;
            let mut bytes = STANDARD.decode(&target[start..target.len() - 1]).unwrap();
            bytes[3] ^= 1;
            *target = format!("{}:{}:", &target[..start - 1], STANDARD.encode(bytes));
            let changed = parse(&signed.signature_input, &format!("{ec}, {ml}")).unwrap();
            assert_eq!(
                verify(&changed, key().public(), &request, digest, NOW),
                Err(SigError::Signature)
            );
        }
        // A pair made of this pair's P-384 half and another's ML-DSA half is
        // another pair: its thumbprint is not this one's.
        let mixed = PublicPair::new(key().public().ec().clone(), other.public().ml().clone()).unwrap();
        assert_eq!(
            verify(&presented, &mixed, &request, digest, NOW),
            Err(SigError::Key)
        );
    }

    /// The two members of a `Signature` field.
    fn split(field: &str) -> (String, String) {
        let (a, b) = field.split_once(", ").unwrap();
        (a.to_owned(), b.to_owned())
    }

    #[test]
    fn both_signatures_are_needed_and_must_cover_the_same() {
        let request = without_body();
        let (signed, _) = signed(&request);
        let (ec, ml) = split(&signed.signature);
        let (ec_in, ml_in) = split(&signed.signature_input);
        // One half missing, in either field.
        assert_eq!(parse(&ec_in, &signed.signature), Err(SigError::Label));
        assert_eq!(parse(&ml_in, &signed.signature), Err(SigError::Label));
        assert_eq!(parse(&signed.signature_input, &ec), Err(SigError::Label));
        assert_eq!(parse(&signed.signature_input, &ml), Err(SigError::Label));
        // The two with other parameters: another nonce, another time, another key.
        let other = sign(&key(), &request, NOW + 1, &nonce(&[6; NONCE_BYTES])).unwrap();
        let (_, other_ml_in) = split(&other.signature_input);
        assert_eq!(
            parse(&format!("{ec_in}, {other_ml_in}"), &signed.signature),
            Err(SigError::Mismatch)
        );
        // In the other order they are read the same.
        let presented = parse(&format!("{ml_in}, {ec_in}"), &format!("{ml}, {ec}")).unwrap();
        verify(&presented, key().public(), &request, None, NOW).unwrap();
        // sig2 that is not ML-DSA-65's length, sig1 that is not 96 bytes.
        let short = format!("{ec}, sig2=:{}:", STANDARD.encode([0u8; 64]));
        assert!(matches!(
            parse(&signed.signature_input, &short),
            Err(SigError::Malformed(_))
        ));
        let swapped = format!(
            "sig1={}, sig2={}",
            ml.strip_prefix("sig2=").unwrap(),
            ec.strip_prefix("sig1=").unwrap()
        );
        assert!(matches!(
            parse(&signed.signature_input, &swapped),
            Err(SigError::Malformed(_))
        ));
    }

    #[test]
    fn created_is_checked_against_the_time_given() {
        let request = without_body();
        let (_, presented) = signed(&request);
        let public = key().public().clone();
        verify(&presented, &public, &request, None, NOW + MAX_AGE_S).unwrap();
        verify(&presented, &public, &request, None, NOW - MAX_AGE_S).unwrap();
        assert_eq!(
            verify(&presented, &public, &request, None, NOW + MAX_AGE_S + 1),
            Err(SigError::Expired)
        );
        assert_eq!(
            verify(&presented, &public, &request, None, NOW - MAX_AGE_S - 1),
            Err(SigError::Expired)
        );
        assert_eq!(check_created(0, NOW), Err(SigError::Expired));
        assert_eq!(check_created(NOW, NOW), Ok(()));
        assert_eq!(SigError::Expired.code(), ErrorCode::SignatureExpired);
        assert_eq!(SigError::Signature.code(), ErrorCode::SignatureInvalid);
        assert_eq!(NONCE_KEPT_S, 600);
    }

    #[test]
    fn what_is_not_of_the_profile_is_refused() {
        let (signed, _) = signed(&with_body());
        let thumbprint = key().thumbprint();
        let n = a_nonce();
        let sig = signed.signature.as_str();
        let input = |text: &str| parse(text, sig).unwrap_err();
        let good = format!(r#"("@method" "@target-uri");created=1;keyid="{thumbprint}";nonce="{n}""#);
        let pair = |params: &str| format!("sig1={params}, sig2={params}");
        parse(&pair(&good), sig).unwrap();
        assert_eq!(input(&format!("sig2={good}")), SigError::Label);
        assert_eq!(input(&format!("sig3={good}, sig2={good}")), SigError::Label);
        assert_eq!(input(""), SigError::Label);
        assert_eq!(
            input(&format!("sig1={good}, sig1={good}, sig2={good}")),
            SigError::Malformed("the label is there twice")
        );
        // Another signature beside ours does not disturb it.
        let both = format!(r#"other=("@method");created=2;keyid="a, b", {}"#, pair(&good));
        assert_eq!(parse(&both, &format!("other=:AAAA:, {sig}")).unwrap().created, 1);
        // Components: others, another order, one too few, parameters on a name.
        for components in [
            r#"("@method")"#,
            r#"("@target-uri" "@method")"#,
            r#"("@method" "@target-uri" "content-digest")"#,
            r#"("@method" "@target-uri" "content-type" "content-digest")"#,
            r#"("@method" "@path")"#,
            r#"("@method" "@target-uri" "content-digest" "content-type" "date")"#,
            "()",
        ] {
            let text = pair(&format!(
                r#"{components};created=1;keyid="{thumbprint}";nonce="{n}""#
            ));
            assert_eq!(input(&text), SigError::Components, "{components}");
        }
        for components in [
            r#"("@method"  "@target-uri")"#,
            r#"("@method";req "@target-uri")"#,
            r#"(@method @target-uri)"#,
            r#""@method""#,
        ] {
            let text = pair(&format!(
                r#"{components};created=1;keyid="{thumbprint}";nonce="{n}""#
            ));
            assert!(matches!(input(&text), SigError::Malformed(_)), "{components}");
        }
        // Parameters: one missing, one twice, one more, one of the wrong kind.
        let list = r#"("@method" "@target-uri")"#;
        for params in [
            format!(r#";keyid="{thumbprint}";nonce="{n}""#),
            format!(r#";created=1;nonce="{n}""#),
            format!(r#";created=1;keyid="{thumbprint}""#),
            format!(r#";created=1;created=1;keyid="{thumbprint}";nonce="{n}""#),
            format!(r#";created=1;keyid="{thumbprint}";nonce="{n}";alg="ecdsa-p384-sha384""#),
            format!(r#";created=1;keyid="{thumbprint}";nonce="{n}";expires=9"#),
            format!(r#";created="1";keyid="{thumbprint}";nonce="{n}""#),
            format!(r#";created=1;keyid=7;nonce="{n}""#),
            format!(r#";created=-1;keyid="{thumbprint}";nonce="{n}""#),
            format!(r#";created=1234567890123456;keyid="{thumbprint}";nonce="{n}""#),
            format!(r#";created=1;keyid="short";nonce="{n}""#),
            format!(r#";created=1;keyid="{thumbprint}";nonce="short""#),
            format!(r#";created=1;keyid="{thumbprint}";nonce="{}""#, "n".repeat(65)),
            format!(r#";created=1;keyid="{thumbprint}";nonce="not base64url!!!!""#),
        ] {
            assert_eq!(
                input(&pair(&format!("{list}{params}"))),
                SigError::Parameters,
                "{params}"
            );
        }
        for params in [
            format!(r#";created=1;keyid="{thumbprint}";nonce="{n}"x"#),
            format!(r#";created=1;keyid="{thumbprint}";nonce="{n}" ;tag="t""#),
            format!(r#";created=1;keyid="{thumbprint};nonce="{n}"#),
            format!(r#";created;keyid="{thumbprint}";nonce="{n}""#),
        ] {
            assert!(
                matches!(input(&pair(&format!("{list}{params}"))), SigError::Malformed(_)),
                "{params}"
            );
        }
        // The signature field.
        let good = pair(&good);
        let ml = split(sig).1;
        for field in ["sig1=AAAA", "sig1=:AAAA:", "sig1=:not base64:", "sig1=::"] {
            assert!(
                matches!(
                    parse(&good, &format!("{field}, {ml}")),
                    Err(SigError::Malformed(_))
                ),
                "{field}"
            );
        }
        assert_eq!(parse(&good, "sig2=:AAAA:"), Err(SigError::Label));
        assert!(matches!(
            parse(&"x".repeat(MAX_SIGNATURE_INPUT_LEN + 1), sig),
            Err(SigError::Malformed(_))
        ));
        assert!(matches!(
            parse(&good, &"x".repeat(MAX_SIGNATURE_LEN + 1)),
            Err(SigError::Malformed(_))
        ));
    }

    #[test]
    fn a_request_that_cannot_be_signed() {
        let key = key();
        let n = a_nonce();
        let request = with_body();
        assert_eq!(
            sign(
                &key,
                &Request {
                    method: "post",
                    ..request
                },
                NOW,
                &n
            ),
            Err(SigError::Request("method"))
        );
        assert_eq!(
            sign(
                &key,
                &Request {
                    method: "",
                    ..request
                },
                NOW,
                &n
            ),
            Err(SigError::Request("method"))
        );
        let broken = Request {
            target_uri: "https://h/p\nx",
            ..request
        };
        assert_eq!(sign(&key, &broken, NOW, &n), Err(SigError::Request("target_uri")));
        let spaced = Request {
            target_uri: "https://h/a b",
            ..request
        };
        assert_eq!(sign(&key, &spaced, NOW, &n), Err(SigError::Request("target_uri")));
        assert_eq!(
            sign(
                &key,
                &Request {
                    content_type: None,
                    ..request
                },
                NOW,
                &n
            ),
            Err(SigError::Request("content_type"))
        );
        assert_eq!(
            sign(&key, &request, NOW, "short"),
            Err(SigError::Request("nonce"))
        );
        assert_eq!(
            sign(&key, &request, NOW, "has a space in it!!"),
            Err(SigError::Request("nonce"))
        );
    }

    #[test]
    fn digests_and_nonces() {
        // The SHA-256 of nothing, a well-known value.
        assert_eq!(
            content_digest(b""),
            "sha-256=:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=:"
        );
        check_content_digest(&content_digest(BODY), BODY).unwrap();
        let two = format!("sha-512=:AAAA:, {}", content_digest(BODY));
        check_content_digest(&two, BODY).unwrap();
        assert_eq!(
            check_content_digest(&content_digest(BODY), b"other"),
            Err(SigError::Digest)
        );
        assert_eq!(check_content_digest("", BODY), Err(SigError::Digest));
        assert_eq!(
            check_content_digest(&format!("{};x=1", content_digest(BODY)), BODY),
            Err(SigError::Digest)
        );
        assert_eq!(
            check_content_digest(&"x".repeat(MAX_FIELD_LEN + 1), BODY),
            Err(SigError::Digest)
        );
        let n = nonce(&[0xff; NONCE_BYTES]);
        assert_eq!(n, "_____________________w");
        assert!(is_nonce(&n));
    }
}
