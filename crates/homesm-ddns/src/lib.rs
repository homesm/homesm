//! homesm-ddns: the Dynamic DNS module (id `ddns`, docs/modules/ddns.md).
//! It keeps one name pointing at the home's internet address: it asks an
//! echo service for the public IPv4 address, and this machine for its own
//! stable IPv6 address when that is published too, and tells the provider
//! only when the address differs from the one it last accepted, and once
//! every 25 days regardless.
//!
//! One exact timer: the next check of the address, at the interval set
//! (5 minutes by default), or when a pause the provider asked for ends, or
//! the next try after no connection. Nothing polls; a check that finds the
//! address unchanged sends nothing to the provider.
//!
//! The network it lists is `name`, without a type, its `detail` the state
//! line; its conversations are `connect`, `settings`, `update` and
//! `forget`. The token or password is kept in the folder `private/`, in no
//! backup, with the settings it was given with (the provider, the host it
//! is sent to, the user name where the provider has one, the name it
//! updates), and is used with no other settings: one kept for another
//! provider, host, user name or name (a restore keeps this machine's own
//! `private/` whichever machine the settings came from), or without that
//! record, counts as missing, is never sent, and the network then offers
//! `connect` and `forget` alone, as it does while the settings cannot be
//! read: "Set up" replaces them.
//! Nothing secret is logged, shown in a state line, an error or a step.

mod address;
#[cfg(test)]
mod broken_tests;
mod provider;
mod router;
mod store;
mod template;

use std::collections::HashMap;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::PathBuf;
use std::time::Duration;

use homesm_base::time::{Civil, now_ms};
use homesm_modkit::https::{Client, Request};
use homesm_modkit::{Args, Notifier, Request as Asked};
use homesm_protocol::{
    Choice, Health, HealthState, ModuleInfo, Network, NetworkState, RpcError, SetupFlow, SetupStartParams,
    SetupStep, SetupStepParams, Step, code,
};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

pub use provider::Endpoints;
use provider::{Outcome, Update};
pub use router::Router;
use store::{Kept, Provider, Secret, Settings};

/// What a refusal holds back, said after it, before the ways on
/// ([`ways_on`]).
const HELD: &str = "Nothing more is sent until you act";

/// The module's id, and its network's.
pub const ID: &str = "ddns";
pub const NETWORK: &str = "name";
/// The provider is told at least this often, the address changed or not.
pub const REFRESH_MS: i64 = 25 * DAY;
/// The least pause after the provider's own trouble.
pub const TROUBLE_PAUSE_MS: i64 = 30 * MINUTE;
/// An HTTP 429's pause: what `Retry-After` says, within these; an hour
/// when it says nothing.
pub const BUSY_MIN_MS: i64 = MINUTE;
pub const BUSY_MAX_MS: i64 = 6 * HOUR;
pub const BUSY_DEFAULT_MS: i64 = HOUR;
/// Pauses after no connection, in minutes, then hourly.
pub const RETRY_MIN: [i64; 6] = [1, 2, 5, 10, 30, 60];
/// An address template's refusals in a row that stop the calls.
pub const TEMPLATE_REFUSALS: u32 = 3;
/// The longest an echo service takes to answer.
pub const ECHO_TIMEOUT: Duration = Duration::from_secs(10);
/// Before this time (1 January 2026, ms since 1970) this machine's clock is
/// not set: nothing is checked, sent or recorded, and the clock is looked
/// at again every [`CLOCK_WAIT`].
pub const CLOCK_SET_MS: i64 = 1_767_225_600_000;
pub const CLOCK_WAIT: Duration = Duration::from_secs(60);
/// Open set-up conversations.
const MAX_FLOWS: usize = 8;
/// The check interval's limits ([`store::CHECK_MIN`], [`store::CHECK_MAX`])
/// as the field's description and its error say them: numbers as the UI
/// writes a form's limits in English. The hint adds "(a day)".
const CHECK_RANGE: &str = "1 to 1,440 minutes";
// The words above are the limits: a change to either fails the build here.
const _: () = assert!(store::CHECK_MIN == 1 && store::CHECK_MAX == 1440);
/// The longest secret, user name or name taken.
const MAX_SECRET: usize = 500;
const MAX_USER: usize = 200;
const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new(ID, "Dynamic DNS", env!("CARGO_PKG_VERSION"))
        .offers(&["setup"])
        .setup(vec![
            SetupFlow::new("connect", "Set up"),
            SetupFlow::new("settings", "Settings"),
            SetupFlow::new("update", "Update now"),
            SetupFlow::new("forget", "Forget"),
        ])
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    run_with(args, Endpoints::default(), None).await
}

/// [`run`] with the providers and the router somewhere else: stand-ins of
/// the tests.
async fn run_with(args: Args, endpoints: Endpoints, router: Option<Router>) -> std::io::Result<()> {
    homesm_modkit::init_logging(ID);
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let mut m = Module::new(dir, notifier, endpoints, router);
        m.start();
        m.run(requests).await;
    });
    let result = runner.run(&args).await;
    task.abort();
    let _ = task.await;
    result
}

/// What a round of checking is asked to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ask {
    /// A check: the provider is told only of a changed address.
    Check,
    /// "Update now" and the first update: the provider is told.
    Force,
}

struct Job {
    /// The round's number: the conversations waiting for it.
    id: u64,
    ask: Ask,
    /// The settings' generation it was started under.
    era: u64,
    settings: Settings,
    secret: Secret,
    kept: Kept,
    endpoints: Endpoints,
    /// The router was asked beside this round.
    asked_router: bool,
}

/// Why there is no address.
#[derive(Debug, Clone)]
enum NoAddress {
    /// No echo service could be reached.
    Unreachable(String),
    /// One answered, but not with one public IPv4 address.
    Wrong(String),
}

#[derive(Debug)]
struct Done {
    id: u64,
    era: u64,
    v4: Result<Ipv4Addr, NoAddress>,
    v6: Option<Ipv6Addr>,
    has_v6: bool,
    /// The echo service's address is not the one the provider last accepted.
    new_address: bool,
    asked_router: bool,
    outcome: Option<Outcome>,
}

/// The router's answer, which comes when it comes: its outer address, or
/// none; and whether this machine has a stable global IPv6 address.
#[derive(Debug)]
struct Outer {
    outer: Option<Ipv4Addr>,
    has_v6: bool,
}

/// The conversations, in the order the network lists them.
const FLOWS: [&str; 4] = ["connect", "settings", "update", "forget"];
/// Those it lists while the secret is missing ([`Lack`]), or the settings
/// cannot be read: "Set up" gives them again, "Forget" removes them.
const WHILE_MISSING: [&str; 2] = ["connect", "forget"];
/// The line while the settings' file cannot be read: never a word of what it
/// holds, which the module's log does not quote either.
const UNREADABLE_SETTINGS: &str =
    "The saved settings cannot be read; the module's log says why. “Set up” sets it up again.";

