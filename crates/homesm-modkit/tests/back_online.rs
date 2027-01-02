//! A device that could not be reached and is back: the kit keeps what it
//! last said, unavailable while it is away and stale (last known) once it
//! is back, and passes `device.refresh` to the module.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_base::Data;
use homesm_modkit::{Args, Request};
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{
    Availability, Device, Identifier, Incoming, ModuleInfo, Part, PartCapability, RpcError, code, method,
    offer, rpc,
};
use serde_json::{Value, json};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

type Ws = WebSocketStream<ClientStream>;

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

fn plug(availability: Availability) -> Device {
    Device::new(
        "plug",
        vec![Identifier::new("zigbee_ieee", "00:11:22:33:44:55:66:77")],
        availability,
        vec![Part::new("main", vec![PartCapability::new("onoff")])],
    )
}

/// The plug's one reading in a values snapshot: its quality and its data.
async fn snapshot(ws: &mut Ws, id: u64) -> (String, Value) {
    let v = ask(ws, id, method::VALUES_SNAPSHOT, json!({})).await.unwrap();
    let r = &v["readings"][0];
    (
        r["quality"].as_str().unwrap_or_default().to_owned(),
        r["data"].clone(),
    )
}

#[tokio::test]
async fn a_device_that_is_back_keeps_what_it_last_said() {
    let dir = std::env::temp_dir().join(format!("homesm-back-online-{}", homesm_base::ids::random(8)));
    std::fs::create_dir_all(&dir).unwrap();
    let endpoint = endpoint_for(&dir, "m");
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.clone(),
        memory_mib: None,
        core_uid: None,
        rest: Vec::new(),
    };
    let info = ModuleInfo::new("m", "M", "1").offers(&[offer::REFRESH]);
    let (notifier, mut requests, runner) = homesm_modkit::start(info);
    notifier.device(plug(Availability::Online));
    notifier.value("plug", "main", "onoff", "on", Data::Bool(true));
    let (asked_tx, mut asked) = tokio::sync::mpsc::channel::<String>(4);
    tokio::spawn(async move {
        while let Some(request) = requests.recv().await {
            match request {
                Request::RefreshDevice { device, reply } => {
                    let _ = asked_tx.send(device).await;
                    let _ = reply.send(Ok(()));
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
    let hello = json!({"core_version": "1", "protocols": [1], "catalogue": "1"});
    let answer = ask(&mut ws, 1, method::HELLO, hello).await.unwrap();
    assert_eq!(answer["module"]["offers"], json!(["refresh"]));
    assert_eq!(snapshot(&mut ws, 2).await, ("fresh".to_owned(), json!(true)));

    // Away: the core reads it as unavailable, without data.
    notifier.availability("plug", Availability::Offline);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(snapshot(&mut ws, 3).await.0, "unavailable");

    // Back, without a report: last known, as it was.
    notifier.availability("plug", Availability::Online);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(snapshot(&mut ws, 4).await, ("stale".to_owned(), json!(true)));

    // Away again, and back with a whole device update (it joined again).
    notifier.availability("plug", Availability::Offline);
    tokio::time::sleep(Duration::from_millis(100)).await;
    notifier.device(plug(Availability::Online).joined_at(1_700_000_000_000));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(snapshot(&mut ws, 5).await, ("stale".to_owned(), json!(true)));

    // A refresh goes to the module; one for a device it does not have does not.
    let answer = ask(&mut ws, 6, method::DEVICE_REFRESH, json!({"device": "plug"}))
        .await
        .unwrap();
    assert_eq!(answer, json!({}));
    assert_eq!(asked.recv().await.as_deref(), Some("plug"));
    let e = ask(&mut ws, 7, method::DEVICE_REFRESH, json!({"device": "lamp"}))
        .await
        .unwrap_err();
    assert_eq!(e.code, code::UNKNOWN_DEVICE);

    ask(&mut ws, 8, method::SHUTDOWN, json!({})).await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), run)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
