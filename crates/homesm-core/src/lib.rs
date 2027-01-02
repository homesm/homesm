//! The core: the home model, access, the one command path, storage and
//! history, the automation host, the API with its event connection, and the
//! module host (architecture.md, "The core").

pub mod access;
pub mod adaptive;
pub mod ai_tools;
pub mod api;
pub mod app_link;
pub mod apps;
pub mod automation;
pub mod backup;
pub mod beside;
pub mod bot_commands;
pub mod building;
pub mod calendar;
pub mod calendar_rules;
pub mod calendars;
pub mod cards;
pub mod changes;
pub mod chat;
pub mod clock;
pub mod commands;
pub mod core;
pub mod cutoff;
pub mod db;
pub mod demo;
pub mod developer;
pub mod drafts;
pub mod energy;
pub mod events;
pub mod firmware;
pub mod first_weather;
pub mod groups;
pub mod health;
pub mod helpers;
pub mod history;
pub mod holidays;
pub mod homes;
pub mod host;
pub mod hours;
pub mod hunches;
pub mod installation;
pub mod interfaces;
pub mod library;
pub mod lists;
pub mod live;
pub mod looks;
pub mod machine;
pub mod maps;
pub mod marketplace;
pub mod mcp;
pub mod menus;
pub mod messaging;
pub mod model;
pub mod moving;
pub mod networks;
pub(crate) mod notifications;
pub mod ops;
pub mod page_drafts;
pub mod panel_photos;
pub mod panels;
pub mod pictures;
pub mod plan;
pub mod presence;
pub mod private;
pub mod proxy;
pub mod qr;
pub mod quiet;
pub mod radar;
pub mod readings;
pub mod reconnect;
pub mod region;
pub mod remote_link;
pub mod replace;
pub mod replay;
pub mod room_lighting;
pub mod roots;
pub mod screen;
pub mod screen_pictures;
pub mod screens;
pub mod serving;
pub mod shared_pages;
pub mod speech;
pub mod stills;
pub mod this_build;
pub mod tunnel_door;
pub mod turns;
pub mod update;
pub mod web;
pub mod ws;
pub mod zones;

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::{DefaultBodyLimit, Request};
use axum::response::Response;
use axum::routing::get;

pub use crate::core::{Config, Core};

/// Request bodies larger than this are refused.
pub const MAX_BODY: usize = 1024 * 1024;
/// History is kept this long by default (10 days).
pub const KEEP_HISTORY_MS: i64 = 10 * homesm_base::time::DAY;

/// Runs the core until it is asked to stop (Ctrl+C, SIGTERM) or to restart
/// (after a restore was staged). Answers whether it is to be started again.
pub async fn run(cfg: Config) -> Result<bool, String> {
    serve(cfg, None).await
}

/// As [`run`], in demo mode (`homesm --demo`, demo.rs): a simulated home that
/// everyone may look at without signing in and no one may change.
pub async fn run_demo(cfg: Config, options: DemoOptions) -> Result<bool, String> {
    serve(cfg, Some(options)).await
}

/// How a demo is started.
#[derive(Debug, Clone, Default)]
pub struct DemoOptions {
    /// The folder of the story its home is made from (`--demo-story`); else
    /// the folder `demo` beside the program, else the small home built in.
    pub story: Option<std::path::PathBuf>,
    /// How its door opens (`--demo-password`, `--demo-open`).
    pub door: demo::door::Opens,
    /// The websites that show its password (`--demo-site`).
    pub sites: Vec<String>,
    /// The file that says which release is the newest (`--demo-newest`).
    pub newest: Option<std::path::PathBuf>,
    /// Where its map's tiles come from (`--demo-map`), as [`maps::demo_map`]
    /// gives it; else the map is drawn ground and no service is reached.
    pub map: Option<String>,
}

