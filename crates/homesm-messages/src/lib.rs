//! homesm-messages: messages to people outside the browser (id `messages`,
//! `docs/modules/messages.md`). Each place messages go to is a channel, a
//! device with the capability `messaging`: a Telegram chat, a Slack channel,
//! a Microsoft Teams channel, a Matrix room, a mailbox, a web address, an
//! ntfy topic, Pushover.
//!
//! The module's own task answers the core and runs the set-up flows. Each
//! channel has a sender of its own that sends one message at a time within
//! the service's limits, and tries again within the command's deadline.
//! Answers come from listeners, one per bot or account: Telegram's and
//! Matrix's long polls, Slack's Socket Mode and ntfy's JSON stream.
//! Pushover's emergencies are acknowledged through their receipts, read on
//! an exact timer while they wait. Listeners, senders, receipt reads and
//! the set-up's checks tell the module what happened through one queue.
//!
//! A message with a picture (`picture`, an address on this machine that a
//! camera module serves) has it fetched by its sender and attached where the
//! service can (Telegram, Matrix, email, ntfy, Pushover: the feature
//! `pictures`), one picture in the module at a time.

#[cfg(test)]
mod broken_tests;
mod email;
mod matrix;
mod net;
mod ntfy;
mod pushover;
mod service;
mod slack;
mod store;
mod teams;
mod telegram;
mod text;
mod webhook;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use homesm_base::Data;
use homesm_modkit::https::Client;
use homesm_modkit::{Args, Notifier, Request};
use homesm_protocol::{
    Availability, Device, Health, HealthState, Identifier, ModuleInfo, OpState, Operation, Part,
    PartCapability, RpcError, SetupFlow, SetupStartParams, SetupStep, SetupStepParams, Step, code, connects,
    purpose,
};
use serde_json::{Map, Value};
use tokio::sync::{Semaphore, mpsc};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::net::{SendError, Sent};
use crate::store::{Channel, Method, SecretStore, Secrets, Service, Store};
use crate::text::Message;

pub const CAPABILITY: &str = "messaging";
/// Channels of the whole module.
const MAX_CHANNELS: usize = 32;
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
/// How long a Telegram set-up waits for `/start`.
const START_WAIT: Duration = Duration::from_secs(10 * 60);
/// Messages waiting for one channel's sender.
const QUEUE: usize = 20;
/// What listeners, senders and checks have for the module.
const INCOMING: usize = 64;
/// Acknowledgements of presses waiting to go out.
const SIDE_JOBS: usize = 16;
/// Messages remembered for their answers: the last 200, of the last 7 days.
const SENT_KEPT: usize = 200;
const SENT_AGE: Duration = Duration::from_secs(7 * 24 * 3600);
/// A message in words that is a reply to none counts for the channel's last
/// message with buttons, while it is this recent.
const WORDS_WINDOW: Duration = Duration::from_secs(24 * 3600);
/// Pauses before a message is tried again, within its deadline.
const RETRY_S: [u64; 4] = [2, 5, 10, 20];
/// A command's deadline is at least 1 s and at most 10 minutes.
const MAX_DEADLINE_MS: u64 = 10 * 60 * 1000;
/// What every set-up sends first, so that the person sees it works.
const WELCOME: &str = "HomeSM will send its messages here.";
/// Pushover's emergencies whose receipts are read while they wait; the
/// oldest is let go for a new one.
const MAX_RECEIPTS: usize = 16;
/// A receipt is read for at most as long as Pushover repeats its message,
/// and a minute more.
const RECEIPT_WATCH: Duration = Duration::from_secs(pushover::EXPIRE_S + 60);
/// What an acknowledgement says when it is no button's answer.
const ACKNOWLEDGED: &str = "Acknowledged";
/// The feature of a channel that attaches a picture.
const PICTURES: &str = "pictures";
/// Pictures held by the module at once, from fetching one until its
/// message went; a message waits this long at most for its turn, then goes
/// without its picture.
static PICTURE_TURN: Semaphore = Semaphore::const_new(1);
const PICTURE_WAIT: Duration = Duration::from_secs(30);
/// The longest evidence of an outcome, as the module protocol takes it.
const MAX_EVIDENCE: usize = 300;

/// Whether a service attaches a picture to a message.
fn attaches(s: &Service) -> bool {
    matches!(
        s,
        Service::Telegram { .. }
            | Service::Matrix { .. }
            | Service::Email { .. }
            | Service::Ntfy { .. }
            | Service::Pushover { .. }
    )
}

/// The services' fixed addresses, and root certificates to trust beside
/// the machine's: the tests point them at fakes.
#[derive(Debug, Clone)]
pub struct Urls {
    pub slack: String,
    pub pushover: String,
    pub extra_roots: Vec<Vec<u8>>,
}

impl Default for Urls {
    fn default() -> Self {
        Urls {
            slack: slack::API.into(),
            pushover: pushover::API.into(),
            extra_roots: Vec::new(),
        }
    }
}

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("messages", "Messages", env!("CARGO_PKG_VERSION"))
        .offers(&["setup", "remove"])
        .setup(vec![
            SetupFlow::new("telegram", "Add a Telegram chat").purpose(purpose::ADD),
            SetupFlow::new("slack", "Add a Slack channel").purpose(purpose::ADD),
            SetupFlow::new("teams", "Add a Microsoft Teams channel").purpose(purpose::ADD),
            SetupFlow::new("matrix", "Add an Element (Matrix) room").purpose(purpose::ADD),
            SetupFlow::new("email", "Add email").purpose(purpose::ADD),
            SetupFlow::new("webhook", "Add a web request").purpose(purpose::ADD),
            SetupFlow::new("web_service", "Add a web service for rules").purpose(purpose::ADD),
            SetupFlow::new("ntfy", "Add an ntfy topic").purpose(purpose::ADD),
            SetupFlow::new("pushover", "Add Pushover").purpose(purpose::ADD),
        ])
        .connects(&[connects::SERVICE])
        .brands(&[
            "Telegram",
            "Slack",
            "Microsoft Teams",
            "Element",
            "Matrix",
            "Email",
            "ntfy",
            "Pushover",
        ])
}

/// `--slack-url` and `--pushover-url`: other addresses for Slack's Web API
/// and Pushover's; `--ca-file`: a root certificate (DER) to trust as well.
/// For tests against fakes.
fn options(rest: &[String]) -> Urls {
    let arg = |name: &str| {
        rest.iter()
            .position(|a| a == name)
            .and_then(|i| rest.get(i + 1))
            .map(|s| s.trim_end_matches('/').to_owned())
    };
    Urls {
        slack: arg("--slack-url").unwrap_or_else(|| slack::API.into()),
        pushover: arg("--pushover-url").unwrap_or_else(|| pushover::API.into()),
        extra_roots: arg("--ca-file")
            .and_then(|p| std::fs::read(p).ok())
            .into_iter()
            .collect(),
    }
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("messages");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let urls = options(&args.rest);
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let (tx, rx) = mpsc::channel(INCOMING);
        let (side_tx, side_rx) = mpsc::channel(SIDE_JOBS);
        let side = tokio::spawn(side_jobs(side_rx));
        let mut m = Module::new(dir, notifier, urls, tx, side_tx);
        m.start();
        m.run(requests, rx).await;
        m.stop_tasks();
        side.abort();
    });
    let result = runner.run(&args).await;
    task.abort();
    let _ = task.await;
    result
}

// ---------------------------------------------------------------- what reaches the module

/// Who heard something: a listener, by its key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Listener {
    Telegram(String),
    Slack(String),
    Matrix(String),
    Ntfy(String),
}

#[derive(Debug, Clone)]
pub(crate) enum Heard {
    Telegram(telegram::Event),
    Slack(Box<slack::Press>),
    Matrix(matrix::Event),
    Ntfy(ntfy::Answer),
}

/// A channel the set-up made ready.
#[derive(Debug, Clone)]
pub(crate) struct NewChannel {
    service: Service,
    secrets: Secrets,
    name: String,
    done: String,
}

#[derive(Debug, Clone)]
pub(crate) enum SetupOutcome {
    Ready(Box<NewChannel>),
    /// The bot's token works: now `/start` is waited for.
    TelegramBot {
        name: String,
        api: String,
        token: store::Secret,
        bot: String,
    },
    Failed {
        title: String,
        text: String,
    },
}

