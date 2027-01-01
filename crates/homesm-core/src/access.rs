//! Passwords, tokens, sign-in limits, the second step and the home network.
//!
//! Passwords are kept as Argon2id hashes; tokens and session cookies as
//! SHA-256 hashes of their secret. A secret is shown once and never stored.
//! The second step is TOTP (RFC 6238, on HOTP of RFC 4226): HMAC-SHA1 of the
//! count of 30 s steps since 1970, six digits; its secret is kept in
//! `secrets.db`, its recovery codes there as SHA-256 hashes.

use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use argon2::{Algorithm, Argon2, Params, Version};
use hmac::{Hmac, KeyInit, Mac};
use homesm_base::time::MINUTE;
use homesm_base::tz::TimeZone;
use sha1::Sha1;
use sha2::{Digest, Sha256};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::model::Rights;

/// Argon2id cost, sized for a 1 GHz single-core hub: 8 MiB, 2 passes.
const ARGON_M_KIB: u32 = 8 * 1024;
const ARGON_T: u32 = 2;
const ARGON_P: u32 = 1;

/// How long a browser stays signed in without being used.
pub const SESSION_IDLE_MS: i64 = 30 * homesm_base::time::DAY;
/// Failed sign-ins allowed per user name, per network or for everyone
/// together within the window; then a wait of [`FIRST_WAIT_MS`], doubling
/// with each further failure, at most the window.
const ATTEMPTS: u32 = 5;
const WINDOW_MS: i64 = 15 * homesm_base::time::MINUTE;
const FIRST_WAIT_MS: i64 = 30_000;
/// User names of this installation counted at most: twice the people with
/// a sign-in it may have, so that names renamed within the window fit too.
/// Only names that exist enter, so a stranger cannot fill it; were it ever
/// full, entries whose window has passed go first, then the oldest.
pub(crate) const MAX_USERS: usize = 2 * crate::building::MAX_PEOPLE;
/// User names this installation does not have, counted by a keyed hash of
/// 8 bytes (never the typed text) so that one is held up as a real one
/// is; when full, entries whose window has passed go first, then the
/// oldest.
pub(crate) const MAX_UNKNOWN_NAMES: usize = 1000;
/// Networks counted at most (an IPv4 address, the first 64 bits of an IPv6
/// address); when full, entries whose window has passed go first, then the
/// oldest. A flood of networks pushes out only other networks.
pub(crate) const MAX_NETWORKS: usize = 1000;
/// Passwords that wait for their turn at most ([`Passwords`]), one from
/// each asker: of the household, and of everyone else.
pub(crate) const WAITING_HOUSEHOLD: usize = 8;
pub(crate) const WAITING_AWAY: usize = 8;
/// The longest wait for a turn, for a machine busy with other work: at most
/// 16 are ahead.
const TURN_WAIT: Duration = Duration::from_secs(10);
/// When one that had no turn may ask again.
pub(crate) const TURN_RETRY_S: i64 = 2;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

fn argon(m: u32, t: u32, p: u32) -> Option<Argon2<'static>> {
    let params = Params::new(m, t, p, Some(32)).ok()?;
    Some(Argon2::new(Algorithm::Argon2id, Version::V0x13, params))
}

/// Who asks for a password's work.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Asker {
    /// Someone signed in, by their id, wherever they are.
    Person(String),
    /// Someone who is not, by where the request came from.
    Visitor(Origin),
}

impl Asker {
    fn household(&self) -> bool {
        match self {
            Asker::Person(_) => true,
            Asker::Visitor(from) => from.at_home(),
        }
    }
}

/// Argon2id's work for the whole core: one password at a time, on a thread
/// of its own, so that 8 MiB are the most it takes. Those that come
/// meanwhile wait in the order they came, one from each asker, the
/// household's in places of their own, which a flood from elsewhere does
/// not fill.
pub struct Passwords {
    turn: Arc<Semaphore>,
    /// Who waits, and whether they are of the household.
    waiting: Mutex<HashMap<Asker, bool>>,
}

impl Default for Passwords {
    fn default() -> Self {
        Passwords {
            turn: Arc::new(Semaphore::new(1)),
            waiting: Mutex::new(HashMap::new()),
        }
    }
}

/// A place among those that wait, given back when the wait ends or the
/// request goes away.
struct Place<'a>(&'a Passwords, Asker);

impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.0.waiting().remove(&self.1);
    }
}

impl Passwords {
    fn waiting(&self) -> MutexGuard<'_, HashMap<Asker, bool>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn place(&self, asker: Asker) -> Option<Place<'_>> {
        let household = asker.household();
        let most = if household {
            WAITING_HOUSEHOLD
        } else {
            WAITING_AWAY
        };
        let mut waiting = self.waiting();
        if waiting.contains_key(&asker) || waiting.values().filter(|h| **h == household).count() >= most {
            return None;
        }
        waiting.insert(asker.clone(), household);
        Some(Place(self, asker))
    }

    /// `asker`'s turn, waited for; none when they already wait, when the
    /// places are taken or after [`TURN_WAIT`].
    pub async fn turn(&self, asker: Asker) -> Option<Turn> {
        let turn = self.turn.clone();
        if let Ok(permit) = turn.clone().try_acquire_owned() {
            return Some(Turn(Arc::new(permit)));
        }
        let _place = self.place(asker)?;
        let permit = tokio::time::timeout(TURN_WAIT, turn.acquire_owned())
            .await
            .ok()?
            .ok()?;
        Some(Turn(Arc::new(permit)))
    }

    /// How many wait: of the household, and others.
    #[cfg(test)]
    pub(crate) fn sizes(&self) -> (usize, usize) {
        let w = self.waiting();
        let household = w.values().filter(|h| **h).count();
        (household, w.len() - household)
    }
}

/// A turn at Argon2id's work ([`Passwords`]), until it is dropped. What
/// decides whether another attempt is allowed is looked at and counted
/// within the turn, so that attempts sent at once are counted one by one.
pub struct Turn(Arc<OwnedSemaphorePermit>);

impl Turn {
    /// The work holds the turn too: a request that goes away leaves its
    /// work running, and the next waits for it.
    async fn work<T: Send + 'static>(&self, f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
        let held = self.0.clone();
        tokio::task::spawn_blocking(move || {
            let out = f();
            drop(held);
            out
        })
        .await
        .map_err(|e| e.to_string())
    }

    /// The hash of a password, to be stored.
    pub async fn hash(&self, password: &str) -> Result<String, String> {
        let pw = password.to_owned();
        self.work(move || hash_password(&pw)).await?
    }

    /// Whether `password` is the one `stored` was made from.
    pub async fn verify(&self, password: &str, stored: String) -> bool {
        let pw = password.to_owned();
        self.work(move || verify_password(&pw, &stored))
            .await
            .unwrap_or(false)
    }
}

