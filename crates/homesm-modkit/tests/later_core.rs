//! A module built on the kit understands a core of a later release: every
//! request it sends carries fields the kit does not know (`future…`), and
//! each is answered as the same request without them.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_modkit::{Args, Request};
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{
    Availability, CommandParams, Device, Identifier, Incoming, ModuleInfo, Part, PartCapability, RpcError,
    SetupStartParams, SetupStep, Step, method, rpc,
};
use serde_json::{Value, json};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

type Ws = WebSocketStream<ClientStream>;

/// Sends a request and waits for its answer, past any notification.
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

#[tokio::test]
async fn requests_of_a_later_core_are_answered() {
    let dir = std::env::temp_dir().join(format!("homesm-later-core-{}", homesm_base::ids::random(8)));
    std::fs::create_dir_all(&dir).unwrap();
    let endpoint = endpoint_for(&dir, "m");
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.clone(),
        memory_mib: None,
        core_uid: None,
        rest: Vec::new(),
    };
    let (notifier, mut requests, runner) = homesm_modkit::start(ModuleInfo::new("m", "M", "1"));
    notifier.device(Device::new(
        "lamp",
        vec![Identifier::new("mac", "aa")],
        Availability::Online,
        vec![Part::new("main", vec![PartCapability::new("onoff")])],
    ));
    let (seen_tx, mut seen) = tokio::sync::mpsc::channel::<CommandParams>(4);
    let (setup_tx, mut setups) = tokio::sync::mpsc::channel::<SetupStartParams>(4);
    tokio::spawn(async move {
        while let Some(request) = requests.recv().await {
            match request {
                Request::Command { params, reply } => {
                    let _ = seen_tx.send(params).await;
                    let _ = reply.send(Ok(()));
                }
                Request::SetupStart { params, reply } => {
                    let _ = setup_tx.send(params).await;
                    let _ = reply.send(Ok(SetupStep::new("f_1", Step::done("Done", None))));
                }
                Request::Shutdown { .. } => break,
                other => other.refuse(),
            }
        }
    });
    let run = tokio::spawn(async move { runner.run(&args).await });
    let mut stream = None;
    for _ in 0..100 {
        if let Ok(s) = connect(&endpoint).await {
            stream = Some(s);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mut ws = ws_client(stream.expect("the module's socket")).await.unwrap();

    let hello = json!({"core_version": "9", "protocols": [1], "catalogue": "1", "future": {"x": 1}});
    let answer = ask(&mut ws, 1, method::HELLO, hello).await.unwrap();
    assert_eq!(answer["protocol"], 1);
    let inventory = ask(&mut ws, 2, method::INVENTORY_SNAPSHOT, json!({"future": 1}))
        .await
        .unwrap();
    assert_eq!(inventory["devices"][0]["device"], "lamp");
    let values = json!({"devices": ["lamp"], "future": 1});
    ask(&mut ws, 3, method::VALUES_SNAPSHOT, values).await.unwrap();
    let from = json!({"from": {"session": "older", "seq": 0, "future": 1}, "future": 2});
    ask(&mut ws, 4, method::SUBSCRIBE, from).await.unwrap();
    let command = json!({
        "op": "op_1", "device": "lamp", "part": "main", "capability": "onoff", "command": "on",
        "deadline_ms": 5000, "cause": {"by": "rule", "id": "r1", "future": 1}, "future": {"x": 2}
    });
    let answer = ask(&mut ws, 5, method::COMMAND, command).await.unwrap();
    assert_eq!(answer, json!({"op": "op_1", "accepted": true}));
    let params = seen.recv().await.unwrap();
    assert_eq!(
        (params.op.as_str(), params.cause.id.as_deref()),
        ("op_1", Some("r1"))
    );
    // A conversation started for one network names it.
    let setup = json!({"flow": "radio", "language": "fr", "network": "zb_2", "future": 1});
    let answer = ask(&mut ws, 6, method::SETUP_START, setup).await.unwrap();
    assert_eq!(answer["flow_id"], "f_1");
    let params = setups.recv().await.unwrap();
    assert_eq!(
        (params.flow.as_str(), params.network_id()),
        ("radio", Some("zb_2"))
    );
    let answer = ask(
        &mut ws,
        7,
        method::SHUTDOWN,
        json!({"reason": "stop", "future": 1}),
    )
    .await
    .unwrap();
    assert_eq!(answer, json!({}));
    tokio::time::timeout(Duration::from_secs(10), run)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
