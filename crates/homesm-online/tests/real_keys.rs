//! The online services module against the real services, with a person's own
//! keys: Claude and Gemini answer a question, and one that needs a tool of an
//! MCP server (a server on this machine, so that the real models check how
//! tools are offered and called); OpenWeatherMap gives the weather. Run by
//! hand only, with the keys' folder in `HOMESM_REAL_KEYS`:
//!
//! ```text
//! cargo test -p homesm-online --test real_keys -- --ignored --nocapture
//! ```
//!
//! The folder holds `claude-api-key-for-tests.txt` (a line with the key,
//! `sk-ant-…`), `gemini-api-key-for-tests.txt` (a line `API key: …`) and
//! `openweathermap-keys-for-test.txt` (a line `key: …`). A test whose file is
//! missing says so and passes. Nothing a test prints holds a key.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use homesm_oauth::testing::{Answer, Core, Fake, Seen, args, temp};
use serde_json::{Value, json};

/// A key from the folder: the value of the first line that `pick` takes.
fn key(file: &str, pick: impl Fn(&str) -> Option<String>) -> Option<String> {
    let dir = std::env::var("HOMESM_REAL_KEYS").ok()?;
    let text = std::fs::read_to_string(std::path::Path::new(&dir).join(file)).ok()?;
    text.lines()
        .find_map(|l| pick(l.trim()))
        .filter(|k| !k.is_empty())
}

fn labelled(label: &'static str) -> impl Fn(&str) -> Option<String> {
    move |l: &str| {
        let (name, value) = l.split_once([':', '='])?;
        name.trim()
            .eq_ignore_ascii_case(label)
            .then(|| value.trim().trim_matches('"').to_owned())
    }
}

/// What a test prints or panics with, the keys masked.
fn hide(s: impl ToString, keys: &[&str]) -> String {
    let mut s = s.to_string();
    for k in keys {
        if k.len() >= 8 {
            s = s.replace(k, "***");
        }
    }
    s
}

/// An MCP server on this machine with one tool, the shopping list.
fn mcp(s: &Seen) -> Answer {
    let body = s.json();
    let id = body["id"].clone();
    let result = |r: Value| Answer::json(200, json!({"jsonrpc": "2.0", "id": id, "result": r}));
    match body["method"].as_str().unwrap_or_default() {
        "initialize" => result(
            json!({"protocolVersion": "2025-06-18", "capabilities": {"tools": {}},
                                      "serverInfo": {"name": "Shopping", "version": "1.0"}}),
        )
        .header("Mcp-Session-Id", "s-real"),
        "notifications/initialized" => Answer::status(202),
        "tools/list" => result(json!({"tools": [{
            "name": "get_shopping_list",
            "description": "Gives the household's shopping list: what is still to be bought.",
            "inputSchema": {"type": "object", "properties": {}}
        }]})),
        "tools/call" => result(
            json!({"content": [{"type": "text", "text": "Still to buy: oat milk, rye bread and green apples."}], "isError": false}),
        ),
        _ => Answer::json(
            200,
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Method not found"}}),
        ),
    }
}

/// Asks a question and waits for its outcome, at most 45 s.
async fn ask(core: &mut Core, device: &str, args: Value) -> Value {
    let op = format!("op_{}", homesm_base::ids::random(8));
    core.ok(
        "command",
        json!({"op": op, "device": device, "part": "main", "capability": "language_model", "command": "ask",
               "args": args, "deadline_ms": 45_000, "cause": {"by": "person", "id": "u_test"}}),
    )
    .await;
    let until = tokio::time::Instant::now() + Duration::from_secs(50);
    loop {
        let found = core.seen("operation.updated").into_iter().rev().find(|p| {
            p["op"] == op.as_str()
                && ["confirmed", "failed", "unknown"].contains(&p["state"].as_str().unwrap_or(""))
        });
        if let Some(o) = found {
            return o;
        }
        assert!(
            tokio::time::Instant::now() < until,
            "no outcome for {op} within 50 s"
        );
        core.settle(500).await;
    }
}