/// `argon2id$m=8192,t=2,p=1$<salt hex>$<hash hex>`. Asked for with a
/// [`Turn`] only.
pub(crate) fn hash_password(password: &str) -> Result<String, String> {
    let mut salt = [0u8; 16];
    getrandom_fill(&mut salt)?;
    let a = argon(ARGON_M_KIB, ARGON_T, ARGON_P).ok_or("argon2 parameters")?;
    let mut out = [0u8; 32];
    a.hash_password_into(password.as_bytes(), &salt, &mut out)
        .map_err(|e| e.to_string())?;
    Ok(format!(
        "argon2id$m={ARGON_M_KIB},t={ARGON_T},p={ARGON_P}${}${}",
        hex(&salt),
        hex(&out)
    ))
}

fn verify_password(password: &str, stored: &str) -> bool {
    let mut it = stored.split('$');
    let (Some("argon2id"), Some(params), Some(salt), Some(hash)) =
        (it.next(), it.next(), it.next(), it.next())
    else {
        return false;
    };
    let mut m = ARGON_M_KIB;
    let mut t = ARGON_T;
    let mut p = ARGON_P;
    for kv in params.split(',') {
        match kv.split_once('=') {
            Some(("m", v)) => m = v.parse().unwrap_or(m),
            Some(("t", v)) => t = v.parse().unwrap_or(t),
            Some(("p", v)) => p = v.parse().unwrap_or(p),
            _ => {}
        }
    }
    let (Some(salt), Some(hash)) = (unhex(salt), unhex(hash)) else {
        return false;
    };
    let Some(a) = argon(m, t, p) else { return false };
    let mut out = vec![0u8; hash.len()];
    if a.hash_password_into(password.as_bytes(), &salt, &mut out)
        .is_err()
    {
        return false;
    }
    // Compare without stopping early.
    out.len() == hash.len() && out.iter().zip(hash.iter()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

fn getrandom_fill(buf: &mut [u8]) -> Result<(), String> {
    homesm_base::ids::fill(buf)
}

/// A new secret for a token or a session, and the hash that is stored.
pub fn new_secret() -> (String, String) {
    let secret = homesm_base::ids::secret(43);
    let hash = hash_secret(&secret);
    (secret, hash)
}

pub fn hash_secret(secret: &str) -> String {
    hex(&Sha256::digest(secret.as_bytes()))
}

/// An address as failed attempts count it. An IPv4 address is counted by
/// itself, an IPv4-mapped IPv6 address as the IPv4 address it carries, any
/// other IPv6 address by its first 64 bits, on the home's network as from
/// the internet: a provider gives one customer a /64 at the least, and a
/// device takes as many addresses of its /64 as it likes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Net {
    V4(Ipv4Addr),
    /// The first 64 bits of an IPv6 address.
    V6Net(u64),
}

impl Net {
    /// `ip` as failed attempts count it.
    pub fn of(ip: IpAddr) -> Net {
        match ip.to_canonical() {
            IpAddr::V4(a) => Net::V4(a),
            IpAddr::V6(a) => Net::V6Net((u128::from(a) >> 64) as u64),
        }
    }
}

impl std::fmt::Display for Net {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Net::V4(a) => write!(f, "{a}"),
            Net::V6Net(n) => write!(f, "{}/64", Ipv6Addr::from(u128::from(*n) << 64)),
        }
    }
}

/// Where a request's failed attempts are counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Origin {
    /// A request the core sent itself, which has no address.
    Internal,
    /// A connection on the home's own listener.
    Direct(Net),
    /// A visitor through the relay ([`Relayed`]), by the address the relay
    /// named, apart from the same address at home.
    Relayed(Net),
    /// A visitor through a tunnel module's door ([`Tunnel`]), by the address
    /// the module's PROXY line named, apart from the same address at home
    /// and through the relay.
    Tunnel(Net),
}

impl Origin {
    /// A connection on the home's own listener from `ip`, as [`Net::of`]
    /// counts it, of the home's network or not.
    pub fn direct(ip: IpAddr) -> Origin {
        Origin::Direct(Net::of(ip))
    }

    /// A visitor through the relay from `ip` as the relay named it, as
    /// [`Net::of`] counts it.
    pub fn relayed(ip: IpAddr) -> Origin {
        Origin::Relayed(Net::of(ip))
    }

    /// A visitor through the tunnel door from `ip` as the tunnel module
    /// named it, as [`Net::of`] counts it.
    pub fn tunnel(ip: IpAddr) -> Origin {
        Origin::Tunnel(Net::of(ip))
    }

    /// Whether this is the home's own network, or the core itself.
    fn at_home(&self) -> bool {
        match self {
            Origin::Internal => true,
            Origin::Direct(Net::V4(a)) => is_home_network(IpAddr::V4(*a)),
            // The network's first address: `::1` for the loopback's.
            Origin::Direct(Net::V6Net(n)) => {
                is_home_network(IpAddr::V6(Ipv6Addr::from((u128::from(*n) << 64) | 1)))
            }
            Origin::Relayed(_) | Origin::Tunnel(_) => false,
        }
    }
}

impl std::fmt::Display for Origin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Origin::Internal => write!(f, "none"),
            Origin::Direct(n) => write!(f, "{n}"),
            Origin::Relayed(n) => write!(f, "relay:{n}"),
            Origin::Tunnel(n) => write!(f, "tunnel:{n}"),
        }
    }
}

/// What a failed attempt was: a sign-in (passwords and second-step codes
/// together), a code that links another home, an invitation's code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    SignIn,
    Join,
    Invite,
}

/// The kinds there are: the most entries [`Key::Everyone`] makes.
const KINDS: usize = 3;

/// What a failed attempt is counted under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Key {
    /// A user name of this installation's people. Never pushed out by
    /// other entries ([`MAX_USERS`]).
    User(String),
    /// A user name this installation does not have: counted as a real one
    /// is, kept only as a hash, in a table of its own
    /// ([`MAX_UNKNOWN_NAMES`]).
    Unknown(String),
    /// A network, for one kind of attempt ([`MAX_NETWORKS`]).
    From(Kind, Origin),
    /// Every network together, for one kind of attempt.
    Everyone(Kind),
}

