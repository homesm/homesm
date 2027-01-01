//! Signing a person in with OAuth 2.0 (RFC 6749) on the maker's own page.
//!
//! - **The authorization code with PKCE** (RFC 7636, `S256`): [`App::start`]
//!   gives the address of the maker's sign-in page, with a `state` and a
//!   code challenge; the person signs in there and the maker sends them on
//!   to the registered redirect address with `code` and `state`. The person
//!   pastes that address, or the code it shows, into the set-up step;
//!   [`read_answer`] takes the code out, checking `state` when the address
//!   carries it, and [`App::exchange`] trades it for tokens with the
//!   verifier.
//! - **The device flow** (RFC 8628), where the maker offers it:
//!   [`App::device_start`] gives a code the person types at the maker's
//!   address; [`App::device_ask`] asks once whether they did, as the step's
//!   Next asks (nothing polls).
//! - **Renewing:** [`App::refresh`]; a maker that gives no new refresh token
//!   keeps the old one valid, so it is kept.
//!
//! A refusal ([`TokenError::Refused`]: `invalid_grant`, `invalid_client`,
//! `unauthorized_client`, a 401) means the person signs in again; anything
//! else ([`TokenError::Failed`]) is tried again later.

use base64::Engine;
use homesm_modkit::https::{Client, Request, Response};
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use sha2::{Digest, Sha256};

use crate::{Secret, form};

/// The largest answer of a token endpoint taken.
pub const ANSWER_LIMIT: usize = 64 * 1024;
/// How long before an access token ends it is renewed, at most; a token
/// that lasts less than twice this is renewed half way.
pub const RENEW_BEFORE_MS: i64 = 5 * 60 * 1000;
/// The longest address of a sign-in page made.
pub const MAX_URL: usize = 2000;

/// Where the client's secret goes in a token request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretIn {
    /// `client_id` and `client_secret` in the form.
    Body,
    /// HTTP Basic with the client id and the secret (RFC 6749, 2.3.1).
    Basic,
}

/// One maker's OAuth registration: its endpoints and what the project
/// registered with it.
#[derive(Clone)]
pub struct App {
    /// The maker, in plain words ("Spotify"), for messages.
    pub maker: &'static str,
    pub client_id: String,
    pub client_secret: Option<Secret>,
    pub secret_in: SecretIn,
    pub authorize_url: String,
    pub token_url: String,
    /// The device authorization endpoint, where the maker has one.
    pub device_url: Option<String>,
    pub redirect_uri: String,
    pub scopes: Vec<String>,
}

impl std::fmt::Debug for App {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("App")
            .field("maker", &self.maker)
            .field("client_id", &self.client_id)
            .field("token_url", &self.token_url)
            .finish()
    }
}

/// A sign-in begun with [`App::start`].
#[derive(Debug, Clone)]
pub struct Started {
    /// The maker's sign-in page, for the step's link.
    pub url: String,
    pub state: String,
    pub verifier: Secret,
}

/// The tokens of a signed-in person.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tokens {
    pub access: Secret,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh: Option<Secret>,
    /// When the access token ends, in milliseconds since 1970.
    pub expires_at: i64,
    /// What the person allowed, as the maker said it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

impl Tokens {
    /// From a token endpoint's answer (`access_token`, `expires_in`,
    /// `refresh_token`, `scope`); a missing refresh token keeps `old`. An
    /// answer without `expires_in` lasts an hour.
    pub fn from_answer(v: &Json, now: i64, old: Option<&Secret>) -> Option<Tokens> {
        let access = v.get("access_token")?.as_str().filter(|s| !s.is_empty())?;
        let expires_in = v
            .get("expires_in")
            .and_then(|e| e.as_i64().or_else(|| e.as_str().and_then(|s| s.parse().ok())))
            .unwrap_or(3600)
            .clamp(30, 400 * 24 * 3600);
        let refresh = v
            .get("refresh_token")
            .and_then(Json::as_str)
            .filter(|s| !s.is_empty())
            .map(Secret::new)
            .or_else(|| old.cloned());
        Some(Tokens {
            access: Secret::new(access),
            refresh,
            expires_at: now + expires_in * 1000,
            scope: v.get("scope").and_then(Json::as_str).map(str::to_owned),
        })
    }

