//! homesm-spotify: the Spotify module (id `spotify`). A person signs in with
//! their Spotify account on Spotify's own page (OAuth with PKCE); the
//! account is one device of kind `media_player`: what plays on its Spotify
//! Connect devices (`main`: media_playback and volume), the Connect device
//! it plays on (`device`, a choice), a playlist to play (`playlist`, a
//! choice) and shuffle (`shuffle`, on and off).
//!
//! Spotify's Web API pushes nothing, so the player is read on an exact
//! timer: at the end of the track that plays, at most 30 s apart while
//! something plays, every 2 minutes while nothing does, and a second after
//! each command, which is how a command is confirmed. Every request goes
//! through one request task, one at a time (`docs/modules/spotify.md`).

mod api;
#[cfg(test)]
mod broken_tests;

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use homesm_base::time::{MINUTE, SECOND, now_ms};
use homesm_base::{Cause, Data, Quality};
use homesm_modkit::https::{Client, Request as HttpRequest, Response};
use homesm_modkit::{Args, Notifier, Request};
use homesm_oauth::files::{self, SECRETS};
use homesm_oauth::oauth::{App, SecretIn, Started, TokenError, Tokens, read_answer};
use homesm_oauth::{Secret, setting};
use homesm_protocol::{
    Availability, CommandParams, Device, Health, HealthState, Identifier, Limits, ModuleInfo, OpState,
    Operation, Part, PartCapability, Reading, RpcError, SetupFlow, SetupStep, SetupStepParams, Step, code,
    connects, purpose,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::api::{Action, Connect, Me, Player, Playlist, Refusal};

/// Spotify accounts the module keeps, at most.
const MAX_ACCOUNTS: usize = 4;
/// Requests waiting for the request task, at most.
const JOBS: usize = 32;
/// Open set-up conversations, and how long one left alone lasts.
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
/// Commands waiting for their outcome, at most, per account.
const MAX_WAITING: usize = 32;
/// The player is read at most this far apart while something plays, and this
/// far apart while nothing does.
const PLAYING_EVERY: i64 = 30 * SECOND;
const IDLE_EVERY: i64 = 2 * MINUTE;
/// After a command, the player is read this soon to see it done.
const AFTER_COMMAND: i64 = SECOND;
/// A command the player has not shown done this long after Spotify took it is `sent`.
const CONFIRM_WITHIN: i64 = 10 * SECOND;
/// The Connect devices and the playlists are read again this often.
const DEVICES_EVERY: i64 = 10 * MINUTE;
const PLAYLISTS_EVERY: i64 = 60 * MINUTE;
/// A failed read is tried again after these minutes, then every 10.
const RETRY_MIN: [i64; 4] = [1, 2, 5, 10];
/// A refused sign-in: asked again after this long.
const REFUSED: i64 = 6 * 60 * MINUTE;
/// An access token is renewed when a request is due and it ends this soon.
const RENEW_BEFORE: i64 = 5 * MINUTE;

const ACCOUNTS: &str = "accounts.json";
const FORMAT: u32 = 1;

/// What the module tells the core in `hello`.
pub fn info() -> ModuleInfo {
    ModuleInfo::new("spotify", "Spotify", env!("CARGO_PKG_VERSION"))
        .offers(&["setup", "remove"])
        .setup(vec![
            SetupFlow::new("sign_in", "Sign in with Spotify").purpose(purpose::ADD),
        ])
        .connects(&[connects::SERVICE])
        .brands(&["Spotify", "Spotify Connect"])
}

/// What the project registered with Spotify: a client id and the redirect
/// address of the page that shows the code.
#[derive(Debug, Clone)]
struct Options {
    client_id: Option<String>,
    redirect: String,
    accounts: String,
    api: String,
}

/// The page that shows the code Spotify sends a person back with.
const REDIRECT: &str = "https://home-sm.com/signed-in/";

fn options(args: &Args) -> Options {
    let arg = |name: &str| {
        args.rest
            .iter()
            .position(|a| a == name)
            .and_then(|i| args.rest.get(i + 1))
            .map(|s| s.trim().trim_end_matches('/').to_owned())
            .filter(|s| !s.is_empty())
    };
    Options {
        client_id: arg("--client-id").or_else(|| {
            setting(
                "HOMESM_SPOTIFY_CLIENT_ID",
                option_env!("HOMESM_SPOTIFY_CLIENT_ID"),
            )
        }),
        redirect: arg("--redirect-uri")
            .map(|r| format!("{r}/"))
            .or_else(|| {
                setting(
                    "HOMESM_SPOTIFY_REDIRECT_URI",
                    option_env!("HOMESM_SPOTIFY_REDIRECT_URI"),
                )
            })
            .unwrap_or_else(|| REDIRECT.to_owned()),
        accounts: arg("--accounts-url").unwrap_or_else(|| "https://accounts.spotify.com".into()),
        api: arg("--api-url").unwrap_or_else(|| "https://api.spotify.com".into()),
    }
}

impl Options {
    fn app(&self) -> Option<App> {
        Some(App {
            maker: "Spotify",
            client_id: self.client_id.clone()?,
            client_secret: None,
            secret_in: SecretIn::Body,
            authorize_url: format!("{}/authorize", self.accounts),
            token_url: format!("{}/api/token", self.accounts),
            device_url: None,
            redirect_uri: self.redirect.clone(),
            scopes: api::SCOPES.iter().map(|s| (*s).to_owned()).collect(),
        })
    }
    fn hosts(&self) -> Vec<String> {
        [&self.accounts, &self.api]
            .iter()
            .filter_map(|u| u.split("://").nth(1))
            .map(|r| r.split(['/', ':']).next().unwrap_or_default().to_owned())
            .collect()
    }
}

// ---------------------------------------------------------------- files

/// An account kept: its device id and whether it is Premium. No name.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Kept {
    id: String,
    premium: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Accounts {
    format: u32,
    accounts: Vec<Kept>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Secrets {
    format: u32,
    /// Each account's refresh token, by its device id.
    refresh: HashMap<String, Secret>,
}

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secrets(…)")
    }
}

