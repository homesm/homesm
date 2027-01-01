//! The account service's client: the home's calls of
//! `contracts/remote-link/openapi.yaml`, each signed with both halves of the
//! hub key by the protocol crate (`homesm_remote_link_proto::httpsig`). The
//! answers the home acts on are signed documents, checked by the link
//! (`link.rs`): the token, the list of keys, the home's services.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use bytes::Bytes;
use homesm_remote_link_proto::api::{
    self, Code, ErrorCode, LinkCode, LinkCodeRequest, TokenAnswer, WaitAnswer, path,
};
use homesm_remote_link_proto::httpsig;
use homesm_remote_link_proto::jws::Jws;
use homesm_remote_link_proto::key::{PublicPair, SigningPair};
use homesm_remote_link_proto::keylist::SignedList;
use http_body_util::Full;
use hyper::Request;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::http::{Http, HttpError};
use crate::limits::{CALL_TIMEOUT, MAX_ANSWER, WAIT_MARGIN};

/// Why a call has no answer of the contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallError {
    /// The service could not be reached.
    Unreachable(String),
    /// The service answered with an error of the contract.
    Refused { status: u16, error: Box<api::Error> },
    /// The service answered something the contract does not have.
    Unreadable(String),
}

impl CallError {
    /// The error's code, when the service gave one.
    pub fn code(&self) -> Option<&ErrorCode> {
        match self {
            CallError::Refused { error, .. } => Some(&error.error.code),
            _ => None,
        }
    }

    /// The home is linked no more: the service does not know its key.
    pub fn is_unknown_key(&self) -> bool {
        self.code() == Some(&ErrorCode::UnknownKey)
    }

    /// The service asked the home to wait this long.
    pub fn retry_after_s(&self) -> Option<u64> {
        match self {
            CallError::Refused { error, .. } => error.error.retry_after_s,
            _ => None,
        }
    }
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CallError::Unreachable(why) => write!(f, "the account service cannot be reached: {why}"),
            CallError::Refused { status, error } => {
                write!(f, "the account service answered {status}: {error}")
            }
            CallError::Unreadable(why) => write!(f, "the account service's answer cannot be read: {why}"),
        }
    }
}

impl std::error::Error for CallError {}

/// The account service as one home calls it.
pub struct Account {
    http: Arc<Http>,
    /// The service's address without a slash at its end:
    /// `https://api.home-sm.com/v1`.
    base: String,
    key: SigningPair,
    /// What the service's clock is ahead of this machine's, in seconds, as
    /// the service last said with `signature_expired`.
    ahead: AtomicI64,
}

/// The issuer of the licence tokens a home accepts: the scheme and host of
/// its account service's address (`https://api.home-sm.com` for
/// `https://api.home-sm.com/v1`).
pub fn issuer(base: &str) -> String {
    let Some((scheme, rest)) = base.split_once("://") else {
        return base.to_owned();
    };
    let host = rest.split('/').next().unwrap_or(rest);
    format!("{scheme}://{host}")
}

impl Account {
    pub fn new(http: Arc<Http>, base: &str, key: SigningPair) -> Account {
        Account {
            http,
            base: base.trim_end_matches('/').to_owned(),
            key,
            ahead: AtomicI64::new(0),
        }
    }

    /// The issuer this home accepts licence tokens from.
    pub fn issuer(&self) -> String {
        issuer(&self.base)
    }

    /// The public form of the hub key.
    pub fn public_key(&self) -> PublicPair {
        self.key.public().clone()
    }

    /// The hub key itself, for the tunnel's proof.
    pub fn pair(&self) -> &SigningPair {
        &self.key
    }

    /// `POST /link-codes`.
    pub async fn link_code(&self, request: &LinkCodeRequest) -> Result<LinkCode, CallError> {
        request
            .check()
            .map_err(|e| CallError::Unreadable(e.to_string()))?;
        let answer: LinkCode = self
            .call("POST", path::LINK_CODES, Some(request), CALL_TIMEOUT, true)
            .await?;
        answer.check().map_err(|e| CallError::Unreadable(e.to_string()))?;
        Ok(answer)
    }

    /// `GET /link-codes/{code}/wait`, held by the service up to `hold`.
    pub async fn wait(&self, code: &Code, hold: Duration) -> Result<WaitAnswer, CallError> {
        let answer: WaitAnswer = self
            .call("GET", &path::wait(code), None::<&()>, hold + WAIT_MARGIN, true)
            .await?;
        if let WaitAnswer::Linked(linked) = &answer {
            linked.check().map_err(|e| CallError::Unreadable(e.to_string()))?;
        }
        Ok(answer)
    }

