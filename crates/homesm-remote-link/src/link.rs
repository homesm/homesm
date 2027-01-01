//! The link itself: one task that holds its state, started by the core.
//!
//! The task makes the hub key when linking starts, asks for a link code and
//! waits on the account service while the code is open (one held request at
//! a time, in a task of its own), and once the home is linked keeps a
//! tunnel to every relay of its group, the certificate, and the licence
//! token: renewed once a day on an exact timer set from the token's own
//! issue time, and when someone opens the Remote Link page, at most once a
//! minute. Nothing here polls.
//!
//! A look that comes less than a minute after the last call is not lost,
//! whether the home can connect with what it holds or not: the home asks
//! once when that minute is over, on the same exact timer, so that a person
//! who has just paid or ended the licence at the account pages sees the
//! change on the page by itself. However many looks come in the minute,
//! one call follows them; with nobody looking, none.
//!
//! No look brings a call before a wait the account service named. When the
//! service's last answer to the call for a token or for the home's services
//! named one (`retry_after_s`: not before this many seconds), a look, inside
//! the minute or after it, is answered by one call at the later of the two
//! moments, the end of the minute and the end of that wait, on the same
//! exact timer. A look's call asks for the token first: when that answer
//! names a wait, the home's services are not asked for after it, and the
//! look stays kept for the call at the end of the wait, which asks for
//! both. Turning the link on keeps such a wait as a look does. An answer
//! that is not the contract's (an error page from what stands in front of
//! the service) names no wait and ends none.
//!
//! A renewal fails when the account service cannot be reached, answers with
//! an error, or answers with a token this home does not accept (another
//! issuer's, another home's, a key the service does not list, times the
//! home's clock does not allow). The home then keeps the token it holds,
//! asks again after a pause that grows from 5 minutes to 6 hours, and never
//! sooner than a minute after its last call; after two days of it the state
//! tells the people of the home.
//!
//! The core asks through a [`Link`]; the task answers with the link's
//! [`Status`], which it also hands to the core whenever it changes.

use std::sync::Arc;
use std::time::Duration;

use homesm_remote_link_proto::answers::{self, AnswerError};
use homesm_remote_link_proto::api::{
    self, Acme, ErrorCode, LinkCode, LinkCodeRequest, Linked, MAX_RELAYS, Services, WaitAnswer,
};
use homesm_remote_link_proto::jws::JwsError;
use homesm_remote_link_proto::key::SigningPair;
use homesm_remote_link_proto::keylist::{self, RootKey, SignedList};
use homesm_remote_link_proto::licence::{self, Claims, InstallationId, LicenceError, Token};
use homesm_remote_link_proto::name::HomeName;
use homesm_remote_link_proto::service::ListedKey;
use homesm_remote_link_proto::tunnel::{NoticeKind, RECONNECT_FIRST_S, RECONNECT_MAX_S};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::time::Instant;

use crate::account::{Account, CallError};
use crate::acme::{self, CertTold, Keeper};
use crate::cert::Facts;
use crate::http::Http;
use crate::limits::{
    COMMANDS, EVENTS, MAX_ACME_ACCOUNTS, RENEWAL_FIRST_RETRY, RENEWAL_MAX_RETRY, USAGE_SAVE_EVERY,
    WAIT_FIRST_RETRY, WAIT_MAX_RETRY,
};
use crate::state::{
    CertificateStatus, DataStatus, Kept, LicenceStatus, LinkOffer, RelayStatus, Secret, Seen, Status,
    TunnelState, month_of, phase,
};
use crate::tunnel::{self, Identity, Pauses, Stop, Told, Tunnel};
use crate::visitor::{Gate, Tls, Visitor};
use crate::{b64url, from_b64url, now_s};

/// A machine whose clock says a time before this one has not set its clock
/// (2026-01-01): it checks a token in everything but its times, as the
/// protocol has it.
const CLOCK_SET_AFTER: u64 = 1_767_225_600;

/// What the link is started with.
#[derive(Debug, Clone)]
pub struct Options {
    /// The account service's address (`--remote-link`).
    pub remote_link: String,
    /// Further root certificates (DER) for the account service and the
    /// certificate authority, trusted beside the machine's own: what
    /// `--extra-roots` named, as the program read it.
    pub extra_roots: Vec<Vec<u8>>,
    /// HomeSM's version.
    pub version: String,
    /// The machine's model.
    pub model: String,
    pub timing: Timing,
    /// The service root's public keys, which sign the list of the account
    /// service's keys: those built into the program unless a test names
    /// others. A person who runs an issuer of their own builds the program
    /// with that issuer's root keys.
    pub roots: Vec<RootKey>,
}

impl Options {
    pub fn new(remote_link: &str, version: &str, model: &str) -> Options {
        Options {
            remote_link: remote_link.to_owned(),
            extra_roots: Vec::new(),
            version: version.to_owned(),
            model: model.to_owned(),
            timing: Timing::default(),
            roots: keylist::builtin_roots(),
        }
    }
}

/// The link's times: the protocol's own unless a test shortens them.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// The token is renewed this long after it was issued.
    pub renew_every: Duration,
    /// The account service is asked again for someone who looks at most
    /// this often. A look that comes sooner is answered by one call when
    /// this time is over, or when a wait the service named is over, if that
    /// is later.
    pub ask_again: Duration,
    /// The first pause before a relay is connected to again, and the longest.
    pub reconnect_first: Duration,
    pub reconnect_max: Duration,
    /// The people of the home are told once renewals have failed this long.
    pub told_after: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            renew_every: Duration::from_secs(api::TOKEN_RENEWAL_S),
            ask_again: Duration::from_secs(api::ASK_AGAIN_S),
            reconnect_first: Duration::from_secs(u64::from(RECONNECT_FIRST_S)),
            reconnect_max: Duration::from_secs(u64::from(RECONNECT_MAX_S)),
            told_after: Duration::from_secs(licence::RENEWAL_FAILING_TOLD_AFTER_S),
        }
    }
}

/// One of the two documents the link keeps (`state.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// What the home is to its account. Part of a backup.
    State,
    /// Keys, the token, the certificate. Never part of a backup.
    Secret,
}

/// The two documents as they were last saved.
#[derive(Debug, Clone, Default)]
pub struct Stored {
    pub state: Option<String>,
    pub secret: Option<String>,
}

/// What the link asks of the core.
pub trait Host: Send + Sync + 'static {
    /// What the people of the home call it, for the account pages.
    fn home_name(&self) -> String;
    /// Keeps a document, or erases it (`None`).
    fn save(&self, part: Part, document: Option<String>);
    /// The link's state changed.
    fn changed(&self, status: &Status);
    /// Serves a visitor's decrypted connection, as arrived through the relay.
    fn serve(&self, visitor: Visitor);
    /// The home was linked to an account.
    fn linked(&self);
    /// The home is linked no more: it left its account, or the account
    /// service no longer knows it.
    fn unlinked(&self);
}

/// Why the link did not do what it was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkError {
    /// The home is linked already.
    Linked,
    /// The home is not linked.
    NotLinked,
    /// The account service could not be reached, or refused.
    Service { why: String, retry_after_s: Option<u64> },
    /// The link's task has stopped.
    Stopped,
    /// This build holds no key of the service root: it cannot use Remote Link.
    NoServiceRoot,
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LinkError::Linked => f.write_str("the home is linked already"),
            LinkError::NotLinked => f.write_str("the home is not linked"),
            LinkError::Service { why, .. } => f.write_str(why),
            LinkError::Stopped => f.write_str("Remote Link has stopped"),
            LinkError::NoServiceRoot => f.write_str(
                "this build of HomeSM holds no key of the service root, so it cannot use Remote Link",
            ),
        }
    }
}

impl std::error::Error for LinkError {}

enum Command {
    Begin(oneshot::Sender<Result<Status, LinkError>>),
    Cancel(oneshot::Sender<Status>),
    Turn(bool, oneshot::Sender<Result<Status, LinkError>>),
    Leave(oneshot::Sender<Status>),
    Looked,
}

/// The core's handle to the link. Cheap to clone; the link's task ends when
/// the last one is dropped.
#[derive(Clone)]
pub struct Link {
    commands: mpsc::Sender<Command>,
    status: watch::Receiver<Status>,
    /// The visitors' TLS, shared with the task's gate: the administrator's
    /// switch is set here.
    tls: Arc<Tls>,
    _task: Arc<Stop>,
}

impl Link {
    /// Starts the link with what was kept. A home that is linked and on
    /// opens its tunnels again.
    pub fn start(options: Options, host: Arc<dyn Host>, stored: Stored) -> Link {
        let (commands, inbox) = mpsc::channel(COMMANDS);
        let (status_tx, status) = watch::channel(Status::default());
        let tls = Arc::new(Tls::default());
        let task = Task::new(options, host, stored, status_tx, tls.clone());
        // What was kept says the state before the task has run once.
        task.status_tx.send_replace(task.status());
        let task = tokio::spawn(task.run(inbox));
        Link {
            commands,
            status,
            tls,
            _task: Arc::new(Stop(task)),
        }
    }

    /// The link's state now.
    pub fn status(&self) -> Status {
        self.status.borrow().clone()
    }

    /// Someone opened the Remote Link page: a home that is linked asks the account
    /// service for a fresh token and its services, at most once a minute
    /// and never before a wait the service named is over. Sooner than a
    /// minute after the last call, the home asks once when the minute and
    /// such a wait are over, whether it can connect with what it holds or
    /// not. Never waits.
    pub fn looked(&self) {
        let _ = self.commands.try_send(Command::Looked);
    }

    /// The administrator's switch "From outside: post-quantum connections
    /// only": with it on, a visitor's handshake agrees the hybrid key
    /// exchange or fails. It holds for handshakes from now on.
    /// The app's link through the relay: the link key's TLS configuration
    /// while the home has one (the core's app_link.rs), none to refuse it.
    pub fn set_app_link(&self, config: Option<std::sync::Arc<rustls::ServerConfig>>) {
        self.tls.set_app_link(config);
    }

    pub fn set_post_quantum_only(&self, on: bool) {
        self.tls.set_post_quantum_only(on);
    }

    /// Starts linking: the hub key is made when there is none, and a link
    /// code is asked for. Answers the state, with the code.
    pub async fn begin(&self) -> Result<Status, LinkError> {
        self.ask(Command::Begin).await?
    }

    /// Stops linking.
    pub async fn cancel(&self) -> Result<Status, LinkError> {
        self.ask(Command::Cancel).await
    }

    /// Turns the link off or on.
    pub async fn turn(&self, on: bool) -> Result<Status, LinkError> {
        self.ask(|answer| Command::Turn(on, answer)).await?
    }

    /// The home leaves its account: the account service is told, and the
    /// key, the token and the certificate are erased whether or not it
    /// could be.
    pub async fn leave(&self) -> Result<Status, LinkError> {
        self.ask(Command::Leave).await
    }

    async fn ask<T>(&self, command: impl FnOnce(oneshot::Sender<T>) -> Command) -> Result<T, LinkError> {
        let (answer, answered) = oneshot::channel();
        self.commands
            .send(command(answer))
            .await
            .map_err(|_| LinkError::Stopped)?;
        answered.await.map_err(|_| LinkError::Stopped)
    }
}

/// The tunnel to one relay, as the task holds it.
struct Slot {
    status: RelayStatus,
    _task: Stop,
}

/// What the task that waits on a link code tells.
enum Waited {
    Linked(Box<Linked>),
    /// The code ran out, or the service no longer knows it.
    Ended,
}

#[derive(Default)]
struct Certificate {
    facts: Option<Facts>,
    renews: Option<u64>,
    error: Option<String>,
}

