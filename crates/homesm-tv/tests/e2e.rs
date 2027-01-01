//! The TV module end to end, against fake TVs on this machine
//! (`fake/mod.rs`): found with SSDP or by address, paired with the TV's
//! prompt or code, its pushed values read, commands confirmed by what the
//! TV pushes next, Wake-on-LAN, and a restart from the module's files. This
//! test is the core.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
// The WebSocket handshake's callback answers with tungstenite's own large error.
#![allow(clippy::result_large_err)]

mod fake;

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::Duration;

use fake::lock;
use futures_util::{SinkExt, StreamExt};
use homesm_modkit::Args;
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{Incoming, RpcError, rpc};
use homesm_tv::identity::{self, Identity};
use serde_json::{Value, json};
use tokio::net::UdpSocket;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

struct Core {
    ws: WebSocketStream<ClientStream>,
    next: u64,
    seen: Vec<(String, Value)>,
    unread: VecDeque<usize>,
    /// Every reading so far (the snapshot's too), and whether a test took it.
    readings: Vec<(Value, bool)>,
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
                for r in params["readings"].as_array().into_iter().flatten() {
                    self.readings.push((r.clone(), false));
                }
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

    /// The first reading not taken yet of a value, with the data `pred` takes.
    async fn reading(
        &mut self,
        device: &str,
        cap: &str,
        value: &str,
        pred: impl Fn(&Value) -> bool,
    ) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            if let Some((r, used)) = self.readings.iter_mut().find(|(r, used)| {
                !*used
                    && r["device"] == device
                    && r["capability"] == cap
                    && r["value"] == value
                    && pred(&r["data"])
            }) {
                *used = true;
                return r.clone();
            }
            if tokio::time::Instant::now() > deadline {
                let all: Vec<&Value> = self.readings.iter().map(|(r, _)| r).collect();
                panic!("no reading of {cap}.{value} as expected; seen {all:#?}");
            }
            let _ = tokio::time::timeout(Duration::from_secs(20), self.read()).await;
        }
    }

    async fn step(&mut self, flow: &str, input: Value) -> Value {
        self.ok("setup.step", json!({"flow_id": flow, "input": input}))
            .await["step"]
            .clone()
    }

    async fn updated(&mut self, flow: &str) -> Value {
        self.wait("setup.updated", |p| p["flow_id"] == flow).await["step"].clone()
    }

    async fn op(&mut self, op: &str) -> Value {
        self.wait("operation.updated", |p| p["op"] == op).await
    }
}

fn command(op: &str, device: &str, cap: &str, cmd: &str, args: Value) -> Value {
    json!({
        "op": op, "device": device, "part": "main", "capability": cap, "command": cmd,
        "args": args, "deadline_ms": 10000, "cause": {"by": "person", "id": "p_owner"}
    })
}

struct Setup {
    ssdp: u16,
    /// Where announcements are heard; 0 hears none.
    hear: u16,
    wol: u16,
    lg: Option<(u16, u16)>,
    samsung: Option<(u16, u16)>,
    android: Option<(u16, u16)>,
}

fn start(dir: &Path, s: &Setup) -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "tv");
    let mut rest = vec![
        "--discovery-ms".to_owned(),
        "600".into(),
        "--ssdp-to".into(),
        format!("127.0.0.1:{}", s.ssdp),
        "--ssdp-port".into(),
        s.hear.to_string(),
        "--wol-to".into(),
        format!("127.0.0.1:{}", s.wol),
        "--samsung-read-ms".into(),
        "300".into(),
    ];
    for (name, ports) in [
        ("--webos-ports", s.lg),
        ("--samsung-ports", s.samsung),
        ("--android-ports", s.android),
    ] {
        if let Some((a, b)) = ports {
            rest.push(name.into());
            rest.push(format!("{a},{b}"));
        }
    }
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest,
    };
    (endpoint, tokio::spawn(homesm_tv::run(args)))
}