/// What listeners, senders and set-up checks tell the module.
#[derive(Debug)]
pub(crate) enum Incoming {
    Heard {
        listener: Listener,
        event: Heard,
    },
    /// A listener works again (`None`), or why it does not.
    Listening {
        key: String,
        problem: Option<String>,
    },
    /// A message went out that may be answered.
    Sent {
        channel: String,
        key: String,
        message: Message,
    },
    /// How a channel's last message went.
    Delivery {
        channel: String,
        problem: Option<String>,
    },
    Setup {
        flow: String,
        outcome: SetupOutcome,
    },
    /// What a Pushover emergency's receipt said.
    Receipt {
        channel: String,
        receipt: String,
        outcome: Result<pushover::Receipt, pushover::ReceiptError>,
    },
}

/// Requests beside the messages: acknowledging presses, a welcome.
pub(crate) enum Side {
    TelegramPressed {
        client: Arc<Client>,
        api: String,
        token: String,
        query: String,
        chat: i64,
        message: i64,
        label: String,
    },
    TelegramSay {
        client: Arc<Client>,
        api: String,
        token: String,
        chat: i64,
    },
    SlackAnswered {
        client: Arc<Client>,
        api: String,
        token: String,
        press: Box<slack::Press>,
    },
}

/// Sends the side requests one after another; they are best effort.
async fn side_jobs(mut rx: mpsc::Receiver<Side>) {
    while let Some(job) = rx.recv().await {
        match job {
            Side::TelegramPressed {
                client,
                api,
                token,
                query,
                chat,
                message,
                label,
            } => telegram::pressed(&client, &api, &token, &query, chat, message, &label).await,
            Side::TelegramSay {
                client,
                api,
                token,
                chat,
            } => {
                if let Err(e) = telegram::say(&client, &api, &token, chat, WELCOME).await {
                    tracing::info!("the welcome in Telegram did not go: {e}");
                }
            }
            Side::SlackAnswered {
                client,
                api,
                token,
                press,
            } => slack::mark_answered(&client, &api, &token, &press).await,
        }
    }
}

// ---------------------------------------------------------------- sending

/// A message waiting for its channel's sender.
struct Job {
    op: String,
    deadline: Instant,
    message: Message,
}

/// How many messages a channel sends: at most `per_minute`, at least
/// `gap` apart, within the service's own limits.
#[derive(Debug, Clone, Copy)]
struct Pace {
    per_minute: usize,
    gap: Duration,
}

fn pace(s: &Service) -> Pace {
    let (per_minute, gap_ms) = match s {
        // Telegram: one message a second in a chat, 20 a minute in a group.
        Service::Telegram { .. } => (20, 1000),
        // Slack: chat.postMessage and incoming webhooks, one a second.
        Service::Slack { .. } => (20, 1000),
        // Teams: four requests a second for a workflow's webhook.
        Service::Teams { .. } => (20, 1000),
        // Matrix: Synapse's default lets a user send 0.2 a second with bursts of 10.
        Service::Matrix { .. } => (10, 2000),
        Service::Email { .. } => (10, 2000),
        Service::Webhook { .. } => (20, 1000),
        // Its requests go through a requester of their own.
        Service::Api { .. } => (service::PER_MINUTE, 0),
        // ntfy gives a visitor 60 requests, then one every 5 s: 12 a minute
        // can go on for ever.
        Service::Ntfy { .. } => (12, 1000),
        // Pushover: 10,000 messages a month, two connections at a time.
        Service::Pushover { .. } => (20, 1000),
    };
    Pace {
        per_minute,
        gap: Duration::from_millis(gap_ms),
    }
}

/// Sends one message through its service, with its picture where the
/// service attaches one.
async fn deliver(
    client: &Client,
    ch: &Channel,
    s: &Secrets,
    urls: &Urls,
    m: &Message,
    picture: Option<&[u8]>,
) -> Result<Sent, SendError> {
    match &ch.service {
        Service::Telegram { api, chat, .. } => {
            telegram::send(client, api, s.token.get(), *chat, m, picture).await
        }
        Service::Slack {
            channel,
            webhook: false,
            ..
        } => slack::post(client, &urls.slack, s.token.get(), channel, m)
            .await
            .map(|(sent, _)| sent),
        Service::Slack { webhook: true, .. } => slack::post_webhook(client, s.url.get(), m).await,
        Service::Teams { .. } => teams::send(client, s.url.get(), m).await,
        Service::Matrix { homeserver, room, .. } => {
            matrix::send(client, homeserver, s.token.get(), room, m, picture).await
        }
        Service::Email {
            host,
            port,
            security,
            user,
            from,
            to,
        } => {
            let a = email::Account {
                host,
                port: *port,
                security: *security,
                user,
                password: s.password.get(),
                from,
                to,
            };
            email::send(client, &a, m, picture).await
        }
        Service::Api { .. } => Err(SendError::Refused(
            "a web service takes requests, not messages".into(),
        )),
        Service::Webhook {
            method,
            body,
            text_field,
            title_field,
            header,
            max_length,
            ..
        } => {
            let t = webhook::Target {
                url: s.url.get(),
                method: *method,
                body: *body,
                text_field,
                title_field: title_field.as_deref(),
                header: header.as_deref(),
                secret_header: Some(s.header.get()).filter(|h| !h.is_empty()),
                max_length: *max_length,
            };
            webhook::send(client, &t, m).await
        }
        Service::Ntfy {
            server,
            user,
            tags,
            answers,
        } => {
            let auth = ntfy::auth(s.token.get(), user, s.password.get());
            let t = ntfy::Target {
                server,
                topic: s.topic.get(),
                reply: answers.then(|| s.reply_topic.get()),
                auth: auth.as_deref(),
                tags,
            };
            ntfy::send(client, &t, m, picture).await
        }
        Service::Pushover { device, emergency } => {
            let t = pushover::Target {
                api: &urls.pushover,
                token: s.token.get(),
                user: s.user_key.get(),
                device,
                emergency: *emergency,
            };
            pushover::send(client, &t, m, picture).await
        }
    }
}

/// A channel's sender: one message at a time, paced, tried again within
/// its deadline.
async fn sender(
    ch: Channel,
    secrets: Secrets,
    client: Arc<Client>,
    urls: Urls,
    mut jobs: mpsc::Receiver<Job>,
    notifier: Notifier,
    tx: mpsc::Sender<Incoming>,
) {
    let p = pace(&ch.service);
    let mut recent: VecDeque<Instant> = VecDeque::new();
    while let Some(job) = jobs.recv().await {
        let now = Instant::now();
        while recent
            .front()
            .is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(60))
        {
            recent.pop_front();
        }
        let mut at = now;
        if let Some(last) = recent.back() {
            at = at.max(*last + p.gap);
        }
        if recent.len() >= p.per_minute
            && let Some(first) = recent.front()
        {
            at = at.max(*first + Duration::from_secs(60));
        }
        if at > job.deadline {
            notifier.operation(Operation::new(&job.op, OpState::Failed).error(format!(
                "the channel sends at most {} messages a minute, and this one would have gone after its deadline",
                p.per_minute
            )));
            continue;
        }
        tokio::time::sleep_until(at).await;
        // The picture, fetched once for every try; held with the turn.
        let mut turn = None;
        let mut picture = None;
        let mut without = None;
        if let Some(address) = job.message.picture.as_deref().filter(|_| attaches(&ch.service)) {
            // At most half of what is left before the deadline, for the message.
            let wait = PICTURE_WAIT.min(job.deadline.saturating_duration_since(Instant::now()) / 2);
            match tokio::time::timeout(wait, PICTURE_TURN.acquire()).await {
                Ok(Ok(t)) => {
                    turn = Some(t);
                    match net::fetch_picture(&client, address).await {
                        Ok(p) => picture = Some(p),
                        Err(why) => without = Some(why),
                    }
                }
                _ => without = Some("other pictures were being sent".into()),
            }
        }
        let mut tries = 0usize;
        loop {
            match deliver(&client, &ch, &secrets, &urls, &job.message, picture.as_deref()).await {
                Ok(mut sent) => {
                    recent.push_back(Instant::now());
                    if let Some(why) = &without {
                        sent.evidence.push_str(&format!(", without its picture: {why}"));
                    }
                    let evidence = text::shorten(&sent.evidence, MAX_EVIDENCE);
                    notifier.operation(Operation::new(&job.op, OpState::Confirmed).evidence(evidence));
                    // A Pushover message has a key only as an emergency: its
                    // receipt, whose acknowledgement answers.
                    let answerable = !job.message.buttons.is_empty()
                        || !job.message.reference.is_empty()
                        || matches!(ch.service, Service::Pushover { .. });
                    if answerable && let Some(key) = sent.key {
                        let _ = tx
                            .send(Incoming::Sent {
                                channel: ch.id.clone(),
                                key,
                                message: job.message.clone(),
                            })
                            .await;
                    }
                    let _ = tx
                        .send(Incoming::Delivery {
                            channel: ch.id.clone(),
                            problem: None,
                        })
                        .await;
                    break;
                }
                Err(e) => {
                    let wait = match &e {
                        SendError::Retry { after_ms, .. } if tries < RETRY_S.len() => Some(
                            after_ms
                                .map(|ms| Duration::from_millis(ms.max(0) as u64))
                                .unwrap_or(Duration::from_secs(RETRY_S[tries])),
                        ),
                        _ => None,
                    };
                    let wait = wait.filter(|w| Instant::now() + *w < job.deadline);
                    let Some(wait) = wait else {
                        let why = e.why().to_owned();
                        notifier.operation(Operation::new(&job.op, OpState::Failed).error(why.clone()));
                        let _ = tx
                            .send(Incoming::Delivery {
                                channel: ch.id.clone(),
                                problem: Some(why),
                            })
                            .await;
                        break;
                    };
                    tries += 1;
                    tracing::info!("{}: {}; trying again in {} s", ch.id, e.why(), wait.as_secs());
                    tokio::time::sleep(wait).await;
                }
            }
        }
        drop(picture);
        drop(turn);
    }
}