/// Where Back leads from a conversation's error step. None of them sends or
/// saves anything by itself: a `{}` that was on its way while the error
/// went out as `setup.updated` (the UI's "Ask again" on the progress step
/// before it) is read as Back (module protocol, "Steps").
#[derive(Debug, Clone)]
enum Back {
    /// `connect`'s provider form, the step the error came from, with the
    /// address template given in this conversation; [`Module::fail`] gives
    /// it the error's text.
    Form(Provider, Option<String>, Box<Step>),
    /// The conversation begun again from its first step, which only shows
    /// a step (`settings`, `forget`): one refused at its start is refused
    /// again while the cause holds.
    Again(&'static str),
    /// `update`, whose only step is the update itself: the error again.
    /// "Start again" begins a new update.
    Stay,
}

/// A set-up conversation's place.
#[derive(Debug, Clone)]
enum Flow {
    /// `connect`: the provider is chosen.
    Choose,
    /// `connect`: the provider's form; an address template given in this
    /// conversation, whole, for the `***` of the next try (kept in memory
    /// only).
    Form(Provider, Option<String>),
    Settings,
    Forget,
    /// Waiting for the round's result: where Back leads from its error,
    /// and the progress step it showed, which is the answer to any answer
    /// until the result comes (module protocol, "Steps").
    Waiting(Back, Box<Step>),
    /// Ended with an error: where Back leads, and the error step, which is
    /// the answer to any answer but `{}`.
    Failed(Back, Box<Step>),
    /// Ended done: any answer is this step again.
    Finished(Box<Step>),
}

struct Module {
    dir: PathBuf,
    notifier: Notifier,
    endpoints: Endpoints,
    router: Option<Router>,
    settings: Option<Settings>,
    secret: Option<Secret>,
    /// The secret's file is there but cannot be read: the secret counts as
    /// missing, and "Set up" writes a new one in its place.
    unreadable: bool,
    kept: Kept,
    /// The settings' file is there but cannot be read: nothing is checked
    /// or sent, "Set up" writes new settings in its place (its form starts
    /// empty, as with nothing set up) and "Forget" removes it.
    unreadable_settings: bool,
    /// The one timer: the next check.
    next: Option<Instant>,
    failures: usize,
    problem: Option<String>,
    verdict: Option<String>,
    has_v6: bool,
    last_v4: Option<Ipv4Addr>,
    round: Option<JoinHandle<()>>,
    /// The router's question, apart from the rounds: an update never waits
    /// for it. One at a time.
    asking: Option<JoinHandle<()>>,
    outer_tx: mpsc::Sender<Outer>,
    outer_rx: mpsc::Receiver<Outer>,
    /// The number of the round last started.
    round_id: u64,
    again: Option<Ask>,
    /// What the timer starts: a check, or the first update of settings
    /// saved while the provider's pause ran.
    due: Ask,
    /// This machine's clock is not set yet.
    clock_wait: bool,
    done_tx: mpsc::Sender<Done>,
    done_rx: mpsc::Receiver<Done>,
    flows: HashMap<String, Flow>,
    /// The conversations waiting for a round, each with the round's number.
    waiting: Vec<(String, u64)>,
    /// Counts the settings set up and forgotten: a round started under
    /// others has nothing to say of these.
    era: u64,
}

/// A time of day, "00:42 UTC". The module does not know the home's time
/// zone (no part of the module protocol names it), so its times are UTC's;
/// a no-break space keeps "UTC" with its time on a narrow screen.
fn when(ms: i64) -> String {
    let c = Civil::from_ms(ms, 0);
    format!("{:02}:{:02}\u{a0}UTC", c.hour, c.minute)
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// A day and a time, "25 Nov, 00:42 UTC", with the year when it is not
/// the year of `now` ("25 Nov 2025, 00:42 UTC"); no-break spaces inside
/// the date and the time, so that a line breaks only between them.
fn day_and_time(ms: i64, now: i64) -> String {
    let c = Civil::from_ms(ms, 0);
    let month = MONTHS
        .get(c.month.saturating_sub(1) as usize)
        .copied()
        .unwrap_or("");
    let year = if c.year == Civil::from_ms(now, 0).year {
        String::new()
    } else {
        format!("\u{a0}{}", c.year)
    };
    format!("{}\u{a0}{month}{year}, {}", c.day, when(ms))
}

/// The provider as a sentence names it: its own name, a dyndns2 service's
/// server, or "the service" of an address template.
fn told(s: &Settings) -> String {
    match s.provider {
        Provider::Dyndns2 => s.server.clone(),
        Provider::Template => "the service".into(),
        p => p.title().into(),
    }
}

/// What "Set up" takes anew after a refusal: what the provider's form asks
/// for and the provider checks. An address template's name is only what
/// the state shows, and is not sent. "Settings" holds none of it.
fn set_up_takes(p: Option<Provider>) -> String {
    let what = match p {
        Some(Provider::Template) => "a new update address",
        Some(Provider::Dyndns2) => "a new server, user name, password or host name",
        Some(p) if p.has_user() => "a new user name, password or host name",
        _ => "a new token or name",
    };
    format!("“Set up” takes {what}")
}

/// The ways on after a refusal of any kind (a token, a name, an account, a
/// template's third refusal in a row): "Set up" takes anew what the
/// provider's form asks for ([`set_up_takes`]), and "Update now" tries once
/// more, as after it was mended at the provider.
fn ways_on(p: Option<Provider>) -> String {
    format!("{}, and “Update now” tries once more", set_up_takes(p))
}

/// An update that did not go, as each conversation that waited for it says
/// it ([`NotDone::said`]).
#[derive(Debug, Clone)]
struct NotDone {
    /// What happened, without its last full stop.
    why: String,
    then: Then,
}

/// What follows an update that did not go.
#[derive(Debug, Clone)]
enum Then {
    /// It tries by itself again, as the words say: "it tries again at …",
    /// "the next try at …".
    Later(String),
    /// A refusal of this provider: nothing more is sent until the person
    /// acts.
    Held(Option<Provider>),
    /// It is sent once it can be (the clock not set, no round started).
    Waits,
    /// The settings it was for were replaced while it ran.
    Replaced,
}

impl NotDone {
    fn new(why: impl Into<String>, then: Then) -> Self {
        Self {
            why: why.into(),
            then,
        }
    }

    /// The text of the conversation that waited: the first update of
    /// "Set up" saved the settings and says so; "Update now" saved nothing,
    /// and the one way it names to try once more is the dialog's "Start
    /// again", since its Back sends nothing ([`Back::Stay`]).
    fn said(&self, update_now: bool) -> String {
        let why = &self.why;
        match (&self.then, update_now) {
            (Then::Held(p), false) => format!("{why}. The settings are saved. {HELD}: {}.", ways_on(*p)),
            (Then::Held(p), true) => {
                format!(
                    "{why}. {HELD}: {}, and “Start again” tries once more.",
                    set_up_takes(*p)
                )
            }
            (Then::Later(l), false) => format!("{why}. The settings are saved; {l}."),
            (Then::Later(l), true) => format!("{why}; {l}. “Start again” tries again."),
            (Then::Waits, false) => format!("{why}. The settings are saved."),
            (Then::Replaced, false) => format!("{why}."),
            (Then::Waits | Then::Replaced, true) => format!("{why}. “Start again” tries again."),
        }
    }
}

/// Whether a conversation's error is that of "Update now".
fn is_update_now(back: &Back) -> bool {
    matches!(back, Back::Stay)
}

/// Why the secret kept on this machine is not used with the settings: it
/// counts as missing, is never sent, and the module offers "Set up" and
/// "Forget" alone until it is given again.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Lack {
    /// None is kept: a restore from another machine brings no `private/`.
    Absent,
    /// One is kept without the record of what it was given for, or with a
    /// record without format 1 ([`store::SECRET_FORMAT`]): made by hand, for
    /// example, or incomplete.
    Unrecorded,
    /// One is kept for another provider or host: what it was given for, as
    /// the line says it.
    Elsewhere(String),
    /// One is kept for the same provider and host, given with another user
    /// name or for another name: which of them differ, as the line says
    /// it, never what they are.
    Other(Vec<Differs>),
}

/// A part of the settings a secret was given with that differs from the
/// settings now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Differs {
    User,
    Name,
}

/// The parts that differ in words: "another user name", "another name"
/// ("another zone or record" for Cloudflare, whose name names both),
/// joined by "and".
fn differ_words(p: Provider, parts: &[Differs]) -> String {
    parts
        .iter()
        .map(|d| match (d, p) {
            (Differs::User, _) => "another user name",
            (Differs::Name, Provider::Cloudflare) => "another zone or record",
            (Differs::Name, _) => "another name",
        })
        .collect::<Vec<_>>()
        .join(" and ")
}

/// Whether secret `x` may be used with settings `s`: given for the same
/// provider, sent to the host the settings send to, given with the same
/// user name (where the provider has one) and for the same name, and
/// recorded so ([`store::SECRET_FORMAT`]).
fn lack(ep: &Endpoints, s: &Settings, x: Option<&Secret>) -> Option<Lack> {
    let held = |x: &Secret, p: Provider| match p {
        Provider::Template => !x.template.is_empty(),
        _ => !x.secret.is_empty(),
    };
    let Some(x) = x else {
        return Some(Lack::Absent);
    };
    let recorded = !x.host.is_empty() && x.format == store::SECRET_FORMAT;
    let Some(given) = x.provider.filter(|_| recorded) else {
        let any = !x.secret.is_empty() || !x.template.is_empty();
        return Some(if any { Lack::Unrecorded } else { Lack::Absent });
    };
    if given != s.provider {
        return Some(Lack::Elsewhere(match given {
            Provider::Dyndns2 => x.host.clone(),
            Provider::Template => "an address template".into(),
            p => p.title().into(),
        }));
    }
    if !held(x, s.provider) {
        return Some(Lack::Absent);
    }
    if provider::destination(ep, s, &x.template).as_deref() != Some(x.host.as_str()) {
        return Some(Lack::Elsewhere(x.host.clone()));
    }
    // A provider without a user name has none in either.
    let mut differs = Vec::new();
    if x.user != s.user {
        differs.push(Differs::User);
    }
    if x.name != s.name {
        differs.push(Differs::Name);
    }
    (!differs.is_empty()).then_some(Lack::Other(differs))
}

/// The pause after the `n`th failure in a row (from 0).
fn retry_ms(n: usize) -> i64 {
    RETRY_MIN[n.min(RETRY_MIN.len() - 1)] * MINUTE
}

/// The instant `ms` (since 1970) stands for.
fn instant_at(ms: i64) -> Instant {
    Instant::now() + Duration::from_millis((ms - now_ms()).max(0) as u64)
}

/// Whether this machine's clock is set.
fn clock_set(now: i64) -> bool {
    now >= CLOCK_SET_MS
}

