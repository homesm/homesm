//! The network tools module end to end. This test is the core; the fakes
//! are this machine (which answers), an address of TEST-NET-1 (which does
//! not), a UDP socket that hears the magic packet, and a fake of
//! Cloudflare's speed test service on a local port (`/__down`, `/__up`,
//! `Server-Timing`). The kernel's route table and interfaces are files the
//! test writes, so that the internet can be reached over mobile data.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::VecDeque;
use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use homesm_modkit::Args;
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{Incoming, RpcError, rpc};
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::Frame;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::net::{TcpListener, UdpSocket};
use tokio::task::JoinHandle;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

// ------------------------------------------------- a fake speed test service

#[derive(Default)]
struct Served {
    downs: AtomicUsize,
    ups: AtomicUsize,
    up_bytes: AtomicU64,
}

fn full(b: Bytes) -> BoxBody<Bytes, Infallible> {
    Full::new(b).boxed()
}

/// `n` bytes in ten pieces, 3 ms apart: a line that takes its time.
fn paced(n: usize) -> BoxBody<Bytes, Infallible> {
    let piece = n / 10;
    let pieces = futures_util::stream::unfold(0usize, move |i| async move {
        if i >= 10 {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(3)).await;
        let len = if i == 9 { n - piece * 9 } else { piece };
        Some((
            Ok::<_, Infallible>(Frame::data(Bytes::from(vec![0u8; len]))),
            i + 1,
        ))
    });
    BodyExt::boxed(StreamBody::new(pieces))
}

async fn answer(
    req: Request<hyper::body::Incoming>,
    served: Arc<Served>,
) -> Result<Response<BoxBody<Bytes, Infallible>>, Infallible> {
    let path = req.uri().path().to_owned();
    let query = req.uri().query().unwrap_or_default().to_owned();
    let timing = "cfRequestDuration;dur=0.5";
    if path == "/__down" {
        served.downs.fetch_add(1, Ordering::Relaxed);
        let n: usize = query
            .strip_prefix("bytes=")
            .and_then(|b| b.parse().ok())
            .unwrap_or(0);
        let body = if n == 0 { full(Bytes::new()) } else { paced(n) };
        return Ok(Response::builder()
            .header("server-timing", timing)
            .body(body)
            .unwrap());
    }
    if path == "/__up" {
        served.ups.fetch_add(1, Ordering::Relaxed);
        let body = req
            .into_body()
            .collect()
            .await
            .map(|b| b.to_bytes())
            .unwrap_or_default();
        served.up_bytes.fetch_add(body.len() as u64, Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(20)).await;
        return Ok(Response::builder()
            .header("server-timing", timing)
            .body(full(Bytes::new()))
            .unwrap());
    }
    Ok(Response::builder().status(404).body(full(Bytes::new())).unwrap())
}

async fn speed_server(served: Arc<Served>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                return;
            };
            let served = served.clone();
            tokio::spawn(async move {
                let svc = service_fn(move |req| answer(req, served.clone()));
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(tcp), svc)
                    .await;
            });
        }
    });
    port
}

// ---------------------------------------------------------------- the core

struct Core {
    ws: WebSocketStream<ClientStream>,
    next: u64,
    seen: Vec<(String, Value)>,
    unread: VecDeque<usize>,
    /// Every reading of `values.changed`, one by one, not yet looked at.
    readings: VecDeque<Value>,
}