/// A device id from the account's Spotify user id: its SHA-256, so that the
/// id, which may be the person's own user name, is never kept.
fn device_id(user: &str) -> String {
    let h = Sha256::digest(user.as_bytes());
    let hex: String = h.iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!("spotify_{hex}")
}

// ---------------------------------------------------------------- requests

#[derive(Debug)]
enum Purpose {
    /// The code from the sign-in page traded for tokens.
    Exchange(String),
    /// The account that signed in.
    Me {
        flow: String,
        tokens: Tokens,
    },
    Renew(String),
    Player(String),
    Devices(String),
    Playlists(String),
    Command {
        id: String,
        op: String,
        action: Action,
        cause: Cause,
        again: bool,
    },
}

struct Job {
    purpose: Purpose,
    req: HttpRequest,
}

struct Done {
    purpose: Purpose,
    result: Result<Response, String>,
}

/// One request at a time; the root certificates are read when requests
/// arrive and let go when none waits.
async fn fetcher(mut jobs: mpsc::Receiver<Job>, done: mpsc::Sender<Done>, hosts: Vec<String>) {
    while let Some(first) = jobs.recv().await {
        let client = Client::new(hosts.clone());
        let mut next = Some(first);
        while let Some(job) = next.take() {
            let result = client.send(&job.req).await;
            if done
                .send(Done {
                    purpose: job.purpose,
                    result,
                })
                .await
                .is_err()
            {
                return;
            }
            next = jobs.try_recv().ok();
        }
    }
}

// ---------------------------------------------------------------- state

/// A command waiting for the player to show it done.
#[derive(Debug, Clone)]
struct Waiting {
    op: String,
    action: Action,
    /// The title before it, for skipping.
    title_before: Option<String>,
    until: i64,
}

#[derive(Debug, Default)]
struct Account {
    premium: bool,
    access: Option<Tokens>,
    renewing: bool,
    /// What waits for a new access token: a read, commands.
    after_renew: Vec<Purpose>,
    player: Option<Player>,
    devices: Vec<Connect>,
    playlists: Vec<Playlist>,
    next_player: i64,
    next_devices: i64,
    next_playlists: i64,
    /// A read of this account's is out.
    asking: bool,
    failures: usize,
    problem: Option<String>,
    held_until: i64,
    waiting: Vec<Waiting>,
    /// The volume before `mute`, to give back.
    unmuted: Option<u8>,
    /// The options last announced, to know when to announce again.
    announced: Option<(Vec<String>, Vec<String>)>,
    cause: Option<Cause>,
}

enum FlowState {
    SignIn(Started),
    Exchanging,
}

struct Flow {
    at: std::time::Instant,
    state: FlowState,
}

struct Module {
    notifier: Notifier,
    dir: PathBuf,
    opts: Options,
    jobs: mpsc::Sender<Job>,
    kept: Vec<Kept>,
    secrets: Secrets,
    broken: Option<String>,
    accounts: HashMap<String, Account>,
    flows: HashMap<String, Flow>,
}

/// Runs the module until the core sends `shutdown`.
pub async fn run(args: Args) -> std::io::Result<()> {
    homesm_modkit::init_logging("spotify");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    std::fs::create_dir_all(&args.data_dir)?;
    let opts = options(&args);
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let dir = args.data_dir.clone();
    let task = tokio::spawn(async move {
        let (jobs_tx, jobs_rx) = mpsc::channel(JOBS);
        let (done_tx, done_rx) = mpsc::channel(JOBS);
        let fetch = tokio::spawn(fetcher(jobs_rx, done_tx, opts.hosts()));
        let mut m = Module::new(dir, notifier, opts, jobs_tx);
        m.start();
        m.run(requests, done_rx).await;
        fetch.abort();
    });
    let result = runner.run(&args).await;
    task.abort();
    let _ = task.await;
    result
}

fn reading(id: &str, part: &str, cap: &str, value: &str, data: Option<Data>) -> Reading {
    let q = if data.is_some() {
        Quality::Fresh
    } else {
        Quality::Unknown
    };
    Reading::new(id, part, cap, value, data.unwrap_or(Data::Null)).quality(q)
}

fn text(v: Option<&String>) -> Option<Data> {
    Some(v.map_or(Data::Null, |s| Data::Text(s.clone())))
}

impl Module {
    fn new(dir: PathBuf, notifier: Notifier, opts: Options, jobs: mpsc::Sender<Job>) -> Module {
        let mut broken = None;
        let kept = match files::load_json::<Accounts>(&dir, ACCOUNTS) {
            Ok(a) => a.map(|a| a.accounts).unwrap_or_default(),
            Err(e) => {
                broken = Some(e);
                Vec::new()
            }
        };
        let empty = || Secrets {
            format: FORMAT,
            refresh: HashMap::new(),
        };
        let secrets = match files::load_json::<Secrets>(&dir, SECRETS) {
            Ok(s) => s.unwrap_or_else(empty),
            Err(e) => {
                broken = Some(e);
                empty()
            }
        };
        Module {
            notifier,
            dir,
            opts,
            jobs,
            kept,
            secrets,
            broken,
            accounts: HashMap::new(),
            flows: HashMap::new(),
        }
    }