/// Failures of one key within the window, and when the last one was.
#[derive(Debug, Clone, Copy)]
struct Count {
    failures: u32,
    last: i64,
}

impl Count {
    /// How long this key still waits at `now`: after the fifth failure
    /// [`FIRST_WAIT_MS`], doubling with each further one, at most the
    /// window.
    fn wait_ms(&self, now: i64) -> Option<i64> {
        let since = now - self.last;
        if self.failures < ATTEMPTS || since >= WINDOW_MS {
            return None;
        }
        let wait = (FIRST_WAIT_MS << (self.failures - ATTEMPTS).min(5)).min(WINDOW_MS);
        (wait > since).then_some(wait - since)
    }
}

/// One more failure of `key` at `now`. A new key in a full table first
/// clears the entries whose window has passed, then pushes out the one
/// whose last failure is the oldest: never the whole table.
fn bump<K: std::hash::Hash + Eq + Clone>(table: &mut HashMap<K, Count>, key: K, max: usize, now: i64) {
    if !table.contains_key(&key) && table.len() >= max {
        table.retain(|_, c| now - c.last < WINDOW_MS);
        if table.len() >= max {
            let oldest = table.iter().min_by_key(|(_, c)| c.last).map(|(k, _)| k.clone());
            if let Some(k) = oldest {
                table.remove(&k);
            }
        }
    }
    let c = table.entry(key).or_insert(Count {
        failures: 0,
        last: now,
    });
    if now - c.last >= WINDOW_MS {
        c.failures = 0;
    }
    c.failures = c.failures.saturating_add(1);
    c.last = now;
}

/// Failed sign-ins and codes: per user name, per network and for everyone
/// together, in tables of their own, each with its limit, so that a flood
/// of networks or made-up names pushes out only entries of its own kind
/// and never a user's.
pub struct Attempts {
    users: HashMap<String, Count>,
    unknown: HashMap<u64, Count>,
    networks: HashMap<(Kind, Origin), Count>,
    everyone: HashMap<Kind, Count>,
    /// The key of the hash unknown names are kept by, new at every start.
    names: RandomState,
}

impl Default for Attempts {
    fn default() -> Self {
        Attempts {
            users: HashMap::new(),
            unknown: HashMap::new(),
            networks: HashMap::new(),
            everyone: HashMap::new(),
            names: RandomState::new(),
        }
    }
}

impl Attempts {
    fn count(&self, key: &Key) -> Option<&Count> {
        match key {
            Key::User(u) => self.users.get(u),
            Key::Unknown(u) => self.unknown.get(&self.names.hash_one(u)),
            Key::From(kind, o) => self.networks.get(&(*kind, *o)),
            Key::Everyone(kind) => self.everyone.get(kind),
        }
    }

    /// Seconds to wait before another try is accepted for any of `keys`.
    pub fn wait_s(&self, keys: &[Key], now: i64) -> Option<i64> {
        keys.iter()
            .filter_map(|k| self.count(k)?.wait_ms(now))
            .max()
            .map(|ms| ms / 1000 + 1)
    }

    pub fn failed(&mut self, keys: &[Key], now: i64) {
        for k in keys {
            match k {
                Key::User(u) => bump(&mut self.users, u.clone(), MAX_USERS, now),
                Key::Unknown(u) => {
                    let h = self.names.hash_one(u);
                    bump(&mut self.unknown, h, MAX_UNKNOWN_NAMES, now);
                }
                Key::From(kind, o) => bump(&mut self.networks, (*kind, *o), MAX_NETWORKS, now),
                Key::Everyone(kind) => bump(&mut self.everyone, *kind, KINDS, now),
            }
        }
    }

    pub fn succeeded(&mut self, keys: &[Key]) {
        for k in keys {
            match k {
                Key::User(u) => {
                    self.users.remove(u);
                }
                Key::Unknown(u) => {
                    let h = self.names.hash_one(u);
                    self.unknown.remove(&h);
                }
                Key::From(kind, o) => {
                    self.networks.remove(&(*kind, *o));
                }
                Key::Everyone(kind) => {
                    self.everyone.remove(kind);
                }
            }
        }
    }

    /// The entries of each table: user names, unknown names, networks,
    /// everyone.
    #[cfg(test)]
    pub(crate) fn sizes(&self) -> [usize; 4] {
        [
            self.users.len(),
            self.unknown.len(),
            self.networks.len(),
            self.everyone.len(),
        ]
    }
}

// ------------------------------------------------------------------ the second step

/// A step of TOTP, and its digits.
pub const TOTP_STEP_MS: i64 = 30_000;
pub const TOTP_DIGITS: u32 = 6;
/// A second step's secret: 160 bits, as RFC 4226 recommends.
pub const SECRET_BYTES: usize = 20;
/// Recovery codes made when a second step is set, each of 12 characters
/// (60 bits).
pub const RECOVERY_CODES: usize = 10;
const RECOVERY_LEN: usize = 12;
/// Crockford's base 32 in small letters: no i, l, o or u to misread.
const RECOVERY_ALPHABET: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";
/// How long a second step being set up waits for its first code, and the
/// wrong codes it takes before it ends.
pub const ENROL_MS: i64 = 10 * MINUTE;
pub const ENROL_TRIES: u32 = 5;
/// The most of the home's name an authenticator app is shown.
const LABEL_HOME_CHARS: usize = 20;

/// A second step being set up: shown, not yet confirmed. Kept in memory
/// only, one per person.
#[derive(Debug, Clone)]
pub struct Enrolling {
    pub secret: Vec<u8>,
    pub expires: i64,
    pub tries: u32,
}

/// HOTP (RFC 4226) of `counter` with HMAC-SHA1, `digits` long.
pub fn hotp(secret: &[u8], counter: u64, digits: u32) -> Option<u32> {
    let mut mac = <Hmac<Sha1> as KeyInit>::new_from_slice(secret).ok()?;
    mac.update(&counter.to_be_bytes());
    let h = mac.finalize().into_bytes();
    // Dynamic truncation: four bytes from the offset the last byte names.
    let off = usize::from(*h.get(19)? & 0x0f);
    let four: [u8; 4] = h.get(off..off + 4)?.try_into().ok()?;
    Some((u32::from_be_bytes(four) & 0x7fff_ffff) % 10u32.pow(digits))
}

