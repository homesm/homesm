//! The Cast module end to end against fake Cast devices on this machine
//! (`fake/`): a Chromecast on TLS 1.2 with an RSA certificate that has
//! expired, a Google Nest Mini playing music from an app on TLS 1.3 with an
//! EC certificate, and a speaker group the Nest Mini leads, on a port of its
//! own. An mDNS responder answers for them. This test is the core.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod fake;

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::Duration;

use fake::{Fake, Instance, Responder, Session, State, Tls, answer};
use futures_util::{SinkExt, StreamExt};
use homesm_modkit::Args;
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{Incoming, RpcError, rpc};
use serde_json::{Value, json};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

const RSA: &[u8] = include_bytes!("certs/cast-rsa.der");
const RSA_KEY: &[u8] = include_bytes!("certs/cast-rsa.key.der");
const RSA_B: &[u8] = include_bytes!("certs/cast-rsa-b.der");
const RSA_B_KEY: &[u8] = include_bytes!("certs/cast-rsa-b.key.der");
const EC: &[u8] = include_bytes!("certs/cast-ec.der");
const EC_KEY: &[u8] = include_bytes!("certs/cast-ec.key.der");

const TV_ID: &str = "8d4d1e1b6b7a4f1d8b7d1a0bcd123456";
const MINI_ID: &str = "c0ffee00aa11bb22cc33dd44ee55ff66";
const GROUP_ID: &str = "5f0c9d2e3b1a4c7d9e8f0a1b2c3d4e5f";

// ---------------------------------------------------------------- the core

struct Core {
    ws: WebSocketStream<ClientStream>,
    next: u64,
    seen: Vec<(String, Value)>,
    unread: VecDeque<usize>,
    readings: Vec<Value>,
    from: usize,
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
                    readings: Vec::new(),
                    from: 0,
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
                    .extend(params["readings"].as_array().cloned().unwrap_or_default());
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
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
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
            let _ = tokio::time::timeout(Duration::from_secs(20), self.read()).await;
        }
    }

    /// Readings after this one are what the next waits look at.
    fn mark(&mut self) {
        self.from = self.readings.len();
    }

    /// The first reading since the mark of `device`'s `capability.value` that `pred` accepts.
    async fn reading(&mut self, device: &str, value: &str, pred: impl Fn(&Value) -> bool) -> Value {
        let (cap, value) = value.split_once('.').unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(r) = self.readings[self.from..].iter().find(|r| {
                r["device"] == device && r["capability"] == cap && r["value"] == value && pred(&r["data"])
            }) {
                return r.clone();
            }
            if tokio::time::Instant::now() > deadline {
                panic!(
                    "no reading {device} {cap}.{value} as expected; seen {:#?}",
                    &self.readings[self.from..]
                );
            }
            let _ = tokio::time::timeout(Duration::from_secs(20), self.read()).await;
        }
    }

    async fn step(&mut self, flow: &str, input: Value) -> Value {
        self.ok("setup.step", json!({"flow_id": flow, "input": input}))
            .await["step"]
            .clone()
    }

    async fn command(
        &mut self,
        op: &str,
        device: &str,
        cap: &str,
        command: &str,
        args: Value,
    ) -> Result<Value, RpcError> {
        self.call(
            "command",
            json!({
                "op": op, "device": device, "part": "main", "capability": cap, "command": command,
                "args": args, "deadline_ms": 5000, "cause": {"by": "person", "id": "p_owner"}
            }),
        )
        .await
    }

    async fn outcome(&mut self, op: &str) -> Value {
        self.wait("operation.updated", |p| p["op"] == op).await
    }

    /// Sends a command and waits for its outcome.
    async fn run(&mut self, op: &str, device: &str, cap: &str, command: &str, args: Value) -> Value {
        self.mark();
        self.command(op, device, cap, command, args).await.unwrap();
        self.outcome(op).await
    }

    /// Notifications of `method` not yet waited for are not looked at again.
    fn forget(&mut self, method: &str) {
        let seen = &self.seen;
        self.unread.retain(|&i| seen[i].0 != method);
    }

    async fn availability(&mut self, device: &str, state: &str) {
        self.wait("inventory.changed", |p| {
            p["updated"].as_array().is_some_and(|u| {
                u.iter()
                    .any(|d| d["device"] == device && d["availability"] == state)
            })
        })
        .await;
    }
}