    fn start(&mut self) {
        let now = now_ms();
        for k in self.kept.clone() {
            self.accounts.insert(
                k.id.clone(),
                Account {
                    premium: k.premium,
                    next_player: now,
                    next_devices: now,
                    next_playlists: now,
                    ..Account::default()
                },
            );
            self.announce(&k.id, None);
        }
        tracing::info!("{} accounts", self.kept.len());
        self.report_health();
    }

    fn save(&self) {
        if self.broken.is_some() {
            return;
        }
        let a = Accounts {
            format: FORMAT,
            accounts: self.kept.clone(),
        };
        if let Err(e) = files::save_json(&self.dir, ACCOUNTS, &a, false) {
            tracing::warn!("writing {ACCOUNTS} failed: {e}");
        }
        if let Err(e) = files::save_json(&self.dir, SECRETS, &self.secrets, true) {
            tracing::warn!("writing {SECRETS} failed: {e}");
        }
    }

    fn report_health(&self) {
        let mut problems = Vec::new();
        if let Some(b) = &self.broken {
            problems.push(format!("{b}; fix or remove the file, then restart the module"));
        }
        for (id, a) in &self.accounts {
            if let Some(p) = &a.problem {
                problems.push(format!("{id}: {p}"));
            }
        }
        problems.sort();
        let h = if problems.is_empty() {
            let mut h = Health::ok();
            if self.accounts.is_empty() {
                h = h.detail("Not signed in");
            }
            h
        } else {
            Health::new(HealthState::Degraded).detail(problems.join("; "))
        };
        self.notifier.health(h);
    }

    // ------------------------------------------------------------ the device

    fn announce(&mut self, id: &str, suggested: Option<String>) {
        let Some(a) = self.accounts.get_mut(id) else {
            return;
        };
        let devices: Vec<String> = a.devices.iter().map(|d| d.name.clone()).collect();
        let playlists: Vec<String> = a.playlists.iter().map(|p| p.name.clone()).collect();
        a.announced = Some((devices.clone(), playlists.clone()));
        let premium = a.premium;
        let main = vec![
            PartCapability::new("media_playback").with_values(&["title", "artist", "album", "art"]),
            PartCapability::new("volume").with_values(&["muted"]),
        ];
        let choice = |options: Vec<String>| {
            PartCapability::new("choice").with_limit("option", Limits::new().options(options))
        };
        let parts = vec![
            Part::new("main", main),
            Part::new("device", vec![choice(devices)]).label("Spotify device"),
            Part::new("playlist", vec![choice(playlists)]).label("Playlist"),
            Part::new("shuffle", vec![PartCapability::new("onoff")]).label("Shuffle"),
        ];
        let description = if premium {
            "A Spotify Premium account: what plays on its Spotify Connect devices, controlled from HomeSM."
        } else {
            "A Spotify account without Premium: HomeSM shows what plays; Spotify lets other programs control playback only on Premium."
        };
        let d = Device::new(
            id.to_owned(),
            vec![Identifier::new("vendor", id.replacen("spotify_", "spotify:", 1))],
            Availability::Online,
            parts,
        )
        .maker("Spotify")
        .model("Spotify Connect")
        .kind("media_player")
        .description(description.to_owned())
        .suggested_name(suggested);
        self.notifier.device(d);
    }

    fn publish(&mut self, id: &str) {
        let options_changed = self.accounts.get(id).is_some_and(|a| {
            let now = (
                a.devices.iter().map(|d| d.name.clone()).collect::<Vec<_>>(),
                a.playlists.iter().map(|p| p.name.clone()).collect::<Vec<_>>(),
            );
            a.announced.as_ref() != Some(&now)
        });
        if options_changed {
            self.announce(id, None);
        }
        let Some(a) = self.accounts.get_mut(id) else {
            return;
        };
        let Some(p) = a.player.clone() else { return };
        let cause = a.cause.take();
        let state = if p.idle {
            "stopped"
        } else if p.playing {
            "playing"
        } else {
            "paused"
        };
        let device = p.device.as_ref().map(|d| d.name.clone());
        let playlist = p
            .context
            .as_ref()
            .and_then(|c| a.playlists.iter().find(|pl| &pl.uri == c))
            .map(|pl| pl.name.clone());
        let volume = p.device.as_ref().and_then(|d| d.volume);
        let mut r = vec![
            reading(
                id,
                "main",
                "media_playback",
                "state",
                Some(Data::Text(state.into())),
            ),
            reading(id, "main", "media_playback", "title", text(p.title.as_ref())),
            reading(id, "main", "media_playback", "artist", text(p.artist.as_ref())),
            reading(id, "main", "media_playback", "album", text(p.album.as_ref())),
            reading(id, "main", "media_playback", "art", text(p.art.as_ref())),
            reading(id, "device", "choice", "option", text(device.as_ref())),
            reading(id, "playlist", "choice", "option", text(playlist.as_ref())),
            reading(id, "shuffle", "onoff", "on", Some(Data::Bool(p.shuffle))),
        ];
        if let Some(v) = volume {
            r.push(reading(id, "main", "volume", "volume", Some(Data::Number(v))));
            r.push(reading(id, "main", "volume", "muted", Some(Data::Bool(v == 0.0))));
        }
        for x in r {
            self.notifier.reading(x.cause(cause.clone()));
        }
    }

    // ------------------------------------------------------------ the loop

