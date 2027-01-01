//! The library's one object, [`Link`]: what a paired phone keeps, its
//! links, the proxy, pairing, the secret moving forward and the state the
//! app is told. It runs its own Tokio runtime on a thread of its own; no
//! call of its interface blocks on the network, so the app calls it from
//! any thread and asks [`Link::status`] for what came of it.

use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use homesm_link::client::{self, Opened, Phone, Session};
use homesm_link::code::Code;
use homesm_link::inside::{Hello, clean_name};
use homesm_link::{Error, Secret};
use tokio::net::TcpStream;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot, watch};

use crate::keep::{self, BACKOFF_FIRST_MS, BACKOFF_MAX_MS, KeepError, Kept, SealingKey};
use crate::proxy::{self, StartSecret};
use crate::route::{self, Target, Way};

/// How long opening one link may take: the TLS handshake, the first line
/// and the inside layer (the home allows 10 s for them).
pub const LINK_WAIT: Duration = Duration::from_secs(12);
/// How long a pairing may wait for the person: the code's 5 minutes and
/// a margin.
pub const PAIR_WAIT: Duration = Duration::from_secs(6 * 60);
/// Refused rounds before the phone says it was removed.
pub const REFUSALS: usize = 3;
/// At most one refused round is counted in this time.
pub const ROUND_EVERY_MS: u64 = 2 * 60 * 1000;
/// The counted refused rounds spread over at least this time.
pub const REFUSALS_OVER_MS: u64 = 10 * 60 * 1000;
/// The age of a secret at which the phone asks to move it forward.
pub const ADVANCE_AFTER_MS: u64 = 24 * 60 * 60 * 1000;
/// Links of this phone open at once, of every kind (the proxy's, a check's,
/// a move forward's): below the home's 8.
pub const LINKS: usize = 7;

/// What the app is told of the link. Never a secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// No pairing is kept.
    NotPaired,
    /// Paired; no link was tried since the start, a pairing or a change of
    /// network.
    Connecting,
    /// The last link went to the home network's address.
    LinkedHome,
    /// The last link went through the relay, to the public name.
    LinkedOutside,
    /// [`REFUSALS`] rounds, at most one counted each [`ROUND_EVERY_MS`],
    /// over at least [`REFUSALS_OVER_MS`], in which every address answered
    /// and every one refused the phone: it was removed (or names a
    /// generation the home no longer holds; the two look the same).
    Removed,
    /// An address answered with another certificate than the pinned one:
    /// something between the phone and its home answered in its place. A
    /// network's fault, never a reason to pair again.
    Intercepted,
    /// No link this time, for any other reason.
    NoWay,
}

impl State {
    /// The name the app reads.
    pub fn name(self) -> &'static str {
        match self {
            State::NotPaired => "not_paired",
            State::Connecting => "connecting",
            State::LinkedHome => "linked_home",
            State::LinkedOutside => "linked_outside",
            State::Removed => "refused_removed",
            State::Intercepted => "intercepted",
            State::NoWay => "no_way",
        }
    }
}

/// Where a pairing is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairStep {
    /// None is under way.
    Idle,
    /// Connecting to the home and opening the pairing's link.
    Connecting,
    /// The link is open: the phone shows these six digits until the person
    /// taps on the phone that the page shows the same ([`Link::confirm_pairing`])
    /// or not ([`Link::reject_pairing`]). The home's answer, if it came, waits.
    Compare(String),
    /// The person confirmed on the phone; the home's answer has not come.
    Waiting,
    /// Paired: the phone keeps its pairing.
    Paired,
    /// The person said on the phone that the numbers are not theirs:
    /// nothing was kept.
    Rejected,
    /// The person refused on the page.
    Refused,
    /// The code's 5 minutes ended first.
    Expired,
    /// Another device tried the same code: start again, and check who is on
    /// the network.
    Taken,
    /// The home closed the pairing after its first line: the code was
    /// already used, or ended.
    Used,
    /// The home's certificate is not the code's: someone is in between.
    WrongHome,
    /// The code's address did not answer: the phone is not on the home network.
    Unreachable,
    /// Anything else.
    Failed,
}

