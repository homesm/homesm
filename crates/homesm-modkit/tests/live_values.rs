//! Live values (a radar's positions) go out at most 5 times a second, the
//! latest of each; other readings are not held back with them, and an answer
//! never comes before the positions its request led to.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_base::Data;
use homesm_modkit::{Args, Request};
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{
    Availability, Device, Identifier, Incoming, ModuleInfo, Part, PartCapability, method, rpc,
};
use serde_json::{Value, json};
use tokio::time::Instant;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

type Ws = WebSocketStream<ClientStream>;

async fn ask(ws: &mut Ws, id: u64, method: &str, params: Value) -> Value {
    ask_and_hear(ws, id, method, params).await.0
}

/// The answer, and the positions that came before it.
async fn ask_and_hear(ws: &mut Ws, id: u64, method: &str, params: Value) -> (Value, Vec<f64>) {
    let mut heard = Vec::new();
    ws.send(Message::text(rpc::request(id, method, &params)))
        .await
        .unwrap();
    loop {
        let Message::Text(text) = ws.next().await.unwrap().unwrap() else {
            continue;
        };
        match Incoming::parse(text.as_str()).unwrap() {
            Incoming::Response { id: rid, result } if rid == id => return (result, heard),
            Incoming::Notification { params, .. } => {
                let readings = params["readings"].as_array().into_iter().flatten();
                heard.extend(
                    readings
                        .filter(|r| r["value"] == "x")
                        .map(|r| r["data"].as_f64().unwrap()),
                );
            }
            _ => {}
        }
    }
}

fn radar() -> Device {
    Device::new(
        "radar",
        vec![Identifier::new("mac", "a8:42:e3:c3:a1:b2")],
        Availability::Online,
        vec![
            Part::new("main", vec![PartCapability::new("occupancy")]),
            Part::new(
                "target_1",
                vec![PartCapability::new("target_position").with_values(&["speed"])],
            ),
        ],
    )
}

#[tokio::test]
async fn positions_go_out_at_most_five_times_a_second() {
    let dir = std::env::temp_dir().join(format!("homesm-live-{}", homesm_base::ids::random(8)));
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
    notifier.device(radar());
    let mover = notifier.clone();
    tokio::spawn(async move {
        while let Some(request) = requests.recv().await {
            match request {
                Request::Shutdown { .. } => break,
                // Someone moves because of it, and then it is answered.
                Request::RefreshDevice { reply, .. } => {
                    for x in [1.0, 3.0] {
                        mover.value("radar", "target_1", "target_position", "x", Data::Number(x));
                    }
                    let _ = reply.send(Ok(()));
                }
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
    ask(&mut ws, 1, method::HELLO, hello).await;
    ask(&mut ws, 2, method::SUBSCRIBE, json!({})).await;

    // A radar that reports every 20 ms for a second, and a door's state in
    // the middle of it.
    let sender = notifier.clone();
    tokio::spawn(async move {
        for i in 0..50 {
            let x = f64::from(i) / 100.0;
            sender.value(
                "radar",
                "target_1",
                "target_position",
                "present",
                Data::Bool(true),
            );
            sender.value("radar", "target_1", "target_position", "x", Data::Number(x));
            sender.value("radar", "target_1", "target_position", "y", Data::Number(2.0));
            if i == 25 {
                sender.value("radar", "main", "occupancy", "occupied", Data::Bool(true));
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });

    let start = Instant::now();
    let mut batches_with_x = 0;
    let mut last_x = None;
    let mut occupied_after = None;
    while start.elapsed() < Duration::from_millis(1600) {
        let Ok(Some(Ok(Message::Text(text)))) =
            tokio::time::timeout(Duration::from_millis(100), ws.next()).await
        else {
            continue;
        };
        let Incoming::Notification { method: m, params } = Incoming::parse(text.as_str()).unwrap() else {
            continue;
        };
        if m != method::VALUES_CHANGED {
            continue;
        }
        let readings = params["readings"].as_array().unwrap();
        let xs: Vec<f64> = readings
            .iter()
            .filter(|r| r["value"] == "x")
            .map(|r| r["data"].as_f64().unwrap())
            .collect();
        assert!(xs.len() <= 1, "the latest x only: {xs:?}");
        if let Some(x) = xs.first() {
            batches_with_x += 1;
            last_x = Some(*x);
        }
        if readings.iter().any(|r| r["value"] == "occupied") {
            occupied_after = Some(start.elapsed());
        }
    }
    // 50 reports over a second went out as at most 5 or 6 batches a second;
    // the last batch holds the last position.
    assert!(
        (4..=8).contains(&batches_with_x),
        "{batches_with_x} batches with a position"
    );
    assert_eq!(last_x, Some(0.49));
    // The door is not held back with the positions: it goes within the
    // kit's 100 ms batch.
    let occupied = occupied_after.expect("occupancy was sent");
    assert!(occupied < Duration::from_millis(900), "{occupied:?}");

    // Asked twice in a row, well within the time positions are held back.
    for id in 3..5 {
        let device = json!({ "device": "radar" });
        let (_, heard) = ask_and_hear(&mut ws, id, method::DEVICE_REFRESH, device).await;
        assert_eq!(heard.last(), Some(&3.0), "{heard:?}");
    }

    ask(&mut ws, 5, method::SHUTDOWN, json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), run)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