/// `demo`: a demo, and how it is started.
async fn serve(cfg: Config, demo: Option<DemoOptions>) -> Result<bool, String> {
    // First of all: a preview whose key cannot be read does not start, and
    // touches nothing.
    let door = match &demo {
        Some(d) => {
            demo::door::Door::new(&d.door, &d.sites)?.map(|door| door.that_knows_the_newest(d.newest.clone()))
        }
        None => None,
    };
    let (demo, story, map) = match demo {
        Some(d) => (true, d.story, d.map),
        None => (false, None, None),
    };
    if demo && cfg.safe_mode {
        return Err("--safe-mode does not go with --demo: nobody could leave it there".into());
    }
    // A demo is open to everyone: no program of anyone's own is attached to
    // one, however it was named.
    if demo && (!cfg.developer.modules.is_empty() || !developer::file_names(&cfg.data_dir).is_empty()) {
        return Err("a developer module does not go with --demo: a public demo attaches no program".into());
    }
    let listen = cfg.listen.clone();
    let bind = async || {
        let l = tokio::net::TcpListener::bind(&listen)
            .await
            .map_err(|e| format!("cannot listen on {listen}: {e}"))?;
        // A connection from this machine may name its source in a PROXY line (proxy.rs).
        proxy::Listener::new(l).map_err(|e| format!("cannot listen on {listen}: {e}"))
    };
    // A demo takes its port before it touches its folder: a start that
    // cannot listen leaves the folder as it was, and one beside a demo that
    // is still making its home empties nothing under it.
    let taken = if demo { Some(bind().await?) } else { None };
    // Before anything else in the folder is read or written: a demo opens
    // only a demo home, and a demo home opens only as a demo.
    demo::prepare_folder(&cfg.data_dir, demo)?;
    // A demo made from a story opens its core where the story begins, months
    // ago, and lives there until its home is made.
    let making = if demo {
        demo::to_make(&cfg.data_dir, &cfg.exe, story.as_deref())?
    } else {
        None
    };
    if backup::apply_pending(&cfg.data_dir)? {
        tracing::info!("a restored home was put in place; the home before it is kept in the data folder");
    }
    // What waited to be brought in or restored from waits no longer.
    moving::clean(&cfg.data_dir);
    // Starts that did not last a minute are counted; after three in a row
    // the core starts in safe mode by itself.
    let starts_file = cfg.data_dir.join("starts");
    let starts: u32 = std::fs::read_to_string(&starts_file)
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0);
    let _ = std::fs::write(&starts_file, (starts + 1).to_string());
    let mut cfg = cfg;
    // Never a demo: nobody could leave the safe mode there, and the start
    // after one that failed makes its home again (demo.rs).
    if starts >= 3 && !cfg.safe_mode && !demo {
        tracing::warn!("the last {starts} starts failed; starting in safe mode");
        cfg.safe_mode = true;
    }
    let core = if demo {
        Core::open_demo(cfg, door, map.as_deref()).await?
    } else {
        clock::at_start(&cfg.data_dir);
        let core = Core::open(cfg).await?;
        clock::begin(&core).await;
        core
    };
    if let Some(demo) = &core.demo {
        demo.told_in(&core.cfg.exe, story.as_deref());
    }
    // What was in the data folder before this start is HomeSM's user's alone
    // from here on, as what it makes from now is (private.rs).
    private::close(&core.cfg.data_dir, &core.cfg.runtime_dir);
    {
        let f = starts_file.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(60)).await;
            let _ = std::fs::write(&f, "0");
        });
    }
    let listener = match taken {
        Some(l) => l,
        None => bind().await?,
    };
    tracing::info!(
        "homesm {} answers on http://{listen}",
        crate::this_build::version()
    );
    // One router, built once: the tunnel door, Remote Link and the undo serve
    // clones of the home listener's.
    let routes = app(core.clone());
    // The tunnel modules' door, before any module starts: they are told where it is.
    let door = tunnel_door::start(&core, routes.clone(), &tunnel_door::AT).await;
    crate::host::Host::start_enabled(&core);
    crate::homes::module_follows(&core);
    crate::automation::start(&core);
    crate::machine::start(&core);
    crate::radar::start(&core);
    crate::energy::device::start(&core);
    let mut home = std::pin::pin!(serve_home(&core, listener, routes.clone()));
    // A demo's listener answers while its home is made: that it is not there
    // yet (demo::guard). A home's own answers once the start is done, and a
    // connection that comes before waits for it.
    if demo {
        tokio::select! {
            biased;
            made = demo::start(&core, &routes, making) => made?,
            // Asked to stop meanwhile: the next start makes the home whole.
            ended = &mut home => {
                crate::host::Host::stop_all(&core).await;
                return ended.map(|()| false);
            }
        }
    }
    // The app's link: its server, and its listener at home once the home
    // has a link key; before Remote Link, which passes it links.
    app_link::start(&core, routes.clone()).await;
    // Remote Link: a home that is linked opens its tunnels again. It
    // never holds the start up and never ends the program (A23).
    remote_link::start(&core, routes.clone()).await;
    tokio::spawn(commands::deadlines(core.clone()));
    // What chat's messages still had to do when the core stopped: of those
    // stored before it answers anything.
    {
        let core = core.clone();
        let started = homesm_base::time::now_ms();
        tokio::spawn(async move { crate::chat::todo::at_start(&core, started).await });
    }
    tokio::spawn(firmware::daily(core.clone()));
    update::start(&core).await;
    tokio::spawn(marketplace::daily(core.clone()));
    tokio::spawn(periodic(core.clone()));
    tokio::spawn(early_writes(core.clone()));
    // The start is done: the code it ran once is let go of once it settles
    // (homesm_modkit::pages).
    homesm_modkit::pages::let_go_after_start();
    home.await?;
    // What came through a tunnel is answered before the modules stop and the
    // state is saved, within the home listener's deadline (cutoff.rs).
    if let Some(d) = door {
        d.stop().await;
    }
    // A calibration puts its part back while the modules still run.
    crate::energy::calibrate::stopping(&core).await;
    crate::automation::save_state(&core).await;
    crate::host::Host::stop_all(&core).await;
    core.flush(true).await;
    crate::chat::idle::stop(&core).await;
    // An orderly stop is not a failed start.
    let _ = std::fs::write(core.cfg.data_dir.join("starts"), "0");
    Ok(core.restart.load(std::sync::atomic::Ordering::Relaxed))
}

