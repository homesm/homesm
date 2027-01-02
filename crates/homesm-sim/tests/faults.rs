//! Faults that reach the protocol itself: a gap, and a home file that
//! cannot be read. Its own test binary, because the kit's overflow flag is
//! shared by every runner in a process.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_modkit::Args;
use homesm_protocol::transport::{connect, endpoint_for, ws_client};
use homesm_protocol::{Incoming, rpc};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

#[tokio::test(flavor = "current_thread")]
async fn a_gap_is_reported_and_a_broken_file_is_left_alone() {
    let dir = std::env::temp_dir().join(format!("homesm-sim-faults-{}", homesm_base::ids::random(8)));
    std::fs::create_dir_all(dir.join("data")).unwrap();
    let broken = "format: 1\ndevices:\n  - type: toaster\n";
    std::fs::write(dir.join("data/home.yaml"), broken).unwrap();
    let endpoint = endpoint_for(&dir.join("run"), "sim");
    let module = tokio::spawn(homesm_sim::run(Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest: Vec::new(),
    }));
    let mut stream = None;
    for _ in 0..100 {
        if let Ok(s) = connect(&endpoint).await {
            stream = Some(s);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mut ws = ws_client(stream.unwrap()).await.unwrap();
    let mut next = 0;
    let mut seen: Vec<(String, Value)> = Vec::new();
    let mut call = async |method: &str, params: Value, seen: &mut Vec<(String, Value)>| -> Value {
        next += 1;
        let id = next;
        ws.send(Message::text(rpc::request(id, method, &params)))
            .await
            .unwrap();
        loop {
            let msg = tokio::time::timeout(Duration::from_secs(10), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            match Incoming::parse(msg.into_text().unwrap().as_str()).unwrap() {
                Incoming::Response { id: got, result } if got == id => return result,
                Incoming::Error { id: Some(got), error } if got == id => panic!("{method}: {error}"),
                Incoming::Notification { method, params } => seen.push((method, params)),
                _ => {}
            }
        }
    };
    call(
        "hello",
        json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        &mut seen,
    )
    .await;
    let health = call("health", json!({}), &mut seen).await;
    assert_eq!(health["state"], "degraded");
    assert!(
        health["detail"].as_str().unwrap().contains("home.yaml"),
        "{health}"
    );
    let snap = call("values.snapshot", json!({}), &mut seen).await;
    call("subscribe", json!({"from": snap["cursor"]}), &mut seen).await;
    let step = call("setup.start", json!({"flow": "demo"}), &mut seen).await;
    assert_eq!(step["step"]["kind"], "error");
    assert_eq!(
        std::fs::read_to_string(dir.join("data/home.yaml")).unwrap(),
        broken
    );

    call(
        "operation.start",
        json!({"op": "op_gap", "kind": "diagnostics", "options": {"action": "gap"}}),
        &mut seen,
    )
    .await;
    // The gap and the end of the operation arrive while health is asked.
    for _ in 0..40 {
        if seen
            .iter()
            .any(|(m, p)| m == "operation.updated" && p["op"] == "op_gap")
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
        call("health", json!({}), &mut seen).await;
    }
    assert!(
        seen.iter().any(|(m, p)| m == "gap" && p["reason"] == "overflow"),
        "{seen:?}"
    );
    assert!(
        seen.iter()
            .any(|(m, p)| m == "operation.updated" && p["state"] == "done")
    );
    call("shutdown", json!({}), &mut seen).await;
    tokio::time::timeout(Duration::from_secs(10), module)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
