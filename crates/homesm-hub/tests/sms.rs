//! Text messages end to end against a fake SIMCom modem on a
//! pseudo-terminal: the module opens the terminal's other end as it would
//! the modem's `ttyUSB` port (raw mode, 115,200 baud) and speaks AT
//! commands to it. The fake answers as an A76xx does in PDU mode, keeps the
//! messages sent, and stores received ones for the module to read. This
//! test is the core.

#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, VecDeque};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_hub::pdu;
use homesm_modkit::Args;
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{Incoming, RpcError, rpc};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::pipe;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

// ------------------------------------------------------------------ the core

struct Core {
    ws: WebSocketStream<ClientStream>,
    next: u64,
    seen: Vec<(String, Value)>,
    unread: VecDeque<usize>,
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
                };
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the module did not listen on {endpoint}");
    }

    async fn read(&mut self) -> Incoming {
        let msg = tokio::time::timeout(Duration::from_secs(15), self.ws.next())
            .await
            .expect("a message within 15 s")
            .expect("the connection is open")
            .unwrap();
        let m = Incoming::parse(msg.into_text().unwrap().as_str()).unwrap();
        if let Incoming::Notification { method, params } = &m {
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

    async fn step(&mut self, flow: &str, input: Value) -> Value {
        self.ok("setup.step", json!({"flow_id": flow, "input": input}))
            .await["step"]
            .clone()
    }

    /// Notifications of a kind seen so far, read or not.
    fn all(&self, method: &str) -> Vec<Value> {
        self.seen
            .iter()
            .filter(|(m, _)| m == method)
            .map(|(_, p)| p.clone())
            .collect()
    }
}

fn changed<'a>(p: &'a Value, device: &str) -> Option<&'a Value> {
    ["added", "updated"]
        .iter()
        .filter_map(|k| p[*k].as_array())
        .flatten()
        .find(|d| d["device"] == device)
}

// ------------------------------------------------------------- the fake modem

#[derive(Default)]
struct Modem {
    /// The SIM's PIN, while it asks for it.
    pin: Option<String>,
    /// Every command the module sent, in order.
    commands: Vec<String>,
    /// The PDUs of the parts sent.
    sent: Vec<String>,
    /// Received messages in the SIM, by index.
    stored: BTreeMap<u32, String>,
}

type Shared = Arc<Mutex<Modem>>;

struct Fake {
    modem: Shared,
    /// Writes to the module (unsolicited results).
    tx: Arc<tokio::sync::Mutex<pipe::Sender>>,
    task: tokio::task::JoinHandle<()>,
    /// The terminal's other end, held so that it stays open.
    _slave: OwnedFd,
    path: PathBuf,
}

fn nonblocking(fd: &OwnedFd) {
    use nix::fcntl::{FcntlArg, OFlag, fcntl};
    let flags = OFlag::from_bits_truncate(fcntl(fd, FcntlArg::F_GETFL).unwrap());
    fcntl(fd, FcntlArg::F_SETFL(flags | OFlag::O_NONBLOCK)).unwrap();
}

impl Fake {
    fn start(pin: Option<&str>) -> Fake {
        let pty = nix::pty::openpty(None, None).unwrap();
        let path = nix::unistd::ttyname(&pty.slave).unwrap();
        nonblocking(&pty.master);
        let reader = pty.master.try_clone().unwrap();
        let rx = pipe::Receiver::from_owned_fd_unchecked(reader).unwrap();
        let tx = Arc::new(tokio::sync::Mutex::new(
            pipe::Sender::from_owned_fd_unchecked(pty.master).unwrap(),
        ));
        let modem: Shared = Arc::new(Mutex::new(Modem {
            pin: pin.map(str::to_owned),
            ..Modem::default()
        }));
        let task = tokio::spawn(serve(BufReader::new(rx), tx.clone(), modem.clone()));
        Fake {
            modem,
            tx,
            task,
            _slave: pty.slave,
            path,
        }
    }

    async fn say(&self, line: &str) {
        let mut tx = self.tx.lock().await;
        tx.write_all(format!("\r\n{line}\r\n").as_bytes()).await.unwrap();
    }