// ---------------------------------------------------------------- listening

/// A listener the module wants: its key, what it needs, and a signature
/// that changes when it must start anew.
#[derive(Clone)]
enum Want {
    Telegram {
        api: String,
        token: String,
    },
    Slack {
        app_token: String,
    },
    Matrix {
        base: String,
        token: String,
        user: String,
        rooms: Vec<String>,
    },
    /// The reply topics of one ntfy server with one login, in one stream.
    Ntfy {
        server: String,
        auth: Option<String>,
        topics: Vec<String>,
    },
}

fn signature(w: &Want) -> u64 {
    let s = match w {
        Want::Telegram { api, token } => format!("{api}\n{token}"),
        Want::Slack { app_token } => app_token.clone(),
        Want::Matrix {
            base, token, rooms, ..
        } => format!("{base}\n{token}\n{}", rooms.join(",")),
        Want::Ntfy { server, auth, topics } => format!(
            "{server}\n{}\n{}",
            auth.as_deref().unwrap_or_default(),
            topics.join(",")
        ),
    };
    // FNV-1a: only to notice a change.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

async fn telegram_listen(
    client: Arc<Client>,
    api: String,
    token: String,
    key: String,
    tx: mpsc::Sender<Incoming>,
) {
    let mut offset: Option<i64> = None;
    let mut failures = 0usize;
    let mut said_problem = true;
    loop {
        match telegram::updates(&client, &api, &token, offset).await {
            Ok(list) => {
                failures = 0;
                if said_problem {
                    said_problem = false;
                    let _ = tx
                        .send(Incoming::Listening {
                            key: key.clone(),
                            problem: None,
                        })
                        .await;
                }
                for u in list {
                    if let Some(id) = u["update_id"].as_i64() {
                        offset = Some(offset.map_or(id + 1, |o| o.max(id + 1)));
                    }
                    if let Some(e) = telegram::event(&u) {
                        let _ = tx
                            .send(Incoming::Heard {
                                listener: Listener::Telegram(key.clone()),
                                event: Heard::Telegram(e),
                            })
                            .await;
                    }
                }
            }
            Err(e) => {
                failures += 1;
                let (pause, problem) = match e {
                    telegram::PollError::Refused(p) => (Duration::from_secs(net::REFUSED_RETRY_S), Some(p)),
                    telegram::PollError::Conflict(p) => (Duration::from_secs(60), Some(p)),
                    telegram::PollError::Again(after, p) => (
                        after.map_or_else(|| net::listen_pause(failures), net::asked_pause),
                        (failures >= 2).then_some(p),
                    ),
                };
                if let Some(p) = problem {
                    said_problem = true;
                    let _ = tx
                        .send(Incoming::Listening {
                            key: key.clone(),
                            problem: Some(p),
                        })
                        .await;
                }
                tokio::time::sleep(pause).await;
            }
        }
    }
}

async fn matrix_listen(
    client: Arc<Client>,
    base: String,
    token: String,
    user: String,
    rooms: Vec<String>,
    key: String,
    tx: mpsc::Sender<Incoming>,
) {
    let mut since: Option<String> = None;
    let mut failures = 0usize;
    let mut said_problem = true;
    loop {
        match matrix::sync(&client, &base, &token, &user, &rooms, since.as_deref()).await {
            Ok(s) => {
                failures = 0;
                since = Some(s.next_batch);
                if said_problem {
                    said_problem = false;
                    let _ = tx
                        .send(Incoming::Listening {
                            key: key.clone(),
                            problem: None,
                        })
                        .await;
                }
                for e in s.events {
                    let _ = tx
                        .send(Incoming::Heard {
                            listener: Listener::Matrix(key.clone()),
                            event: Heard::Matrix(e),
                        })
                        .await;
                }
            }
            Err(e) => {
                failures += 1;
                let (pause, problem) = match e {
                    matrix::PollError::Refused(p) => (Duration::from_secs(net::REFUSED_RETRY_S), Some(p)),
                    matrix::PollError::Again(after, p) => (
                        after.map_or_else(|| net::listen_pause(failures), net::asked_pause),
                        (failures >= 2).then_some(p),
                    ),
                };
                if let Some(p) = problem {
                    said_problem = true;
                    let _ = tx
                        .send(Incoming::Listening {
                            key: key.clone(),
                            problem: Some(p),
                        })
                        .await;
                }
                tokio::time::sleep(pause).await;
            }
        }
    }
}

// ---------------------------------------------------------------- the module's state

#[derive(Debug, Clone)]
enum FlowState {
    Telegram,
    SlackChoose,
    SlackBot,
    SlackWebhook,
    Teams,
    Matrix,
    Email,
    Webhook,
    WebService,
    Ntfy,
    Pushover,
    /// A check is running for this form; its outcome comes as `Setup`.
    Checking(Box<FlowState>, String),
    /// The bot is known: waiting for `/start`.
    TelegramWaiting {
        name: String,
        api: String,
        token: store::Secret,
        bot: String,
        until: Instant,
    },
    /// An error step was shown; any answer goes back to this form.
    Again(Box<FlowState>),
}

struct Flow {
    at: Instant,
    state: FlowState,
}

/// A message remembered for its answer.
struct SentRec {
    channel: String,
    key: String,
    message: Message,
    at: Instant,
    answered: bool,
}

struct Running {
    task: JoinHandle<()>,
    signature: u64,
}

struct SenderTask {
    jobs: mpsc::Sender<Job>,
    task: JoinHandle<()>,
}

/// A web service's requests, sent one at a time.
struct RequesterTask {
    calls: mpsc::Sender<service::Call>,
    task: JoinHandle<()>,
}

/// A Pushover emergency whose receipt is read while it waits.
struct Watch {
    channel: String,
    receipt: String,
    /// When it is read next, and how often it was read.
    next: Instant,
    reads: usize,
    /// When it is let go, acknowledged or not.
    until: Instant,
    /// A read is under way.
    reading: bool,
}

struct Module {
    notifier: Notifier,
    dir: PathBuf,
    urls: Urls,
    tx: mpsc::Sender<Incoming>,
    side: mpsc::Sender<Side>,
    store: Store,
    secrets: SecretStore,
    broken: Option<String>,
    /// HTTPS, with the machine's roots: held while something needs it.
    client: Option<Arc<Client>>,
    senders: HashMap<String, SenderTask>,
    requesters: HashMap<String, RequesterTask>,
    listeners: HashMap<String, Running>,
    listen_problems: HashMap<String, String>,
    delivery_problems: HashMap<String, String>,
    /// Matrix channels whose room was encrypted, or left.
    closed: HashMap<String, String>,
    flows: HashMap<String, Flow>,
    /// Names given in set-up, until the module restarts (never written).
    names: HashMap<String, String>,
    sent: VecDeque<SentRec>,
    /// Pushover's emergencies waiting for an acknowledgement.
    receipts: Vec<Watch>,
    health: Option<Health>,
}

fn kind_name(s: &Service) -> &'static str {
    match s {
        Service::Telegram { .. } => "Telegram",
        Service::Slack { .. } => "Slack",
        Service::Teams { .. } => "Microsoft Teams",
        Service::Matrix { .. } => "Matrix",
        Service::Email { .. } => "Email",
        Service::Webhook { .. } => "Web request",
        Service::Api { .. } => "Web service",
        Service::Ntfy { .. } => "ntfy",
        Service::Pushover { .. } => "Pushover",
    }
}