    /// `POST /tokens`.
    pub async fn token(&self) -> Result<TokenAnswer, CallError> {
        let answer: TokenAnswer = self
            .call("POST", path::TOKENS, None::<&()>, CALL_TIMEOUT, true)
            .await?;
        answer.check().map_err(|e| CallError::Unreadable(e.to_string()))?;
        Ok(answer)
    }

    /// `GET /services`: the signed answer, not yet checked.
    pub async fn services(&self) -> Result<Jws, CallError> {
        self.call("GET", path::SERVICES, None::<&()>, CALL_TIMEOUT, true)
            .await
    }

    /// `POST /unlink`.
    pub async fn unlink(&self) -> Result<(), CallError> {
        self.send("POST", path::UNLINK, None, CALL_TIMEOUT, true)
            .await
            .map(|_| ())
    }

    /// `GET /keys`: anyone may ask, so the call is not signed; the answer is
    /// a file signed by the service root, not yet checked.
    pub async fn keys(&self) -> Result<SignedList, CallError> {
        self.call("GET", path::KEYS, None::<&()>, CALL_TIMEOUT, false)
            .await
    }

    async fn call<T: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        body: Option<&impl Serialize>,
        timeout: Duration,
        signed: bool,
    ) -> Result<T, CallError> {
        let body = match body {
            Some(b) => Some(serde_json::to_vec(b).map_err(|e| CallError::Unreadable(e.to_string()))?),
            None => None,
        };
        let answer = self.send(method, path, body, timeout, signed).await?;
        serde_json::from_slice(&answer).map_err(|e| CallError::Unreadable(e.to_string()))
    }

    /// Sends a call and gives the body of a 2xx answer. When the service
    /// says the signature's time is off and names its own, the call is
    /// signed once more with that time.
    async fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<Vec<u8>>,
        timeout: Duration,
        signed: bool,
    ) -> Result<Bytes, CallError> {
        let first = self.attempt(method, path, body.as_deref(), timeout, signed).await;
        match &first {
            Err(CallError::Refused { error, .. })
                if signed && error.error.code == ErrorCode::SignatureExpired && error.error.now.is_some() =>
            {
                let theirs = error.error.now.unwrap_or_default() as i64;
                self.ahead
                    .store(theirs - crate::now_s() as i64, Ordering::Relaxed);
                self.attempt(method, path, body.as_deref(), timeout, signed).await
            }
            _ => first,
        }
    }

    async fn attempt(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        timeout: Duration,
        signed: bool,
    ) -> Result<Bytes, CallError> {
        let url = format!("{}{path}", self.base);
        let unreadable = |e: &dyn std::fmt::Display| CallError::Unreadable(e.to_string());
        let mut request = Request::builder().method(method).uri(&url);
        if body.is_some() {
            request = request.header("content-type", httpsig::CONTENT_TYPE);
        }
        if signed {
            let mut random = [0u8; httpsig::NONCE_BYTES];
            getrandom::fill(&mut random).map_err(|e| unreadable(&e))?;
            let created = (crate::now_s() as i64 + self.ahead.load(Ordering::Relaxed)).max(0) as u64;
            let signature = httpsig::sign(
                &self.key,
                &httpsig::Request {
                    method,
                    target_uri: &url,
                    content_type: body.map(|_| httpsig::CONTENT_TYPE),
                    body: body.unwrap_or_default(),
                },
                created,
                &httpsig::nonce(&random),
            )
            .map_err(|e| unreadable(&e))?;
            for (name, value) in signature.headers() {
                request = request.header(name, value);
            }
        }
        let request = request
            .body(Full::new(Bytes::copy_from_slice(body.unwrap_or_default())))
            .map_err(|e| unreadable(&e))?;
        let answer = self
            .http
            .request(request, timeout, MAX_ANSWER)
            .await
            .map_err(|e: HttpError| CallError::Unreachable(e.to_string()))?;
        let status = answer.status().as_u16();
        if (200..300).contains(&status) {
            return Ok(answer.into_body());
        }
        match serde_json::from_slice::<api::Error>(answer.body()) {
            Ok(error) => Err(CallError::Refused {
                status,
                error: Box::new(error),
            }),
            Err(_) => Err(CallError::Unreadable(format!(
                "HTTP {status} without an error of the contract"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_issuer_is_the_address_without_its_path() {
        assert_eq!(
            issuer("https://api.brand.example/v1"),
            "https://api.brand.example"
        );
        assert_eq!(
            issuer("https://api.brand.test:8443/v1"),
            "https://api.brand.test:8443"
        );
        assert_eq!(issuer("https://api.brand.example"), "https://api.brand.example");
    }
}
