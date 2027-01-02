//! homesm-mqttsm: mqttsm, HomeSM's MQTT broker (`docs/modules/mqttsm.md`).
//!
//! The broker runs on one thread: [`Broker::run`] must be awaited inside a
//! Tokio `LocalSet` on a current-thread runtime, as [`main`] does. All state
//! lives in that thread without locks; each connection is a local task.

mod account;
mod auth;
mod config;
mod conn;
mod message;
pub mod module;
mod state;
mod store;
pub mod tls;
mod tree;

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;

use tokio::net::{TcpListener, TcpStream};
use tokio::time::{Duration, Instant};

pub use auth::{AccountConfig, hash_password, sha256_secret};
pub use config::{Limits, Rules};

use conn::{Peer, Shared};
use state::State;

/// How a broker is set up.
#[derive(Debug, Clone)]
pub struct Settings {
    /// TCP addresses to listen on (port 0 picks one, for tests).
    pub listen: Vec<SocketAddr>,
    /// The machine's own socket, whose clients have every right (Unix only).
    pub unix: Option<PathBuf>,
    /// The folder that keeps retained messages and persistent sessions; without
    /// one they last as long as the broker runs.
    pub data: Option<PathBuf>,
    pub limits: Limits,
    pub rules: Rules,
    pub accounts: Vec<AccountConfig>,
}

/// What the broker holds and has done, for its device and its health.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Status {
    pub clients: usize,
    pub sessions: usize,
    pub subscriptions: usize,
    pub retained: usize,
    pub retained_bytes: usize,
    pub received: u64,
    pub sent: u64,
    pub dropped: u64,
    pub refused: u64,
}

/// How often changes are written to the store.
const JOURNAL_EVERY: Duration = Duration::from_secs(5);
/// How long the store waits after a write that failed: the snapshot that
/// follows is the whole store, too much to try every few seconds on a disk
/// that is full.
const JOURNAL_RETRY: Duration = Duration::from_secs(60);

/// A bound broker, ready to run.
pub struct Broker {
    shared: Rc<Shared>,
    store: Option<store::Store>,
    /// What reading the store found, for the broker's health.
    pub loaded: Option<String>,
    tcp: Vec<TcpListener>,
    #[cfg(unix)]
    unix: Option<tokio::net::UnixListener>,
}

/// Reaches a running broker from the code that started it.
#[derive(Clone)]
pub struct Handle(Rc<Shared>);

impl Handle {
    pub fn status(&self) -> Status {
        let st = self.0.state.borrow();
        let (retained, retained_bytes) = st.retained_count();
        Status {
            clients: st.connected,
            sessions: st.sessions(),
            subscriptions: st.subscriptions(),
            retained,
            retained_bytes,
            received: st.stats.received,
            sent: st.stats.sent,
            dropped: st.stats.dropped,
            refused: st.stats.refused,
        }
    }

    /// Clears a retained message; true when there was one.
    pub fn forget(&self, topic: &str) -> bool {
        self.0.state.borrow_mut().forget(topic)
    }

    /// Publishes a message from the broker itself (an answer on the control
    /// topic), never retained.
    pub fn publish(&self, topic: &str, payload: &[u8]) {
        self.0
            .state
            .borrow_mut()
            .publish_own(topic, payload, Instant::now());
    }

    /// Serves MQTT over TLS on `addr` with `cert`, beside the broker's other
    /// ports, until the port returned is dropped. Called on the broker's
    /// thread (inside its `LocalSet`).
    pub fn listen_tls(&self, addr: SocketAddr, cert: &tls::Certificate) -> Result<tls::Port, String> {
        tls::listen(addr, cert, self.0.clone())
    }

    /// Replaces the accounts; clients of an account that is gone or changed
    /// are disconnected. How many were.
    pub fn set_accounts(&self, list: &[AccountConfig]) -> Result<usize, String> {
        let accounts = auth::Accounts::new(list)?;
        Ok(self.0.state.borrow_mut().set_accounts(accounts))
    }
}

impl Broker {
    /// Reads the accounts and opens the listeners.
    pub async fn bind(settings: Settings) -> Result<Broker, String> {
        let accounts = auth::Accounts::new(&settings.accounts)?;
        let mut tcp = Vec::new();
        for addr in &settings.listen {
            let l = TcpListener::bind(addr)
                .await
                .map_err(|e| format!("cannot listen on {addr}: {e}"))?;
            tcp.push(l);
        }
        #[cfg(unix)]
        let unix = match &settings.unix {
            None => None,
            Some(path) => {
                let _ = std::fs::remove_file(path);
                Some(
                    tokio::net::UnixListener::bind(path)
                        .map_err(|e| format!("cannot listen on {}: {e}", path.display()))?,
                )
            }
        };
        let mut st = State::new(settings.limits, settings.rules, accounts);
        let mut loaded = None;
        let store = match &settings.data {
            None => None,
            Some(dir) => {
                let (wall, now) = (state::wall_now(), Instant::now());
                let (store, found) = store::Store::open(dir, |rec| st.restore(rec, wall, now))?;
                if found.broken {
                    loaded =
                        Some("the store could not be read and was kept as store.mqttsm.broken".to_string());
                } else if found.dropped_tail > 0 {
                    loaded = Some(format!(
                        "{} bytes cut off at the end of the store were dropped",
                        found.dropped_tail
                    ));
                }
                st.start_journal();
                Some(store)
            }
        };
        let shared = Rc::new(Shared {
            state: RefCell::new(st),
            gate: auth::argon_gate(),
            handshaking: Cell::new(0),
        });
        Ok(Broker {
            shared,
            store,
            loaded,
            tcp,
            #[cfg(unix)]
            unix,
        })
    }

