//! The home's certificate (docs/contracts/remote-access-protocol.md, "The
//! home's certificate"): ordered by ACME from the authority the account
//! service names, with an account of the home's own, the name proved with
//! TLS-ALPN-01 through a tunnel. The ACME protocol is `instant-acme`'s; its
//! requests go out through the link's own HTTPS client.
//!
//! One task keeps the certificate: it orders one once a tunnel is open and
//! the home has none (or one that has ended), and the next one 30 days
//! before the current one ends, or earlier when the authority's renewal
//! information (RFC 9773) asks for it. The renewal information is read when
//! the task starts, when a certificate is issued, and once a day when the
//! link renews its token: no timer of its own asks for it.
//!
//! After an order that failed the task waits 15 minutes, then twice as long
//! each time up to a day, and at least an hour when the authority said its
//! limit is reached. After two failed orders in a row at one authority the
//! next goes to the other, when the account service named one.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use homesm_remote_link_proto::api::Acme;
use http_body_util::{BodyExt, Full};
use hyper::{Request, Response};
use instant_acme::{
    Account, AccountCredentials, AuthorizationStatus, BodyWrapper, BytesResponse, CertificateIdentifier,
    ChallengeType, HttpClient, Identifier, NewAccount, NewOrder, OrderStatus, RetryPolicy,
};
use rustls::pki_types::Der;
use tokio::sync::{Notify, mpsc, watch};

use crate::cert::{self, Facts};
use crate::http::Http;
use crate::limits::{
    ACME_TIMEOUT, MAX_ACME_ACCOUNTS, MAX_ACME_ANSWER, ORDER_FIRST_RETRY, ORDER_LIMITED_RETRY,
    ORDER_MAX_RETRY, ORDER_WAIT, ORDERS_BEFORE_FALLBACK,
};
use crate::state::{AcmeAccount, StoredCertificate};
use crate::visitor::Tls;

/// What the certificate's task tells the link.
#[derive(Debug)]
pub enum CertTold {
    /// An account was made at an authority: to be kept.
    Account(AcmeAccount),
    /// A certificate was issued: to be kept and taken into use.
    Issued(StoredCertificate),
    /// When the next certificate is ordered, seconds since 1970.
    Renews(u64),
    /// An order failed; the task tries again by itself.
    Failed(String),
}

impl std::fmt::Debug for AcmeAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "AcmeAccount({})", self.directory)
    }
}

impl std::fmt::Debug for StoredCertificate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "StoredCertificate({})", self.host)
    }
}

/// The link's HTTPS client as the ACME client asks for one.
struct AcmeHttp(Arc<Http>);

impl HttpClient for AcmeHttp {
    fn request(
        &self,
        req: Request<BodyWrapper<Bytes>>,
    ) -> Pin<Box<dyn Future<Output = Result<BytesResponse, instant_acme::Error>> + Send>> {
        let http = self.0.clone();
        Box::pin(async move {
            let (head, body) = req.into_parts();
            let body = match body.collect().await {
                Ok(body) => body.to_bytes(),
                Err(never) => match never {},
            };
            let answer = http
                .request(
                    Request::from_parts(head, Full::new(body)),
                    ACME_TIMEOUT,
                    MAX_ACME_ANSWER,
                )
                .await
                .map_err(|e| instant_acme::Error::Other(Box::new(e)))?;
            let (head, body) = answer.into_parts();
            Ok(BytesResponse::from(Response::from_parts(head, Full::new(body))))
        })
    }
}

/// What the certificate's task needs.
pub struct Keeper {
    pub http: Arc<Http>,
    pub tls: Arc<Tls>,
    /// The home's host name.
    pub host: String,
    /// The authorities, as the account service last named them.
    pub acme: watch::Receiver<Option<Acme>>,
    /// Whether a tunnel is open: an authority reaches the home through one.
    pub up: watch::Receiver<bool>,
    /// Told once a day: the renewal information is read again.
    pub look: Arc<Notify>,
    pub told: mpsc::Sender<CertTold>,
    /// The home's accounts at authorities.
    pub accounts: Vec<AcmeAccount>,
    /// The certificate the home holds for its name, and who issued it.
    pub current: Option<(Facts, String)>,
}