    /// When to renew the access token: [`RENEW_BEFORE_MS`] before it ends,
    /// or half way for one that lasts less than twice that.
    pub fn renew_at(&self, issued: i64) -> i64 {
        let life = (self.expires_at - issued).max(0);
        if life < 2 * RENEW_BEFORE_MS {
            issued + life / 2
        } else {
            self.expires_at - RENEW_BEFORE_MS
        }
    }

    /// The `Authorization` header's value.
    pub fn bearer(&self) -> String {
        format!("Bearer {}", self.access.expose())
    }
}

/// Why tokens were not given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenError {
    /// The maker refused: the person signs in again. The text says why.
    Refused(String),
    /// No answer, a server error, an answer that cannot be read: try again
    /// later. The text says what happened.
    Failed(String),
}

impl std::fmt::Display for TokenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TokenError::Refused(s) | TokenError::Failed(s) => f.write_str(s),
        }
    }
}

/// A code for the device flow.
#[derive(Debug, Clone)]
pub struct DeviceCode {
    pub device_code: Secret,
    /// What the person types at the address.
    pub user_code: String,
    pub verification_uri: String,
    /// The address with the code in it, where the maker gives one.
    pub verification_uri_complete: Option<String>,
    /// When the code ends, in milliseconds since 1970.
    pub expires_at: i64,
    /// How long to wait between two questions, at least.
    pub interval_ms: i64,
}

/// What the token endpoint says of a device code.
#[derive(Debug, Clone, PartialEq)]
pub enum DeviceAnswer {
    /// The person has not finished yet.
    Pending,
    /// Asked too soon: wait longer before the next question.
    SlowDown,
    /// The code ran out: start again with a new one.
    Expired,
    /// The person said no.
    Denied,
    Done(Tokens),
}