    /// A message arrives: stored in the SIM, then reported.
    async fn receive(&self, index: u32, from: &str, text: &str) {
        self.modem
            .lock()
            .unwrap()
            .stored
            .insert(index, deliver(from, text));
        self.say(&format!("+CMTI: \"SM\",{index}")).await;
    }

    fn commands(&self) -> Vec<String> {
        self.modem.lock().unwrap().commands.clone()
    }

    /// Waits up to 5 s for the module to send a command.
    async fn sent(&self, cmd: &str) {
        for _ in 0..100 {
            if self.commands().iter().any(|c| c == cmd) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no {cmd}: {:?}", self.commands());
    }

    /// The texts sent, joined from their parts, with their recipients.
    fn texts(&self) -> Vec<(String, String, usize)> {
        let mut out: Vec<(String, String, usize)> = Vec::new();
        for hex in &self.modem.lock().unwrap().sent {
            let pdu::Stored::Submit(d) = pdu::read(hex).unwrap() else {
                panic!("not a message to send: {hex}")
            };
            match d.part {
                Some((_, _, n)) if n > 1 => {
                    let last = out.last_mut().unwrap();
                    last.1.push_str(&d.text);
                    last.2 += 1;
                }
                _ => out.push((d.from, d.text, 1)),
            }
        }
        out
    }
}

/// An SMS-DELIVER from an international number, in the GSM alphabet.
fn deliver(from: &str, text: &str) -> String {
    // The recipient's address of a SUBMIT is the sender's of a DELIVER;
    // the validity's octet becomes the seven of the time stamp.
    let submit = pdu::submit(from, text, 0, 0xA7).unwrap().remove(0).hex;
    let digits = from.len() - 1;
    let address = 2 * (2 + digits.div_ceil(2));
    let rest = &submit[6..];
    let (addr, tail) = rest.split_at(address);
    let (pid_dcs, after) = tail.split_at(4);
    format!("0004{addr}{pid_dcs}62111021000000{}", &after[2..])
}

async fn serve(mut rx: BufReader<pipe::Receiver>, tx: Arc<tokio::sync::Mutex<pipe::Sender>>, m: Shared) {
    let mut sent = 0u32;
    loop {
        let mut line = Vec::new();
        match rx.read_until(b'\r', &mut line).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let cmd = String::from_utf8_lossy(&line).trim().to_owned();
        if cmd.is_empty() {
            continue;
        }
        m.lock().unwrap().commands.push(cmd.clone());
        let answer = if let Some(len) = cmd.strip_prefix("AT+CMGS=") {
            let _ = len;
            tx.lock().await.write_all(b"\r\n> ").await.unwrap();
            let mut pdu = Vec::new();
            if rx.read_until(0x1A, &mut pdu).await.unwrap_or(0) == 0 {
                return;
            }
            pdu.pop();
            sent += 1;
            m.lock()
                .unwrap()
                .sent
                .push(String::from_utf8_lossy(&pdu).into_owned());
            format!("+CMGS: {sent}\r\n\r\nOK")
        } else {
            answer(&cmd, &m)
        };
        tx.lock()
            .await
            .write_all(format!("\r\n{answer}\r\n").as_bytes())
            .await
            .unwrap();
    }
}

fn answer(cmd: &str, m: &Shared) -> String {
    let mut m = m.lock().unwrap();
    let list = |m: &Modem, prefix: &str, stat: &str| -> String {
        let mut s = String::new();
        for (i, p) in &m.stored {
            s.push_str(&format!("{prefix}{i},{stat},,{}\r\n{p}\r\n", p.len() / 2 - 1));
        }
        s
    };
    match cmd {
        "AT" | "ATE0" | "AT+CMEE=1" | "AT+CMGF=0" | "AT+CNMI=2,1,0,0,0" | "AT+CREG=1" | "AT+CEREG=1"
        | "AT+CHUP" => "OK".into(),
        "AT+CGMM" => "A7670E-FASE\r\n\r\nOK".into(),
        "AT+CPIN?" => match &m.pin {
            Some(_) => "+CPIN: SIM PIN\r\n\r\nOK".into(),
            None => "+CPIN: READY\r\n\r\nOK".into(),
        },
        "AT+CPMS?" => {
            let n = m.stored.len();
            format!("+CPMS: \"SM\",{n},20,\"SM\",{n},20,\"SM\",{n},20\r\n\r\nOK")
        }
        "AT+CREG?" => "+CREG: 1,1\r\n\r\nOK".into(),
        "AT+CEREG?" => "+CEREG: 1,1\r\n\r\nOK".into(),
        "AT+COPS?" => "+COPS: 0,0,\"Fake Mobile\",7\r\n\r\nOK".into(),
        "AT+CSQ" => "+CSQ: 20,99\r\n\r\nOK".into(),
        "AT+CMGL=0" => format!("{}\r\nOK", list(&m, "+CMGL: ", "0")),
        c if c.starts_with("AT+CPIN=\"") => {
            let given = c.trim_start_matches("AT+CPIN=\"").trim_end_matches('"');
            if m.pin.as_deref() == Some(given) {
                m.pin = None;
                "OK".into()
            } else {
                "+CME ERROR: 16".into()
            }
        }
        c if c.starts_with("AT+CMGR=") => {
            let i: u32 = c[8..].parse().unwrap();
            match m.stored.get(&i) {
                Some(p) => format!("+CMGR: 0,,{}\r\n{p}\r\n\r\nOK", p.len() / 2 - 1),
                None => "+CMS ERROR: 321".into(),
            }
        }
        c if c.starts_with("AT+CMGD=") => {
            let i: u32 = c[8..].parse().unwrap();
            m.stored.remove(&i);
            "OK".into()
        }
        c if c.starts_with("ATD") => "OK".into(),
        _ => "ERROR".into(),
    }
}

// ------------------------------------------------------------------ the test

fn start(dir: &Path, modem: &Path) -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "hub");
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest: vec!["--fake-ir".into(), "--modem".into(), modem.display().to_string()],
    };
    (endpoint, tokio::spawn(homesm_hub::run(args)))
}