impl PairStep {
    /// The name the app reads.
    pub fn name(&self) -> &'static str {
        match self {
            PairStep::Idle => "idle",
            PairStep::Connecting => "connecting",
            PairStep::Compare(_) => "compare",
            PairStep::Waiting => "waiting",
            PairStep::Paired => "paired",
            PairStep::Rejected => "rejected",
            PairStep::Refused => "refused",
            PairStep::Expired => "expired",
            PairStep::Taken => "taken",
            PairStep::Used => "used",
            PairStep::WrongHome => "wrong_home",
            PairStep::Unreachable => "unreachable",
            PairStep::Failed => "failed",
        }
    }
}

/// What [`Link::status`] says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub state: State,
    /// The pairing gave a way from outside (the home's public name).
    pub outside: bool,
    pub pairing: PairStep,
}

impl Status {
    /// As JSON, for the app: `{"state", "paired", "outside", "pairing",
    /// "compare"}`.
    pub fn to_json(&self) -> String {
        let compare = match &self.pairing {
            PairStep::Compare(d) => serde_json::Value::String(d.clone()),
            _ => serde_json::Value::Null,
        };
        serde_json::json!({
            "state": self.state.name(),
            "paired": self.state != State::NotPaired,
            "outside": self.outside,
            "pairing": self.pairing.name(),
            "compare": compare,
        })
        .to_string()
    }
}

/// Why the library did not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartError {
    /// The sealing key is not 32 bytes.
    Key,
    /// The file does not open with this key.
    Unreadable,
    /// Reading the file, or starting the runtime, failed.
    Io(String),
}

impl StartError {
    pub fn name(&self) -> &'static str {
        match self {
            StartError::Key => "bad_key",
            StartError::Unreadable => "unreadable",
            StartError::Io(_) => "io",
        }
    }
}

/// Why a pairing did not start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairError {
    /// The text is not a pairing code.
    BadCode,
    /// An address of the code is not on a home network (a public address,
    /// the loopback address, a name): a code leads only to a home on the
    /// home network.
    NotHomeAddress,
    /// The phone is on no Wi-Fi and no cable now.
    NoHomeNetwork,
    /// The name or the model is not one a phone may give.
    BadName,
    /// The phone is paired already: forget the home first.
    AlreadyPaired,
}

impl PairError {
    pub fn name(self) -> &'static str {
        match self {
            PairError::BadCode => "bad_code",
            PairError::NotHomeAddress => "not_home_address",
            PairError::NoHomeNetwork => "no_home_network",
            PairError::BadName => "bad_name",
            PairError::AlreadyPaired => "already_paired",
        }
    }
}

/// Whether `address` (`host:port`, as a code writes it) is on a home
/// network: a private IPv4 address (10/8, 172.16/12, 192.168/16), IPv4
/// link-local (169.254/16), IPv6 link-local (fe80::/10) or unique local
/// (fc00::/7), the ranges the app's `Address.isHome` takes. A name, a
/// public address and the loopback address are not.
pub fn is_home_address(address: &str) -> bool {
    home_address(address, LOOPBACK_TOO)
}

/// [`is_home_address`], the loopback address taken too when `loopback`.
pub fn home_address(address: &str, loopback: bool) -> bool {
    let Some((host, _)) = homesm_link::code::split_address(address) else {
        return false;
    };
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(a)) => a.is_private() || a.is_link_local() || (loopback && a.is_loopback()),
        Ok(IpAddr::V6(a)) => {
            let first = a.segments()[0];
            first & 0xffc0 == 0xfe80 || first & 0xfe00 == 0xfc00 || (loopback && a.is_loopback())
        }
        Err(_) => false,
    }
}

/// The loopback address passes for the home network in the tests alone:
/// this crate's own, and the Linux build the app's JVM test loads (feature
/// `loopback-for-tests`, which packaging/android-link.sh gives that build
/// only, never the phones').
const LOOPBACK_TOO: bool = cfg!(any(test, feature = "loopback-for-tests"));

/// How one address answered a try.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    /// It did not: no connection, a timeout, a TLS failure, a broken line.
    None,
    /// The home closed after the first line, or the inside layer failed:
    /// it refused the phone.
    Refused,
    /// Another certificate than the pinned one.
    Pin,
}

fn answer(e: &Error) -> Answer {
    match e {
        Error::Refused(_) | Error::Inside => Answer::Refused,
        Error::Pin => Answer::Pin,
        _ => Answer::None,
    }
}

/// How a round of tries over every address ended without a link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Round {
    /// Every address answered and refused.
    Refused,
    /// An address answered with another certificate.
    Intercepted,
    /// Anything else.
    NoWay,
}