/// Adds the MCP server on this machine: its device id.
async fn add_server(core: &mut Core, fake: &Fake) -> String {
    let s = core.ok("setup.start", json!({"flow": "mcp_server"})).await;
    let flow = s["flow_id"].clone();
    core.step(&flow, json!({"name": "Shopping", "url": format!("{}/mcp", fake.url), "header_name": "", "header_value": ""}))
        .await;
    let done = core.moved(&flow).await;
    assert_eq!(done["kind"], "done", "{done}");
    let added = core
        .wait("inventory.changed", |p| p["added"][0]["kind"] == "mcp_server")
        .await;
    added["added"][0]["device"].as_str().unwrap().to_owned()
}

/// A model asked twice: a plain question, then one only the tool answers.
async fn plain_and_with_tools(core: &mut Core, model: &str, server: &str, keys: &[&str], who: &str) {
    let o = ask(
        core,
        model,
        json!({"prompt": "Reply with the single word: ready", "max_words": 5}),
    )
    .await;
    eprintln!("{who}, plain: {}", hide(&o, keys));
    assert_eq!(o["state"], "confirmed", "{}", hide(&o, keys));
    assert!(!o["result"]["answer"].as_str().unwrap_or("").is_empty());

    let o = ask(
        core,
        model,
        json!({"prompt": "What is still on our shopping list? Look it up with the tool, then answer in one sentence.", "tools": server}),
    )
    .await;
    eprintln!("{who}, with the tool: {}", hide(&o, keys));
    assert_eq!(o["state"], "confirmed", "{}", hide(&o, keys));
    let answer = o["result"]["answer"].as_str().unwrap_or("").to_lowercase();
    assert!(
        answer.contains("rye") || answer.contains("apple") || answer.contains("oat"),
        "{}",
        hide(&o, keys)
    );
    assert!(
        o["evidence"].as_str().unwrap_or("").contains("Tools used"),
        "{}",
        hide(&o, keys)
    );
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "the real Anthropic API, with the person's own key in HOMESM_REAL_KEYS"]
async fn claude_answers_and_uses_a_tool() {
    let Some(k) = key("claude-api-key-for-tests.txt", |l| {
        l.starts_with("sk-ant-").then(|| l.to_owned())
    }) else {
        eprintln!("no Claude key: skipped");
        return;
    };
    let fake = Fake::start(mcp).await;
    let dir = temp("online-real-claude");
    let a = args(&dir, "online", &[]);
    let endpoint = a.endpoint.clone();
    let module = tokio::spawn(homesm_online::run(a));
    let (mut core, _) = Core::begin(&endpoint, "online").await;
    let s = core.ok("setup.start", json!({"flow": "ai"})).await;
    let flow = s["flow_id"].clone();
    core.step(
        &flow,
        json!({"name": "Claude", "key": k, "model": "claude-haiku-5-5", "instructions": "", "daily_limit": 10}),
    )
    .await;
    let done = core.moved(&flow).await;
    eprintln!("Claude's set-up: {}", hide(&done["text"], &[&k]));
    assert_eq!(done["kind"], "done", "{}", hide(&done, &[&k]));
    let added = core
        .wait("inventory.changed", |p| p["added"][0]["kind"] == "ai_model")
        .await;
    let claude = added["added"][0]["device"].as_str().unwrap().to_owned();
    let server = add_server(&mut core, &fake).await;
    plain_and_with_tools(&mut core, &claude, &server, &[&k], "Claude").await;
    let calls = fake
        .seen()
        .iter()
        .filter(|r| r.json()["method"] == "tools/call")
        .count();
    assert_eq!(calls, 1, "the tool was called once");
    core.ok("shutdown", json!({})).await;
    let _ = module.await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "the real Gemini API, with the person's own key in HOMESM_REAL_KEYS"]