/// The task: it ends only when it is stopped.
pub async fn keep(mut keeper: Keeper) {
    // Failed orders in a row, in all and at the authority now asked.
    let mut failures: u32 = 0;
    let mut failures_here: u32 = 0;
    let mut at_fallback = false;
    loop {
        // When the next order is due; at once without a certificate.
        if let Some((facts, directory)) = keeper.current.clone() {
            loop {
                let due = keeper.due(&facts, &directory).await;
                let _ = keeper.told.send(CertTold::Renews(due)).await;
                let wait = due.saturating_sub(crate::now_s());
                if wait == 0 {
                    break;
                }
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(wait)) => break,
                    _ = keeper.look.notified() => {}
                }
            }
        }
        // The authority connects to the home's name: a tunnel carries it.
        while !*keeper.up.borrow_and_update() {
            if keeper.up.changed().await.is_err() {
                return;
            }
        }
        let Some(acme) = keeper.acme.borrow().clone() else {
            if keeper.acme.changed().await.is_err() {
                return;
            }
            continue;
        };
        let directory = match (&acme.fallback, at_fallback) {
            (Some(fallback), true) => fallback.clone(),
            _ => acme.directory.clone(),
        };
        let ordered = keeper.order(&directory).await;
        keeper.tls.clear_challenge();
        match ordered {
            Ok(issued) => {
                tracing::info!("Remote Link: a certificate for {} was issued", keeper.host);
                failures = 0;
                failures_here = 0;
                keeper.current = cert::facts_of_chain(&issued.chain).map(|facts| (facts, directory.clone()));
                let _ = keeper.told.send(CertTold::Issued(issued)).await;
                if keeper.current.is_none() {
                    // An authority's answer that is no certificate: as a failed order.
                    failures += 1;
                    tokio::time::sleep(retry_pause(failures, false)).await;
                }
            }
            Err(failed) => {
                failures += 1;
                failures_here += 1;
                tracing::warn!(
                    "Remote Link: the certificate order for {} failed: {}",
                    keeper.host,
                    failed.why
                );
                let _ = keeper.told.send(CertTold::Failed(failed.why)).await;
                if failures_here >= ORDERS_BEFORE_FALLBACK && acme.fallback.is_some() {
                    at_fallback = !at_fallback;
                    failures_here = 0;
                }
                tokio::time::sleep(retry_pause(failures, failed.limited)).await;
            }
        }
    }
}

/// The pause after the `failures`th failed order in a row.
fn retry_pause(failures: u32, limited: bool) -> Duration {
    let doubled = ORDER_FIRST_RETRY.saturating_mul(1u32 << failures.saturating_sub(1).min(16));
    let pause = doubled.min(ORDER_MAX_RETRY);
    if limited {
        pause.max(ORDER_LIMITED_RETRY)
    } else {
        pause
    }
}

struct Failed {
    why: String,
    /// The authority said its limit is reached.
    limited: bool,
}

impl From<instant_acme::Error> for Failed {
    fn from(e: instant_acme::Error) -> Self {
        let limited = matches!(&e, instant_acme::Error::Api(problem)
            if problem.r#type.as_deref() == Some("urn:ietf:params:acme:error:rateLimited"));
        Failed {
            why: shorten(e.to_string()),
            limited,
        }
    }
}

impl From<String> for Failed {
    fn from(why: String) -> Self {
        Failed {
            why: shorten(why),
            limited: false,
        }
    }
}

/// An error's text as the Remote Link page's details show it: 300 characters.
fn shorten(mut why: String) -> String {
    if let Some((at, _)) = why.char_indices().nth(300) {
        why.truncate(at);
    }
    why
}

impl Keeper {
    /// The home's account at an authority: the one it holds, or a new one.
    async fn account(&mut self, directory: &str) -> Result<Account, Failed> {
        let builder = Account::builder_with_http(Box::new(AcmeHttp(self.http.clone())));
        if let Some(held) = self.accounts.iter().find(|a| a.directory == directory) {
            let credentials: AccountCredentials = serde_json::from_value(held.credentials.clone())
                .map_err(|e| format!("the account at the authority cannot be read: {e}"))?;
            return Ok(builder.from_credentials(credentials).await?);
        }
        let (account, credentials) = builder
            .create(
                &NewAccount {
                    contact: &[],
                    terms_of_service_agreed: true,
                    only_return_existing: false,
                },
                directory.to_owned(),
                None,
            )
            .await?;
        let made = AcmeAccount {
            directory: directory.to_owned(),
            credentials: serde_json::to_value(&credentials)
                .map_err(|e| format!("the account at the authority cannot be kept: {e}"))?,
        };
        if self.accounts.len() >= MAX_ACME_ACCOUNTS {
            self.accounts.remove(0);
        }
        self.accounts.push(made.clone());
        let _ = self.told.send(CertTold::Account(made)).await;
        Ok(account)
    }