struct Task {
    options: Options,
    host: Arc<dyn Host>,
    /// To the account service: our own link.
    http: Arc<Http>,
    /// To the certificate authorities: a client to the internet.
    acme_http: Arc<Http>,
    kept: Kept,
    secret: Option<Secret>,
    account: Option<Arc<Account>>,
    identity: Option<Arc<Identity>>,
    /// The hub key's thumbprint.
    fingerprint: Option<String>,
    /// The claims of the token the home holds.
    claims: Option<Claims>,
    /// A link code that is open, and the task that waits on it.
    linking: Option<(LinkCode, Stop)>,
    code_ended: bool,
    waited_tx: mpsc::Sender<Waited>,
    waited_rx: mpsc::Receiver<Waited>,
    slots: Vec<Slot>,
    token_tx: watch::Sender<Option<Token>>,
    told_tx: mpsc::Sender<(String, Told)>,
    told_rx: mpsc::Receiver<(String, Told)>,
    gate: Arc<Gate>,
    certificate: Certificate,
    keeper: Option<Stop>,
    cert_tx: mpsc::Sender<CertTold>,
    cert_rx: mpsc::Receiver<CertTold>,
    up_tx: watch::Sender<bool>,
    acme_tx: watch::Sender<Option<Acme>>,
    look: Arc<Notify>,
    /// When the account service is next asked for a token.
    renew_at: Option<Instant>,
    /// The call at `renew_at` answers someone who looked less than a minute
    /// after the last one, or before a wait the service named was over: it
    /// asks for the home's services too, as a look does. One flag beside
    /// the one timer, however many looked. It stays set until a call has
    /// asked for the home's services.
    look_waits: bool,
    /// The end of the wait the account service named when it last answered
    /// the call for a token (`retry_after_s`), and the same for the call
    /// for the home's services: no look brings a call before the later of
    /// them ([`Task::named_wait`]). None when the last answer named none;
    /// an answer that is not the contract's, like a call the service did
    /// not answer, leaves what stands.
    token_wait: Option<Instant>,
    services_wait: Option<Instant>,
    /// Renewals in a row that brought no token the home accepts.
    renew_failures: u32,
    /// Since when renewals fail, whatever the cause.
    failing_since: Option<u64>,
    /// Since when the account service has not answered a renewal.
    service_since: Option<u64>,
    /// The account service's last token was one this home did not accept.
    token_refused: bool,
    service_reached: Option<bool>,
    asked_at: Option<Instant>,
    services_asked_at: Option<Instant>,
    keys_asked_at: Option<Instant>,
    /// What a relay last said of the month's traffic: the month and the bytes.
    relay_said: Option<(String, u64)>,
    /// What a relay said of the month's traffic against the licence's fair
    /// use (`fair_use_near`, `fair_use_reached`), and in which month.
    fair_use: Option<(String, &'static str)>,
    /// What else the relays said that the people of the home should know.
    notices: Vec<&'static str>,
    /// Times in a row a relay refused the home's token and asked for a
    /// fresh one, with no tunnel opened since.
    relay_asks: u32,
    usage_saved_at: Instant,
    status_tx: watch::Sender<Status>,
}

impl Task {
    fn new(
        options: Options,
        host: Arc<dyn Host>,
        stored: Stored,
        status_tx: watch::Sender<Status>,
        tls: Arc<Tls>,
    ) -> Task {
        let roots: Vec<rustls::pki_types::CertificateDer<'static>> = options
            .extra_roots
            .iter()
            .map(|der| rustls::pki_types::CertificateDer::from(der.clone()))
            .collect();
        let read = |what: &str, text: Option<&String>, format: u32| -> Option<serde_json::Value> {
            let value: serde_json::Value = serde_json::from_str(text?)
                .map_err(|e| tracing::warn!("Remote Link: what was kept of the {what} cannot be read: {e}"))
                .ok()?;
            // A document of another format is another program's: left
            // alone. Keys of an earlier format are not read: the home is
            // linked again, as after a backup without its keys.
            (value["format"].as_u64() == Some(u64::from(format))).then_some(value)
        };
        let kept = read("link", stored.state.as_ref(), crate::state::FORMAT)
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let secret = read("keys", stored.secret.as_ref(), crate::state::SECRET_FORMAT)
            .and_then(|v| serde_json::from_value(v).ok());
        let (waited_tx, waited_rx) = mpsc::channel(1);
        let (told_tx, told_rx) = mpsc::channel(EVENTS);
        let (cert_tx, cert_rx) = mpsc::channel(EVENTS);
        Task {
            http: Arc::new(Http::new(roots.clone(), &options.version, homesm_tls::Link::Own)),
            acme_http: Arc::new(Http::new(roots, &options.version, homesm_tls::Link::Outside)),
            options,
            host,
            kept,
            secret,
            account: None,
            identity: None,
            fingerprint: None,
            claims: None,
            linking: None,
            code_ended: false,
            waited_tx,
            waited_rx,
            slots: Vec::new(),
            token_tx: watch::channel(None).0,
            told_tx,
            told_rx,
            gate: Arc::new(Gate::new(tls)),
            certificate: Certificate::default(),
            keeper: None,
            cert_tx,
            cert_rx,
            up_tx: watch::channel(false).0,
            acme_tx: watch::channel(None).0,
            look: Arc::new(Notify::new()),
            renew_at: None,
            look_waits: false,
            token_wait: None,
            services_wait: None,
            renew_failures: 0,
            failing_since: None,
            service_since: None,
            token_refused: false,
            service_reached: None,
            asked_at: None,
            services_asked_at: None,
            keys_asked_at: None,
            relay_said: None,
            fair_use: None,
            notices: Vec::new(),
            relay_asks: 0,
            usage_saved_at: Instant::now(),
            status_tx,
        }
    }

