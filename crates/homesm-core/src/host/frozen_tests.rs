//! A module that is there and answers nothing (module-protocol.md, "A
//! connection, start to end"): it is asked, ended and started again, and a
//! quiet one that answers is left alone. The module is played by the test,
//! at the socket of one a service manager runs; a second of its silence is
//! 10 ms here.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use futures_util::{SinkExt, StreamExt};
use homesm_base::Quality;
use proto::Incoming;
use proto::transport::{Listener, endpoint_for, ws_server};

use super::*;

/// A module of one lamp, and what the test does with it.
#[derive(Default)]
struct Played {
    /// It reads nothing from now on, its connection kept open.
    frozen: AtomicBool,
    /// The connections it took, and the pings it read.
    connections: AtomicUsize,
    pings: AtomicUsize,
}

async fn play(mut listener: Listener, played: Arc<Played>) {
    let mut held = Vec::new();
    loop {
        let stream = listener.accept(None).await.unwrap();
        let mut ws = ws_server(stream).await.unwrap();
        played.connections.fetch_add(1, Ordering::SeqCst);
        loop {
            if played.frozen.load(Ordering::SeqCst) {
                // The next connection finds it thawed.
                played.frozen.store(false, Ordering::SeqCst);
                held.push(ws);
                break;
            }
            let msg = match tokio::time::timeout(Duration::from_millis(5), ws.next()).await {
                Err(_) => continue,
                Ok(Some(Ok(msg))) => msg,
                Ok(_) => break,
            };
            if matches!(msg, Message::Ping(_)) {
                played.pings.fetch_add(1, Ordering::SeqCst);
            }
            let Message::Text(text) = msg else { continue };
            let Ok(Incoming::Request { id, method, .. }) = Incoming::parse(text.as_str()) else {
                continue;
            };
            let cursor = json!({"session": "s1", "seq": 1});
            let result = match method.as_str() {
                method::HELLO => json!({"protocol": 1,
                    "module": {"id": "sim", "name": "Played", "version": "1", "offers": []}}),
                method::INVENTORY_SNAPSHOT => json!({"cursor": cursor, "devices": [{
                    "device": "lamp", "identifiers": [], "availability": "online",
                    "parts": [{"part": "main", "capabilities": [{"capability": "onoff"}]}]}]}),
                method::VALUES_SNAPSHOT => json!({"cursor": cursor, "readings": [{
                    "device": "lamp", "part": "main", "capability": "onoff", "value": "on",
                    "data": true, "at": 5, "quality": "fresh"}]}),
                method::HEALTH => json!({"state": "ok"}),
                _ => json!({}),
            };
            ws.send(Message::text(rpc::response(id, &result))).await.unwrap();
        }
    }
}

async fn core() -> (PathBuf, Arc<Core>) {
    let dir = std::env::temp_dir().join(format!("homesm-frozen-{}", homesm_base::ids::random(8)));
    let core = Core::open(Config {
        data_dir: dir.clone(),
        runtime_dir: dir.join("run"),
        listen: "127.0.0.1:0".into(),
        link_listen: None,
        ui_dir: None,
        exe: dir.join("no such program"),
        safe_mode: false,
        remote_link: Default::default(),
        zeesm: None,
        zwsm: None,
        mtsm: None,
        thsm: None,
        tssm: None,
        service_modules: vec!["sim".into()],
        developer: Default::default(),
        beside: Default::default(),
    })
    .await
    .unwrap();
    core.host.watch_second_ms.store(10, Ordering::Relaxed);
    (dir, core)
}

/// A core connected to the played module, which runs.
async fn running() -> (PathBuf, Arc<Core>, Arc<Played>) {
    let (dir, core) = core().await;
    let played = Arc::new(Played::default());
    let listener = Listener::bind(&endpoint_for(&dir.join("run"), "sim")).unwrap();
    tokio::spawn(play(listener, played.clone()));
    Host::start(&core, "sim");
    wait_for(&core, "running", |m| m.state == "running").await;
    (dir, core, played)
}