/// Serves the home's own listener with the core's service `app` ([`app`],
/// the router the tunnel door and Remote Link share) until the stop is
/// asked (a signal, or [`Core::quit`]), which tells the rest of the core
/// ([`Core::stop`]); then it takes no new connection and ends each open one
/// when its request is answered, and cuts off what is still open
/// [`cutoff::STOP_WAIT`] after the stop was asked (cutoff.rs). A
/// connection whose request's head is not whole [`serving::HEAD_WAIT`]
/// after it was taken, or after its previous answer was flushed, is
/// closed, and so is one whose request's body sends nothing for
/// [`serving::BODY_IDLE`] (serving.rs).
pub async fn serve_home<S>(core: &Arc<Core>, listener: proxy::Listener, app: S) -> Result<(), String>
where
    S: tower::Service<Request, Response = Response, Error = Infallible> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    serve_home_with(core, listener, app, serving::Waits::default()).await
}

/// [`serve_home`], with `waits` in place of [`serving::HEAD_WAIT`] and
/// [`serving::BODY_IDLE`]: a test does not wait 30 s.
pub(crate) async fn serve_home_with<S>(
    core: &Arc<Core>,
    listener: proxy::Listener,
    app: S,
    waits: serving::Waits,
) -> Result<(), String>
where
    S: tower::Service<Request, Response = Response, Error = Infallible> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    // What a web server on this machine passes on comes from its visitor (beside.rs).
    let here = core.clone();
    let app = tower::ServiceExt::map_request(app, move |request| beside::named(&here, request));
    let core2 = core.clone();
    let cut = cutoff::Cutoff::default();
    let cut2 = cut.clone();
    let stop = async move {
        tokio::select! {
            _ = stop_signal() => {}
            _ = core2.quit.notified() => {}
        }
        tracing::info!("stopping");
        cut2.after(cutoff::STOP_WAIT);
        core2.stop.notify_waiters();
    };
    cut.within(serving::serve(cut.listener(listener), app, waits, stop))
        .await
        .map_err(|e| e.to_string())
}

