//! The module end to end against a fake engine (a fake neighbour table and
//! a fake arrival listener): this test is the core. It drives the whole
//! module over the module protocol — hello, snapshots, subscribe, the "Add
//! a phone" conversation, a phone that answers the neighbour table and
//! becomes present, removal and backup — without any real socket.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_modkit::Args;
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{Incoming, RpcError, method, rpc};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

use crate::store::Store;
use crate::tracker::Neigh;
use crate::{Engine, Input, Mode, Module, info};

type Ws = WebSocketStream<ClientStream>;

/// A fake engine: the test pushes neighbour readings and arrivals into it,
/// and its probes and sweeps are recorded, not sent.
struct FakeEngine {
    rx: Option<mpsc::Receiver<Input>>,
    probed: Arc<Mutex<Vec<IpAddr>>>,
}

impl FakeEngine {
    fn new() -> (FakeEngine, mpsc::Sender<Input>, Arc<Mutex<Vec<IpAddr>>>) {
        let (tx, rx) = mpsc::channel(32);
        let probed = Arc::new(Mutex::new(Vec::new()));
        (
            FakeEngine {
                rx: Some(rx),
                probed: probed.clone(),
            },
            tx,
            probed,
        )
    }
}

impl Engine for FakeEngine {
    fn inputs(&mut self) -> mpsc::Receiver<Input> {
        self.rx.take().expect("inputs taken once")
    }
    fn request_dump(&self) {}
    async fn probe(&self, ip: IpAddr) {
        if let Ok(mut p) = self.probed.lock() {
            p.push(ip);
        }
    }
    async fn sweep(&self) {}
}

async fn ask(ws: &mut Ws, id: u64, method: &str, params: Value) -> Result<Value, RpcError> {
    ws.send(Message::text(rpc::request(id, method, &params)))
        .await
        .unwrap();
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("an answer within 5 s")
            .unwrap()
            .unwrap();
        let Message::Text(text) = msg else { continue };
        match Incoming::parse(text.as_str()).unwrap() {
            Incoming::Response { id: rid, result } if rid == id => return Ok(result),
            Incoming::Error { id: Some(rid), error } if rid == id => return Err(error),
            _ => {}
        }
    }
}

/// Reads notifications until one of `method` arrives, and returns its params.
async fn wait_for(ws: &mut Ws, want: &str) -> Value {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("a notification within 5 s")
            .unwrap()
            .unwrap();
        let Message::Text(text) = msg else { continue };
        if let Incoming::Notification { method, params } = Incoming::parse(text.as_str()).unwrap()
            && method == want
        {
            return params;
        }
    }
}

