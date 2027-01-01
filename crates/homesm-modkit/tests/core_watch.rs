//! A module that does nothing while no core listens learns when one
//! subscribes and when its connection ends (`Runner::core_subscribed`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_modkit::{Args, Request};
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{Incoming, ModuleInfo, method, rpc};
use serde_json::json;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

type Ws = WebSocketStream<ClientStream>;

async fn ask(ws: &mut Ws, id: u64, method: &str) {
    ws.send(Message::text(rpc::request(id, method, &json!({}))))
        .await
        .unwrap();
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("an answer within 5 s")
            .unwrap()
            .unwrap();
        let Message::Text(text) = msg else { continue };
        if let Incoming::Response { id: rid, .. } = Incoming::parse(text.as_str()).unwrap()
            && rid == id
        {
            return;
        }
    }
}

async fn open(endpoint: &str) -> Ws {
    for _ in 0..100 {
        if let Ok(s) = connect(endpoint).await {
            return ws_client(s).await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the module's socket");
}

async fn changes_to(watch: &mut tokio::sync::watch::Receiver<bool>, want: bool) {
    tokio::time::timeout(Duration::from_secs(5), watch.wait_for(|on| *on == want))
        .await
        .expect("the change within 5 s")
        .unwrap();
}

#[tokio::test]
async fn the_module_learns_when_a_core_listens() {
    let dir = std::env::temp_dir().join(format!("homesm-core-watch-{}", homesm_base::ids::random(8)));
    std::fs::create_dir_all(&dir).unwrap();
    let endpoint = endpoint_for(&dir, "m");
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.clone(),
        memory_mib: None,
        core_uid: None,
        rest: Vec::new(),
    };
    let (_notifier, mut requests, runner) = homesm_modkit::start(ModuleInfo::new("m", "M", "1"));
    let mut watch = runner.core_subscribed();
    assert!(!*watch.borrow());
    tokio::spawn(async move {
        while let Some(r) = requests.recv().await {
            if matches!(r, Request::Shutdown { .. }) {
                break;
            }
            r.refuse();
        }
    });
    let run = tokio::spawn(async move { runner.run(&args).await });

    // Connected is not yet listening: only `subscribe` is.
    let mut ws: Ws = open(&endpoint).await;
    ask(&mut ws, 1, method::INVENTORY_SNAPSHOT).await;
    assert!(!*watch.borrow());
    ask(&mut ws, 2, method::SUBSCRIBE).await;
    changes_to(&mut watch, true).await;

    // The connection ends: nobody listens.
    drop(ws);
    changes_to(&mut watch, false).await;

    // A core that comes back subscribes again.
    let mut ws: Ws = open(&endpoint).await;
    ask(&mut ws, 3, method::SUBSCRIBE).await;
    changes_to(&mut watch, true).await;
    ask(&mut ws, 4, method::SHUTDOWN).await;
    run.await.unwrap().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}