/// A pause read back is no longer than it was asked for from now: a clock
/// that was wrong when it was saved, or is now, makes no pause of years.
fn clamp_pause(kept: &mut Kept, now: i64) {
    if let Some(u) = kept.paused_until {
        let most = kept.pause_ms.unwrap_or(BUSY_MAX_MS).clamp(0, BUSY_MAX_MS);
        kept.paused_until = Some(u.min(now + most));
    }
}

impl Module {
    fn new(dir: PathBuf, notifier: Notifier, endpoints: Endpoints, router: Option<Router>) -> Module {
        let mut unreadable_settings = false;
        let settings = store::load_settings(&dir)
            .and_then(|s| match s.as_ref().and_then(|s| unfit(&endpoints, s)) {
                Some(part) => Err(format!(
                    "{} cannot be read (it is not what this module writes: {part})",
                    store::SETTINGS
                )),
                None => Ok(s),
            })
            .unwrap_or_else(|e| {
                tracing::warn!("{e}: nothing is checked or sent until Set up sets it up again");
                unreadable_settings = true;
                None
            });
        // A secret that cannot be read is one this machine does not have:
        // "Set up" gives it again, "Forget" removes it.
        let mut unreadable = false;
        let secret = store::load_secret(&dir).unwrap_or_else(|e| {
            tracing::warn!("{e}: the secret counts as missing until Set up gives it again");
            unreadable = true;
            None
        });
        let (done_tx, done_rx) = mpsc::channel(4);
        let (outer_tx, outer_rx) = mpsc::channel(2);
        Module {
            kept: store::load_kept(&dir),
            dir,
            notifier,
            endpoints,
            router,
            settings,
            secret,
            unreadable,
            unreadable_settings,
            next: None,
            failures: 0,
            problem: None,
            verdict: None,
            has_v6: false,
            last_v4: None,
            round: None,
            asking: None,
            outer_tx,
            outer_rx,
            round_id: 0,
            again: None,
            due: Ask::Check,
            clock_wait: false,
            done_tx,
            done_rx,
            flows: HashMap::new(),
            waiting: Vec::new(),
            era: 0,
        }
    }

    /// The secret, when it may be used with the settings ([`lack`]): the
    /// only way one reaches a round or a form.
    fn usable(&self) -> Option<&Secret> {
        let s = self.settings.as_ref()?;
        let x = self.secret.as_ref()?;
        lack(&self.endpoints, s, Some(x)).is_none().then_some(x)
    }

    /// What this machine misses to send an update: the secret, after a
    /// restore from another machine (its `private/` is in no backup, and
    /// this machine's own was given for other settings), without its last
    /// full stop. Never the secret itself.
    fn missing(&self) -> Option<String> {
        let s = self.settings.as_ref()?;
        let why = lack(&self.endpoints, s, self.secret.as_ref())?;
        let (word, name) = (s.provider.secret_word(), &s.name);
        Some(match why {
            Lack::Absent if self.unreadable => format!(
                "The {word} for {name} is not on this machine: the file that holds it cannot be read (the module's log says why), so it is sent nowhere. “Set up” gives it again"
            ),
            Lack::Absent => {
                format!(
                    "The {word} for {name} is not on this machine (a backup keeps no secrets): “Set up” gives it again"
                )
            }
            Lack::Unrecorded => format!(
                "The {word} for {name} is not on this machine: the one here does not say which settings it was given for, so it is sent nowhere. “Set up” gives it again"
            ),
            Lack::Elsewhere(other) => format!(
                "The {word} for {name} is not on this machine: the one here was given for {other} and is sent nowhere else. “Set up” gives it again"
            ),
            Lack::Other(parts) => format!(
                "The {word} for {name} is not on this machine: the one here was given for {} at {}, so it is sent nowhere. “Set up” gives it again",
                differ_words(s.provider, &parts),
                told(s)
            ),
        })
    }

    fn ready(&self) -> bool {
        self.settings.is_some() && self.missing().is_none() && !self.unreadable_settings
    }

    fn start(&mut self) {
        if self.ready() {
            let now = now_ms();
            clamp_pause(&mut self.kept, now);
            match (&self.kept.refused, self.kept.paused_until) {
                (Some(_), _) => {
                    tracing::info!("the provider refused before: no update until the person acts")
                }
                (None, Some(until)) if until > now => {
                    tracing::info!("the provider asked for a pause until {}", when(until));
                    self.next = Some(instant_at(until));
                }
                _ => self.begin(Ask::Check, true),
            }
        }
        self.report();
    }

    /// The state line: whole sentences, each ending with a full stop.
    fn line(&self) -> (NetworkState, String) {
        let now = now_ms();
        let Some(s) = &self.settings else {
            if self.unreadable_settings {
                return (NetworkState::Failed, UNREADABLE_SETTINGS.into());
            }
            return (
                NetworkState::Stopped,
                "Not set up. “Set up” keeps a name pointing at this home.".into(),
            );
        };
        if let Some(m) = self.missing() {
            return (NetworkState::Failed, format!("{m}."));
        }
        if self.clock_wait {
            return (
                NetworkState::Starting,
                format!(
                    "Waiting for this machine's clock to be set before {} is checked.",
                    s.name
                ),
            );
        }
        let mut line = if let Some(why) = &self.kept.refused {
            (
                NetworkState::Failed,
                format!(
                    "The provider refused the update: {why}. {HELD}: {}",
                    ways_on(Some(s.provider))
                ),
            )
        } else if let Some(until) = self.kept.paused_until.filter(|u| *u > now) {
            (
                NetworkState::Failed,
                format!(
                    "{}; the next try at {}",
                    self.kept
                        .pause_why
                        .clone()
                        .unwrap_or_else(|| "The provider asked for a pause".into()),
                    when(until)
                ),
            )
        } else if let Some(p) = &self.problem {
            (NetworkState::Failed, p.clone())
        } else if let (Some(v4), Some(at)) = (self.kept.v4, self.kept.at) {
            let v6 = self.kept.v6.map(|a| format!(" and {a}")).unwrap_or_default();
            (
                NetworkState::Running,
                format!("{} points to {v4}{v6}, updated {}", s.name, day_and_time(at, now)),
            )
        } else {
            (
                NetworkState::Starting,
                format!("Checking the address for {}", s.name),
            )
        };
        if s.ipv6 && !address::STABLE_V6_KNOWN {
            line.1
                .push_str("; IPv6 is published only on Linux: on this system no IPv6 address is sent");
        } else if s.ipv6 && !self.has_v6 && self.last_v4.is_some() {
            line.1
                .push_str("; this machine has no stable global IPv6 address to publish");
        }
        line.1.push('.');
        if let Some(v) = &self.verdict {
            line.1.push(' ');
            line.1.push_str(v);
        }
        line
    }

    fn report(&self) {
        let (state, line) = self.line();
        // While the secret is missing, or the settings cannot be read, only
        // "Set up" mends it: "Settings" and "Update now" cannot, and are not
        // offered.
        let flows: &[&str] = if self.unreadable_settings {
            &WHILE_MISSING
        } else if self.settings.is_none() {
            &FLOWS[..1]
        } else if self.missing().is_some() {
            &WHILE_MISSING
        } else {
            &FLOWS
        };
        let net = Network::new(NETWORK, state).detail(line).setup(flows);
        let health = match state {
            NetworkState::Failed => Health::new(HealthState::Degraded),
            _ => Health::ok(),
        };
        self.notifier.health(health.network(net));
    }

    fn save_kept(&self) {
        if let Err(e) = store::save_kept(&self.dir, &self.kept) {
            tracing::warn!("writing {} failed: {e}", store::STATE);
        }
    }

    /// Starts a round, or asks for one after the round that runs.
    fn begin(&mut self, ask: Ask, ask_router: bool) {
        if self.round.is_some() {
            self.again = Some(match (self.again, ask) {
                (Some(Ask::Force), _) | (_, Ask::Force) => Ask::Force,
                _ => Ask::Check,
            });
            return;
        }
        // Only a secret that may be used with the settings goes into a round.
        let (Some(settings), Some(secret)) = (self.settings.clone(), self.usable().cloned()) else {
            return;
        };
        if !self.ready() {
            return;
        }
        if !clock_set(now_ms()) {
            if !self.clock_wait {
                tracing::info!("this machine's clock is not set: waiting for it");
            }
            self.clock_wait = true;
            if ask == Ask::Force {
                self.due = Ask::Force;
            }
            self.next = Some(Instant::now() + CLOCK_WAIT);
            self.report();
            return;
        }
        if self.clock_wait {
            self.clock_wait = false;
            self.report();
        }
        self.next = None;
        self.due = Ask::Check;
        self.round_id += 1;
        if ask_router {
            self.ask_router();
        }
        let job = Job {
            id: self.round_id,
            ask,
            era: self.era,
            settings,
            secret,
            kept: self.kept.clone(),
            endpoints: self.endpoints.clone(),
            asked_router: ask_router,
        };
        let tx = self.done_tx.clone();
        self.round = Some(tokio::spawn(async move {
            let d = round(job).await;
            let _ = tx.send(d).await;
        }));
    }