fn round_of(answers: &[Answer]) -> Round {
    if answers.contains(&Answer::Pin) {
        Round::Intercepted
    } else if !answers.is_empty() && answers.iter().all(|a| *a == Answer::Refused) {
        Round::Refused
    } else {
        Round::NoWay
    }
}

/// The proxy while it runs: dropping it ends it and every connection it
/// carries.
struct ProxyRun {
    port: u16,
    secret: Arc<StartSecret>,
    task: tokio::task::AbortHandle,
    _stop: watch::Sender<bool>,
}

impl Drop for ProxyRun {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Inner {
    kept: Option<Kept>,
    state: State,
    pair: PairStep,
    /// A pairing the home confirmed, waiting for the person's tap on the phone.
    pending: Option<Kept>,
    /// The person tapped that the page shows the same numbers.
    pair_confirmed: bool,
    /// The home network's handle (Android's), 0 when the phone is on none.
    network: u64,
    /// The way that worked last, until the network changes.
    preferred: Option<Way>,
    /// When the refused rounds were counted, the newest last.
    refused_rounds: Vec<u64>,
    /// A move forward is under way.
    advancing: bool,
    proxy: Option<ProxyRun>,
    pairing: Option<tokio::task::AbortHandle>,
}

/// What the runtime's tasks share.
pub(crate) struct Shared {
    path: PathBuf,
    key: SealingKey,
    inner: Mutex<Inner>,
    /// Every link of the library holds a place here while open.
    links: Arc<Semaphore>,
    /// Added to the clock (tests of the rounds and of the waits).
    clock_ms: AtomicU64,
    /// Tests: this many tries with a next secret fail as a cut connection does.
    cut_next_tries: AtomicU64,
    /// Tests: answers to moves forward the home gave.
    moves_asked: AtomicU64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn wall_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Whether a secret taken at `since_ms` is due to move forward at `now_ms`.
pub fn advance_due(since_ms: u64, now_ms: u64) -> bool {
    now_ms.saturating_sub(since_ms) >= ADVANCE_AFTER_MS
}

/// A link that opened: its connection and exporter value, the generation
/// and secret it used, whether that was a next secret, and its place among
/// the library's links.
pub(crate) struct Linked {
    opened: Opened<TcpStream>,
    generation: u64,
    secret: Secret,
    took_next: bool,
    place: OwnedSemaphorePermit,
}

impl Shared {
    fn now(&self) -> u64 {
        wall_ms().saturating_add(self.clock_ms.load(Ordering::Relaxed))
    }

    fn save(&self, i: &Inner) -> Result<(), KeepError> {
        match &i.kept {
            Some(k) => keep::write(&self.path, k, &self.key),
            None => Ok(()),
        }
    }

    /// Opens a link: a place among the library's links first, then the
    /// addresses in turn. `resolve`: try the next secrets first when they
    /// are kept (not by the proxy while a move forward is under way, which
    /// settles them itself).
    async fn open_link(self: &Arc<Self>, own: bool) -> Option<Linked> {
        let place = self.links.clone().acquire_owned().await.ok()?;
        let (kept, targets, network, resolve) = {
            let i = lock(&self.inner);
            let k = i.kept.as_ref()?;
            let targets = route::order(&k.home, &k.outside, route::first(i.preferred, i.network));
            (k.clone(), targets, i.network, own || !i.advancing)
        };
        let mut answers = Vec::new();
        for t in &targets {
            match self.try_target(t, &kept, network, resolve).await {
                Ok((opened, generation, secret, took_next)) => {
                    self.linked(t.way, took_next);
                    return Some(Linked {
                        opened,
                        generation,
                        secret,
                        took_next,
                        place,
                    });
                }
                Err(a) => answers.push(a),
            }
        }
        self.failed(round_of(&answers));
        None
    }