    async fn run(mut self, mut inbox: mpsc::Receiver<Command>) {
        self.resume().await;
        let ended = self.gate.ended.clone();
        loop {
            self.publish();
            let timer = self.renew_at;
            let due = async {
                match timer {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            // The moment the people of the home are told that renewal fails:
            // the state is worked out again then, and handed on.
            let tell = self.tell_at();
            let told = async {
                match tell {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                command = inbox.recv() => match command {
                    Some(command) => self.command(command).await,
                    // The core let go of the link.
                    None => break,
                },
                Some((relay, told)) = self.told_rx.recv() => self.told(&relay, told).await,
                Some(told) = self.cert_rx.recv() => self.cert_told(told),
                Some(waited) = self.waited_rx.recv() => self.waited(waited).await,
                _ = due => self.due().await,
                _ = told => {}
                _ = ended.notified() => {
                    if self.usage_saved_at.elapsed() >= USAGE_SAVE_EVERY {
                        self.count_usage(true);
                    }
                }
            }
        }
        self.count_usage(true);
    }

    // ------------------------------------------------------------ keeping

    fn save_state(&self) {
        match serde_json::to_string(&self.kept) {
            Ok(document) => self.host.save(Part::State, Some(document)),
            Err(e) => tracing::warn!("Remote Link: the link's state could not be written: {e}"),
        }
    }

    fn save_secret(&self) {
        let document = match &self.secret {
            None => None,
            Some(secret) => match serde_json::to_string(secret) {
                Ok(document) => Some(document),
                Err(e) => {
                    tracing::warn!("Remote Link: the link's keys could not be written: {e}");
                    return;
                }
            },
        };
        self.host.save(Part::Secret, document);
    }

    /// Adds the bytes counted since the last time to the month's count.
    fn count_usage(&mut self, save: bool) {
        let month = month_of(now_s());
        let carried = self.gate.take_carried();
        if self.kept.usage.month != month {
            self.kept.usage.month = month;
            self.kept.usage.bytes = 0;
        }
        self.kept.usage.bytes = self.kept.usage.bytes.saturating_add(carried);
        if save && (carried > 0 || self.usage_saved_at.elapsed() >= USAGE_SAVE_EVERY) {
            self.usage_saved_at = Instant::now();
            if self.kept.linked {
                self.save_state();
            }
        }
    }

    // ------------------------------------------------------------- status

    fn token_valid(&self, now: u64) -> bool {
        self.claims
            .as_ref()
            .is_some_and(|c| now < c.exp || now < CLOCK_SET_AFTER)
    }

    fn status(&self) -> Status {
        let now = now_s();
        let relays: Vec<RelayStatus> = self.slots.iter().map(|s| s.status.clone()).collect();
        let (state, reason) = phase(&Seen {
            kept: &self.kept,
            linking: self.linking.is_some(),
            code_ended: self.code_ended,
            relays: &relays,
            certificate: self.gate.tls.has_certificate(now),
            claims: self.claims.as_ref(),
            token_valid: self.token_valid(now),
            service_reached: self.service_reached,
            renewal_failed: self.renew_failures > 0,
            token_refused: self.token_refused,
            no_service_root: self.options.roots.is_empty(),
        });
        let linked = self.kept.linked;
        let licence = match (&self.claims, &self.kept.ended) {
            _ if !linked => None,
            (claims, Some(_)) => Some(LicenceStatus {
                state: "ended".into(),
                features: Vec::new(),
                paid_until: claims.as_ref().map(|c| c.licence.paid_until),
                grace_until: None,
            }),
            (Some(claims), None) => Some(LicenceStatus {
                state: claims.licence.state.as_str().to_owned(),
                features: claims
                    .licence
                    .features
                    .iter()
                    .map(|f| f.as_str().to_owned())
                    .collect(),
                paid_until: Some(claims.licence.paid_until),
                grace_until: claims.licence.grace_until,
            }),
            (None, None) => None,
        };
        let month = month_of(now);
        let counted = if self.kept.usage.month == month {
            self.kept.usage.bytes
        } else {
            0
        };
        let said = match &self.relay_said {
            Some((of, bytes)) if *of == month => *bytes,
            _ => 0,
        };
        // What was said of a month's traffic is said for that month.
        let notices = self
            .fair_use
            .iter()
            .filter(|(of, _)| *of == month)
            .map(|(_, kind)| *kind)
            .chain(self.notices.iter().copied())
            .chain(self.renewal_failing(now).then_some("renewal_failing"))
            .collect();
        Status {
            state,
            linked,
            on: self.kept.on,
            reason,
            link: self.linking.as_ref().map(|(code, _)| LinkOffer {
                code: code.code.to_string(),
                url: code.link.clone(),
                ends: code.ends_at,
            }),
            name: self
                .kept
                .name
                .as_ref()
                .filter(|_| linked)
                .map(|n| n.as_str().to_owned()),
            address: self.kept.address.clone().filter(|_| linked),
            account: self.kept.account.clone().filter(|_| linked),
            hub_key: self.fingerprint.clone(),
            relays,
            certificate: linked.then(|| CertificateStatus {
                expires: self.certificate.facts.as_ref().map(|f| f.not_after),
                renews: self.certificate.renews,
                error: self.certificate.error.clone(),
            }),
            token_expires: self.claims.as_ref().filter(|_| linked).map(|c| c.exp),
            service_unreachable_since: self.service_since,
            licence,
            data: linked.then(|| DataStatus {
                month,
                used_bytes: counted.max(said),
                limit_bytes: self.claims.as_ref().and_then(|c| c.licence.fair_use_bytes),
            }),
            notices,
        }
    }

    /// Whether the people of the home are told that renewal fails: it has
    /// failed for two days, in a home that is linked, on and has a licence.
    fn renewal_failing(&self, now: u64) -> bool {
        let after = self.options.timing.told_after.as_secs();
        self.kept.linked
            && self.kept.on
            && self.kept.ended.is_none()
            && self
                .failing_since
                .is_some_and(|since| now >= since.saturating_add(after))
    }

    /// When [`Task::renewal_failing`] becomes true, while that is ahead.
    fn tell_at(&self) -> Option<Instant> {
        let after = self.options.timing.told_after.as_secs();
        let left = self.failing_since?.saturating_add(after).checked_sub(now_s())?;
        (left > 0).then(|| Instant::now() + Duration::from_secs(left))
    }

    /// Hands the state on when it changed.
    fn publish(&mut self) {
        let status = self.status();
        if *self.status_tx.borrow() != status {
            self.status_tx.send_replace(status.clone());
            self.host.changed(&status);
        }
    }

    // ------------------------------------------------------------ the key

    /// The hub key that was kept, read: a pair of keys.
    fn read_pair(secret: &Secret) -> Result<SigningPair, String> {
        let ec = zeroize::Zeroizing::new(
            from_b64url(&secret.hub_ec).ok_or("the hub key that was kept cannot be read")?,
        );
        let ml = zeroize::Zeroizing::new(
            from_b64url(&secret.hub_ml).ok_or("the hub key that was kept cannot be read")?,
        );
        SigningPair::from_pkcs8_der(&ec, &ml)
            .map_err(|e| format!("the hub key that was kept cannot be used: {e}"))
    }

    /// Makes what the hub key is used through: the account service's client
    /// and the tunnel's certificate and proof.
    fn arm(&mut self) -> Result<(), String> {
        let secret = self.secret.as_ref().ok_or("the home has no hub key")?;
        let key = Self::read_pair(secret)?;
        let tunnel_key = Self::read_pair(secret)?;
        self.fingerprint = Some(key.thumbprint().to_string());
        self.identity = Some(Arc::new(Identity::new(tunnel_key)?));
        self.account = Some(Arc::new(Account::new(
            self.http.clone(),
            &self.options.remote_link,
            key,
        )));
        Ok(())
    }

    /// The hub key, made when the home has none.
    fn hub_key(&mut self) -> Result<Arc<Account>, String> {
        if self.secret.is_none() {
            let pair = SigningPair::generate().map_err(|e| format!("the hub key cannot be made: {e}"))?;
            let written = |e| format!("the hub key cannot be written: {e}");
            let ec = pair.ec_pkcs8_der().map_err(written)?;
            let ml = pair.ml_pkcs8_der().map_err(written)?;
            self.secret = Some(Secret::new(b64url(&ec), b64url(&ml)));
            self.save_secret();
        }
        if self.account.is_none() {
            self.arm()?;
        }
        self.account
            .clone()
            .ok_or_else(|| "the hub key cannot be used".to_owned())
    }

    // ------------------------------------------------------------ at start

    async fn resume(&mut self) {
        if self.secret.is_some()
            && let Err(why) = self.arm()
        {
            tracing::warn!("Remote Link: {why}");
        }
        if !self.kept.linked {
            return;
        }
        if self.account.is_none() {
            // The state of a linked home without its key: a backup put back,
            // here or on another machine. The key was never in it, so the
            // home links again; its installation's id tells the account
            // pages which home it is.
            tracing::info!(
                "Remote Link: the home's key is not here (a backup was put back): it is to be linked again"
            );
            self.kept = Kept {
                installation: self.kept.installation.take(),
                usage: std::mem::take(&mut self.kept.usage),
                ..Kept::default()
            };
            self.secret = None;
            self.save_state();
            self.save_secret();
            // What followed the link is turned off again: a backup brings
            // the home's settings back as they were while it was linked.
            self.host.unlinked();
            return;
        }
        let host = self.kept.host();
        self.gate.tls.set_host(host.clone());
        if let Some(stored) = self.secret.as_ref().and_then(|s| s.certificate.clone())
            && Some(&stored.host) == host.as_ref()
        {
            let key = from_b64url(&stored.key)
                .map(zeroize::Zeroizing::new)
                .filter(|key| crate::cert::is_certificate_key(key));
            match key
                .ok_or_else(|| format!("its key is not an {} key", crate::cert::CERTIFICATE_KEY_ALGORITHM))
                .and_then(|key| self.gate.tls.set_certificate(&stored.chain, &key))
            {
                Ok(facts) => self.certificate.facts = Some(facts),
                Err(why) => {
                    // A new key is made and the certificate ordered again.
                    tracing::warn!("Remote Link: the certificate that was kept is not used: {why}");
                    if let Some(secret) = &mut self.secret {
                        secret.certificate = None;
                    }
                    self.save_secret();
                }
            }
        }
        self.acme_tx.send_replace(self.kept.acme.clone());
        if !self.kept.on {
            return;
        }
        if let Some(token) = self.secret.as_ref().and_then(|s| s.token.clone()) {
            match self.read_token(&token).await {
                Ok(Read::Usable(claims)) => {
                    self.claims = Some(claims);
                    self.token_tx.send_replace(Some(token));
                }
                // Still what the page shows of the licence; no tunnel opens with it.
                Ok(Read::Expired(claims)) => self.claims = Some(claims),
                Err(why) => tracing::warn!("Remote Link: the licence token that was kept is not used: {why}"),
            }
        }
        if self.kept.relays.is_empty() || self.kept.acme.is_none() {
            self.learn_services().await;
        }
        self.schedule_renewal();
        self.start_tunnels();
    }

    // ------------------------------------------------------------ commands

    async fn command(&mut self, command: Command) {
        match command {
            Command::Begin(answer) => {
                let begun = self.begin().await;
                let _ = answer.send(begun.map(|()| self.status()));
            }
            Command::Cancel(answer) => {
                self.linking = None;
                let _ = answer.send(self.status());
            }
            Command::Turn(on, answer) => {
                let turned = self.turn(on).await;
                let _ = answer.send(turned.map(|()| self.status()));
            }
            Command::Leave(answer) => {
                self.leave().await;
                let _ = answer.send(self.status());
            }
            Command::Looked => {
                self.count_usage(false);
                self.looked().await;
            }
        }
    }

    /// Someone opened the Remote Link page of a home that is linked and on: the
    /// account service is asked now, when it was last asked a minute ago or
    /// longer and no wait it named stands. Inside the minute the home asks
    /// once when the minute is over, whether it can connect with what it
    /// holds or not: a person back from paying or from ending the licence
    /// at the account pages sees the change without looking again. While a
    /// wait the service named stands, the call a look brings is made when
    /// that wait and the minute are both over, never sooner.
    async fn looked(&mut self) {
        if !(self.kept.linked && self.kept.on) {
            return;
        }
        match (self.minute_end(), self.named_wait()) {
            (None, None) => self.renew(true).await,
            // The later of the two moments.
            (minute, named) => {
                if let Some(at) = minute.max(named) {
                    self.look_again(at);
                }
            }
        }
    }

    /// The end of the minute after the last call, while it is ahead.
    fn minute_end(&self) -> Option<Instant> {
        let now = Instant::now();
        self.asked_at
            .map(|asked| asked + self.options.timing.ask_again)
            .filter(|end| *end > now)
    }

    /// The moment of the link's timer has come: the account service is
    /// asked for a token. The call a look waited for is a look's, with the
    /// home's services. A call that comes while a wait the service named
    /// stands is none (a relay asked for a token sooner, or the service
    /// has named a longer wait since): it asks for the token alone, and
    /// the look stays kept for a call of its own, whatever this one
    /// brought.
    async fn due(&mut self) {
        self.renew_at = None;
        let waited = self.look_waits;
        let looked = self.look_is_due();
        self.renew(looked).await;
        if waited && !looked {
            self.keep_look();
        }
    }

    /// A look is not answered by the call that was just made, which did not
    /// ask for the home's services: the call for it is planned at the later
    /// of the two moments, the end of the minute after that call and the
    /// end of a wait the service named. A look that was kept stays kept
    /// until a call has asked for the home's services.
    fn keep_look(&mut self) {
        if !(self.kept.linked && self.kept.on) {
            return;
        }
        let minute = self.asked_at.map(|asked| asked + self.options.timing.ask_again);
        if let Some(at) = minute.max(self.named_wait()) {
            self.look_again(at);
        }
    }

    /// The end of a wait the account service named that is not over: the
    /// later of the one its last answer to the call for a token named and
    /// the one its last answer to the call for the home's services named.
    fn named_wait(&self) -> Option<Instant> {
        let now = Instant::now();
        self.token_wait.max(self.services_wait).filter(|end| *end > now)
    }

    /// A look came that is not answered at once: the next call is made at
    /// `at`, the end of the minute after the last call or the end of a wait
    /// the service named, whichever is later, unless one is planned sooner.
    /// The one timer carries it, so every further look finds the call
    /// planned already.
    fn look_again(&mut self, at: Instant) {
        if self.renew_at.is_none_or(|planned| at < planned) {
            self.renew_at = Some(at);
        }
        self.look_waits = true;
    }

    /// Whether the call that is due is the one a look waits for. All that
    /// is planned comes a minute after the last call or later, and a look
    /// plans its call for the end of a wait the service named: a call that
    /// comes while such a wait stands was planned sooner for a relay, or
    /// before the service named a longer wait, and is no look's.
    fn look_is_due(&self) -> bool {
        self.look_waits && self.named_wait().is_none()
    }

    async fn begin(&mut self) -> Result<(), LinkError> {
        if self.options.roots.is_empty() {
            return Err(LinkError::NoServiceRoot);
        }
        if self.kept.linked {
            return Err(LinkError::Linked);
        }
        if let Some((code, _)) = &self.linking
            && now_s() < code.ends_at
        {
            return Ok(());
        }
        let service = |why: String| LinkError::Service {
            why,
            retry_after_s: None,
        };
        let account = self.hub_key().map_err(service)?;
        let request = LinkCodeRequest {
            public_key: account.public_key(),
            home_name: fit(&self.host.home_name(), 64, "homesm"),
            version: fit(&self.options.version, 32, "0"),
            model: fit(&self.options.model, 64, "unknown"),
            installation: self.kept.installation.clone(),
        };
        let code = account
            .link_code(&request)
            .await
            .map_err(|e| LinkError::Service {
                retry_after_s: e.retry_after_s(),
                why: e.to_string(),
            })?;
        tracing::info!("Remote Link: a link code is open until {}", code.ends_at);
        let (waited_tx, waited_rx) = mpsc::channel(1);
        self.waited_tx = waited_tx.clone();
        self.waited_rx = waited_rx;
        let wait = tokio::spawn(wait_for_link(account, code.clone(), waited_tx));
        self.linking = Some((code, Stop(wait)));
        self.code_ended = false;
        Ok(())
    }

    async fn waited(&mut self, waited: Waited) {
        self.linking = None;
        match waited {
            Waited::Ended => self.code_ended = true,
            Waited::Linked(linked) => self.linked(*linked).await,
        }
    }

    /// The person linked the home at the account pages. The answer is not
    /// signed and carries the token alone: the installation and the name
    /// come from the token, and the address, the group and the relays from
    /// the signed answer of `GET /services`, asked at once.
    async fn linked(&mut self, linked: Linked) {
        tracing::info!("Remote Link: the home is linked");
        self.kept.installation = None;
        self.kept.name = None;
        self.kept.address = None;
        self.kept.group = None;
        self.kept.relays = Vec::new();
        self.kept.linked = true;
        self.kept.on = true;
        self.kept.removed = false;
        self.kept.ended = None;
        self.code_ended = false;
        self.save_state();
        self.host.linked();
        self.learn_keys().await;
        let taken = self.take_token(linked.token).await;
        self.learn_services().await;
        if !self.kept.linked {
            return;
        }
        if taken {
            self.schedule_renewal();
        } else {
            self.renewal_failed(None);
        }
        self.start_tunnels();
    }

    async fn turn(&mut self, on: bool) -> Result<(), LinkError> {
        if on && self.options.roots.is_empty() {
            return Err(LinkError::NoServiceRoot);
        }
        if !self.kept.linked {
            return Err(LinkError::NotLinked);
        }
        if self.kept.on == on {
            return Ok(());
        }
        self.kept.on = on;
        self.save_state();
        if on {
            // A token that ended while the link was off is renewed first.
            let now = now_s();
            let fresh = self
                .claims
                .as_ref()
                .is_some_and(|c| now < c.iat + self.options.timing.renew_every.as_secs());
            if self.token_valid(now) && fresh {
                self.schedule_renewal();
            } else {
                match (self.minute_end(), self.named_wait()) {
                    (None, None) => self.renew(true).await,
                    // Asked less than a minute ago: as soon as the minute is over.
                    (Some(minute), None) => self.renew_at = Some(minute),
                    // A wait the service named stands: turning the link on
                    // brings no call before it is over, as a look brings
                    // none. The call is made when the wait and the minute
                    // are over, with the home's services, as the one made
                    // at once would have been.
                    (minute, Some(named)) => self.look_again(minute.map_or(named, |end| end.max(named))),
                }
            }
            if self.kept.linked && self.slots.is_empty() {
                self.start_tunnels();
            }
        } else {
            self.stop_tunnels();
            self.renew_at = None;
            self.look_waits = false;
        }
        Ok(())
    }

    async fn leave(&mut self) {
        if self.kept.linked
            && let Some(account) = self.account.clone()
            && let Err(e) = account.unlink().await
        {
            // The home is erased here all the same: a home that cannot
            // reach the service is removed at the account pages.
            tracing::warn!("Remote Link: the account service was not told that the home leaves: {e}");
        }
        self.forget(false);
    }

    /// Erases the key, the token and the certificate, and what the home was
    /// to its account but the installation's id. `removed`: the account
    /// service no longer knows the home.
    fn forget(&mut self, removed: bool) {
        let was_linked = self.kept.linked;
        self.stop_tunnels();
        self.linking = None;
        self.code_ended = false;
        self.secret = None;
        self.account = None;
        self.identity = None;
        self.fingerprint = None;
        self.claims = None;
        self.gate.tls.clear_certificate();
        self.gate.tls.set_host(None);
        self.certificate = Certificate::default();
        self.kept = Kept {
            installation: self.kept.installation.take(),
            removed,
            usage: std::mem::take(&mut self.kept.usage),
            ..Kept::default()
        };
        self.acme_tx.send_replace(None);
        self.renew_at = None;
        self.look_waits = false;
        self.token_wait = None;
        self.services_wait = None;
        self.renew_failures = 0;
        self.failing_since = None;
        self.service_since = None;
        self.token_refused = false;
        self.relay_said = None;
        self.fair_use = None;
        self.notices.clear();
        self.relay_asks = 0;
        self.save_state();
        self.save_secret();
        if was_linked {
            self.host.unlinked();
        }
    }

    // ----------------------------------------------------- account service

    /// The account service answered a renewal, with a token the home took or
    /// with the end of the licence.
    fn service_answered(&mut self) {
        self.service_reached = Some(true);
        self.service_since = None;
        self.failing_since = None;
        self.token_refused = false;
        self.renew_failures = 0;
    }

    /// The list of the account service's keys (`GET /keys`): a file signed
    /// by the service root. Taken only when its signatures verify by the
    /// root keys the program holds and its number is not lower than the
    /// highest the home accepted.
    async fn learn_keys(&mut self) {
        self.keys_asked_at = Some(Instant::now());
        let Some(account) = self.account.clone() else {
            return;
        };
        match account.keys().await {
            Ok(list) => {
                if let Err(e) = self.accept_list(list) {
                    tracing::warn!("Remote Link: the list of keys is not accepted: {e}");
                }
            }
            Err(e) => tracing::warn!("Remote Link: the licence keys were not learnt: {e}"),
        }
    }

    /// Keeps a list of keys the service root signed, unless its number is
    /// lower than the highest the home accepted.
    fn accept_list(&mut self, list: SignedList) -> Result<(), keylist::ListError> {
        self.accept_list_at(list, now_s())
    }

    /// [`Task::accept_list`] at the time `now`. A machine whose clock is not
    /// set takes no first list, and a later one only when its number is not
    /// lower than the highest it took.
    fn accept_list_at(&mut self, list: SignedList, now: u64) -> Result<(), keylist::ListError> {
        let highest = self.secret.as_ref().and_then(|s| s.keys_seq);
        let issuer = crate::account::issuer(&self.options.remote_link);
        let accepted = keylist::verify(&list, &self.options.roots, &issuer, clock(now), highest)?;
        if let Some(secret) = &mut self.secret {
            secret.keys_seq = Some(highest.unwrap_or(0).max(accepted.payload.seq));
            secret.keys = Some(list);
        }
        self.save_secret();
        Ok(())
    }

    /// The keys of the list the home holds.
    fn listed_keys(&self) -> Vec<ListedKey> {
        listed_keys(
            self.secret.as_ref().and_then(|s| s.keys.as_ref()),
            &self.options.roots,
            &crate::account::issuer(&self.options.remote_link),
            now_s(),
            self.secret.as_ref().and_then(|s| s.keys_seq),
        )
    }

    /// Which home a licence token must be for.
    fn ours(&self) -> Ours<'_> {
        Ours {
            hub_key: self.fingerprint.as_deref(),
            installation: self.kept.installation.as_ref(),
            name: self.kept.name.as_ref(),
        }
    }

    /// Checks a licence token as this home takes one ([`judge`]). When it
    /// names a key the home does not have, the key list is asked for again,
    /// at most once a minute.
    async fn read_token(&mut self, token: &Token) -> Result<Read, Refusal> {
        let Some(account) = self.account.clone() else {
            return Err(Refusal::NoKey);
        };
        let issuer = account.issuer();
        let now = now_s();
        let keys = |task: &Task| task.listed_keys();
        let mut read = judge(token, &keys(self), &issuer, now, &self.ours());
        if matches!(read, Err(Refusal::Check(LicenceError::UnknownKey(_))))
            && self
                .keys_asked_at
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(licence::KEYS_ASK_AGAIN_S))
        {
            self.learn_keys().await;
            read = judge(token, &keys(self), &issuer, now, &self.ours());
        }
        read
    }

    /// Takes a token from the account service: checked, and when the home
    /// accepts it kept and sent on to the relays. False when the home does
    /// not accept it: the token it holds, its claims and what is kept stay
    /// as they were.
    async fn take_token(&mut self, token: Token) -> bool {
        match self.read_token(&token).await {
            Ok(Read::Usable(claims)) => {
                self.learn_home(&claims);
                self.claims = Some(claims);
                if let Some(secret) = &mut self.secret {
                    secret.token = Some(token.clone());
                }
                self.save_secret();
                self.token_tx.send_replace(Some(token));
                true
            }
            Ok(Read::Expired(_)) => {
                tracing::warn!(
                    "Remote Link: the account service's licence token is not accepted: it has expired by this machine's clock"
                );
                false
            }
            Err(why) => {
                tracing::warn!("Remote Link: the account service's licence token is not accepted: {why}");
                false
            }
        }
    }

    /// A home that was just linked learns its installation and its name from
    /// its first token. Its address comes from the signed `GET /services`.
    fn learn_home(&mut self, claims: &Claims) {
        if self.kept.installation.is_some() && self.kept.name.is_some() {
            return;
        }
        self.kept.installation = Some(claims.sub.clone());
        self.kept.name = Some(claims.name.clone());
        tracing::info!("Remote Link: the home is {}", claims.name);
        self.save_state();
    }

    /// The earliest moment the account service is asked for a token again
    /// after its last call: never sooner than a person who looks may ask.
    fn not_before(&self, at: Instant) -> Instant {
        match self.asked_at {
            Some(asked) => at.max(asked + self.options.timing.ask_again),
            None => at,
        }
    }

    /// When the token is next renewed: a day after it was issued, on an
    /// exact timer; a day from now while the licence has ended, whatever
    /// token the home still holds; at once while the home holds none that
    /// is valid and no renewal has failed (a machine that was off for longer
    /// than its token lived); after the growing pause once one has.
    fn schedule_renewal(&mut self) {
        let now = now_s();
        let every = self.options.timing.renew_every;
        let held = self.claims.as_ref().filter(|_| self.token_valid(now));
        let wait = if self.kept.ended.is_some() {
            every
        } else if let Some(claims) = held {
            Duration::from_secs((claims.iat + every.as_secs()).saturating_sub(now)).min(every)
        } else if self.renew_failures == 0 {
            Duration::ZERO
        } else {
            retry_pause(self.renew_failures)
        };
        self.renew_at = Some(self.not_before(Instant::now() + wait));
    }

    /// A renewal brought no token the home accepts: the next one after a
    /// pause that grows with every failure, or the one the service named,
    /// counted up to the longest pause. A wait the service named is kept
    /// to its end: no look brings a call before it.
    fn renewal_failed(&mut self, named: Option<Duration>) {
        self.renew_failures = self.renew_failures.saturating_add(1);
        self.failing_since.get_or_insert(now_s());
        let pause = named
            .unwrap_or_else(|| retry_pause(self.renew_failures))
            .min(RENEWAL_MAX_RETRY);
        let at = self.not_before(Instant::now() + pause);
        self.renew_at = Some(at);
        if named.is_some() {
            self.token_wait = Some(at);
        }
    }

    /// Asks for a fresh token (`POST /tokens`), and with `services` for the
    /// home's services again, unless a wait the service named stands once
    /// the token's answer is here ([`Task::services_too`]).
    async fn renew(&mut self, services: bool) {
        self.asked_at = Some(Instant::now());
        // Whoever looked is answered by this call.
        self.look_waits = false;
        let Some(account) = self.account.clone() else {
            return;
        };
        if !self.kept.linked {
            return;
        }
        let mut renewed = false;
        let answer = account.token().await;
        // A wait the service named stands until its next answer, which
        // names another or none.
        if answered_by_service(&answer) {
            self.token_wait = None;
        }
        match answer {
            Ok(answer) => {
                // The service issues tokens: the licence has not ended.
                if self.kept.ended.take().is_some() {
                    tracing::info!("Remote Link: the home has a licence again");
                    self.save_state();
                }
                if self.take_token(answer.token).await {
                    renewed = true;
                    self.service_answered();
                    self.schedule_renewal();
                    // A token whose renewal was due already when it came (a
                    // service that hands out the one it has) is renewed a
                    // day from now, not a minute.
                    let every = self.options.timing.renew_every;
                    let due_already = self
                        .claims
                        .as_ref()
                        .is_some_and(|c| c.iat.saturating_add(every.as_secs()) <= now_s());
                    if due_already {
                        self.renew_at = Some(Instant::now() + every);
                    }
                } else {
                    // The service answered, and the home is no further: a
                    // renewal that failed, never one to ask again at once.
                    self.service_reached = Some(true);
                    self.service_since = None;
                    self.token_refused = true;
                    self.renewal_failed(None);
                }
                if self.kept.on && self.slots.is_empty() {
                    self.start_tunnels();
                }
            }
            Err(e) if e.is_unknown_key() => {
                tracing::warn!(
                    "Remote Link: the account service no longer knows this home: it is linked no more"
                );
                self.forget(true);
                return;
            }
            Err(CallError::Refused { error, .. }) if error.error.code == ErrorCode::LicenceEnded => {
                self.service_answered();
                let state = error
                    .error
                    .state
                    .as_ref()
                    .map_or("ended", |s| s.as_str())
                    .to_owned();
                if self.kept.ended.as_deref() != Some(state.as_str()) {
                    tracing::info!("Remote Link: the licence has ended; the tunnels rest");
                    self.kept.ended = Some(state);
                    self.save_state();
                }
                self.stop_tunnels();
                self.schedule_renewal();
            }
            Err(e) => {
                tracing::warn!("Remote Link: the licence token was not renewed: {e}");
                self.service_since.get_or_insert(now_s());
                self.service_reached = Some(!matches!(e, CallError::Unreachable(_)));
                self.token_refused = false;
                self.renewal_failed(e.retry_after_s().map(Duration::from_secs));
            }
        }
        if services && self.kept.linked {
            self.services_too().await;
        }
        // Once a day: with a renewal on the link's own timer that brought a
        // token, the certificate's task reads its authority's renewal
        // information again.
        if renewed && !services {
            self.look.notify_one();
        }
    }

    /// The second call of the two a look brings, after the one for a token:
    /// the home's services, asked for only while no wait the service named
    /// stands. When the token's answer has just named one (the service is
    /// busy, or was asked too often), a call for the services now would
    /// come inside that wait: it is not made, and the look stays kept for
    /// the call at the end of the wait, which asks for both.
    async fn services_too(&mut self) {
        if self.named_wait().is_some() {
            self.keep_look();
        } else {
            self.learn_services().await;
        }
    }

    /// The home's group, relays and certificate authorities (`GET /services`).
    async fn learn_services(&mut self) {
        self.services_asked_at = Some(Instant::now());
        let Some(account) = self.account.clone() else {
            return;
        };
        let answer = account.services().await;
        // The wait the service's answer names, counted up to the longest
        // pause, or none.
        if answered_by_service(&answer) {
            self.services_wait = answer
                .as_ref()
                .err()
                .and_then(CallError::retry_after_s)
                .map(|wait| Instant::now() + Duration::from_secs(wait).min(RENEWAL_MAX_RETRY));
        }
        let answer = match answer {
            Ok(signed) => match self.check_services(&signed, &account.issuer()).await {
                Ok(services) => Ok(services),
                Err(e) => {
                    tracing::warn!("Remote Link: the home's services are not taken: {e}");
                    return;
                }
            },
            Err(e) => Err(e),
        };
        match answer {
            Ok(services) => {
                self.service_reached = Some(true);
                self.take_services(services);
            }
            Err(e) if e.is_unknown_key() => {
                tracing::warn!(
                    "Remote Link: the account service no longer knows this home: it is linked no more"
                );
                self.forget(true);
            }
            Err(e) => {
                tracing::warn!("Remote Link: the home's services were not learnt: {e}");
                if matches!(e, CallError::Unreachable(_)) {
                    self.service_reached = Some(false);
                }
            }
        }
    }

    /// Takes what a signed answer of `GET /services` holds. The home's own
    /// address is `https://` and the answer's host name, taken only when it
    /// is the name the token gives the home; otherwise nothing of the
    /// answer is taken. False then.
    fn take_services(&mut self, services: Services) -> bool {
        let named = self.kept.name.as_ref();
        if !named.is_some_and(|name| api::is_host_of(&services.host, name)) {
            tracing::warn!(
                "Remote Link: the home's services are not taken: the host {} is not this home's name",
                services.host
            );
            return false;
        }
        let address = format!("https://{}", services.host);
        let changed =
            services.relays != self.kept.relays || self.kept.address.as_deref() != Some(address.as_str());
        let before = self.kept.clone();
        self.kept.address = Some(address);
        self.gate.tls.set_host(self.kept.host());
        self.kept.group = Some(services.group);
        self.kept.relays = services.relays;
        self.kept.acme = Some(services.acme.clone());
        self.kept.account = Some(services.account);
        self.acme_tx.send_replace(Some(services.acme));
        if self.kept != before {
            self.save_state();
        }
        if changed {
            if !self.slots.is_empty() {
                tracing::info!(
                    "Remote Link: the home's relays or its address changed; its tunnels are opened again"
                );
                self.stop_tunnels();
            }
            self.start_tunnels();
        }
        true
    }

    /// Checks a signed answer of `GET /services`: both signatures by the
    /// answers keys of the list, for this installation, in its time. When
    /// it names a key the home does not have, the list is asked for again,
    /// at most once a minute.
    async fn check_services(
        &mut self,
        signed: &homesm_remote_link_proto::jws::Jws,
        issuer: &str,
    ) -> Result<Services, AnswerError> {
        let Some(installation) = self.kept.installation.clone() else {
            return Err(AnswerError::Installation);
        };
        let now = clock(now_s());
        let mut checked = answers::verify(signed, &self.listed_keys(), issuer, &installation, now);
        if matches!(checked, Err(AnswerError::Jws(JwsError::UnknownKey(_))))
            && self
                .keys_asked_at
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(licence::KEYS_ASK_AGAIN_S))
        {
            self.learn_keys().await;
            checked = answers::verify(signed, &self.listed_keys(), issuer, &installation, now);
        }
        checked
    }