    /// Asks the router for its outer address, beside the rounds: the
    /// provider is told as soon as the echo service's address is known, and
    /// the verdict changes the state line when the router answers. Nothing
    /// new while a question runs.
    fn ask_router(&mut self) {
        if self.asking.is_some() {
            return;
        }
        let router = self.router;
        let tx = self.outer_tx.clone();
        self.asking = Some(tokio::spawn(async move {
            let router = router.unwrap_or_else(Router::here);
            let outer = router.outer().await;
            let has_v6 = address::own_v6().is_some();
            let _ = tx.send(Outer { outer, has_v6 }).await;
        }));
    }

    /// The router answered: its verdict, a line for the person that never
    /// stops the updates.
    fn router_answered(&mut self, o: Outer) {
        self.asking = None;
        let Some(s) = &self.settings else { return };
        match o.outer {
            Some(ip) => tracing::info!("the router's outer address is {ip}"),
            None => tracing::info!("the router did not say its outer address"),
        }
        let verdict = address::verdict(o.outer, o.has_v6, s.ipv6);
        if verdict != self.verdict {
            self.verdict = verdict;
            self.report();
        }
    }

    async fn run(&mut self, mut requests: mpsc::Receiver<Asked>) {
        loop {
            let next = self.next;
            tokio::select! {
                r = requests.recv() => match r {
                    Some(r) => if self.handle(r) { break },
                    None => break,
                },
                Some(d) = self.done_rx.recv() => self.finished(d),
                Some(o) = self.outer_rx.recv() => self.router_answered(o),
                _ = async { match next { Some(t) => tokio::time::sleep_until(t).await, None => std::future::pending().await } } => {
                    self.next = None;
                    let due = self.due;
                    self.begin(due, due == Ask::Force);
                }
            }
        }
        for t in [self.round.take(), self.asking.take()].into_iter().flatten() {
            t.abort();
        }
        tracing::info!("stopped");
    }

    /// When the next check is due after a round that sent nothing or was
    /// accepted: the interval, or the 25 days' refresh if sooner.
    fn next_check(&self, now: i64) -> Instant {
        let every = self
            .settings
            .as_ref()
            .map_or(store::CHECK_DEFAULT, |s| s.check_minutes) as i64
            * MINUTE;
        let refresh = self.kept.at.map_or(i64::MAX, |at| at + REFRESH_MS);
        instant_at((now + every).min(refresh.max(now + MINUTE)))
    }

    /// Conversation `flow` waits for a round's result, showing the progress
    /// step `step`: one is started, or it ends now with an error that says
    /// why none starts.
    fn wait_for_round(&mut self, flow: &str, ask: Ask, back: Back, step: Step) -> SetupStep {
        let running = self.round.is_some();
        self.flows.insert(
            flow.to_owned(),
            Flow::Waiting(back.clone(), Box::new(step.clone())),
        );
        self.begin(ask, true);
        if self.round.is_none() {
            let why = if self.clock_wait {
                "This machine's clock is not set yet: the update is sent when it is"
            } else {
                "The update cannot be sent now"
            };
            let text = NotDone::new(why, Then::Waits).said(is_update_now(&back));
            return self.fail(flow.to_owned(), back, "Not updated", &text);
        }
        // A round that runs has nothing to say of this: the next one has.
        let id = if running { self.round_id + 1 } else { self.round_id };
        self.waiting.push((flow.to_owned(), id));
        SetupStep::new(flow.to_owned(), step)
    }

    /// Ends conversation `id` with an error; Back leads to `back`. A form
    /// that Back leads to carries the error's text in place of its own, so
    /// that it says why it came back, also to a person who never saw the
    /// error: one whose "Ask again" crossed it.
    fn fail(&mut self, id: String, back: Back, title: &str, text: &str) -> SetupStep {
        let back = match back {
            Back::Form(pr, typed, mut form) => {
                form.text = Some(text.to_owned());
                Back::Form(pr, typed, form)
            }
            b => b,
        };
        let step = Step::error(title, Some(text.to_owned()));
        self.flows
            .insert(id.clone(), Flow::Failed(back, Box::new(step.clone())));
        SetupStep::new(id, step)
    }

    /// Ends conversation `id` done: any answer to it is this step again.
    fn finish(&mut self, id: String, step: Step) -> SetupStep {
        self.flows
            .insert(id.clone(), Flow::Finished(Box::new(step.clone())));
        SetupStep::new(id, step)
    }

    /// Answers the conversations waiting for round `id` or one before.
    fn answer(&mut self, id: u64, result: &Result<String, NotDone>) {
        let (now, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.waiting)
            .into_iter()
            .partition(|(_, r)| *r <= id);
        self.waiting = later;
        for (f, _) in now {
            let back = match self.flows.get(&f) {
                Some(Flow::Waiting(b, _)) => b.clone(),
                _ => continue,
            };
            let step = match result {
                Ok(t) => self.finish(f, Step::done("Updated", Some(t.clone()))),
                Err(n) => {
                    let t = n.said(is_update_now(&back));
                    self.fail(f, back, "Not updated", &t)
                }
            };
            self.notifier.setup_updated(step);
        }
    }

    fn finished(&mut self, d: Done) {
        self.round = None;
        if d.era != self.era {
            // Started under settings that were replaced or forgotten: its
            // conversations wait for the round that follows.
            match self.again.take() {
                Some(ask) => {
                    let next = self.round_id + 1;
                    for w in self.waiting.iter_mut().filter(|w| w.1 <= d.id) {
                        w.1 = next;
                    }
                    self.begin(ask, true);
                }
                None => self.answer(
                    d.id,
                    &Err(NotDone::new(
                        "The settings changed while it updated",
                        Then::Replaced,
                    )),
                ),
            }
            return;
        }
        let now = now_ms();
        let name = self.settings.as_ref().map(|s| s.name.clone()).unwrap_or_default();
        self.has_v6 = d.has_v6;
        // A new address: the router is asked after it, unless it was beside
        // this round. The provider has been told already.
        if d.new_address && !d.asked_router {
            self.ask_router();
        }
        let result: Result<String, NotDone>;
        match d.v4 {
            Err(no) => {
                let pause = retry_ms(self.failures);
                self.failures += 1;
                let at = when(now + pause);
                let (problem, said) = match no {
                    NoAddress::Unreachable(e) => (
                        format!("No connection: {e}; the next try at {at}"),
                        format!("No address service answered: {e}"),
                    ),
                    NoAddress::Wrong(e) => (
                        format!(
                            "The address service did not answer with one public IPv4 address: {e}; the next try at {at}"
                        ),
                        format!(
                            "The address service did not answer with one public IPv4 address: {e}. Nothing was sent"
                        ),
                    ),
                };
                tracing::warn!("no address: {problem}");
                self.problem = Some(problem);
                self.next = Some(instant_at(now + pause));
                result = Err(NotDone::new(said, Then::Later(format!("it tries again at {at}"))));
            }
            Ok(v4) => {
                self.last_v4 = Some(v4);
                self.problem = None;
                match d.outcome {
                    None => {
                        self.failures = 0;
                        self.next = if self.kept.refused.is_some() {
                            None
                        } else if let Some(u) = self.kept.paused_until.filter(|u| *u > now) {
                            Some(instant_at(u))
                        } else {
                            Some(self.next_check(now))
                        };
                        tracing::debug!("{v4} is what the provider has: nothing sent");
                        result = Ok(format!("{name} points to {v4} already: nothing was sent."));
                    }
                    Some(o) => result = self.outcome(o, v4, d.v6, now),
                }
            }
        }
        self.report();
        // The conversations of this round; one that asked while it ran
        // waits for the next.
        self.answer(d.id, &result);
        if let Some(ask) = self.again.take() {
            self.begin(ask, true);
        }
    }