    /// One address: the next secrets first when kept (the home holds at
    /// most one of them), then the current one. A next secret refused is
    /// kept: only the home's explicit answer drops it.
    async fn try_target(
        self: &Arc<Self>,
        t: &Target,
        kept: &Kept,
        network: u64,
        resolve: bool,
    ) -> Result<(Opened<TcpStream>, u64, Secret, bool), Answer> {
        if resolve {
            for next in [kept.phone.next.as_ref(), kept.next_alt.as_ref()]
                .into_iter()
                .flatten()
            {
                let candidate = Phone {
                    generation: kept.phone.generation + 1,
                    secret: next.clone(),
                    next: None,
                    ..kept.phone.clone()
                };
                let cuts = self.cut_next_tries.load(Ordering::Relaxed);
                if cuts > 0
                    && self
                        .cut_next_tries
                        .compare_exchange(cuts, cuts - 1, Ordering::Relaxed, Ordering::Relaxed)
                        .is_ok()
                {
                    continue;
                }
                match link_once(t, &candidate, network).await {
                    Ok(opened) => {
                        self.took(kept.phone.generation, next);
                        return Ok((opened, candidate.generation, next.clone(), true));
                    }
                    Err(Answer::Refused) => {}
                    Err(a) => return Err(a),
                }
            }
        }
        let opened = link_once(t, &kept.phone, network).await?;
        Ok((opened, kept.phone.generation, kept.phone.secret.clone(), false))
    }

    /// A link with the next secret `next` opened: the home holds it, as the
    /// newest; the current secret and the other next go.
    fn took(&self, generation: u64, next: &Secret) {
        let mut i = lock(&self.inner);
        let now = self.now();
        if let Some(k) = i.kept.as_mut()
            && k.phone.generation == generation
        {
            k.phone.secret = next.clone();
            k.phone.generation += 1;
            k.phone.next = None;
            k.next_alt = None;
            k.since_ms = now;
            k.retry_ms = 0;
            k.backoff_ms = 0;
            let _ = self.save(&i);
        }
    }

    fn linked(self: &Arc<Self>, way: Way, took_next: bool) {
        let due = {
            let mut i = lock(&self.inner);
            let now = self.now();
            i.refused_rounds.clear();
            i.preferred = Some(way);
            i.state = match way {
                Way::Home => State::LinkedHome,
                Way::Outside => State::LinkedOutside,
            };
            // A move is asked when the secret is a day old, or, when next
            // secrets are kept and this link took none, to settle which the
            // home holds; never before the wait after a 409.
            let due = !i.advancing
                && i.kept.as_ref().is_some_and(|k| {
                    let pending = k.phone.next.is_some() || k.next_alt.is_some();
                    now >= k.retry_ms
                        && ((pending && !took_next) || (!pending && advance_due(k.since_ms, now)))
                });
            if due {
                i.advancing = true;
            }
            due
        };
        if due {
            let s = self.clone();
            tokio::spawn(async move {
                let _ = s.advance(false).await;
            });
        }
    }

    fn failed(&self, round: Round) {
        let mut i = lock(&self.inner);
        if i.kept.is_none() {
            return;
        }
        let now = self.now();
        match round {
            Round::Intercepted => {
                i.refused_rounds.clear();
                i.state = State::Intercepted;
            }
            Round::NoWay => {
                i.refused_rounds.clear();
                if i.state != State::Removed {
                    i.state = State::NoWay;
                }
            }
            Round::Refused => {
                let counted = i
                    .refused_rounds
                    .last()
                    .is_none_or(|l| now.saturating_sub(*l) >= ROUND_EVERY_MS);
                if counted {
                    i.refused_rounds.push(now);
                }
                let n = i.refused_rounds.len();
                let spread =
                    n >= REFUSALS && now.saturating_sub(i.refused_rounds[n - REFUSALS]) >= REFUSALS_OVER_MS;
                if spread {
                    i.state = State::Removed;
                } else if i.state != State::Removed {
                    i.state = State::NoWay;
                }
            }
        }
    }

    /// Moves the secret forward on a link of its own; `advancing` is set by
    /// the caller and cleared here.
    async fn advance(self: Arc<Self>, lose_answer: bool) -> Result<u64, String> {
        let r = self.advance_on_link(lose_answer).await;
        lock(&self.inner).advancing = false;
        r
    }