/// TOTP (RFC 6238) at `t_ms`.
pub fn totp(secret: &[u8], t_ms: i64, digits: u32) -> Option<u32> {
    hotp(secret, u64::try_from(t_ms.div_euclid(TOTP_STEP_MS)).ok()?, digits)
}

fn without_spaces(code: &str) -> String {
    code.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Whether `code` is written as six digits rather than as a recovery code.
pub fn is_totp_code(code: &str) -> bool {
    let c = without_spaces(code);
    c.len() == TOTP_DIGITS as usize && c.bytes().all(|b| b.is_ascii_digit())
}

/// The step a six-digit `code` belongs to, if it is the code of the step
/// at `now` or of the one before or after it (clocks differ), and later
/// than `last`, the step last accepted: a code is taken once.
pub fn check_totp(secret: &[u8], code: &str, now: i64, last: i64) -> Option<i64> {
    if !is_totp_code(code) {
        return None;
    }
    let wanted: u32 = without_spaces(code).parse().ok()?;
    let step = now.div_euclid(TOTP_STEP_MS);
    (step - 1..=step + 1)
        .filter(|s| *s > last)
        .find(|s| u64::try_from(*s).ok().and_then(|c| hotp(secret, c, TOTP_DIGITS)) == Some(wanted))
}

/// A new secret for a second step.
pub fn new_totp_secret() -> Result<Vec<u8>, String> {
    let mut s = vec![0u8; SECRET_BYTES];
    getrandom_fill(&mut s)?;
    Ok(s)
}

/// Base 32 of RFC 4648, without padding, as authenticator apps take it.
pub fn base32(bytes: &[u8]) -> String {
    const ABC: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut out = String::with_capacity(bytes.len().div_ceil(5) * 8);
    let (mut acc, mut bits) = (0u32, 0u32);
    for b in bytes {
        acc = ((acc << 8) | u32::from(*b)) & 0xffff;
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(char::from(ABC[((acc >> bits) & 31) as usize]));
        }
    }
    if bits > 0 {
        out.push(char::from(ABC[((acc << (5 - bits)) & 31) as usize]));
    }
    out
}

fn percent(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The `otpauth://` address of a secret, as authenticator apps read it
/// from a QR code: the issuer HomeSM, the user and the home's name.
pub fn otpauth(secret: &[u8], user: &str, home: &str) -> String {
    let home: String = home.chars().take(LABEL_HOME_CHARS).collect();
    let account = if home.is_empty() {
        user.to_owned()
    } else {
        format!("{user} ({home})")
    };
    format!(
        "otpauth://totp/HomeSM:{}?secret={}&issuer=HomeSM&algorithm=SHA1&digits={TOTP_DIGITS}&period={}",
        percent(&account),
        base32(secret),
        TOTP_STEP_MS / 1000
    )
}

/// New recovery codes (`7kq2-m9xd-4hvb`) as they are shown, and their
/// hashes, which are what is kept.
pub fn new_recovery_codes() -> Result<(Vec<String>, Vec<String>), String> {
    let mut shown = Vec::with_capacity(RECOVERY_CODES);
    let mut hashes = Vec::with_capacity(RECOVERY_CODES);
    for _ in 0..RECOVERY_CODES {
        let mut b = [0u8; RECOVERY_LEN];
        getrandom_fill(&mut b)?;
        let chars: Vec<char> = b
            .iter()
            .map(|x| char::from(RECOVERY_ALPHABET[usize::from(x & 31)]))
            .collect();
        let plain: String = chars.iter().collect();
        let groups: Vec<String> = chars.chunks(4).map(|g| g.iter().collect()).collect();
        hashes.push(hash_secret(&plain));
        shown.push(groups.join("-"));
    }
    Ok((shown, hashes))
}

/// A one-time code as it is shown (`7kq2-m9xd-4hvb`, 60 bits), and its hash
/// (by [`recovery_hash`]), which is what is kept: the code that adds a home
/// to someone's Multihome.
pub fn one_time_code() -> Result<(String, String), String> {
    let mut b = [0u8; RECOVERY_LEN];
    getrandom_fill(&mut b)?;
    let chars: Vec<char> = b
        .iter()
        .map(|x| char::from(RECOVERY_ALPHABET[usize::from(x & 31)]))
        .collect();
    let plain: String = chars.iter().collect();
    let groups: Vec<String> = chars.chunks(4).map(|g| g.iter().collect()).collect();
    Ok((groups.join("-"), hash_secret(&plain)))
}

/// The hash a typed recovery code is looked up by: small letters, without
/// dashes and spaces, a misread i, l or o taken as 1 or 0.
pub fn recovery_hash(typed: &str) -> Option<String> {
    let c: String = typed
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| match c.to_ascii_lowercase() {
            'i' | 'l' => '1',
            'o' => '0',
            x => x,
        })
        .collect();
    (c.len() == RECOVERY_LEN && c.bytes().all(|b| RECOVERY_ALPHABET.contains(&b))).then(|| hash_secret(&c))
}

// ------------------------------------------------------------------ hours and the home network

/// Why a person may not use the home now.
#[derive(Debug, Clone, PartialEq)]
pub enum Refusal {
    /// Outside the hours their rights apply; when they apply next.
    OutsideHours { opens: Option<i64> },
    /// Not from the home's network, and their rights allow only that.
    HomeNetworkOnly,
}

/// Whether `rights` let their person use the home at `now` from `peer`,
/// the address of the connection itself. A request without one (sent by
/// the core to itself) is not from the home's network.
pub fn refusal(rights: &Rights, tz: &TimeZone, peer: Option<IpAddr>, now: i64) -> Option<Refusal> {
    if rights.home_network_only && !peer.is_some_and(is_home_network) {
        return Some(Refusal::HomeNetworkOnly);
    }
    if let Some(v) = &rights.valid
        && !v.open_at(tz, now)
    {
        return Some(Refusal::OutsideHours {
            opens: v.opens_after(tz, now),
        });
    }
    None
}

/// The mark of a request that arrived through the relay (Remote Link,
/// remote_link.rs): the visitor's address as the relay's `stream` line named it.
/// Such a request is away, whatever that address says: on a developer's PC
/// and in a test a relay's visitors have private addresses. The request
/// carries this mark in place of an address of the home's listener, and
/// [`crate::api::peer_of`] answers none for it, so nothing that asks
/// [`is_home_network`] about a request can answer yes for one that came
/// through the relay. It also says whether the visitor's connection agreed
/// a post-quantum key exchange, which the home learns where the visitor's
/// TLS ends (`homesm_remote_link::Visitor`); the token the request is
/// signed in with keeps it (`token.pq`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Relayed {
    /// The visitor's address as the relay named it.
    pub remote: std::net::SocketAddr,
    /// The connection agreed a post-quantum key exchange.
    pub post_quantum: bool,
}