    /// A relay asked for a fresh token: the account service is asked now,
    /// or as soon as a minute has passed since it was last asked. `refused`:
    /// the relay refused the token the home holds. While no tunnel opens,
    /// each such call waits twice as long after the last one as the one
    /// before, up to 6 hours: a relay that refuses every token (one set up
    /// wrongly, or a second machine with this home's key) is no reason to
    /// ask every minute.
    fn renew_soon(&mut self, refused: bool) {
        let mut again = self.options.timing.ask_again;
        if refused {
            again = again
                .saturating_mul(1u32 << self.relay_asks.min(16))
                .min(RENEWAL_MAX_RETRY.max(again));
            self.relay_asks = self.relay_asks.saturating_add(1);
        }
        let at = match self.asked_at {
            Some(asked) if asked.elapsed() < again => asked + again,
            _ => Instant::now(),
        };
        if self.renew_at.is_none_or(|planned| at < planned) {
            self.renew_at = Some(at);
        }
    }

    // ------------------------------------------------------------- tunnels

    fn start_tunnels(&mut self) {
        if !(self.kept.linked && self.kept.on && self.kept.ended.is_none()) || !self.slots.is_empty() {
            return;
        }
        let (Some(identity), Some(host)) = (self.identity.clone(), self.kept.host()) else {
            return;
        };
        // Without a token that is valid no relay opens a tunnel: they start
        // when the renewal brings one.
        if !self.token_valid(now_s()) {
            return;
        }
        self.gate.tls.set_host(Some(host.clone()));
        // What tasks of tunnels that were stopped still had to say is not heard.
        let (told_tx, told_rx) = mpsc::channel(EVENTS);
        self.told_tx = told_tx;
        self.told_rx = told_rx;
        let timing = self.options.timing;
        for relay in self.kept.relays.iter().take(MAX_RELAYS) {
            let status = RelayStatus {
                id: relay.id.clone(),
                host: relay.host.clone(),
                state: TunnelState::Connecting,
                since: None,
                reason: None,
            };
            let tunnel = Tunnel {
                relay: relay.clone(),
                identity: identity.clone(),
                gate: self.gate.clone(),
                host: self.host.clone(),
                token: self.token_tx.subscribe(),
                told: self.told_tx.clone(),
                client: fit(&format!("homesm/{}", self.options.version), 64, "homesm"),
                pauses: Pauses {
                    first: timing.reconnect_first,
                    max: timing.reconnect_max,
                },
            };
            self.slots.push(Slot {
                status,
                _task: Stop(tokio::spawn(tunnel::run(tunnel))),
            });
        }
        // The certificate's task waits for a tunnel by itself.
        let (cert_tx, cert_rx) = mpsc::channel(EVENTS);
        self.cert_tx = cert_tx;
        self.cert_rx = cert_rx;
        let current = self.certificate.facts.clone().zip(
            self.secret
                .as_ref()
                .and_then(|s| s.certificate.as_ref())
                .map(|c| c.directory.clone()),
        );
        let keeper = Keeper {
            http: self.acme_http.clone(),
            tls: self.gate.tls.clone(),
            host,
            acme: self.acme_tx.subscribe(),
            up: self.up_tx.subscribe(),
            look: self.look.clone(),
            told: self.cert_tx.clone(),
            accounts: self
                .secret
                .as_ref()
                .map(|s| s.acme_accounts.clone())
                .unwrap_or_default(),
            current,
        };
        self.keeper = Some(Stop(tokio::spawn(acme::keep(keeper))));
    }

    fn stop_tunnels(&mut self) {
        self.slots.clear();
        self.keeper = None;
        self.up_tx.send_replace(false);
        self.gate.tls.clear_challenge();
        self.count_usage(true);
    }