    /// Requests HomeSM's own modules publish on the control topic, as their
    /// payloads; without this call they are refused.
    pub fn control_requests(&mut self) -> tokio::sync::mpsc::Receiver<Vec<u8>> {
        let (tx, rx) = tokio::sync::mpsc::channel(16);
        self.shared.state.borrow_mut().control = Some(tx);
        rx
    }

    /// The addresses it listens on, as bound.
    pub fn local_addrs(&self) -> Vec<SocketAddr> {
        self.tcp.iter().filter_map(|l| l.local_addr().ok()).collect()
    }

    pub fn handle(&self) -> Handle {
        Handle(self.shared.clone())
    }

    /// Serves until `shutdown` completes, then tells every client and stops.
    pub async fn run(self, shutdown: impl Future<Output = ()>) {
        let mut tasks = Vec::new();
        for l in self.tcp {
            let shared = self.shared.clone();
            tasks.push(tokio::task::spawn_local(async move {
                loop {
                    let Ok((stream, _peer)) = l.accept().await else {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    };
                    tune(&stream);
                    tokio::task::spawn_local(conn::serve(stream, Peer::Network, shared.clone()));
                }
            }));
        }
        #[cfg(unix)]
        if let Some(l) = self.unix {
            let shared = self.shared.clone();
            tasks.push(tokio::task::spawn_local(async move {
                loop {
                    let Ok((stream, _)) = l.accept().await else {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    };
                    tokio::task::spawn_local(conn::serve(stream, Peer::Local, shared.clone()));
                }
            }));
        }
        let shared = self.shared.clone();
        tasks.push(tokio::task::spawn_local(async move {
            let mut every = tokio::time::interval(Duration::from_secs(1));
            every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                every.tick().await;
                shared.state.borrow_mut().tick(Instant::now());
            }
        }));
        let (stop_journal, journal_stopped) = tokio::sync::oneshot::channel::<()>();
        let journal = self.store.map(|store| {
            let shared = self.shared.clone();
            tokio::task::spawn_local(write_journal(shared, store, journal_stopped))
        });
        shutdown.await;
        for t in &tasks {
            t.abort();
        }
        self.shared
            .state
            .borrow_mut()
            .kick_all(homesm_mqtt::reason::SERVER_SHUTTING_DOWN);
        // Let connections write their DISCONNECT, then the last changes.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let _ = stop_journal.send(());
        if let Some(j) = journal {
            let _ = j.await;
        }
    }
}

/// A network client's socket: no delay, and the kernel's probes, which find a
/// client that vanished without a word, also one whose MQTT keep alive is 0.
pub(crate) fn tune(stream: &TcpStream) {
    let _ = stream.set_nodelay(true);
    let ka = socket2::TcpKeepalive::new()
        .with_time(Duration::from_secs(120))
        .with_interval(Duration::from_secs(30));
    let _ = socket2::SockRef::from(stream).set_tcp_keepalive(&ka);
}

/// Writes the state's changes every few seconds, off the broker's thread, and
/// a fresh snapshot when the journal has grown to twice it; a last batch when
/// told to stop.
async fn write_journal(
    shared: Rc<Shared>,
    store: store::Store,
    mut stop: tokio::sync::oneshot::Receiver<()>,
) {
    let mut store = Some(store);
    let mut wait = JOURNAL_EVERY;
    loop {
        let last = tokio::select! {
            () = tokio::time::sleep(wait) => false,
            _ = &mut stop => true,
        };
        let Some(mut s) = store.take() else { return };
        let snapshot = s.wants_snapshot();
        let mut batch = Vec::new();
        {
            let mut st = shared.state.borrow_mut();
            if snapshot {
                st.snapshot(state::wall_now(), Instant::now(), &mut batch);
            } else {
                st.journal(state::wall_now(), Instant::now(), &mut batch);
            }
        }
        let done = tokio::task::spawn_blocking(move || {
            let r = if snapshot {
                s.replace(&batch)
            } else {
                s.append(&batch)
            };
            (s, r)
        })
        .await;
        match done {
            Ok((s, r)) => {
                wait = JOURNAL_EVERY;
                if let Err(e) = r {
                    tracing::warn!("cannot write the store: {e}");
                    wait = JOURNAL_RETRY;
                }
                store = Some(s);
            }
            Err(e) => {
                tracing::warn!("the store's writer stopped: {e}");
                return;
            }
        }
        if last {
            return;
        }
    }
}

