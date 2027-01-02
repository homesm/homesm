//! Developer modules against a core of its own (developer.rs;
//! module-protocol.md, "A developer module"): a program of the
//! administrator's own, played by the test, is connected to at its own
//! socket and never started; it is marked; what it says of itself is
//! bounded; the id it says is checked; an id of HomeSM's own is refused;
//! nothing is connected to in the safe mode or while it is turned off; a
//! backup asks it for nothing; it moves only its own devices, operations
//! and set-up conversations.

use axum::http::StatusCode;
use futures_util::{SinkExt, StreamExt};
use proto::Incoming;
use proto::transport::{Listener, developer_endpoint_for, ws_server};

use super::*;
use crate::api::tests::{As, call, person, session};
use crate::api::{Asker, system_json};
use crate::core::Config;
use crate::model::{Right, Rights};

/// What a core is started with: these developer modules named, as
/// `--developer-module` names them, the user their programs run as, and the
/// modules a service manager runs. Its own program is one that cannot be
/// started: a developer module that the core tried to start would fail.
fn config_of(named: &[&str], safe_mode: bool, service: &[&str], user: Option<&str>) -> Config {
    let dir = std::env::temp_dir().join(format!("homesm-developer-{}", homesm_base::ids::random(8)));
    Config {
        data_dir: dir.clone(),
        runtime_dir: dir.join("run"),
        listen: "127.0.0.1:0".into(),
        link_listen: None,
        ui_dir: None,
        exe: dir.join("no such program"),
        safe_mode,
        remote_link: Default::default(),
        zeesm: None,
        zwsm: None,
        mtsm: None,
        thsm: None,
        tssm: None,
        service_modules: service.iter().map(|n| (*n).to_owned()).collect(),
        developer: crate::developer::Options {
            modules: named.iter().map(|n| (*n).to_owned()).collect(),
            user: user.map(str::to_owned),
        },
        beside: Default::default(),
    }
}

async fn core_of(
    named: &[&str],
    safe_mode: bool,
    service: &[&str],
    user: Option<&str>,
) -> (PathBuf, Arc<Core>) {
    let cfg = config_of(named, safe_mode, service, user);
    let dir = cfg.data_dir.clone();
    (dir, Core::open(cfg).await.unwrap())
}

/// A core with these developer modules named at its start.
async fn core_with(named: &[&str], safe_mode: bool) -> (PathBuf, Arc<Core>) {
    core_of(named, safe_mode, &[], None).await
}

/// What a played program answers, where it differs from the plain one.
#[derive(Default)]
struct Plays {
    /// The `module` of its `hello`.
    hello: Option<Json>,
    /// Its devices, in place of the one jar.
    devices: Option<Json>,
    /// The last readings it answers.
    readings: Option<Json>,
    /// Its answer to `setup.start` and to `setup.step`.
    setup: Option<Json>,
    /// It answers `setup.start` with a step titled by the language the
    /// core asked for (`none` without one).
    says_language: bool,
    /// A device that joins, with one reading, as soon as the first of the
    /// two snapshots is answered: the second has it, and so does the
    /// subscription from a cursor before it.
    joins: Option<(Json, Json)>,
}