async fn begin(endpoint: &str) -> (Core, Value) {
    let mut core = Core::connect(endpoint).await;
    let h = core
        .ok(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await;
    assert_eq!(h["module"]["id"], "tv");
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let values = core.ok("values.snapshot", json!({})).await;
    for r in values["readings"].as_array().into_iter().flatten() {
        core.readings.push((r.clone(), false));
    }
    core.ok("subscribe", json!({"from": values["cursor"]})).await;
    (core, inv)
}

fn temp() -> PathBuf {
    std::env::temp_dir().join(format!("homesm-tv-e2e-{}", homesm_base::ids::random(8)))
}

fn tv_identity(name: &str) -> Identity {
    identity::generate(name).unwrap()
}

async fn stop(mut core: Core, module: tokio::task::JoinHandle<std::io::Result<()>>) {
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
}

/// A magic packet for `mac` arrives at `wol`.
async fn woken(wol: &UdpSocket, mac: &str) {
    let want: Vec<u8> = mac
        .split(':')
        .map(|h| u8::from_str_radix(h, 16).unwrap())
        .collect();
    let mut buf = [0u8; 256];
    loop {
        let (n, _) = tokio::time::timeout(Duration::from_secs(10), wol.recv_from(&mut buf))
            .await
            .expect("a magic packet")
            .unwrap();
        if n == 102 && buf[..6] == [0xff; 6] && buf[6..12] == want[..] && buf[96..102] == want[..] {
            return;
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn an_lg_tv_is_found_paired_controlled_and_woken() {
    let id = tv_identity("LG webOS TV");
    let lg = fake::Lg::start(&id).await;
    let sam = fake::Samsung::start(&id).await;
    let ssdp = fake::ssdp(lg.desc_port, sam.rest_port).await;
    let wol = UdpSocket::bind(("127.0.0.1", 0)).await.unwrap();
    let hear = UdpSocket::bind(("127.0.0.1", 0)).await.unwrap();
    let hear_port = hear.local_addr().unwrap().port();
    drop(hear);
    let setup = Setup {
        ssdp,
        hear: hear_port,
        wol: wol.local_addr().unwrap().port(),
        lg: Some((lg.plain_port, lg.tls_port)),
        samsung: Some((sam.rest_port, sam.tls_port)),
        android: None,
    };
    let dir = temp();
    let (endpoint, module) = start(&dir, &setup);
    let (mut core, inv) = begin(&endpoint).await;
    assert_eq!(inv["devices"].as_array().map(Vec::len), Some(0));
    // Announcements are heard where this machine lets a socket join the
    // SSDP group; elsewhere the module says so, and that part is left out.
    let health = core.ok("health", json!({})).await;
    let hearing = health["state"] == "ok";
    assert!(
        hearing || health["detail"].as_str().unwrap().contains("announcements"),
        "{health}"
    );

    // Found by SSDP: the LG TV with its description's name, the Samsung TV
    // with its device information's.
    let s = core.ok("setup.start", json!({"flow": "add"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    assert_eq!(s["step"]["kind"], "progress");
    let pick = core.updated(&flow).await;
    let choices = pick["choices"].as_array().unwrap();
    assert_eq!(choices.len(), 3, "{pick}");
    let lg_choice = choices.iter().find(|c| c["title"] == "Living room TV").unwrap();
    assert!(
        lg_choice["text"]
            .as_str()
            .unwrap()
            .contains("LG TV, OLED55C9PLA, 127.0.0.2")
    );
    assert!(
        choices.iter().any(|c| c["title"] == "Samsung Q80 Series (55)"),
        "{pick}"
    );

    // Pairing: the TV shows its prompt, the person accepts.
    let step = core.step(&flow, json!({"choice": lg_choice["id"]})).await;
    assert_eq!(step["title"], "Accept on the TV");
    let done = core.updated(&flow).await;
    assert_eq!(done["kind"], "done", "{done}");
    assert_eq!(done["title"], "Added Living room TV");
    assert_eq!(lock(&lg.state).prompts, 1);
    let added = core.wait("inventory.changed", |p| p.get("added").is_some()).await;
    let dev = added["added"][0].clone();
    let tv = dev["device"].as_str().unwrap().to_owned();
    assert_eq!(tv, "lg_a8237f123456");
    assert_eq!(dev["kind"], "tv");
    assert_eq!(dev["suggested_name"], "Living room TV");
    assert_eq!(dev["maker"], "LG Electronics");
    assert_eq!(dev["model"], "OLED55C9PLA");
    assert_eq!(dev["versions"]["software"], "webOSTV 4.5 (05.30.25)");

    // What it pushes: on, its volume, the app and the input in front.
    core.reading(&tv, "onoff", "on", |d| *d == json!(true)).await;
    core.reading(&tv, "volume", "volume", |d| *d == json!(12.0)).await;
    core.reading(&tv, "tv_remote", "input", |d| *d == "TV").await;
    let updated = core
        .wait("inventory.changed", |p| {
            p["updated"][0]["parts"][0]["capabilities"][3]["limits"]["input"]["options"]
                .as_array()
                .is_some_and(|o| o.len() == 3)
        })
        .await;
    let remote = &updated["updated"][0]["parts"][0]["capabilities"][3];
    assert_eq!(remote["capability"], "tv_remote");
    assert_eq!(remote["features"], json!(["apps", "inputs"]));
    assert_eq!(
        remote["limits"]["app"]["options"],
        json!(["Live TV", "Netflix", "YouTube"])
    );
    assert_eq!(
        remote["limits"]["input"]["options"],
        json!(["TV", "HDMI 1", "PlayStation"])
    );
    let keys = remote["limits"]["key"]["options"].as_array().unwrap();
    assert!(keys.contains(&json!("ok")) && !keys.contains(&json!("next")));
    core.reading(&tv, "tv_remote", "app", |d| *d == "Live TV").await;

    // Commands, confirmed by what the TV pushes after.
    core.ok(
        "command",
        command("v1", &tv, "volume", "set_volume", json!({"volume": 30})),
    )
    .await;
    let op = core.op("v1").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    let r = core.reading(&tv, "volume", "volume", |d| *d == json!(30.0)).await;
    assert_eq!(r["cause"]["id"], "p_owner");
    core.ok(
        "command",
        command("m1", &tv, "volume", "mute", json!({"muted": true})),
    )
    .await;
    assert_eq!(core.op("m1").await["state"], "confirmed");
    core.ok(
        "command",
        command("k1", &tv, "tv_remote", "press", json!({"key": "ok"})),
    )
    .await;
    let op = core.op("k1").await;
    assert_eq!(op["state"], "sent", "a key has no answer: {op}");
    core.ok(
        "command",
        command("k2", &tv, "tv_remote", "press", json!({"key": "digit_7"})),
    )
    .await;
    core.op("k2").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(lock(&lg.state).buttons, ["ENTER", "7"]);
    core.ok(
        "command",
        command("a1", &tv, "tv_remote", "launch", json!({"app": "Netflix"})),
    )
    .await;
    assert_eq!(core.op("a1").await["state"], "confirmed");
    let r = core.reading(&tv, "tv_remote", "app", |d| *d == "Netflix").await;
    assert_eq!(r["cause"]["id"], "p_owner");
    core.reading(&tv, "tv_remote", "input", Value::is_null).await;
    core.ok("command", command("p1", &tv, "media_playback", "play", json!({})))
        .await;
    assert_eq!(core.op("p1").await["state"], "confirmed");
    core.reading(&tv, "media_playback", "state", |d| *d == "playing")
        .await;
    core.ok(
        "command",
        command(
            "i1",
            &tv,
            "tv_remote",
            "choose_input",
            json!({"input": "PlayStation"}),
        ),
    )
    .await;
    assert_eq!(core.op("i1").await["state"], "confirmed");
    core.reading(&tv, "tv_remote", "input", |d| *d == "PlayStation")
        .await;
    assert!(lock(&lg.state).requests.contains(&"tv/switchInput".to_owned()));

    // Refused at once: keys and apps it does not have, commands it does not have.
    let code = |e: RpcError| e.code;
    let e = core
        .call(
            "command",
            command("x1", &tv, "tv_remote", "press", json!({"key": "next"})),
        )
        .await
        .unwrap_err();
    assert_eq!(code(e), 1003);
    let e = core
        .call(
            "command",
            command("x2", &tv, "tv_remote", "launch", json!({"app": "Kodi"})),
        )
        .await
        .unwrap_err();
    assert_eq!(code(e), 1003);
    let e = core
        .call("command", command("x3", &tv, "media_playback", "next", json!({})))
        .await
        .unwrap_err();
    assert_eq!(code(e), 1002);
    let e = core
        .call(
            "command",
            command("x4", "lg_nothing", "onoff", "turn_on", json!({})),
        )
        .await
        .unwrap_err();
    assert_eq!(code(e), 1001);
    let mut late = command("x5", &tv, "onoff", "turn_off", json!({}));
    late["deadline_ms"] = json!(0);
    assert_eq!(code(core.call("command", late).await.unwrap_err()), 1005);

    // Off: it says so and leaves the network; it stays to be woken.
    core.ok("command", command("off", &tv, "onoff", "turn_off", json!({})))
        .await;
    let op = core.op("off").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    core.reading(&tv, "onoff", "on", |d| *d == json!(false)).await;
    let r = core.reading(&tv, "volume", "volume", Value::is_null).await;
    assert_eq!(r["quality"], "unavailable");
    let e = core
        .call(
            "command",
            command("x6", &tv, "tv_remote", "press", json!({"key": "ok"})),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1006, "a TV that is off takes no keys");

    // On by its own remote: it announces itself and is connected at once,
    // before its next try (5 s after it was lost); then off again.
    if hearing {
        lock(&lg.state).on = true;
        let s = UdpSocket::bind(("127.0.0.1", 0)).await.unwrap();
        let alive = format!(
            "NOTIFY * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nCACHE-CONTROL: max-age=1800\r\n\
             LOCATION: http://{}:{}/desc.xml\r\nNT: urn:lge-com:service:webos-second-screen:1\r\n\
             NTS: ssdp:alive\r\nUSN: uuid:lg-tv-1::urn:lge-com:service:webos-second-screen:1\r\n\r\n",
            fake::LG_HOST,
            lg.desc_port
        );
        let t0 = tokio::time::Instant::now();
        s.send_to(alive.as_bytes(), ("127.0.0.1", hear_port))
            .await
            .unwrap();
        core.reading(&tv, "onoff", "on", |d| *d == json!(true)).await;
        assert!(t0.elapsed() < Duration::from_secs(3), "{:?}", t0.elapsed());
        core.ok("command", command("off2", &tv, "onoff", "turn_off", json!({})))
            .await;
        assert_eq!(core.op("off2").await["state"], "confirmed");
        core.reading(&tv, "onoff", "on", |d| *d == json!(false)).await;
    }

    // On again: a magic packet, and the TV that comes back reports on.
    core.ok("command", command("on", &tv, "onoff", "turn_on", json!({})))
        .await;
    woken(&wol, fake::LG_MAC).await;
    lock(&lg.state).on = true;
    let op = core.op("on").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    core.reading(&tv, "onoff", "on", |d| *d == json!(true)).await;
    assert_eq!(lock(&lg.state).prompts, 1, "the kept key needs no prompt");

    // Backup, then a restart from the files: no name kept, the key secret.
    let b = dir.join("backup");
    std::fs::create_dir_all(&b).unwrap();
    core.ok("backup", json!({"folder": b})).await;
    assert!(b.join("tvs.json").exists() && b.join("secrets.json").exists());
    stop(core, module).await;
    let tvs = std::fs::read_to_string(dir.join("data").join("tvs.json")).unwrap();
    assert!(!tvs.contains("LGKEY") && !tvs.contains("Living room"), "{tvs}");
    let secrets = std::fs::read_to_string(dir.join("data").join("secrets.json")).unwrap();
    assert!(secrets.contains("LGKEY-1"));
    let (endpoint, module) = start(&dir, &setup);
    let (mut core, inv) = begin(&endpoint).await;
    let d = &inv["devices"][0];
    assert_eq!(d["device"], tv.as_str());
    assert!(d.get("suggested_name").is_none(), "{d}");
    core.reading(&tv, "onoff", "on", |d| *d == json!(true)).await;
    assert_eq!(lock(&lg.state).prompts, 1);
    stop(core, module).await;

    // A TV that has forgotten the key asks again: the module stops and says
    // to add it again, rather than prompting at every connection.
    lock(&lg.state).keys.clear();
    let (endpoint, module) = start(&dir, &setup);
    let (mut core, _) = begin(&endpoint).await;
    let h = core
        .wait("health.changed", |h| {
            h["detail"]
                .as_str()
                .is_some_and(|d| d.contains("must be added again"))
        })
        .await;
    assert!(
        h["detail"].as_str().unwrap().contains("must be added again"),
        "{h}"
    );
    assert_eq!(lock(&lg.state).prompts, 2);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(lock(&lg.state).prompts, 2, "no prompt again");
    // Nor after a restart: the refusal is kept.
    stop(core, module).await;
    let (endpoint, module) = start(&dir, &setup);
    let (mut core, _) = begin(&endpoint).await;
    let h = core.ok("health", json!({})).await;
    assert_eq!(h["state"], "degraded", "{h}");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(lock(&lg.state).prompts, 2, "no prompt after a restart");

    // Removal.
    core.ok("device.remove", json!({"device": tv})).await;
    let gone = core
        .wait("inventory.changed", |p| p.get("removed").is_some())
        .await;
    assert_eq!(gone["removed"][0], tv.as_str());
    stop(core, module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn a_samsung_tv_is_added_by_address() {
    let id = tv_identity("Samsung TV");
    let sam = fake::Samsung::start(&id).await;
    let wol = UdpSocket::bind(("127.0.0.1", 0)).await.unwrap();
    let setup = Setup {
        ssdp: fake::free_port("127.0.0.1").await,
        hear: 0,
        wol: wol.local_addr().unwrap().port(),
        lg: Some((
            fake::free_port("127.0.0.3").await,
            fake::free_port("127.0.0.3").await,
        )),
        samsung: Some((sam.rest_port, sam.tls_port)),
        android: Some((
            fake::free_port("127.0.0.3").await,
            fake::free_port("127.0.0.3").await,
        )),
    };
    let dir = temp();
    let (endpoint, module) = start(&dir, &setup);
    let (mut core, _) = begin(&endpoint).await;
    let s = core.ok("setup.start", json!({"flow": "add"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    let pick = core.updated(&flow).await;
    assert_eq!(pick["choices"].as_array().map(Vec::len), Some(1), "{pick}");
    let form = core.step(&flow, json!({"choice": "address"})).await;
    assert_eq!(form["kind"], "form");
    let step = core.step(&flow, json!({"address": fake::SAMSUNG_HOST})).await;
    assert_eq!(step["kind"], "progress");
    let allow = core.updated(&flow).await;
    assert_eq!(allow["title"], "Allow on the TV", "{allow}");
    let done = core.updated(&flow).await;
    assert_eq!(done["kind"], "done", "{done}");
    assert_eq!(lock(&sam.state).prompts, 1);
    assert_eq!(lock(&sam.state).names[0], "SG9tZVNN", "the name, in base64");
    let added = core.wait("inventory.changed", |p| p.get("added").is_some()).await;
    let dev = &added["added"][0];
    let tv = dev["device"].as_str().unwrap().to_owned();
    assert_eq!(tv, "samsung_641cb0123456");
    assert_eq!(dev["suggested_name"], "Samsung Q80 Series (55)");
    assert_eq!(dev["model"], "QE55Q80TATXZG");
    let caps: Vec<&str> = dev["parts"][0]["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["capability"].as_str().unwrap())
        .collect();
    assert_eq!(
        caps,
        ["onoff", "tv_remote"],
        "no volume value on Samsung's remote"
    );
    core.reading(&tv, "onoff", "on", |d| *d == json!(true)).await;
    core.wait("inventory.changed", |p| {
        p["updated"][0]["parts"][0]["capabilities"][1]["limits"]["app"]["options"]
            == json!(["Netflix", "YouTube"])
    })
    .await;

    core.ok(
        "command",
        command("k1", &tv, "tv_remote", "press", json!({"key": "volume_up"})),
    )
    .await;
    assert_eq!(core.op("k1").await["state"], "sent");
    core.ok(
        "command",
        command("a1", &tv, "tv_remote", "launch", json!({"app": "Netflix"})),
    )
    .await;
    let op = core.op("a1").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(lock(&sam.state).launched, ["3201907018807"]);
    // Off: the power key, and the device information that says standby.
    core.ok("command", command("off", &tv, "onoff", "turn_off", json!({})))
        .await;
    let op = core.op("off").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    core.reading(&tv, "onoff", "on", |d| *d == json!(false)).await;
    assert_eq!(lock(&sam.state).keys, ["KEY_VOLUP", "KEY_POWER"]);
    // On: a magic packet and the power key; the TV reports on.
    core.ok("command", command("on", &tv, "onoff", "turn_on", json!({})))
        .await;
    woken(&wol, fake::SAMSUNG_MAC).await;
    let op = core.op("on").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    stop(core, module).await;

    // Again from the files: the token, no prompt.
    let (endpoint, module) = start(&dir, &setup);
    let (mut core, _) = begin(&endpoint).await;
    core.reading(&tv, "onoff", "on", |d| *d == json!(true)).await;
    assert_eq!(lock(&sam.state).prompts, 1);
    stop(core, module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn an_android_tv_is_paired_with_its_code() {
    let id = tv_identity("atvremote/sabrina/sabrina/Chromecast/F4:F5:D8:B2:A9:13");
    let atv = fake::Android::start(&id).await;
    let wol = UdpSocket::bind(("127.0.0.1", 0)).await.unwrap();
    let setup = Setup {
        ssdp: fake::free_port("127.0.0.1").await,
        hear: 0,
        wol: wol.local_addr().unwrap().port(),
        lg: Some((
            fake::free_port("127.0.0.4").await,
            fake::free_port("127.0.0.4").await,
        )),
        samsung: Some((
            fake::free_port("127.0.0.4").await,
            fake::free_port("127.0.0.4").await,
        )),
        android: Some((atv.remote_port, atv.pairing_port)),
    };
    let dir = temp();
    let (endpoint, module) = start(&dir, &setup);
    let (mut core, _) = begin(&endpoint).await;
    let s = core.ok("setup.start", json!({"flow": "add"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    core.updated(&flow).await;
    core.step(&flow, json!({"choice": "address"})).await;
    core.step(&flow, json!({"address": fake::ANDROID_HOST})).await;
    // The module's own certificate is made once, then the TV shows its code.
    let ready = core.updated(&flow).await;
    assert_eq!(ready["title"], "Getting ready", "{ready}");
    let connecting = core.updated(&flow).await;
    assert_eq!(connecting["title"], "Connecting", "{connecting}");
    let form = core.updated(&flow).await;
    assert_eq!(form["title"], "The code on the TV", "{form}");
    let code = lock(&atv.state).code.clone().unwrap();
    // A mistyped code is caught here, before anything is sent.
    let first = u8::from_str_radix(&code[..2], 16).unwrap();
    let wrong = format!("{:02X}{}", first ^ 1, &code[2..]);
    let again = core.step(&flow, json!({"code": wrong})).await;
    assert_eq!(again["kind"], "form");
    assert!(
        again["text"].as_str().unwrap().contains("not the code"),
        "{again}"
    );
    let step = core.step(&flow, json!({"code": code.to_lowercase()})).await;
    assert_eq!(step["kind"], "progress");
    let done = core.updated(&flow).await;
    assert_eq!(done["kind"], "done", "{done}");
    assert!(lock(&atv.state).paired.is_some());
    let added = core.wait("inventory.changed", |p| p.get("added").is_some()).await;
    let dev = &added["added"][0];
    let tv = dev["device"].as_str().unwrap().to_owned();
    assert_eq!(tv, "android_f4f5d8b2a913");
    assert_eq!(dev["maker"], "Google");
    assert_eq!(dev["model"], "Chromecast");
    assert_eq!(dev["suggested_name"], "Chromecast");
    let remote = &dev["parts"][0]["capabilities"][2];
    assert_eq!(remote["features"], json!(["apps"]));
    assert!(
        remote["limits"]["app"]["options"]
            .as_array()
            .unwrap()
            .contains(&json!("Netflix"))
    );

    // Pushed: on, volume (20 of 100), the app in front.
    core.reading(&tv, "onoff", "on", |d| *d == json!(true)).await;
    core.reading(&tv, "volume", "volume", |d| *d == json!(20.0)).await;
    core.reading(&tv, "tv_remote", "app", |d| *d == "YouTube").await;
    // The volume is set with its keys, five presses up.
    core.ok(
        "command",
        command("v1", &tv, "volume", "set_volume", json!({"volume": 25})),
    )
    .await;
    let op = core.op("v1").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(lock(&atv.state).keys, [24, 24, 24, 24, 24]);
    core.ok(
        "command",
        command("m1", &tv, "volume", "mute", json!({"muted": true})),
    )
    .await;
    assert_eq!(core.op("m1").await["state"], "confirmed");
    core.ok(
        "command",
        command("a1", &tv, "tv_remote", "launch", json!({"app": "Netflix"})),
    )
    .await;
    assert_eq!(core.op("a1").await["state"], "confirmed");
    assert_eq!(lock(&atv.state).links, ["market://launch?id=com.netflix.ninja"]);
    core.reading(&tv, "tv_remote", "app", |d| *d == "Netflix").await;
    core.ok(
        "command",
        command("k1", &tv, "tv_remote", "press", json!({"key": "home"})),
    )
    .await;
    assert_eq!(core.op("k1").await["state"], "sent");
    core.ok("command", command("off", &tv, "onoff", "turn_off", json!({})))
        .await;
    assert_eq!(core.op("off").await["state"], "confirmed");
    core.reading(&tv, "onoff", "on", |d| *d == json!(false)).await;
    {
        let s = lock(&atv.state);
        assert_eq!(&s.keys[5..], [164, 3, 26]);
        assert!(
            !s.pongs.is_empty() && s.pongs.iter().all(|p| *p == 7),
            "pings are answered"
        );
        assert_eq!(s.configured, Some(615 & 623));
    }
    let secrets = std::fs::read_to_string(dir.join("data").join("secrets.json")).unwrap();
    assert!(secrets.contains("\"android\""));
    stop(core, module).await;
    let _ = std::fs::remove_dir_all(&dir);
}