fn id_prefix(s: &Service) -> &'static str {
    match s {
        Service::Telegram { .. } => "telegram",
        Service::Slack { .. } => "slack",
        Service::Teams { .. } => "teams",
        Service::Matrix { .. } => "matrix",
        Service::Email { .. } => "email",
        Service::Webhook { .. } => "webhook",
        Service::Api { .. } => "web",
        Service::Ntfy { .. } => "ntfy",
        Service::Pushover { .. } => "pushover",
    }
}

fn telegram_key(api: &str, bot: &str) -> String {
    format!("telegram:{api}:{bot}")
}

fn matrix_key(base: &str, user: &str) -> String {
    format!("matrix:{base}:{user}")
}

fn slack_key(team: &str) -> String {
    format!("slack:{team}")
}

/// An ntfy stream's key: the server, and the first channel it serves (the
/// topics and the login are secrets and stay out of it).
fn ntfy_key(server: &str, channel: &str) -> String {
    format!("ntfy:{server}:{channel}")
}

impl Module {
    fn new(
        dir: PathBuf,
        notifier: Notifier,
        urls: Urls,
        tx: mpsc::Sender<Incoming>,
        side: mpsc::Sender<Side>,
    ) -> Module {
        let (store, secrets, broken) = match store::load(&dir) {
            Ok((s, k)) => (s, k, None),
            Err(e) => (Store::default(), SecretStore::default(), Some(e)),
        };
        Module {
            notifier,
            dir,
            urls,
            tx,
            side,
            store,
            secrets,
            broken,
            client: None,
            senders: HashMap::new(),
            requesters: HashMap::new(),
            listeners: HashMap::new(),
            listen_problems: HashMap::new(),
            delivery_problems: HashMap::new(),
            closed: HashMap::new(),
            flows: HashMap::new(),
            names: HashMap::new(),
            sent: VecDeque::new(),
            receipts: Vec::new(),
            health: None,
        }
    }

    fn client(&mut self) -> Arc<Client> {
        self.client
            .get_or_insert_with(|| {
                Arc::new(Client::with_extra_roots(
                    Vec::new(),
                    self.urls.extra_roots.clone(),
                ))
            })
            .clone()
    }

    fn start(&mut self) {
        let channels = self.store.channels.clone();
        for ch in &channels {
            self.announce(ch);
            self.start_sender(ch);
        }
        self.refresh_listeners();
        self.report_health();
    }

    fn stop_tasks(&mut self) {
        for (_, s) in self.senders.drain() {
            s.task.abort();
        }
        for (_, l) in self.listeners.drain() {
            l.task.abort();
        }
    }

    fn secrets_of(&self, id: &str) -> Secrets {
        self.secrets.secrets.get(id).cloned().unwrap_or_default()
    }

    fn save(&self) {
        if let Err(e) = store::save(&self.dir, &self.store, &self.secrets) {
            tracing::warn!("the channels cannot be written: {e}");
        }
    }

    fn start_sender(&mut self, ch: &Channel) {
        if let Some(old) = self.senders.remove(&ch.id) {
            old.task.abort();
        }
        if matches!(ch.service, Service::Api { .. }) {
            if let Some(old) = self.requesters.remove(&ch.id) {
                old.task.abort();
            }
            let (calls, rx) = mpsc::channel(QUEUE);
            let s = self.secrets_of(&ch.id);
            let task = tokio::spawn(service::requester(
                ch.id.clone(),
                s.url.get().to_owned(),
                s.header.get().to_owned(),
                self.client(),
                rx,
                self.notifier.clone(),
            ));
            self.requesters
                .insert(ch.id.clone(), RequesterTask { calls, task });
            return;
        }
        let (jobs, rx) = mpsc::channel(QUEUE);
        let task = tokio::spawn(sender(
            ch.clone(),
            self.secrets_of(&ch.id),
            self.client(),
            self.urls.clone(),
            rx,
            self.notifier.clone(),
            self.tx.clone(),
        ));
        self.senders.insert(ch.id.clone(), SenderTask { jobs, task });
    }

    /// The listeners the channels and the waiting set-ups need.
    fn wanted(&self) -> HashMap<String, Want> {
        let mut out: HashMap<String, Want> = HashMap::new();
        for ch in &self.store.channels {
            let s = self.secrets_of(&ch.id);
            match &ch.service {
                Service::Telegram { api, bot, .. } => {
                    out.insert(
                        telegram_key(api, bot),
                        Want::Telegram {
                            api: api.clone(),
                            token: s.token.get().to_owned(),
                        },
                    );
                }
                Service::Slack {
                    team, webhook: false, ..
                } if !s.app_token.is_empty() => {
                    out.insert(
                        slack_key(team),
                        Want::Slack {
                            app_token: s.app_token.get().to_owned(),
                        },
                    );
                }
                Service::Matrix {
                    homeserver,
                    room,
                    user,
                    ..
                } if !self.closed.contains_key(&ch.id) => {
                    let w = out
                        .entry(matrix_key(homeserver, user))
                        .or_insert_with(|| Want::Matrix {
                            base: homeserver.clone(),
                            token: s.token.get().to_owned(),
                            user: user.clone(),
                            rooms: Vec::new(),
                        });
                    if let Want::Matrix { rooms, .. } = w
                        && !rooms.contains(room)
                    {
                        rooms.push(room.clone());
                        rooms.sort();
                    }
                }
                Service::Ntfy {
                    server,
                    user,
                    answers: true,
                    ..
                } if !s.reply_topic.is_empty() => {
                    let auth = ntfy::auth(s.token.get(), user, s.password.get());
                    let reply = s.reply_topic.get().to_owned();
                    // One stream for every channel on the server with the
                    // same login; its key names the first of them.
                    let same = out.values_mut().find_map(|w| match w {
                        Want::Ntfy {
                            server: sv,
                            auth: a,
                            topics,
                        } if sv == server && *a == auth => Some(topics),
                        _ => None,
                    });
                    match same {
                        Some(topics) => {
                            if !topics.contains(&reply) {
                                topics.push(reply);
                                topics.sort();
                            }
                        }
                        None => {
                            out.insert(
                                ntfy_key(server, &ch.id),
                                Want::Ntfy {
                                    server: server.clone(),
                                    auth,
                                    topics: vec![reply],
                                },
                            );
                        }
                    }
                }
                _ => {}
            }
        }
        for f in self.flows.values() {
            if let FlowState::TelegramWaiting { api, token, bot, .. } = &f.state {
                out.entry(telegram_key(api, bot))
                    .or_insert_with(|| Want::Telegram {
                        api: api.clone(),
                        token: token.get().to_owned(),
                    });
            }
        }
        out
    }

    fn refresh_listeners(&mut self) {
        let wanted = self.wanted();
        let gone: Vec<String> = self
            .listeners
            .iter()
            .filter(|(k, r)| wanted.get(*k).map(signature) != Some(r.signature))
            .map(|(k, _)| k.clone())
            .collect();
        for k in gone {
            if let Some(r) = self.listeners.remove(&k) {
                r.task.abort();
            }
            self.listen_problems.remove(&k);
        }
        for (key, w) in wanted {
            if self.listeners.contains_key(&key) {
                continue;
            }
            let client = self.client();
            let tx = self.tx.clone();
            let sig = signature(&w);
            let k = key.clone();
            let task = match w {
                Want::Telegram { api, token } => tokio::spawn(telegram_listen(client, api, token, k, tx)),
                Want::Slack { app_token } => {
                    tokio::spawn(slack::listen(client, self.urls.slack.clone(), app_token, k, tx))
                }
                Want::Matrix {
                    base,
                    token,
                    user,
                    rooms,
                } => tokio::spawn(matrix_listen(client, base, token, user, rooms, k, tx)),
                Want::Ntfy { server, auth, topics } => {
                    tokio::spawn(ntfy::listen(client, server, auth, topics, k, tx))
                }
            };
            self.listeners.insert(key, Running { task, signature: sig });
        }
        // With nothing to send, hear or set up, the roots are let go.
        if self.store.channels.is_empty() && self.flows.is_empty() {
            self.client = None;
        }
    }

