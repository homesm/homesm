//! Requests to a module while its snapshots are read again after a `gap`
//! (module-protocol.md, "Commands" and "Values: cursor and gaps"): one
//! whose time passed is never sent late, not on the next connection either;
//! an answer that comes meanwhile reaches whoever asked; and a command the
//! module has is not called failed because it says nothing. The module is
//! played by the test, which says when it answers a snapshot.

use homesm_base::Cause;
use proto::Incoming;
use proto::transport::{Listener, endpoint_for, ws_server};

use super::*;
use crate::commands::{Who, command, deadlines};

/// What the test tells the played module.
enum Tell {
    /// Report a gap; the first snapshot asked for after it is answered at
    /// the next [`Tell::Answer`].
    Gap,
    Answer,
    /// End the connection and wait for the next.
    HangUp,
}

/// What the played module tells the test.
#[derive(Debug, PartialEq)]
enum Told {
    /// It was asked for a snapshot, and holds the answer back.
    Asked,
    /// It has a request, on its connection of this number.
    Got(usize, String, Json),
}

/// How it takes `command` and `health`.
#[derive(Clone, Copy, PartialEq)]
enum Takes {
    /// It answers them.
    All,
    /// It says nothing to a command.
    Silent,
    /// It reports a gap right before it answers `health`, and a second one
    /// once the first snapshot after that was answered.
    GapFirst,
}

async fn play(
    mut listener: Listener,
    takes: Takes,
    mut tell: mpsc::Receiver<Tell>,
    told: mpsc::UnboundedSender<Told>,
) {
    let gap = || Message::text(rpc::notification(method::GAP, &json!({"reason": "overflow"})));
    for connection in 1.. {
        let mut ws = ws_server(listener.accept(None).await.unwrap()).await.unwrap();
        let (mut subscribed, mut holding) = (false, false);
        // Gaps still to report after a snapshot.
        let mut more = usize::from(takes == Takes::GapFirst);
        loop {
            let msg = tokio::select! {
                t = tell.recv() => match t {
                    Some(Tell::Gap) => {
                        holding = true;
                        ws.send(gap()).await.unwrap();
                        continue;
                    }
                    Some(Tell::Answer) => continue,
                    Some(Tell::HangUp) => break,
                    None => return,
                },
                msg = ws.next() => msg,
            };
            let Some(Ok(msg)) = msg else { break };
            let Message::Text(text) = msg else { continue };
            let Ok(Incoming::Request { id, method, params }) = Incoming::parse(text.as_str()) else {
                continue;
            };
            let cursor = json!({"session": "s1", "seq": 1});
            let mut gap_after = false;
            let result = match method.as_str() {
                method::HELLO => json!({"protocol": 1,
                    "module": {"id": "sim", "name": "Played", "version": "1", "offers": []}}),
                method::VALUES_SNAPSHOT => {
                    if std::mem::take(&mut holding) {
                        told.send(Told::Asked).unwrap();
                        if !matches!(tell.recv().await, Some(Tell::Answer)) {
                            break;
                        }
                    }
                    if subscribed {
                        told.send(Told::Got(connection, method.clone(), Json::Null))
                            .unwrap();
                        gap_after = more > 0;
                        more = more.saturating_sub(1);
                    }
                    json!({"cursor": cursor, "readings": []})
                }
                method::INVENTORY_SNAPSHOT => json!({"cursor": cursor, "devices": [{
                    "device": "lamp", "identifiers": [{"scheme": "serial", "value": "l1"}],
                    "availability": "online",
                    "parts": [{"part": "main", "capabilities": [{"capability": "onoff"}]}]}]}),
                method::SUBSCRIBE => {
                    subscribed = true;
                    json!({})
                }
                method::HEALTH => {
                    if subscribed && takes == Takes::GapFirst && params["asked"] == true {
                        ws.send(gap()).await.unwrap();
                    }
                    json!({"state": "ok"})
                }
                method::COMMAND => {
                    told.send(Told::Got(connection, method.clone(), params.clone()))
                        .unwrap();
                    if takes == Takes::Silent {
                        continue;
                    }
                    json!({"op": params["op"], "accepted": true})
                }
                _ => json!({}),
            };
            if ws.send(Message::text(rpc::response(id, &result))).await.is_err() {
                break;
            }
            if gap_after {
                ws.send(gap()).await.unwrap();
            }
        }
    }
}

struct Home {
    dir: PathBuf,
    core: Arc<Core>,
    tell: mpsc::Sender<Tell>,
    told: mpsc::UnboundedReceiver<Told>,
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A core connected to the played module, which runs.
async fn home(takes: Takes) -> Home {
    let dir = std::env::temp_dir().join(format!("homesm-calls-{}", homesm_base::ids::random(8)));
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
    let listener = Listener::bind(&endpoint_for(&dir.join("run"), "sim")).unwrap();
    let (tell, told_to) = mpsc::channel(4);
    let (says, told) = mpsc::unbounded_channel();
    tokio::spawn(play(listener, takes, told_to, says));
    Host::start(&core, "sim");
    assert!(Host::wait_running(&core, "sim", 10_000).await);
    Home {
        dir,
        core,
        tell,
        told,
    }
}

impl Home {
    async fn next(&mut self) -> Told {
        tokio::time::timeout(Duration::from_secs(20), self.told.recv())
            .await
            .expect("the module was asked nothing")
            .unwrap()
    }

