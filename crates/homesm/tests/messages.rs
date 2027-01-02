//! The whole program: a core started as it is installed, which starts the
//! messages module as a process of its own; a Telegram chat set up through
//! the API against a fake Bot API on this machine; a person's notifications
//! sent there too; a rule that asks and waits, answered by a press in the
//! chat. Linux only, where the module host starts modules as processes.

#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const TOKEN: &str = "123456789:AAE-goodtoken_0123456789abcdef";

/// A Bot API that knows one bot: updates the test queues, and every
/// request it was sent.
#[derive(Clone, Default)]
struct Telegram {
    url: String,
    updates: Arc<Mutex<Vec<Value>>>,
    sent: Arc<Mutex<Vec<(String, Value)>>>,
}

impl Telegram {
    async fn start() -> Telegram {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let t = Telegram {
            url: format!("http://{}", listener.local_addr().unwrap()),
            ..Default::default()
        };
        let t2 = t.clone();
        tokio::spawn(async move {
            loop {
                let Ok((s, _)) = listener.accept().await else {
                    return;
                };
                let t = t2.clone();
                tokio::spawn(async move { t.serve(s).await });
            }
        });
        t
    }

    async fn serve(&self, mut s: TcpStream) {
        let (head, body) = read_http(&mut s).await;
        let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
        let method = path.rsplit('/').next().unwrap_or_default().to_owned();
        let b: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        self.sent.lock().unwrap().push((method.clone(), b.clone()));
        let answer = if !path.starts_with(&format!("/bot{TOKEN}/")) {
            json!({"ok": false, "error_code": 401, "description": "Unauthorized"})
        } else {
            match method.as_str() {
                "getMe" => {
                    json!({"ok": true, "result": {"id": 1, "is_bot": true, "first_name": "Home", "username": "home_test_bot"}})
                }
                "getUpdates" => {
                    let offset = b["offset"].as_i64().unwrap_or(0);
                    let mut found = Vec::new();
                    for _ in 0..20 {
                        found = self
                            .updates
                            .lock()
                            .unwrap()
                            .iter()
                            .filter(|u| u["update_id"].as_i64().unwrap() >= offset)
                            .cloned()
                            .collect();
                        if !found.is_empty() {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                    json!({"ok": true, "result": found})
                }
                "sendMessage" => {
                    json!({"ok": true, "result": {"message_id": 700 + self.count("sendMessage")}})
                }
                _ => json!({"ok": true, "result": true}),
            }
        };
        let body = answer.to_string();
        let status = if answer["ok"] == json!(true) { 200 } else { 401 };
        let out = format!(
            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = s.write_all(out.as_bytes()).await;
    }

    fn count(&self, method: &str) -> usize {
        self.sent
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, _)| m == method)
            .count()
    }

    fn push(&self, mut u: Value) {
        let mut list = self.updates.lock().unwrap();
        u["update_id"] = json!(100 + list.len());
        list.push(u);
    }
}

async fn read_http(s: &mut TcpStream) -> (String, Vec<u8>) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..i]).to_string();
            let len: usize = head
                .lines()
                .find_map(|l| {
                    let (n, v) = l.split_once(':')?;
                    n.trim()
                        .eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse().ok())?
                })
                .unwrap_or(0);
            while buf.len() < i + 4 + len {
                match s.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                }
            }
            return (head, buf[i + 4..].to_vec());
        }
        match s.read(&mut chunk).await {
            Ok(0) | Err(_) => return (String::from_utf8_lossy(&buf).to_string(), Vec::new()),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
}

/// The API as a signed-in browser uses it.
struct Api {
    base: String,
    cookie: String,
}