impl Core {
    async fn connect(endpoint: &str) -> Core {
        for _ in 0..100 {
            if let Ok(s) = connect(endpoint).await {
                return Core {
                    ws: ws_client(s).await.unwrap(),
                    next: 1,
                    seen: Vec::new(),
                    unread: VecDeque::new(),
                    readings: VecDeque::new(),
                };
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the module did not listen on {endpoint}");
    }

    async fn read(&mut self) -> Incoming {
        let msg = tokio::time::timeout(Duration::from_secs(20), self.ws.next())
            .await
            .expect("a message within 20 s")
            .expect("the connection is open")
            .unwrap();
        let m = Incoming::parse(msg.into_text().unwrap().as_str()).unwrap();
        if let Incoming::Notification { method, params } = &m {
            if method == "values.changed" {
                self.readings
                    .extend(params["readings"].as_array().into_iter().flatten().cloned());
            }
            self.seen.push((method.clone(), params.clone()));
            self.unread.push_back(self.seen.len() - 1);
        }
        m
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value, RpcError> {
        let id = self.next;
        self.next += 1;
        self.ws
            .send(Message::text(rpc::request(id, method, &params)))
            .await
            .unwrap();
        loop {
            match self.read().await {
                Incoming::Response { id: got, result } if got == id => return Ok(result),
                Incoming::Error { id: Some(got), error } if got == id => return Err(error),
                _ => {}
            }
        }
    }

    async fn ok(&mut self, method: &str, params: Value) -> Value {
        match self.call(method, params).await {
            Ok(v) => v,
            Err(e) => panic!("{method}: {e}"),
        }
    }

    async fn wait(&mut self, method: &str, pred: impl Fn(&Value) -> bool) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(pos) = self
                .unread
                .iter()
                .position(|&i| self.seen[i].0 == method && pred(&self.seen[i].1))
            {
                let i = self.unread.remove(pos).unwrap();
                return self.seen[i].1.clone();
            }
            if tokio::time::Instant::now() > deadline {
                panic!("no {method} as expected; seen {:#?}", self.seen);
            }
            let _ = tokio::time::timeout(Duration::from_secs(30), self.read()).await;
        }
    }

    /// A flow's form, then its input; returns the step it ends with.
    async fn add(&mut self, flow: &str, input: Value) -> Value {
        let s = self.ok("setup.start", json!({"flow": flow})).await;
        assert_eq!(s["step"]["kind"], "form", "{s}");
        let flow_id = s["flow_id"].clone();
        self.ok("setup.step", json!({"flow_id": flow_id, "input": input}))
            .await["step"]
            .clone()
    }

    /// The next reading of a value that is `want`; the readings before it
    /// of the same value are passed over.
    async fn value(
        &mut self,
        device: &str,
        capability: &str,
        value: &str,
        want: impl Fn(&Value) -> bool,
    ) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            let is =
                |r: &Value| r["device"] == device && r["capability"] == capability && r["value"] == value;
            if let Some(pos) = self.readings.iter().position(|r| is(r) && want(&r["data"])) {
                let r = self.readings.remove(pos).unwrap();
                self.readings.retain(|r| !is(r));
                return r["data"].clone();
            }
            if tokio::time::Instant::now() > deadline {
                panic!(
                    "no {device} {capability}.{value} as expected; seen {:#?}",
                    self.seen
                );
            }
            let _ = tokio::time::timeout(Duration::from_secs(30), self.read()).await;
        }
    }

    /// Forgets the readings not yet looked at.
    fn clear(&mut self) {
        self.readings.clear();
    }
}

fn command(op: &str, device: &str, capability: &str, command: &str, by: &str) -> Value {
    json!({
        "op": op, "device": device, "part": "main", "capability": capability, "command": command,
        "args": {}, "deadline_ms": 5000, "cause": {"by": by, "id": "x"}
    })
}

fn start(dir: &Path, speed_port: u16) -> (String, JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "nettools");
    let route = dir.join("route").to_string_lossy().into_owned();
    let net = dir.join("net").to_string_lossy().into_owned();
    let server = format!("http://127.0.0.1:{speed_port}");
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest: [
            "--ping-every-ms",
            "300",
            "--speed-small",
            "--speed-server",
            &server,
            "--net-route",
            &route,
            "--sys-class-net",
            &net,
        ]
        .iter()
        .map(|s| s.to_string())
        .collect(),
    };
    (endpoint, tokio::spawn(homesm_nettools::run(args)))
}

async fn begin(endpoint: &str) -> Core {
    let mut core = Core::connect(endpoint).await;
    let h = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert_eq!(h["module"]["id"], "nettools");
    let _ = core.ok("inventory.snapshot", json!({})).await;
    let values = core.ok("values.snapshot", json!({})).await;
    core.ok("subscribe", json!({"from": values["cursor"]})).await;
    core
}