    async fn run(&mut self, mut requests: mpsc::Receiver<Request>, mut done: mpsc::Receiver<Done>) {
        loop {
            let sleep = tokio::time::sleep_until(self.next_due());
            tokio::select! {
                r = requests.recv() => match r {
                    Some(r) => if self.handle(r) { break },
                    None => break,
                },
                Some(d) = done.recv() => self.on_done(d),
                _ = sleep => {}
            }
            self.tick();
        }
        tracing::info!("stopped");
    }

    /// The next moment something is due.
    fn next_due(&self) -> Instant {
        let now = now_ms();
        let soonest = self
            .accounts
            .values()
            .flat_map(|a| {
                let held = a.held_until;
                let reads: Vec<i64> = if a.asking {
                    Vec::new()
                } else {
                    vec![a.next_player, a.next_devices, a.next_playlists]
                };
                reads
                    .into_iter()
                    .map(move |t| t.max(held))
                    .chain(a.waiting.iter().map(|w| w.until))
            })
            .min()
            .unwrap_or(now + 60 * MINUTE);
        Instant::now() + Duration::from_millis((soonest - now).clamp(0, 60 * MINUTE) as u64)
    }

    fn tick(&mut self) {
        let now = now_ms();
        let ids: Vec<String> = self.accounts.keys().cloned().collect();
        for id in ids {
            self.end_waits(&id, now);
            let Some(a) = self.accounts.get(&id) else { continue };
            if a.asking || a.held_until > now {
                continue;
            }
            let what = if a.next_player <= now {
                Some(Purpose::Player(id.clone()))
            } else if a.next_devices <= now {
                Some(Purpose::Devices(id.clone()))
            } else if a.next_playlists <= now {
                Some(Purpose::Playlists(id.clone()))
            } else {
                None
            };
            if let Some(p) = what {
                self.request(&id, p);
            }
        }
    }

    /// Commands whose time ran out are `sent`: Spotify took them, the player
    /// has not shown them yet.
    fn end_waits(&mut self, id: &str, now: i64) {
        let Some(a) = self.accounts.get_mut(id) else {
            return;
        };
        let (gone, keep): (Vec<Waiting>, Vec<Waiting>) = a.waiting.drain(..).partition(|w| w.until <= now);
        a.waiting = keep;
        for w in gone {
            self.notifier.operation(
                Operation::new(&w.op, OpState::Sent)
                    .evidence("Spotify accepted it; its player did not show it yet"),
            );
        }
    }

    /// Sends a request of the account's, renewing its access token first
    /// when it ends soon.
    fn request(&mut self, id: &str, p: Purpose) {
        let now = now_ms();
        let Some(a) = self.accounts.get_mut(id) else {
            return;
        };
        let access = match a.access.clone().filter(|t| t.expires_at - now > RENEW_BEFORE) {
            Some(t) => t,
            None => {
                a.after_renew.push(p);
                return self.renew(id);
            }
        };
        let api = &self.opts.api;
        let req = match &p {
            Purpose::Player(_) => api::player_request(api, &access),
            Purpose::Devices(_) => api::devices_request(api, &access),
            Purpose::Playlists(_) => api::playlists_request(api, &access),
            Purpose::Command { action, .. } => {
                // A playlist plays on the device that plays now, if any.
                let device = match action {
                    Action::PlayContext(_) => a
                        .player
                        .as_ref()
                        .and_then(|p| p.device.as_ref())
                        .map(|d| d.id.clone()),
                    _ => None,
                };
                api::action_request(api, &access, action, device.as_deref())
            }
            _ => return,
        };
        let is_read = !matches!(p, Purpose::Command { .. });
        let op = match &p {
            Purpose::Command { op, .. } => Some(op.clone()),
            _ => None,
        };
        if self.jobs.try_send(Job { purpose: p, req }).is_ok() {
            if is_read && let Some(a) = self.accounts.get_mut(id) {
                a.asking = true;
            }
        } else if let Some(op) = op {
            self.notifier.operation(
                Operation::new(&op, OpState::Failed).error("the module is busy with other requests"),
            );
        } else if let Some(a) = self.accounts.get_mut(id) {
            a.next_player = a.next_player.max(now + MINUTE);
        }
    }

    fn renew(&mut self, id: &str) {
        let (Some(app), Some(refresh)) = (self.opts.app(), self.secrets.refresh.get(id).cloned()) else {
            return self.fail_after_renew(
                id,
                "signing in with Spotify is not available in this build".into(),
                true,
            );
        };
        let Some(a) = self.accounts.get_mut(id) else {
            return;
        };
        if a.renewing {
            return;
        }
        a.renewing = true;
        a.asking = true;
        let job = Job {
            purpose: Purpose::Renew(id.to_owned()),
            req: app.refresh_request(&refresh),
        };
        if self.jobs.try_send(job).is_err()
            && let Some(a) = self.accounts.get_mut(id)
        {
            a.renewing = false;
            a.asking = false;
            a.held_until = now_ms() + MINUTE;
        }
    }

    fn fail_after_renew(&mut self, id: &str, why: String, refused: bool) {
        let now = now_ms();
        let Some(a) = self.accounts.get_mut(id) else {
            return;
        };
        let waiting = std::mem::take(&mut a.after_renew);
        if refused {
            a.held_until = now + REFUSED;
            a.problem = Some(format!(
                "{why}: sign in with Spotify again (remove the account and add it again)"
            ));
        } else {
            let pause = RETRY_MIN[a.failures.min(RETRY_MIN.len() - 1)] * MINUTE;
            a.failures += 1;
            a.held_until = now + pause;
            a.problem = Some(why.clone());
        }
        for p in waiting {
            if let Purpose::Command { op, .. } = p {
                self.notifier
                    .operation(Operation::new(&op, OpState::Failed).error(why.clone()));
            }
        }
        self.report_health();
    }