/// Everything the core's listener answers, as one service: the API, the event
/// connection, the MCP endpoint, speech clips, `/robots.txt` and the web UI's
/// files. [`web::headers`] is its outermost layer: every answer, whichever
/// route or layer made it, leaves through it, and a route added here cannot
/// be added beside it. In a demo [`demo::guard`] stands before every route,
/// under the choice of a home, so that it judges the path a request stands
/// for; the demo's tests ask this service, so a guard that is lost here
/// fails them. A demo's door ([`demo::door::stand`]) stands before everything
/// but the headers, and [`remote_link::relayed`] right behind it: what holds
/// only for a request that arrived through the relay. Nothing in
/// it depends on the listener: each request carries its connection's
/// information (an address, the tunnel door's mark, serving.rs, or the
/// relay's, remote_link.rs), so the home's listener, the tunnel door,
/// Remote Link and an undo's steps (changes.rs) share one, built once at
/// the start (`serve`, which [`run`] and [`run_demo`] call) and cloned (a
/// clone shares the routes).
pub fn app(
    core: Arc<Core>,
) -> impl tower::Service<Request, Response = Response, Error = Infallible, Future: Send + 'static>
+ Clone
+ Send
+ 'static {
    let door = core.clone();
    let routes = Router::new()
        .nest("/api/v1", api::routes())
        .route("/ws/v1/events", get(ws::events))
        .merge(mcp::routes())
        // Phones' calendar apps, with app passwords of their own (calendars/dav.rs).
        .merge(calendars::dav::routes())
        // Speech clips for the home's speakers, outside the API (speech.rs).
        .merge(speech::routes())
        // Search engines are told to stay out, signed in or not (web.rs).
        .route("/robots.txt", get(web::robots))
        .fallback(web::static_file)
        .layer(axum::middleware::from_fn_with_state(core.clone(), changes::track))
        // A home with energy off: every energy route answers one way
        // (energy/switch.rs).
        .layer(axum::middleware::from_fn_with_state(
            core.clone(),
            crate::energy::switch::gate,
        ))
        // In a demo: the visitors' limit and the demo's rule, before any route (demo.rs).
        .layer(axum::middleware::from_fn_with_state(core.clone(), demo::guard))
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .with_state(core);
    // A home of this installation named in the path is chosen before routing.
    let homes = tower::Layer::layer(&axum::middleware::from_fn(installation::route_home), routes);
    // A request that arrived through the relay: known crawlers refused (remote_link.rs).
    let relayed = tower::Layer::layer(&axum::middleware::from_fn(remote_link::relayed), homes);
    // A request over the app's link: its address at home, or the relay's
    // mark, beside the link's (app_link.rs); before anything reads either.
    let relayed = tower::Layer::layer(&axum::middleware::from_fn(app_link::marks), relayed);
    // In a demo: its door. What has no pass gets no further (demo/door.rs).
    let behind = tower::Layer::layer(
        &axum::middleware::from_fn_with_state(door, demo::door::stand),
        relayed,
    );
    // Around everything above: the headers every answer carries.
    let service = tower::Layer::layer(&axum::middleware::map_response(web::headers), behind);
    // An undo sends its steps through this same service, a clone of it as
    // Remote Link is given, and builds no router of its own (changes.rs).
    let api = changes::Api::of(service.clone());
    tower::Layer::layer(&axum::Extension(api), service)
}

/// Waits for what asks the program to stop: SIGTERM, Ctrl+C, and on Unix the end of the terminal
/// it runs in (SIGHUP), so that closing its window stops the home in order as well. The last one
/// only with a terminal on standard error: `nohup` leaves none there, and its program goes on.
async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = match signal(SignalKind::terminate()) {
            Ok(s) => s,
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
                return;
            }
        };
        let mut window = std::io::IsTerminal::is_terminal(&std::io::stderr())
            .then(|| signal(SignalKind::hangup()).ok())
            .flatten();
        let closed = async {
            match &mut window {
                Some(w) => {
                    w.recv().await;
                }
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
            () = closed => {}
        }
    }
    // On Windows also the end of its console window, and the program that started this one
    // ([`stop_now`]).
    #[cfg(windows)]
    {
        let mut window = tokio::signal::windows::ctrl_close().ok();
        let closed = async {
            match &mut window {
                Some(w) => {
                    w.recv().await;
                }
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            () = closed => {}
            () = STOP_NOW.notified() => {}
        }
    }
}