/// The standalone file (`docs/modules/mqttsm.md#on-its-own`).
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    #[serde(default = "default_listen")]
    listen: String,
    #[serde(default)]
    unix: Option<PathBuf>,
    #[serde(default)]
    data: Option<PathBuf>,
    #[serde(default)]
    anonymous: bool,
    #[serde(default = "yes")]
    refuse_retained_commands: bool,
    #[serde(default)]
    accounts: Vec<AccountConfig>,
    #[serde(default)]
    tls: Option<FileTls>,
}

/// MQTT over TLS in the standalone file.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct FileTls {
    #[serde(default = "default_tls_listen")]
    listen: String,
    /// PEM files: the chain, the server's certificate first, and its key.
    cert: PathBuf,
    key: PathBuf,
}

fn default_listen() -> String {
    "0.0.0.0:1883".into()
}

fn default_tls_listen() -> String {
    format!("0.0.0.0:{}", tls::PORT)
}

/// How often the standalone broker looks whether its certificate's files
/// changed.
const TLS_RELOAD_EVERY: Duration = Duration::from_secs(60);

fn yes() -> bool {
    true
}

type TlsFiles = Option<(SocketAddr, tls::Files)>;

fn settings_from_file(path: &str) -> Result<(Settings, TlsFiles), String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {path}: {e}"))?;
    let f: FileConfig = serde_saphyr::from_str(&text).map_err(|e| format!("{path}: {e}"))?;
    let listen = f
        .listen
        .parse()
        .map_err(|e| format!("{path}: listen {}: {e}", f.listen))?;
    let tls = match f.tls {
        None => None,
        Some(t) => {
            let addr = t
                .listen
                .parse()
                .map_err(|e| format!("{path}: tls listen {}: {e}", t.listen))?;
            Some((addr, tls::Files::new(t.cert, t.key)))
        }
    };
    let settings = Settings {
        listen: vec![listen],
        unix: f.unix,
        data: f.data,
        limits: Limits::default(),
        rules: Rules {
            anonymous: f.anonymous,
            refuse_retained_commands: f.refuse_retained_commands,
        },
        accounts: f.accounts,
    };
    Ok((settings, tls))
}

/// Serves MQTT over TLS for the standalone broker and reads its files again
/// when they change; the port stops with the task.
fn standalone_tls(handle: &Handle, tls: TlsFiles) -> Result<Option<tokio::task::JoinHandle<()>>, String> {
    let Some((addr, mut files)) = tls else {
        return Ok(None);
    };
    let cert = files.load()?;
    let port = handle.listen_tls(addr, &cert)?;
    eprintln!(
        "homesm mqttsm: MQTT over TLS on {}, certificate SHA-256 {}",
        port.addr(),
        cert.fingerprint()
    );
    if let Some(w) = tls::expiry_warning(cert.not_after, homesm_base::time::now_ms() / 1000) {
        eprintln!("homesm mqttsm: {w}");
    }
    Ok(Some(tokio::task::spawn_local(async move {
        let mut every = tokio::time::interval(TLS_RELOAD_EVERY);
        every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            every.tick().await;
            match files.changed() {
                None => {}
                Some(Ok(c)) => {
                    port.replace(&c);
                    eprintln!(
                        "homesm mqttsm: the TLS certificate was read again, SHA-256 {}",
                        c.fingerprint()
                    );
                }
                Some(Err(e)) => eprintln!("homesm mqttsm: {e}; the certificate read before is still served"),
            }
        }
    })))
}

// text-spaces: meant
const USAGE: &str = "usage: homesm mqttsm --config <file>   run the broker set up by a YAML file
       homesm mqttsm hash              read a password and print its hash for the file";

/// `homesm mqttsm …`: the broker on its own.
pub fn main(args: &[String]) -> ExitCode {
    match args.first().map(String::as_str) {
        Some("hash") => {
            let mut line = String::new();
            if std::io::stdin().read_line(&mut line).is_err() {
                return ExitCode::from(1);
            }
            match hash_password(line.trim_end_matches(['\r', '\n'])) {
                Ok(h) => {
                    println!("{h}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("homesm mqttsm: {e}");
                    ExitCode::from(1)
                }
            }
        }
        Some("--config") => {
            let Some(path) = args.get(1) else {
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            };
            let (settings, tls) = match settings_from_file(path) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("homesm mqttsm: {e}");
                    return ExitCode::from(1);
                }
            };
            let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(rt) => rt,
                Err(e) => {
                    eprintln!("homesm mqttsm: {e}");
                    return ExitCode::from(1);
                }
            };
            let local = tokio::task::LocalSet::new();
            let result = local.block_on(&rt, async move {
                let broker = Broker::bind(settings).await?;
                for a in broker.local_addrs() {
                    eprintln!("homesm mqttsm: listening on {a}");
                }
                let tls = standalone_tls(&broker.handle(), tls)?;
                broker
                    .run(async {
                        let _ = tokio::signal::ctrl_c().await;
                    })
                    .await;
                if let Some(t) = tls {
                    t.abort();
                }
                Ok::<(), String>(())
            });
            match result {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("homesm mqttsm: {e}");
                    ExitCode::from(1)
                }
            }
        }
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}