    async fn told(&mut self, relay: &str, told: Told) {
        match told {
            Told::State { state, reason } => {
                if let Some(slot) = self.slots.iter_mut().find(|s| s.status.id == relay) {
                    slot.status.since = match state {
                        TunnelState::Connected => Some(now_s()),
                        TunnelState::Leaving => slot.status.since,
                        _ => None,
                    };
                    slot.status.state = state;
                    slot.status.reason = reason;
                }
                if state == TunnelState::Connected {
                    self.relay_asks = 0;
                }
                let up = self.slots.iter().any(|s| s.status.state.carries());
                if *self.up_tx.borrow() != up {
                    self.up_tx.send_replace(up);
                }
                self.count_usage(!up);
            }
            Told::OtherKey => {
                // The list is where the home learns a relay's key: asked
                // for again, at most once a minute.
                let again = self.options.timing.ask_again;
                if self.services_asked_at.is_none_or(|at| at.elapsed() >= again) {
                    self.learn_services().await;
                }
            }
            Told::NeedToken => self.renew_soon(true),
            Told::Notice(notice) => {
                let month = month_of(now_s());
                match notice.kind {
                    // Reached stands for the rest of its month: near does
                    // not take its place.
                    NoticeKind::FairUseNear => {
                        let reached = self
                            .fair_use
                            .as_ref()
                            .is_some_and(|(of, kind)| *of == month && *kind == "fair_use_reached");
                        if !reached {
                            self.fair_use = Some((month.clone(), "fair_use_near"));
                        }
                    }
                    NoticeKind::FairUseReached => self.fair_use = Some((month.clone(), "fair_use_reached")),
                    NoticeKind::ClientOutdated => {
                        if !self.notices.contains(&"client_outdated") {
                            self.notices.push("client_outdated");
                        }
                    }
                    NoticeKind::TokenExpiresSoon => self.renew_soon(false),
                }
                if let Some(used) = notice.used_bytes {
                    self.relay_said = Some((month, used));
                }
            }
        }
    }

    fn cert_told(&mut self, told: CertTold) {
        match told {
            CertTold::Account(account) => {
                if let Some(secret) = &mut self.secret {
                    secret.acme_accounts.retain(|a| a.directory != account.directory);
                    if secret.acme_accounts.len() >= MAX_ACME_ACCOUNTS {
                        secret.acme_accounts.remove(0);
                    }
                    secret.acme_accounts.push(account);
                }
                self.save_secret();
            }
            CertTold::Issued(stored) => {
                let taken = from_b64url(&stored.key)
                    .ok_or_else(|| "its key cannot be read".to_owned())
                    .and_then(|key| self.gate.tls.set_certificate(&stored.chain, &key));
                match taken {
                    Ok(facts) => {
                        self.certificate.facts = Some(facts);
                        self.certificate.error = None;
                        if let Some(secret) = &mut self.secret {
                            secret.certificate = Some(stored);
                        }
                        self.save_secret();
                    }
                    Err(why) => {
                        tracing::warn!("Remote Link: the certificate that was issued is not used: {why}");
                        self.certificate.error = Some(why);
                    }
                }
            }
            CertTold::Renews(at) => self.certificate.renews = Some(at),
            CertTold::Failed(why) => self.certificate.error = Some(why),
        }
    }
}

/// What a licence token is to this home, when it passed the protocol's
/// checks and is this home's.
#[derive(Debug, PartialEq, Eq)]
enum Read {
    /// Valid now: it can open a tunnel.
    Usable(Claims),
    /// Expired: still what the page shows of the licence.
    Expired(Claims),
}

/// Why this home does not accept a licence token.
#[derive(Debug, PartialEq, Eq)]
enum Refusal {
    /// The home has no hub key to hold a token against.
    NoKey,
    /// It is for another hub key, installation or name.
    OtherHome,
    /// It did not pass the protocol's checks.
    Check(LicenceError),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::NoKey => f.write_str("the home has no hub key"),
            Refusal::OtherHome => f.write_str("the token is for another home"),
            Refusal::Check(e) => e.fmt(f),
        }
    }
}

/// Which home a licence token must be for: this home's hub key, and the
/// installation and the name it was linked as, once it has them.
struct Ours<'a> {
    hub_key: Option<&'a str>,
    installation: Option<&'a InstallationId>,
    name: Option<&'a HomeName>,
}

impl Ours<'_> {
    fn is(&self, claims: &Claims) -> bool {
        self.hub_key == Some(claims.hub_key.as_str())
            && self.installation.is_none_or(|i| *i == claims.sub)
            && self.name.is_none_or(|n| *n == claims.name)
    }
}

/// Checks a licence token as a home takes one: the protocol's checks (the
/// signature with a key of the account service's list, the issuer, the
/// audience, the lifetime, the times against `now`), and that it is this
/// home's. A machine whose clock is not set checks everything but the times.
fn judge(
    token: &Token,
    keys: &[ListedKey],
    issuer: &str,
    now: u64,
    ours: &Ours<'_>,
) -> Result<Read, Refusal> {
    let verified = licence::verify_without_clock(token, keys, issuer).map_err(Refusal::Check)?;
    if !ours.is(&verified.claims) {
        return Err(Refusal::OtherHome);
    }
    if now < CLOCK_SET_AFTER {
        return Ok(Read::Usable(verified.claims));
    }
    match verified.check_time(now) {
        Ok(()) => Ok(Read::Usable(verified.claims)),
        Err(LicenceError::Expired) => Ok(Read::Expired(verified.claims)),
        Err(e) => Err(Refusal::Check(e)),
    }
}

/// The time to check a signed document with: `None` on a machine whose clock
/// is not set, which checks everything but the times.
fn clock(now: u64) -> Option<u64> {
    (now >= CLOCK_SET_AFTER).then_some(now)
}

/// The keys of a kept list, while it is valid by the root keys, the issuer
/// and the clock; none otherwise. `highest` is the highest number the home
/// accepted: a machine whose clock is not set uses a kept list by it alone.
fn listed_keys(
    list: Option<&SignedList>,
    roots: &[RootKey],
    issuer: &str,
    now: u64,
    highest: Option<u64>,
) -> Vec<ListedKey> {
    list.and_then(|list| keylist::verify(list, roots, issuer, clock(now), highest).ok())
        .map(|accepted| accepted.payload.keys)
        .unwrap_or_default()
}

/// Whether the account service itself answered a call: with what the
/// contract has, or with an error of the contract. A call that did not
/// reach it, and an answer that is not the contract's (an error page from
/// what stands in front of the service), are no answer of its own: they
/// name no wait, and a wait the service named before stands through them.
fn answered_by_service<T>(answer: &Result<T, CallError>) -> bool {
    matches!(answer, Ok(_) | Err(CallError::Refused { .. }))
}

/// The pause after the `failures`th renewal in a row that failed.
fn retry_pause(failures: u32) -> Duration {
    RENEWAL_FIRST_RETRY
        .saturating_mul(1u32 << failures.saturating_sub(1).min(16))
        .min(RENEWAL_MAX_RETRY)
}

/// A text within what a body of the account service allows: its first `max`
/// characters, or `otherwise` when there are none.
fn fit(text: &str, max: usize, otherwise: &str) -> String {
    let text: String = text.trim().chars().take(max).collect();
    if text.is_empty() {
        otherwise.to_owned()
    } else {
        text
    }
}