#[cfg(windows)]
static STOP_NOW: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Has this program's core stop in order, as Ctrl+C does; one that is still starting stops once
/// it has started.
#[cfg(windows)]
pub fn stop_now() {
    STOP_NOW.notify_one();
}

/// Once a minute: chat's minute, and the timers looked at again. Every
/// second minute
/// ([`history::FLUSH_EVERY`]): write last values and history. Once an
/// hour: delete history older than the time it is kept, the 5-minute
/// statistics older than history and the homes' mode changes past the time
/// they are kept, and check the energy budgets' alerts.
async fn periodic(core: Arc<Core>) {
    let mut minute = tokio::time::interval(Duration::from_secs(60));
    minute.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let every = (history::FLUSH_EVERY / homesm_base::time::MINUTE) as u64;
    let mut n: u64 = 0;
    loop {
        minute.tick().await;
        // After a step of the clock (its first setting by the network, on a
        // machine without a battery for it) a sleep until a timer's time is
        // too long or too short.
        core.wake.notify_one();
        clock::look(&core).await;
        if n.is_multiple_of(every) {
            core.flush(false).await;
            // The closed days' energy documents, beside the loop's writes.
            crate::energy::days::after_flush(&core);
        }
        crate::chat::idle::tick(&core).await;
        if n.is_multiple_of(60) {
            let now = homesm_base::time::now_ms();
            let r = core
                .db
                .call(move |dbs| Ok(dbs.purge_history(now, KEEP_HISTORY_MS)))
                .await;
            if let Ok(purged) = r {
                if !purged.removed.is_empty() {
                    tracing::info!("history: removed {}", purged.removed.join(", "));
                }
                for (week, e) in purged.failed {
                    tracing::warn!(
                        "history: {week}.db could not be deleted, and is tried again each hour until it is: {e}"
                    );
                }
            }
            // The energy budgets' alerts, from the hour that closed.
            crate::energy::budget::hour_closed(&core);
            // The homes' mode changes past the 60 days they are kept.
            if let Err(e) = core
                .db
                .call(move |dbs| crate::presence::modes::purge(dbs, now))
                .await
            {
                tracing::warn!("presence: purging the record of the modes: {e}");
            }
            // Beside the loop's writes, not in their way.
            if !PURGING.swap(true, std::sync::atomic::Ordering::Relaxed) {
                let core = core.clone();
                tokio::spawn(async move {
                    purge_stat_5min(&core, now - KEEP_HISTORY_MS).await;
                    PURGING.store(false, std::sync::atomic::Ordering::Relaxed);
                });
            }
        }
        n += 1;
    }
}

/// Writes history at once each time its buffer fills
/// ([`history::History::early_write`]), beside the loop of [`periodic`]:
/// one write at a time, none after a failed one until a write not early
/// has run ([`Core::flush_early`]).
pub(crate) async fn early_writes(core: Arc<Core>) {
    let early = crate::core::lock(&core.history).early_write();
    loop {
        early.notified().await;
        core.flush_early().await;
    }
}

/// Whether the purge of 5-minute rows runs.
static PURGING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Deletes the 5-minute statistics of the 15-minute buckets before the one
/// of `before`, a bucket of every value a call of the writer, so that other
/// work goes on between them (architecture.md, "Storage").
pub(crate) async fn purge_stat_5min(core: &Core, before: i64) -> usize {
    let mut gone = 0;
    loop {
        match core.db.call(move |dbs| dbs.purge_stat_5min(before)).await {
            Ok(Some(n)) => gone += n,
            Ok(None) => break,
            Err(e) => {
                tracing::warn!("statistics: purging 5-minute rows: {e}");
                break;
            }
        }
    }
    if gone > 0 {
        tracing::info!("statistics: removed {gone} 5-minute rows older than they are kept");
    }
    gone
}