fn temp() -> PathBuf {
    std::env::temp_dir().join(format!("homesm-nettools-e2e-{}", homesm_base::ids::random(8)))
}

/// The kernel's files: a default route through `usb0`, a mobile modem
/// (`DEVTYPE=wwan`) when `mobile`, a cable adapter otherwise.
fn kernel(dir: &Path, mobile: bool) {
    let usb0 = dir.join("net/usb0");
    std::fs::create_dir_all(usb0.join("device")).unwrap();
    std::fs::write(
        dir.join("route"),
        "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\tWindow\tIRTT\n\
         usb0\t00000000\t01085DC0\t0003\t0\t0\t50\t00000000\t0\t0\t0\n",
    )
    .unwrap();
    let uevent = if mobile {
        "DEVTYPE=wwan\nINTERFACE=usb0\n"
    } else {
        "INTERFACE=usb0\n"
    };
    std::fs::write(usb0.join("uevent"), uevent).unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn machines_answer_wake_and_the_internet_is_measured() {
    let served = Arc::new(Served::default());
    let port = speed_server(served.clone()).await;
    let dir = temp();
    std::fs::create_dir_all(&dir).unwrap();
    kernel(&dir, false);
    let (endpoint, module) = start(&dir, port);
    let mut core = begin(&endpoint).await;

    // ---------------------------------------- a machine that answers, woken
    let hears = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let wake_to = hears.local_addr().unwrap().to_string();
    let s = core
        .add(
            "machine",
            json!({"address": "nas.local x", "mac": "00:11:32:AB:CD:EF"}),
        )
        .await;
    assert_eq!(s["kind"], "form", "a bad address is asked again: {s}");
    let flow = core.ok("setup.start", json!({"flow": "machine"})).await["flow_id"].clone();
    let s = core
        .ok(
            "setup.step",
            json!({"flow_id": flow, "input": {"address": "127.0.0.1", "mac": "00-11-32-ab-cd-ef", "wake_to": wake_to}}),
        )
        .await["step"]
        .clone();
    assert_eq!(s["kind"], "done", "{s}");
    let id = "machine_001132abcdef";
    let inv = core
        .wait("inventory.changed", |p| p["added"][0]["device"] == id)
        .await;
    let d = &inv["added"][0];
    assert_eq!(d["kind"], "computer");
    assert_eq!(d["local"], true);
    assert_eq!(
        d["identifiers"][0],
        json!({"scheme": "mac", "value": "00:11:32:ab:cd:ef"})
    );
    let caps: Vec<&str> = d["parts"][0]["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["capability"].as_str().unwrap())
        .collect();
    assert_eq!(caps, ["reachability", "wake_on_lan"]);
    assert_eq!(
        core.value(id, "reachability", "reachable", |v| v.is_boolean())
            .await,
        true
    );
    let rtt = core
        .value(id, "reachability", "round_trip", Value::is_number)
        .await;
    assert!(rtt.as_f64().unwrap() < 0.5, "{rtt}");

    core.ok("command", command("op_wake", id, "wake_on_lan", "wake", "person"))
        .await;
    let op = core.wait("operation.updated", |p| p["op"] == "op_wake").await;
    assert_eq!(op["state"], "sent", "{op}");
    let mut buf = [0u8; 200];
    let n = tokio::time::timeout(Duration::from_secs(5), hears.recv(&mut buf))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n, 102);
    assert_eq!(&buf[..6], &[0xff; 6]);
    assert_eq!(&buf[6..12], &[0x00, 0x11, 0x32, 0xab, 0xcd, 0xef]);

    // --------------------------------------------- a machine that is not there
    let s = core
        .add("machine", json!({"address": "192.0.2.1", "kind": "tv"}))
        .await;
    assert_eq!(s["kind"], "done", "{s}");
    let inv = core
        .wait("inventory.changed", |p| p["added"][0]["kind"] == "tv")
        .await;
    let gone = inv["added"][0]["device"].as_str().unwrap().to_owned();
    assert_eq!(
        core.value(&gone, "reachability", "reachable", |v| v.is_boolean())
            .await,
        false
    );
    // Without a MAC address it has nothing to wake.
    let e = core
        .call(
            "command",
            command("op_no", &gone, "wake_on_lan", "wake", "person"),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002, "{e}");

    // ------------------------------------------------------- the speed test
    let s = core.add("speed_test", json!({"every": "Every 6 hours"})).await;
    assert_eq!(s["kind"], "done", "{s}");
    assert!(
        s["text"].as_str().unwrap().contains("first test starts now"),
        "{s}"
    );
    let inv = core
        .wait("inventory.changed", |p| p["added"][0]["device"] == "speed_test")
        .await;
    assert_eq!(inv["added"][0]["kind"], "speed_test");
    assert!(inv["added"][0].get("local").is_none());
    let down = core
        .value("speed_test", "speed_test", "download", Value::is_number)
        .await;
    assert!(down.as_f64().unwrap() > 0.0, "{down}");
    let up = core
        .value("speed_test", "speed_test", "upload", Value::is_number)
        .await;
    assert!(up.as_f64().unwrap() > 0.0, "{up}");
    let latency = core
        .value("speed_test", "speed_test", "latency", Value::is_number)
        .await;
    assert!(latency.as_f64().unwrap() < 1.0, "{latency}");
    assert_eq!(served.ups.load(Ordering::Relaxed), 2);
    assert_eq!(served.up_bytes.load(Ordering::Relaxed), 110_000);
    let downs = served.downs.load(Ordering::Relaxed);
    assert_eq!(downs, 3 + 2, "three pings and two downloads");

    // A rule runs it; a second run while one is under way is refused.
    core.clear();
    core.ok(
        "command",
        command("op_rule", "speed_test", "speed_test", "run", "rule"),
    )
    .await;
    let op = core.wait("operation.updated", |p| p["op"] == "op_rule").await;
    assert_eq!(op["state"], "sent", "{op}");
    let e = core
        .call(
            "command",
            command("op_again", "speed_test", "speed_test", "run", "person"),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1004, "{e}");
    core.value("speed_test", "speed_test", "running", |v| *v == true)
        .await;
    core.value("speed_test", "speed_test", "running", |v| *v == false)
        .await;

    // On mobile data a rule's test is refused and a person's goes ahead.
    kernel(&dir, true);
    let e = core
        .call(
            "command",
            command("op_mobile", "speed_test", "speed_test", "run", "rule"),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1007, "{e}");
    assert!(e.message.contains("mobile data"), "{e}");
    core.clear();
    core.ok(
        "command",
        command("op_person", "speed_test", "speed_test", "run", "person"),
    )
    .await;
    core.value("speed_test", "speed_test", "running", |v| *v == true)
        .await;
    core.value("speed_test", "speed_test", "running", |v| *v == false)
        .await;

    // The schedule is changed by adding it again: one speed test, changed.
    let s = core
        .add("speed_test", json!({"every": "Only by hand and by rules"}))
        .await;
    assert_eq!(s["title"], "The speed test is changed", "{s}");

    // ------------------------------------------------------- what is kept
    let kept: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("data/devices.json")).unwrap()).unwrap();
    assert_eq!(kept["format"], 1);
    assert_eq!(kept["machines"].as_array().unwrap().len(), 2);
    assert_eq!(kept["speed_test"]["every_hours"], 0);
    assert!(kept["speed_test"]["last_run"].is_number());

    // -------------------------------------------- removed, and back after a restart
    core.ok("device.remove", json!({"device": gone})).await;
    core.wait("inventory.changed", |p| p["removed"][0] == gone.as_str())
        .await;
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;

    let (endpoint, module) = start(&dir, port);
    let mut core = Core::connect(&endpoint).await;
    core.ok(
        "hello",
        json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
    )
    .await;
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let mut ids: Vec<&str> = inv["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["device"].as_str().unwrap())
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, [id, "speed_test"]);
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(dir);
}