fn dev(id: &str) -> String {
    format!("cast_{id}")
}

// ---------------------------------------------------------------- the home

fn track(title: &str, artist: &str, album: &str) -> Value {
    json!({"metadataType": 3, "title": title, "artist": artist, "albumName": album,
        "images": [{"url": format!("https://images.example.org/{}.jpg", title.replace(' ', "-"))}]})
}

fn music() -> Session {
    Session {
        id: 1,
        player: "PLAYING",
        // Pause, seek, volume, mute, next and previous.
        supported: 1 | 2 | 4 | 8 | 64 | 128,
        tracks: vec![
            track("Paper Boats", "The Small Rooms", "Harbour"),
            track("Lanterns", "The Small Rooms", "Harbour"),
        ],
        track: 0,
        content: "app:track:1".into(),
        idle_reason: None,
    }
}

fn answers(tv: u16, mini: u16, group: u16) -> Vec<Vec<u8>> {
    let tv_id = format!("id={TV_ID}");
    let mini_id = format!("id={MINI_ID}");
    let group_id = format!("id={GROUP_ID}");
    vec![
        answer(
            "Chromecast-8d4d",
            &[Instance {
                name: "Chromecast-8d4d1e1b6b7a4f1d8b7d1a0bcd123456",
                port: tv,
                txt: &[
                    &tv_id,
                    "md=Chromecast",
                    "fn=Living Room TV",
                    "ca=4101",
                    "st=0",
                    "ve=05",
                ],
            }],
        ),
        answer(
            "Google-Nest-Mini-c0ff",
            &[
                Instance {
                    name: "Google-Nest-Mini-c0ffee00aa11bb22cc33dd44ee55ff66",
                    port: mini,
                    txt: &[&mini_id, "md=Google Nest Mini", "fn=Kitchen speaker", "ca=199172"],
                },
                Instance {
                    name: "Google-Cast-Group-5f0c9d2e3b1a4c7d9e8f0a1b2c3d4e5f",
                    port: group,
                    txt: &[&group_id, "md=Google Cast Group", "fn=Downstairs", "ca=199204"],
                },
            ],
        ),
    ]
}

// ---------------------------------------------------------------- the module

fn start(dir: &Path, mdns: &Responder) -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "cast");
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest: [
            "--discovery-ms",
            "500",
            "--mdns-to",
            &mdns.addr.to_string(),
            "--mdns-port",
            &mdns.addr.port().to_string(),
            "--heartbeat-ms",
            "1000",
            "--search-every-ms",
            "200",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect(),
    };
    (endpoint, tokio::spawn(homesm_cast::run(args)))
}

async fn begin(endpoint: &str) -> (Core, Value) {
    let mut core = Core::connect(endpoint).await;
    let h = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert_eq!(h["module"]["id"], "cast");
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let values = core.ok("values.snapshot", json!({})).await;
    core.readings
        .extend(values["readings"].as_array().cloned().unwrap_or_default());
    core.ok("subscribe", json!({"from": values["cursor"]})).await;
    (core, inv)
}

fn temp() -> PathBuf {
    std::env::temp_dir().join(format!("homesm-cast-e2e-{}", homesm_base::ids::random(8)))
}

async fn until(what: &str, f: impl Fn() -> bool) {
    for _ in 0..200 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{what} did not happen");
}

fn text(v: &str) -> impl Fn(&Value) -> bool + '_ {
    move |d| d == v
}