/// The S256 code challenge of a verifier.
pub fn challenge(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// An address with its query.
pub fn with_query(base: &str, pairs: &[(&str, &str)]) -> String {
    let q = String::from_utf8(form(pairs)).unwrap_or_default();
    let sep = if base.contains('?') { '&' } else { '?' };
    format!("{base}{sep}{q}")
}

impl App {
    /// Begins a sign-in: the sign-in page's address with a new `state` and
    /// a PKCE challenge, and `extra` parameters the maker asks for.
    pub fn start(&self, extra: &[(&str, &str)]) -> Started {
        let state = homesm_base::ids::secret(24);
        let verifier = homesm_base::ids::secret(64);
        let challenge = challenge(&verifier);
        let scope = self.scopes.join(" ");
        let mut pairs: Vec<(&str, &str)> = vec![
            ("response_type", "code"),
            ("client_id", &self.client_id),
            ("redirect_uri", &self.redirect_uri),
        ];
        if !scope.is_empty() {
            pairs.push(("scope", &scope));
        }
        pairs.extend([
            ("state", state.as_str()),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
        ]);
        pairs.extend_from_slice(extra);
        Started {
            url: with_query(&self.authorize_url, &pairs),
            state,
            verifier: Secret::new(verifier),
        }
    }

    fn token_request(&self, url: &str, pairs: &[(&str, &str)]) -> Request {
        let mut pairs = pairs.to_vec();
        let secret = self.client_secret.as_ref().map(Secret::expose);
        let mut req = Request::post(url, ANSWER_LIMIT);
        match (self.secret_in, secret) {
            (SecretIn::Basic, Some(s)) => {
                let b = base64::engine::general_purpose::STANDARD.encode(format!("{}:{s}", self.client_id));
                req = req.header("Authorization", format!("Basic {b}"));
            }
            (_, s) => {
                pairs.push(("client_id", &self.client_id));
                if let Some(s) = s {
                    pairs.push(("client_secret", s));
                }
            }
        }
        req.body("application/x-www-form-urlencoded", form(&pairs))
    }

    fn unreachable(&self, e: String) -> TokenError {
        TokenError::Failed(format!("{} could not be reached: {e}", self.maker))
    }

    /// The request that trades the code from the sign-in page for tokens.
    pub fn exchange_request(&self, code: &str, verifier: &Secret) -> Request {
        self.token_request(
            &self.token_url,
            &[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("redirect_uri", &self.redirect_uri),
                ("code_verifier", verifier.expose()),
            ],
        )
    }

    /// The request for new tokens for the refresh token.
    pub fn refresh_request(&self, refresh: &Secret) -> Request {
        self.token_request(
            &self.token_url,
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh.expose()),
            ],
        )
    }

    /// The request for a device code (RFC 8628, 3.1), where the maker has
    /// a device sign-in.
    pub fn device_start_request(&self) -> Option<Request> {
        let url = self.device_url.as_ref()?;
        let scope = self.scopes.join(" ");
        let mut pairs = Vec::new();
        if !scope.is_empty() {
            pairs.push(("scope", scope.as_str()));
        }
        Some(self.token_request(url, &pairs))
    }

    /// The request that asks once whether the person entered the code
    /// (RFC 8628, 3.4).
    pub fn device_ask_request(&self, code: &DeviceCode) -> Request {
        self.token_request(
            &self.token_url,
            &[
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("device_code", code.device_code.expose()),
            ],
        )
    }

    /// Tokens from a token endpoint's answer; a renewal passes the refresh
    /// token it used as `old`, kept when the maker gives no new one.
    pub fn read_tokens(&self, r: &Response, now: i64, old: Option<&Secret>) -> Result<Tokens, TokenError> {
        let body = r.json();
        if r.status == 200 {
            return body
                .as_ref()
                .and_then(|v| Tokens::from_answer(v, now, old))
                .ok_or_else(|| TokenError::Failed(format!("{}'s answer gave no token", self.maker)));
        }
        Err(token_error(self.maker, r.status, body.as_ref()))
    }

    /// A device code from the device authorization endpoint's answer.
    pub fn read_device_code(&self, r: &Response, now: i64) -> Result<DeviceCode, TokenError> {
        let v = r.json();
        if r.status != 200 {
            return Err(token_error(self.maker, r.status, v.as_ref()));
        }
        let v = v.ok_or_else(|| TokenError::Failed(format!("{}'s answer cannot be read", self.maker)))?;
        let s = |k: &str| v.get(k).and_then(Json::as_str).map(str::to_owned);
        match (
            s("device_code"),
            s("user_code"),
            s("verification_uri").or_else(|| s("verification_url")),
        ) {
            (Some(d), Some(u), Some(uri)) => Ok(DeviceCode {
                device_code: Secret::new(d),
                user_code: u,
                verification_uri: uri,
                verification_uri_complete: s("verification_uri_complete"),
                expires_at: now
                    + v.get("expires_in")
                        .and_then(Json::as_i64)
                        .unwrap_or(600)
                        .clamp(60, 3600)
                        * 1000,
                interval_ms: v.get("interval").and_then(Json::as_i64).unwrap_or(5).clamp(1, 60) * 1000,
            }),
            _ => Err(TokenError::Failed(format!(
                "{}'s answer gave no code",
                self.maker
            ))),
        }
    }

    /// What the token endpoint says of a device code.
    pub fn read_device_answer(&self, r: &Response, now: i64) -> Result<DeviceAnswer, TokenError> {
        let v = r.json();
        if r.status == 200 {
            return v
                .as_ref()
                .and_then(|v| Tokens::from_answer(v, now, None))
                .map(DeviceAnswer::Done)
                .ok_or_else(|| TokenError::Failed(format!("{}'s answer gave no token", self.maker)));
        }
        match v.as_ref().and_then(|v| v.get("error")).and_then(Json::as_str) {
            Some("authorization_pending") => Ok(DeviceAnswer::Pending),
            Some("slow_down") => Ok(DeviceAnswer::SlowDown),
            Some("expired_token") => Ok(DeviceAnswer::Expired),
            Some("access_denied") => Ok(DeviceAnswer::Denied),
            _ => Err(token_error(self.maker, r.status, v.as_ref())),
        }
    }

    /// Trades the code from the sign-in page for tokens.
    pub async fn exchange(
        &self,
        client: &Client,
        code: &str,
        verifier: &Secret,
    ) -> Result<Tokens, TokenError> {
        let r = client
            .send(&self.exchange_request(code, verifier))
            .await
            .map_err(|e| self.unreachable(e))?;
        self.read_tokens(&r, homesm_base::time::now_ms(), None)
    }

    /// New tokens for the refresh token.
    pub async fn refresh(&self, client: &Client, refresh: &Secret) -> Result<Tokens, TokenError> {
        let r = client
            .send(&self.refresh_request(refresh))
            .await
            .map_err(|e| self.unreachable(e))?;
        self.read_tokens(&r, homesm_base::time::now_ms(), Some(refresh))
    }

    /// Asks for a device code (RFC 8628, 3.1).
    pub async fn device_start(&self, client: &Client) -> Result<DeviceCode, TokenError> {
        let Some(req) = self.device_start_request() else {
            return Err(TokenError::Failed(format!(
                "{} has no device sign-in",
                self.maker
            )));
        };
        let r = client.send(&req).await.map_err(|e| self.unreachable(e))?;
        self.read_device_code(&r, homesm_base::time::now_ms())
    }

    /// Asks once whether the person entered the code (RFC 8628, 3.4).
    pub async fn device_ask(&self, client: &Client, code: &DeviceCode) -> Result<DeviceAnswer, TokenError> {
        let r = client
            .send(&self.device_ask_request(code))
            .await
            .map_err(|e| self.unreachable(e))?;
        self.read_device_answer(&r, homesm_base::time::now_ms())
    }
}