#[tokio::test]
async fn a_phone_is_added_and_becomes_present() {
    let dir = std::env::temp_dir().join(format!("homesm-phones-e2e-{}", homesm_base::ids::random(8)));
    std::fs::create_dir_all(&dir).unwrap();
    let endpoint = endpoint_for(&dir, "phones");
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.clone(),
        memory_mib: None,
        core_uid: None,
        rest: Vec::new(),
    };

    let (notifier, requests, runner) = homesm_modkit::start(info());
    let mut module = Module::new(
        dir.clone(),
        notifier,
        Store::default(),
        None,
        Duration::from_secs(30),
    );
    module.mode = Mode::Full;
    module.start();
    let (engine, inputs, _probed) = FakeEngine::new();
    let (_sub_tx, sub_rx) = tokio::sync::watch::channel(true);
    let serve = tokio::spawn(async move { module.serve(requests, engine, sub_rx).await });
    let run = tokio::spawn(async move { runner.run(&args).await });

    // Connect as the core.
    let mut stream = None;
    for _ in 0..100 {
        if let Ok(s) = connect(&endpoint).await {
            stream = Some(s);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mut ws = ws_client(stream.expect("the module's socket")).await.unwrap();

    let hello = ask(
        &mut ws,
        1,
        method::HELLO,
        json!({"core_version": "t", "protocols": [1], "catalogue": "1"}),
    )
    .await
    .unwrap();
    assert_eq!(hello["module"]["id"], "phones");
    let inv = ask(&mut ws, 2, method::INVENTORY_SNAPSHOT, json!({}))
        .await
        .unwrap();
    assert_eq!(inv["devices"].as_array().unwrap().len(), 0);
    ask(&mut ws, 3, method::VALUES_SNAPSHOT, json!({})).await.unwrap();
    ask(&mut ws, 4, method::SUBSCRIBE, json!({})).await.unwrap();

    // Add a phone by its MAC (the choice step's id is the MAC's hex).
    let mac = [0xa6, 0x62, 0x12, 0x34, 0x56, 0x01];
    let mac_hex = crate::tracker::mac_hex(&mac);
    let start = ask(
        &mut ws,
        5,
        method::SETUP_START,
        json!({"flow": "add", "client_address": "192.168.1.84"}),
    )
    .await
    .unwrap();
    let flow = start["flow_id"].as_str().unwrap().to_owned();
    assert_eq!(start["step"]["kind"], "choice");
    let done = ask(
        &mut ws,
        6,
        method::SETUP_STEP,
        json!({"flow_id": flow, "input": {"choice": mac_hex}}),
    )
    .await
    .unwrap();
    assert_eq!(done["step"]["kind"], "done");

    // The phone is now in the inventory as a device of kind phone (read by
    // snapshot, so the assertion does not race the inventory notification).
    let inv = ask(&mut ws, 7, method::INVENTORY_SNAPSHOT, json!({}))
        .await
        .unwrap();
    let dev = &inv["devices"][0];
    assert_eq!(dev["device"], format!("phone_{mac_hex}"));
    assert_eq!(dev["kind"], "phone");
    assert_eq!(dev["identifiers"][0]["value"], "a6:62:12:34:56:01");
    assert_eq!(dev["parts"][0]["capabilities"][0]["capability"], "presence");
    // Its hold (presence's away_after) is a value of the new device at
    // once; whether it is present is not known yet.
    let values = ask(&mut ws, 12, method::VALUES_SNAPSHOT, json!({}))
        .await
        .unwrap();
    let readings = values["readings"].as_array().unwrap();
    let hold = readings
        .iter()
        .find(|r| r["value"] == "away_after")
        .unwrap_or_else(|| panic!("no away_after in {readings:?}"));
    assert_eq!(hold["device"], format!("phone_{mac_hex}"));
    assert_eq!(hold["capability"], "presence");
    assert_eq!(hold["data"], json!("PT10M"));
    assert!(!readings.iter().any(|r| r["value"] == "present"), "{readings:?}");

    // The phone answers the neighbour table: it becomes present.
    inputs
        .send(Input::Neighbours(vec![Neigh {
            ip: "192.168.1.84".parse().unwrap(),
            mac,
            answered: true,
        }]))
        .await
        .unwrap();
    let changed = wait_for(&mut ws, method::VALUES_CHANGED).await;
    let reading = &changed["readings"][0];
    assert_eq!(reading["device"], format!("phone_{mac_hex}"));
    assert_eq!(reading["capability"], "presence");
    assert_eq!(reading["value"], "present");
    assert_eq!(reading["data"], json!(true));
    // The address it arrived at is kept, to probe it there after a restart.
    let kept = std::fs::read_to_string(dir.join("phones.json")).unwrap();
    assert!(kept.contains("192.168.1.84"), "{kept}");

    // Backup writes the module's file into an empty folder outside its data.
    let folder = std::env::temp_dir().join(format!("homesm-phones-bak-{}", homesm_base::ids::random(8)));
    let backup = ask(
        &mut ws,
        8,
        method::BACKUP,
        json!({"folder": folder.to_string_lossy()}),
    )
    .await
    .unwrap();
    assert!(!backup["files"].as_array().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&folder);

    // Remove the phone; the inventory is then empty again.
    ask(
        &mut ws,
        9,
        method::DEVICE_REMOVE,
        json!({"device": format!("phone_{mac_hex}")}),
    )
    .await
    .unwrap();
    let inv = ask(&mut ws, 10, method::INVENTORY_SNAPSHOT, json!({}))
        .await
        .unwrap();
    assert_eq!(inv["devices"].as_array().unwrap().len(), 0);

    ask(&mut ws, 11, method::SHUTDOWN, json!({})).await.unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(5), serve).await;
    run.abort();
    let _ = std::fs::remove_dir_all(&dir);
}
