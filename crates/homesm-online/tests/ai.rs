//! Claude through the online services module, end to end, against a fake
//! of Anthropic's Messages API on this machine (plain HTTP, its published
//! shapes). This test is the core: it adds three AI models, asks them, and
//! reaches every limit the module keeps for the person's money.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_modkit::Args;
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{Incoming, RpcError, rpc};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

const KEY: &str = "sk-ant-test-0123456789";

// ---------------------------------------------------------------- the fake

#[derive(Debug, Clone)]
struct Seen {
    path: String,
    headers: Vec<(String, String)>,
    body: Value,
}

impl Seen {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
    fn prompt(&self) -> &str {
        self.body["messages"][0]["content"].as_str().unwrap_or_default()
    }
}

/// Anthropic's Messages API as it answers: a thinking block, then the text;
/// the key refused while `revoked`; 429 with `Retry-After`, 529, and an
/// answer too slow for its time limit when the question asks for them.
struct Fake {
    url: String,
    seen: Arc<Mutex<Vec<Seen>>>,
    revoked: Arc<AtomicBool>,
}

impl Fake {
    async fn start() -> Fake {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let revoked = Arc::new(AtomicBool::new(false));
        let (log, rev) = (seen.clone(), revoked.clone());
        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    return;
                };
                let (log, rev) = (log.clone(), rev.clone());
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let head_end = loop {
                        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break i + 4;
                        }
                        match s.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    };
                    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                    let mut lines = head.split("\r\n");
                    let path = lines
                        .next()
                        .and_then(|l| l.split(' ').nth(1))
                        .unwrap_or("/")
                        .to_owned();
                    let headers: Vec<(String, String)> = lines
                        .take_while(|l| !l.is_empty())
                        .filter_map(|l| l.split_once(':'))
                        .map(|(n, v)| (n.trim().to_ascii_lowercase(), v.trim().to_owned()))
                        .collect();
                    let length: usize = headers
                        .iter()
                        .find(|(n, _)| n == "content-length")
                        .and_then(|(_, v)| v.parse().ok())
                        .unwrap_or(0);
                    while buf.len() < head_end + length {
                        match s.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let body =
                        serde_json::from_slice(&buf[head_end..head_end + length]).unwrap_or(Value::Null);
                    let req = Seen { path, headers, body };
                    log.lock().unwrap().push(req.clone());
                    let (status, extra, body) = answer(&req, rev.load(Ordering::SeqCst));
                    if req.prompt().contains("SLOW") {
                        tokio::time::sleep(Duration::from_secs(3)).await;
                    }
                    let ct = extra
                        .iter()
                        .find(|(n, _)| *n == "content-type")
                        .map_or_else(|| "application/json".to_owned(), |(_, v)| v.clone());
                    let mut out = format!("HTTP/1.1 {status} X\r\nContent-Type: {ct}\r\n");
                    for (n, v) in extra.iter().filter(|(n, _)| *n != "content-type") {
                        out.push_str(&format!("{n}: {v}\r\n"));
                    }
                    out.push_str(&format!(
                        "Content-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    ));
                    let _ = s.write_all(out.as_bytes()).await;
                    let _ = s.write_all(body.as_bytes()).await;
                    let _ = s.shutdown().await;
                });
            }
        });
        Fake { url, seen, revoked }
    }

    fn requests(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

fn error(kind: &str, message: &str) -> String {
    json!({"type": "error", "error": {"type": kind, "message": message}, "request_id": "req_011"}).to_string()
}

/// An MCP server over Streamable HTTP with one tool, `read_note`, behind a
/// bearer token: its session id on every request after `initialize`, and
/// the call's answer as an event stream.
fn mcp_answer(req: &Seen) -> (u16, Vec<(&'static str, String)>, String) {
    if req.header("authorization") != Some("Bearer MCPTOKEN") {
        return (401, Vec::new(), json!({"error": "unauthorized"}).to_string());
    }
    let method = req.body["method"].as_str().unwrap_or_default();
    let id = req.body["id"].clone();
    if method != "initialize"
        && (req.header("mcp-session-id") != Some("s-1")
            || req.header("mcp-protocol-version") != Some("2025-06-18"))
    {
        return (400, Vec::new(), json!({"error": "no session"}).to_string());
    }
    let result = |r: Value| json!({"jsonrpc": "2.0", "id": id, "result": r}).to_string();
    match method {
        "initialize" => (
            200,
            vec![("mcp-session-id", "s-1".into())],
            result(
                json!({"protocolVersion": "2025-06-18", "capabilities": {"tools": {"listChanged": false}},
                          "serverInfo": {"name": "Notes", "version": "1.0"}}),
            ),
        ),
        "notifications/initialized" => (202, Vec::new(), String::new()),
        "tools/list" => (
            200,
            Vec::new(),
            result(
                json!({"tools": [{"name": "read_note", "description": "Reads one of your notes by its title",
                                     "inputSchema": {"type": "object", "properties": {"title": {"type": "string"}}, "required": ["title"]}}]}),
            ),
        ),
        "tools/call" => {
            let text = if req.body["params"]["arguments"]["title"] == "shopping" {
                "Buy milk and bread"
            } else {
                "No such note"
            };
            let r = result(json!({"content": [{"type": "text", "text": text}], "isError": false}));
            (
                200,
                vec![("content-type", "text/event-stream".into())],
                format!("event: message\ndata: {r}\n\n"),
            )
        }
        _ => (
            200,
            Vec::new(),
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Method not found"}})
                .to_string(),
        ),
    }
}

fn answer(req: &Seen, revoked: bool) -> (u16, Vec<(&'static str, String)>, String) {
    if req.path == "/mcp" {
        return mcp_answer(req);
    }
    if req.path != "/v1/messages" {
        return (404, Vec::new(), error("not_found_error", "Not found"));
    }
    if req.header("x-api-key") != Some(KEY) || revoked {
        return (
            401,
            Vec::new(),
            error("authentication_error", "invalid x-api-key"),
        );
    }
    let model = req.body["model"].as_str().unwrap_or_default();
    if model != "claude-haiku-5-5" && model != "claude-sonnet-5-5" {
        return (
            404,
            Vec::new(),
            error("not_found_error", &format!("model: {model}")),
        );
    }
    let prompt = req.prompt();
    if prompt.contains("RATE") {
        return (
            429,
            vec![("retry-after", "2".into())],
            error(
                "rate_limit_error",
                "Number of requests has exceeded your rate limit",
            ),
        );
    }
    if prompt.contains("OVERLOAD") {
        return (529, Vec::new(), error("overloaded_error", "Overloaded"));
    }
    // With tools: the first round asks for one, the next answers with what it gave.
    if let Some(tool) = req.body["tools"][0]["name"].as_str() {
        let messages = req.body["messages"].as_array().cloned().unwrap_or_default();
        let given = messages
            .last()
            .filter(|m| m["content"][0]["type"] == "tool_result")
            .and_then(|m| m["content"][0]["content"].as_str().map(str::to_owned));
        let (content, stop) = match given {
            Some(t) => (
                json!([{"type": "text", "text": format!("Odgovor: {t}")}]),
                "end_turn",
            ),
            None => (
                json!([{"type": "thinking", "thinking": "", "signature": "EqQBsig"},
                       {"type": "tool_use", "id": "toolu_01", "name": tool, "input": {"title": "shopping"}}]),
                "tool_use",
            ),
        };
        let body = json!({"id": "msg_02", "type": "message", "role": "assistant", "model": model, "content": content,
                          "stop_reason": stop, "usage": {"input_tokens": 400, "output_tokens": 30}});
        return (200, Vec::new(), body.to_string());
    }
    let text = format!("Odgovor: {}", prompt.chars().take(30).collect::<String>());
    let body = json!({
        "id": "msg_01XFDUDYJgAACzvnptvVoYEL", "type": "message", "role": "assistant", "model": model,
        "content": [
            {"type": "thinking", "thinking": "", "signature": "EqQBCgIYAhIM1gbcDa9GJwZA2b3hGgxBdjrkzLoky3dl1pkiMOYds"},
            {"type": "text", "text": text}
        ],
        "stop_reason": "end_turn", "stop_sequence": null,
        "usage": {"input_tokens": 100 + prompt.len() / 4, "output_tokens": 20,
                  "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0}
    });
    (200, Vec::new(), body.to_string())
}

// ---------------------------------------------------------------- the core

struct Core {
    ws: WebSocketStream<ClientStream>,
    next: u64,
    seen: Vec<(String, Value)>,
    unread: VecDeque<usize>,
    /// The latest reading of every value, by device/value.
    values: HashMap<String, Value>,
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
                    values: HashMap::new(),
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
            if method == "values.changed" {
                for r in params["readings"].as_array().into_iter().flatten() {
                    let key = format!(
                        "{}/{}",
                        r["device"].as_str().unwrap_or(""),
                        r["value"].as_str().unwrap_or("")
                    );
                    self.values.insert(key, r.clone());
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
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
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
            let _ = tokio::time::timeout(Duration::from_secs(15), self.read()).await;
        }
    }

    /// The latest reading of one of an AI model's values read so far: a
    /// question's values come before its outcome.
    fn latest(&self, device: &str, value: &str) -> Value {
        self.values
            .get(&format!("{device}/{value}"))
            .cloned()
            .unwrap_or_else(|| panic!("no reading of {device} {value}"))
    }

    /// Waits for a new device's first values, which follow its set-up.
    async fn first_values(&mut self, device: &str) {
        self.wait("values.changed", |p| {
            p["readings"].as_array().is_some_and(|a| {
                a.iter()
                    .any(|r| r["device"] == device && r["value"] == "requests_today")
            })
        })
        .await;
    }

    async fn step(&mut self, flow: &str, input: Value) -> Value {
        self.ok("setup.step", json!({"flow_id": flow, "input": input}))
            .await["step"]
            .clone()
    }

    /// Adds an AI model through the set-up, and gives its device id.
    async fn add(&mut self, name: &str, daily_limit: u32) -> String {
        let s = self.ok("setup.start", json!({"flow": "ai"})).await;
        let flow = s["flow_id"].as_str().unwrap().to_owned();
        let step = self
            .step(
                &flow,
                json!({"name": name, "key": KEY, "model": "claude-haiku-5-5", "instructions": "", "daily_limit": daily_limit}),
            )
            .await;
        assert_eq!(step["kind"], "progress", "{step}");
        let done = self
            .wait("setup.updated", |p| p["flow_id"] == flow.as_str())
            .await;
        assert_eq!(done["step"]["kind"], "done", "{done}");
        let added = self
            .wait("inventory.changed", |p| p["added"][0]["suggested_name"] == name)
            .await;
        let id = added["added"][0]["device"].as_str().unwrap().to_owned();
        self.first_values(&id).await;
        id
    }

    async fn ask(
        &mut self,
        device: &str,
        op: &str,
        args: Value,
        deadline_ms: u64,
    ) -> Result<Value, RpcError> {
        self.call(
            "command",
            json!({"op": op, "device": device, "part": "main", "capability": "language_model", "command": "ask",
                   "args": args, "deadline_ms": deadline_ms,
                   "cause": {"by": "rule", "id": "washing_weather", "parent": "op_run_01"}}),
        )
        .await
    }

    async fn outcome(&mut self, op: &str) -> Value {
        self.wait("operation.updated", |p| p["op"] == op).await
    }
}

fn start(dir: &Path, fake: &Fake) -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
    let endpoint = endpoint_for(&dir.join("run"), "online");
    let args = Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest: vec!["--anthropic-url".into(), fake.url.clone()],
    };
    (endpoint, tokio::spawn(homesm_online::run(args)))
}

async fn begin(endpoint: &str) -> (Core, Value, Value) {
    let mut core = Core::connect(endpoint).await;
    core.ok(
        "hello",
        json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
    )
    .await;
    let inv = core.ok("inventory.snapshot", json!({})).await;
    let values = core.ok("values.snapshot", json!({})).await;
    core.ok("subscribe", json!({"from": values["cursor"]})).await;
    (core, inv, values)
}

fn temp() -> PathBuf {
    std::env::temp_dir().join(format!("homesm-online-ai-{}", homesm_base::ids::random(8)))
}

#[tokio::test(flavor = "current_thread")]
async fn a_core_adds_claude_asks_it_and_its_limits_hold() {
    let fake = Fake::start().await;
    let dir = temp();
    let (endpoint, module) = start(&dir, &fake);
    let (mut core, _, _) = begin(&endpoint).await;

    // The form: the key, the model, standing instructions, a daily limit;
    // and what leaves the home.
    let s = core.ok("setup.start", json!({"flow": "ai"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    let form = &s["step"]["form"];
    assert_eq!(
        form["order"],
        json!(["name", "key", "model", "instructions", "daily_limit"])
    );
    assert_eq!(form["properties"]["key"]["format"], "password");
    assert_eq!(form["properties"]["daily_limit"]["default"], 50);
    let models = form["properties"]["model"]["enum"].as_array().unwrap();
    assert_eq!(models.len(), 3);
    assert_eq!(form["properties"]["model"]["default"], models[0]);
    assert!(models[0].as_str().unwrap().contains("(claude-haiku-5-5)"));
    let text = s["step"]["text"].as_str().unwrap();
    assert!(
        text.contains("Only what a rule's question says is sent to Anthropic") && text.contains("no names"),
        "{text}"
    );

    // A wrong key: Claude does not answer, and the form comes back without it.
    let step = core
        .step(
            &flow,
            json!({"name": "Claude", "key": "sk-ant-wrong", "model": models[0], "instructions": "Answer in German.", "daily_limit": 20}),
        )
        .await;
    assert_eq!(step["kind"], "progress");
    let upd = core
        .wait("setup.updated", |p| p["flow_id"] == flow.as_str())
        .await;
    assert_eq!(upd["step"]["kind"], "error", "{upd}");
    assert!(upd["step"]["text"].as_str().unwrap().contains("API key"), "{upd}");
    let again = core.step(&flow, json!({})).await;
    assert_eq!(again["kind"], "form");
    assert_eq!(
        again["form"]["properties"]["instructions"]["default"],
        "Answer in German."
    );
    assert!(again["form"]["properties"]["key"].get("default").is_none());

    // The right key: one first question, which is the first of the day.
    let step = core
        .step(
            &flow,
            json!({"name": "Claude", "key": KEY, "model": models[0], "instructions": "Answer in German.", "daily_limit": 20}),
        )
        .await;
    assert_eq!(step["kind"], "progress");
    let upd = core
        .wait("setup.updated", |p| p["flow_id"] == flow.as_str())
        .await;
    assert_eq!(upd["step"]["kind"], "done", "{upd}");
    assert!(
        upd["step"]["text"]
            .as_str()
            .unwrap()
            .contains("answered: «Odgovor: Say in a few words"),
        "{upd}"
    );
    let added = core.wait("inventory.changed", |p| p.get("added").is_some()).await;
    let dev = &added["added"][0];
    let claude = dev["device"].as_str().unwrap().to_owned();
    assert!(claude.starts_with("ai_"));
    assert_eq!(
        (&dev["kind"], &dev["maker"], &dev["model"], &dev["suggested_name"]),
        (
            &json!("ai_model"),
            &json!("Anthropic"),
            &json!("Claude"),
            &json!("Claude")
        )
    );
    assert_eq!(dev["parts"][0]["capabilities"][0]["capability"], "language_model");
    assert!(
        dev["description"]
            .as_str()
            .unwrap()
            .contains("at most 20 questions a day")
    );
    core.first_values(&claude).await;
    assert_eq!(core.latest(&claude, "requests_today")["data"].as_f64(), Some(1.0));
    assert_eq!(core.latest(&claude, "daily_limit")["data"].as_f64(), Some(20.0));

    // The request as Anthropic's API takes it.
    let first = fake.requests();
    let r = first.last().unwrap();
    assert_eq!(r.path, "/v1/messages");
    assert_eq!(r.header("x-api-key"), Some(KEY));
    assert_eq!(r.header("anthropic-version"), Some("2026-10-21"));
    assert!(r.header("content-type").unwrap().starts_with("application/json"));
    assert!(r.header("user-agent").unwrap().starts_with("homesm/"));
    assert_eq!(r.body["model"], "claude-haiku-5-5");
    assert_eq!(r.body["max_tokens"], 1024);
    assert_eq!(r.body["output_config"]["effort"], "low");
    assert!(r.body.get("temperature").is_none());
    let system = r.body["system"].as_str().unwrap();
    assert!(
        system.contains("Answer in German.") && system.ends_with("at most 12 words."),
        "{system}"
    );

    // A rule asks: the answer comes back as the command's result, after the
    // values, with the rule as their cause.
    let prompt = "Outside it is 14.2 °C. Is it a good day to hang the washing outside?";
    core.ask(
        &claude,
        "op_a1",
        json!({"prompt": prompt, "max_words": 25}),
        30_000,
    )
    .await
    .unwrap();
    let op = core.outcome("op_a1").await;
    let answer = core.latest(&claude, "answer");
    assert_eq!(answer["data"], "Odgovor: Outside it is 14.2 °C. Is it a");
    assert_eq!(answer["cause"]["id"], "washing_weather");
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(op["result"]["answer"], "Odgovor: Outside it is 14.2 °C. Is it a");
    let evidence = op["evidence"].as_str().unwrap();
    assert!(
        evidence.starts_with("Claude Haiku 5.5 answered in ")
            && evidence.ends_with("2 of 20 questions today."),
        "{evidence}"
    );
    let r = fake.requests().last().unwrap().clone();
    assert_eq!(r.prompt(), prompt);
    assert!(r.body["system"].as_str().unwrap().ends_with("at most 25 words."));
    assert_eq!(
        r.body["messages"].as_array().unwrap().len(),
        1,
        "nothing else goes with it"
    );

    // Questions that are not ones are refused before anything is sent.
    let sent = fake.requests().len();
    for (args, want) in [
        (json!({}), 1003),
        (json!({"prompt": "  "}), 1003),
        (json!({"prompt": "x".repeat(4001)}), 1003),
        (json!({"prompt": "Hi", "max_words": 0}), 1003),
        (json!({"prompt": "Hi", "max_words": 301}), 1003),
        (json!({"prompt": "Hi", "temperature": 1}), 1003),
    ] {
        let e = core
            .ask(&claude, "op_bad", args.clone(), 30_000)
            .await
            .unwrap_err();
        assert_eq!(e.code, want, "{args}: {e}");
    }
    let e = core
        .call(
            "command",
            json!({"op": "op_x", "device": claude, "part": "other", "capability": "language_model", "command": "ask",
                   "args": {"prompt": "Hi"}, "deadline_ms": 5000, "cause": {"by": "person", "id": "u_amy"}}),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1001);
    let e = core
        .call(
            "command",
            json!({"op": "op_x", "device": claude, "part": "main", "capability": "language_model", "command": "chat",
                   "args": {"prompt": "Hi"}, "deadline_ms": 5000, "cause": {"by": "person", "id": "u_amy"}}),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, 1002);
    assert_eq!(fake.requests().len(), sent);

    // Too many: failed, never sent again by the module, and the next
    // question waits as long as Anthropic asked, without being sent.
    core.ask(&claude, "op_a2", json!({"prompt": "RATE?"}), 30_000)
        .await
        .unwrap();
    let op = core.outcome("op_a2").await;
    assert_eq!(op["state"], "failed");
    assert!(op["error"].as_str().unwrap().contains("(429)"), "{op}");
    let e = core
        .ask(&claude, "op_a3", json!({"prompt": "Hi"}), 30_000)
        .await
        .unwrap_err();
    assert_eq!(e.code, 1004, "{e}");
    assert_eq!(fake.requests().len(), sent + 1);
    tokio::time::sleep(Duration::from_millis(2100)).await;

    // Overloaded: failed, and not held off.
    core.ask(&claude, "op_a4", json!({"prompt": "OVERLOAD?"}), 30_000)
        .await
        .unwrap();
    let op = core.outcome("op_a4").await;
    assert!(op["error"].as_str().unwrap().contains("overloaded (529)"), "{op}");

    // Too slow for its deadline: the request ends within it.
    let t = std::time::Instant::now();
    core.ask(&claude, "op_a5", json!({"prompt": "SLOW?"}), 2_000)
        .await
        .unwrap();
    let op = core.outcome("op_a5").await;
    assert_eq!(op["state"], "failed");
    assert!(
        op["error"].as_str().unwrap().contains("cannot be reached"),
        "{op}"
    );
    assert!(t.elapsed() < Duration::from_millis(2900), "{:?}", t.elapsed());

    // Five questions in a minute, then no more in it.
    core.ask(&claude, "op_a6", json!({"prompt": "Hi"}), 30_000)
        .await
        .unwrap();
    assert_eq!(core.outcome("op_a6").await["state"], "confirmed");
    let e = core
        .ask(&claude, "op_a7", json!({"prompt": "Hi"}), 30_000)
        .await
        .unwrap_err();
    assert_eq!(e.code, 1008, "{e}");
    assert!(e.message.contains("in the last minute"), "{e}");
    assert_eq!(core.latest(&claude, "requests_today")["data"].as_f64(), Some(6.0));
    let tokens = core.latest(&claude, "input_tokens_today")["data"]
        .as_f64()
        .unwrap();
    assert!(tokens > 300.0, "the answered questions' tokens: {tokens}");

    // A daily limit: once reached, refused at once until midnight.
    let one = core.add("Claude once", 1).await;
    let sent = fake.requests().len();
    let e = core
        .ask(&one, "op_b1", json!({"prompt": "Hi"}), 30_000)
        .await
        .unwrap_err();
    assert_eq!(e.code, 1008);
    assert!(e.message.contains("from midnight"), "{e}");
    assert_eq!(fake.requests().len(), sent);

    // A key revoked: the question fails, the health says what to do, and
    // the next is not sent in vain.
    let other = core.add("Claude two", 20).await;
    fake.revoked.store(true, Ordering::SeqCst);
    core.ask(&other, "op_c1", json!({"prompt": "Hi"}), 30_000)
        .await
        .unwrap();
    let op = core.outcome("op_c1").await;
    assert!(
        op["error"]
            .as_str()
            .unwrap()
            .contains("refused the API key (401)"),
        "{op}"
    );
    let h = core.ok("health", json!({})).await;
    assert_eq!(h["state"], "degraded", "{h}");
    assert!(
        h["detail"]
            .as_str()
            .unwrap()
            .contains("add it again with a valid key"),
        "{h}"
    );
    let sent = fake.requests().len();
    let e = core
        .ask(&other, "op_c2", json!({"prompt": "Hi"}), 30_000)
        .await
        .unwrap_err();
    assert_eq!(e.code, 1006, "{e}");
    assert_eq!(fake.requests().len(), sent);
    fake.revoked.store(false, Ordering::SeqCst);

    // Kept: the key in services.json only, no names; the usage in the cache.
    let file = std::fs::read_to_string(dir.join("data").join("services.json")).unwrap();
    assert!(file.contains(KEY) && file.contains("Answer in German."), "{file}");
    assert!(
        !file.contains("Claude two") && !file.contains("Claude once"),
        "names are the core's: {file}"
    );
    let cache = std::fs::read_to_string(dir.join("data").join("cache.json")).unwrap();
    assert!(!cache.contains(KEY), "{cache}");

    // After a restart: the day's counts and the last answer are back, and
    // nothing is asked.
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    drop(core);
    let asked = fake.requests().len();
    let (endpoint, module) = start(&dir, &fake);
    let (mut core, inv, values) = begin(&endpoint).await;
    assert_eq!(inv["devices"].as_array().map(Vec::len), Some(3));
    let got = |d: &str, v: &str| {
        values["readings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["device"] == d && r["value"] == v)
            .map(|r| r["data"].clone())
    };
    assert_eq!(got(&claude, "requests_today").and_then(|v| v.as_f64()), Some(6.0));
    assert_eq!(got(&claude, "daily_limit").and_then(|v| v.as_f64()), Some(20.0));
    assert_eq!(got(&claude, "model"), Some(json!("claude-haiku-5-5")));
    assert_eq!(got(&claude, "answer"), Some(json!("Odgovor: Hi")));
    assert_eq!(got(&one, "requests_today").and_then(|v| v.as_f64()), Some(1.0));
    let e = core
        .ask(&one, "op_b2", json!({"prompt": "Hi"}), 30_000)
        .await
        .unwrap_err();
    assert_eq!(e.code, 1008, "the daily limit holds across a restart: {e}");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(fake.requests().len(), asked, "nothing asked at start");

    core.ok("device.remove", json!({"device": claude})).await;
    core.wait("inventory.changed", |p| p["removed"][0] == claude.as_str())
        .await;
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
async fn a_question_uses_the_tools_of_an_mcp_server() {
    let fake = Fake::start().await;
    let dir = temp();
    let (endpoint, module) = start(&dir, &fake);
    let (mut core, _, _) = begin(&endpoint).await;
    let claude = core.add("Claude", 20).await;

    // A server that refuses the header is asked for again, with its words.
    let s = core.ok("setup.start", json!({"flow": "mcp_server"})).await;
    let flow = s["flow_id"].as_str().unwrap().to_owned();
    assert_eq!(
        s["step"]["form"]["properties"]["header_value"]["format"],
        "password"
    );
    let server = |token: &str| json!({"name": "Notes", "url": format!("{}/mcp", fake.url), "header_name": "Authorization", "header_value": format!("Bearer {token}")});
    let step = core.step(&flow, server("WRONG")).await;
    assert_eq!(step["kind"], "progress", "{step}");
    let again = core
        .wait("setup.updated", |p| p["flow_id"] == flow.as_str())
        .await;
    assert_eq!(again["step"]["kind"], "form", "{again}");
    assert!(again["step"]["text"].as_str().unwrap().contains("401"), "{again}");
    core.step(&flow, server("MCPTOKEN")).await;
    let done = core
        .wait("setup.updated", |p| {
            p["flow_id"] == flow.as_str() && p["step"]["kind"] == "done"
        })
        .await;
    assert!(
        done["step"]["text"].as_str().unwrap().contains("read_note"),
        "{done}"
    );
    let added = core
        .wait("inventory.changed", |p| {
            p["added"][0]["suggested_name"] == "Notes"
        })
        .await;
    let notes = added["added"][0]["device"].as_str().unwrap().to_owned();
    assert_eq!(added["added"][0]["kind"], "mcp_server", "{added}");
    assert_eq!(added["added"][0]["maker"], "Notes 1.0", "{added}");
    assert!(!added.to_string().contains("MCPTOKEN"));

    // A question that names it: Claude calls the tool, then answers with what it gave.
    core.ask(
        &claude,
        "op_t1",
        json!({"prompt": "What is on my shopping list?", "tools": notes}),
        30_000,
    )
    .await
    .unwrap();
    let o = core
        .wait("operation.updated", |p| {
            p["op"] == "op_t1" && p["state"] != "pending"
        })
        .await;
    assert_eq!(o["state"], "confirmed", "{o}");
    assert_eq!(o["result"]["answer"], "Odgovor: Buy milk and bread", "{o}");
    assert!(
        o["evidence"]
            .as_str()
            .unwrap()
            .contains("Tools used: notes: read_note"),
        "{o}"
    );
    let asked: Vec<Seen> = fake
        .requests()
        .into_iter()
        .filter(|r| r.path == "/v1/messages" && r.body.get("tools").is_some())
        .collect();
    assert_eq!(asked.len(), 2, "{asked:#?}");
    assert_eq!(asked[0].body["tools"][0]["name"], "notes_read_note");
    assert_eq!(asked[0].body["tool_choice"]["type"], "auto");
    assert_eq!(
        asked[0].body["model"], "claude-haiku-5-5",
        "the model's own request"
    );
    assert_eq!(
        asked[1].body["messages"][1]["content"][0]["type"], "thinking",
        "its thinking goes back"
    );
    assert_eq!(
        asked[1].body["messages"][2]["content"][0],
        json!({"type": "tool_result", "tool_use_id": "toolu_01", "content": "Buy milk and bread", "is_error": false})
    );
    let calls: Vec<Seen> = fake
        .requests()
        .into_iter()
        .filter(|r| r.path == "/mcp" && r.body["method"] == "tools/call")
        .collect();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].body["params"],
        json!({"name": "read_note", "arguments": {"title": "shopping"}})
    );
    // The rounds' tokens all count: 400 asked in each of the two.
    core.wait("values.changed", |p| {
        p["readings"].as_array().is_some_and(|a| {
            a.iter().any(|r| {
                r["device"] == claude.as_str()
                    && r["value"] == "input_tokens_today"
                    && r["data"].as_f64().is_some_and(|n| n >= 800.0)
            })
        })
    })
    .await;

    // A server the module does not have is refused; the secret stays in its file.
    let e = core
        .ask(
            &claude,
            "op_t2",
            json!({"prompt": "Hi", "tools": "mcp_nope00"}),
            30_000,
        )
        .await
        .unwrap_err();
    assert!(e.message.contains("no MCP server"), "{e}");
    let kept = std::fs::read_to_string(dir.join("data/mcp.json")).unwrap();
    assert!(kept.contains("MCPTOKEN") && kept.contains("read_note"));
    core.ok("device.remove", json!({"device": notes})).await;
    assert!(
        !std::fs::read_to_string(dir.join("data/mcp.json"))
            .unwrap()
            .contains("MCPTOKEN")
    );
    core.ok("shutdown", json!({})).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), module).await;
    let _ = std::fs::remove_dir_all(&dir);
}