/// A token endpoint's refusal in plain words.
pub fn token_error(maker: &str, status: u16, body: Option<&Json>) -> TokenError {
    let code = body
        .and_then(|v| v.get("error"))
        .and_then(Json::as_str)
        .unwrap_or_default();
    let said = body
        .and_then(|v| v.get("error_description").or_else(|| v.get("message")))
        .and_then(Json::as_str)
        .map(|s| s.chars().take(200).collect::<String>());
    let text = match (&said, code.is_empty()) {
        (Some(s), _) => format!("{maker} said: {s}"),
        (None, false) => format!("{maker} said: {code}"),
        (None, true) => format!("{maker} answered {status}"),
    };
    match (status, code) {
        (_, "invalid_grant" | "invalid_client" | "unauthorized_client" | "invalid_token") | (401, _) => {
            TokenError::Refused(text)
        }
        _ => TokenError::Failed(text),
    }
}

/// Takes the code out of what the person pasted: the address of the page
/// the maker sent them to (its query, or its fragment), or the code alone.
/// A `state` in the address must be the sign-in's own. The error says, in
/// plain words, what to do.
pub fn read_answer(answer: &str, state: &str, maker: &str) -> Result<String, String> {
    let a = answer.trim();
    if a.is_empty() {
        return Err(format!(
            "Paste the address of the page {maker} sent you to, or the code it shows."
        ));
    }
    // The query and the fragment of an address, or the whole when it is a
    // query alone (`code=…&state=…`).
    let (before, fragment) = a.split_once('#').unwrap_or((a, ""));
    let query = match before.split_once('?') {
        Some((_, q)) => Some(format!("{q}&{fragment}")),
        None if before.contains("code=") || before.contains("error=") => Some(format!("{before}&{fragment}")),
        None if !fragment.is_empty() => Some(fragment.to_owned()),
        None => None,
    };
    let Some(q) = query else {
        if a.contains(char::is_whitespace) || a.len() > 2048 {
            return Err(format!(
                "That is not a code from {maker}. Paste the whole address of the page."
            ));
        }
        return Ok(a.to_owned());
    };
    let pairs = crate::parse_query(&q);
    let get = |k: &str| pairs.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    if let Some(e) = get("error") {
        return Err(match e {
            "access_denied" => format!("{maker} says access was not allowed. Start again and choose Allow."),
            _ => format!("{maker} did not sign you in ({e}). Start again."),
        });
    }
    if let Some(s) = get("state")
        && s != state
    {
        return Err("That address belongs to another sign-in. Start again from this step's link.".into());
    }
    match get("code") {
        Some(c) if !c.is_empty() => Ok(c.to_owned()),
        _ => Err(format!(
            "That address has no code from {maker}. Copy it again once {maker} has sent you on."
        )),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use serde_json::json;

    fn app() -> App {
        App {
            maker: "Spotify",
            client_id: "cid".into(),
            client_secret: None,
            secret_in: SecretIn::Body,
            authorize_url: "https://accounts.example.com/authorize".into(),
            token_url: "https://accounts.example.com/api/token".into(),
            device_url: None,
            redirect_uri: "https://home-sm.com/signed-in/".into(),
            scopes: vec!["a".into(), "b".into()],
        }
    }

    #[test]
    fn pkce_challenge_is_rfc_7636s_example() {
        // RFC 7636, appendix B.
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn the_sign_in_page_carries_state_and_challenge() {
        let s = app().start(&[("show_dialog", "true")]);
        assert!(
            s.url
                .starts_with("https://accounts.example.com/authorize?response_type=code&client_id=cid&")
        );
        assert!(
            s.url
                .contains("redirect_uri=https%3A%2F%2Fhome-sm.com%2Fsigned-in%2F")
        );
        assert!(s.url.contains("scope=a+b"));
        assert!(s.url.contains(&format!("state={}", s.state)));
        assert!(
            s.url
                .contains(&format!("code_challenge={}", challenge(s.verifier.expose())))
        );
        assert!(s.url.ends_with("code_challenge_method=S256&show_dialog=true"));
        assert_eq!(s.verifier.expose().len(), 64);
        assert!(s.url.len() < MAX_URL);
    }

    #[test]
    fn answers_are_read_from_an_address_or_a_code() {
        let st = "st4te";
        assert_eq!(
            read_answer(
                " https://home-sm.com/signed-in/?code=AbC%2F1&state=st4te ",
                st,
                "X"
            )
            .unwrap(),
            "AbC/1"
        );
        assert_eq!(
            read_answer("https://x.example/cb#code=f1&state=st4te", st, "X").unwrap(),
            "f1"
        );
        assert_eq!(read_answer("code=c2&state=st4te", st, "X").unwrap(), "c2");
        assert_eq!(read_answer("plain-code_123", st, "X").unwrap(), "plain-code_123");
        assert!(
            read_answer("https://x/?code=c&state=other", st, "X")
                .unwrap_err()
                .contains("another sign-in")
        );
        assert!(
            read_answer("https://x/?error=access_denied&state=st4te", st, "X")
                .unwrap_err()
                .contains("Allow")
        );
        assert!(
            read_answer("https://x/?state=st4te", st, "X")
                .unwrap_err()
                .contains("no code")
        );
        assert!(read_answer("  ", st, "X").is_err());
        assert!(read_answer("two words", st, "X").is_err());
    }

    #[test]
    fn tokens_from_answers() {
        let old = Secret::new("r0");
        let t = Tokens::from_answer(
            &json!({"access_token": "a", "expires_in": 3600, "scope": "x"}),
            1000,
            Some(&old),
        )
        .unwrap();
        assert_eq!(t.expires_at, 1000 + 3_600_000);
        assert_eq!(t.refresh, Some(old));
        assert_eq!(t.renew_at(1000), t.expires_at - RENEW_BEFORE_MS);
        let t = Tokens::from_answer(
            &json!({"access_token": "a", "expires_in": "300", "refresh_token": "r1"}),
            0,
            None,
        )
        .unwrap();
        assert_eq!(t.renew_at(0), 150_000, "a short token is renewed half way");
        assert_eq!(t.refresh.unwrap().expose(), "r1");
        assert!(Tokens::from_answer(&json!({"access_token": ""}), 0, None).is_none());
        let s = serde_json::to_string(&Tokens::from_answer(&json!({"access_token": "a"}), 0, None).unwrap())
            .unwrap();
        assert_eq!(s, r#"{"access":"a","expires_at":3600000}"#);
    }

    #[test]
    fn refusals_and_failures() {
        assert!(matches!(
            token_error("X", 400, Some(&json!({"error": "invalid_grant"}))),
            TokenError::Refused(_)
        ));
        assert!(matches!(token_error("X", 401, None), TokenError::Refused(_)));
        assert!(matches!(token_error("X", 503, None), TokenError::Failed(_)));
        assert_eq!(
            token_error(
                "X",
                400,
                Some(&json!({"error": "invalid_request", "error_description": "bad"}))
            ),
            TokenError::Failed("X said: bad".into())
        );
    }

    #[test]
    fn token_requests_carry_the_client() {
        let mut a = app();
        let r = a.token_request("https://t/x", &[("grant_type", "refresh_token")]);
        assert_eq!(
            String::from_utf8(r.body.unwrap().1).unwrap(),
            "grant_type=refresh_token&client_id=cid"
        );
        a.client_secret = Some(Secret::new("s3"));
        a.secret_in = SecretIn::Basic;
        let r = a.token_request("https://t/x", &[]);
        assert_eq!(r.headers[0], ("Authorization".into(), "Basic Y2lkOnMz".into()));
        a.secret_in = SecretIn::Body;
        let r = a.token_request("https://t/x", &[]);
        assert_eq!(
            String::from_utf8(r.body.unwrap().1).unwrap(),
            "client_id=cid&client_secret=s3"
        );
    }
}