    /// What the provider's answer leads to; the text for a waiting
    /// conversation.
    fn outcome(
        &mut self,
        o: Outcome,
        v4: Ipv4Addr,
        v6: Option<Ipv6Addr>,
        now: i64,
    ) -> Result<String, NotDone> {
        let name = self.settings.as_ref().map(|s| s.name.clone()).unwrap_or_default();
        let provider = self.settings.as_ref().map(|s| s.provider);
        let r = match o {
            Outcome::Accepted => {
                self.kept.v4 = Some(v4);
                self.kept.v6 = v6;
                self.kept.at = Some(now);
                self.kept.refused = None;
                self.kept.paused_until = None;
                self.kept.pause_why = None;
                self.kept.pause_ms = None;
                self.kept.template_refusals = 0;
                self.failures = 0;
                self.next = Some(self.next_check(now));
                let six = v6.map(|a| format!(" and {a}")).unwrap_or_default();
                tracing::info!("the provider accepted {v4}{six}");
                Ok(format!("{name} points to {v4}{six}."))
            }
            Outcome::Refused(why) => {
                tracing::warn!("refused: {why}");
                self.kept.refused = Some(why.clone());
                self.kept.template_refusals = 0;
                self.next = None;
                Err(NotDone::new(why, Then::Held(provider)))
            }
            Outcome::Trouble(why) => self.pause(why, TROUBLE_PAUSE_MS, now),
            Outcome::Busy(wait, why) => {
                let ms = wait.unwrap_or(BUSY_DEFAULT_MS).clamp(BUSY_MIN_MS, BUSY_MAX_MS);
                self.pause(why, ms, now)
            }
            Outcome::Unreachable(e) => {
                let pause = retry_ms(self.failures);
                self.failures += 1;
                self.problem = Some(format!(
                    "No connection to the provider: {e}; the next try at {}",
                    when(now + pause)
                ));
                tracing::warn!("no connection to the provider: {e}");
                self.next = Some(instant_at(now + pause));
                Err(NotDone::new(
                    format!("No connection to the provider: {e}"),
                    Then::Later(format!("it tries again at {}", when(now + pause))),
                ))
            }
            Outcome::TemplateRefused(why) => {
                self.kept.template_refusals += 1;
                tracing::warn!(
                    "the service refused ({} in a row): {why}",
                    self.kept.template_refusals
                );
                if self.kept.template_refusals >= TEMPLATE_REFUSALS {
                    let why = format!("{why} ({TEMPLATE_REFUSALS} times in a row)");
                    self.kept.refused = Some(why.clone());
                    self.kept.template_refusals = 0;
                    self.next = None;
                    Err(NotDone::new(why, Then::Held(provider)))
                } else {
                    let pause = retry_ms(self.failures);
                    self.failures += 1;
                    self.problem = Some(format!(
                        "The service refused the update: {why}; the next try at {}",
                        when(now + pause)
                    ));
                    self.next = Some(instant_at(now + pause));
                    Err(NotDone::new(
                        format!("The service refused the update: {why}"),
                        Then::Later(format!("it tries again at {}", when(now + pause))),
                    ))
                }
            }
        };
        self.save_kept();
        r
    }

    fn pause(&mut self, why: String, ms: i64, now: i64) -> Result<String, NotDone> {
        let until = now + ms;
        tracing::warn!("{why}; paused until {}", when(until));
        self.kept.paused_until = Some(until);
        self.kept.pause_ms = Some(ms);
        self.kept.pause_why = Some(why.clone());
        self.next = Some(instant_at(until));
        Err(NotDone::new(
            why,
            Then::Later(format!("the next try at {}", when(until))),
        ))
    }