    // ------------------------------------------------------------ devices

    fn device(&self, ch: &Channel) -> Device {
        if let Service::Api { host } = &ch.service {
            return Device::new(
                ch.id.clone(),
                vec![Identifier::new("vendor", format!("messages:{}", ch.id))],
                Availability::Online,
                vec![Part::new("main", vec![PartCapability::new(service::CAPABILITY)])],
            )
            .maker("Web service")
            .model("Requests from rules")
            .kind("web_service")
            .service(true)
            .suggested_name(self.names.get(&ch.id).cloned())
            .description(format!(
                "Rules send web requests to {host}; its address and secret header stay in this module."
            ));
        }
        let (model, description, features): (&str, String, &[&str]) = match &ch.service {
            Service::Telegram { chat_name, bot, .. } => (
                "Bot chat",
                format!(
                    "Messages go to the Telegram chat {chat_name} through the bot @{bot}; its buttons, replies and commands come back."
                ),
                &["buttons", "replies", "commands"],
            ),
            Service::Slack {
                channel_name,
                team,
                webhook: false,
                ..
            } => (
                "App in a channel",
                format!("Messages go to {channel_name} in the Slack workspace {team}; its buttons come back over Socket Mode."),
                &["buttons"],
            ),
            Service::Slack { webhook: true, .. } => (
                "Incoming webhook",
                "Messages go to a Slack channel through an incoming webhook; buttons are written out and nothing comes back."
                    .into(),
                &[],
            ),
            Service::Teams { host } => (
                "Workflows webhook",
                format!(
                    "Messages go to a Teams channel through a Workflows webhook at {host}; buttons are written out and nothing comes back."
                ),
                &[],
            ),
            Service::Matrix {
                room_name, user, ..
            } => (
                "Room",
                format!(
                    "Messages go to the Matrix room {room_name} as {user}; a reply with a button's number or words answers. Rooms with end-to-end encryption are not used."
                ),
                &["replies"],
            ),
            Service::Email { to, host, .. } => (
                "SMTP submission",
                format!(
                    "Messages go by email to {} through {host}; buttons are written out and nothing comes back.",
                    to.join(", ")
                ),
                &[],
            ),
            Service::Api { .. } => ("", String::new(), &[]),
            Service::Webhook { method, host, .. } => (
                if *method == Method::Get { "GET to an address" } else { "POST to an address" },
                format!("Messages go as a web request to {host}; buttons are written out and nothing comes back."),
                &[],
            ),
            Service::Ntfy {
                server, answers, ..
            } => {
                let host = forms::host_of(server);
                if *answers {
                    (
                        "Topic",
                        format!(
                            "Messages go to an ntfy topic on {host}; its buttons' answers come back through a reply topic."
                        ),
                        &["buttons"],
                    )
                } else {
                    (
                        "Topic",
                        format!(
                            "Messages go to an ntfy topic on {host}; buttons are written out and nothing comes back."
                        ),
                        &[],
                    )
                }
            }
            Service::Pushover { device, emergency } => {
                let to = if device.is_empty() {
                    "all of the user's devices".to_owned()
                } else {
                    format!("the devices {}", device.replace(',', ", "))
                };
                let important = if *emergency {
                    format!(
                        "important ones are emergencies, repeated every {} s for {} minutes until acknowledged, and the acknowledgement answers",
                        pushover::RETRY_S,
                        pushover::EXPIRE_S / 60
                    )
                } else {
                    "important ones go with high priority".to_owned()
                };
                (
                    "Application",
                    format!("Messages go through Pushover to {to}, with their buttons written out; {important}."),
                    &[],
                )
            }
        };
        let mut features = features.to_vec();
        if attaches(&ch.service) {
            features.push(PICTURES);
        }
        Device::new(
            ch.id.clone(),
            vec![Identifier::new("vendor", format!("messages:{}", ch.id))],
            Availability::Online,
            vec![Part::new(
                "main",
                vec![PartCapability::new(CAPABILITY).with_features(&features)],
            )],
        )
        .maker(kind_name(&ch.service))
        .model(model)
        .kind("message_channel")
        .service(true)
        .suggested_name(self.names.get(&ch.id).cloned())
        .description(description)
    }

    fn announce(&self, ch: &Channel) {
        self.notifier.device(self.device(ch));
    }

    fn channel(&self, id: &str) -> Option<&Channel> {
        self.store.channels.iter().find(|c| c.id == id)
    }

    fn report_health(&mut self) {
        let mut problems = Vec::new();
        if let Some(b) = &self.broken {
            problems.push(format!("{b}; fix or remove the file, then restart the module."));
        }
        let name = |id: &str| {
            self.store
                .channels
                .iter()
                .find(|c| c.id == id)
                .map(|c| format!("{} ({id})", kind_name(&c.service)))
                .unwrap_or_else(|| id.to_owned())
        };
        let mut lines: Vec<String> = Vec::new();
        for (k, p) in &self.listen_problems {
            let who = k.split(':').next().unwrap_or_default();
            let service = match who {
                "telegram" => "Telegram",
                "slack" => "Slack",
                "ntfy" => "ntfy",
                _ => "Matrix",
            };
            lines.push(format!("{service}: {p}."));
        }
        for (id, p) in &self.delivery_problems {
            lines.push(format!("{}: {p}.", name(id)));
        }
        for (id, p) in &self.closed {
            lines.push(format!("{}: {p}.", name(id)));
        }
        lines.sort();
        problems.extend(lines);
        let h = if problems.is_empty() {
            Health::ok().detail(match self.store.channels.len() {
                0 => "No channel added yet.".into(),
                1 => "1 channel, ready.".into(),
                n => format!("{n} channels, ready."),
            })
        } else {
            Health::new(HealthState::Degraded).detail(problems.join(" "))
        };
        if self.health.as_ref() != Some(&h) {
            self.notifier.health(h.clone());
            self.health = Some(h);
        }
    }

    // ------------------------------------------------------------ the loop

    async fn run(&mut self, mut requests: mpsc::Receiver<Request>, mut incoming: mpsc::Receiver<Incoming>) {
        loop {
            let wake = self.next_wake();
            tokio::select! {
                r = requests.recv() => match r {
                    Some(r) => {
                        if self.handle(r) {
                            break;
                        }
                    }
                    None => break,
                },
                Some(i) = incoming.recv() => self.on_incoming(i),
                _ = tokio::time::sleep_until(wake.unwrap_or_else(Instant::now)), if wake.is_some() => self.tick(),
            }
        }
        tracing::info!("stopped");
    }

    /// The next moment a set-up stops waiting for `/start`, or a receipt is
    /// read.
    fn next_wake(&self) -> Option<Instant> {
        let flows = self.flows.values().filter_map(|f| match &f.state {
            FlowState::TelegramWaiting { until, .. } => Some(*until),
            _ => None,
        });
        let receipts = self.receipts.iter().filter(|w| !w.reading).map(|w| w.next);
        flows.chain(receipts).min()
    }

    /// Reads the receipts that are due, each on a task of its own; what
    /// they say comes back as `Receipt`.
    fn read_receipts(&mut self, now: Instant) {
        self.receipts.retain(|w| w.until > now);
        let due: Vec<(String, String)> = self
            .receipts
            .iter_mut()
            .filter(|w| !w.reading && w.next <= now)
            .map(|w| {
                w.reading = true;
                (w.channel.clone(), w.receipt.clone())
            })
            .collect();
        for (channel, receipt) in due {
            let client = self.client();
            let api = self.urls.pushover.clone();
            let token = self.secrets_of(&channel).token.get().to_owned();
            let tx = self.tx.clone();
            tokio::spawn(async move {
                let outcome = pushover::receipt(&client, &api, &token, &receipt).await;
                let _ = tx
                    .send(Incoming::Receipt {
                        channel,
                        receipt,
                        outcome,
                    })
                    .await;
            });
        }
    }