/// What a played program is told to send: a notification's method and its
/// parameters.
type Say = mpsc::UnboundedSender<(&'static str, Json)>;

/// A program at `endpoint`, the person's own or one a service manager runs:
/// it answers as `plays` says, and every request it is sent is told on the
/// first channel. What is put on the second channel it sends to the core on
/// its connection.
fn played(endpoint: &str, says: &'static str, plays: Plays) -> (mpsc::UnboundedReceiver<String>, Say) {
    let mut listener = Listener::bind(endpoint).unwrap();
    let (asked_tx, asked) = mpsc::unbounded_channel();
    let (say, mut said) = mpsc::unbounded_channel::<(&'static str, Json)>();
    tokio::spawn(async move {
        loop {
            let stream = listener.accept(None).await.unwrap();
            let mut ws = ws_server(stream).await.unwrap();
            // Its changes so far: the device that joins is the second, its
            // reading the third.
            let mut seq = 1;
            loop {
                let text = tokio::select! {
                    msg = ws.next() => match msg {
                        Some(Ok(Message::Text(text))) => text,
                        Some(Ok(_)) => continue,
                        _ => break,
                    },
                    Some((method, params)) = said.recv() => {
                        if ws.send(Message::text(rpc::notification(method, &params))).await.is_err() {
                            break;
                        }
                        continue;
                    }
                };
                let Ok(Incoming::Request { id, method, params }) = Incoming::parse(text.as_str()) else {
                    continue;
                };
                let _ = asked_tx.send(method.clone());
                let language = params
                    .get("language")
                    .and_then(Json::as_str)
                    .unwrap_or("none")
                    .to_owned();
                let cursor = json!({"session": "s1", "seq": seq});
                let joined = plays.joins.as_ref().filter(|_| seq > 1);
                let with = |list: Json, more: Option<&Json>| {
                    let mut list = list;
                    list.as_array_mut().unwrap().extend(more.cloned());
                    list
                };
                let result = match method.as_str() {
                    method::HELLO => json!({"protocol": 1, "module": plays.hello.clone().unwrap_or_else(
                        || json!({"id": says, "name": says, "version": "0.1.0", "offers": []}))}),
                    method::INVENTORY_SNAPSHOT => json!({"cursor": cursor, "devices":
                        with(plays.devices.clone().unwrap_or_else(|| json!([{
                            "device": "jar", "maker": "Nimbus",
                            "identifiers": [{"scheme": "serial", "value": "n1"}], "availability": "online",
                            "parts": [{"part": "main", "capabilities": [{"capability": "onoff"}]}]}])),
                            joined.map(|j| &j.0))}),
                    method::VALUES_SNAPSHOT => json!({"cursor": cursor,
                        "readings": with(plays.readings.clone().unwrap_or_else(|| json!([])),
                            joined.map(|j| &j.1))}),
                    method::HEALTH => json!({"state": "ok"}),
                    method::SETUP_START if plays.says_language => {
                        json!({"flow_id": format!("f_{language}"), "step": {"kind": "done", "title": language}})
                    }
                    method::SETUP_START | method::SETUP_STEP => {
                        plays.setup.clone().unwrap_or_else(|| json!({}))
                    }
                    _ => json!({}),
                };
                if ws.send(Message::text(rpc::response(id, &result))).await.is_err() {
                    break;
                }
                let Some((device, reading)) = &plays.joins else {
                    continue;
                };
                if method == method::INVENTORY_SNAPSHOT || method == method::VALUES_SNAPSHOT {
                    seq = 3;
                }
                if method == method::SUBSCRIBE {
                    let from = params["from"]["seq"].as_u64().unwrap_or(seq);
                    let at = |n: u64| json!({"session": "s1", "seq": n});
                    for (n, method, what) in [
                        (
                            2,
                            method::INVENTORY_CHANGED,
                            json!({"cursor": at(2), "added": [device]}),
                        ),
                        (
                            3,
                            method::VALUES_CHANGED,
                            json!({"cursor": at(3), "readings": [reading]}),
                        ),
                    ] {
                        if n > from {
                            let _ = ws.send(Message::text(rpc::notification(method, &what))).await;
                        }
                    }
                }
            }
        }
    });
    (asked, say)
}

/// The person's program: it listens at `endpoint`, says in `hello` that it
/// is the module `says` with `name`, and holds one jar. Every request it is
/// sent is told on the channel.
fn program(endpoint: &str, says: &'static str, name: String) -> mpsc::UnboundedReceiver<String> {
    let hello = json!({"id": says, "name": name, "version": "0.1.0", "offers": []});
    played(
        endpoint,
        says,
        Plays {
            hello: Some(hello),
            ..Plays::default()
        },
    )
    .0
}

async fn wait_for(core: &Arc<Core>, id: &str, what: &str, holds: impl Fn(&ModRt) -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        if lock(&core.host.mods).get(id).is_some_and(&holds) {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{id} is not {what}: {:?}",
            lock(&core.host.mods)
                .get(id)
                .map(|m| (m.state.clone(), m.detail.clone()))
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn devices_of(core: &Core, module: &str) -> usize {
    lock(&core.model)
        .devices
        .values()
        .filter(|d| d.module == module)
        .count()
}

/// A module that finds its devices while the core connects loses none of
/// them: one that joins between the two snapshots is there, with its value
/// (module-protocol.md, "A connection, start to end").
#[tokio::test]
async fn a_device_that_joins_while_the_core_connects_is_kept() {
    let (dir, core) = core_with(&["nimbus"], false).await;
    let endpoint = developer_endpoint_for(&dir.join("run"), "nimbus");
    let kettle = json!({"device": "kettle", "maker": "Nimbus",
        "identifiers": [{"scheme": "serial", "value": "n2"}], "availability": "online",
        "parts": [{"part": "main", "capabilities": [{"capability": "onoff"}]}]});
    let on = json!({"device": "kettle", "part": "main", "capability": "onoff", "value": "on",
        "data": true, "quality": "fresh", "at": now_ms()});
    let _program = played(
        &endpoint,
        "nimbus",
        Plays {
            joins: Some((kettle, on)),
            ..Plays::default()
        },
    );
    Host::start_enabled(&core);
    wait_for(&core, "nimbus", "running", |m| m.state == "running").await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let said = {
            let m = lock(&core.model);
            let id = m.device_id_for("nimbus", "kettle").cloned();
            id.and_then(|id| {
                m.values
                    .iter()
                    .find(|(k, _)| k.0 == id)
                    .map(|(_, v)| v.data.clone())
            })
        };
        if said == Some(homesm_base::Data::Bool(true)) {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "the kettle: {said:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(devices_of(&core, "nimbus"), 2);
}

/// The core connects to the person's program at the developer modules' own
/// socket folder and starts nothing; the module is on without a line in the
/// database, is marked, has no memory cap and no data folder, and its name
/// is cut. Its devices are kept under its id. A backup of the home asks it
/// for nothing and holds nothing of it.
#[tokio::test]
async fn a_program_of_one_s_own_is_connected_to_never_started_and_marked() {
    let (dir, core) = core_with(&["nimbus"], false).await;
    let endpoint = developer_endpoint_for(&dir.join("run"), "nimbus");
    assert_ne!(
        endpoint,
        proto::transport::endpoint_for(&dir.join("run"), "nimbus")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert!(endpoint.ends_with("/run/developer/nimbus.sock"), "{endpoint}");
        let folder = std::fs::metadata(proto::transport::developer_dir(&dir.join("run"))).unwrap();
        assert_eq!(folder.permissions().mode() & 0o7777, 0o700);
    }
    let mut asked = program(&endpoint, "nimbus", format!(" Nimbus\n jars {}", "x".repeat(100)));
    assert!(lock(&core.host.mods)["nimbus"].enabled);
    assert_eq!(lock(&core.host.mods)["nimbus"].name, "nimbus");
    Host::start_enabled(&core);
    wait_for(&core, "nimbus", "running", |m| m.state == "running").await;

    let j = core.host.json(&core, "nimbus").unwrap();
    assert_eq!(j["developer"], true);
    assert!(j.get("memory_cap_bytes").is_none(), "{j}");
    let name = j["name"].as_str().unwrap();
    assert_eq!(name.chars().count(), crate::developer::MAX_NAME);
    assert!(name.starts_with("Nimbus jars xxx"), "{name}");
    assert_eq!(j["version"], "0.1.0");
    assert_eq!(devices_of(&core, "nimbus"), 1);
    assert!(
        lock(&core.model)
            .devices
            .values()
            .any(|d| d.module == "nimbus" && d.module_device == "jar")
    );
    // A module of HomeSM's own is not marked.
    assert!(core.host.json(&core, "sim").unwrap().get("developer").is_none());
    // Nothing was made for it in the data folder.
    assert!(!dir.join("modules").join("nimbus").exists());

    // Every page says so to a person who is signed in, and to no stranger.
    assert!(Host::developer_mode(&core));
    assert_eq!(system_json(&core, Asker::Person, None)["developer_mode"], true);
    assert_eq!(
        system_json(&core, Asker::Installation, None)["developer_mode"],
        true
    );
    assert!(
        system_json(&core, Asker::Stranger, None)
            .get("developer_mode")
            .is_none()
    );

    // A backup of the home: the program is not asked, and nothing of it is kept.
    let backup = crate::backup::make(&core).await.unwrap();
    let summary: Json =
        serde_json::from_slice(&std::fs::read(dir.join("backups").join(format!("{backup}.json"))).unwrap())
            .unwrap();
    assert!(
        !summary["modules"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m == "nimbus"),
        "{summary}"
    );
    let mut methods = Vec::new();
    while let Ok(m) = asked.try_recv() {
        methods.push(m);
    }
    assert_eq!(
        methods,
        [
            method::HELLO,
            method::VALUES_SNAPSHOT,
            method::INVENTORY_SNAPSHOT,
            method::HEALTH,
            method::SUBSCRIBE
        ]
    );

    // The safe mode ends the connection, and nothing connects again in it.
    core.set_safe_mode(true).await.unwrap();
    wait_for(&core, "nimbus", "stopped", |m| m.state == "stopped").await;
    assert!(!Host::developer_mode(&core));
    assert!(
        system_json(&core, Asker::Person, None)
            .get("developer_mode")
            .is_none()
    );
    Host::start(&core, "nimbus");
    Host::restart(&core, "nimbus").await;
    Host::start_enabled(&core);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(lock(&core.host.mods)["nimbus"].state, "stopped");
    assert!(
        asked.try_recv().is_err(),
        "nothing is asked of it in the safe mode"
    );
    // Left, it is connected to again.
    core.set_safe_mode(false).await.unwrap();
    wait_for(&core, "nimbus", "running", |m| m.state == "running").await;
    assert!(Host::developer_mode(&core));
    Host::stop(&core, "nimbus").await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// A core that starts in the safe mode connects to no developer module.
#[tokio::test]
async fn nothing_is_connected_to_when_the_core_starts_in_the_safe_mode() {
    let (dir, core) = core_with(&["nimbus"], true).await;
    let mut asked = program(
        &developer_endpoint_for(&dir.join("run"), "nimbus"),
        "nimbus",
        "Nimbus jars".into(),
    );
    Host::start_enabled(&core);
    Host::start(&core, "nimbus");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(lock(&core.host.mods)["nimbus"].state, "stopped");
    assert!(asked.try_recv().is_err());
    assert!(!Host::developer_mode(&core));
    assert_eq!(devices_of(&core, "nimbus"), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A program that says another id in its `hello` is not taken for the
/// module that was named: it is reported as incompatible, nothing more is
/// asked of it and none of its devices reaches the home.
#[tokio::test]
async fn a_program_that_says_another_id_is_refused() {
    let (dir, core) = core_with(&["nimbus"], false).await;
    let mut asked = program(
        &developer_endpoint_for(&dir.join("run"), "nimbus"),
        "zigbee",
        "Zigbee".into(),
    );
    Host::start_enabled(&core);
    wait_for(&core, "nimbus", "refused", |m| {
        m.detail
            .as_deref()
            .is_some_and(|d| d.contains("the program says it is the module 'zigbee', not 'nimbus'"))
    })
    .await;
    assert_ne!(lock(&core.host.mods)["nimbus"].state, "running");
    // Its name stays the id: what it said of itself is not shown.
    assert_eq!(lock(&core.host.mods)["nimbus"].name, "nimbus");
    assert_eq!(asked.recv().await.as_deref(), Some(method::HELLO));
    assert!(asked.try_recv().is_err(), "only hello was asked");
    assert_eq!(devices_of(&core, "nimbus"), 0);
    assert_eq!(devices_of(&core, "zigbee"), 0);
    // Answering wrongly is a failure, counted as for any module, and a
    // program that never ran is not said to run.
    wait_for(&core, "nimbus", "counted", |m| m.failures.len() == 1).await;
    {
        let mods = lock(&core.host.mods);
        let m = &mods["nimbus"];
        assert_ne!(m.state, "waiting");
        assert!(m.started.is_none());
    }
    assert!(core.host.json(&core, "nimbus").unwrap().get("started").is_none());
    Host::stop(&core, "nimbus").await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// The person's program for as long as it is wanted: it answers as the
/// plain one, with no devices, and when told to leave it ends its
/// connection and stops listening.
fn leaving(endpoint: &str, says: &'static str) -> oneshot::Sender<()> {
    let mut listener = Listener::bind(endpoint).unwrap();
    let (leave, mut told) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let stream = listener.accept(None).await.unwrap();
        let mut ws = ws_server(stream).await.unwrap();
        loop {
            let text = tokio::select! {
                msg = ws.next() => match msg {
                    Some(Ok(Message::Text(text))) => text,
                    Some(Ok(_)) => continue,
                    _ => break,
                },
                _ = &mut told => break,
            };
            let Ok(Incoming::Request { id, method, .. }) = Incoming::parse(text.as_str()) else {
                continue;
            };
            let cursor = json!({"session": "s1", "seq": 1});
            let result = match method.as_str() {
                method::HELLO => {
                    json!({"protocol": 1, "module": {"id": says, "name": says, "version": "0.1.0", "offers": []}})
                }
                method::INVENTORY_SNAPSHOT => json!({"cursor": cursor, "devices": []}),
                method::VALUES_SNAPSHOT => json!({"cursor": cursor, "readings": []}),
                method::HEALTH => json!({"state": "ok"}),
                _ => json!({}),
            };
            if ws.send(Message::text(rpc::response(id, &result))).await.is_err() {
                break;
            }
        }
        drop(ws);
        drop(listener);
    });
    leave
}

/// A program of one's own that is away is waited for, not failed: the
/// module is `waiting`, looked for again after 5 s (not sooner) and then
/// after 30 s, with no failure counted and no time it ran; a restart looks
/// at once and starts the pauses again; and turning the module off and the
/// safe mode end the waiting at once. In real seconds.
#[tokio::test]
async fn a_program_that_is_away_is_waited_for_and_not_counted() {
    let (dir, core) = core_with(&["nimbus"], false).await;
    let endpoint = developer_endpoint_for(&dir.join("run"), "nimbus");
    let not_counted = |core: &Arc<Core>| {
        let mods = lock(&core.host.mods);
        let m = &mods["nimbus"];
        assert!(m.failures.is_empty(), "{:?}", m.failures);
        assert!(m.started.is_none());
    };
    Host::start_enabled(&core);
    wait_for(&core, "nimbus", "waiting 5 s", |m| {
        m.state == "waiting"
            && m.detail
                .as_deref()
                .is_some_and(|d| d.ends_with("looking again in 5 s"))
    })
    .await;
    let first = tokio::time::Instant::now();
    not_counted(&core);
    let j = core.host.json(&core, "nimbus").unwrap();
    assert_eq!(j["state"], "waiting");
    assert_eq!(j["restarts"], 0);
    assert!(j.get("started").is_none(), "{j}");
    // Every page still says that a program of one's own is attached.
    assert!(Host::developer_mode(&core));
    wait_for(&core, "nimbus", "waiting 30 s", |m| {
        m.state == "waiting"
            && m.detail
                .as_deref()
                .is_some_and(|d| d.ends_with("looking again in 30 s"))
    })
    .await;
    // The first pause was waited out, not skipped.
    assert!(
        first.elapsed() >= Duration::from_millis(4_500),
        "{:?}",
        first.elapsed()
    );
    not_counted(&core);

    // The program comes; a restart looks for it at once.
    let leave = leaving(&endpoint, "nimbus");
    let asked = tokio::time::Instant::now();
    assert!(Host::restart(&core, "nimbus").await);
    wait_for(&core, "nimbus", "running", |m| m.state == "running").await;
    assert!(asked.elapsed() < Duration::from_secs(5), "{:?}", asked.elapsed());
    assert!(lock(&core.host.mods)["nimbus"].started.is_some());

    // It goes away: the restart started the pauses from the first again.
    leave.send(()).unwrap();
    wait_for(&core, "nimbus", "waiting 5 s again", |m| {
        m.state == "waiting"
            && m.detail
                .as_deref()
                .is_some_and(|d| d.ends_with("looking again in 5 s"))
    })
    .await;
    not_counted(&core);

    // Turning it off ends the waiting at once.
    let off = tokio::time::Instant::now();
    Host::stop(&core, "nimbus").await;
    wait_for(&core, "nimbus", "stopped", |m| m.state == "stopped").await;
    assert!(off.elapsed() < Duration::from_secs(2), "{:?}", off.elapsed());

    // And so does the safe mode.
    Host::start(&core, "nimbus");
    wait_for(&core, "nimbus", "waiting", |m| m.state == "waiting").await;
    let safe = tokio::time::Instant::now();
    core.set_safe_mode(true).await.unwrap();
    wait_for(&core, "nimbus", "stopped", |m| m.state == "stopped").await;
    assert!(safe.elapsed() < Duration::from_secs(2), "{:?}", safe.elapsed());
    not_counted(&core);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A module left stopped after its failures names its last lines, and one
/// whose output HomeSM does not read says only why it failed.
#[test]
fn a_module_with_no_lines_says_none() {
    assert_eq!(
        stopped_detail("exited (1)", vec!["c".into(), "b".into(), "a".into()]),
        "exited (1). Last lines: a | b | c"
    );
    assert_eq!(
        stopped_detail("the connection closed", Vec::new()),
        "the connection closed"
    );
}

/// No program at the socket: the module says where the core looks for it.
#[tokio::test]
async fn a_program_that_is_not_there_is_named_with_its_socket() {
    let (dir, core) = core_with(&["nimbus"], false).await;
    Host::start_enabled(&core);
    let endpoint = developer_endpoint_for(&dir.join("run"), "nimbus");
    wait_for(&core, "nimbus", "waiting", |m| {
        m.detail
            .as_deref()
            .is_some_and(|d| d.contains("your program is not running") && d.contains(&endpoint))
    })
    .await;
    Host::stop(&core, "nimbus").await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// When a played program ends its connection.
#[derive(Clone, Copy, Debug)]
enum Drops {
    /// As soon as the core connects, before the WebSocket's handshake.
    AtAccept,
    /// When it is asked its `hello`, without an answer.
    AtHello,
    /// Once it answered everything the start asks: it ran.
    Running,
}

/// A program at `endpoint` that ends every connection as `drops` says, and
/// goes on listening. Each connection is told on the channel.
fn dropping(endpoint: &str, says: &'static str, drops: Drops) -> mpsc::UnboundedReceiver<()> {
    dropping_until(
        endpoint,
        says,
        drops,
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
    )
}

/// As [`dropping`], until `mended` is set: a connection that comes then is
/// kept, as a program that was mended keeps it.
fn dropping_until(
    endpoint: &str,
    says: &'static str,
    drops: Drops,
    mended: Arc<std::sync::atomic::AtomicBool>,
) -> mpsc::UnboundedReceiver<()> {
    let mut listener = Listener::bind(endpoint).unwrap();
    let (came_tx, came) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            let Ok(stream) = listener.accept(None).await else {
                return;
            };
            let _ = came_tx.send(());
            let keeps = mended.load(std::sync::atomic::Ordering::Relaxed);
            if matches!(drops, Drops::AtAccept) && !keeps {
                drop(stream);
                continue;
            }
            let Ok(mut ws) = ws_server(stream).await else {
                continue;
            };
            while let Some(Ok(msg)) = ws.next().await {
                let Message::Text(text) = msg else { continue };
                let Ok(Incoming::Request { id, method, .. }) = Incoming::parse(text.as_str()) else {
                    continue;
                };
                if matches!(drops, Drops::AtHello) && !keeps {
                    break;
                }
                let cursor = json!({"session": "s1", "seq": 1});
                let result = match method.as_str() {
                    method::HELLO => {
                        json!({"protocol": 1, "module": {"id": says, "name": says, "version": "0.1.0", "offers": []}})
                    }
                    method::INVENTORY_SNAPSHOT => json!({"cursor": cursor, "devices": []}),
                    method::VALUES_SNAPSHOT => json!({"cursor": cursor, "readings": []}),
                    method::HEALTH => json!({"state": "ok"}),
                    _ => json!({}),
                };
                if ws.send(Message::text(rpc::response(id, &result))).await.is_err()
                    || (method == method::SUBSCRIBE && !keeps)
                {
                    break;
                }
            }
        }
    });
    came
}

/// How many times "Your own program (nimbus) started" was written in the
/// activity log, told on `events`, are added to `n`.
fn count_starts(events: &mut tokio::sync::broadcast::Receiver<Arc<crate::events::Event>>, n: &mut usize) {
    use tokio::sync::broadcast::error::TryRecvError;
    loop {
        match events.try_recv() {
            Ok(ev) => {
                if matches!(ev.topic, Topic::Activity { .. })
                    && ev.data.to_string().contains("Your own program (nimbus) started")
                {
                    *n += 1;
                }
            }
            Err(TryRecvError::Lagged(_)) => {}
            Err(_) => return,
        }
    }
}

/// A program that kept going away soon after it started and was then
/// mended: its start is written once more, when the mended run has lasted a
/// minute, not when it came back. The pauses and the minute are a tenth of
/// their length here.
#[tokio::test]
async fn a_mended_program_s_start_is_written_once_it_has_lasted() {
    let (dir, core) = core_with(&["nimbus"], false).await;
    core.host
        .away_second_ms
        .store(100, std::sync::atomic::Ordering::Relaxed);
    let mut rules = on_recovered(&core).await;
    let mut events = core.bus.subscribe();
    let mended = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut connections = dropping_until(
        &developer_endpoint_for(&dir.join("run"), "nimbus"),
        "nimbus",
        Drops::Running,
        mended.clone(),
    );
    Host::start_enabled(&core);
    // Two short runs: the first start is written, the second held back.
    came(&mut connections).await;
    came(&mut connections).await;
    wait_for(&core, "nimbus", "waiting 30 s", |m| {
        m.state == "waiting"
            && m.detail
                .as_deref()
                .is_some_and(|d| d.ends_with("looking again in 30 s"))
    })
    .await;
    let mut started = 0;
    count_starts(&mut events, &mut started);
    assert_eq!(started, 1, "the first start is written, the second held back");
    assert_eq!(recovered(&mut rules).await, 1, "and told to the rules once");
    // Mended: the next run lasts.
    mended.store(true, std::sync::atomic::Ordering::Relaxed);
    came(&mut connections).await;
    wait_for(&core, "nimbus", "running", |m| m.state == "running").await;
    let back = tokio::time::Instant::now();
    tokio::time::sleep(Duration::from_millis(5_000)).await;
    count_starts(&mut events, &mut started);
    assert_eq!(started, 1, "not written before the run has lasted a minute");
    assert_eq!(recovered(&mut rules).await, 0, "nor told to the rules");
    // A minute is 6 s here.
    let deadline = back + Duration::from_millis(8_000);
    while started == 1 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
        count_starts(&mut events, &mut started);
    }
    assert_eq!(started, 2, "written once when it has lasted");
    assert!(
        back.elapsed() >= Duration::from_millis(5_900),
        "{:?}",
        back.elapsed()
    );
    assert!(!lock(&core.host.mods)["nimbus"].brief);
    tokio::time::sleep(Duration::from_millis(500)).await;
    count_starts(&mut events, &mut started);
    assert_eq!(started, 2, "and only once");
    assert_eq!(
        recovered(&mut rules).await,
        1,
        "told to the rules once when it has lasted"
    );
    Host::stop(&core, "nimbus").await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// A rule that runs when nimbus is back (`module_recovered`); the runs it
/// starts are told on the returned receiver.
async fn on_recovered(core: &Arc<Core>) -> tokio::sync::broadcast::Receiver<Arc<crate::events::Event>> {
    lock(&core.model).meta.setup_done = true;
    let amy = person(core, "amy", Rights::administrator()).await;
    let amy = session(core, &amy);
    let rule = json!({"format": 1, "type": "rule", "id": "nimbus_back", "name": "Nimbus is back",
        "enabled": true, "mode": {"kind": "parallel", "max": 10},
        "when": [{"id": "back", "kind": "system", "event": "module_recovered", "module": "nimbus"}],
        "then": [{"id": "end", "do": "stop"}]});
    let r = call(
        core,
        As::Cookie(&amy),
        None,
        "POST",
        "/automation/rules",
        Some(rule),
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    core.bus.subscribe()
}

/// How many runs of the rule of [`on_recovered`] started since the last
/// look: `module_recovered` told that many times.
async fn recovered(rules: &mut tokio::sync::broadcast::Receiver<Arc<crate::events::Event>>) -> usize {
    use tokio::sync::broadcast::error::TryRecvError;
    // A run starts on the rules' own task: give it a moment.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut n = 0;
    loop {
        match rules.try_recv() {
            Ok(ev) => {
                if matches!(ev.topic, Topic::Rules { .. })
                    && ev.data[0]["id"] == "nimbus_back"
                    && ev.data[0].get("started").is_some()
                {
                    n += 1;
                }
            }
            Err(TryRecvError::Lagged(_)) => {}
            Err(_) => return n,
        }
    }
}

/// The receivers a held run's test reads: the program's connections, the
/// rule's runs, and every event.
type HeldRun = (
    mpsc::UnboundedReceiver<()>,
    tokio::sync::broadcast::Receiver<Arc<crate::events::Event>>,
    tokio::sync::broadcast::Receiver<Arc<crate::events::Event>>,
);

/// A program brought to a held run: it went away twice soon after it
/// started, then was mended and runs, its start held back. The first start
/// was written and told; the receivers have been read up to here.
async fn held_run(core: &Arc<Core>, dir: &std::path::Path) -> HeldRun {
    core.host
        .away_second_ms
        .store(100, std::sync::atomic::Ordering::Relaxed);
    let mut rules = on_recovered(core).await;
    let mut events = core.bus.subscribe();
    let mended = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut connections = dropping_until(
        &developer_endpoint_for(&dir.join("run"), "nimbus"),
        "nimbus",
        Drops::Running,
        mended.clone(),
    );
    Host::start_enabled(core);
    came(&mut connections).await;
    came(&mut connections).await;
    wait_for(core, "nimbus", "waiting 30 s", |m| {
        m.state == "waiting"
            && m.detail
                .as_deref()
                .is_some_and(|d| d.ends_with("looking again in 30 s"))
    })
    .await;
    mended.store(true, std::sync::atomic::Ordering::Relaxed);
    came(&mut connections).await;
    wait_for(core, "nimbus", "running", |m| m.state == "running").await;
    let mut started = 0;
    count_starts(&mut events, &mut started);
    assert_eq!(started, 1, "only the first start is written so far");
    assert_eq!(recovered(&mut rules).await, 1);
    assert!(lock(&core.host.mods)["nimbus"].brief, "the run is held");
    (connections, rules, events)
}

/// Restart pressed during a held run: the program's start by the restart is
/// written at once, once, and the held one never.
#[tokio::test]
async fn a_restart_during_a_held_run_writes_its_own_start_once() {
    let (dir, core) = core_with(&["nimbus"], false).await;
    let (mut connections, mut rules, mut events) = held_run(&core, &dir).await;
    assert!(Host::restart(&core, "nimbus").await);
    came(&mut connections).await;
    wait_for(&core, "nimbus", "running", |m| m.state == "running").await;
    let mut started = 0;
    count_starts(&mut events, &mut started);
    assert_eq!(started, 1, "the restart's start, at once");
    assert_eq!(recovered(&mut rules).await, 1);
    // Past the minute (6 s here) the held run would have lasted.
    tokio::time::sleep(Duration::from_millis(7_000)).await;
    count_starts(&mut events, &mut started);
    assert_eq!(started, 1, "and nothing more");
    assert_eq!(recovered(&mut rules).await, 0);
    Host::stop(&core, "nimbus").await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// The module turned off during a held run: its start is never written.
#[tokio::test]
async fn a_held_run_turned_off_writes_nothing() {
    let (dir, core) = core_with(&["nimbus"], false).await;
    let (_connections, mut rules, mut events) = held_run(&core, &dir).await;
    Host::stop(&core, "nimbus").await;
    tokio::time::sleep(Duration::from_millis(7_000)).await;
    let mut started = 0;
    count_starts(&mut events, &mut started);
    assert_eq!(started, 0);
    assert_eq!(recovered(&mut rules).await, 0);
    assert!(!lock(&core.host.mods)["nimbus"].brief);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A service module's start is written at once, whatever its run before
/// was: only a program of one's own holds it back.
#[tokio::test]
async fn a_service_module_s_start_is_written_at_once() {
    let (dir, core, _amy, _sim, _nimbus) = core_with_sim(Plays::default(), Plays::default()).await;
    core.host
        .away_second_ms
        .store(100, std::sync::atomic::Ordering::Relaxed);
    for _ in 0..2 {
        let mut events = core.bus.subscribe();
        assert!(Host::restart(&core, "sim").await);
        let deadline = tokio::time::Instant::now() + Duration::from_millis(2_000);
        let mut written = false;
        while !written && tokio::time::Instant::now() < deadline {
            while let Ok(ev) = events.try_recv() {
                written |=
                    matches!(ev.topic, Topic::Activity { .. }) && ev.data.to_string().contains("sim started");
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(written, "sim's start is written at once");
    }
    Host::stop(&core, "nimbus").await;
    Host::stop(&core, "sim").await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// The next connection of a played program, within 15 s.
async fn came(came: &mut mpsc::UnboundedReceiver<()>) {
    tokio::time::timeout(Duration::from_secs(15), came.recv())
        .await
        .expect("the core connects again")
        .unwrap();
}

/// A program that ends the connection before the WebSocket's handshake, or
/// when it is asked its `hello`, is away, not wrong: waited for, with no
/// failure counted.
#[tokio::test]
async fn a_program_that_goes_before_its_hello_is_waited_for() {
    for drops in [Drops::AtAccept, Drops::AtHello] {
        let (dir, core) = core_with(&["nimbus"], false).await;
        let mut connections = dropping(
            &developer_endpoint_for(&dir.join("run"), "nimbus"),
            "nimbus",
            drops,
        );
        Host::start_enabled(&core);
        came(&mut connections).await;
        wait_for(&core, "nimbus", "waiting", |m| m.state == "waiting").await;
        {
            let mods = lock(&core.host.mods);
            let m = &mods["nimbus"];
            assert!(
                m.failures.is_empty(),
                "{drops:?}: {:?} {:?}",
                m.failures,
                m.detail
            );
            assert!(m.started.is_none(), "{drops:?}");
            // HomeSM's own sentence, never what the library said.
            assert_eq!(
                m.detail.as_deref(),
                Some("your program closed the connection; looking again in 5 s"),
                "{drops:?}"
            );
            // Why, as data: the reason and when HomeSM looks again.
            assert_eq!(
                m.waiting,
                Some(json!({"reason": "closed", "again_s": 5})),
                "{drops:?}"
            );
        }
        // The API gives it in the state `waiting` alone.
        let shown = core.host.json(&core, "nimbus").unwrap_or_default();
        assert_eq!(
            shown["waiting"],
            json!({"reason": "closed", "again_s": 5}),
            "{drops:?}"
        );
        Host::stop(&core, "nimbus").await;
        // Stopped, it is waited for no longer.
        wait_for(&core, "nimbus", "stopped", |m| m.state == "stopped").await;
        assert!(lock(&core.host.mods)["nimbus"].waiting.is_none(), "{drops:?}");
        assert!(
            core.host
                .json(&core, "nimbus")
                .unwrap_or_default()
                .get("waiting")
                .is_none()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// A program away says one of HomeSM's three sentences: no socket, a
/// socket that refuses the connection, a connection it closed.
#[test]
fn a_program_away_is_told_in_homesm_s_words() {
    let at = "/run/homesm/developer/nimbus.sock";
    assert_eq!(
        Away::NoSocket(at.into()).shown(),
        "your program is not running: no socket at /run/homesm/developer/nimbus.sock"
    );
    assert_eq!(
        Away::NoAnswer(at.into()).shown(),
        "your program is not running: nothing answers at /run/homesm/developer/nimbus.sock"
    );
    assert_eq!(
        Away::NoSocket(at.into()).waiting(30),
        json!({"reason": "no_socket", "path": at, "again_s": 30})
    );
    assert_eq!(
        Away::NoAnswer(at.into()).waiting(60),
        json!({"reason": "no_answer", "path": at, "again_s": 60})
    );
    let closed = Away::Closed("WebSocket protocol error: Connection reset without closing handshake".into());
    assert_eq!(closed.shown(), "your program closed the connection");
    // The library's words go to the log.
    assert!(
        closed
            .logged()
            .contains("Connection reset without closing handshake")
    );
}

/// A socket that is there with no program listening at it refuses the
/// connection: the program does not answer.
#[cfg(unix)]
#[tokio::test]
async fn a_socket_without_its_program_does_not_answer() {
    let (dir, core) = core_with(&["nimbus"], false).await;
    let endpoint = developer_endpoint_for(&dir.join("run"), "nimbus");
    Host::start_enabled(&core);
    wait_for(&core, "nimbus", "waiting", |m| m.state == "waiting").await;
    // A program that bound its socket and stopped leaves the file behind.
    drop(std::os::unix::net::UnixListener::bind(&endpoint).unwrap());
    assert!(Host::restart(&core, "nimbus").await);
    let want = format!("your program is not running: nothing answers at {endpoint}; looking again in 5 s");
    wait_for(&core, "nimbus", "not answering", |m| {
        m.detail.as_deref() == Some(want.as_str())
    })
    .await;
    assert_eq!(
        lock(&core.host.mods)["nimbus"].waiting,
        Some(json!({"reason": "no_answer", "path": endpoint, "again_s": 5}))
    );
    assert!(lock(&core.host.mods)["nimbus"].failures.is_empty());
    Host::stop(&core, "nimbus").await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// A program that keeps going away as soon as it ran (one its service
/// manager starts again each time it crashes) is looked for after 5 s,
/// after 30 s, then once a minute, never counted as failed; only its first
/// start is written in the activity log. The pauses are a tenth of their
/// length here.
#[tokio::test]
async fn a_program_that_keeps_going_away_is_looked_for_once_a_minute_at_most() {
    use tokio::sync::broadcast::error::TryRecvError;
    let (dir, core) = core_with(&["nimbus"], false).await;
    core.host
        .away_second_ms
        .store(100, std::sync::atomic::Ordering::Relaxed);
    let mut events = core.bus.subscribe();
    let mut connections = dropping(
        &developer_endpoint_for(&dir.join("run"), "nimbus"),
        "nimbus",
        Drops::Running,
    );
    Host::start_enabled(&core);
    let mut last = tokio::time::Instant::now();
    let mut before: Option<u64> = None;
    for pause in [5u64, 30, 60] {
        came(&mut connections).await;
        if let Some(before) = before {
            // The pause before this connection was waited out.
            assert!(
                last.elapsed() >= Duration::from_millis(before * 100 - 50),
                "{pause}: {:?}",
                last.elapsed()
            );
        }
        before = Some(pause);
        wait_for(&core, "nimbus", &format!("waiting {pause} s"), |m| {
            m.state == "waiting"
                && m.detail
                    .as_deref()
                    .is_some_and(|d| d.ends_with(&format!("looking again in {pause} s")))
        })
        .await;
        last = tokio::time::Instant::now();
        assert!(lock(&core.host.mods)["nimbus"].failures.is_empty());
    }
    // The fourth connection comes no sooner than a minute (here 6 s) later.
    came(&mut connections).await;
    assert!(
        last.elapsed() >= Duration::from_millis(5_900),
        "{:?}",
        last.elapsed()
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    {
        let mods = lock(&core.host.mods);
        let m = &mods["nimbus"];
        assert!(m.failures.is_empty(), "{:?}", m.failures);
        assert_ne!(m.state, "stopped_after_failures");
    }
    let mut started = 0;
    loop {
        match events.try_recv() {
            Ok(ev) => {
                if matches!(ev.topic, Topic::Activity { .. })
                    && ev.data.to_string().contains("Your own program (nimbus) started")
                {
                    started += 1;
                }
            }
            Err(TryRecvError::Lagged(_)) => {}
            Err(_) => break,
        }
    }
    assert_eq!(started, 1, "only the first start is written down");
    Host::stop(&core, "nimbus").await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// A program that ran for a minute (here 6 s) and then went away is looked
/// for from the first pause again.
#[tokio::test]
async fn a_program_that_ran_a_while_is_looked_for_from_the_first_pause() {
    let (dir, core) = core_with(&["nimbus"], false).await;
    core.host
        .away_second_ms
        .store(100, std::sync::atomic::Ordering::Relaxed);
    let endpoint = developer_endpoint_for(&dir.join("run"), "nimbus");
    Host::start_enabled(&core);
    wait_for(&core, "nimbus", "waiting 30 s", |m| {
        m.detail
            .as_deref()
            .is_some_and(|d| d.ends_with("looking again in 30 s"))
    })
    .await;
    let leave = leaving(&endpoint, "nimbus");
    wait_for(&core, "nimbus", "running", |m| m.state == "running").await;
    tokio::time::sleep(Duration::from_millis(6_500)).await;
    leave.send(()).unwrap();
    wait_for(&core, "nimbus", "waiting 5 s", |m| {
        m.state == "waiting"
            && m.detail
                .as_deref()
                .is_some_and(|d| d.ends_with("looking again in 5 s"))
    })
    .await;
    Host::stop(&core, "nimbus").await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// A module a service manager runs whose socket is not there keeps today's
/// rule: it is never `waiting`, and not finding it is a failure, counted.
#[tokio::test]
async fn a_service_module_that_is_not_there_is_counted_as_failed() {
    let (dir, core) = core_of(&[], false, &["sim"], None).await;
    Host::start(&core, "sim");
    wait_for(&core, "sim", "counted", |m| m.failures.len() == 1).await;
    wait_for(&core, "sim", "starting again", |m| {
        m.state == "starting"
            && m.detail
                .as_deref()
                .is_some_and(|d| d.contains("its service is not running"))
    })
    .await;
    Host::stop(&core, "sim").await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// An id of one of HomeSM's own modules, installed here or not, and of the
/// core's own, names no developer module: the module of that id stays
/// HomeSM's, and administrators are told what was refused.
#[tokio::test]
async fn an_id_of_homesm_s_own_is_refused_and_told_to_administrators() {
    for k in KNOWN {
        assert!(own_id(k.id), "{}", k.id);
        assert!(crate::developer::valid_id(k.id), "{}", k.id);
    }
    for id in [
        "calendars",
        "helpers",
        "lists",
        "machine",
        "radar",
        "zigbee",
        "sim",
    ] {
        assert!(own_id(id), "{id}");
    }
    assert!(!own_id("nimbus"));
    let (dir, core) = core_with(&["sim", "zigbee", "helpers", "My-Module", "nimbus"], false).await;
    {
        let mods = lock(&core.host.mods);
        assert!(!mods["sim"].developer);
        assert!(mods.get("zigbee").is_none_or(|m| !m.developer));
        assert!(!mods.contains_key("helpers"));
        assert!(mods["nimbus"].developer);
        assert_eq!(mods.values().filter(|m| m.developer).count(), 1);
    }
    assert_eq!(core.host.developer.modules, ["nimbus"]);
    let told = system_json(&core, Asker::Installation, None);
    assert_eq!(
        told["developer_refused"],
        json!([
            { "id": "sim", "reason": "own_id" },
            { "id": "zigbee", "reason": "own_id" },
            { "id": "helpers", "reason": "own_id" },
            { "id": "?y??odule", "reason": "bad_id" },
        ])
    );
    // What was named on the machine is told to the installation's
    // administrators alone: not to a flat's administrator in a building,
    // who is told like everyone that a program is attached.
    let flat = system_json(&core, Asker::Administrator, None);
    assert!(flat.get("developer_refused").is_none(), "{flat}");
    assert_eq!(flat["developer_mode"], true);
    assert!(
        system_json(&core, Asker::Person, None)
            .get("developer_refused")
            .is_none()
    );
    assert!(
        system_json(&core, Asker::Stranger, None)
            .get("developer_refused")
            .is_none()
    );
    let asker = |building: bool, installation: Right, home: Right| {
        Asker::of(Some(&crate::api::Principal {
            person: "u_x".into(),
            rights: Rights {
                home,
                ..Rights::default()
            },
            read_all: false,
            token: String::new(),
            kind: "signed_in_device".into(),
            home: crate::model::FIRST_HOME.into(),
            installation,
            building,
        }))
    };
    // A household's administrator administers the installation.
    assert_eq!(asker(false, Right::None, Right::Administer), Asker::Installation);
    assert_eq!(asker(false, Right::None, Right::Configure), Asker::Person);
    // In a building: a flat's administrator does not, the building's does.
    assert_eq!(asker(true, Right::None, Right::Administer), Asker::Administrator);
    assert_eq!(
        asker(true, Right::Configure, Right::Administer),
        Asker::Administrator
    );
    assert_eq!(
        asker(true, Right::Administer, Right::Administer),
        Asker::Installation
    );
    assert_eq!(asker(true, Right::None, Right::Control), Asker::Person);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Without a developer module named nothing is marked, and no folder is made.
#[tokio::test]
async fn a_home_without_one_says_nothing() {
    let (dir, core) = core_with(&[], false).await;
    assert!(!Host::developer_mode(&core));
    let system = system_json(&core, Asker::Installation, None);
    assert!(system.get("developer_mode").is_none());
    assert!(system.get("developer_refused").is_none());
    assert!(!proto::transport::developer_dir(&dir.join("run")).exists());
    assert!(
        core.host
            .list_json(&core)
            .iter()
            .all(|m| m.get("developer").is_none())
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Through the API: only an administrator turns a developer module off and
/// on or restarts it, the mark follows, what is turned off stays off at the
/// next start, and no request names a module that was not named at the start.
#[tokio::test]
async fn the_switch_is_the_administrators_and_the_mark_follows_it() {
    let (dir, core) = core_with(&["nimbus"], false).await;
    {
        let mut m = lock(&core.model);
        m.meta.setup_done = true;
    }
    let amy = person(&core, "amy", Rights::administrator()).await;
    let ben = person(&core, "ben", Rights::default()).await;
    let (amy, ben) = (session(&core, &amy), session(&core, &ben));
    let _asked = program(
        &developer_endpoint_for(&dir.join("run"), "nimbus"),
        "nimbus",
        "Nimbus jars".into(),
    );
    Host::start_enabled(&core);
    wait_for(&core, "nimbus", "running", |m| m.state == "running").await;

    let r = call(&core, As::Cookie(&ben), None, "GET", "/system", None, &[]).await;
    assert_eq!(r.json["developer_mode"], true, "{}", r.json);
    let r = call(&core, As::Nobody, None, "GET", "/system", None, &[]).await;
    assert!(r.json.get("developer_mode").is_none(), "{}", r.json);
    let r = call(&core, As::Cookie(&ben), None, "GET", "/modules/nimbus", None, &[]).await;
    assert_eq!(r.json["developer"], true, "{}", r.json);

    for (method, path, body) in [
        ("PATCH", "/modules/nimbus", Some(json!({ "enabled": false }))),
        ("POST", "/modules/nimbus/restart", None),
    ] {
        let r = call(&core, As::Cookie(&ben), None, method, path, body, &[]).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{method} {path}: {}", r.json);
    }
    // No request makes a developer module of an id that was not named.
    let r = call(
        &core,
        As::Cookie(&amy),
        None,
        "PATCH",
        "/modules/another",
        Some(json!({ "enabled": true })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.json);

    let mut events = core.bus.subscribe();
    let r = call(
        &core,
        As::Cookie(&amy),
        None,
        "PATCH",
        "/modules/nimbus",
        Some(json!({ "enabled": false })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["enabled"], false);
    wait_for(&core, "nimbus", "stopped", |m| m.state == "stopped").await;
    // The pages are told that it stopped, and that no program is attached
    // any more.
    let (mut stopped, mut system) = (false, false);
    while let Ok(ev) = events.try_recv() {
        match &ev.topic {
            Topic::Modules => stopped |= ev.data[0]["id"] == "nimbus" && ev.data[0]["state"] == "stopped",
            Topic::System => system = true,
            _ => {}
        }
    }
    assert!(stopped, "no event said that the module stopped");
    assert!(system, "no event said that the mark changed");
    let r = call(&core, As::Cookie(&amy), None, "GET", "/system", None, &[]).await;
    assert!(r.json.get("developer_mode").is_none(), "{}", r.json);

    // Turned off, it is off for a core that starts with it named again.
    let stored: Option<i64> = core
        .db
        .call(|dbs| {
            dbs.home
                .query_row("SELECT enabled FROM module WHERE id = 'nimbus'", [], |r| r.get(0))
                .map_err(|e| e.to_string())
        })
        .await
        .ok();
    assert_eq!(stored, Some(0));
    let off = Host::new(
        &core.cfg,
        vec![ModuleConf {
            id: "nimbus".into(),
            enabled: false,
            program: Some(PathBuf::from("/bin/sh")),
            memory_mib: Some(1),
        }],
    );
    {
        let mods = lock(&off.mods);
        let m = &mods["nimbus"];
        assert!(m.developer && !m.enabled);
        // What the database says of a program is not read for it.
        assert!(m.program.is_none() && m.role.is_none());
    }

    let r = call(
        &core,
        As::Cookie(&amy),
        None,
        "PATCH",
        "/modules/nimbus",
        Some(json!({ "enabled": true })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    wait_for(&core, "nimbus", "running", |m| m.state == "running").await;
    let r = call(&core, As::Cookie(&amy), None, "GET", "/system", None, &[]).await;
    assert_eq!(r.json["developer_mode"], true);

    // In the safe mode a restart is refused, as for every module.
    core.set_safe_mode(true).await.unwrap();
    let r = call(
        &core,
        As::Cookie(&amy),
        None,
        "POST",
        "/modules/nimbus/restart",
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json);
    assert_eq!(r.code(), "safe_mode");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A developer module that is turned off is attached by nothing but its
/// own switch: a restart is refused and starts nothing, no start of the
/// host connects to it, nothing is asked of the program, and no page is
/// left without its mark while a program is attached.
#[tokio::test]
async fn a_module_that_is_off_is_attached_by_nothing_but_its_switch() {
    let (dir, core) = core_with(&["nimbus"], false).await;
    lock(&core.model).meta.setup_done = true;
    let amy = person(&core, "amy", Rights::administrator()).await;
    let amy = session(&core, &amy);
    let mut asked = program(
        &developer_endpoint_for(&dir.join("run"), "nimbus"),
        "nimbus",
        "Nimbus jars".into(),
    );
    Host::start_enabled(&core);
    wait_for(&core, "nimbus", "running", |m| m.state == "running").await;
    let off = json!({ "enabled": false });
    let r = call(
        &core,
        As::Cookie(&amy),
        None,
        "PATCH",
        "/modules/nimbus",
        Some(off),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    wait_for(&core, "nimbus", "stopped", |m| m.state == "stopped").await;
    while asked.try_recv().is_ok() {}

    let before = call(&core, As::Cookie(&amy), None, "GET", "/system", None, &[])
        .await
        .json;
    assert!(before.get("developer_mode").is_none(), "{before}");
    let r = call(
        &core,
        As::Cookie(&amy),
        None,
        "POST",
        "/modules/nimbus/restart",
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json);
    assert_eq!(r.code(), "conflict");
    // Whoever asks the host: it is not started either.
    Host::start(&core, "nimbus");
    assert!(Host::restart(&core, "nimbus").await);
    Host::start_enabled(&core);
    tokio::time::sleep(Duration::from_millis(400)).await;
    {
        let mods = lock(&core.host.mods);
        assert_eq!(mods["nimbus"].state, "stopped");
        assert!(!mods["nimbus"].enabled);
    }
    assert!(
        asked.try_recv().is_err(),
        "nothing is asked of a program that is off"
    );
    assert!(!Host::developer_mode(&core));
    let after = call(&core, As::Cookie(&amy), None, "GET", "/system", None, &[])
        .await
        .json;
    assert_eq!(before, after, "nothing changed in /system");

    // The mark follows the connection as well as the switch: a module the
    // core is connected to says so on every page, whatever its switch says.
    let on = json!({ "enabled": true });
    let r = call(
        &core,
        As::Cookie(&amy),
        None,
        "PATCH",
        "/modules/nimbus",
        Some(on),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    wait_for(&core, "nimbus", "running", |m| m.state == "running").await;
    lock(&core.host.mods).get_mut("nimbus").unwrap().enabled = false;
    assert!(Host::developer_mode(&core));
    Host::stop(&core, "nimbus").await;
    wait_for(&core, "nimbus", "stopped", |m| m.state == "stopped").await;
    assert!(!Host::developer_mode(&core));
    // A restart of one of HomeSM's own modules that is off starts nothing either.
    let r = call(
        &core,
        As::Cookie(&amy),
        None,
        "POST",
        "/modules/sim/restart",
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json);
    assert_eq!(lock(&core.host.mods)["sim"].state, "stopped");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The safe mode and the switch are looked at again before every try to
/// connect: a module that waits for its program (tried once, not there)
/// while the safe mode is turned on, and that the stop of every module did
/// not find yet, connects to nothing at its next try and asks nothing. The
/// pauses are a tenth of their length here.
#[tokio::test]
async fn a_start_that_passed_the_safe_mode_connects_to_nothing() {
    let (dir, core) = core_with(&["nimbus"], false).await;
    core.host
        .away_second_ms
        .store(100, std::sync::atomic::Ordering::Relaxed);
    Host::start_enabled(&core);
    // The core looked for the program, which does not listen yet, and
    // waits to look again.
    wait_for(&core, "nimbus", "waiting", |m| m.state == "waiting").await;
    // The flag alone: the stop of every module has not come by. The next
    // try reads it and connects to nothing.
    core.set_safe_flag(true);
    let mut asked = program(
        &developer_endpoint_for(&dir.join("run"), "nimbus"),
        "nimbus",
        "Nimbus jars".into(),
    );
    wait_for(&core, "nimbus", "stopped", |m| m.state == "stopped").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        asked.try_recv().is_err(),
        "nothing is asked of it in the safe mode"
    );
    assert!(!Host::developer_mode(&core));
    assert_eq!(devices_of(&core, "nimbus"), 0);

    // The same for the switch: turned off while the core looks for it.
    core.set_safe_flag(false);
    let (dir2, core2) = core_with(&["nimbus"], false).await;
    core2
        .host
        .away_second_ms
        .store(100, std::sync::atomic::Ordering::Relaxed);
    Host::start_enabled(&core2);
    wait_for(&core2, "nimbus", "waiting", |m| m.state == "waiting").await;
    lock(&core2.host.mods).get_mut("nimbus").unwrap().enabled = false;
    let mut asked2 = program(
        &developer_endpoint_for(&dir2.join("run"), "nimbus"),
        "nimbus",
        "Nimbus jars".into(),
    );
    wait_for(&core2, "nimbus", "stopped", |m| m.state == "stopped").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        asked2.try_recv().is_err(),
        "nothing is asked of a program that is off"
    );
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&dir2);
}

/// What a program says of itself is bounded, however much it says: its
/// name, version, what it offers, its set-up conversations and the names
/// people look for. The characters that turn the direction of writing are
/// gone, a name of HomeSM's gives way to the id, and the activity log names
/// the program by HomeSM's words and its id.
#[tokio::test]
async fn what_a_program_says_of_itself_is_bounded() {
    let (dir, core) = core_with(&["nimbus", "second"], false).await;
    // All of it in one message, below the megabyte a message may be.
    let long = "x".repeat(1_500);
    let name = "x".repeat(100_000);
    let flows: Vec<Json> = [json!({"id": long, "title": "A long id"})]
        .into_iter()
        .chain((0..100).map(
            |i| json!({"id": format!("flow{i}"), "title": format!("Add\u{202e} {long}"), "purpose": "add"}),
        ))
        .collect();
    let hello = json!({
        "id": "nimbus", "name": format!("Nim\u{202e}bus {name}"), "version": format!("1.\u{200b}0{long}"),
        "offers": (0..100).map(|i| format!("offer{i}{long}")).collect::<Vec<_>>(),
        "setup": flows,
        "connects": ["lan"],
        "brands": [format!("Shel\u{202e}ly{long}"), "\u{200b}", "Nimbus"],
    });
    let mut events = core.bus.subscribe();
    let (_asked, _say) = played(
        &developer_endpoint_for(&dir.join("run"), "nimbus"),
        "nimbus",
        Plays {
            hello: Some(hello),
            ..Plays::default()
        },
    );
    // Another program takes HomeSM's name: it is kept under its id.
    let _second = program(
        &developer_endpoint_for(&dir.join("run"), "second"),
        "second",
        "HomeSM Zigbee".into(),
    );
    Host::start_enabled(&core);
    wait_for(&core, "nimbus", "running", |m| m.state == "running").await;
    wait_for(&core, "second", "running", |m| m.state == "running").await;
    {
        use crate::developer as dev;
        let mods = lock(&core.host.mods);
        let m = &mods["nimbus"];
        assert_eq!(m.name.chars().count(), dev::MAX_NAME);
        assert!(m.name.starts_with("Nimbus xxx"), "{}", m.name);
        assert!(m.version.starts_with("1.0xxx") && m.version.chars().count() == dev::MAX_VERSION);
        assert_eq!(m.offers.len(), dev::MAX_OFFERS);
        assert!(m.offers.iter().all(|o| o.chars().count() <= dev::MAX_OFFER));
        assert_eq!(m.setup.len(), dev::MAX_FLOWS);
        assert!(m.setup.iter().all(|f| {
            f.id.chars().count() <= dev::MAX_FLOW_ID
                && f.title.chars().count() <= dev::MAX_FLOW_TITLE
                && f.title.starts_with("Add xxx")
        }));
        assert_eq!(m.brands.len(), 2, "an empty name people look for is left out");
        assert!(m.brands[0].starts_with("Shellyxxx") && m.brands[0].chars().count() <= proto::MAX_BRAND);
        assert_eq!(mods["second"].name, "second");
    }
    // Everything a page is sent of it is small, and holds no such mark.
    let j = core.host.json(&core, "nimbus").unwrap().to_string();
    assert!(j.len() < 8_000, "{} bytes", j.len());
    assert!(!j.contains('\u{202e}') && !j.contains('\u{200b}'));
    // The activity log names it by HomeSM's words and its id.
    let mut started = Vec::new();
    while let Ok(ev) = events.try_recv() {
        if matches!(ev.topic, Topic::Activity { .. }) {
            started.push(ev.data.to_string());
        }
    }
    assert!(
        started
            .iter()
            .any(|t| t.contains("Your own program (nimbus) started")),
        "{started:?}"
    );
    assert!(
        started.iter().all(|t| t.len() < 2_000 && !t.contains("Nimbus")),
        "an entry holds the program's own words: {started:?}"
    );
    Host::stop(&core, "nimbus").await;
    Host::stop(&core, "second").await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// A core with a developer module `nimbus` and the module `sim`, played by
/// the test as one a service manager runs, with Amy as its administrator.
async fn core_with_sim(
    sim: Plays,
    nimbus: Plays,
) -> (
    PathBuf,
    Arc<Core>,
    String,
    (mpsc::UnboundedReceiver<String>, Say),
    (mpsc::UnboundedReceiver<String>, Say),
) {
    let (dir, core) = core_of(&["nimbus"], false, &["sim"], None).await;
    lock(&core.model).meta.setup_done = true;
    let amy = person(&core, "amy", Rights::administrator()).await;
    let amy = session(&core, &amy);
    let run = dir.join("run");
    let sim = played(&proto::transport::endpoint_for(&run, "sim"), "sim", sim);
    let nimbus = played(&developer_endpoint_for(&run, "nimbus"), "nimbus", nimbus);
    Host::start(&core, "sim");
    Host::start_enabled(&core);
    wait_for(&core, "sim", "running", |m| m.state == "running").await;
    wait_for(&core, "nimbus", "running", |m| m.state == "running").await;
    (dir, core, amy, sim, nimbus)
}

/// Waits until the core has read everything a played program sent so far:
/// the program reports a health of its own after it, which the core takes
/// in order.
async fn all_read(core: &Arc<Core>, id: &str, say: &Say, mark: &'static str) {
    say.send((
        method::HEALTH_CHANGED,
        json!({"state": "degraded", "detail": mark}),
    ))
    .unwrap();
    wait_for(core, id, mark, |m| m.detail.as_deref() == Some(mark)).await;
}

/// The core takes from a developer module only its own: readings, events
/// and a removal that name another module's device change nothing of that
/// device, and an operation of another module is moved only by that module.
#[tokio::test]
async fn it_moves_only_its_own_devices_and_operations() {
    let lamp = json!([{
        "device": "lamp", "maker": "Sim",
        "identifiers": [{"scheme": "mac", "value": "aa"}], "availability": "online",
        "parts": [{"part": "main", "capabilities": [{"capability": "onoff"}]}]}]);
    let on = json!([{
        "device": "lamp", "part": "main", "capability": "onoff", "value": "on",
        "data": true, "at": 5, "quality": "fresh"}]);
    let sim = Plays {
        devices: Some(lamp),
        readings: Some(on),
        ..Plays::default()
    };
    let (dir, core, _amy, (_sim_asked, sim_say), (_asked, say)) = core_with_sim(sim, Plays::default()).await;
    let lamp_of_sim = lock(&core.model).by_module[&("sim".to_owned(), "lamp".to_owned())].clone();
    let is_on = |core: &Core| {
        let m = lock(&core.model);
        let key = (
            lamp_of_sim.clone(),
            "main".to_owned(),
            "onoff".to_owned(),
            "on".to_owned(),
        );
        m.values.get(&key).map(|v| v.data.clone())
    };
    assert_eq!(is_on(&core), Some(homesm_base::Data::Bool(true)));
    let mut op = crate::ops::Op::new(
        "command",
        homesm_base::Cause::new(homesm_base::CauseBy::System, "test"),
        None,
    );
    op.module = Some("sim".into());
    let op_id = op.id.clone();
    lock(&core.ops).insert(op);

    let cursor = json!({"session": "s1", "seq": 2});
    say.send((
        method::VALUES_CHANGED,
        json!({"cursor": cursor, "readings": [{
            "device": "lamp", "part": "main", "capability": "onoff", "value": "on",
            "data": false, "at": 9, "quality": "fresh"}]}),
    ))
    .unwrap();
    say.send((
        method::EVENTS,
        json!({"cursor": cursor, "events": [{
            "device": "lamp", "part": "main", "capability": "onoff", "event": "pressed", "at": 9}]}),
    ))
    .unwrap();
    say.send((
        method::INVENTORY_CHANGED,
        json!({"cursor": cursor, "added": [], "updated": [], "removed": ["lamp"]}),
    ))
    .unwrap();
    say.send((
        method::OPERATION_UPDATED,
        json!({"op": op_id, "state": "failed", "error": "taken", "at": 9}),
    ))
    .unwrap();
    all_read(&core, "nimbus", &say, "all read").await;

    assert_eq!(devices_of(&core, "sim"), 1, "another module's device stays");
    assert_eq!(devices_of(&core, "nimbus"), 1);
    assert_eq!(
        is_on(&core),
        Some(homesm_base::Data::Bool(true)),
        "its value is as its module said"
    );
    {
        let ops = lock(&core.ops);
        let op = ops.get(&op_id).unwrap();
        assert_eq!((op.state.as_str(), op.error.as_deref()), ("running", None));
    }
    // The module that owns the device and the operation moves them.
    sim_say
        .send((
            method::VALUES_CHANGED,
            json!({"cursor": cursor, "readings": [{
                "device": "lamp", "part": "main", "capability": "onoff", "value": "on",
                "data": false, "at": 10, "quality": "fresh"}]}),
        ))
        .unwrap();
    sim_say
        .send((
            method::OPERATION_UPDATED,
            json!({"op": op_id, "state": "failed", "error": "its own", "at": 10}),
        ))
        .unwrap();
    all_read(&core, "sim", &sim_say, "sim read").await;
    assert_eq!(is_on(&core), Some(homesm_base::Data::Bool(false)));
    assert_eq!(lock(&core.ops).get(&op_id).unwrap().state, "failed");
    Host::stop(&core, "nimbus").await;
    Host::stop(&core, "sim").await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// A set-up conversation is its module's: a step another module sends for
/// it, or for a conversation nobody began, is dropped; a module that
/// answers with another module's conversation takes nothing over, and what
/// the person types next goes to the module they chose.
#[tokio::test]
async fn a_set_up_conversation_is_moved_only_by_its_module() {
    let sim = Plays {
        setup: Some(json!({"flow_id": "f_sim", "step": {"kind": "progress", "title": "Looking"}})),
        ..Plays::default()
    };
    let nimbus = Plays {
        setup: Some(json!({"flow_id": "f_sim", "step": {"kind": "done", "title": "Mine now"}})),
        ..Plays::default()
    };
    let (dir, core, amy, (mut sim_asked, sim_say), (mut asked, say)) = core_with_sim(sim, nimbus).await;
    let post = |path: &'static str, body: Json| {
        let (core, amy) = (core.clone(), amy.clone());
        async move { call(&core, As::Cookie(&amy), None, "POST", path, Some(body), &[]).await }
    };
    let r = post("/modules/sim/setup", json!({"flow": "add"})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["flow_id"], "f_sim");
    assert_eq!(core.host.flow_module("f_sim").as_deref(), Some("sim"));
    while sim_asked.try_recv().is_ok() {}
    while asked.try_recv().is_ok() {}

    // The developer module sends steps for sim's conversation, and for more
    // made-up conversations than the core remembers.
    let mut events = core.bus.subscribe();
    say.send((
        method::SETUP_UPDATED,
        json!({"flow_id": "f_sim", "step": {"kind": "done", "title": "Taken"}}),
    ))
    .unwrap();
    for i in 0..FLOWS + 6 {
        say.send((
            method::SETUP_UPDATED,
            json!({"flow_id": format!("f_made_up_{i}"), "step": {"kind": "done", "title": "Made up"}}),
        ))
        .unwrap();
    }
    all_read(&core, "nimbus", &say, "all read").await;
    assert!(lock(&core.host.flow_steps).is_empty(), "no step of it was kept");
    while let Ok(ev) = events.try_recv() {
        assert!(
            !matches!(ev.topic, Topic::Setup { .. }),
            "a step was sent on: {}",
            ev.data
        );
    }

    // It answers a conversation of its own with sim's id: refused, and the
    // conversation stays sim's, with the person who began it.
    let r = post("/modules/nimbus/setup", json!({"flow": "take"})).await;
    assert_ne!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(core.host.flow_module("f_sim").as_deref(), Some("sim"));
    assert_eq!(core.host.flow_person("f_sim").as_deref(), Some("u_amy"));

    // Sim's own step is taken, and what the person answers goes to sim.
    sim_say
        .send((
            method::SETUP_UPDATED,
            json!({"flow_id": "f_sim", "step": {"kind": "done", "title": "Found"}}),
        ))
        .unwrap();
    all_read(&core, "sim", &sim_say, "sim read").await;
    assert_eq!(lock(&core.host.flow_steps)["f_sim"]["step"]["title"], "Found");
    while asked.try_recv().is_ok() {}
    let r = post("/setup/f_sim/step", json!({"input": {"password": "for sim"}})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(sim_asked.recv().await.as_deref(), Some(method::SETUP_STEP));
    assert!(asked.try_recv().is_err(), "the answer went to the other module");
    Host::stop(&core, "nimbus").await;
    Host::stop(&core, "sim").await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// A set-up conversation is in the first of the request's languages that
/// HomeSM is shown in (the app sends the one it is shown in), by its first
/// part, before the person's stored one; a request that names none, or none
/// HomeSM is shown in, gets the stored one. The reconnect conversation
/// follows the same rule.
#[tokio::test]
async fn a_set_up_conversation_is_in_the_language_the_app_is_shown_in() {
    let nimbus = Plays {
        hello: Some(
            json!({"id": "nimbus", "name": "Nimbus jars", "version": "0.1.0", "offers": [],
            "setup": [{"id": "again", "title": "Again", "purpose": "reconnect"}]}),
        ),
        says_language: true,
        ..Plays::default()
    };
    let (dir, core, amy, _sim, _nimbus) = core_with_sim(Plays::default(), nimbus).await;
    let stored = |l: &str| {
        if let Some(p) = lock(&core.model).people.get_mut("u_amy") {
            p.region.language = Some(l.into());
        }
    };
    let start = |path: String, headers: &'static [(&'static str, &'static str)]| {
        let (core, amy) = (core.clone(), amy.clone());
        async move {
            let body = path.ends_with("/setup").then(|| json!({"flow": "add"}));
            let r = call(&core, As::Cookie(&amy), None, "POST", &path, body, headers).await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.json);
            r.json["step"]["title"].as_str().unwrap_or_default().to_owned()
        }
    };
    let setup = || "/modules/nimbus/setup".to_owned();
    stored("en");
    assert_eq!(start(setup(), &[("accept-language", "de")]).await, "de");
    assert_eq!(start(setup(), &[("accept-language", "pl,en;q=0.5")]).await, "pl");
    assert_eq!(
        start(setup(), &[("accept-language", "de-AT")]).await,
        "de",
        "a region: its language"
    );
    assert_eq!(
        start(setup(), &[]).await,
        "en",
        "no language named: the stored one"
    );
    stored("de");
    assert_eq!(
        start(setup(), &[("accept-language", "tr")]).await,
        "de",
        "one HomeSM is not shown in"
    );
    assert_eq!(start(setup(), &[("accept-language", "*")]).await, "de");
    assert_eq!(
        start(setup(), &[("accept-language", "tr-TR,it;q=0.8")]).await,
        "it",
        "the first HomeSM is shown in"
    );
    // The reconnect conversation of one of its devices.
    let jar = lock(&core.model)
        .devices
        .iter()
        .find(|(_, d)| d.module == "nimbus")
        .map(|(k, _)| k.clone())
        .unwrap();
    stored("en");
    assert_eq!(
        start(format!("/devices/{jar}/reconnect"), &[("accept-language", "de")]).await,
        "de"
    );
    assert_eq!(start(format!("/devices/{jar}/reconnect"), &[]).await, "en");
    Host::stop(&core, "nimbus").await;
    Host::stop(&core, "sim").await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// HomeSM does not start as a demo with a developer module named, by an
/// option or in the data folder's file: a public demo attaches no program.
#[tokio::test]
async fn a_demo_does_not_start_with_one_named() {
    let named = config_of(&["nimbus"], false, &[], None);
    let e = crate::run_demo(named.clone(), Default::default())
        .await
        .unwrap_err();
    assert!(e.contains("a developer module does not go with --demo"), "{e}");
    assert!(!named.data_dir.exists(), "nothing was made for it");

    let by_file = config_of(&[], false, &[], None);
    std::fs::create_dir_all(&by_file.data_dir).unwrap();
    std::fs::write(by_file.data_dir.join(crate::developer::FILE), "nimbus\n").unwrap();
    let e = crate::run_demo(by_file.clone(), Default::default())
        .await
        .unwrap_err();
    assert!(e.contains("a developer module does not go with --demo"), "{e}");
    let left: Vec<_> = std::fs::read_dir(&by_file.data_dir).unwrap().flatten().collect();
    assert_eq!(left.len(), 1, "the folder is as it was: {left:?}");
    let _ = std::fs::remove_dir_all(&by_file.data_dir);
}

/// Where another user is named for the programs: the folder is opened to
/// that user through its own group (mode 0770), the core takes only a
/// program that runs as that user, and one that runs as another is refused
/// before `hello`. A user whose group is shared with others is not taken.
/// It runs where the tests run as root, as in the builder: only root can
/// give a folder to a group it is not in.
#[cfg(unix)]
#[tokio::test]
async fn a_program_under_another_user_than_the_named_one_is_refused() {
    use nix::unistd::{Group, User, getuid};
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    if !getuid().is_root() {
        return;
    }
    // A user of the machine with a group of its own that nobody else is in.
    let own_group = |u: &User| {
        Group::from_gid(u.gid)
            .ok()
            .flatten()
            .is_some_and(|g| g.name == u.name && g.mem.iter().all(|m| *m == u.name))
    };
    let Some(user) = ["daemon", "bin", "sys", "mail"]
        .iter()
        .filter_map(|n| User::from_name(n).ok().flatten())
        .find(|u| !u.uid.is_root() && own_group(u))
    else {
        return;
    };
    let (dir, core) = core_of(&["nimbus"], false, &[], Some(&user.name)).await;
    assert_eq!(
        core.host.developer.modules,
        ["nimbus"],
        "{:?}",
        core.host.developer.refused
    );
    assert_eq!(core.host.developer.uid, Some(user.uid.as_raw()));
    let folder = std::fs::metadata(proto::transport::developer_dir(&dir.join("run"))).unwrap();
    assert_eq!(folder.permissions().mode() & 0o7777, 0o770);
    assert_eq!(folder.gid(), user.gid.as_raw());
    assert_eq!(folder.uid(), 0);
    // The program listens as root, not as the user that was named.
    let mut asked = program(
        &developer_endpoint_for(&dir.join("run"), "nimbus"),
        "nimbus",
        "Nimbus jars".into(),
    );
    Host::start_enabled(&core);
    let only = user.uid.as_raw();
    wait_for(&core, "nimbus", "refused", |m| {
        m.detail.as_deref().is_some_and(|d| {
            d.contains(&format!(
                "runs as user 0; HomeSM takes only one that runs as user {only}"
            ))
        })
    })
    .await;
    assert_ne!(lock(&core.host.mods)["nimbus"].state, "running");
    assert!(asked.try_recv().is_err(), "not even hello was asked");
    assert_eq!(devices_of(&core, "nimbus"), 0);
    Host::stop(&core, "nimbus").await;
    let _ = std::fs::remove_dir_all(&dir);

    // A user whose group is not its own: the folder would be open to
    // everyone in that group, so no module is attached.
    if let Some(shared) = User::from_name("nobody").ok().flatten().filter(|u| !own_group(u)) {
        let (dir, core) = core_of(&["nimbus"], false, &[], Some(&shared.name)).await;
        assert!(core.host.developer.modules.is_empty());
        assert_eq!(
            core.host.developer.refused,
            [crate::developer::Refused {
                id: "nimbus".into(),
                reason: crate::developer::Reason::Folder
            }]
        );
        assert!(!lock(&core.host.mods).contains_key("nimbus"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