    /// A command to the module, waited for `ms` as `commands::command` does.
    async fn send(&self, op: &str, ms: u64) -> Result<Json, NoAnswer> {
        let params = json!({"op": op, "command": "turn_on", "deadline_ms": 10_000});
        self.core.host.ask("sim", method::COMMAND, params, ms).await
    }
}

/// A command whose caller was told that it failed never reaches the module,
/// and one asked after it does, with what is left of its time.
#[tokio::test]
async fn a_command_that_waited_too_long_for_the_snapshots_is_never_sent() {
    let mut h = home(Takes::All).await;
    h.tell.send(Tell::Gap).await.unwrap();
    assert_eq!(h.next().await, Told::Asked);
    let r = h.send("op_late", 50).await;
    assert!(
        matches!(r, Err(NoAnswer::Refused(ref e)) if e.code == code::BUSY),
        "{r:?}"
    );
    let (r, ()) = tokio::join!(h.send("op_in_time", 5_000), async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        h.tell.send(Tell::Answer).await.unwrap();
    });
    assert!(r.is_ok(), "{r:?}");
    assert!(matches!(h.next().await, Told::Got(1, m, _) if m == method::VALUES_SNAPSHOT));
    let Told::Got(1, _, params) = h.next().await else {
        panic!("not a command")
    };
    assert_eq!(params["op"], "op_in_time", "the late one was sent");
    let left = params["deadline_ms"].as_u64().unwrap();
    assert!(
        (5_000..=9_700).contains(&left),
        "{left} ms left of 10 s after 300 ms"
    );
    assert!(h.told.try_recv().is_err());
}

/// Nor does it reach the module on its next connection, after it went away
/// while the command waited.
#[tokio::test]
async fn a_command_that_waited_is_not_sent_to_the_module_started_again() {
    let mut h = home(Takes::All).await;
    h.tell.send(Tell::Gap).await.unwrap();
    assert_eq!(h.next().await, Told::Asked);
    let r = h.send("op_late", 50).await;
    assert!(matches!(r, Err(NoAnswer::Refused(_))), "{r:?}");
    let mut modules = h.core.bus.subscribe();
    h.tell.send(Tell::HangUp).await.unwrap();
    while lock(&h.core.host.mods)["sim"].state == "running" {
        modules.recv().await.unwrap();
    }
    assert!(Host::wait_running(&h.core, "sim", 20_000).await);
    assert!(h.send("op_next", 5_000).await.is_ok());
    let Told::Got(2, _, params) = h.next().await else {
        panic!("not a command on the second connection")
    };
    assert_eq!(params["op"], "op_next", "the late one was sent");
}

/// The answer to a request in flight is given to whoever asked, though a
/// gap came right before it; and a second gap, reported once the first
/// snapshot was taken, has them read once more.
#[tokio::test]
async fn an_answer_between_the_snapshots_is_not_lost_and_a_second_gap_is_heard() {
    let mut h = home(Takes::GapFirst).await;
    let r = h
        .core
        .host
        .call("sim", method::HEALTH, json!({"asked": true}), 2_000)
        .await;
    assert_eq!(r.unwrap(), json!({"state": "ok"}));
    for _ in 0..2 {
        assert!(matches!(h.next().await, Told::Got(1, m, _) if m == method::VALUES_SNAPSHOT));
    }
    // It goes on as before, and reads them no third time.
    assert!(h.send("op_1", 5_000).await.is_ok());
    assert!(matches!(h.next().await, Told::Got(1, m, _) if m == method::COMMAND));
    assert!(h.told.try_recv().is_err());
}

/// A command the module has and says nothing to may be carried out yet: it
/// is not failed, but unknown, at its deadline or once the module is gone.
#[tokio::test]
async fn a_command_the_module_has_and_does_not_answer_is_unknown_not_failed() {
    let mut h = home(Takes::Silent).await;
    tokio::spawn(deadlines(h.core.clone()));
    let lamp = lock(&h.core.model).device_id_for("sim", "lamp").unwrap().clone();
    let turn_on = |core: Arc<Core>, ms: u64| {
        let lamp = lamp.clone();
        async move {
            let (who, args) = (Who::system(), Default::default());
            command(
                &core,
                &who,
                &lamp,
                "main",
                "onoff",
                "turn_on",
                &args,
                ms,
                Cause::system(),
                None,
            )
            .await
            .unwrap()
        }
    };
    let op = turn_on(h.core.clone(), 7_000).await;
    assert_eq!(op["state"], "running", "{op}");
    let id = op["id"].as_str().unwrap().to_owned();
    let state = |core: &Core, id: &str| lock(&core.ops).get(id).unwrap().state.clone();
    let end = Instant::now() + Duration::from_secs(5);
    while state(&h.core, &id) == "running" {
        assert!(Instant::now() < end, "its deadline did not end it");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(state(&h.core, &id), "unknown");
    assert!(matches!(h.next().await, Told::Got(1, m, _) if m == method::COMMAND));

    let asked = tokio::spawn(turn_on(h.core.clone(), 60_000));
    assert!(matches!(h.next().await, Told::Got(1, m, _) if m == method::COMMAND));
    h.tell.send(Tell::HangUp).await.unwrap();
    let op = asked.await.unwrap();
    assert_eq!(op["state"], "unknown", "{op}");
}