    fn handle(&mut self, req: Asked) -> bool {
        match req {
            Asked::SetupStart { params, reply } => {
                let _ = reply.send(self.setup_start(params));
            }
            Asked::SetupStep { params, reply } => {
                let _ = reply.send(Ok(self.setup_step(params)));
            }
            Asked::Command { reply, .. } => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "Dynamic DNS has no devices",
                )));
            }
            Asked::Backup { folder, reply } => {
                let r = homesm_modkit::copy_for_backup(&self.dir, &folder)
                    .map_err(|e| RpcError::new(code::INTERNAL, format!("backup failed: {e}")));
                let _ = reply.send(r);
            }
            Asked::Shutdown { reason } => {
                tracing::info!("shutting down ({reason:?})");
                return true;
            }
            other => other.refuse(),
        }
        false
    }

    /// A new conversation's id, with room for it: conversations that ended
    /// make room first, then all those that wait for no round; one that
    /// waits for a round goes only when all wait, the one that has waited
    /// longest first, and its result then never comes.
    fn new_id(&mut self) -> String {
        if self.flows.len() >= MAX_FLOWS {
            self.flows
                .retain(|_, f| !matches!(f, Flow::Failed(..) | Flow::Finished(_)));
        }
        if self.flows.len() >= MAX_FLOWS {
            self.flows.retain(|_, f| matches!(f, Flow::Waiting(..)));
        }
        while self.flows.len() >= MAX_FLOWS && !self.waiting.is_empty() {
            let (oldest, _) = self.waiting.remove(0);
            self.flows.remove(&oldest);
        }
        if self.flows.len() >= MAX_FLOWS {
            self.flows.clear();
        }
        format!("f_{}", homesm_base::ids::random(10))
    }

    fn setup_start(&mut self, p: SetupStartParams) -> Result<SetupStep, RpcError> {
        let Some(name) = FLOWS.into_iter().find(|f| *f == p.flow) else {
            return Err(RpcError::new(
                code::INVALID_PARAMS,
                format!("no set-up flow {}: {}", p.flow, FLOWS.join(", ")),
            ));
        };
        let id = self.new_id();
        Ok(self.open(name, id))
    }

    /// Begins conversation `name` as `id`: when it is started, and again
    /// when Back leads to its beginning. One refused at its start ends with
    /// an error whose Back begins it again, but for `update`, whose Back is
    /// its error again ([`Back::Stay`]).
    fn open(&mut self, name: &'static str, id: String) -> SetupStep {
        let again = if name == "update" {
            Back::Stay
        } else {
            Back::Again(name)
        };
        // Settings that cannot be read: "Set up" replaces them and "Forget"
        // removes them; the other two cannot mend them (not offered then,
        // [`Module::report`]; asked all the same, they say what does).
        if self.unreadable_settings && (name == "settings" || name == "update") {
            let title = if name == "update" {
                "Not updated"
            } else {
                "The settings cannot be read"
            };
            return self.fail(id, again, title, UNREADABLE_SETTINGS);
        }
        match name {
            "connect" => {
                self.flows.insert(id.clone(), Flow::Choose);
                SetupStep::new(id, choose())
            }
            "settings" => match &self.settings {
                None => self.fail(id, again, "Not set up", "Set up a name first."),
                // Not offered then ([`Module::report`]); asked all the same
                // (a page drawn before), it says what mends it.
                Some(s) if self.missing().is_some() => {
                    let title = format!("The {} is missing", s.provider.secret_word());
                    let text = format!("{}.", self.missing().unwrap_or_default());
                    self.fail(id, again, &title, &text)
                }
                Some(s) => {
                    let step = settings_form(s, None);
                    self.flows.insert(id.clone(), Flow::Settings);
                    SetupStep::new(id, step)
                }
            },
            "update" => self.update_now(id),
            _ => {
                if self.settings.is_none() && !self.unreadable_settings {
                    return self.fail(id, again, "Nothing to forget", "No name is set up.");
                }
                self.flows.insert(id.clone(), Flow::Forget);
                // The safe choice first.
                SetupStep::new(
                    id,
                    Step::choice(
                        "Forget the name?",
                        Some("Its settings and its token or password are deleted from this machine, and the name is no longer kept up to date. The name itself stays at the provider as it is.".into()),
                        vec![Choice::new("keep", "Keep it"), Choice::new("forget", "Forget it")],
                    ),
                )
            }
        }
    }

    /// "Update now": the provider is told the address now. Its only step is
    /// the update itself, so Back from its error is that error again, and
    /// "Start again" tries once more.
    fn update_now(&mut self, id: String) -> SetupStep {
        let again = Back::Stay;
        let Some(s) = &self.settings else {
            return self.fail(id, again, "Not set up", "Set up a name first.");
        };
        let text = format!("Telling {} where {} points.", told(s), s.name);
        if let Some(m) = self.missing() {
            return self.fail(id, again, "Not updated", &format!("{m}."));
        }
        let now = now_ms();
        if let Some(until) = self.kept.paused_until.filter(|u| *u > now) {
            let why = self
                .kept
                .pause_why
                .clone()
                .unwrap_or_else(|| "The provider asked for a pause".into());
            let said = format!("{why}: the next try is at {}.", when(until));
            return self.fail(id, again, "Not now", &said);
        }
        self.kept.refused = None;
        self.kept.template_refusals = 0;
        self.save_kept();
        let step = self.wait_for_round(&id, Ask::Force, again, Step::waiting("Updating", Some(text)));
        self.report();
        step
    }

    /// An answer, read as an answer to the step the module last sent in its
    /// conversation ([`Flow`]): fields are a form's only while that step is
    /// the form, an answer to a progress or done step is that step again,
    /// and one to an error step is Back when it is `{}`, else the error
    /// again. Back sends and saves nothing, since a `{}` may have been sent
    /// to the progress step before the error.
    fn setup_step(&mut self, p: SetupStepParams) -> SetupStep {
        let id = p.flow_id.clone();
        let Some(flow) = self.flows.get(&id).cloned() else {
            return SetupStep::new(
                id,
                Step::error("This conversation has ended", Some("Start it again.".into())),
            );
        };
        let input = p.input;
        match flow {
            Flow::Choose => match input
                .get("choice")
                .and_then(Value::as_str)
                .and_then(Provider::from_id)
            {
                Some(pr) => {
                    self.flows.insert(id.clone(), Flow::Form(pr, None));
                    SetupStep::new(id, self.provider_form(pr, None, None))
                }
                None => SetupStep::new(id, choose()),
            },
            Flow::Form(pr, typed) => {
                if input.is_empty() {
                    self.flows.insert(id.clone(), Flow::Choose);
                    return SetupStep::new(id, choose());
                }
                let full = if pr == Provider::Template {
                    match self.full_template(&input, typed.as_deref()) {
                        Ok(f) => Some(f),
                        Err(why) => {
                            return SetupStep::new(id, self.provider_form(pr, Some(&input), Some(why)));
                        }
                    }
                } else {
                    None
                };
                self.flows.insert(id.clone(), Flow::Form(pr, full.clone()));
                match self.read_connect(pr, &input, full.clone()) {
                    Err(why) => SetupStep::new(id, self.provider_form(pr, Some(&input), Some(why))),
                    Ok((s, secret)) => {
                        let back = Back::Form(pr, full, Box::new(self.provider_form(pr, Some(&input), None)));
                        if let Err(e) = self.keep(s, secret) {
                            return SetupStep::new(
                                id,
                                self.provider_form(
                                    pr,
                                    Some(&input),
                                    Some(format!("The settings cannot be saved: {e}.")),
                                ),
                            );
                        }
                        let name = self.settings.as_ref().map(|s| s.name.clone()).unwrap_or_default();
                        let now = now_ms();
                        // The provider asked for a pause that runs still:
                        // the first update goes when it ends.
                        if let Some(until) = self.kept.paused_until.filter(|u| *u > now) {
                            self.due = Ask::Force;
                            self.next = Some(instant_at(until));
                            self.report();
                            let why = self
                                .kept
                                .pause_why
                                .clone()
                                .unwrap_or_else(|| "The provider asked for a pause".into());
                            let text =
                                format!("{why}: the first update for {name} is sent at {}.", when(until));
                            return self.finish(id, Step::done("Saved", Some(text)));
                        }
                        let teller = self.settings.as_ref().map(told).unwrap_or_default();
                        let first = Step::waiting(
                            "The first update",
                            Some(format!("Saved. Telling {teller} where {name} points.")),
                        );
                        let step = self.wait_for_round(&id, Ask::Force, back, first);
                        self.report();
                        step
                    }
                }
            }
            Flow::Settings => {
                let Some(old) = self.settings.clone() else {
                    // Forgotten while the form was open.
                    return self.fail(id, Back::Again("settings"), "Not set up", "Set up a name first.");
                };
                match read_settings(&old, &input, &self.endpoints.echo_default) {
                    Err(why) => SetupStep::new(id, settings_form(&old, Some(why))),
                    Ok(s) => {
                        if let Err(e) = store::save_settings(&self.dir, &s) {
                            return SetupStep::new(
                                id,
                                settings_form(&old, Some(format!("The settings cannot be saved: {e}."))),
                            );
                        }
                        // A changed setting lets updates go again after a
                        // refusal; a form saved as it was does not.
                        let changed = s != old;
                        self.settings = Some(s);
                        let still_refused = !changed && self.kept.refused.is_some();
                        if changed {
                            self.kept.refused = None;
                            self.kept.template_refusals = 0;
                            self.save_kept();
                        }
                        let now = now_ms();
                        match self.kept.paused_until.filter(|u| *u > now) {
                            Some(u) => self.next = Some(instant_at(u)),
                            None => self.begin(Ask::Check, true),
                        }
                        self.report();
                        let text = if still_refused {
                            format!(
                                "Nothing changed: the provider's refusal holds. {}.",
                                ways_on(Some(old.provider))
                            )
                        } else {
                            "The settings apply now: the address is checked again.".into()
                        };
                        self.finish(id, Step::done("Saved", Some(text)))
                    }
                }
            }
            Flow::Forget => match input.get("choice").and_then(Value::as_str) {
                Some("forget") => {
                    for t in [self.round.take(), self.asking.take()].into_iter().flatten() {
                        t.abort();
                    }
                    self.again = None;
                    for (f, _) in std::mem::take(&mut self.waiting) {
                        let Some(Flow::Waiting(back, _)) = self.flows.get(&f).cloned() else {
                            continue;
                        };
                        let step =
                            self.fail(f, back, "Forgotten", "The name was forgotten while it updated.");
                        self.notifier.setup_updated(step);
                    }
                    self.era += 1;
                    if let Err(e) = store::forget(&self.dir) {
                        let text = format!("The files cannot be deleted: {e}.");
                        return self.fail(id, Back::Again("forget"), "Not forgotten", &text);
                    }
                    self.settings = None;
                    self.secret = None;
                    self.unreadable = false;
                    self.unreadable_settings = false;
                    self.kept = Kept::default();
                    self.next = None;
                    self.problem = None;
                    self.verdict = None;
                    self.failures = 0;
                    self.last_v4 = None;
                    tracing::info!("forgotten");
                    self.report();
                    let done = Step::done("Forgotten", Some("Nothing of it is kept on this machine.".into()));
                    self.finish(id, done)
                }
                _ => self.finish(id, Step::done("Kept", Some("Nothing was changed.".into()))),
            },
            // A progress step's answer changes nothing: the step again, and
            // the round's result still comes.
            Flow::Waiting(_, step) => SetupStep::new(id, *step),
            // The answer to an error step is `{}`: anything else is the
            // error again, and is neither read as a form nor sent.
            Flow::Failed(_, step) if !input.is_empty() => SetupStep::new(id, *step),
            // Back from an error goes back, to a step that sends and saves
            // nothing by itself: the form it came from, with the error's
            // text; the conversation's beginning; for "Update now", the
            // error again. Never to a success.
            Flow::Failed(Back::Form(pr, typed, form), _) => {
                self.flows.insert(id.clone(), Flow::Form(pr, typed));
                SetupStep::new(id, *form)
            }
            Flow::Failed(Back::Again(name), _) => self.open(name, id),
            Flow::Failed(Back::Stay, step) => SetupStep::new(id, *step),
            Flow::Finished(step) => SetupStep::new(id, *step),
        }
    }

    /// Saves what the connect conversation gave; a new provider or name
    /// starts from nothing the provider accepted.
    fn keep(&mut self, s: Settings, secret: Secret) -> std::io::Result<()> {
        let same = self
            .settings
            .as_ref()
            .is_some_and(|o| o.provider == s.provider && o.name == s.name);
        store::save_secret(&self.dir, &secret)?;
        self.era += 1;
        store::save_settings(&self.dir, &s)?;
        // A pause the provider asked for holds for the same name; a new
        // provider or name (another account) starts from nothing.
        if !same {
            self.kept = Kept::default();
        }
        self.kept.refused = None;
        self.kept.template_refusals = 0;
        self.save_kept();
        self.settings = Some(s);
        self.secret = Some(secret);
        self.unreadable = false;
        self.unreadable_settings = false;
        self.problem = None;
        self.failures = 0;
        tracing::info!(
            "set up: {} at {}",
            self.settings.as_ref().map_or("", |s| s.name.as_str()),
            self.settings.as_ref().map_or("", |s| s.provider.title())
        );
        Ok(())
    }

    /// The saved values of the same provider, to fill a form with; the
    /// secret only when it may be used with them ([`Module::usable`]): one
    /// that counts as missing is never kept by an empty field nor put back
    /// for a `***`.
    fn saved(&self, pr: Provider) -> Option<(&Settings, Option<&Secret>)> {
        self.settings
            .as_ref()
            .filter(|s| s.provider == pr)
            .map(|s| (s, self.usable()))
    }

    fn provider_form(&self, pr: Provider, given: Option<&Map<String, Value>>, error: Option<String>) -> Step {
        let saved = self.saved(pr);
        // An address template is never shown whole: what may be secret in
        // it is `***`, whether it was saved or just given.
        let value = |k: &str| -> String {
            if let Some(v) = given.and_then(|g| g.get(k)).and_then(Value::as_str) {
                return if k == "address" {
                    template::mask(v).0
                } else {
                    v.to_owned()
                };
            }
            match (k, saved) {
                ("name", Some((s, _))) => s.name.clone(),
                ("user", Some((s, _))) => s.user.clone(),
                ("server", Some((s, _))) => s.server.clone(),
                ("address", Some((_, Some(x)))) if !x.template.is_empty() => template::mask(&x.template).0,
                _ => String::new(),
            }
        };
        let has_secret = saved.is_some_and(|(_, x)| x.is_some_and(|x| !x.secret.is_empty()));
        let (name_title, name_text, secret_title, secret_text) = match pr {
            Provider::Duckdns => (
                "Your DuckDNS name",
                "Such as myhome.duckdns.org, or myhome.",
                "Token",
                "The token on your DuckDNS page.",
            ),
            Provider::Cloudflare => (
                "Name",
                "The full name, such as home.example.org, in a zone of your Cloudflare account. A record that is missing is made (not proxied, TTL 60 s).",
                "API token",
                "A token with the rights Zone Read and DNS Edit for the name's zone (My Profile, API Tokens).",
            ),
            Provider::Desec => (
                "Name",
                "Such as myhome.dedyn.io.",
                "Token",
                "A token of your deSEC account (Token Management).",
            ),
            Provider::Noip => (
                "Host name",
                "Such as myhome.ddns.net.",
                "Password",
                "Your No-IP password, or the password of a DDNS key.",
            ),
            Provider::Dynu => (
                "Host name",
                "Such as myhome.dynu.net.",
                "Password",
                "Your Dynu IP update password (Control Panel, My Account).",
            ),
            Provider::Dyndns2 => (
                "Host name",
                "The name the service keeps up to date.",
                "Password",
                "The service's update password.",
            ),
            Provider::Template => (
                "Name",
                "The name the address keeps up to date, as the state shows it.",
                "",
                "",
            ),
        };
        // Kept only for the server and the user name it was given with; the
        // name may change.
        let keep = match (has_secret, pr) {
            (false, _) => "",
            (true, Provider::Dyndns2) => {
                " Leave it empty to keep the saved one, for the same server and user name."
            }
            (true, p) if p.has_user() => " Leave it empty to keep the saved one, for the same user name.",
            (true, _) => " Leave it empty to keep the saved one.",
        };
        let mut props = Map::new();
        let mut order = vec!["name"];
        let mut required = vec!["name"];
        props.insert(
            "name".into(),
            json!({"type": "string", "title": name_title, "description": name_text, "maxLength": 253, "default": value("name")}),
        );
        if pr == Provider::Dyndns2 {
            order.insert(0, "server");
            required.push("server");
            props.insert(
                "server".into(),
                json!({"type": "string", "title": "Server", "description": "The service's host, such as dyndns.example.net, with its port when it is not 443, such as dyndns.example.net:8443: its updates go to https://<server>/nic/update.", "maxLength": 259, "default": value("server")}),
            );
        }
        if pr.has_user() {
            order.push("user");
            required.push("user");
            props.insert(
                "user".into(),
                json!({"type": "string", "title": "User name", "maxLength": MAX_USER, "default": value("user")}),
            );
        }
        if pr == Provider::Template {
            order.push("address");
            required.push("address");
            props.insert(
                "address".into(),
                json!({"type": "string", "title": "Update address", "maxLength": template::MAX_LEN, "default": value("address"),
                       "description": "The update address from your provider, https:// only: put {{ip}} where your IPv4 address goes, and {{ip6}} where your IPv6 address goes. {{ip6}} is left empty while IPv6 is off or this machine has no stable IPv6 address, and an empty value deletes the AAAA record at some services. *** stands for what may be a token or password: leave it as it is to keep it, or type a new value."}),
            );
        } else {
            order.push("secret");
            if !has_secret {
                required.push("secret");
            }
            props.insert(
                "secret".into(),
                json!({"type": "string", "title": secret_title, "format": "password", "maxLength": MAX_SECRET,
                       "description": format!("{secret_text} Kept only on this machine and sent only to {}.{keep}", pr.title())}),
            );
        }
        let text = error.unwrap_or_else(|| match pr {
            Provider::Template => "One address that your provider documents for updates. It is called only when this home's address changes, and once every 25 days.".into(),
            _ => format!("{} is told only when this home's address changes, and once every 25 days.", pr.title()),
        });
        Step::form(
            pr.title(),
            Some(text),
            json!({"type": "object", "required": required, "order": order, "properties": props}),
        )
    }

    /// The address template the form gave, its `***` put back from the one
    /// given before in this conversation, else the saved one, and only from
    /// one of the same host, beside the same user name and the other
    /// secrets ([`template::unmask`]): a secret goes nowhere it was not
    /// given for, and with no user name it was not given with.
    fn full_template(&self, input: &Map<String, Value>, typed: Option<&str>) -> Result<String, String> {
        let saved = self
            .saved(Provider::Template)
            .and_then(|(_, x)| x)
            .map(|x| x.template.as_str());
        let given = text(input, "address");
        let from = typed.or(saved).unwrap_or("");
        if given.contains(template::MASK) && !from.is_empty() {
            let (was, now) = (provider::template_host(from), provider::template_host(&given));
            if was != now {
                return Err(format!(
                    "*** stands for a token or password given for {}: for {}, type the secret itself.",
                    was.unwrap_or_default(),
                    now.unwrap_or_else(|| "another host".into())
                ));
            }
        }
        template::unmask(&given, from)
    }

    /// What the provider's form gave; `full` an address template whole.
    fn read_connect(
        &self,
        pr: Provider,
        input: &Map<String, Value>,
        full: Option<String>,
    ) -> Result<(Settings, Secret), String> {
        let saved = self.saved(pr);
        let mut given = text(input, "name");
        if pr == Provider::Duckdns && !given.is_empty() && !given.contains('.') {
            given.push_str(".duckdns.org");
        }
        let name = host(&given).map_err(|e| format!("Name: {e}"))?;
        if pr == Provider::Duckdns && !duckdns_name(&name) {
            return Err("A DuckDNS name is one word before .duckdns.org, such as myhome.duckdns.org.".into());
        }
        let server = if pr == Provider::Dyndns2 {
            server(&text(input, "server")).map_err(|e| format!("Server: {e}"))?
        } else {
            String::new()
        };
        let user = if pr.has_user() {
            let u = text(input, "user");
            if !user_name(&u) {
                return Err(format!(
                    "A user name of 1 to {MAX_USER} characters, without a colon."
                ));
            }
            u
        } else {
            String::new()
        };
        let old = self.settings.as_ref();
        let settings = Settings {
            format: store::FORMAT,
            provider: pr,
            name,
            user,
            server,
            check_minutes: old.map_or(store::CHECK_DEFAULT, |s| s.check_minutes),
            ipv6: old.is_some_and(|s| s.ipv6),
            echo: old.map_or_else(|| self.endpoints.echo_default.clone(), |s| s.echo.clone()),
        };
        // Kept with the settings it is given with: the record names the
        // user name and the name of these, new ones included.
        let mut secret = Secret {
            format: store::SECRET_FORMAT,
            provider: Some(pr),
            user: settings.user.clone(),
            name: settings.name.clone(),
            ..Secret::default()
        };
        if pr == Provider::Template {
            let full = full.unwrap_or_default();
            template::check(&full)?;
            secret.template = full;
        }
        let Some(to) = provider::destination(&self.endpoints, &settings, &secret.template) else {
            return Err(
                "The address names no host its token or password can be kept for: {{ip}} and {{ip6}} go after the host."
                    .into(),
            );
        };
        if pr != Provider::Template {
            let typed = text(input, "secret");
            let word = pr.secret_word();
            secret.secret = if typed.is_empty() {
                // An empty field keeps the saved secret for the same
                // provider, host and user name alone; the name may change.
                // One that counts as missing is none ([`Module::saved`]).
                match saved.and_then(|(_, x)| x).filter(|x| !x.secret.is_empty()) {
                    Some(x) if x.host != to => {
                        return Err(format!(
                            "The {word} saved here is sent only to {}: give the {word} for {to}.",
                            x.host
                        ));
                    }
                    Some(x) if x.user != settings.user => {
                        return Err(format!(
                            "The {word} saved here is used only with the user name it was given with: give the {word} for this user name."
                        ));
                    }
                    Some(x) => x.secret.clone(),
                    None => return Err(format!("The {word} is needed.")),
                }
            } else {
                typed
            };
            if secret.secret.chars().count() > MAX_SECRET
                || secret.secret.chars().any(|c| c.is_control() || c == ' ')
            {
                return Err(format!(
                    "Paste the {word} as the provider shows it, with no spaces."
                ));
            }
        }
        secret.host = to;
        Ok((settings, secret))
    }
}