/// The mark of a request that arrived over the app's link (app_link.rs,
/// docs/contracts/app-link.md): a paired phone, whose inside layer was
/// completed with its secret. Its connection's information
/// (`ConnectInfo<Linked>`), set by the link's server. The request is the
/// phone's (a token of kind `phone`, [`crate::api::principal_in`]), with
/// no cookie and no sign-in; at home it carries the phone's address as on
/// the home's listener, from outside the relay's mark, [`Relayed`], with
/// `post_quantum` true, since the link agrees the hybrid key exchange alone
/// ([`crate::app_link::marks`]).
#[derive(Debug, Clone)]
pub struct Linked {
    /// The phone's id, also its token's.
    pub phone: String,
    /// The generation of the secret its link used.
    pub generation: u64,
    /// The link's TLS exporter value: what the secret's move forward is
    /// bound to.
    pub exporter: std::sync::Arc<homesm_link::Exporter>,
    /// At home: the phone's address. From outside: the relay's mark.
    pub from: LinkedFrom,
}

/// Where a link came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkedFrom {
    /// The link's own listener at home, from this address.
    Home(std::net::SocketAddr),
    /// Through the relay (Remote Link).
    Relay(Relayed),
}

impl Linked {
    /// The mark of a request that arrived over the app's link; none for
    /// any other.
    pub fn of(ext: &axum::http::Extensions) -> Option<&Linked> {
        ext.get::<axum::extract::ConnectInfo<Linked>>().map(|c| &c.0)
    }
}

/// The mark of a request that arrived through the tunnel door
/// (tunnel_door.rs): a connection a tunnel module (Tailscale, WireGuard)
/// passed in from its tunnel, with the visitor's address as the module's
/// PROXY line named it. Such a request is away, whatever that address
/// says: a tunnel's addresses are private ones (`10.x`, `192.168.x`,
/// `fd..`). The door's connections carry this mark as their connection's
/// information (`ConnectInfo<Tunnel>`) and never an address of the home's
/// listener, and [`crate::api::peer_of`] answers none for them, so nothing
/// that asks [`is_home_network`] about a request can answer yes for one
/// that came through a tunnel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tunnel(pub std::net::SocketAddr);

impl Tunnel {
    /// The visitor's address of a request that arrived through the tunnel
    /// door; none for any other.
    pub fn of(ext: &axum::http::Extensions) -> Option<std::net::SocketAddr> {
        ext.get::<axum::extract::ConnectInfo<Tunnel>>().map(|c| c.0.0)
    }
}

/// The home's network: this machine, the private IPv4 ranges, link-local
/// and unique local addresses, and the IPv6 networks of this machine's own
/// interfaces. Not Tailscale's ranges, 100.64.0.0/10 and
/// fd7a:115c:a1e0::/48, ways in from away. Asked
/// about the address [`crate::api::peer_of`] gives, which is none for a
/// request that arrived through the relay ([`Relayed`]) or a tunnel
/// ([`Tunnel`]).
pub fn is_home_network(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(a) => a.is_loopback() || a.is_private() || a.is_link_local(),
        IpAddr::V6(a) if is_tailnet_v6(a) => false,
        IpAddr::V6(a) => {
            let first = a.segments()[0];
            a.is_loopback()
                || first & 0xfe00 == 0xfc00
                || first & 0xffc0 == 0xfe80
                || own_v6_networks()
                    .iter()
                    .any(|(net, len)| within_v6(a, *net, *len))
        }
    }
}

/// Tailscale's IPv6 range, `fd7a:115c:a1e0::/48`: unique local addresses,
/// and a way in from away all the same, as its IPv4 range is. It reaches the
/// home's own listener when the Tailscale module runs with a tun device;
/// through the tunnel door every tunnel's visitor is away anyway.
fn is_tailnet_v6(a: Ipv6Addr) -> bool {
    let s = a.segments();
    s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0
}

/// The widest network of an interface that counts: a home's networks are
/// /64, a site's /48.
const WIDEST_OWN_PREFIX: u8 = 48;
/// Interface addresses read at most.
const MAX_OWN_NETWORKS: usize = 64;

fn within_v6(a: Ipv6Addr, net: Ipv6Addr, len: u8) -> bool {
    if !(WIDEST_OWN_PREFIX..=128).contains(&len) {
        return false;
    }
    let shift = 128 - u32::from(len);
    (u128::from(a) ^ u128::from(net)).checked_shr(shift).unwrap_or(0) == 0
}