    /// A receipt's answer: an acknowledgement answers the message.
    fn on_receipt(
        &mut self,
        channel: &str,
        receipt: &str,
        outcome: Result<pushover::Receipt, pushover::ReceiptError>,
    ) {
        let Some(i) = self
            .receipts
            .iter()
            .position(|w| w.channel == channel && w.receipt == receipt)
        else {
            return;
        };
        let done = match outcome {
            Ok(pushover::Receipt::Waiting) => false,
            Ok(pushover::Receipt::Expired) => {
                tracing::info!("{channel}: an emergency expired without an acknowledgement");
                true
            }
            Ok(pushover::Receipt::Acknowledged { device }) => {
                self.acknowledged(channel, receipt, &device);
                true
            }
            Err((gone, why)) => {
                tracing::info!("{channel}: a receipt: {why}");
                gone
            }
        };
        if done {
            self.receipts.remove(i);
        } else if let Some(w) = self.receipts.get_mut(i) {
            w.reading = false;
            w.reads += 1;
            w.next = Instant::now() + pushover::receipt_pause(w.reads);
        }
    }

    /// An emergency acknowledged: a message with one button is answered
    /// with it; otherwise the answer is no button's.
    fn acknowledged(&mut self, channel: &str, receipt: &str, device: &str) {
        let Some(rec) = self
            .sent
            .iter_mut()
            .find(|r| r.channel == channel && r.key == receipt)
        else {
            return;
        };
        if std::mem::replace(&mut rec.answered, true) {
            return;
        }
        let (button, text) = match rec.message.buttons.as_slice() {
            [only] => (1, only.clone()),
            _ => (0, ACKNOWLEDGED.to_owned()),
        };
        let reference = rec.message.reference.clone();
        let by = if device.is_empty() { "Pushover" } else { device };
        self.answered(channel, button, &text, by, &reference);
    }

    fn tick(&mut self) {
        let now = Instant::now();
        self.read_receipts(now);
        let ended: Vec<String> = self
            .flows
            .iter()
            .filter(|(_, f)| matches!(&f.state, FlowState::TelegramWaiting { until, .. } if *until <= now))
            .map(|(k, _)| k.clone())
            .collect();
        for id in ended {
            if let Some(f) = self.flows.get_mut(&id) {
                f.state = FlowState::Again(Box::new(FlowState::Telegram));
                f.at = now;
            }
            self.notifier.setup_updated(SetupStep::new(id, Step::error(
                    "No /start came",
                    Some("Nothing was sent to the bot within 10 minutes. Try again, and send /start to the bot in the chat that is to get the messages.".into()),
                )));
        }
        self.refresh_listeners();
    }

    // ------------------------------------------------------------ requests from the core