    async fn advance_on_link(self: &Arc<Self>, lose_answer: bool) -> Result<u64, String> {
        let linked = self.open_link(true).await.ok_or("no link opened")?;
        let generation = linked.generation;
        {
            let i = lock(&self.inner);
            let k = i.kept.as_ref().ok_or("not paired")?;
            // The link took the next secret, and nothing else is kept: done.
            if linked.took_next && k.phone.next.is_none() && !advance_due(k.since_ms, self.now()) {
                return Ok(k.phone.generation);
            }
        }
        // The next secret is computed and kept before the home is asked,
        // beside one kept already, if any (one of the two may be the home's).
        let next =
            homesm_link::advance(&linked.secret, &linked.opened.exporter).map_err(|e| e.to_string())?;
        {
            let mut i = lock(&self.inner);
            let k = i.kept.as_mut().ok_or("not paired")?;
            if k.phone.generation != generation {
                return Err("the secret changed meanwhile".into());
            }
            if k.phone.next.is_none() {
                k.phone.next = Some(next.clone());
            } else {
                k.next_alt = Some(next.clone());
            }
            self.save(&i).map_err(|e| e.to_string())?;
        }
        let _place = linked.place;
        let mut session = Session::start(linked.opened).await.map_err(|e| e.to_string())?;
        let answer = session.request("POST", "/api/v1/phones/advance", None).await;
        if lose_answer {
            return Ok(generation);
        }
        let answer = answer.map_err(|e| e.to_string())?;
        self.moves_asked.fetch_add(1, Ordering::Relaxed);
        let moved = answer
            .json()
            .and_then(|v| v.get("generation").and_then(serde_json::Value::as_u64));
        let now = self.now();
        let mut i = lock(&self.inner);
        let Some(k) = i.kept.as_mut().filter(|k| k.phone.generation == generation) else {
            return Err("the secret changed meanwhile".into());
        };
        match (answer.status, moved) {
            (200, Some(g)) if g == generation + 1 => {
                // The home moved from this link's generation: it held neither
                // next kept before; this one is its newest.
                k.phone.secret = next;
                k.phone.generation = g;
                k.phone.next = None;
                k.next_alt = None;
                k.since_ms = now;
                k.retry_ms = 0;
                k.backoff_ms = 0;
                self.save(&i).map_err(|e| e.to_string())?;
                Ok(g)
            }
            (409, _) => {
                // The home's newest is past this link's: it did not take this
                // next secret, which goes; one kept before is the home's.
                if k.phone.next.as_ref() == Some(&next) {
                    k.phone.next = k.next_alt.take();
                } else if k.next_alt.as_ref() == Some(&next) {
                    k.next_alt = None;
                }
                let wait = if k.backoff_ms == 0 {
                    BACKOFF_FIRST_MS
                } else {
                    k.backoff_ms
                };
                k.retry_ms = now + wait;
                k.backoff_ms = (wait * 2).min(BACKOFF_MAX_MS);
                let _ = self.save(&i);
                Err("the home moves forward from its newest generation only (409)".into())
            }
            // Kept: the next link settles which the home holds.
            (status, _) => Err(format!("the home did not move the secret forward ({status})")),
        }
    }
}

async fn link_once(t: &Target, phone: &Phone, network: u64) -> Result<Opened<TcpStream>, Answer> {
    let (io, name) = route::connect(t, network).await.map_err(|_| Answer::None)?;
    match tokio::time::timeout(LINK_WAIT, client::link(io, &name, phone)).await {
        Ok(Ok(opened)) => Ok(opened),
        Ok(Err(e)) => Err(answer(&e)),
        Err(_) => Err(Answer::None),
    }
}

impl proxy::Opener for Shared {
    async fn open(self: Arc<Self>) -> Option<(crate::LinkStream, OwnedSemaphorePermit)> {
        self.open_link(false).await.map(|l| (l.opened.stream, l.place))
    }
}

fn pair_step(e: &Error) -> PairStep {
    match e {
        Error::Refused(why) => match why.as_str() {
            "refused" => PairStep::Refused,
            "expired" => PairStep::Expired,
            "taken" => PairStep::Taken,
            // homesm-link's initiate: the home answered nothing after the first line.
            w if w.starts_with("the home closed the link") => PairStep::Used,
            _ => PairStep::Failed,
        },
        Error::Pin => PairStep::WrongHome,
        Error::Io(_) | Error::Timeout | Error::Tls(_) => PairStep::Unreachable,
        _ => PairStep::Failed,
    }
}

/// Takes a pairing into use once the home confirmed it and the person
/// tapped on the phone: written, then kept.
fn commit(shared: &Shared, i: &mut Inner, kept: Kept) -> PairStep {
    if i.kept.is_some() || keep::write(&shared.path, &kept, &shared.key).is_err() {
        return PairStep::Failed;
    }
    i.kept = Some(kept);
    i.state = State::Connecting;
    i.refused_rounds.clear();
    i.preferred = Some(Way::Home);
    PairStep::Paired
}

async fn pair_task(shared: &Arc<Shared>, code: Code, hello: Hello) -> PairStep {
    let network = lock(&shared.inner).network;
    let mut io = None;
    // Pairing is taken at home only: the code's addresses are the home network's.
    for a in &code.addresses {
        let t = Target {
            address: a.clone(),
            way: Way::Home,
        };
        if let Ok(c) = route::connect(&t, network).await {
            io = Some(c);
            break;
        }
    }
    let Some((io, name)) = io else {
        return PairStep::Unreachable;
    };
    let shown = shared.clone();
    let paired = tokio::time::timeout(
        PAIR_WAIT,
        client::pair(io, &name, &code, &hello, move |digits| {
            lock(&shown.inner).pair = PairStep::Compare(digits.to_owned());
        }),
    )
    .await;
    let phone = match paired {
        Err(_) => return PairStep::Expired,
        Ok(Err(e)) => return pair_step(&e),
        Ok(Ok(phone)) => phone,
    };
    let home = code.addresses.clone();
    let outside = phone
        .addresses
        .iter()
        .filter(|a| !home.contains(a))
        .cloned()
        .collect();
    let kept = Kept {
        phone,
        home,
        outside,
        since_ms: shared.now(),
        next_alt: None,
        retry_ms: 0,
        backoff_ms: 0,
    };
    let mut i = lock(&shared.inner);
    if i.pair_confirmed {
        commit(shared, &mut i, kept)
    } else {
        // Held in memory for the person's tap; the digits stay shown.
        i.pending = Some(kept);
        i.pair.clone()
    }
}

/// The library: one for the app's process.
pub struct Link {
    shared: Arc<Shared>,
    rt: tokio::runtime::Handle,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Link {
    /// Starts the library with the pairing's file at `path`, sealed with
    /// `key` (32 bytes). No file: not paired.
    ///
    /// # Errors
    /// The key is not 32 bytes; the file does not open with it (it is left
    /// as it is); reading failed.
    pub fn start(path: &Path, key: &[u8]) -> Result<Link, StartError> {
        let key = SealingKey::from_slice(key).ok_or(StartError::Key)?;
        let kept = match keep::read(path, &key) {
            Ok(k) => Some(k),
            Err(KeepError::Missing) => None,
            Err(KeepError::Unreadable) => return Err(StartError::Unreadable),
            Err(KeepError::Io(e)) => return Err(StartError::Io(e)),
        };
        let state = if kept.is_some() {
            State::Connecting
        } else {
            State::NotPaired
        };
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| StartError::Io(e.to_string()))?;
        let handle = rt.handle().clone();
        let (stop, stopped) = oneshot::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("homesm-link".into())
            .spawn(move || {
                rt.block_on(async {
                    let _ = stopped.await;
                });
            })
            .map_err(|e| StartError::Io(e.to_string()))?;
        Ok(Link {
            shared: Arc::new(Shared {
                path: path.to_path_buf(),
                key,
                inner: Mutex::new(Inner {
                    kept,
                    state,
                    pair: PairStep::Idle,
                    pending: None,
                    pair_confirmed: false,
                    network: 0,
                    preferred: None,
                    refused_rounds: Vec::new(),
                    advancing: false,
                    proxy: None,
                    pairing: None,
                }),
                links: Arc::new(Semaphore::new(LINKS)),
                clock_ms: AtomicU64::new(0),
                cut_next_tries: AtomicU64::new(0),
                moves_asked: AtomicU64::new(0),
            }),
            rt: handle,
            stop: Some(stop),
            thread: Some(thread),
        })
    }