    fn on_done(&mut self, d: Done) {
        let now = now_ms();
        match d.purpose {
            Purpose::Exchange(flow) => self.on_exchange(&flow, d.result),
            Purpose::Me { flow, tokens } => self.on_me(&flow, tokens, d.result),
            Purpose::Renew(id) => self.on_renew(&id, d.result, now),
            Purpose::Player(id) => {
                self.answered(&id);
                if let Some(r) = self.read_ok(&id, d.result, Purpose::Player(id.clone())) {
                    match api::read_player(&r) {
                        Some(p) => self.on_player(&id, p, now),
                        None => self.read_failed(&id, "Spotify's player cannot be read".into()),
                    }
                }
            }
            Purpose::Devices(id) => {
                self.answered(&id);
                if let Some(r) = self.read_ok(&id, d.result, Purpose::Devices(id.clone())) {
                    match api::read_devices(&r.body) {
                        Some(list) => {
                            if let Some(a) = self.accounts.get_mut(&id) {
                                a.devices = list;
                                a.next_devices = now + DEVICES_EVERY;
                            }
                            self.publish(&id);
                        }
                        None => self.read_failed(&id, "Spotify's devices cannot be read".into()),
                    }
                }
            }
            Purpose::Playlists(id) => {
                self.answered(&id);
                if let Some(r) = self.read_ok(&id, d.result, Purpose::Playlists(id.clone())) {
                    match api::read_playlists(&r.body) {
                        Some(list) => {
                            if let Some(a) = self.accounts.get_mut(&id) {
                                a.playlists = list;
                                a.next_playlists = now + PLAYLISTS_EVERY;
                            }
                            self.publish(&id);
                        }
                        None => self.read_failed(&id, "Spotify's playlists cannot be read".into()),
                    }
                }
            }
            Purpose::Command {
                id,
                op,
                action,
                cause,
                again,
            } => self.on_command(&id, op, action, cause, again, d.result, now),
        }
    }

    /// Spotify's answer to a renewal: what waited for it goes out.
    fn on_renew(&mut self, id: &str, result: Result<Response, String>, now: i64) {
        let Some(a) = self.accounts.get_mut(id) else {
            return;
        };
        a.renewing = false;
        a.asking = false;
        let (Some(app), Some(old)) = (self.opts.app(), self.secrets.refresh.get(id).cloned()) else {
            return;
        };
        let got = result
            .map_err(|e| TokenError::Failed(format!("Spotify cannot be reached: {e}")))
            .and_then(|r| app.read_tokens(&r, now, Some(&old)));
        match got {
            Ok(t) => {
                // Spotify may give a new refresh token: it is the one kept.
                if let Some(r) = t.refresh.clone()
                    && r != old
                {
                    self.secrets.refresh.insert(id.to_owned(), r);
                    self.save();
                }
                let Some(a) = self.accounts.get_mut(id) else {
                    return;
                };
                a.access = Some(Tokens { refresh: None, ..t });
                if a.problem.as_deref().is_some_and(|p| p.contains("sign in")) {
                    a.problem = None;
                }
                let waiting = std::mem::take(&mut a.after_renew);
                for p in waiting {
                    self.request(id, p);
                }
            }
            Err(TokenError::Refused(w)) => {
                self.fail_after_renew(id, format!("Spotify ended the sign-in ({w})"), true)
            }
            Err(TokenError::Failed(w)) => self.fail_after_renew(id, w, false),
        }
    }

    fn answered(&mut self, id: &str) {
        if let Some(a) = self.accounts.get_mut(id) {
            a.asking = false;
        }
    }

    /// A read's answer when it is 2xx; otherwise what follows from it.
    fn read_ok(&mut self, id: &str, result: Result<Response, String>, again: Purpose) -> Option<Response> {
        let now = now_ms();
        let r = match result {
            Ok(r) => r,
            Err(e) => {
                self.read_failed(id, format!("Spotify cannot be reached: {e}"));
                return None;
            }
        };
        if (200..300).contains(&r.status) {
            let mut cleared = false;
            if let Some(a) = self.accounts.get_mut(id) {
                a.failures = 0;
                cleared = a.problem.take().is_some();
            }
            if cleared {
                self.report_health();
            }
            return Some(r);
        }
        match api::refusal(&r, now) {
            Refusal::Token => {
                if let Some(a) = self.accounts.get_mut(id) {
                    a.access = None;
                }
                self.request(id, again);
            }
            Refusal::Rate(ms) => {
                if let Some(a) = self.accounts.get_mut(id) {
                    a.held_until = now + ms;
                }
            }
            Refusal::Premium | Refusal::NoDevice => {}
            Refusal::Other(e) => self.read_failed(id, e),
        }
        None
    }

    fn read_failed(&mut self, id: &str, why: String) {
        let now = now_ms();
        if let Some(a) = self.accounts.get_mut(id) {
            let pause = RETRY_MIN[a.failures.min(RETRY_MIN.len() - 1)] * MINUTE;
            a.failures += 1;
            a.held_until = now + pause;
            tracing::warn!("{id}: {why}");
            a.problem = Some(why);
        }
        self.report_health();
    }