async fn begin(endpoint: &str) -> Core {
    let mut core = Core::connect(endpoint).await;
    core.ok(
        "hello",
        json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
    )
    .await;
    core.ok("inventory.snapshot", json!({})).await;
    let values = core.ok("values.snapshot", json!({})).await;
    core.ok("subscribe", json!({"from": values["cursor"]})).await;
    core
}

fn send(op: &str, device: &str, args: Value) -> Value {
    json!({
        "op": op, "device": device, "part": "main", "capability": "messaging", "command": "send",
        "args": args, "deadline_ms": 60000, "cause": {"by": "rule", "id": "r1"}
    })
}

#[tokio::test(flavor = "current_thread")]
async fn text_messages_through_a_fake_modem() {
    let dir = std::env::temp_dir().join(format!("homesm-hub-sms-{}", homesm_base::ids::random(8)));
    let fake = Fake::start(Some("1234"));
    let (endpoint, module) = start(&dir, &fake.path);
    let mut core = begin(&endpoint).await;

    // Off: nothing opened, and no phone numbers can be added.
    let s = core.ok("setup.start", json!({"flow": "sms"})).await;
    assert_eq!(s["step"]["kind"], "error");
    assert_eq!(s["step"]["title"], "Text messages are off");
    assert!(fake.commands().is_empty());

    // Turning them on: the SIM asks for its PIN; a wrong one, then the right one.
    let s = core.ok("setup.start", json!({"flow": "hardware"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    assert!(s["step"]["form"]["properties"]["sms"].is_object(), "{s}");
    assert!(s["step"]["form"]["properties"].get("pin").is_none());
    let step = core.step(&flow, json!({"sms": true})).await;
    assert!(
        step["text"].as_str().unwrap().contains("asks for its PIN"),
        "{step}"
    );
    assert_eq!(step["form"]["properties"]["pin"]["format"], "password");
    let step = core.step(&flow, json!({"sms": true, "pin": "12a4"})).await;
    assert!(step["text"].as_str().unwrap().contains("4 to 8 digits"), "{step}");
    let step = core.step(&flow, json!({"sms": true, "pin": "1111"})).await;
    assert!(
        step["text"].as_str().unwrap().contains("did not take that PIN"),
        "{step}"
    );
    assert!(fake.commands().contains(&"AT+CPIN=\"1111\"".to_owned()));
    let step = core.step(&flow, json!({"sms": true, "pin": "1234"})).await;
    assert_eq!(step["kind"], "done", "{step}");
    assert_eq!(step["title"], "Text messages on");
    let hw = std::fs::read_to_string(dir.join("data/hardware.json")).unwrap();
    assert!(hw.contains("\"sms\": true") && hw.contains("1234"));
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join("data/hardware.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    // The modem's device, online once registered, with its signal.
    let inv = core
        .wait("inventory.changed", |p| {
            changed(p, "lte_modem").is_some_and(|d| d["availability"] == "online")
        })
        .await;
    let modem = changed(&inv, "lte_modem").unwrap();
    assert_eq!(modem["model_id"], "A7670E-FASE");
    assert_eq!(modem["parts"][0]["capabilities"][0]["capability"], "signal");
    core.wait("values.changed", |p| {
        p["readings"]
            .as_array()
            .is_some_and(|r| r.iter().any(|r| r["value"] == "strength" && r["data"] == -73.0))
    })
    .await;
    let h = core
        .wait("health.changed", |p| {
            p["detail"]
                .as_str()
                .is_some_and(|d| d.contains("Text messages are ready"))
        })
        .await;
    assert_eq!(h["state"], "ok");
    assert!(
        h["detail"]
            .as_str()
            .unwrap()
            .contains("Text messages are ready, on Fake Mobile."),
        "{h}"
    );
    for cmd in ["AT+CMGF=0", "AT+CNMI=2,1,0,0,0", "AT+CREG=1", "AT+CMGL=0"] {
        fake.sent(cmd).await;
    }

    // A phone number: refused without its country code, then its first message.
    let s = core.ok("setup.start", json!({"flow": "sms"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    assert_eq!(s["step"]["kind"], "form");
    let step = core.step(&flow, json!({"number": "040 123 456"})).await;
    assert!(step["text"].as_str().unwrap().contains("country code"), "{step}");
    let step = core
        .step(
            &flow,
            json!({"number": "+44 7700 900123", "name": "Amy's phone", "ring": true}),
        )
        .await;
    assert_eq!(step["kind"], "progress", "{step}");
    let up = core
        .wait("setup.updated", |p| p["flow_id"] == flow.as_str())
        .await;
    assert_eq!(up["step"]["title"], "Text messages go to +447700900123", "{up}");
    let added = core
        .wait("inventory.changed", |p| {
            p["added"]
                .as_array()
                .is_some_and(|a| a.iter().any(|d| d["kind"] == "message_channel"))
        })
        .await;
    let ch = added["added"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["kind"] == "message_channel")
        .unwrap()
        .clone();
    let id = ch["device"].as_str().unwrap().to_owned();
    assert!(id.starts_with("sms_"));
    assert_eq!(ch["suggested_name"], "Amy's phone");
    assert_eq!(ch["parts"][0]["capabilities"][0]["features"], json!(["replies"]));
    assert_eq!(
        fake.texts(),
        [(
            "+447700900123".to_owned(),
            "HomeSM will send its messages here.".to_owned(),
            1
        )]
    );
    let stored = std::fs::read_to_string(dir.join("data/sms.json")).unwrap();
    assert!(stored.contains("+447700900123") && !stored.contains("Amy"));

    // A notification as the core sends it, in Greek and long: UCS-2 in
    // concatenated parts, the buttons numbered; important, so the number rings.
    let text = "Ανιχνεύτηκε καπνός στην κουζίνα. Ελέγξτε την, σβήστε την εστία, ανοίξτε παράθυρα. ".repeat(3);
    let r = core
        .ok(
            "command",
            send(
                "n1",
                &id,
                json!({"text": text, "title": "Φωτιά", "importance": "high",
                       "button_1": "Όλα καλά", "button_2": "Κάλεσε βοήθεια", "reference": "n_fire"}),
            ),
        )
        .await;
    assert_eq!(r["accepted"], true);
    let op = core.wait("operation.updated", |p| p["op"] == "n1").await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert!(op["evidence"].as_str().unwrap().contains("parts"), "{op}");
    assert!(
        op["evidence"].as_str().unwrap().contains("rings the number"),
        "{op}"
    );
    let texts = fake.texts();
    let (to, got, parts) = texts.last().unwrap();
    assert_eq!(to, "+447700900123");
    assert_eq!(*parts, 4, "{parts} parts");
    assert!(got.starts_with("!! Φωτιά\nΑνιχνεύτηκε καπνός"), "{got}");
    assert!(got.ends_with("[1] Όλα καλά  [2] Κάλεσε βοήθεια"), "{got}");
    assert!(fake.commands().contains(&"ATD+447700900123;".to_owned()));

    // One in Czech that fits one part's 70 characters.
    core.ok(
        "command",
        send(
            "n2",
            &id,
            json!({"text": "Voda v koupelně. Zavřete ventil.", "title": "Únik vody"}),
        ),
    )
    .await;
    let op = core.wait("operation.updated", |p| p["op"] == "n2").await;
    assert_eq!(op["state"], "confirmed");
    assert_eq!(
        fake.texts().last().unwrap(),
        &(
            "+447700900123".to_owned(),
            "Únik vody\nVoda v koupelně. Zavřete ventil.".to_owned(),
            1
        )
    );

    // Refusals: arguments that are not ones, a device that is not one.
    let e = core
        .call("command", send("n3", &id, json!({"text": "x", "colour": "red"})))
        .await
        .unwrap_err();
    assert_eq!(e.code, 1003);
    let e = core
        .call("command", send("n4", "sms_nothing", json!({"text": "x"})))
        .await
        .unwrap_err();
    assert_eq!(e.code, 1001);

    // An answer by text message from that number: "2" is the second button of
    // the latest message with buttons; it is read and deleted.
    fake.receive(3, "+447700900123", "2").await;
    let ev = core
        .wait("events", |p| p["events"][0]["event"] == "answered")
        .await;
    let e = &ev["events"][0];
    assert_eq!(e["device"], id.as_str());
    assert_eq!(e["data"]["button"], 2.0);
    assert_eq!(e["data"]["text"], "Κάλεσε βοήθεια");
    assert_eq!(e["data"]["reference"], "n_fire");
    assert_eq!(e["data"]["by"], "+447700900123");
    fake.sent("AT+CMGR=3").await;
    fake.sent("AT+CMGD=3").await;
    // A second answer to the same message, and a message from a number that
    // is none of the channels: read, deleted, no event.
    fake.receive(4, "+447700900123", "1").await;
    fake.receive(5, "+4915112345678", "1").await;
    fake.sent("AT+CMGD=4").await;
    fake.sent("AT+CMGD=5").await;
    assert!(fake.modem.lock().unwrap().stored.is_empty());
    let _ = tokio::time::timeout(Duration::from_millis(300), core.read()).await;
    assert_eq!(
        core.all("events")
            .iter()
            .filter(|p| p["events"][0]["event"] == "answered")
            .count(),
        1
    );

    // The modem goes away (switched off on the hub's page): the channel goes offline.
    fake.task.abort();
    drop(fake);
    core.wait("inventory.changed", |p| {
        changed(p, &id).is_some_and(|d| d["availability"] == "offline")
    })
    .await;
    let h = core.wait("health.changed", |p| p["state"] == "degraded").await;
    assert!(h["detail"].as_str().unwrap().contains("Text messages:"), "{h}");

    // Removing the number takes it from the file; turning text messages off
    // removes the modem's device.
    core.ok("device.remove", json!({"device": id})).await;
    assert!(
        !std::fs::read_to_string(dir.join("data/sms.json"))
            .unwrap()
            .contains("+44770")
    );
    core.ok("device.remove", json!({"device": "lte_modem"})).await;
    core.wait("inventory.changed", |p| {
        p["removed"]
            .as_array()
            .is_some_and(|r| r.iter().any(|d| d == "lte_modem"))
    })
    .await;
    let hw = std::fs::read_to_string(dir.join("data/hardware.json")).unwrap();
    assert!(hw.contains("\"sms\": false") && !hw.contains("1234"), "{hw}");

    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}