    /// The state, whether a way from outside is known, and the pairing's step.
    pub fn status(&self) -> Status {
        let i = lock(&self.shared.inner);
        Status {
            state: i.state,
            outside: i.kept.as_ref().is_some_and(|k| !k.outside.is_empty()),
            pairing: i.pair.clone(),
        }
    }

    /// The home network the phone is on now: Android's handle of it, 0 for
    /// none. A change forgets the way that worked last.
    pub fn network(&self, handle: u64) {
        let mut i = lock(&self.shared.inner);
        if i.network != handle {
            i.network = handle;
            i.preferred = None;
            if matches!(
                i.state,
                State::LinkedHome | State::LinkedOutside | State::NoWay | State::Intercepted
            ) {
                i.state = State::Connecting;
            }
        }
    }

    /// Opens one link and closes it again, to learn the state (and move the
    /// secret forward when it is due). For the app's start, a change of
    /// network and Try again.
    pub fn check(&self) {
        let s = self.shared.clone();
        self.rt.spawn(async move {
            let _ = s.open_link(false).await;
        });
    }

    /// Starts the proxy on the loopback address (`port`, when it is free;
    /// else one the system picks; 0 asks the system), once a start: its port
    /// and the start's secret, the same for every later call.
    ///
    /// # Errors
    /// `not_paired`, or the port could not be had.
    pub fn proxy(&self, port: u16) -> Result<(u16, String), String> {
        let mut i = lock(&self.shared.inner);
        if i.kept.is_none() {
            return Err("not_paired".into());
        }
        if let Some(p) = &i.proxy {
            return Ok((p.port, p.secret.text().to_owned()));
        }
        let bound = (port != 0)
            .then(|| std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).ok())
            .flatten();
        let listener = match bound {
            Some(l) => l,
            None => std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| e.to_string())?,
        };
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let listener = {
            let _in = self.rt.enter();
            tokio::net::TcpListener::from_std(listener).map_err(|e| e.to_string())?
        };
        let secret = Arc::new(StartSecret::random().map_err(|e| e.to_string())?);
        let (stop, stopped) = watch::channel(false);
        let task = self.rt.spawn(proxy::serve(
            listener,
            secret.clone(),
            self.shared.clone(),
            stopped,
        ));
        let text = secret.text().to_owned();
        i.proxy = Some(ProxyRun {
            port,
            secret,
            task: task.abort_handle(),
            _stop: stop,
        });
        Ok((port, text))
    }