fn choose() -> Step {
    Step::choice(
        "Choose the provider",
        Some("The service that holds your name. HomeSM tells it this home's internet address when the address changes.".into()),
        Provider::ALL
            .into_iter()
            .map(|p| {
                let c = Choice::new(p.id(), p.title());
                match p {
                    Provider::Dyndns2 => c.text("Any service that speaks the dyndns2 protocol: its server, a user name and a password"),
                    Provider::Template => c.text("One update address with {{ip}} in it, as the provider documents it"),
                    _ => c,
                }
            })
            .collect(),
    )
}

fn settings_form(s: &Settings, error: Option<String>) -> Step {
    Step::form(
        "Settings",
        Some(error.unwrap_or_else(|| format!("How {} is kept up to date.", s.name))),
        json!({
            "type": "object",
            "required": ["check_minutes", "echo"],
            "order": ["check_minutes", "ipv6", "echo"],
            "properties": {
                "check_minutes": {"type": "integer", "title": "Check the address every (minutes)", "minimum": store::CHECK_MIN, "maximum": store::CHECK_MAX, "default": s.check_minutes,
                                  "description": format!("{CHECK_RANGE} (a day). A check asks the address service only; the provider is told only when the address changed.")},
                "ipv6": {"type": "boolean", "title": "Also publish this machine's IPv6 address", "default": s.ipv6,
                         "description": "Only this machine is reachable through it, not the other devices at home, and the router must let the connection in."},
                "echo": {"type": "string", "title": "Address service", "maxLength": 200, "default": s.echo,
                         "description": "An https:// address that answers with this home's public IPv4 address and nothing else. When it fails, https://ipv4.icanhazip.com/ is asked."}
            }
        }),
    )
}