#[tokio::test(flavor = "current_thread")]
async fn a_core_adds_a_chromecast_a_speaker_and_a_group_and_uses_them() {
    // ------------------------------------------------ the home's devices
    let tv_state = State::new(0.5);
    let mini_state = State::new(0.25);
    {
        let mut m = mini_state.lock().unwrap();
        m.run_app("CC32E753", "Music app", Some(music()));
    }
    let group_state = State::new(0.4);
    let tv = Fake::start(0, Tls::V12, RSA, RSA_KEY, tv_state.clone()).await;
    let mini = Fake::start(0, Tls::V13, EC, EC_KEY, mini_state.clone()).await;
    let group = Fake::start(0, Tls::V13, RSA_B, RSA_B_KEY, group_state.clone()).await;
    let responder = Responder::start(answers(tv.port, mini.port, group.port)).await;
    let (tvd, minid, groupd) = (dev(TV_ID), dev(MINI_ID), dev(GROUP_ID));

    let dir = temp();
    let (endpoint, module) = start(&dir, &responder);
    let (mut core, inv) = begin(&endpoint).await;
    assert_eq!(inv["devices"], json!([]));

    // ------------------------------------------------ adding them
    let s = core.ok("setup.start", json!({"flow": "add"})).await;
    assert_eq!(s["step"]["kind"], "progress");
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    let up = core.wait("setup.updated", |p| p["flow_id"] == flow).await;
    let choices = up["step"]["choices"].as_array().unwrap().clone();
    let ids: Vec<&str> = choices.iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(ids.len(), 5, "{choices:#?}");
    assert!(ids.contains(&tvd.as_str()) && ids.contains(&minid.as_str()) && ids.contains(&groupd.as_str()));
    assert_eq!(&ids[3..], ["all", "address"]);
    let of = |id: &str| choices.iter().find(|c| c["id"] == id).unwrap().clone();
    assert_eq!(of(&tvd)["title"], "Living Room TV");
    assert_eq!(of(&tvd)["text"], "Chromecast, 127.0.0.1");
    assert_eq!(of(&groupd)["title"], "Downstairs");
    assert_eq!(of(&groupd)["text"], "Speaker group, 127.0.0.1");
    let done = core.step(&flow, json!({"choice": "all"})).await;
    assert_eq!(done["kind"], "done");
    assert_eq!(done["title"], "Added 3 devices");

    let mut added = Vec::new();
    while added.len() < 3 {
        let p = core.wait("inventory.changed", |p| p["added"].is_array()).await;
        added.extend(p["added"].as_array().unwrap().clone());
    }
    let device = |id: &str| added.iter().find(|d| d["device"] == id).unwrap().clone();
    let d = device(&tvd);
    assert_eq!(d["kind"], "media_player");
    assert_eq!(d["maker"], "Google");
    assert_eq!(d["model"], "Chromecast");
    assert_eq!(
        d["identifiers"][0],
        json!({"scheme": "vendor", "value": format!("cast:{TV_ID}")})
    );
    assert_eq!(d["parts"][0]["label"], "Living Room TV");
    let caps: Vec<&str> = d["parts"][0]["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["capability"].as_str().unwrap())
        .collect();
    assert_eq!(caps, ["onoff", "media_playback", "volume"]);
    assert_eq!(d["parts"][0]["capabilities"][1]["features"], json!(["play_url"]));
    assert_eq!(device(&minid)["kind"], "speaker");
    assert_eq!(
        device(&minid)["parts"][0]["capabilities"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(device(&groupd)["kind"], "speaker");
    assert_eq!(device(&groupd)["model"], "Google Cast Group");

    // ------------------------------------------------ what they report
    core.reading(&tvd, "onoff.on", |d| d == false).await;
    core.reading(&tvd, "media_playback.state", text("off")).await;
    core.reading(&tvd, "volume.volume", |d| d == 50.0).await;
    core.reading(&tvd, "volume.muted", |d| d == false).await;
    core.reading(&minid, "media_playback.state", text("playing"))
        .await;
    core.reading(&minid, "media_playback.title", text("Paper Boats"))
        .await;
    core.reading(&minid, "media_playback.artist", text("The Small Rooms"))
        .await;
    core.reading(&minid, "media_playback.album", text("Harbour"))
        .await;
    core.reading(
        &minid,
        "media_playback.art",
        text("https://images.example.org/Paper-Boats.jpg"),
    )
    .await;
    core.reading(&minid, "volume.volume", |d| d == 25.0).await;
    core.reading(&groupd, "media_playback.state", text("off")).await;
    core.reading(&groupd, "volume.volume", |d| d == 40.0).await;
    {
        let t = tv.st();
        let first = &t.log[0];
        assert!(first.complete, "the required fields are written");
        assert_eq!(
            (first.destination.as_str(), first.namespace.as_str()),
            ("receiver-0", fake::NS_CONNECTION)
        );
        assert_eq!(first.payload["type"], "CONNECT");
        assert_eq!(t.sent(fake::NS_RECEIVER), ["GET_STATUS"]);
        let m = mini.st();
        let transport = m.app.as_ref().unwrap().transport.clone();
        assert!(
            m.log
                .iter()
                .any(|x| x.destination == transport && x.payload["type"] == "CONNECT")
        );
        assert_eq!(m.sent(fake::NS_MEDIA), ["GET_STATUS"]);
    }
    until("the module answers the device's PING", || {
        tv_state.lock().unwrap().pongs >= 1
    })
    .await;

    // ------------------------------------------------ the volume
    let o = core
        .run("v1", &tvd, "volume", "set_volume", json!({"volume": 30}))
        .await;
    assert_eq!(o["state"], "confirmed", "{o}");
    assert_eq!(o["evidence"], "The device reported volume 30 %.");
    let r = core.reading(&tvd, "volume.volume", |d| d == 30.0).await;
    assert_eq!(r["cause"]["id"], "p_owner");
    assert!((tv.st().level - 0.3).abs() < 1e-9);
    let o = core
        .run("m1", &tvd, "volume", "mute", json!({"muted": true}))
        .await;
    assert_eq!(o["state"], "confirmed");
    assert_eq!(
        core.reading(&tvd, "volume.muted", |d| d == true).await["cause"]["by"],
        "person"
    );

    // ------------------------------------------------ what the speaker plays
    let o = core.run("p1", &minid, "media_playback", "pause", json!({})).await;
    assert_eq!(o["state"], "confirmed", "{o}");
    assert_eq!(o["evidence"], "The app reported paused.");
    let r = core.reading(&minid, "media_playback.state", text("paused")).await;
    assert_eq!(r["cause"]["id"], "p_owner");
    assert_eq!(mini.st().session.as_ref().unwrap().player, "PAUSED");
    let o = core.run("p2", &minid, "media_playback", "play", json!({})).await;
    assert_eq!(o["state"], "confirmed");
    core.reading(&minid, "media_playback.state", text("playing"))
        .await;
    let o = core.run("n1", &minid, "media_playback", "next", json!({})).await;
    assert_eq!(o["state"], "confirmed", "{o}");
    core.reading(&minid, "media_playback.title", text("Lanterns"))
        .await;
    assert_eq!(mini.st().last("QUEUE_UPDATE").unwrap().payload["jump"], 1);
    // The title stays when a status leaves the media out.
    let o = core.run("p3", &minid, "media_playback", "pause", json!({})).await;
    assert_eq!(o["state"], "confirmed");
    assert!(
        !core.readings[core.from..]
            .iter()
            .any(|r| r["device"] == minid.as_str() && r["value"] == "title"),
        "no title change: {:#?}",
        &core.readings[core.from..]
    );
    let o = core.run("n2", &minid, "media_playback", "next", json!({})).await;
    assert_eq!(o["state"], "failed", "the last track has no next one: {o}");
    // Nothing plays on the TV: nothing to go back to.
    let o = core
        .run("b1", &tvd, "media_playback", "previous", json!({}))
        .await;
    assert_eq!(o["state"], "failed");
    assert!(o["error"].as_str().unwrap().contains("Nothing is loaded"), "{o}");

    // ------------------------------------------------ playing an address
    let url = "http://127.0.0.1:9/sounds/door.mp3";
    let o = core
        .run("u1", &tvd, "media_playback", "play_url", json!({"url": url}))
        .await;
    assert_eq!(o["state"], "confirmed", "{o}");
    assert_eq!(o["evidence"], "The device reported that it plays the address.");
    core.reading(&tvd, "onoff.on", |d| d == true).await;
    core.reading(&tvd, "media_playback.state", text("playing")).await;
    core.reading(&tvd, "media_playback.title", text("door.mp3")).await;
    {
        let t = tv.st();
        assert_eq!(t.last("LAUNCH").unwrap().payload["appId"], fake::DEFAULT_RECEIVER);
        let load = t.last("LOAD").unwrap();
        assert_eq!(load.payload["media"]["contentId"], url);
        assert_eq!(load.payload["media"]["contentType"], "audio/mpeg");
        assert_eq!(load.payload["autoplay"], true);
        assert_eq!(&load.destination, &t.app.as_ref().unwrap().transport);
    }
    let o = core.run("p4", &tvd, "media_playback", "pause", json!({})).await;
    assert_eq!(o["state"], "confirmed");
    core.reading(&tvd, "media_playback.state", text("paused")).await;
    let o = core.run("n3", &tvd, "media_playback", "next", json!({})).await;
    assert_eq!(o["state"], "failed");
    assert_eq!(o["error"], "Default Media Receiver cannot skip to the next item.");
    // The receiver runs already: the address is loaded at once, and refused.
    let launches = tv.st().sent(fake::NS_RECEIVER).len();
    let o = core
        .run(
            "u2",
            &tvd,
            "media_playback",
            "play_url",
            json!({"url": "http://127.0.0.1:9/broken.mp3"}),
        )
        .await;
    assert_eq!(o["state"], "failed");
    assert_eq!(o["error"], "The device could not play the address.");
    assert_eq!(
        tv.st().sent(fake::NS_RECEIVER).len(),
        launches,
        "no second launch"
    );

    // ------------------------------------------------ stopping the app, starting the receiver
    let o = core.run("off1", &tvd, "onoff", "turn_off", json!({})).await;
    assert_eq!(o["state"], "confirmed", "{o}");
    assert_eq!(o["evidence"], "The device reported that nothing is cast.");
    core.reading(&tvd, "onoff.on", |d| d == false).await;
    core.reading(&tvd, "media_playback.state", text("off")).await;
    core.reading(&tvd, "media_playback.title", |d| d.is_null()).await;
    assert!(tv.st().app.is_none());
    let o = core.run("off2", &tvd, "onoff", "turn_off", json!({})).await;
    assert_eq!(
        (o["state"].as_str(), o["evidence"].as_str()),
        (Some("confirmed"), Some("Nothing was cast."))
    );
    let o = core.run("on1", &tvd, "onoff", "toggle", json!({})).await;
    assert_eq!(o["state"], "confirmed", "{o}");
    assert_eq!(
        o["evidence"],
        "The device reported that it runs Default Media Receiver."
    );
    core.reading(&tvd, "onoff.on", |d| d == true).await;
    core.reading(&tvd, "media_playback.state", text("stopped")).await;
    let o = core.run("s1", &minid, "media_playback", "stop", json!({})).await;
    assert_eq!(o["state"], "confirmed");
    core.reading(&minid, "media_playback.state", text("off")).await;
    assert!(mini.st().app.is_none());

    // ------------------------------------------------ refused at once, nothing sent
    let sent = tv.st().log.len();
    let e = core
        .command("x1", "cast_nothing", "volume", "mute", json!({"muted": true}))
        .await;
    assert_eq!(e.unwrap_err().code, 1001);
    let e = core.command("x2", &minid, "onoff", "turn_on", json!({})).await;
    assert_eq!(e.unwrap_err().code, 1002);
    let e = core
        .command("x3", &tvd, "volume", "set_volume", json!({"volume": 150}))
        .await;
    assert_eq!(e.unwrap_err().code, 1003);
    let e = core
        .command(
            "x4",
            &tvd,
            "media_playback",
            "play_url",
            json!({"url": "ftp://x/y.mp3"}),
        )
        .await;
    assert_eq!(e.unwrap_err().code, 1003);
    let e = core
        .call(
            "command",
            json!({"op": "x5", "device": tvd, "part": "main", "capability": "media_playback",
                "command": "play", "args": {}, "deadline_ms": 0, "cause": {"by": "person", "id": "p_owner"}}),
        )
        .await;
    assert_eq!(e.unwrap_err().code, 1005);
    {
        let t = tv.st();
        let others: Vec<_> = t.log[sent..]
            .iter()
            .filter(|m| m.namespace != fake::NS_HEARTBEAT)
            .collect();
        assert!(others.is_empty(), "only heartbeats: {others:#?}");
    }

    // ------------------------------------------------ a fixed volume
    {
        let mut g = group.st();
        g.fixed = true;
        g.push_receiver();
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let o = core
        .run("g1", &groupd, "volume", "set_volume", json!({"volume": 10}))
        .await;
    assert_eq!(o["state"], "failed");
    assert!(o["error"].as_str().unwrap().contains("fixed"), "{o}");

    // ------------------------------------------------ changes made elsewhere are pushed
    core.mark();
    {
        let mut m = mini.st();
        m.level = 0.6;
        m.push_receiver();
    }
    let r = core.reading(&minid, "volume.volume", |d| d == 60.0).await;
    assert!(r.get("cause").is_none());
    {
        let mut m = mini.st();
        m.run_app("CC32E753", "Music app", Some(music()));
        m.push_receiver();
    }
    core.reading(&minid, "media_playback.state", text("playing"))
        .await;
    core.reading(&minid, "media_playback.title", text("Paper Boats"))
        .await;
    {
        let mut m = mini.st();
        m.session.as_mut().unwrap().player = "PAUSED";
        m.push_media(false);
    }
    core.reading(&minid, "media_playback.state", text("paused")).await;

    // ------------------------------------------------ the heartbeat
    let before = tv.st().pings;
    until("the module pings every second", || {
        tv_state.lock().unwrap().pings >= before + 2
    })
    .await;
    core.forget("inventory.changed");
    mini.st().silent = true;
    core.availability(&minid, "offline").await;
    let r = core.reading(&minid, "volume.volume", Value::is_null).await;
    assert_eq!(r["quality"], "unavailable");
    core.mark();
    mini.st().silent = false;
    core.availability(&minid, "online").await;
    core.reading(&minid, "media_playback.state", text("paused")).await;

    // ------------------------------------------------ the TV restarts with a new certificate
    let accepted = tv.st().accepted;
    let port = tv.port;
    core.forget("inventory.changed");
    drop(tv);
    core.availability(&tvd, "offline").await;
    let tv = Fake::start(port, Tls::V13, RSA_B, RSA_B_KEY, tv_state.clone()).await;
    core.availability(&tvd, "online").await;
    assert_eq!(tv.st().accepted, accepted + 1);

    // ------------------------------------------------ the group moves to another port
    core.forget("inventory.changed");
    drop(group);
    core.availability(&groupd, "offline").await;
    let group = Fake::start(0, Tls::V13, RSA_B, RSA_B_KEY, group_state.clone()).await;
    *responder.answers.lock().unwrap() = answers(tv.port, mini.port, group.port);
    core.availability(&groupd, "online").await;
    let stored = std::fs::read_to_string(dir.join("data/devices.json")).unwrap();
    assert!(stored.contains(&format!("\"port\": {}", group.port)), "{stored}");

    // ------------------------------------------------ adding by address
    let s = core.ok("setup.start", json!({"flow": "add"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    core.wait("setup.updated", |p| p["flow_id"] == flow).await;
    let step = core.step(&flow, json!({"choice": "address"})).await;
    assert_eq!(step["kind"], "form");
    let step = core.step(&flow, json!({"address": "127.0.0.1"})).await;
    assert_eq!(step["kind"], "progress");
    let up = core.wait("setup.updated", |p| p["flow_id"] == flow).await;
    let texts: Vec<String> = up["step"]["choices"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["text"].as_str().map(str::to_owned))
        .collect();
    assert!(
        texts.iter().filter(|t| t.ends_with("already added")).count() == 3,
        "{texts:?}"
    );
    let done = core.step(&flow, json!({"choice": tvd})).await;
    assert_eq!(done["title"], "Living Room TV is already here");

    // ------------------------------------------------ backup, removal
    let b = core
        .ok("backup", json!({"folder": dir.join("backup").to_string_lossy()}))
        .await;
    assert_eq!(b["files"][0]["path"], "devices.json");
    core.ok("device.remove", json!({"device": minid})).await;
    core.wait("inventory.changed", |p| p["removed"] == json!([minid]))
        .await;
    until("the speaker's connection is closed", || {
        mini_state
            .lock()
            .unwrap()
            .log
            .iter()
            .any(|m| m.destination == "receiver-0" && m.payload["type"] == "CLOSE")
    })
    .await;

    // ------------------------------------------------ a restart
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let (endpoint, module) = start(&dir, &responder);
    let (mut core, inv) = begin(&endpoint).await;
    let ids: Vec<&str> = inv["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["device"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), 2, "{ids:?}");
    assert!(ids.contains(&groupd.as_str()) && ids.contains(&tvd.as_str()));
    // From the snapshot or pushed after it, whichever came first.
    core.reading(&groupd, "volume.volume", |d| d == 40.0).await;
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    drop((tv, mini, group));
    let _ = std::fs::remove_dir_all(dir);
}