async fn wait_for(core: &Arc<Core>, what: &str, holds: impl Fn(&ModRt) -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !holds(&lock(&core.host.mods)["sim"]) {
        assert!(tokio::time::Instant::now() < deadline, "not {what}: {:?}", {
            let mods = lock(&core.host.mods);
            (mods["sim"].state.clone(), mods["sim"].detail.clone())
        });
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn lamp(core: &Core) -> Quality {
    lock(&core.model)
        .values
        .iter()
        .find(|(k, _)| k.2 == "onoff")
        .unwrap()
        .1
        .quality
}

/// A module with nothing to say is asked whether it is there, answers, and
/// stays as it is.
#[tokio::test]
async fn a_quiet_module_that_answers_is_left_alone() {
    let (dir, core, played) = running().await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while played.pings.load(Ordering::SeqCst) < 4 {
        assert!(tokio::time::Instant::now() < deadline, "never asked");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(played.connections.load(Ordering::SeqCst), 1);
    {
        let mods = lock(&core.host.mods);
        assert_eq!(mods["sim"].state, "running");
        assert!(mods["sim"].failures.is_empty());
    }
    assert_eq!(lamp(&core), Quality::Fresh);
    Host::stop(&core, "sim").await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// A module that freezes has failed as one that stopped: its readings are
/// stale, the reason is shown, and it is connected to again and runs.
#[tokio::test]
async fn a_frozen_module_is_noticed_and_comes_back() {
    let (dir, core, played) = running().await;
    assert_eq!(lamp(&core), Quality::Fresh);
    played.frozen.store(true, Ordering::SeqCst);
    wait_for(&core, "failed", |m| {
        m.failures.len() == 1 && m.detail.as_deref() == Some("stopped answering; starting again in 5 s")
    })
    .await;
    assert_eq!(lamp(&core), Quality::Stale);
    wait_for(&core, "running again", |m| m.state == "running").await;
    assert_eq!(played.connections.load(Ordering::SeqCst), 2);
    assert_eq!(lamp(&core), Quality::Fresh);
    Host::stop(&core, "sim").await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// A frozen module whose socket is full of what it did not read does not
/// hold the core: the message it does not take ends it, and who waits for an
/// answer is told.
#[tokio::test]
async fn a_module_that_takes_no_message_is_frozen() {
    let (dir, core, played) = running().await;
    // This connection's silence is 10 minutes: only a write that is not
    // taken can end it.
    core.host.watch_second_ms.store(10_000, Ordering::Relaxed);
    assert!(Host::restart(&core, "sim").await);
    wait_for(&core, "connected again", |m| {
        m.state == "running" && played.connections.load(Ordering::SeqCst) == 2
    })
    .await;
    core.host.watch_second_ms.store(10, Ordering::Relaxed);
    played.frozen.store(true, Ordering::SeqCst);
    let big = "x".repeat(900_000);
    let calls = (0..8).map(|_| {
        core.host
            .call("sim", method::HEALTH, json!({ "pad": big }), 60_000)
    });
    let answers = tokio::time::timeout(Duration::from_secs(10), futures_util::future::join_all(calls))
        .await
        .expect("the calls end with the connection");
    assert!(answers.iter().any(Result::is_err), "{answers:?}");
    wait_for(&core, "failed", |m| m.failures.len() == 1).await;
    Host::stop(&core, "sim").await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// A program that froze after it opened its socket takes a connection and
/// answers nothing on it: its start ends, with the reason.
#[tokio::test]
async fn a_module_frozen_at_its_start_is_noticed() {
    let (dir, core) = core().await;
    let _listener = Listener::bind(&endpoint_for(&dir.join("run"), "sim")).unwrap();
    Host::start(&core, "sim");
    wait_for(&core, "failed", |m| {
        m.failures.len() == 1
            && m.detail
                .as_deref()
                .is_some_and(|d| d.contains("no answer within 10 s"))
    })
    .await;
    Host::stop(&core, "sim").await;
    let _ = std::fs::remove_dir_all(&dir);
}