    fn on_player(&mut self, id: &str, p: Player, now: i64) {
        let Some(a) = self.accounts.get_mut(id) else {
            return;
        };
        // When it plays: read again as the track ends, at most 30 s on.
        a.next_player = if p.playing {
            let left = p
                .duration_ms
                .saturating_sub(p.progress_ms)
                .max(0)
                .saturating_add(2 * SECOND);
            now + left.min(PLAYING_EVERY)
        } else {
            now + IDLE_EVERY
        };
        // A device not in the list: the list is read again.
        if let Some(d) = &p.device
            && !a.devices.iter().any(|x| x.id == d.id)
        {
            a.next_devices = now;
        }
        let mut confirmed = Vec::new();
        a.waiting.retain(|w| {
            let done = match &w.action {
                Action::Play | Action::PlayContext(_) => p.playing,
                Action::Pause => !p.playing,
                Action::Next | Action::Previous => p.title.is_some() && p.title != w.title_before,
                Action::Volume(v) => p.device.as_ref().and_then(|d| d.volume) == Some(f64::from(*v)),
                Action::Transfer(d) => p.device.as_ref().is_some_and(|x| &x.id == d),
                Action::Shuffle(s) => p.shuffle == *s,
            };
            if done {
                confirmed.push(w.clone());
            }
            !done
        });
        a.player = Some(p);
        if !a.waiting.is_empty() {
            a.next_player = a.next_player.min(now + AFTER_COMMAND);
        }
        self.publish(id);
        for w in confirmed {
            let what = match w.action {
                Action::Play | Action::PlayContext(_) => "playing",
                Action::Pause => "paused",
                Action::Next | Action::Previous => "another track",
                Action::Volume(_) => "the new volume",
                Action::Transfer(_) => "it playing on the device chosen",
                Action::Shuffle(_) => "shuffle as set",
            };
            self.notifier.operation(
                Operation::new(&w.op, OpState::Confirmed)
                    .evidence(format!("Spotify's player reported {what}")),
            );
        }
    }

    // ------------------------------------------------------------ requests from the core