async fn gemini_answers_and_uses_a_tool() {
    let Some(k) = key("gemini-api-key-for-tests.txt", labelled("API key")) else {
        eprintln!("no Gemini key: skipped");
        return;
    };
    let fake = Fake::start(mcp).await;
    let dir = temp("online-real-gemini");
    let a = args(&dir, "online", &[]);
    let endpoint = a.endpoint.clone();
    let module = tokio::spawn(homesm_online::run(a));
    let (mut core, _) = Core::begin(&endpoint, "online").await;
    let s = core.ok("setup.start", json!({"flow": "gemini"})).await;
    let flow = s["flow_id"].clone();
    let model = s["step"]["form"]["properties"]["model"]["default"].clone();
    core.step(
        &flow,
        json!({"name": "Gemini", "key": k, "model": model, "instructions": "", "daily_limit": 10}),
    )
    .await;
    let done = core.moved(&flow).await;
    eprintln!("Gemini's set-up: {}", hide(&done["text"], &[&k]));
    assert_eq!(done["kind"], "done", "{}", hide(&done, &[&k]));
    let added = core
        .wait("inventory.changed", |p| p["added"][0]["kind"] == "ai_model")
        .await;
    let gemini = added["added"][0]["device"].as_str().unwrap().to_owned();
    let server = add_server(&mut core, &fake).await;
    plain_and_with_tools(&mut core, &gemini, &server, &[&k], "Gemini").await;
    core.ok("shutdown", json!({})).await;
    let _ = module.await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// The weather from OpenWeatherMap for London, on a plan: whether values
/// came, or what the module's health says.
async fn openweather(plan: &str) -> Option<(bool, String)> {
    let k = key("openweathermap-keys-for-test.txt", labelled("key"))?;
    let dir = temp("online-real-owm");
    let a = args(&dir, "online", &[]);
    let endpoint = a.endpoint.clone();
    let module = tokio::spawn(homesm_online::run(a));
    let (mut core, _) = Core::begin(&endpoint, "online").await;
    let s = core.ok("setup.start", json!({"flow": "openweathermap"})).await;
    let flow = s["flow_id"].clone();
    let step = core
        .step(
            &flow,
            json!({"name": "Weather", "location": "51.5169, -0.1342", "time_zone": "Europe/London", "key": k, "plan": plan}),
        )
        .await;
    assert_eq!(step["kind"], "done", "{}", hide(&step, &[&k]));
    let added = core.wait("inventory.changed", |p| p.get("added").is_some()).await;
    let weather = added["added"][0]["device"].as_str().unwrap().to_owned();
    let until = tokio::time::Instant::now() + Duration::from_secs(30);
    let outcome = loop {
        let now = core
            .seen("values.changed")
            .into_iter()
            .find_map(|p| homesm_oauth::testing::reading(&p, &weather, "now", "temperature").cloned());
        if let Some(r) = now {
            let tomorrow = core.seen("values.changed").into_iter().find_map(|p| {
                homesm_oauth::testing::reading(&p, &weather, "tomorrow", "temperature_max").cloned()
            });
            break (
                true,
                format!(
                    "now {}, tomorrow's highest {}",
                    r["data"],
                    tomorrow.map_or(Value::Null, |t| t["data"].clone())
                ),
            );
        }
        if let Some(h) = core
            .seen("health.changed")
            .into_iter()
            .rev()
            .find(|h| h["detail"].as_str().is_some_and(|d| d.contains("OpenWeather")))
        {
            break (false, hide(h["detail"].as_str().unwrap_or(""), &[&k]));
        }
        if tokio::time::Instant::now() > until {
            break (false, "no values and nothing in the health within 30 s".into());
        }
        core.settle(500).await;
    };
    core.ok("shutdown", json!({})).await;
    let _ = module.await;
    let _ = std::fs::remove_dir_all(&dir);
    Some(outcome)
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "the real OpenWeatherMap, with the person's own key in HOMESM_REAL_KEYS"]
async fn openweathermap_gives_the_free_forecast() {
    let Some((ok, said)) = openweather("free").await else {
        eprintln!("no OpenWeatherMap key: skipped");
        return;
    };
    eprintln!("OpenWeatherMap, the free 5-day forecast: {said}");
    assert!(ok, "{said}");
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "the real OpenWeatherMap, with the person's own key in HOMESM_REAL_KEYS"]
async fn openweathermap_one_call_with_this_key() {
    let Some((ok, said)) = openweather("one_call").await else {
        eprintln!("no OpenWeatherMap key: skipped");
        return;
    };
    // A key without the One Call subscription is refused (401), which the
    // module says in its health: either is the right behaviour.
    eprintln!(
        "OpenWeatherMap, One Call 3.0: {}: {said}",
        if ok { "values" } else { "no values" }
    );
    assert!(ok || said.contains("refused the key"), "{said}");
}

/// The MCP project's own test server ("everything", Streamable HTTP) at
/// `HOMESM_REAL_MCP_URL`, asked through a model: its tools listed, `echo`
/// called with what the model writes. Its schemas carry `$schema`, as many
/// servers' do.
async fn reference_server(model_flow: &str, file: &str, pick: impl Fn(&str) -> Option<String>, who: &str) {
    let (Ok(url), Some(k)) = (std::env::var("HOMESM_REAL_MCP_URL"), key(file, pick)) else {
        eprintln!("{who}: no HOMESM_REAL_MCP_URL or no key: skipped");
        return;
    };
    let dir = temp("online-real-mcp");
    let a = args(&dir, "online", &[]);
    let endpoint = a.endpoint.clone();
    let module = tokio::spawn(homesm_online::run(a));
    let (mut core, _) = Core::begin(&endpoint, "online").await;
    let s = core.ok("setup.start", json!({"flow": model_flow})).await;
    let flow = s["flow_id"].clone();
    let model = s["step"]["form"]["properties"]["model"]["default"].clone();
    core.step(
        &flow,
        json!({"name": who, "key": k, "model": model, "instructions": "", "daily_limit": 10}),
    )
    .await;
    let done = core.moved(&flow).await;
    assert_eq!(done["kind"], "done", "{}", hide(&done, &[&k]));
    let added = core
        .wait("inventory.changed", |p| p["added"][0]["kind"] == "ai_model")
        .await;
    let ai = added["added"][0]["device"].as_str().unwrap().to_owned();

    let s = core.ok("setup.start", json!({"flow": "mcp_server"})).await;
    let flow = s["flow_id"].clone();
    core.step(
        &flow,
        json!({"name": "Everything", "url": url, "header_name": "", "header_value": ""}),
    )
    .await;
    let done = core.moved(&flow).await;
    eprintln!("{who}, the reference server added: {}", done["text"]);
    assert_eq!(done["kind"], "done", "{done}");
    assert!(done["text"].as_str().unwrap_or("").contains("echo"), "{done}");
    let added = core
        .wait("inventory.changed", |p| p["added"][0]["kind"] == "mcp_server")
        .await;
    let server = added["added"][0]["device"].as_str().unwrap().to_owned();
    let o = ask(
        &mut core,
        &ai,
        json!({"prompt": "Call the echo tool with the message 'pelican 42', then tell me exactly what it returned.", "tools": server}),
    )
    .await;
    eprintln!("{who}, the reference server's echo: {}", hide(&o, &[&k]));
    assert_eq!(o["state"], "confirmed", "{}", hide(&o, &[&k]));
    assert!(
        o["result"]["answer"]
            .as_str()
            .unwrap_or("")
            .contains("pelican 42"),
        "{}",
        hide(&o, &[&k])
    );
    assert!(
        o["evidence"].as_str().unwrap_or("").contains(": echo"),
        "{}",
        hide(&o, &[&k])
    );
    core.ok("shutdown", json!({})).await;
    let _ = module.await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "the real Anthropic API and the MCP reference server at HOMESM_REAL_MCP_URL"]
async fn claude_uses_the_reference_mcp_server() {
    reference_server(
        "ai",
        "claude-api-key-for-tests.txt",
        |l| l.starts_with("sk-ant-").then(|| l.to_owned()),
        "Claude",
    )
    .await;
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "the real Gemini API and the MCP reference server at HOMESM_REAL_MCP_URL"]
async fn gemini_uses_the_reference_mcp_server() {
    reference_server(
        "gemini",
        "gemini-api-key-for-tests.txt",
        labelled("API key"),
        "Gemini",
    )
    .await;
}