    /// Pairs with a code's text: connects to its address, opens the
    /// pairing's link, shows the six digits ([`PairStep::Compare`]) and
    /// waits for the person, on the page and on the phone; [`Link::status`]
    /// says how it goes. A code whose addresses are not all on a home
    /// network, or a phone on no Wi-Fi or cable, is refused before anything.
    ///
    /// # Errors
    /// Not a code, an address not on a home network, no home network, a
    /// name or model a phone may not give, or paired already.
    pub fn pair(&self, code: &str, name: &str, model: &str) -> Result<(), PairError> {
        let code = Code::parse(code).map_err(|_| PairError::BadCode)?;
        if !code.addresses.iter().all(|a| is_home_address(a)) {
            return Err(PairError::NotHomeAddress);
        }
        let hello = Hello {
            name: clean_name(name).ok_or(PairError::BadName)?,
            model: clean_name(model).ok_or(PairError::BadName)?,
        };
        let mut i = lock(&self.shared.inner);
        if i.network == 0 {
            return Err(PairError::NoHomeNetwork);
        }
        if i.kept.is_some() {
            return Err(PairError::AlreadyPaired);
        }
        if let Some(t) = i.pairing.take() {
            t.abort();
        }
        i.pending = None;
        i.pair_confirmed = false;
        i.pair = PairStep::Connecting;
        let shared = self.shared.clone();
        let task = self.rt.spawn(async move {
            let step = pair_task(&shared, code, hello).await;
            let mut i = lock(&shared.inner);
            i.pair = step;
            i.pairing = None;
        });
        i.pairing = Some(task.abort_handle());
        Ok(())
    }

    /// The person tapped on the phone that the page shows the same numbers:
    /// the pairing is written once the home has confirmed it too. Whether a
    /// pairing was waiting for it.
    pub fn confirm_pairing(&self) -> bool {
        let mut i = lock(&self.shared.inner);
        if !matches!(i.pair, PairStep::Compare(_)) {
            return false;
        }
        i.pair_confirmed = true;
        if let Some(kept) = i.pending.take() {
            let step = commit(&self.shared, &mut i, kept);
            i.pair = step;
        } else {
            i.pair = PairStep::Waiting;
        }
        true
    }

    /// The person tapped that the numbers are not theirs: the pairing ends,
    /// and nothing of it is kept.
    pub fn reject_pairing(&self) {
        let mut i = lock(&self.shared.inner);
        if let Some(t) = i.pairing.take() {
            t.abort();
        }
        i.pending = None;
        i.pair_confirmed = false;
        i.pair = PairStep::Rejected;
    }

    /// Ends a pairing under way: the connection closes, and the home ends
    /// the pairing. Nothing of it is kept.
    pub fn cancel_pairing(&self) {
        let mut i = lock(&self.shared.inner);
        if let Some(t) = i.pairing.take() {
            t.abort();
        }
        i.pending = None;
        i.pair_confirmed = false;
        i.pair = PairStep::Idle;
    }