    fn handle(&mut self, req: Request) -> bool {
        match req {
            Request::Command { params, reply } => {
                let r = self.command(params);
                let _ = reply.send(r);
            }
            Request::SetupStart { params, reply } => {
                let _ = reply.send(self.setup_start(&params.flow));
            }
            Request::SetupStep { params, reply } => {
                let flow = params.flow_id.clone();
                let step = self.setup_step(params);
                let _ = reply.send(Ok(SetupStep::new(flow, step)));
            }
            Request::RemoveDevice { device, reply } => {
                let _ = reply.send(self.remove(&device));
            }
            Request::OperationCancel { reply, .. } => {
                let _ = reply.send(Ok(()));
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

    fn remove(&mut self, id: &str) -> Result<(), RpcError> {
        if self.accounts.remove(id).is_none() {
            return Err(RpcError::new(code::UNKNOWN_DEVICE, format!("no device {id}")));
        }
        self.kept.retain(|k| k.id != id);
        self.secrets.refresh.remove(id);
        self.save();
        self.notifier.removed(id);
        self.report_health();
        tracing::info!("removed {id}");
        Ok(())
    }

    /// Checks a command at once; it is sent, and its outcome follows.
    fn command(&mut self, p: CommandParams) -> Result<(), RpcError> {
        let Some(a) = self.accounts.get(&p.device) else {
            return Err(RpcError::new(
                code::UNKNOWN_DEVICE,
                format!("no device {}", p.device),
            ));
        };
        let unsupported = || {
            RpcError::new(
                code::UNSUPPORTED_COMMAND,
                format!(
                    "the part {} has no command {}.{}",
                    p.part, p.capability, p.command
                ),
            )
        };
        let arg = |k: &str| p.args.get(k);
        let only = |names: &[&str]| match p.args.keys().find(|k| !names.contains(&k.as_str())) {
            Some(k) => Err(RpcError::new(
                code::INVALID_ARGUMENTS,
                format!("{} has no argument {k}", p.command),
            )),
            None => Ok(()),
        };
        let volume_now = a
            .player
            .as_ref()
            .and_then(|p| p.device.as_ref())
            .and_then(|d| d.volume);
        let action = match (p.part.as_str(), p.capability.as_str(), p.command.as_str()) {
            ("main", "media_playback", c) => {
                let action = match c {
                    "play" => Action::Play,
                    "pause" | "stop" => Action::Pause,
                    "next" => Action::Next,
                    "previous" => Action::Previous,
                    _ => return Err(unsupported()),
                };
                only(&[])?;
                action
            }
            ("main", "volume", "set_volume") => {
                only(&["volume"])?;
                let v = arg("volume")
                    .and_then(Data::as_f64)
                    .filter(|v| (0.0..=100.0).contains(v))
                    .ok_or_else(|| RpcError::new(code::INVALID_ARGUMENTS, "volume is 0 to 100 %"))?;
                Action::Volume(v.round() as u8)
            }
            ("main", "volume", "mute") => {
                only(&["muted"])?;
                let muted = arg("muted")
                    .and_then(Data::as_bool)
                    .ok_or_else(|| RpcError::new(code::INVALID_ARGUMENTS, "muted is true or false"))?;
                if muted {
                    Action::Volume(0)
                } else {
                    Action::Volume(
                        a.unmuted
                            .unwrap_or_else(|| volume_now.map_or(30, |v| v as u8).max(10)),
                    )
                }
            }
            ("device", "choice", "choose") => {
                only(&["option"])?;
                let name = arg("option").and_then(Data::as_str).unwrap_or_default();
                let d = a.devices.iter().find(|d| d.name == name).ok_or_else(|| {
                    RpcError::new(code::INVALID_ARGUMENTS, format!("no Spotify device {name}"))
                })?;
                Action::Transfer(d.id.clone())
            }
            ("playlist", "choice", "choose") => {
                only(&["option"])?;
                let name = arg("option").and_then(Data::as_str).unwrap_or_default();
                let pl =
                    a.playlists.iter().find(|pl| pl.name == name).ok_or_else(|| {
                        RpcError::new(code::INVALID_ARGUMENTS, format!("no playlist {name}"))
                    })?;
                Action::PlayContext(pl.uri.clone())
            }
            ("shuffle", "onoff", c) => {
                let on = a.player.as_ref().is_some_and(|p| p.shuffle);
                let action = Action::Shuffle(match c {
                    "turn_on" => true,
                    "turn_off" => false,
                    "toggle" => !on,
                    _ => return Err(unsupported()),
                });
                only(&[])?;
                action
            }
            ("main" | "device" | "playlist" | "shuffle", _, _) => return Err(unsupported()),
            _ => {
                return Err(RpcError::new(
                    code::UNKNOWN_DEVICE,
                    format!("a Spotify account has no part {}", p.part),
                ));
            }
        };
        if !a.premium {
            return Err(RpcError::new(
                code::UNSUPPORTED_COMMAND,
                "Spotify lets other programs control playback only on a Premium account",
            ));
        }
        if a.waiting.len() >= MAX_WAITING {
            return Err(RpcError::new(
                code::BUSY,
                "too many commands are waiting for Spotify",
            ));
        }
        if a.held_until > now_ms() && a.problem.as_deref().is_some_and(|p| p.contains("sign in")) {
            return Err(RpcError::new(
                code::NOT_READY,
                "Spotify ended the sign-in: sign in again",
            ));
        }
        let id = p.device.clone();
        if let (Action::Volume(0), Some(v)) = (&action, volume_now)
            && v > 0.0
            && let Some(a) = self.accounts.get_mut(&id)
        {
            a.unmuted = Some(v as u8);
        }
        self.request(
            &id,
            Purpose::Command {
                id: id.clone(),
                op: p.op.clone(),
                action,
                cause: p.cause.clone(),
                again: false,
            },
        );
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn on_command(
        &mut self,
        id: &str,
        op: String,
        action: Action,
        cause: Cause,
        again: bool,
        result: Result<Response, String>,
        now: i64,
    ) {
        let r = match result {
            Ok(r) => r,
            Err(e) => {
                self.notifier.operation(
                    Operation::new(&op, OpState::Failed).error(format!("Spotify cannot be reached: {e}")),
                );
                return;
            }
        };
        if (200..300).contains(&r.status) {
            let Some(a) = self.accounts.get_mut(id) else {
                return;
            };
            let title_before = a.player.as_ref().and_then(|p| p.title.clone());
            a.waiting.push(Waiting {
                op,
                action,
                title_before,
                until: now + CONFIRM_WITHIN,
            });
            a.cause = Some(cause);
            a.next_player = now + AFTER_COMMAND;
            return;
        }
        let why = match api::refusal(&r, now) {
            Refusal::Token if !again => {
                if let Some(a) = self.accounts.get_mut(id) {
                    a.access = None;
                }
                return self.request(
                    id,
                    Purpose::Command {
                        id: id.to_owned(),
                        op,
                        action,
                        cause,
                        again: true,
                    },
                );
            }
            Refusal::Token => "Spotify refused the renewed sign-in".to_owned(),
            Refusal::Premium => {
                "Spotify lets other programs control playback only on a Premium account".to_owned()
            }
            Refusal::NoDevice => {
                "Spotify plays on no device now: start it on a device, or choose one under Spotify device"
                    .to_owned()
            }
            Refusal::Rate(ms) => {
                if let Some(a) = self.accounts.get_mut(id) {
                    a.held_until = now + ms;
                }
                "Spotify asks for fewer requests (429); try again shortly".to_owned()
            }
            Refusal::Other(e) => e,
        };
        self.notifier
            .operation(Operation::new(&op, OpState::Failed).error(why));
    }

    // ------------------------------------------------------------ set-up

    fn setup_start(&mut self, flow: &str) -> Result<SetupStep, RpcError> {
        if flow != "sign_in" {
            return Err(RpcError::new(
                code::INVALID_ARGUMENTS,
                format!("no set-up {flow}"),
            ));
        }
        self.flows.retain(|_, f| f.at.elapsed() < FLOW_TTL);
        if self.flows.len() >= MAX_FLOWS {
            return Err(RpcError::new(
                code::LIMIT,
                "too many set-up conversations are open",
            ));
        }
        let id = homesm_base::ids::new("f_");
        let Some(app) = self.opts.app() else {
            return Ok(SetupStep::new(
                id,
                Step::error(
                    "Signing in is not available",
                    Some("Spotify gives each program that signs people in a client id of its own, and this build of HomeSM has none.".into()),
                ),
            ));
        };
        if self.accounts.len() >= MAX_ACCOUNTS {
            return Ok(SetupStep::new(
                id,
                Step::error(
                    "No more accounts",
                    Some(format!(
                        "The module keeps at most {MAX_ACCOUNTS} Spotify accounts."
                    )),
                ),
            ));
        }
        let started = app.start(&[("show_dialog", "true")]);
        let step = sign_in_step(&started, None);
        self.flows.insert(
            id.clone(),
            Flow {
                at: std::time::Instant::now(),
                state: FlowState::SignIn(started),
            },
        );
        Ok(SetupStep::new(id, step))
    }

    fn setup_step(&mut self, p: SetupStepParams) -> Step {
        let Some(flow) = self.flows.get(&p.flow_id) else {
            return Step::error("This set-up has ended", Some("Start it again.".into()));
        };
        let FlowState::SignIn(started) = &flow.state else {
            return waiting();
        };
        let answer = p.input.get("answer").and_then(Value::as_str).unwrap_or_default();
        let code = match read_answer(answer, &started.state, "Spotify") {
            Ok(c) => c,
            Err(e) => return sign_in_step(started, Some(&e)),
        };
        let Some(app) = self.opts.app() else {
            return Step::error("Signing in is not available", None);
        };
        let job = Job {
            purpose: Purpose::Exchange(p.flow_id.clone()),
            req: app.exchange_request(&code, &started.verifier),
        };
        let started = started.clone();
        if self.jobs.try_send(job).is_err() {
            return sign_in_step(&started, Some("The module is busy; try again in a minute."));
        }
        if let Some(f) = self.flows.get_mut(&p.flow_id) {
            f.state = FlowState::Exchanging;
            f.at = std::time::Instant::now();
        }
        waiting()
    }

    fn on_exchange(&mut self, flow: &str, result: Result<Response, String>) {
        let Some(app) = self.opts.app() else { return };
        let got = result
            .map_err(|e| TokenError::Failed(format!("Spotify cannot be reached: {e}")))
            .and_then(|r| app.read_tokens(&r, now_ms(), None));
        match got {
            Ok(tokens) => {
                let job = Job {
                    req: api::me_request(&self.opts.api, &tokens),
                    purpose: Purpose::Me {
                        flow: flow.to_owned(),
                        tokens,
                    },
                };
                if self.jobs.try_send(job).is_err() {
                    self.end_flow(
                        flow,
                        Step::error("HomeSM is busy", Some("Start again in a minute.".into())),
                    );
                }
            }
            Err(e) => self.end_flow(
                flow,
                Step::error("Spotify did not sign you in", Some(format!("{e}. Start again."))),
            ),
        }
    }

    fn on_me(&mut self, flow: &str, tokens: Tokens, result: Result<Response, String>) {
        let me: Option<Me> = result
            .ok()
            .filter(|r| r.status == 200)
            .and_then(|r| api::read_me(&r.body));
        let Some(me) = me else {
            return self.end_flow(
                flow,
                Step::error("Spotify did not say who signed in", Some("Start again.".into())),
            );
        };
        let Some(refresh) = tokens.refresh.clone() else {
            return self.end_flow(
                flow,
                Step::error("Spotify gave no lasting sign-in", Some("Start again.".into())),
            );
        };
        let id = device_id(&me.user);
        let again = self.accounts.contains_key(&id);
        let now = now_ms();
        self.secrets.refresh.insert(id.clone(), refresh);
        self.kept.retain(|k| k.id != id);
        self.kept.push(Kept {
            id: id.clone(),
            premium: me.premium,
        });
        self.save();
        let a = self.accounts.entry(id.clone()).or_default();
        a.premium = me.premium;
        a.access = Some(Tokens {
            refresh: None,
            ..tokens
        });
        a.problem = None;
        a.held_until = 0;
        a.failures = 0;
        a.next_player = now;
        a.next_devices = now;
        a.next_playlists = now;
        // The person's name at Spotify goes to the core once, never kept.
        let suggested = (!again).then(|| match &me.name {
            Some(n) => format!("Spotify ({n})"),
            None => "Spotify".to_owned(),
        });
        self.announce(&id, suggested);
        self.report_health();
        tracing::info!("signed in {id}");
        let text = if !me.premium {
            "The account is added. Spotify lets other programs control playback only on a Premium account, so HomeSM shows what plays on it but cannot start, pause or change it."
        } else if again {
            "Signed in to Spotify again."
        } else {
            "The account is added. Rules can play, pause and skip, set the volume, choose the Spotify device it plays on and start a playlist."
        };
        self.end_flow(flow, Step::done("Spotify is signed in", Some(text.into())));
    }

    fn end_flow(&mut self, flow: &str, step: Step) {
        self.flows.remove(flow);
        self.notifier.setup_updated(SetupStep::new(flow.to_owned(), step));
    }
}

fn waiting() -> Step {
    let mut s = Step::progress("Signing in to Spotify", None, 0.0);
    s.progress = None;
    s
}

/// The step that links to Spotify's sign-in page and takes back the code.
fn sign_in_step(started: &Started, note: Option<&str>) -> Step {
    let mut text = "Open Spotify's sign-in page, sign in and choose Agree. Spotify then sends you to a page of HomeSM's that shows a code: copy it, or the page's whole address, and paste it here.".to_owned();
    if let Some(n) = note {
        text = format!("{n} {text}");
    }
    Step::form(
        "Sign in with Spotify",
        Some(text),
        json!({
            "type": "object",
            "required": ["answer"],
            "properties": {
                "answer": {"type": "string", "title": "The code or the page's address", "minLength": 1, "maxLength": 2048}
            }
        }),
    )
    .with_link(started.url.clone(), "Open Spotify's sign-in page")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn info_offers_its_flow() {
        let i = info();
        assert_eq!(i.id, "spotify");
        assert_eq!(i.setup[0].id, "sign_in");
    }

    #[test]
    fn an_account_is_known_by_a_hash_of_its_user_id() {
        let id = device_id("anna1990");
        assert!(id.starts_with("spotify_") && id.len() == "spotify_".len() + 16);
        assert!(!id.contains("anna"));
        assert_eq!(id, device_id("anna1990"));
    }

    #[test]
    fn secrets_are_never_shown() {
        let mut s = Secrets {
            format: 1,
            refresh: HashMap::new(),
        };
        s.refresh.insert("spotify_x".into(), Secret::new("AQ-SECRET"));
        assert!(!format!("{s:?}").contains("SECRET"));
    }
}
