//! A module a service manager starts (`--service`) has `/dev/null` as its
//! standard input, at its end at once. Started by the core, a module ends
//! when that input closes, since the core holds the pipe; started as a
//! service it lives on, answers the core over its socket, and stops on
//! SIGTERM. Linux only, where modules listen on a Unix socket.

#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

fn folder(name: &str) -> PathBuf {
    let n = std::process::id();
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("homesm-service-{name}-{n}-{t}"));
    std::fs::create_dir_all(dir.join("run/modules")).unwrap();
    dir
}

/// The simulated module, as a service manager starts it: no input.
fn start(dir: &Path, service: bool) -> Child {
    let mut c = Command::new(env!("CARGO_BIN_EXE_homesm"));
    c.args(["module", "sim"]);
    if service {
        c.arg("--service");
    }
    c.arg("--endpoint")
        .arg(dir.join("run/modules/sim.sock"))
        .arg("--data")
        .arg(dir.join("data"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    c.spawn().unwrap()
}

/// Waits for the process to end, at most `limit`.
fn ended_within(child: &mut Child, limit: Duration) -> Option<ExitStatus> {
    let until = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return Some(status);
        }
        if Instant::now() >= until {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn stderr_of(child: &mut Child) -> String {
    let mut s = String::new();
    if let Some(mut e) = child.stderr.take() {
        std::io::Read::read_to_string(&mut e, &mut s).unwrap();
    }
    s
}

/// One request over the module protocol, its answer's result.
async fn ask<S>(ws: &mut tokio_tungstenite::WebSocketStream<S>, id: u64, method: &str, params: Value) -> Value
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let req = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
    ws.send(Message::text(req.to_string())).await.unwrap();
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("an answer within 5 s")
            .unwrap()
            .unwrap();
        let Message::Text(text) = msg else { continue };
        let v: Value = serde_json::from_str(text.as_str()).unwrap();
        if v["id"] == json!(id) {
            assert!(v.get("error").is_none(), "{method}: {v}");
            return v["result"].clone();
        }
    }
}

#[test]
fn started_by_the_core_a_module_ends_when_its_input_closes() {
    let dir = folder("core");
    let mut child = start(&dir, false);
    let status = ended_within(&mut child, Duration::from_secs(10)).unwrap_or_else(|| {
        let _ = child.kill();
        panic!("a module with no core's pipe on its input still runs after 10 s")
    });
    assert!(status.success(), "{status}");
    let err = stderr_of(&mut child);
    assert!(err.contains("the core's pipe on standard input closed"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn started_as_a_service_a_module_lives_with_no_input_and_stops_on_sigterm() {
    let dir = folder("service");
    let mut child = start(&dir, true);
    let started = Instant::now();
    let socket = dir.join("run/modules/sim.sock");

    // The core connects to its socket.
    let mut stream = None;
    for _ in 0..250 {
        if let Ok(s) = tokio::net::UnixStream::connect(&socket).await {
            stream = Some(s);
            break;
        }
        assert!(
            child.try_wait().unwrap().is_none(),
            "the service ended: {}",
            stderr_of(&mut child)
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let stream = stream.expect("the module's socket within 5 s");
    let (mut ws, _) = tokio_tungstenite::client_async("ws://module/", stream)
        .await
        .unwrap();
    let hello = ask(
        &mut ws,
        1,
        "hello",
        json!({"core_version": "t", "protocols": [1], "catalogue": "1"}),
    )
    .await;
    assert_eq!(hello["module"]["id"], "sim");

    // Well past the moment a module watching its input has ended (the test
    // above: at once), it still runs and answers.
    let past = started + Duration::from_secs(2);
    tokio::time::sleep_until(past.into()).await;
    assert!(
        child.try_wait().unwrap().is_none(),
        "the service ended: {}",
        stderr_of(&mut child)
    );
    let health = ask(&mut ws, 2, "health", json!({})).await;
    assert!(health["state"].is_string(), "{health}");

    // A service manager stops it with SIGTERM.
    let killed = Command::new("sh")
        .args(["-c", &format!("kill -TERM {}", child.id())])
        .status()
        .unwrap();
    assert!(killed.success());
    let status = ended_within(&mut child, Duration::from_secs(10)).unwrap_or_else(|| {
        let _ = child.kill();
        panic!("the service did not stop within 10 s of SIGTERM")
    });
    assert!(status.success(), "{status}");
    let err = stderr_of(&mut child);
    assert!(err.contains("started as a service"), "{err}");
    assert!(err.contains("stopped by SIGTERM"), "{err}");
    assert!(!err.contains("pipe on standard input closed"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}