    /// Forgets the home: the proxy and its connections end, what was kept
    /// is wiped from memory and its file removed.
    ///
    /// # Errors
    /// The file could not be removed.
    pub fn forget(&self) -> Result<(), String> {
        let mut i = lock(&self.shared.inner);
        i.proxy = None;
        if let Some(t) = i.pairing.take() {
            t.abort();
        }
        i.kept = None;
        i.pending = None;
        i.state = State::NotPaired;
        i.pair = PairStep::Idle;
        i.refused_rounds.clear();
        i.preferred = None;
        keep::remove(&self.shared.path).map_err(|e| e.to_string())
    }

    /// Moves the secret forward now, on a link of its own (the library does
    /// it by itself once the secret is 24 hours old). `lose_answer`, for the
    /// tests: the home's answer is not taken, as when it was lost on the
    /// way. The generation after it.
    #[doc(hidden)]
    pub fn advance_now(
        &self,
        lose_answer: bool,
    ) -> impl std::future::Future<Output = Result<u64, String>> + use<> {
        let started = {
            let mut i = lock(&self.shared.inner);
            let free = !i.advancing && i.kept.is_some();
            if free {
                i.advancing = true;
            }
            free
        };
        let (tx, rx) = oneshot::channel();
        if started {
            let s = self.shared.clone();
            self.rt.spawn(async move {
                let _ = tx.send(s.advance(lose_answer).await);
            });
        }
        async move {
            if !started {
                return Err("a move forward is under way, or the phone is not paired".to_owned());
            }
            rx.await.unwrap_or_else(|_| Err("the library stopped".into()))
        }
    }

    /// The generation kept, and whether a next secret is kept beside it.
    #[doc(hidden)]
    pub fn generation(&self) -> Option<(u64, bool)> {
        lock(&self.shared.inner)
            .kept
            .as_ref()
            .map(|k| (k.phone.generation, k.phone.next.is_some() || k.next_alt.is_some()))
    }

    /// Whether a move forward is held back after a `409`, and how many
    /// answers to moves the home gave.
    #[doc(hidden)]
    pub fn moves(&self) -> (bool, u64) {
        let now = self.shared.now();
        let held = lock(&self.shared.inner)
            .kept
            .as_ref()
            .is_some_and(|k| k.retry_ms > now);
        (held, self.shared.moves_asked.load(Ordering::Relaxed))
    }

    /// Gives the kept pairing other addresses, in memory only (tests of the
    /// choice of address).
    #[doc(hidden)]
    pub fn readdress(&self, home: Vec<String>, outside: Vec<String>) {
        let mut i = lock(&self.shared.inner);
        i.preferred = None;
        if let Some(k) = i.kept.as_mut() {
            k.home = home;
            k.outside = outside;
        }
    }

    /// Makes the kept secret look `age_ms` old (tests of the move forward).
    #[doc(hidden)]
    pub fn age(&self, age_ms: u64) {
        let now = self.shared.now();
        if let Some(k) = lock(&self.shared.inner).kept.as_mut() {
            k.since_ms = now.saturating_sub(age_ms);
        }
    }

    /// Moves the library's clock on (tests of the rounds and the waits).
    #[doc(hidden)]
    pub fn later(&self, ms: u64) {
        self.shared.clock_ms.fetch_add(ms, Ordering::Relaxed);
    }

    /// The next `n` tries with a next secret fail as a connection cut after
    /// its first line does (tests).
    #[doc(hidden)]
    pub fn cut_next_tries(&self, n: u64) {
        self.shared.cut_next_tries.store(n, Ordering::Relaxed);
    }

    /// Keeps a next secret the home never wrote, as when it stopped before
    /// writing a move whose answer was lost (tests).
    #[doc(hidden)]
    pub fn invent_next(&self) {
        if let Some(k) = lock(&self.shared.inner).kept.as_mut()
            && let Ok(s) = Secret::random()
        {
            k.phone.next = Some(s);
        }
    }

    /// Holds `n` of the library's link places (tests of the limit).
    #[doc(hidden)]
    pub fn hold_places(&self, n: u32) -> Option<OwnedSemaphorePermit> {
        self.shared.links.clone().try_acquire_many_owned(n).ok()
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        {
            let mut i = lock(&self.shared.inner);
            i.proxy = None;
            if let Some(t) = i.pairing.take() {
                t.abort();
            }
            // Wiped: the secrets zero themselves when dropped.
            i.kept = None;
            i.pending = None;
        }
        if let Some(s) = self.stop.take() {
            let _ = s.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