impl Api {
    async fn call(&mut self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let addr = self.base.trim_start_matches("http://").to_owned();
        let mut s = TcpStream::connect(&addr).await.unwrap();
        let body = body.map(|b| b.to_string()).unwrap_or_default();
        let req = format!(
            "{method} /api/v1{path} HTTP/1.1\r\nHost: {addr}\r\nX-Requested-With: homesm\r\nCookie: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.cookie,
            body.len()
        );
        s.write_all(req.as_bytes()).await.unwrap();
        let (head, body) = read_http(&mut s).await;
        let status = head.split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
        for l in head.lines() {
            if let Some(v) = l
                .strip_prefix("set-cookie: ")
                .or_else(|| l.strip_prefix("Set-Cookie: "))
            {
                self.cookie = v.split(';').next().unwrap_or_default().to_owned();
            }
        }
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    /// Asks until `ok` holds for the answer, for up to 20 s.
    async fn until(&mut self, method: &str, path: &str, ok: impl Fn(&Value) -> bool) -> Value {
        let start = Instant::now();
        loop {
            let (_, v) = self.call(method, path, None).await;
            if ok(&v) {
                return v;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "{path}: {v}");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_notification_reaches_telegram_and_a_press_answers_it() {
    let tg = Telegram::start().await;
    let dir = std::env::temp_dir().join(format!("homesm-messages-system-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let _core = Running(
        Command::new(env!("CARGO_BIN_EXE_homesm"))
            .args(["core", "--data"])
            .arg(&dir)
            .args(["--listen", &format!("127.0.0.1:{port}")])
            .env_remove("XDG_RUNTIME_DIR")
            // A test reaches no service: it looks for no updates.
            .env("HOMESM_UPDATES", "")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let mut api = Api {
        base: format!("http://127.0.0.1:{port}"),
        cookie: String::new(),
    };
    let start = Instant::now();
    while TcpStream::connect(("127.0.0.1", port)).await.is_err() {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "the core did not start"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (s, _) = api
        .call(
            "POST",
            "/system/setup",
            Some(json!({"home_name": "Test home", "time_zone": "Europe/London",
                "person": {"name": "Amy", "user": "amy", "password": "a long enough password"}})),
        )
        .await;
    assert_eq!(s, 200);

    // The module, as a process of its own.
    let (s, m) = api
        .call("PATCH", "/modules/messages", Some(json!({"enabled": true})))
        .await;
    assert_eq!(s, 200, "{m}");
    api.until("GET", "/modules/messages", |m| m["state"] == "running")
        .await;

    // A Telegram chat, through the API's set-up conversation.
    let (_, r) = api
        .call(
            "POST",
            "/modules/messages/setup",
            Some(json!({"flow": "telegram"})),
        )
        .await;
    let flow = r["flow_id"].as_str().unwrap().to_owned();
    let (_, r) = api
        .call(
            "POST",
            &format!("/setup/{flow}/step"),
            Some(json!({"input": {"name": "Family", "token": TOKEN, "api": tg.url}})),
        )
        .await;
    assert_eq!(r["step"]["kind"], "progress", "{r}");
    let start = Instant::now();
    while tg.count("getUpdates") == 0 {
        assert!(start.elapsed() < Duration::from_secs(20), "the bot is not heard");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tg.push(
        json!({"message": {"message_id": 1, "from": {"id": 7, "is_bot": false, "first_name": "Amy"},
        "chat": {"id": 4242, "type": "private", "first_name": "Amy"}, "text": "/start"}}),
    );
    let devices = api
        .until("GET", "/devices", |d| {
            d.as_array()
                .is_some_and(|l| l.iter().any(|x| x["kind"] == "message_channel"))
        })
        .await;
    let chat = devices
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["kind"] == "message_channel")
        .unwrap()
        .clone();
    assert_eq!(chat["name"], "Family");
    let chat_id = chat["id"].as_str().unwrap().to_owned();

    // Amy's notifications also go there.
    let (s, r) = api
        .call(
            "PUT",
            "/people/u_amy/channels",
            Some(json!({"channels": [{"device": chat_id, "part": "main"}]})),
        )
        .await;
    assert_eq!(s, 200, "{r}");

    // A rule asks Amy and waits.
    let rule = json!({"format": 1, "type": "rule", "id": "ask", "name": "Ask", "enabled": true, "mode": {"kind": "restart"},
        "when": [{"id": "t", "kind": "time", "at": "21:00"}],
        "then": [{"id": "ask", "do": "notify", "to": ["u_amy"], "title": [{"text": "Washing"}],
                  "message": [{"text": "The washing is done."}],
                  "actions": [{"label": "Done", "answer": "done"}, {"label": "Later", "answer": "later"}], "wait": "PT5M"}]});
    let (s, r) = api.call("POST", "/automation/rules", Some(rule)).await;
    assert_eq!(s, 201, "{r}");
    api.call("POST", "/automation/rules/ask/run", Some(json!({})))
        .await;
    let start = Instant::now();
    let message = loop {
        let found = tg
            .sent
            .lock()
            .unwrap()
            .iter()
            .find(|(m, b)| m == "sendMessage" && b["reply_markup"].is_object())
            .cloned();
        if let Some((_, b)) = found {
            break b;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "no message with buttons"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(message["chat_id"], 4242);
    assert_eq!(message["text"], "<b>Washing</b>\nThe washing is done.");
    let data = message["reply_markup"]["inline_keyboard"][0][0]["callback_data"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(data.starts_with("1|n_"), "{data}");

    // Amy presses Done in Telegram: the rule's wait ends with her answer.
    tg.push(
        json!({"callback_query": {"id": "q1", "from": {"id": 7, "first_name": "Amy"},
        "message": {"message_id": 702, "chat": {"id": 4242}}, "data": data}}),
    );
    let traces = api
        .until("GET", "/automation/rules/ask/traces", |t| {
            t[0]["steps"]
                .as_array()
                .is_some_and(|s| s.iter().any(|x| x["result"] == "answered"))
        })
        .await;
    assert_eq!(traces[0]["result"], "finished", "{traces}");
    let (_, notes) = api.call("GET", "/notifications", None).await;
    assert_eq!(notes[0]["answered"], "done", "{notes}");
    let (_, activity) = api
        .call(
            "GET",
            &format!("/history/activity?device={chat_id}&limit=20"),
            None,
        )
        .await;
    let entries = activity["entries"].as_array().unwrap();
    assert!(
        entries
            .iter()
            .any(|a| a["what"] == "command" && a["outcome"] == "confirmed"),
        "{activity}"
    );
    assert!(
        entries
            .iter()
            .any(|a| a["what"] == "event" && a["data"]["by"] == "Amy"),
        "{activity}"
    );

    // What the module holds while it listens, as the Modules page shows it.
    let (_, m) = api.call("GET", "/modules/messages", None).await;
    eprintln!(
        "the messages module with one Telegram channel: {} KiB private memory, {} s of CPU",
        m["memory_bytes"].as_u64().unwrap_or(0) / 1024,
        m["cpu_seconds"]
    );
    let _ = std::fs::remove_dir_all(&dir);
}