fn read_settings(old: &Settings, input: &Map<String, Value>, default_echo: &str) -> Result<Settings, String> {
    let minutes = input
        .get("check_minutes")
        .and_then(Value::as_u64)
        .unwrap_or(u64::from(old.check_minutes));
    if !(u64::from(store::CHECK_MIN)..=u64::from(store::CHECK_MAX)).contains(&minutes) {
        return Err(format!("Check every {CHECK_RANGE}."));
    }
    // Left out, the echo address stays as it is; empty, it is the default.
    let mut echo = if input.contains_key("echo") {
        text(input, "echo")
    } else {
        old.echo.clone()
    };
    if echo.is_empty() {
        echo = default_echo.into();
    }
    if echo == old.echo {
        return Ok(Settings {
            check_minutes: minutes as u32,
            ipv6: input.get("ipv6").and_then(Value::as_bool).unwrap_or(old.ipv6),
            ..old.clone()
        });
    }
    if echo.starts_with("http://") {
        return Err(
            "Only an https:// address service: over plain HTTP anyone on the way could tell a wrong address."
                .into(),
        );
    }
    if !echo_address(&echo) {
        return Err("The address service is an https:// address, such as https://api.ipify.org/.".into());
    }
    Ok(Settings {
        check_minutes: minutes as u32,
        ipv6: input.get("ipv6").and_then(Value::as_bool).unwrap_or(old.ipv6),
        echo,
        ..old.clone()
    })
}

fn text(input: &Map<String, Value>, k: &str) -> String {
    input
        .get(k)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned()
}

/// A host name a person typed or pasted: `https://` and a trailing slash
/// taken off; labels of letters, digits and hyphens, two at least.
pub fn host(given: &str) -> Result<String, String> {
    let mut h = given.trim().to_ascii_lowercase();
    for p in ["https://", "http://"] {
        if let Some(r) = h.strip_prefix(p) {
            h = r.to_owned();
        }
    }
    let h = h.trim_end_matches('/').trim_end_matches('.').to_owned();
    let ok = !h.is_empty()
        && h.len() <= 253
        && h.contains('.')
        && h.split('.').all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        });
    if ok {
        Ok(h)
    } else {
        Err("give a host name, such as home.example.org, without a path or a port.".into())
    }
}

/// A dyndns2 server a person typed or pasted: a host name as [`host`]
/// takes it, with a port (1 to 65535) at most, as `dyn.example.net:8443`.
/// Settings read from their file are held to the same ([`unfit`]).
pub fn server(given: &str) -> Result<String, String> {
    let refused = || {
        "give a host name, such as dyndns.example.net, or a host name and a port, such as dyndns.example.net:8443, without a path."
            .to_owned()
    };
    let mut s = given.trim().to_ascii_lowercase();
    for p in ["https://", "http://"] {
        if let Some(r) = s.strip_prefix(p) {
            s = r.to_owned();
        }
    }
    let s = s.trim_end_matches('/');
    match s.rsplit_once(':') {
        Some((h, port)) => {
            let port = port
                .parse::<u16>()
                .ok()
                .filter(|p| *p > 0 && port.bytes().all(|b| b.is_ascii_digit()))
                .ok_or_else(refused)?;
            let h = host(h).map_err(|_| refused())?;
            Ok(format!("{h}:{port}"))
        }
        None => host(s).map_err(|_| refused()),
    }
}

/// A DuckDNS name: one word before `.duckdns.org`.
fn duckdns_name(name: &str) -> bool {
    name.ends_with(".duckdns.org") && name.matches('.').count() == 2
}

/// A user name the forms take: 1 to [`MAX_USER`] characters, no colon (the
/// one that ends it in Basic auth), no control character.
fn user_name(u: &str) -> bool {
    !u.is_empty() && u.chars().count() <= MAX_USER && !u.contains(':') && !u.chars().any(char::is_control)
}

/// An echo address the settings form takes, other than the default: an
/// `https://` address of at most 200 characters.
fn echo_address(echo: &str) -> bool {
    echo.chars().count() <= 200
        && echo.starts_with("https://")
        && homesm_modkit::https::parse_url(echo).is_ok()
}

/// Which part of settings read from their file the module's forms would not
/// have written, in words that quote none of it; none when every part is
/// one they write. Such a file (made by hand, or brought by a crafted
/// backup) counts as settings that cannot be read: no line quotes a name
/// that is no host name, and no timer runs with an interval the form
/// refuses (one of 0 would check again at once, without end).
fn unfit(ep: &Endpoints, s: &Settings) -> Option<&'static str> {
    let is_host = |h: &str| host(h).is_ok_and(|x| x == h);
    // A dyndns2 server as the form writes it: a host, with a port at most.
    let server = match s.provider {
        Provider::Dyndns2 => server(&s.server).is_ok_and(|x| x == s.server),
        _ => s.server.is_empty(),
    };
    let user = if s.provider.has_user() {
        user_name(&s.user)
    } else {
        s.user.is_empty()
    };
    if s.format != store::FORMAT {
        Some("the format")
    } else if !is_host(&s.name) || (s.provider == Provider::Duckdns && !duckdns_name(&s.name)) {
        Some("the name")
    } else if !server {
        Some("the server")
    } else if !user {
        Some("the user name")
    } else if !(store::CHECK_MIN..=store::CHECK_MAX).contains(&s.check_minutes) {
        Some("the check interval")
    } else if s.echo != ep.echo_default && !echo_address(&s.echo) {
        Some("the address service")
    } else {
        None
    }
}

/// The public IPv4 address: the echo set, then the fallback. A service
/// that answered with no address is said before one that was not reached.
async fn echo(client: &Client, set: &str, fallback: &str) -> Result<Ipv4Addr, NoAddress> {
    let mut last = String::new();
    let mut wrong = None;
    let mut asked = vec![set];
    if set != fallback {
        asked.push(fallback);
    }
    for url in asked {
        let req = Request::get(url, 256)
            .timeout(ECHO_TIMEOUT)
            .accept("text/plain")
            .no_siblings()
            .header("User-Agent", provider::client_name());
        match client.send(&req).await {
            Ok(r) if r.status == 200 => match address::echo_answer(&r.body) {
                Some(ip) => return Ok(ip),
                None => wrong = Some(format!("{} answered {}", req.shown(), said(&r.body))),
            },
            Ok(r) => wrong = Some(format!("{} answered HTTP {}", req.shown(), r.status)),
            Err(e) => last = e,
        }
    }
    Err(match wrong {
        Some(w) => NoAddress::Wrong(w),
        None => NoAddress::Unreachable(last),
    })
}

/// What an echo service answered instead of an address, in short.
fn said(body: &[u8]) -> String {
    let t: String = String::from_utf8_lossy(body)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let t = t.trim();
    if t.is_empty() {
        return "nothing".into();
    }
    let short: String = t.chars().take(40).collect();
    if short.len() < t.len() {
        format!("\"{short}...\"")
    } else {
        format!("\"{short}\"")
    }
}

/// Whether the provider is told: always when the person asks; on a check
/// only when the address differs from the one it last accepted, or that
/// was 25 days ago, and never while it refused or asked for a pause.
fn to_send(ask: Ask, kept: &Kept, v4: Ipv4Addr, v6: Option<Ipv6Addr>, now: i64) -> bool {
    let held = kept.refused.is_some() || kept.paused_until.is_some_and(|u| u > now);
    let changed = kept.v4 != Some(v4) || (v6.is_some() && kept.v6 != v6);
    // A time after now was recorded under a clock set wrong.
    let stale = kept.at.is_none_or(|at| now - at >= REFRESH_MS || at > now);
    match ask {
        Ask::Force => true,
        Ask::Check => !held && (changed || stale),
    }
}

/// One round: the echo service's address, then the provider when it is to
/// be told. The router is never waited for here (`Module::ask_router`).
async fn round(job: Job) -> Done {
    let client = Client::new(Vec::new());
    let v4 = echo(&client, &job.settings.echo, &job.endpoints.echo_fallback).await;
    let own = address::own_v6();
    let v6 = if job.settings.ipv6 { own } else { None };
    let mut done = Done {
        id: job.id,
        era: job.era,
        v4: v4.clone(),
        v6,
        has_v6: own.is_some(),
        new_address: v4.as_ref().ok().is_some_and(|ip| job.kept.v4 != Some(*ip)),
        asked_router: job.asked_router,
        outcome: None,
    };
    let Ok(v4) = v4 else { return done };
    let now = now_ms();
    if to_send(job.ask, &job.kept, v4, v6, now) {
        let u = Update {
            settings: &job.settings,
            secret: &job.secret.secret,
            template: &job.secret.template,
            v4: Some(v4),
            v6,
        };
        tracing::info!("telling {} the address", job.settings.provider.title());
        done.outcome = Some(provider::update(&client, &job.endpoints, &u, now).await);
    }
    done
}

#[cfg(test)]
mod tests;