/// The global IPv6 networks of this machine's interfaces, read when asked
/// from `/proc/net/if_inet6` (address, index, prefix length, scope, flags,
/// name). Elsewhere there are none.
fn own_v6_networks() -> Vec<(Ipv6Addr, u8)> {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/net/if_inet6")
            .map(|t| parse_if_inet6(&t))
            .unwrap_or_default()
    }
    #[cfg(not(target_os = "linux"))]
    {
        Vec::new()
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_if_inet6(text: &str) -> Vec<(Ipv6Addr, u8)> {
    text.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            let (addr, len, scope) = (f.first()?, f.get(2)?, f.get(3)?);
            if *scope != "00" || addr.len() != 32 {
                return None;
            }
            let a = Ipv6Addr::from(u128::from_str_radix(addr, 16).ok()?);
            Some((a, u8::from_str_radix(len, 16).ok()?))
        })
        .take(MAX_OWN_NETWORKS)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A request that goes away leaves its password's work running, and the
    /// next one's turn comes only when that has ended.
    #[tokio::test]
    async fn a_turn_lasts_as_long_as_its_work() {
        let p = Passwords::default();
        let turn = p.turn(Asker::Visitor(Origin::Internal)).await.unwrap();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let (began, has_begun) = tokio::sync::oneshot::channel();
        let request = tokio::spawn(async move {
            turn.work(move || {
                let _ = began.send(());
                let _ = wait.recv();
            })
            .await
        });
        has_begun.await.unwrap();
        request.abort();
        assert!(request.await.unwrap_err().is_cancelled());
        assert!(p.turn.clone().try_acquire_owned().is_err(), "still at work");
        go.send(()).unwrap();
        assert!(p.turn(Asker::Person("u_amy".into())).await.is_some());
    }

    /// The household is the home's network, the machine itself and whoever
    /// is signed in; not a visitor through the relay or a tunnel, whatever
    /// address is named.
    #[test]
    fn who_is_of_the_household() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        for near in ["192.168.1.20", "127.0.0.1", "::1", "fd00:1:2:3::4", "fe80::1"] {
            assert!(Asker::Visitor(Origin::direct(ip(near))).household(), "{near}");
            assert!(!Asker::Visitor(Origin::relayed(ip(near))).household(), "{near}");
            assert!(!Asker::Visitor(Origin::tunnel(ip(near))).household(), "{near}");
        }
        for away in ["203.0.113.9", "100.64.1.2", "2001:db8::1", "fd7a:115c:a1e0::1"] {
            assert!(!Asker::Visitor(Origin::direct(ip(away))).household(), "{away}");
        }
        assert!(Asker::Person("u_amy".into()).household());
        assert!(Asker::Visitor(Origin::Internal).household());
    }

    #[test]
    fn passwords() {
        let h = hash_password("correct horse battery").unwrap();
        assert!(h.starts_with("argon2id$"));
        assert!(verify_password("correct horse battery", &h));
        assert!(!verify_password("wrong", &h));
        assert!(!verify_password("x", "garbage"));
        assert_ne!(hash_password("a").unwrap(), hash_password("a").unwrap());
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    /// The keys of a sign-in as `user` (one of the installation's when
    /// `known`) through the relay from `from`.
    fn sign_in(user: &str, known: bool, from: &str) -> Vec<Key> {
        let name = if known {
            Key::User(user.to_owned())
        } else {
            Key::Unknown(user.to_owned())
        };
        vec![name, Key::From(Kind::SignIn, Origin::relayed(ip(from)))]
    }

    /// An address in a /64 network of its own for each `i`.
    fn network(i: u32) -> String {
        format!("2001:db8:{:x}:{:x}::1", i >> 16, i & 0xffff)
    }

    #[test]
    fn attempts_lock_out_and_recover() {
        let mut a = Attempts::default();
        let keys = vec![Key::User("x".into())];
        for _ in 0..5 {
            assert!(a.wait_s(&keys, 0).is_none());
            a.failed(&keys, 0);
        }
        assert_eq!(a.wait_s(&keys, 1000), Some(30), "30 s after the fifth");
        assert!(a.wait_s(&keys, 31_000).is_none());
        a.failed(&keys, 31_000);
        assert_eq!(a.wait_s(&keys, 31_000), Some(61), "then 60 s");
        for t in 1..=10 {
            a.failed(&keys, 31_000 + t);
        }
        assert_eq!(
            a.wait_s(&keys, 31_010),
            Some(15 * 60 + 1),
            "doubling up to the window"
        );
        assert!(
            a.wait_s(&keys, 31_010 + WINDOW_MS).is_none(),
            "and over once the window has passed"
        );
        a.succeeded(&keys);
        assert!(a.wait_s(&keys, 1000).is_none());
        // A made-up name is held up as a real one is.
        let made_up = sign_in("nobody", false, "203.0.113.1");
        for i in 0..5 {
            a.failed(&sign_in("nobody", false, &format!("203.0.113.{}", 10 + i)), 0);
        }
        assert_eq!(a.wait_s(&made_up, 1000), Some(30));
    }

    #[test]
    fn a_flood_of_networks_and_names_leaves_a_user_waiting() {
        let mut a = Attempts::default();
        // Five wrong passwords for amy, from five networks.
        for i in 0..5 {
            a.failed(&sign_in("amy", true, &network(i)), 0);
        }
        // 5,000 failures from 5,000 other networks, each with a made-up name.
        for i in 0..5000 {
            a.failed(
                &sign_in(&format!("guess{i}"), false, &network(100 + i)),
                i64::from(i),
            );
        }
        let [users, unknown, networks, everyone] = a.sizes();
        assert_eq!(users, 1, "amy alone");
        assert!(unknown <= MAX_UNKNOWN_NAMES, "{unknown}");
        assert!(networks <= MAX_NETWORKS, "{networks}");
        assert_eq!(everyone, 0);
        assert_eq!(unknown, MAX_UNKNOWN_NAMES, "the newest kept");
        assert_eq!(networks, MAX_NETWORKS, "the newest kept");
        // amy still waits, from a network never seen.
        assert_eq!(
            a.wait_s(&sign_in("amy", true, &network(90_000)), 5000),
            Some(26),
            "the wait of the fifth failure, 5 s on"
        );
        // The newest networks of the flood still wait; the oldest went.
        assert!(
            a.wait_s(&sign_in("x", false, &network(100 + 4999)), 5000)
                .is_none(),
            "one failure"
        );
        for _ in 0..4 {
            a.failed(&sign_in("y", false, &network(100 + 4999)), 5000);
        }
        assert!(
            a.wait_s(&sign_in("z", false, &network(100 + 4999)), 5000)
                .is_some()
        );
        assert!(
            a.count(&Key::From(Kind::SignIn, Origin::relayed(ip(&network(100)))))
                .is_none()
        );
        // A table full of entries whose window has passed is cleared of
        // them before anything newer goes.
        let later = WINDOW_MS + 6000;
        a.failed(&sign_in("amy", true, &network(90_001)), later);
        a.failed(&sign_in("late", false, &network(90_002)), later);
        assert_eq!(a.sizes(), [1, 1, 2, 0]);
    }

    #[test]
    fn an_ipv6_network_counts_as_one() {
        let mut a = Attempts::default();
        // 10,000 addresses of one /64, each with a made-up name.
        for i in 0..10_000u32 {
            let from = format!("2001:db8:1:2:{:x}:{:x}::", i >> 16, i & 0xffff);
            let keys = sign_in(&format!("guess{i}"), false, &from);
            if i >= 5 {
                assert!(a.wait_s(&keys, 0).is_some(), "address {i} waits");
            }
            a.failed(&keys, 0);
        }
        assert_eq!(a.sizes()[2], 1, "one network");
        assert_eq!(
            a.wait_s(&sign_in("amy", true, "2001:db8:1:2:ffff::9"), 0),
            Some(15 * 60 + 1),
            "every address of it waits the longest wait"
        );
        assert!(
            a.wait_s(&sign_in("amy", true, "2001:db8:1:3::1"), 0).is_none(),
            "the next /64 does not"
        );
        assert_eq!(
            Net::of(ip("2001:db8:1:2:ffff:ffff:ffff:ffff")),
            Net::of(ip("2001:db8:1:2::"))
        );
        assert_ne!(Net::of(ip("2001:db8:1:2::")), Net::of(ip("2001:db8:1:3::")));
        // From the internet straight to the home's listener: the same.
        assert_eq!(
            Origin::direct(ip("2001:db8:1:2::1")),
            Origin::direct(ip("2001:db8:1:2::2"))
        );
        // On the home's own network too, where a device takes as many
        // addresses of its /64 as it likes: link-local, unique local.
        assert!(is_home_network(ip("fe80::1")) && is_home_network(ip("fd12:3456::1")));
        assert_eq!(Origin::direct(ip("fe80::1")), Origin::direct(ip("fe80::2:3:4")));
        assert_eq!(
            Origin::direct(ip("fd12:3456::1")),
            Origin::direct(ip("fd12:3456::ffff:2"))
        );
        assert_ne!(
            Origin::direct(ip("fd12:3456::1")),
            Origin::direct(ip("fd12:3456:0:1::1"))
        );
        let mut home = Attempts::default();
        for i in 0..10_000u32 {
            let from = format!("fd12:3456::{:x}:{:x}", i >> 16, i & 0xffff);
            home.failed(&[Key::From(Kind::SignIn, Origin::direct(ip(&from)))], 0);
        }
        assert_eq!(home.sizes()[2], 1, "one network at home too");
        assert!(
            home.wait_s(&[Key::From(Kind::SignIn, Origin::direct(ip("fd12:3456::9")))], 0)
                .is_some()
        );
        // Through the relay the same.
        assert_eq!(Origin::relayed(ip("fe80::1")), Origin::relayed(ip("fe80::2")));
        assert_ne!(
            Origin::relayed(ip("2001:db8::1")),
            Origin::direct(ip("2001:db8::1"))
        );
        assert_eq!(
            Origin::relayed(ip("2001:db8:1:2::77")).to_string(),
            "relay:2001:db8:1:2::/64"
        );
        assert_eq!(Origin::direct(ip("fe80::1")).to_string(), "fe80::/64");
        assert_eq!(Origin::Internal.to_string(), "none");
        // Through a tunnel: by its own network, apart from home and relay.
        assert_eq!(
            Origin::tunnel(ip("fd7a:115c:a1e0::5")),
            Origin::tunnel(ip("fd7a:115c:a1e0::9"))
        );
        assert_ne!(Origin::tunnel(ip("10.8.0.2")), Origin::direct(ip("10.8.0.2")));
        assert_ne!(Origin::tunnel(ip("10.8.0.2")), Origin::relayed(ip("10.8.0.2")));
        assert_eq!(
            Origin::tunnel(ip("::ffff:10.8.0.2")).to_string(),
            "tunnel:10.8.0.2"
        );
        assert_eq!(
            Origin::tunnel(ip("fd7a:115c:a1e0::5")).to_string(),
            "tunnel:fd7a:115c:a1e0::/64"
        );
    }

    #[test]
    fn an_ipv4_mapped_address_counts_as_ipv4() {
        let mut a = Attempts::default();
        assert_eq!(
            Net::of(ip("::ffff:203.0.113.7")),
            Net::V4("203.0.113.7".parse().unwrap())
        );
        assert_eq!(
            Origin::direct(ip("::ffff:203.0.113.7")),
            Origin::direct(ip("203.0.113.7"))
        );
        assert_eq!(
            Origin::relayed(ip("::ffff:203.0.113.7")).to_string(),
            "relay:203.0.113.7"
        );
        assert_eq!(
            Origin::direct(ip("::ffff:192.168.1.20")).to_string(),
            "192.168.1.20"
        );
        for i in 0..5 {
            let from = if i % 2 == 0 {
                "::ffff:203.0.113.7"
            } else {
                "203.0.113.7"
            };
            a.failed(&sign_in(&format!("guess{i}"), false, from), 0);
        }
        assert!(a.wait_s(&sign_in("amy", true, "203.0.113.7"), 0).is_some());
        assert!(a.wait_s(&sign_in("amy", true, "::ffff:203.0.113.7"), 0).is_some());
        assert!(
            a.wait_s(&sign_in("amy", true, "203.0.113.8"), 0).is_none(),
            "each IPv4 address by itself"
        );
        assert_eq!(a.sizes()[2], 1);
    }

    #[test]
    fn tables_keep_their_bounds() {
        let mut a = Attempts::default();
        // More user names than an installation can have, all failing now:
        // the oldest goes, never the whole table.
        for i in 0..MAX_USERS + 10 {
            a.failed(&[Key::User(format!("user{i}"))], i64::try_from(i).unwrap());
        }
        assert_eq!(a.sizes()[0], MAX_USERS);
        assert!(a.count(&Key::User("user0".into())).is_none());
        assert!(a.count(&Key::User(format!("user{}", MAX_USERS + 9))).is_some());
        // Codes for everyone together: one entry a kind, whatever the networks.
        for i in 0..2000 {
            a.failed(
                &[
                    Key::From(Kind::Join, Origin::relayed(ip(&network(i)))),
                    Key::Everyone(Kind::Join),
                    Key::Everyone(Kind::Invite),
                ],
                0,
            );
        }
        assert_eq!(a.sizes()[2..], [MAX_NETWORKS, 2]);
        assert!(a.wait_s(&[Key::Everyone(Kind::Join)], 0).is_some());
        // Sign-ins and codes count apart for the same network.
        let from = Origin::relayed(ip(&network(1999)));
        assert!(a.wait_s(&[Key::From(Kind::SignIn, from)], 0).is_none());
        a.succeeded(&[Key::Everyone(Kind::Join)]);
        assert!(a.wait_s(&[Key::Everyone(Kind::Join)], 0).is_none());
    }

    #[test]
    fn totp_matches_rfc_6238() {
        // RFC 6238, appendix B: the SHA-1 key, 8 digits.
        let key = b"12345678901234567890";
        for (t, want) in [
            (59, 94_287_082),
            (1_111_111_109, 7_081_804),
            (1_111_111_111, 14_050_471),
            (1_234_567_890, 89_005_924),
            (2_000_000_000, 69_279_037),
            (20_000_000_000, 65_353_130),
        ] {
            assert_eq!(totp(key, t * 1000, 8), Some(want), "at {t}");
        }
        // RFC 4226, appendix D: HOTP of the counts 0 to 9, six digits.
        let hotps = [
            755_224, 287_082, 359_152, 969_429, 338_314, 254_676, 287_922, 162_583, 399_871, 520_489,
        ];
        for (c, want) in hotps.iter().enumerate() {
            assert_eq!(hotp(key, c as u64, 6), Some(*want));
        }
    }

    #[test]
    fn a_code_is_taken_near_its_time_and_once() {
        let key = b"12345678901234567890";
        let now = 1_111_111_111_000;
        let code = |t: i64| format!("{:06}", totp(key, t, 6).unwrap());
        let step = now / TOTP_STEP_MS;
        assert_eq!(check_totp(key, &code(now), now, 0), Some(step));
        assert_eq!(
            check_totp(key, &code(now - 30_000), now, 0),
            Some(step - 1),
            "the step before"
        );
        assert_eq!(
            check_totp(key, &code(now + 30_000), now, 0),
            Some(step + 1),
            "the step after"
        );
        assert_eq!(
            check_totp(key, &code(now - 60_000), now, 0),
            None,
            "two steps old"
        );
        assert_eq!(check_totp(key, &code(now), now, step), None, "taken already");
        assert_eq!(check_totp(key, "12345", now, 0), None);
        assert_eq!(check_totp(key, "abcdef", now, 0), None);
        let c = code(now);
        assert_eq!(
            check_totp(key, &format!("{} {}", &c[..3], &c[3..]), now, 0),
            Some(step),
            "spaces are left out"
        );
        assert!(is_totp_code("123 456") && !is_totp_code("7kq2-m9xd-4hvb"));
    }

    #[test]
    fn secrets_for_an_app() {
        assert_eq!(base32(b""), "");
        assert_eq!(base32(b"f"), "MY");
        assert_eq!(base32(b"foobar"), "MZXW6YTBOI");
        assert_eq!(
            base32(b"12345678901234567890"),
            "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ"
        );
        let s = new_totp_secret().unwrap();
        assert_eq!(s.len(), SECRET_BYTES);
        assert_eq!(base32(&s).len(), 32);
        assert_eq!(
            otpauth(b"12345678901234567890", "amy", "Our home"),
            "otpauth://totp/HomeSM:amy%20%28Our%20home%29?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ&issuer=HomeSM&algorithm=SHA1&digits=6&period=30"
        );
        let long = otpauth(&s, "amy.with.a.long.user.name", &"Дім".repeat(20));
        assert!(
            long.chars().count() < homesm_protocol::MAX_QR_TEXT,
            "{}",
            long.len()
        );
    }

    #[test]
    fn recovery_codes() {
        let (shown, hashes) = new_recovery_codes().unwrap();
        assert_eq!(shown.len(), RECOVERY_CODES);
        assert_eq!(hashes.len(), RECOVERY_CODES);
        for (c, h) in shown.iter().zip(&hashes) {
            assert_eq!(c.len(), 14, "{c}");
            assert_eq!(recovery_hash(c).as_ref(), Some(h));
            assert_eq!(
                recovery_hash(&c.to_uppercase().replace('-', " ")).as_ref(),
                Some(h)
            );
        }
        assert_ne!(shown[0], shown[1]);
        assert_eq!(recovery_hash("1o1l-iiii-0000"), recovery_hash("1011-1111-0000"));
        assert!(recovery_hash("7kq2-m9xd-4hv").is_none());
        assert!(
            recovery_hash("7kq2-m9xd-4hvu").is_none(),
            "u is not in the alphabet"
        );
    }

    #[test]
    fn the_home_network() {
        let local = |s: &str| is_home_network(s.parse().unwrap());
        for a in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.9",
            "172.31.255.1",
            "192.168.1.20",
            "169.254.3.4",
            "::1",
            "fd12:3456::1",
            "fe80::1",
            "::ffff:192.168.1.20",
        ] {
            assert!(local(a), "{a}");
        }
        for a in [
            "100.64.0.1",
            "100.101.102.103",
            "100.127.255.254",
            "8.8.8.8",
            "172.32.0.1",
            "192.169.0.1",
            "203.0.113.9",
            "2001:db8::1",
            "::ffff:8.8.8.8",
            // Tailscale's IPv6 range, unique local and away all the same.
            "fd7a:115c:a1e0::5",
            "fd7a:115c:a1e0:ab12::1",
        ] {
            assert!(!local(a), "{a}");
        }
        assert!(local("fd7a:115c:a1e1::5"), "the next /48 is unique local");
        // text-spaces: meant
        let table = "20010db8000100020000000000000005 02 40 00 80     eth0\n\
                     fe800000000000000000000000000001 02 40 20 80     eth0\n\
                     00000000000000000000000000000001 01 80 10 80       lo\n\
                     20010db8ffff00000000000000000001 03 00 00 80     odd0\n";
        let nets = parse_if_inet6(table);
        assert_eq!(nets.len(), 2, "the global ones: {nets:?}");
        let (net, len) = nets[0];
        assert_eq!(len, 64);
        assert!(within_v6("2001:db8:1:2::abcd".parse().unwrap(), net, len));
        assert!(!within_v6("2001:db8:1:3::abcd".parse().unwrap(), net, len));
        let (wide, zero) = nets[1];
        assert!(
            !within_v6("2001:db8:ffff::2".parse().unwrap(), wide, zero),
            "a prefix of 0 counts for nothing"
        );
    }

    #[test]
    fn refusals() {
        let tz = TimeZone::utc();
        let mut r = Rights {
            home_network_only: true,
            ..Default::default()
        };
        let home: IpAddr = "192.168.1.5".parse().unwrap();
        let away: IpAddr = "203.0.113.9".parse().unwrap();
        assert_eq!(refusal(&r, &tz, Some(home), 0), None);
        assert_eq!(refusal(&r, &tz, Some(away), 0), Some(Refusal::HomeNetworkOnly));
        assert_eq!(
            refusal(&r, &tz, None, 0),
            Some(Refusal::HomeNetworkOnly),
            "no address is not home"
        );
        r.home_network_only = false;
        assert_eq!(refusal(&r, &tz, Some(away), 0), None);
        r.valid = Some(crate::hours::Validity {
            from: Some("1970-01-02".into()),
            ..Default::default()
        });
        assert_eq!(
            refusal(&r, &tz, Some(home), 0),
            Some(Refusal::OutsideHours {
                opens: Some(homesm_base::time::DAY)
            })
        );
        assert_eq!(refusal(&r, &tz, Some(home), homesm_base::time::DAY), None);
    }
}