    /// One order, from the account to the certificate.
    async fn order(&mut self, directory: &str) -> Result<StoredCertificate, Failed> {
        let account = self.account(directory).await?;
        let names = [Identifier::Dns(self.host.clone())];
        let mut order = account.new_order(&NewOrder::new(&names)).await?;
        {
            let mut authorizations = order.authorizations();
            while let Some(authorization) = authorizations.next().await {
                let mut authorization = authorization?;
                match authorization.status {
                    AuthorizationStatus::Pending => {}
                    AuthorizationStatus::Valid => continue,
                    other => return Err(format!("the authority's authorization is {other:?}").into()),
                }
                let mut challenge = authorization
                    .challenge(ChallengeType::TlsAlpn01)
                    .ok_or_else(|| "the authority offers no TLS-ALPN-01 check".to_owned())?;
                let digest = challenge.key_authorization().digest();
                // The answer is in place before the authority is told to look.
                self.tls.set_challenge(&self.host, digest.as_ref())?;
                challenge.set_ready().await?;
            }
        }
        let policy = RetryPolicy::new()
            .initial_delay(Duration::from_secs(1))
            .backoff(2.0)
            .timeout(ORDER_WAIT);
        let status = order.poll_ready(&policy).await?;
        self.tls.clear_challenge();
        if status != OrderStatus::Ready {
            return Err(
                format!("the authority did not accept the home's proof of its name ({status:?})").into(),
            );
        }
        // A new key for every certificate; it never leaves this machine.
        let key = cert::new_certificate_key()?;
        let request = cert::request(&self.host, &key)?;
        order.finalize_csr(&request).await?;
        let chain = order.poll_certificate(&policy).await?;
        Ok(StoredCertificate {
            host: self.host.clone(),
            chain,
            key: crate::b64url(&key),
            directory: directory.to_owned(),
        })
    }

    /// When the next certificate is ordered: 30 days before this one ends,
    /// or earlier when the authority that issued it says so in its renewal
    /// information (RFC 9773). The time inside the window the authority
    /// suggests is fixed by the certificate's serial number, so every look
    /// gives the same answer.
    async fn due(&mut self, facts: &Facts, directory: &str) -> u64 {
        let own = facts.renew_at();
        let Some(key_id) = &facts.authority_key_id else {
            return own;
        };
        if !self.accounts.iter().any(|a| a.directory == directory) {
            return own;
        }
        let Ok(account) = self.account(directory).await else {
            return own;
        };
        let id = CertificateIdentifier::new(Der::from_slice(key_id), Der::from_slice(&facts.serial));
        match account.renewal_info(&id).await {
            Ok((info, _)) => {
                let start = info.suggested_window.start.unix_timestamp().max(0) as u64;
                let end = info.suggested_window.end.unix_timestamp().max(0) as u64;
                own.min(within_window(start, end, &facts.serial))
            }
            // Not every authority has it, and it is advice: the home's own rule stands.
            Err(_) => own,
        }
    }
}

/// A time inside the authority's window, chosen by the certificate's serial
/// number: the same at every look, and spread over the window across homes.
fn within_window(start: u64, end: u64, serial: &[u8]) -> u64 {
    let width = end.saturating_sub(start);
    if width == 0 {
        return start;
    }
    let spread = serial
        .iter()
        .fold(0u64, |n, b| n.wrapping_mul(31).wrapping_add(u64::from(*b)));
    start + spread % width
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pauses_after_failed_orders_respect_the_authoritys_limits() {
        assert_eq!(retry_pause(1, false), Duration::from_secs(15 * 60));
        assert_eq!(retry_pause(2, false), Duration::from_secs(30 * 60));
        assert_eq!(retry_pause(3, false), Duration::from_secs(60 * 60));
        assert_eq!(retry_pause(8, false), ORDER_MAX_RETRY);
        assert_eq!(retry_pause(40, false), ORDER_MAX_RETRY);
        // Told that the limit is reached: an hour at least.
        assert_eq!(retry_pause(1, true), Duration::from_secs(3600));
        assert_eq!(retry_pause(5, true), Duration::from_secs(4 * 3600));
        // Three failed orders fit in the first hour: under five failed validations an hour.
        let first_hour = [1, 2].iter().map(|n| retry_pause(*n, false)).sum::<Duration>();
        assert!(first_hour < Duration::from_secs(3600));
        assert!(first_hour + retry_pause(3, false) > Duration::from_secs(3600));
    }

    #[test]
    fn a_time_in_the_authoritys_window() {
        let serial = [0x12, 0x34, 0x56];
        let at = within_window(1000, 2000, &serial);
        assert!((1000..2000).contains(&at));
        assert_eq!(at, within_window(1000, 2000, &serial), "the same at every look");
        assert_ne!(at, within_window(1000, 2000, &[0x12, 0x34, 0x57]));
        assert_eq!(within_window(1000, 1000, &serial), 1000);
        assert_eq!(within_window(2000, 1000, &serial), 2000);
    }

    #[test]
    fn a_rate_limit_is_recognised() {
        let problem: instant_acme::Problem = serde_json::from_str(
            r#"{"type":"urn:ietf:params:acme:error:rateLimited","detail":"too many failed authorizations recently","status":429}"#,
        )
        .unwrap();
        let failed = Failed::from(instant_acme::Error::Api(problem));
        assert!(failed.limited);
        assert!(failed.why.contains("too many failed authorizations"));
        let failed = Failed::from("x".repeat(1000));
        assert_eq!(failed.why.len(), 300);
        assert!(!failed.limited);
    }
}