/// Waits until the person has linked the home: one held request at a time,
/// the next at once after `waiting`, while the code is valid. After a call
/// that failed it pauses, 1 s doubling to a minute.
async fn wait_for_link(account: Arc<Account>, code: LinkCode, tell: mpsc::Sender<Waited>) {
    let hold = Duration::from_secs(u64::from(code.wait_s));
    let mut pause = WAIT_FIRST_RETRY;
    loop {
        let left = code.ends_at.saturating_sub(now_s());
        if left == 0 {
            let _ = tell.send(Waited::Ended).await;
            return;
        }
        let asked = Instant::now();
        match account.wait(&code.code, hold).await {
            Ok(WaitAnswer::Linked(linked)) => {
                let _ = tell.send(Waited::Linked(Box::new(linked))).await;
                return;
            }
            Ok(WaitAnswer::Waiting) => {
                pause = WAIT_FIRST_RETRY;
                // A service that answers `waiting` without holding the
                // request is not asked more than once a second.
                if let Some(short) = WAIT_FIRST_RETRY.checked_sub(asked.elapsed()) {
                    tokio::time::sleep(short).await;
                }
            }
            Err(e) => match e.code() {
                Some(
                    ErrorCode::CodeEnded | ErrorCode::NotFound | ErrorCode::Forbidden | ErrorCode::UnknownKey,
                ) => {
                    let _ = tell.send(Waited::Ended).await;
                    return;
                }
                _ => {
                    tracing::debug!("Remote Link: waiting for the link: {e}");
                    tokio::time::sleep(pause.min(Duration::from_secs(left))).await;
                    pause = (pause * 2).min(WAIT_MAX_RETRY);
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU32, Ordering};

    use homesm_remote_link_proto::licence::{Feature, Licence};
    use homesm_remote_link_proto::service::{self, Alg, KeyUse};

    use super::*;

    const REMOTE_LINK: &str = "https://api.brand.example/v1";
    const ISSUER: &str = "https://api.brand.example";
    const INSTALLATION: &str = "h_k7f2q9k7f2q9k7f2q9k7";
    const NAME: &str = "k7f2q9";
    const LIC_EC: &str = "lic-ec-2027-01";

    /// A pair of a test: made from bytes written here, for nothing else.
    fn key(n: u8) -> SigningPair {
        crate::cert::tests::pair(n)
    }

    fn hub() -> SigningPair {
        key(1)
    }

    /// The account service's keys of a test, set `n`.
    fn service_key(alg: Alg, n: u8) -> service::SigningKey {
        service::SigningKey::for_tests(alg, n).unwrap()
    }

    fn keys() -> Vec<ListedKey> {
        let mut keys = Vec::new();
        for (key_use, n) in [(KeyUse::Licence, 2), (KeyUse::Answers, 3)] {
            let p = key_use.kid_prefix();
            keys.push(ListedKey::new(
                &format!("{p}-ec-2027-01"),
                key_use,
                &service_key(Alg::Es384, n).public(),
                None,
            ));
            keys.push(ListedKey::new(
                &format!("{p}-ml-2027-01"),
                key_use,
                &service_key(Alg::MlDsa87, n).public(),
                None,
            ));
        }
        keys
    }

    /// The service root of a test.
    fn roots(n: u8) -> Vec<RootKey> {
        vec![
            RootKey {
                kid: "root-ec-test-link".into(),
                alg: "ES384".into(),
                public_key: service_key(Alg::Es384, n).public().to_base64url(),
                not_after: None,
            },
            RootKey {
                kid: "root-ml-test-link".into(),
                alg: "ML-DSA-87".into(),
                public_key: service_key(Alg::MlDsa87, n).public().to_base64url(),
                not_after: None,
            },
        ]
    }

    /// A list of `keys()` signed by the root `n`.
    fn list(seq: u64, issued: u64, root: u8) -> SignedList {
        list_of(ISSUER, seq, issued, root)
    }

    /// A list of `keys()` of the issuer `iss`, signed by the root `n`.
    fn list_of(iss: &str, seq: u64, issued: u64, root: u8) -> SignedList {
        let unsigned = keylist::UnsignedList::new(&keylist::Payload {
            kind: keylist::KIND.into(),
            iss: iss.into(),
            seq,
            issued,
            keys: keys(),
        })
        .unwrap();
        let e = service_key(Alg::Es384, root).sign(unsigned.statement()).unwrap();
        let m = service_key(Alg::MlDsa87, root)
            .sign(unsigned.statement())
            .unwrap();
        unsigned
            .assemble(&[
                ("root-ec-test-link", Alg::Es384, &e),
                ("root-ml-test-link", Alg::MlDsa87, &m),
            ])
            .unwrap()
    }

    /// The claims of a token for the test's home, issued at `iat` for an hour.
    fn claims(iat: u64) -> Claims {
        Claims {
            iss: ISSUER.into(),
            sub: InstallationId::parse(INSTALLATION).unwrap(),
            aud: licence::AUDIENCE.into(),
            iat,
            exp: iat + 3600,
            jti: None,
            name: HomeName::parse(NAME).unwrap(),
            hub_key: hub().thumbprint(),
            licence: Licence {
                plan: "cloud".into(),
                features: vec![Feature::RemoteAccess],
                paid_until: iat + 30 * 86_400,
                state: licence::State::Active,
                grace_until: None,
                fair_use_bytes: None,
            },
        }
    }

    /// A token as an account service signs one, whatever its claims say,
    /// with the licence keys of set `n` (2 is the listed one).
    fn token(n: u8, claims: &Claims) -> Token {
        signed(
            licence::TYPE,
            KeyUse::Licence,
            n,
            &serde_json::to_vec(claims).unwrap(),
        )
    }

    fn signed(typ: &str, key_use: KeyUse, n: u8, payload: &[u8]) -> Token {
        let p = key_use.kid_prefix();
        let unsigned = homesm_remote_link_proto::jws::Unsigned::new(
            typ,
            key_use,
            &format!("{p}-ec-2027-01"),
            &format!("{p}-ml-2027-01"),
            payload,
        )
        .unwrap();
        let e = service_key(Alg::Es384, n)
            .sign(unsigned.signing_input(Alg::Es384).as_bytes())
            .unwrap();
        let m = service_key(Alg::MlDsa87, n)
            .sign(unsigned.signing_input(Alg::MlDsa87).as_bytes())
            .unwrap();
        unsigned.assemble(&e, &m).unwrap()
    }

    fn judged(token: &Token, now: u64) -> Result<Read, Refusal> {
        let print = hub().thumbprint();
        let (installation, name) = (
            InstallationId::parse(INSTALLATION).unwrap(),
            HomeName::parse(NAME).unwrap(),
        );
        let ours = Ours {
            hub_key: Some(print.as_str()),
            installation: Some(&installation),
            name: Some(&name),
        };
        judge(token, &keys(), ISSUER, now, &ours)
    }

    #[test]
    fn a_token_is_taken_only_when_it_is_this_homes() {
        let now = now_s();
        let good = claims(now);
        assert_eq!(judged(&token(2, &good), now), Ok(Read::Usable(good.clone())));
        // Another home's: its hub key, its installation, its name.
        let mut other = good.clone();
        other.hub_key = key(9).thumbprint();
        assert_eq!(judged(&token(2, &other), now), Err(Refusal::OtherHome));
        let mut other = good.clone();
        other.sub = InstallationId::parse("h_zzzzzzzzzzzzzzzzzzzz").unwrap();
        assert_eq!(judged(&token(2, &other), now), Err(Refusal::OtherHome));
        let mut other = good.clone();
        other.name = HomeName::parse("m3x8p2").unwrap();
        assert_eq!(judged(&token(2, &other), now), Err(Refusal::OtherHome));
        // The first token comes with the installation and the name: only the
        // hub key is known before it. A home without a hub key takes none.
        let print = hub().thumbprint();
        let first = Ours {
            hub_key: Some(print.as_str()),
            installation: None,
            name: None,
        };
        let text = token(2, &good);
        assert_eq!(
            judge(&text, &keys(), ISSUER, now, &first),
            Ok(Read::Usable(good.clone()))
        );
        let no_key = Ours {
            hub_key: None,
            installation: None,
            name: None,
        };
        assert_eq!(
            judge(&text, &keys(), ISSUER, now, &no_key),
            Err(Refusal::OtherHome)
        );
    }

    #[test]
    fn a_token_that_fails_the_protocols_checks_is_refused() {
        let now = now_s();
        let good = claims(now);
        let check = |e| Err(Refusal::Check(e));
        // Another issuer's.
        let mut other = good.clone();
        other.iss = "https://api.brand.test".into();
        assert_eq!(judged(&token(2, &other), now), check(LicenceError::Issuer));
        // A key the account service does not list, and a signature that is
        // not the listed key's.
        let print = hub().thumbprint();
        let first = Ours {
            hub_key: Some(print.as_str()),
            installation: None,
            name: None,
        };
        assert_eq!(
            judge(&token(2, &good), &keys()[1..], ISSUER, now, &first),
            check(LicenceError::UnknownKey(LIC_EC.into()))
        );
        // Signed by the answers keys: they sign nothing but answers.
        assert_eq!(
            judge(
                &signed(
                    licence::TYPE,
                    KeyUse::Answers,
                    3,
                    &serde_json::to_vec(&good).unwrap()
                ),
                &keys(),
                ISSUER,
                now,
                &first
            ),
            check(LicenceError::Malformed)
        );
        // One of the two signatures missing.
        let mut one = token(2, &good);
        one.signatures.pop();
        assert_eq!(judged(&one, now), check(LicenceError::Malformed));
        // Halves from two sets of keys.
        let mut halves = token(2, &good);
        halves.signatures[1] = token(7, &good).signatures[1].clone();
        assert_eq!(judged(&halves, now), check(LicenceError::Signature));
        assert_eq!(judged(&token(7, &good), now), check(LicenceError::Signature));
        // Longer than four days.
        let mut long = good.clone();
        long.exp = long.iat + licence::MAX_LIFETIME_S + 1;
        assert_eq!(judged(&token(2, &long), now), check(LicenceError::Lifetime));
        // Issued more than five minutes ahead of this machine's clock.
        let ahead = claims(now + licence::CLOCK_SKEW_S + 60);
        assert_eq!(judged(&token(2, &ahead), now), check(LicenceError::NotYetValid));
        // Expired: this home's still, for the page; no tunnel opens with it.
        let old = claims(now - 7200);
        let text = token(2, &old);
        assert_eq!(judged(&text, now), Ok(Read::Expired(old.clone())));
        // A machine whose clock is not set checks everything but the times.
        assert_eq!(judged(&text, 1000), Ok(Read::Usable(old)));
        assert_eq!(judged(&token(2, &other), 1000), check(LicenceError::Issuer));
    }

    /// The core, as far as these tests need one.
    #[derive(Default)]
    struct Home {
        linked: AtomicU32,
        unlinked: AtomicU32,
        saved: Mutex<Vec<(Part, Option<String>)>>,
    }

    impl Host for Home {
        fn home_name(&self) -> String {
            "Our home".into()
        }

        fn save(&self, part: Part, document: Option<String>) {
            self.saved.lock().unwrap().push((part, document));
        }

        fn changed(&self, _status: &Status) {}

        fn serve(&self, _visitor: Visitor) {}

        fn linked(&self) {
            self.linked.fetch_add(1, Ordering::SeqCst);
        }

        fn unlinked(&self) {
            self.unlinked.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn linked_state() -> Kept {
        Kept {
            installation: InstallationId::parse(INSTALLATION),
            linked: true,
            name: HomeName::parse(NAME).ok(),
            address: Some(format!("https://{NAME}.mybrand.example")),
            ..Kept::default()
        }
    }

    /// The link's task of a linked home with its hub key and the licence
    /// keys, not started: nothing here calls the account service.
    fn linked_task() -> (Task, Arc<Home>) {
        let hub = hub();
        let mut secret = Secret::new(
            b64url(&hub.ec_pkcs8_der().unwrap()),
            b64url(&hub.ml_pkcs8_der().unwrap()),
        );
        secret.keys = Some(list(5, now_s(), 40));
        secret.keys_seq = Some(5);
        let stored = Stored {
            state: Some(serde_json::to_string(&linked_state()).unwrap()),
            secret: Some(serde_json::to_string(&secret).unwrap()),
        };
        let host = Arc::new(Home::default());
        let (status, _) = watch::channel(Status::default());
        let mut options = Options::new(REMOTE_LINK, "0.1.0", "test");
        options.roots = roots(40);
        let mut task = Task::new(options, host.clone(), stored, status, Arc::new(Tls::default()));
        task.arm().unwrap();
        (task, host)
    }

    fn wait_of(task: &Task) -> Duration {
        task.renew_at
            .expect("a renewal is planned")
            .saturating_duration_since(Instant::now())
    }

    #[tokio::test]
    async fn a_token_the_home_does_not_accept_changes_nothing() {
        let (mut task, host) = linked_task();
        let now = now_s();
        let good = token(2, &claims(now));
        assert!(task.take_token(good.clone()).await);
        assert_eq!(task.claims, Some(claims(now)));
        let saves = host.saved.lock().unwrap().len();
        // Another issuer's, another home's, one that has expired, and no token at all.
        let mut issuer = claims(now);
        issuer.iss = "https://api.brand.test".into();
        let mut home = claims(now);
        home.name = HomeName::parse("m3x8p2").unwrap();
        for refused in [
            token(2, &issuer),
            token(2, &home),
            token(2, &claims(now - 7200)),
            Token {
                payload: "e30".into(),
                signatures: Vec::new(),
            },
        ] {
            assert!(!task.take_token(refused).await);
            // The token the home holds, its claims and what is kept stay.
            assert_eq!(task.claims, Some(claims(now)));
            assert_eq!(*task.token_tx.borrow(), Some(good.clone()));
            assert_eq!(task.secret.as_ref().and_then(|s| s.token.as_ref()), Some(&good));
            assert_eq!(host.saved.lock().unwrap().len(), saves, "nothing is written");
        }
    }

    #[tokio::test]
    async fn the_account_service_is_asked_again_only_after_a_wait() {
        let (mut task, _host) = linked_task();
        let now = now_s();
        let minute = task.options.timing.ask_again;
        let day = task.options.timing.renew_every;
        let near = |wait: Duration, want: Duration| wait <= want && wait + Duration::from_secs(5) > want;

        // A machine that starts without a token that is valid asks at once.
        task.schedule_renewal();
        assert_eq!(wait_of(&task), Duration::ZERO);

        // A call was just made. Whatever it brought, the next is no sooner
        // than a minute after it: a failure with no wait named by the service,
        task.asked_at = Some(Instant::now());
        task.renewal_failed(Some(Duration::ZERO));
        assert!(near(wait_of(&task), minute), "{:?}", wait_of(&task));
        assert_eq!(task.renew_failures, 1);
        assert!(task.failing_since.is_some());
        // a failure with none named: 5 minutes, then 10,
        task.renewal_failed(None);
        assert!(
            near(wait_of(&task), RENEWAL_FIRST_RETRY * 2),
            "{:?}",
            wait_of(&task)
        );
        // and a wait the service names is taken up to the longest pause;
        // its end is kept, for whoever looks.
        task.renewal_failed(Some(Duration::from_secs(7 * 24 * 3600)));
        assert!(near(wait_of(&task), RENEWAL_MAX_RETRY), "{:?}", wait_of(&task));
        assert_eq!(task.token_wait, task.renew_at);
        // Without a token, the plan after three failures is the pause after the third.
        task.schedule_renewal();
        assert!(
            near(wait_of(&task), RENEWAL_FIRST_RETRY * 4),
            "{:?}",
            wait_of(&task)
        );

        // A token that is valid and was issued more than a day ago (the home
        // was off): due now, and still a minute after the last call.
        task.service_answered();
        let mut old = claims(now - 2 * 86_400);
        old.exp = now + 86_400;
        task.claims = Some(old);
        task.schedule_renewal();
        assert!(near(wait_of(&task), minute), "{:?}", wait_of(&task));
        // A fresh one: a day after it was issued.
        task.claims = Some(claims(now));
        task.schedule_renewal();
        assert!(near(wait_of(&task), day), "{:?}", wait_of(&task));
        // The licence has ended: a day from now, whatever token is still held.
        let mut old = claims(now - 2 * 86_400);
        old.exp = now + 86_400;
        task.claims = Some(old);
        task.kept.ended = Some("ended".into());
        task.schedule_renewal();
        assert!(near(wait_of(&task), day), "{:?}", wait_of(&task));
    }

    #[tokio::test]
    async fn a_relay_that_refuses_every_token_is_no_reason_to_ask_every_minute() {
        let (mut task, _host) = linked_task();
        let minute = task.options.timing.ask_again;
        let near = |wait: Duration, want: Duration| wait <= want && wait + Duration::from_secs(5) > want;
        // Never asked: at once.
        task.renew_soon(true);
        assert_eq!(wait_of(&task), Duration::ZERO);
        // Asked just now, and the relay refuses the fresh token too: 2
        // minutes after that call, then 4, never beyond the longest pause.
        for (round, want) in [(1, minute * 2), (2, minute * 4), (3, minute * 8)] {
            task.asked_at = Some(Instant::now());
            task.renew_at = None;
            task.renew_soon(true);
            assert!(near(wait_of(&task), want), "round {round}: {:?}", wait_of(&task));
        }
        task.relay_asks = 40;
        task.renew_at = None;
        task.renew_soon(true);
        assert!(near(wait_of(&task), RENEWAL_MAX_RETRY), "{:?}", wait_of(&task));
        // A relay that only says the token ends soon: the minute.
        task.renew_at = None;
        task.renew_soon(false);
        assert!(near(wait_of(&task), minute), "{:?}", wait_of(&task));
        // A plan that is sooner stays.
        task.renew_at = Some(Instant::now());
        task.renew_soon(true);
        assert_eq!(wait_of(&task), Duration::ZERO);
    }

    /// The moment the account service is next asked, and whether that call
    /// answers someone who looked.
    fn plan(task: &Task) -> (Option<Instant>, bool) {
        (task.renew_at, task.look_waits)
    }

    /// A look less than a minute after the last call, in a home that cannot
    /// connect with what it holds: one call when the minute is over, however
    /// many look, and none without a look.
    #[tokio::test]
    async fn a_look_inside_the_minute_is_answered_when_the_minute_is_over() {
        let (mut task, _host) = linked_task();
        let now = now_s();
        let minute = task.options.timing.ask_again;
        let day = task.options.timing.renew_every;
        let near = |wait: Duration, want: Duration| wait <= want && wait + Duration::from_secs(5) > want;

        // The account service said a moment ago that the licence has ended:
        // the next call is a day away, and with nobody looking it stays so.
        let asked = Instant::now();
        task.asked_at = Some(asked);
        task.kept.ended = Some("ended".into());
        task.schedule_renewal();
        assert!(near(wait_of(&task), day), "{:?}", wait_of(&task));
        assert!(!task.look_waits);
        // Someone looks, back from paying: the call is made when the minute
        // after the last one is over, and it is a look's call.
        task.command(Command::Looked).await;
        assert_eq!(plan(&task), (Some(asked + minute), true));
        // Ten more look within the minute: the same one call.
        for _ in 0..10 {
            task.command(Command::Looked).await;
        }
        assert_eq!(plan(&task), (Some(asked + minute), true));
        // The token the home still holds changes nothing while the licence
        // has ended: no tunnel opens with it.
        task.claims = Some(claims(now));
        task.schedule_renewal();
        task.look_waits = false;
        task.command(Command::Looked).await;
        assert_eq!(plan(&task), (Some(asked + minute), true));

        // A licence that has not ended and no token that is valid, after a
        // renewal that failed: the pause is five minutes, and a look brings
        // the call to the end of the minute. A token that has expired is no
        // token.
        task.kept.ended = None;
        for held in [None, Some(claims(now - 7200))] {
            task.claims = held;
            task.look_waits = false;
            task.renew_failures = 0;
            task.renewal_failed(None);
            assert!(near(wait_of(&task), RENEWAL_FIRST_RETRY), "{:?}", wait_of(&task));
            task.command(Command::Looked).await;
            assert_eq!(plan(&task), (Some(asked + minute), true));
        }

        // A call that is planned sooner stays, and answers the look too.
        let sooner = asked + minute / 2;
        task.renew_at = Some(sooner);
        task.look_waits = false;
        task.command(Command::Looked).await;
        assert_eq!(plan(&task), (Some(sooner), true));

        // The link is turned off: nothing is asked for whoever looked, and
        // a look at a link that is off plans nothing.
        task.turn(false).await.unwrap();
        assert_eq!(plan(&task), (None, false));
        task.command(Command::Looked).await;
        assert_eq!(plan(&task), (None, false));
    }

    /// A home that connects with the token it holds keeps a look that comes
    /// inside the minute as well: a person who ended the licence at the
    /// account pages and is back on the page sees it end without looking
    /// again. One call when the minute is over, however many look, and it
    /// is a look's; none with nobody looking; none before a wait the
    /// service named. A look at a home that is not linked plans nothing.
    #[tokio::test]
    async fn a_look_inside_the_minute_is_kept_while_the_home_can_connect() {
        let (mut task, _host) = linked_task();
        // No account service is called here: a call ends before anything
        // is sent, and shows as a later moment the service was last asked.
        task.account = None;
        let now = now_s();
        let minute = task.options.timing.ask_again;
        let day = task.options.timing.renew_every;
        let near = |wait: Duration, want: Duration| wait <= want && wait + Duration::from_secs(5) > want;
        let asked = Instant::now();
        task.asked_at = Some(asked);

        // A fresh token, and the account service was asked a moment ago:
        // the next call is the renewal a day after the token was issued,
        // and with nobody looking it stays so.
        task.claims = Some(claims(now));
        task.schedule_renewal();
        assert!(near(wait_of(&task), day), "{:?}", wait_of(&task));
        assert!(!task.look_waits);
        assert!(
            task.kept.ended.is_none() && task.token_valid(now),
            "the home can connect"
        );
        // Someone looks, back from ending the licence at the account pages:
        // the call is made when the minute after the last one is over, and
        // it is a look's, with the home's services.
        task.command(Command::Looked).await;
        assert_eq!(plan(&task), (Some(asked + minute), true));
        // Ten more look within the minute: the same one call.
        for _ in 0..10 {
            task.command(Command::Looked).await;
        }
        assert_eq!(plan(&task), (Some(asked + minute), true));
        assert_eq!(task.asked_at, Some(asked), "no look asked anything");
        // The minute is over: the call that is due is the look's, and it
        // answers every look. The renewal a day away follows it; nobody
        // looking brings nothing sooner.
        assert!(task.look_is_due());
        task.due().await;
        assert!(task.asked_at.is_some_and(|at| at > asked), "the call was made");
        assert!(!task.look_waits, "the looks are answered");
        let asked = task.asked_at.expect("the call was made");
        task.schedule_renewal();
        assert!(near(wait_of(&task), day), "{:?}", wait_of(&task));
        assert!(!task.look_waits);

        // A token that is valid while renewals fail: the home is connected
        // with it, the pause is five minutes, and a look brings the call
        // to the end of the minute.
        task.renewal_failed(None);
        assert!(near(wait_of(&task), RENEWAL_FIRST_RETRY), "{:?}", wait_of(&task));
        task.command(Command::Looked).await;
        assert_eq!(plan(&task), (Some(asked + minute), true));

        // A wait the service named, longer than the minute: the look's
        // call comes at its end, not at the minute's, and a call that came
        // sooner would be no look's.
        let wait = Duration::from_secs(10 * 60);
        task.look_waits = false;
        task.renewal_failed(Some(wait));
        let named = task.renew_at.expect("a renewal is planned");
        assert!(named > asked + minute);
        for _ in 0..11 {
            task.command(Command::Looked).await;
            assert_eq!(plan(&task), (Some(named), true));
        }
        assert!(!task.look_is_due());
        // A wait shorter than the minute changes nothing: the end of the
        // minute.
        task.look_waits = false;
        task.renewal_failed(Some(Duration::from_secs(1)));
        assert_eq!(task.token_wait, Some(asked + minute));
        task.command(Command::Looked).await;
        assert_eq!(plan(&task), (Some(asked + minute), true));
        assert_eq!(task.asked_at, Some(asked), "no look asked anything");

        // A home that is not linked asks nothing, whatever it holds.
        task.kept.linked = false;
        task.renew_at = None;
        task.look_waits = false;
        task.command(Command::Looked).await;
        assert_eq!(plan(&task), (None, false));
    }

    /// No look brings a call before a wait the account service named. The
    /// service answered the call for a token with 429 or 503 and a wait
    /// longer than the minute: a look inside the minute and a look after
    /// it each lead to one call, at the end of that wait, and nothing is
    /// asked when they come. A wait named for the home's services counts
    /// the same. Once the wait is over a look asks at once, as it does
    /// when none was named.
    #[tokio::test]
    async fn a_look_brings_no_call_before_a_wait_the_service_named() {
        let (mut task, _host) = linked_task();
        // No account service is called here: a call a look makes at once
        // ends before anything is sent, and shows as a later moment the
        // service was last asked.
        task.account = None;
        let now = now_s();
        let minute = task.options.timing.ask_again;
        let day = task.options.timing.renew_every;
        let wait = Duration::from_secs(10 * 60);
        let near = |wait: Duration, want: Duration| wait <= want && wait + Duration::from_secs(5) > want;

        // --- inside the minute. The licence has ended, and the service has
        // just answered the call for a token with a wait of ten minutes:
        // the next call is planned for the end of that wait.
        let asked = Instant::now();
        task.asked_at = Some(asked);
        task.kept.ended = Some("ended".into());
        task.renewal_failed(Some(wait));
        let named = task.renew_at.expect("a renewal is planned");
        assert!(near(wait_of(&task), wait), "{:?}", wait_of(&task));
        assert!(named > asked + minute);
        assert_eq!(task.token_wait, Some(named));
        assert_eq!(plan(&task), (Some(named), false));
        // A look, and ten more: the call stays where it is, at the end of
        // the wait and not of the minute, and is a look's then.
        for _ in 0..11 {
            task.command(Command::Looked).await;
            assert_eq!(plan(&task), (Some(named), true));
        }
        // The same in a home whose licence has not ended and that holds no
        // token that is valid.
        task.kept.ended = None;
        task.look_waits = false;
        task.command(Command::Looked).await;
        assert_eq!(plan(&task), (Some(named), true));
        // And in a home that can connect with the token it holds.
        task.claims = Some(claims(now));
        task.look_waits = false;
        task.command(Command::Looked).await;
        assert_eq!(plan(&task), (Some(named), true));
        // A wait shorter than the minute changes nothing: the end of the
        // minute, whether the home can connect or not.
        for held in [None, Some(claims(now))] {
            task.claims = held;
            task.look_waits = false;
            task.renewal_failed(Some(Duration::from_secs(1)));
            assert_eq!(task.token_wait, Some(asked + minute));
            task.command(Command::Looked).await;
            assert_eq!(plan(&task), (Some(asked + minute), true));
        }

        // --- after the minute, which is 10 ms from here on. The service
        // named ten minutes again.
        task.options.timing.ask_again = Duration::from_millis(10);
        task.look_waits = false;
        task.renewal_failed(Some(wait));
        let named = task.renew_at.expect("a renewal is planned");
        tokio::time::sleep(Duration::from_millis(20)).await;
        // A look, which asks at once where no wait was named, asks nothing
        // now: the call at the end of the wait answers it, whether the
        // home cannot connect or can.
        for (ended, held) in [(Some("ended"), None), (None, None), (None, Some(claims(now)))] {
            task.kept.ended = ended.map(str::to_owned);
            task.claims = held;
            task.look_waits = false;
            for _ in 0..3 {
                task.command(Command::Looked).await;
                assert_eq!(plan(&task), (Some(named), true));
            }
        }
        assert_eq!(task.asked_at, Some(asked), "no look asked anything");
        // A call that came now (a relay asked for a token sooner) would be
        // no look's: the wait stands.
        assert!(!task.look_is_due());

        // --- a wait the service named when it was asked for the home's
        // services. The token came, and its renewal is a day away: a look
        // brings the call to the end of that wait, no sooner.
        task.token_wait = None;
        task.look_waits = false;
        task.renew_at = Some(Instant::now() + day);
        let services = Instant::now() + wait;
        task.services_wait = Some(services);
        task.command(Command::Looked).await;
        assert_eq!(plan(&task), (Some(services), true));
        // With a wait named for each of the two calls, the later one counts.
        task.token_wait = Some(services + wait);
        task.renew_at = Some(services + wait);
        task.command(Command::Looked).await;
        assert_eq!(plan(&task), (Some(services + wait), true));
        assert_eq!(task.asked_at, Some(asked), "no look asked anything");

        // --- the waits are over, and the minute with them: the call that
        // is due is the look's, and a look asks at once.
        task.token_wait = Some(Instant::now());
        task.services_wait = task.token_wait;
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(task.look_is_due());
        task.command(Command::Looked).await;
        assert!(task.asked_at.is_some_and(|at| at > asked), "the look asked");
        assert!(!task.look_waits, "the look is answered");
        // And so it does where the last answer named no wait.
        let asked = task.asked_at;
        task.token_wait = None;
        task.services_wait = None;
        tokio::time::sleep(Duration::from_millis(20)).await;
        task.command(Command::Looked).await;
        assert!(task.asked_at > asked, "the look asked");
    }

    /// A look's call asks for the token first, and for the home's services
    /// only while no wait the service named stands: when the token's answer
    /// names one, the call for the services is not made, and the look stays
    /// kept for the call at the end of the wait. A look that is kept also
    /// stays kept through a call that is not its own: a relay asks for a
    /// token sooner, the call that is due asks for the token alone, and the
    /// look's call is planned again at the later of the two moments, the
    /// end of the minute after that call and the end of the wait, whether
    /// the home can connect or not. Turning the link on keeps a wait as a
    /// look does.
    #[tokio::test]
    async fn a_look_stays_kept_until_a_call_asks_for_the_services() {
        let (mut task, _host) = linked_task();
        // No account service is called here: a call for a token ends before
        // anything is sent and shows as the moment the service was last
        // asked, a call for the services as the moment they were last
        // asked for.
        task.account = None;
        let now = now_s();
        let minute = task.options.timing.ask_again;
        let day = task.options.timing.renew_every;
        let wait = Duration::from_secs(10 * 60);

        // --- the token's answer named a wait, in a look's call: what
        // `renew` does with a 429 or a 503 that names ten minutes.
        task.asked_at = Some(Instant::now());
        task.renewal_failed(Some(wait));
        let named = task.renew_at.expect("a renewal is planned");
        assert_eq!(plan(&task), (Some(named), false));
        task.services_too().await;
        assert_eq!(
            task.services_asked_at, None,
            "no call for the services inside the wait"
        );
        // The look is kept: the call at the end of the wait is a look's.
        assert_eq!(plan(&task), (Some(named), true));
        // A wait that stands from the services' last answer and ends inside
        // the minute after this call: the end of the minute.
        let asked = task.asked_at.expect("the service was asked");
        task.token_wait = None;
        task.services_wait = Some(Instant::now() + Duration::from_secs(5));
        task.renew_at = Some(Instant::now() + day);
        task.look_waits = false;
        task.services_too().await;
        assert_eq!(task.services_asked_at, None);
        assert_eq!(plan(&task), (Some(asked + minute), true));
        // No wait stands: the services are asked for, and no look is kept.
        task.services_wait = None;
        task.look_waits = false;
        task.services_too().await;
        assert!(task.services_asked_at.is_some(), "the services are asked for");
        assert!(!task.look_waits);

        // --- a look that is kept, and a call that is not its own. The
        // service named ten minutes when it was last asked for the home's
        // services; the token came, its renewal is a day away, and the
        // home can connect. The service was never asked for a token by
        // this task, so no minute stands: a look waits for the end of the
        // wait.
        task.asked_at = None;
        task.claims = Some(claims(now));
        assert!(
            task.kept.ended.is_none() && task.token_valid(now),
            "the home can connect"
        );
        let services = Instant::now() + wait;
        task.services_wait = Some(services);
        task.renew_at = Some(Instant::now() + day);
        task.command(Command::Looked).await;
        assert_eq!(plan(&task), (Some(services), true));
        // A relay says the token ends soon: a call is due at once, sooner
        // than the look's, and it is no look's while the wait stands.
        task.renew_soon(false);
        assert_eq!(wait_of(&task), Duration::ZERO);
        assert!(!task.look_is_due());
        task.due().await;
        let asked = task.asked_at.expect("the call was made");
        // The look is planned again at the end of the wait, although the
        // home can connect and the call was made a moment ago.
        assert_eq!(plan(&task), (Some(services), true));
        // The same with a wait that ends inside the minute after the call:
        // the look's call comes at the end of that minute.
        task.services_wait = Some(Instant::now() + Duration::from_secs(5));
        task.renew_at = Some(Instant::now());
        assert!(!task.look_is_due());
        task.due().await;
        let again = task.asked_at.expect("the call was made");
        assert!(again >= asked);
        assert_eq!(plan(&task), (Some(again + minute), true));
        // With nobody looking the call that is due keeps no look.
        task.look_waits = false;
        task.renew_at = Some(Instant::now());
        task.due().await;
        assert_eq!(plan(&task), (None, false));
        // Once the wait is over the call that is due is the look's, and
        // answers it.
        task.services_wait = None;
        task.renew_at = Some(Instant::now());
        task.look_waits = true;
        assert!(task.look_is_due());
        task.due().await;
        assert_eq!(plan(&task), (None, false));

        // --- the link is turned off and on while a wait stands that the
        // service named for the token. The home holds no token that is
        // valid, so turning it on asks for one: not before the wait is
        // over, and with the home's services then.
        task.claims = None;
        let asked = task.asked_at;
        let named = Instant::now() + wait;
        task.token_wait = Some(named);
        task.turn(false).await.unwrap();
        assert_eq!(plan(&task), (None, false));
        task.turn(true).await.unwrap();
        assert_eq!(plan(&task), (Some(named), true));
        assert_eq!(task.asked_at, asked, "turning the link on asked nothing");
        // Without a wait, less than a minute after the last call: when the
        // minute is over, as before; and at once after it.
        task.token_wait = None;
        task.turn(false).await.unwrap();
        task.turn(true).await.unwrap();
        assert_eq!(
            plan(&task),
            (asked.map(|asked| asked + minute), false),
            "the end of the minute"
        );
        task.options.timing.ask_again = Duration::from_millis(10);
        tokio::time::sleep(Duration::from_millis(20)).await;
        task.turn(false).await.unwrap();
        task.turn(true).await.unwrap();
        assert!(task.asked_at > asked, "turning the link on asked");
    }

    /// A wait the service named stands until the service's next answer:
    /// a call that did not reach it, and an answer that is not the
    /// contract's, are none.
    #[test]
    fn only_the_services_own_answer_ends_a_wait_it_named() {
        let busy = CallError::Refused {
            status: 503,
            error: Box::new(api::Error::new(ErrorCode::ServiceUnavailable, "busy")),
        };
        assert!(answered_by_service(&Ok::<(), CallError>(())));
        assert!(answered_by_service(&Err::<(), _>(busy)));
        assert!(!answered_by_service(&Err::<(), _>(CallError::Unreachable(
            "no connection".into()
        ))));
        assert!(!answered_by_service(&Err::<(), _>(CallError::Unreadable(
            "HTTP 502 without an error of the contract".into()
        ))));
    }

    #[tokio::test]
    async fn the_people_are_told_after_two_days_of_failed_renewals() {
        let (mut task, _host) = linked_task();
        let now = now_s();
        let after = licence::RENEWAL_FAILING_TOLD_AFTER_S;
        assert_eq!(task.options.timing.told_after, Duration::from_secs(after));
        let told = |task: &Task| task.status().notices.contains(&"renewal_failing");
        assert!(!told(&task) && task.tell_at().is_none());
        // Failing for less than two days: not yet, and a timer for the moment.
        task.failing_since = Some(now - after + 100);
        assert!(!told(&task));
        let left = task
            .tell_at()
            .expect("a timer")
            .saturating_duration_since(Instant::now());
        assert!(
            left <= Duration::from_secs(100) && left > Duration::from_secs(90),
            "{left:?}"
        );
        // For two days: told, and no timer any more.
        task.failing_since = Some(now - after);
        assert!(told(&task) && task.tell_at().is_none());
        // Without a token and with the last one refused, the state says why.
        task.renew_failures = 3;
        task.token_refused = true;
        assert_eq!(
            (task.status().state, task.status().reason),
            (
                crate::state::Phase::NotConnected,
                Some(crate::state::Reason::TokenNotAccepted)
            )
        );
        // A link that is turned off tells nothing; one that renews again neither.
        task.kept.on = false;
        assert!(!told(&task));
        task.kept.on = true;
        task.service_answered();
        assert!(!told(&task) && !task.token_refused && task.renew_failures == 0);
    }

    /// A backup holds what the home is to its account and none of its keys:
    /// a home started from one is linked no more, and the core is told, so
    /// that what followed the link is turned off again.
    #[tokio::test]
    async fn a_linked_home_that_starts_without_its_key_is_unlinked() {
        let host = Arc::new(Home::default());
        let stored = Stored {
            state: Some(serde_json::to_string(&linked_state()).unwrap()),
            secret: None,
        };
        let link = Link::start(Options::new(REMOTE_LINK, "0.1.0", "test"), host.clone(), stored);
        let mut status = link.status.clone();
        tokio::time::timeout(Duration::from_secs(10), status.wait_for(|s| !s.linked))
            .await
            .expect("the home is unlinked")
            .unwrap();
        assert_eq!(link.status().state, crate::state::Phase::Off);
        assert_eq!(host.unlinked.load(Ordering::SeqCst), 1);
        assert_eq!(host.linked.load(Ordering::SeqCst), 0);
        // The installation's id stays, for linking the same home again.
        let saved = host.saved.lock().unwrap();
        let state = saved
            .iter()
            .rev()
            .find_map(|(part, document)| (*part == Part::State).then(|| document.clone()))
            .flatten()
            .expect("the state was written");
        let kept: Kept = serde_json::from_str(&state).unwrap();
        assert!(!kept.linked);
        assert_eq!(kept.installation, InstallationId::parse(INSTALLATION));
        assert!(saved.contains(&(Part::Secret, None)), "no key is kept");
    }

    /// A list of keys is taken only when the service root signed it and its
    /// number is not lower than the highest taken.
    #[tokio::test]
    async fn a_list_of_keys_is_taken_only_from_the_root_and_never_older() {
        let (mut task, _host) = linked_task();
        let now = now_s();
        let highest = |task: &Task| task.secret.as_ref().and_then(|s| s.keys_seq);
        // A newer list: taken.
        task.accept_list(list(6, now, 40)).unwrap();
        assert_eq!(highest(&task), Some(6));
        // The same number again: taken.
        task.accept_list(list(6, now, 40)).unwrap();
        // A lower number: refused, and what is kept stays.
        assert_eq!(
            task.accept_list(list(5, now, 40)),
            Err(keylist::ListError::Older { seq: 5, highest: 6 })
        );
        assert_eq!(highest(&task), Some(6));
        // One signed years ago: a list does not expire.
        task.accept_list(list(7, now - 3650 * 86_400, 40)).unwrap();
        assert_eq!(highest(&task), Some(7));
        // Signed by another root.
        assert_eq!(
            task.accept_list(list(8, now, 41)),
            Err(keylist::ListError::Signature)
        );
        assert_eq!(highest(&task), Some(7));
        assert_eq!(task.listed_keys(), keys());
        // A program without root keys takes no list, and holds no keys.
        task.options.roots = Vec::new();
        assert_eq!(
            task.accept_list(list(9, now, 40)),
            Err(keylist::ListError::NoRootKey)
        );
        assert!(task.listed_keys().is_empty());
    }

    /// The list names its issuer, and a machine whose clock is not set takes
    /// no first list, and a later one only by its number.
    #[tokio::test]
    async fn a_list_is_the_issuers_and_without_a_clock_never_the_first() {
        let (mut task, _host) = linked_task();
        let now = now_s();
        task.secret.as_mut().unwrap().keys = None;
        task.secret.as_mut().unwrap().keys_seq = None;
        // Another issuer's list.
        assert_eq!(
            task.accept_list(list_of("https://api.brand.test", 3, now, 40)),
            Err(keylist::ListError::Issuer)
        );
        // No clock and no list taken before: none.
        let unset = 1_000;
        assert_eq!(
            task.accept_list_at(list(3, now, 40), unset),
            Err(keylist::ListError::NoClock)
        );
        assert!(task.secret.as_ref().unwrap().keys_seq.is_none());
        // Once one was taken, a later one by its number alone.
        task.accept_list(list(3, now, 40)).unwrap();
        task.accept_list_at(list(4, now - 40 * 86_400, 40), unset)
            .unwrap();
        assert_eq!(task.secret.as_ref().unwrap().keys_seq, Some(4));
        assert_eq!(
            task.accept_list_at(list(3, now, 40), unset),
            Err(keylist::ListError::Older { seq: 3, highest: 4 })
        );
        // Its keys are used by the number, whatever the clock.
        assert_eq!(
            listed_keys(
                task.secret.as_ref().unwrap().keys.as_ref(),
                &roots(40),
                ISSUER,
                unset,
                Some(4)
            ),
            keys()
        );
        assert!(
            listed_keys(
                task.secret.as_ref().unwrap().keys.as_ref(),
                &roots(40),
                ISSUER,
                unset,
                None
            )
            .is_empty()
        );
    }

    /// A build without a key of the service root says so on the page and
    /// in its state, and neither links nor turns the link on.
    #[tokio::test]
    async fn a_build_without_a_service_root_cannot_use_remote_link() {
        let (mut task, _host) = linked_task();
        task.options.roots = Vec::new();
        let status = task.status();
        assert_eq!(status.state, crate::state::Phase::Off);
        assert_eq!(status.reason, Some(crate::state::Reason::NoServiceRoot));
        assert_eq!(task.turn(true).await, Err(LinkError::NoServiceRoot));
        task.kept = Kept::default();
        assert_eq!(task.begin().await, Err(LinkError::NoServiceRoot));
        assert!(task.linking.is_none());
        assert_eq!(task.status().reason, Some(crate::state::Reason::NoServiceRoot));
    }

    fn services_claims(installation: &str, now: u64) -> answers::ServicesClaims {
        answers::ServicesClaims {
            iss: ISSUER.into(),
            sub: InstallationId::parse(installation).unwrap(),
            iat: now,
            exp: now + 3600,
            services: Services {
                host: format!("{NAME}.mybrand.example"),
                group: homesm_remote_link_proto::name::GroupId::parse("eu1").unwrap(),
                relays: vec![api::Relay {
                    id: "a.eu1".into(),
                    host: "a.eu1.relay.brand.example".into(),
                    port: 443,
                    key: key(5).thumbprint(),
                    ec: key(5).public().ec().clone(),
                }],
                acme: Acme {
                    directory: "https://acme.example/directory".into(),
                    fallback: None,
                },
                account: "https://account.brand.example".into(),
            },
        }
    }

    /// The home's services are taken from a signed answer for this
    /// installation alone.
    #[tokio::test]
    async fn the_homes_services_come_only_from_a_signed_answer_for_it() {
        let (mut task, _host) = linked_task();
        // The list is not asked for again here.
        task.keys_asked_at = Some(Instant::now());
        let now = now_s();
        let good = services_claims(INSTALLATION, now);
        let answer = signed(
            answers::TYPE,
            KeyUse::Answers,
            3,
            &serde_json::to_vec(&good).unwrap(),
        );
        assert_eq!(
            task.check_services(&answer, ISSUER).await,
            Ok(good.services.clone())
        );
        // For another installation.
        let other = services_claims("h_zzzzzzzzzzzzzzzzzzzz", now);
        let answer = signed(
            answers::TYPE,
            KeyUse::Answers,
            3,
            &serde_json::to_vec(&other).unwrap(),
        );
        assert_eq!(
            task.check_services(&answer, ISSUER).await,
            Err(AnswerError::Installation)
        );
        // Signed by the licence keys.
        let answer = signed(
            answers::TYPE,
            KeyUse::Licence,
            2,
            &serde_json::to_vec(&good).unwrap(),
        );
        assert_eq!(
            task.check_services(&answer, ISSUER).await,
            Err(AnswerError::Jws(JwsError::Malformed))
        );
        // A licence token is no answer.
        let answer = token(2, &claims(now));
        assert!(task.check_services(&answer, ISSUER).await.is_err());
        // Another issuer.
        let answer = signed(
            answers::TYPE,
            KeyUse::Answers,
            3,
            &serde_json::to_vec(&good).unwrap(),
        );
        assert_eq!(
            task.check_services(&answer, "https://api.brand.test").await,
            Err(AnswerError::Issuer)
        );
    }

    /// A home that was just linked takes its installation and its name from
    /// its first token, and its address only from a signed services answer
    /// whose host is that name's: an answer for another host is not taken.
    #[tokio::test]
    async fn a_linked_home_learns_who_it_is_from_its_token_and_its_address_from_its_services() {
        let (mut task, _host) = linked_task();
        task.kept.installation = None;
        task.kept.name = None;
        task.kept.address = None;
        task.kept.relays = Vec::new();
        // Before the token, no services are taken: the home has no name.
        let services = services_claims(INSTALLATION, now_s()).services;
        assert!(!task.take_services(services.clone()));
        assert!(task.take_token(token(2, &claims(now_s()))).await);
        assert_eq!(task.kept.installation, InstallationId::parse(INSTALLATION));
        assert_eq!(task.kept.name, HomeName::parse(NAME).ok());
        assert_eq!(task.kept.address, None, "no address from the token");
        for host in [
            "m3x8p2.mybrand.example",
            "k7f2q9x.mybrand.example",
            "k7f2q9.attacker",
            "a.k7f2q9.mybrand.example",
        ] {
            let other = Services {
                host: host.into(),
                ..services.clone()
            };
            assert!(!task.take_services(other), "{host}");
            assert_eq!(task.kept.address, None, "{host}");
            assert!(task.kept.relays.is_empty(), "{host}: nothing of it is taken");
        }
        // The signed answer's host of this home's name: taken as the address.
        assert!(task.take_services(services.clone()));
        assert_eq!(
            task.kept.address.as_deref(),
            Some("https://k7f2q9.mybrand.example")
        );
        assert_eq!(task.kept.host().as_deref(), Some("k7f2q9.mybrand.example"));
        assert_eq!(task.kept.relays, services.relays);
    }

    /// The hub key is kept as its two halves and read back as the same pair;
    /// keys kept in another format are not read.
    #[test]
    fn the_hub_key_is_kept_as_a_pair() {
        let (task, _host) = linked_task();
        let secret = task.secret.as_ref().unwrap();
        assert_eq!(secret.format, crate::state::SECRET_FORMAT);
        assert_eq!(Task::read_pair(secret).unwrap().thumbprint(), hub().thumbprint());
        assert_eq!(task.fingerprint.as_deref(), Some(hub().thumbprint().as_str()));
        let mut old: serde_json::Value = serde_json::to_value(secret).unwrap();
        old["format"] = 1.into();
        let stored = Stored {
            state: Some(serde_json::to_string(&linked_state()).unwrap()),
            secret: Some(old.to_string()),
        };
        let (status, _) = watch::channel(Status::default());
        let again = Task::new(
            Options::new(REMOTE_LINK, "0.1.0", "test"),
            Arc::new(Home::default()),
            stored,
            status,
            Arc::new(Tls::default()),
        );
        assert!(again.secret.is_none());
    }

    #[test]
    fn pauses_after_renewals_that_failed() {
        assert_eq!(retry_pause(1), Duration::from_secs(5 * 60));
        assert_eq!(retry_pause(2), Duration::from_secs(10 * 60));
        assert_eq!(retry_pause(7), Duration::from_secs(320 * 60));
        assert_eq!(retry_pause(8), RENEWAL_MAX_RETRY);
        assert_eq!(retry_pause(60), RENEWAL_MAX_RETRY);
    }

    #[test]
    fn texts_fit_the_account_services_bodies() {
        assert_eq!(fit("  Kitchen flat ", 64, "homesm"), "Kitchen flat");
        assert_eq!(fit("", 64, "homesm"), "homesm");
        assert_eq!(fit(&"ž".repeat(100), 64, "x").chars().count(), 64);
    }
}