    /// Answers a request. Returns true on shutdown.
    fn handle(&mut self, req: Request) -> bool {
        match req {
            Request::Command { params, reply } => {
                let _ = reply.send(self.command(params));
            }
            Request::OperationStart { reply, .. } => {
                let _ = reply.send(Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "the messages module has no long operations",
                )));
            }
            Request::OperationCancel { reply, .. } => {
                let _ = reply.send(Ok(()));
            }
            Request::SetupStart { params, reply } => {
                let _ = reply.send(self.setup_start(params));
            }
            Request::SetupStep { params, reply } => {
                let step = self.setup_step(params);
                let _ = reply.send(Ok(step));
                self.refresh_listeners();
            }
            Request::RemoveDevice { device, reply } => {
                let _ = reply.send(self.remove(&device));
            }
            Request::Backup { folder, reply } => {
                let r = homesm_modkit::copy_for_backup(&self.dir, &folder)
                    .map_err(|e| RpcError::new(code::INTERNAL, format!("backup failed: {e}")));
                let _ = reply.send(r);
            }
            Request::Shutdown { reason } => {
                tracing::info!("shutting down ({reason:?})");
                return true;
            }
            other => other.refuse(),
        }
        false
    }

    fn command(&mut self, p: homesm_protocol::CommandParams) -> Result<(), RpcError> {
        let Some(ch) = self.channel(&p.device) else {
            return Err(RpcError::new(
                code::UNKNOWN_DEVICE,
                format!("no device {}", p.device),
            ));
        };
        if matches!(ch.service, Service::Api { .. }) {
            if p.part != "main" || p.capability != service::CAPABILITY || p.command != service::COMMAND {
                return Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "a web service takes only web_request.request on its part main",
                ));
            }
            if p.deadline_ms == 0 {
                return Err(RpcError::new(code::DEADLINE_PASSED, "the deadline has passed"));
            }
            let deadline = Instant::now() + Duration::from_millis(p.deadline_ms.clamp(1000, MAX_DEADLINE_MS));
            let call = service::call_from(&p.op, deadline, &p.args)
                .map_err(|e| RpcError::new(code::INVALID_ARGUMENTS, e))?;
            let r = self
                .requesters
                .get(&p.device)
                .ok_or_else(|| RpcError::new(code::NOT_READY, "the web service is not ready"))?;
            return r.calls.try_send(call).map_err(|_| {
                RpcError::new(
                    code::LIMIT,
                    format!("{QUEUE} requests are waiting for this web service already"),
                )
            });
        }
        if p.part != "main" || p.capability != CAPABILITY || p.command != "send" {
            return Err(RpcError::new(
                code::UNSUPPORTED_COMMAND,
                format!("a channel takes only {CAPABILITY}.send on its part main"),
            ));
        }
        let message = Message::from_args(&p.args).map_err(|e| RpcError::new(code::INVALID_ARGUMENTS, e))?;
        if p.deadline_ms == 0 {
            return Err(RpcError::new(code::DEADLINE_PASSED, "the deadline has passed"));
        }
        if let Some(why) = self.closed.get(&p.device) {
            let why = why.clone();
            self.notifier
                .operation(Operation::new(&p.op, OpState::Failed).error(why));
            return Ok(());
        }
        let deadline = Instant::now() + Duration::from_millis(p.deadline_ms.clamp(1000, MAX_DEADLINE_MS));
        let s = self
            .senders
            .get(&p.device)
            .ok_or_else(|| RpcError::new(code::NOT_READY, "the channel is not ready"))?;
        s.jobs
            .try_send(Job {
                op: p.op,
                deadline,
                message,
            })
            .map_err(|_| {
                RpcError::new(
                    code::LIMIT,
                    format!("{QUEUE} messages are waiting for this channel already"),
                )
            })
    }

    fn remove(&mut self, id: &str) -> Result<(), RpcError> {
        let before = self.store.channels.len();
        self.store.channels.retain(|c| c.id != id);
        if self.store.channels.len() == before {
            return Err(RpcError::new(code::UNKNOWN_DEVICE, format!("no device {id}")));
        }
        self.secrets.secrets.remove(id);
        if let Some(s) = self.senders.remove(id) {
            s.task.abort();
        }
        if let Some(r) = self.requesters.remove(id) {
            r.task.abort();
        }
        self.names.remove(id);
        self.delivery_problems.remove(id);
        self.closed.remove(id);
        self.sent.retain(|r| r.channel != id);
        self.receipts.retain(|w| w.channel != id);
        self.save();
        self.notifier.removed(id);
        self.refresh_listeners();
        self.report_health();
        tracing::info!("removed {id}");
        Ok(())
    }

    // ------------------------------------------------------------ what was heard

    fn on_incoming(&mut self, i: Incoming) {
        match i {
            Incoming::Heard { listener, event } => self.heard(listener, event),
            Incoming::Listening { key, problem } => {
                if !self.listeners.contains_key(&key) {
                    return;
                }
                match problem {
                    Some(p) => {
                        tracing::info!("{key}: {p}");
                        self.listen_problems.insert(key, p);
                    }
                    None => {
                        self.listen_problems.remove(&key);
                    }
                }
                self.report_health();
            }
            Incoming::Sent {
                channel,
                key,
                message,
            } => {
                let now = Instant::now();
                while self.sent.len() >= SENT_KEPT
                    || self
                        .sent
                        .front()
                        .is_some_and(|r| now.duration_since(r.at) > SENT_AGE)
                {
                    self.sent.pop_front();
                }
                let emergency = self
                    .channel(&channel)
                    .is_some_and(|c| matches!(c.service, Service::Pushover { .. }));
                if emergency {
                    if self.receipts.len() >= MAX_RECEIPTS {
                        tracing::info!(
                            "{MAX_RECEIPTS} emergencies wait already: the oldest's receipt is no longer read"
                        );
                        self.receipts.remove(0);
                    }
                    self.receipts.push(Watch {
                        channel: channel.clone(),
                        receipt: key.clone(),
                        next: now + pushover::receipt_pause(0),
                        reads: 0,
                        until: now + RECEIPT_WATCH,
                        reading: false,
                    });
                }
                self.sent.push_back(SentRec {
                    channel,
                    key,
                    message,
                    at: now,
                    answered: false,
                });
            }
            Incoming::Receipt {
                channel,
                receipt,
                outcome,
            } => self.on_receipt(&channel, &receipt, outcome),
            Incoming::Delivery { channel, problem } => {
                match problem {
                    Some(p) => {
                        self.delivery_problems.insert(channel, p);
                    }
                    None => {
                        self.delivery_problems.remove(&channel);
                    }
                }
                self.report_health();
            }
            Incoming::Setup { flow, outcome } => self.on_setup(&flow, outcome),
        }
    }

    /// The channel a listener's chat or room belongs to.
    fn channel_for(&self, listener: &Listener, place: &str) -> Option<Channel> {
        self.store
            .channels
            .iter()
            .find(|c| match (&c.service, listener) {
                (Service::Telegram { api, bot, chat, .. }, Listener::Telegram(k)) => {
                    *k == telegram_key(api, bot) && chat.to_string() == place
                }
                (
                    Service::Slack {
                        team,
                        channel,
                        webhook: false,
                        ..
                    },
                    Listener::Slack(k),
                ) => *k == slack_key(team) && channel == place,
                (
                    Service::Matrix {
                        homeserver,
                        user,
                        room,
                        ..
                    },
                    Listener::Matrix(k),
                ) => *k == matrix_key(homeserver, user) && room == place,
                _ => false,
            })
            .cloned()
    }

    fn answered(&self, channel: &str, button: usize, text: &str, by: &str, reference: &str) {
        let data: BTreeMap<String, Data> = [
            ("button".to_owned(), Data::Number(button as f64)),
            ("text".to_owned(), Data::Text(text.to_owned())),
            ("by".to_owned(), Data::Text(by.to_owned())),
            ("reference".to_owned(), Data::Text(reference.to_owned())),
        ]
        .into_iter()
        .collect();
        tracing::info!("{channel}: answered with button {button}");
        self.notifier
            .event(channel, "main", CAPABILITY, "answered", Some(data));
    }

    /// The remembered message an answer in words is for: the one it
    /// replies to, else the channel's last one with buttons that is open
    /// and recent.
    fn words_target(&mut self, channel: &str, reply_to: Option<&str>) -> Option<&mut SentRec> {
        match reply_to {
            Some(k) => self.sent.iter_mut().find(|r| r.channel == channel && r.key == k),
            None => self.sent.iter_mut().rev().find(|r| {
                r.channel == channel
                    && !r.answered
                    && !r.message.buttons.is_empty()
                    && r.at.elapsed() < WORDS_WINDOW
            }),
        }
    }

    fn words(&mut self, channel: &str, reply_to: Option<&str>, text: &str, by: &str) {
        let Some(rec) = self.words_target(channel, reply_to) else {
            return;
        };
        let button = text::button_of_reply(text, &rec.message.buttons);
        // Words that are none of the buttons answer only as a reply.
        if button == 0 && reply_to.is_none() {
            return;
        }
        if rec.answered && button > 0 {
            return;
        }
        if button > 0 {
            rec.answered = true;
        }
        let reference = rec.message.reference.clone();
        let label = if button > 0 {
            rec.message.buttons[button - 1].clone()
        } else {
            text.to_owned()
        };
        self.answered(channel, button, &label, by, &reference);
    }

    fn heard(&mut self, listener: Listener, event: Heard) {
        match event {
            Heard::Telegram(telegram::Event::Start { chat, chat_name }) => {
                self.telegram_start(&listener, chat, chat_name)
            }
            Heard::Telegram(telegram::Event::Press {
                query,
                chat,
                message,
                button,
                reference,
                by,
            }) => {
                let Some(ch) = self.channel_for(&listener, &chat.to_string()) else {
                    return;
                };
                let rec = self
                    .sent
                    .iter_mut()
                    .find(|r| r.channel == ch.id && r.key == message.to_string());
                let (label, reference, again) = match rec {
                    Some(r) => {
                        let again = r.answered;
                        r.answered = true;
                        let label = r.message.buttons.get(button - 1).cloned().unwrap_or_default();
                        let reference = if reference.is_empty() {
                            r.message.reference.clone()
                        } else {
                            reference
                        };
                        (label, reference, again)
                    }
                    None => (String::new(), reference, false),
                };
                if let Service::Telegram { api, .. } = &ch.service {
                    let job = Side::TelegramPressed {
                        client: self.client(),
                        api: api.clone(),
                        token: self.secrets_of(&ch.id).token.get().to_owned(),
                        query,
                        chat,
                        message,
                        label: label.clone(),
                    };
                    let _ = self.side.try_send(job);
                }
                if !again {
                    self.answered(&ch.id, button, &label, &by, &reference);
                }
            }
            Heard::Telegram(telegram::Event::Command { chat, word, args, by }) => {
                if let Some(ch) = self.channel_for(&listener, &chat.to_string()) {
                    let mut data: BTreeMap<String, Data> = [
                        ("text".to_owned(), Data::Text(word.clone())),
                        ("by".to_owned(), Data::Text(by)),
                    ]
                    .into_iter()
                    .collect();
                    if !args.is_empty() {
                        data.insert("args".to_owned(), Data::Text(args));
                    }
                    tracing::info!("{}: the command /{word}", ch.id);
                    self.notifier
                        .event(&ch.id, "main", CAPABILITY, "command", Some(data));
                }
            }
            Heard::Telegram(telegram::Event::Words {
                chat,
                reply_to,
                text,
                by,
            }) => {
                if let Some(ch) = self.channel_for(&listener, &chat.to_string()) {
                    let reply_to = reply_to.map(|r| r.to_string());
                    self.words(&ch.id, reply_to.as_deref(), &text, &by);
                }
            }
            Heard::Slack(press) => {
                let Some(ch) = self.channel_for(&listener, &press.channel) else {
                    return;
                };
                let again = match self
                    .sent
                    .iter_mut()
                    .find(|r| r.channel == ch.id && r.key == press.ts)
                {
                    Some(r) => std::mem::replace(&mut r.answered, true),
                    None => false,
                };
                if again {
                    return;
                }
                self.answered(&ch.id, press.button, &press.label, &press.by, &press.reference);
                let job = Side::SlackAnswered {
                    client: self.client(),
                    api: self.urls.slack.clone(),
                    token: self.secrets_of(&ch.id).token.get().to_owned(),
                    press,
                };
                let _ = self.side.try_send(job);
            }
            Heard::Matrix(matrix::Event::Words {
                room,
                reply_to,
                text,
                by,
            }) => {
                if let Some(ch) = self.channel_for(&listener, &room) {
                    self.words(&ch.id, reply_to.as_deref(), &text, &by);
                }
            }
            Heard::Matrix(matrix::Event::Encrypted { room }) => {
                if let Some(ch) = self.channel_for(&listener, &room) {
                    self.closed.insert(
                        ch.id.clone(),
                        "the room was encrypted end to end, and this module sends only to rooms without encryption: remove the channel and add a room without it".into(),
                    );
                    self.refresh_listeners();
                    self.report_health();
                }
            }
            Heard::Ntfy(a) => self.ntfy_answer(&listener, a),
            Heard::Matrix(matrix::Event::Left { room }) => {
                if let Some(ch) = self.channel_for(&listener, &room) {
                    self.closed.insert(
                        ch.id.clone(),
                        "the account is no longer in the room: invite it again, remove the channel and add it again".into(),
                    );
                    self.refresh_listeners();
                    self.report_health();
                }
            }
        }
    }

    /// A button's answer on an ntfy reply topic: it counts when it names a
    /// message of the channel whose reply topic it came on, once.
    fn ntfy_answer(&mut self, listener: &Listener, a: ntfy::Answer) {
        let Listener::Ntfy(key) = listener else { return };
        // The key is `ntfy:<server>:<channel>`, and a channel's id has no `:`.
        let heard_on = key
            .rsplit_once(':')
            .and_then(|(rest, _)| rest.strip_prefix("ntfy:"));
        let Some(ch) = self
            .store
            .channels
            .iter()
            .find(|c| match &c.service {
                Service::Ntfy { server, .. } => {
                    heard_on == Some(server.as_str()) && self.secrets_of(&c.id).reply_topic.get() == a.topic
                }
                _ => false,
            })
            .map(|c| c.id.clone())
        else {
            return;
        };
        let Some(rec) = self.sent.iter_mut().find(|r| r.channel == ch && r.key == a.key) else {
            return;
        };
        let Some(label) = rec.message.buttons.get(a.button - 1).cloned() else {
            return;
        };
        if std::mem::replace(&mut rec.answered, true) {
            return;
        }
        let reference = rec.message.reference.clone();
        self.answered(&ch, a.button, &label, "ntfy", &reference);
    }

    // ------------------------------------------------------------ set-up

    fn open(&mut self, state: FlowState) -> String {
        self.flows.retain(|_, f| f.at.elapsed() < FLOW_TTL);
        if self.flows.len() >= MAX_FLOWS
            && let Some(oldest) = self
                .flows
                .iter()
                .min_by_key(|(_, f)| f.at)
                .map(|(k, _)| k.clone())
        {
            self.flows.remove(&oldest);
        }
        let id = format!("f_{}", homesm_base::ids::random(10));
        self.flows.insert(
            id.clone(),
            Flow {
                at: Instant::now(),
                state,
            },
        );
        id
    }

    fn set_flow(&mut self, flow_id: &str, state: FlowState) {
        if let Some(f) = self.flows.get_mut(flow_id) {
            f.state = state;
            f.at = Instant::now();
        }
    }

    fn setup_start(&mut self, p: SetupStartParams) -> Result<SetupStep, RpcError> {
        let ended = |title: &str, text: String| {
            SetupStep::new(
                format!("f_{}", homesm_base::ids::random(10)),
                Step::error(title, Some(text)),
            )
        };
        if let Some(why) = &self.broken {
            return Ok(ended("The channels cannot be read", why.clone()));
        }
        let state = match p.flow.as_str() {
            "telegram" => FlowState::Telegram,
            "slack" => FlowState::SlackChoose,
            "teams" => FlowState::Teams,
            "matrix" => FlowState::Matrix,
            "email" => FlowState::Email,
            "webhook" => FlowState::Webhook,
            "web_service" => FlowState::WebService,
            "ntfy" => FlowState::Ntfy,
            "pushover" => FlowState::Pushover,
            other => {
                return Err(RpcError::new(
                    code::INVALID_PARAMS,
                    format!(
                        "no set-up flow {other}: telegram, slack, teams, matrix, email, webhook, web_service, ntfy, pushover"
                    ),
                ));
            }
        };
        if self.store.channels.len() >= MAX_CHANNELS {
            return Ok(ended(
                "No more channels",
                format!("The module keeps at most {MAX_CHANNELS} channels. Remove one first."),
            ));
        }
        let step = forms::step(&state, None, &Map::new());
        let flow_id = self.open(state);
        Ok(SetupStep::new(flow_id, step))
    }

    fn setup_step(&mut self, p: SetupStepParams) -> SetupStep {
        let flow_id = p.flow_id.clone();
        let Some(flow) = self.flows.get(&flow_id) else {
            return SetupStep::new(
                flow_id,
                Step::error(
                    "This conversation has ended",
                    Some("Start it again from the module's page.".into()),
                ),
            );
        };
        let state = flow.state.clone();
        let input = &p.input;
        let step = match state {
            FlowState::Again(form) => {
                let form = *form;
                let step = forms::step(&form, None, &Map::new());
                self.set_flow(&flow_id, form);
                step
            }
            FlowState::Checking(_, ref title) => forms::waiting(title, "This takes a few seconds."),
            FlowState::TelegramWaiting { ref bot, .. } => forms::waiting_for_start(bot),
            FlowState::SlackChoose => {
                let next = match input.get("choice").and_then(Value::as_str) {
                    Some("webhook") => FlowState::SlackWebhook,
                    Some("app") => FlowState::SlackBot,
                    _ => {
                        return SetupStep::new(
                            flow_id,
                            forms::step(&FlowState::SlackChoose, None, &Map::new()),
                        );
                    }
                };
                let step = forms::step(&next, None, &Map::new());
                self.set_flow(&flow_id, next);
                step
            }
            form => match forms::read(&form, input, &self.store) {
                Ok(check) => {
                    let title = check.title();
                    let client = self.client();
                    let tx = self.tx.clone();
                    let urls = self.urls.clone();
                    let flow = flow_id.clone();
                    tokio::spawn(async move {
                        let outcome = check.run(&client, &urls).await;
                        let _ = tx.send(Incoming::Setup { flow, outcome }).await;
                    });
                    self.set_flow(&flow_id, FlowState::Checking(Box::new(form), title.clone()));
                    forms::waiting(&title, "This takes a few seconds.")
                }
                Err(note) => forms::step(&form, Some(note), input),
            },
        };
        SetupStep::new(flow_id, step)
    }

    fn on_setup(&mut self, flow_id: &str, outcome: SetupOutcome) {
        let Some(FlowState::Checking(form, _)) = self.flows.get(flow_id).map(|f| f.state.clone()) else {
            return;
        };
        let step = match outcome {
            SetupOutcome::Failed { title, text } => {
                self.set_flow(flow_id, FlowState::Again(form));
                Step::error(title, Some(text))
            }
            SetupOutcome::TelegramBot {
                name,
                api,
                token,
                bot,
            } => {
                let step = forms::waiting_for_start(&bot);
                self.set_flow(
                    flow_id,
                    FlowState::TelegramWaiting {
                        name,
                        api,
                        token,
                        bot,
                        until: Instant::now() + START_WAIT,
                    },
                );
                step
            }
            SetupOutcome::Ready(new) => {
                self.flows.remove(flow_id);
                let id = self.add(*new.clone());
                tracing::info!("added {id}");
                Step::done(format!("{} added", new.name), Some(new.done))
            }
        };
        self.notifier
            .setup_updated(SetupStep::new(flow_id.to_owned(), step));
        self.refresh_listeners();
    }

    /// Keeps a new channel and starts what it needs.
    fn add(&mut self, new: NewChannel) -> String {
        let id = format!("{}_{}", id_prefix(&new.service), homesm_base::ids::random(6));
        let ch = Channel {
            id: id.clone(),
            service: new.service,
        };
        self.store.channels.push(ch.clone());
        self.secrets.format = 1;
        self.store.format = 1;
        self.secrets.secrets.insert(id.clone(), new.secrets);
        self.save();
        self.names.insert(id.clone(), new.name);
        self.announce(&ch);
        self.start_sender(&ch);
        self.refresh_listeners();
        self.report_health();
        id
    }

    /// `/start` in a chat: the chat a waiting Telegram set-up was for.
    fn telegram_start(&mut self, listener: &Listener, chat: i64, chat_name: String) {
        let Listener::Telegram(key) = listener else { return };
        let waiting = self.flows.iter().find_map(|(id, f)| match &f.state {
            FlowState::TelegramWaiting {
                name,
                api,
                token,
                bot,
                ..
            } if telegram_key(api, bot) == *key => {
                Some((id.clone(), name.clone(), api.clone(), token.clone(), bot.clone()))
            }
            _ => None,
        });
        let Some((flow_id, name, api, token, bot)) = waiting else {
            return;
        };
        if self.channel_for(listener, &chat.to_string()).is_some() {
            self.set_flow(&flow_id, FlowState::Again(Box::new(FlowState::Telegram)));
            self.notifier.setup_updated(SetupStep::new(flow_id, Step::error(
                    "This chat gets messages already",
                    Some(format!("The chat {chat_name} is a channel already. Send /start in another chat, or remove that channel first.")),
                )));
            return;
        }
        self.flows.remove(&flow_id);
        let done = format!(
            "Messages go to the Telegram chat {chat_name}, with their buttons; presses and replies come back."
        );
        let new = NewChannel {
            service: Service::Telegram {
                api: api.clone(),
                chat,
                chat_name: chat_name.clone(),
                bot: bot.clone(),
            },
            secrets: Secrets {
                token: token.clone(),
                ..Default::default()
            },
            name: name.clone(),
            done: done.clone(),
        };
        self.add(new);
        let job = Side::TelegramSay {
            client: self.client(),
            api,
            token: token.0,
            chat,
        };
        let _ = self.side.try_send(job);
        self.notifier.setup_updated(SetupStep::new(
            flow_id,
            Step::done(format!("{name} added"), Some(done)),
        ));
    }
}

mod forms;
