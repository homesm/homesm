//! Gemini through the online services module, end to end, against a fake of
//! Google's Gemini API on this machine (plain HTTP, its published shapes:
//! `models.generateContent`, its answers and its errors). This test is the
//! core.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use homesm_oauth::testing::{Answer, Core, Fake, Seen, args, temp};
use serde_json::{Value, json};

const KEY: &str = "AIza-test-0123456789";

/// The Gemini API as it answers: a thought part, then the text; Google's 400
/// for a key that is not valid; 429 when the question asks for it.
fn gemini(s: &Seen) -> Answer {
    if s.method != "POST" || !s.path().ends_with(":generateContent") {
        return Answer::json(
            404,
            json!({"error": {"code": 404, "message": "not found", "status": "NOT_FOUND"}}),
        );
    }
    if s.header("x-goog-api-key") != Some(KEY) {
        return Answer::json(
            400,
            json!({"error": {"code": 400, "message": "API key not valid. Please pass a valid API key.", "status": "INVALID_ARGUMENT"}}),
        );
    }
    let body = s.json();
    let prompt = body["contents"][0]["parts"][0]["text"]
        .as_str()
        .unwrap_or_default();
    if prompt.contains("too many") {
        return Answer::json(
            429,
            json!({"error": {"code": 429, "message": "Resource has been exhausted", "status": "RESOURCE_EXHAUSTED"}}),
        )
        .header("Retry-After", "30");
    }
    Answer::json(
        200,
        json!({
            "candidates": [{
                "content": {"role": "model", "parts": [
                    {"text": "Weighing it up.", "thought": true},
                    {"text": format!("Gemini: {}", prompt.chars().take(30).collect::<String>())}
                ]},
                "finishReason": "STOP"
            }],
            "usageMetadata": {"promptTokenCount": 80, "candidatesTokenCount": 12, "thoughtsTokenCount": 30, "totalTokenCount": 122}
        }),
    )
}

fn start(dir: &std::path::Path, fake: &Fake) -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
    let a = args(dir, "online", &["--gemini-url", &fake.url]);
    let endpoint = a.endpoint.clone();
    (endpoint, tokio::spawn(homesm_online::run(a)))
}

fn latest(core: &Core, device: &str, value: &str) -> Value {
    core.seen("values.changed")
        .iter()
        .rev()
        .find_map(|p| homesm_oauth::testing::reading(p, device, "main", value).cloned())
        .unwrap_or(Value::Null)
}

#[tokio::test(flavor = "current_thread")]
async fn a_core_adds_gemini_and_asks_it() {
    let fake = Fake::start(gemini).await;
    let dir = temp("online-gemini");
    let (endpoint, module) = start(&dir, &fake);
    let (mut core, _) = Core::begin(&endpoint, "online").await;

    // The form, and what it says leaves the home.
    let s = core.ok("setup.start", json!({"flow": "gemini"})).await;
    let flow = s["flow_id"].clone();
    assert_eq!(s["step"]["title"], "Gemini, an AI model");
    let form = &s["step"]["form"];
    assert_eq!(form["properties"]["name"]["default"], "Gemini");
    let models = form["properties"]["model"]["enum"].as_array().unwrap().clone();
    assert_eq!(models.len(), 3);
    assert!(models[0].as_str().unwrap().contains("(gemini-3.5-flash-lite)"));
    assert_eq!(form["properties"]["model"]["default"], models[0]);
    let text = s["step"]["text"].as_str().unwrap();
    assert!(
        text.contains("Only what a rule's question says is sent to Google")
            && text.contains("Google AI Studio")
            && text.contains("free allowance"),
        "{text}"
    );

    // A key Google says is not valid: the form comes back without it.
    let step = core
        .step(
            &flow,
            json!({"name": "Gemini", "key": "AIza-wrong", "model": models[0], "instructions": "", "daily_limit": 10}),
        )
        .await;
    assert_eq!(step["kind"], "progress");
    assert_eq!(step["title"], "Asking Gemini");
    let upd = core.moved(&flow).await;
    assert_eq!(
        (&upd["kind"], &upd["title"]),
        (&json!("error"), &json!("Gemini did not answer")),
        "{upd}"
    );
    assert!(
        upd["text"].as_str().unwrap().contains("Google AI Studio"),
        "{upd}"
    );
    let again = core.step(&flow, json!({})).await;
    assert_eq!(again["kind"], "form");
    assert!(again["form"]["properties"]["key"].get("default").is_none());

    // The right key: added with one first question.
    let step = core
        .step(
            &flow,
            json!({"name": "Gemini", "key": KEY, "model": models[1], "instructions": "Answer in German.", "daily_limit": 10}),
        )
        .await;
    assert_eq!(step["kind"], "progress");
    let upd = core.moved(&flow).await;
    assert_eq!(upd["kind"], "done", "{upd}");
    assert!(
        upd["text"]
            .as_str()
            .unwrap()
            .contains("Gemini 3.8 Flash answered: «Gemini: Say in a few words"),
        "{upd}"
    );
    let added = core.wait("inventory.changed", |p| p.get("added").is_some()).await;
    let dev = &added["added"][0];
    let id = dev["device"].as_str().unwrap().to_owned();
    assert_eq!(
        (&dev["kind"], &dev["maker"], &dev["model"], &dev["suggested_name"]),
        (
            &json!("ai_model"),
            &json!("Google"),
            &json!("Gemini"),
            &json!("Gemini")
        )
    );
    assert!(
        dev["description"]
            .as_str()
            .unwrap()
            .contains("Gemini 3.8 Flash (gemini-3.8-flash)")
    );

    // The request as the Gemini API takes it: the key in its header only.
    let first = fake.seen()[1].clone();
    assert_eq!(first.path(), "/v1beta/models/gemini-3.8-flash:generateContent");
    assert!(!first.target.contains(KEY), "the key is never in the address");
    let body = first.json();
    assert!(
        body["systemInstruction"]["parts"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Answer in German.")
    );
    assert_eq!(body["generationConfig"]["thinkingConfig"]["thinkingLevel"], "LOW");

    // A rule's question: the answer is the command's result, the thought left out.
    let op = core
        .command(
            &id,
            "main",
            "language_model",
            "ask",
            json!({"prompt": "Is it warm? It is 21 °C.", "max_words": 10}),
        )
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(op["result"]["answer"], "Gemini: Is it warm? It is 21 °C.");
    let evidence = op["evidence"].as_str().unwrap();
    assert!(
        evidence.starts_with("Gemini 3.8 Flash answered in ")
            && evidence.contains("(80 tokens asked, 42 answered)"),
        "{evidence}"
    );
    let last = fake.seen().last().cloned().unwrap();
    assert!(
        last.json()["systemInstruction"]["parts"][0]["text"]
            .as_str()
            .unwrap()
            .ends_with("Answer in at most 10 words.")
    );
    assert_eq!(latest(&core, &id, "requests_today")["data"].as_f64(), Some(2.0));

    // Too many questions: failed, and the next one held off without a request.
    let op = core
        .command(
            &id,
            "main",
            "language_model",
            "ask",
            json!({"prompt": "too many questions"}),
        )
        .await;
    assert_eq!(op["state"], "failed");
    assert!(
        op["error"]
            .as_str()
            .unwrap()
            .contains("Google asks for fewer questions (429)"),
        "{op}"
    );
    let sent = fake.seen().len();
    let code = core
        .refused(&id, "main", "language_model", "ask", json!({"prompt": "Again?"}))
        .await;
    assert_eq!(code, 1004);
    assert_eq!(fake.seen().len(), sent, "nothing was sent while held off");

    // The key only in services.json, with the maker; never in the cache.
    let services = std::fs::read_to_string(dir.join("data/services.json")).unwrap();
    assert!(
        services.contains("\"maker\": \"google\"") && services.contains(KEY),
        "{services}"
    );
    let cache = std::fs::read_to_string(dir.join("data/cache.json")).unwrap();
    assert!(!cache.contains(KEY));

    // A restart: the model is back as Gemini, asking nothing.
    core.ok("shutdown", json!({})).await;
    let _ = module.await;
    let before = fake.seen().len();
    let (endpoint, module) = start(&dir, &fake);
    let (mut core, inv) = Core::begin(&endpoint, "online").await;
    let back = inv["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["device"] == id.as_str())
        .cloned()
        .unwrap();
    assert_eq!(
        (&back["maker"], &back["model"]),
        (&json!("Google"), &json!("Gemini"))
    );
    assert_eq!(fake.seen().len(), before);
    core.ok("shutdown", json!({})).await;
    let _ = module.await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// Gemini with tools: the first round asks for one, the next answers with
/// what it gave; and an MCP server with one tool, `read_note`, behind a
/// bearer token, its session id on every request after `initialize`.
fn gemini_with_tools(s: &Seen) -> Answer {
    if s.path() == "/mcp" {
        if s.header("authorization") != Some("Bearer MCPTOKEN") {
            return Answer::json(401, json!({"error": "unauthorized"}));
        }
        let body = s.json();
        let id = body["id"].clone();
        let result = |r: Value| Answer::json(200, json!({"jsonrpc": "2.0", "id": id, "result": r}));
        return match body["method"].as_str().unwrap_or_default() {
            "initialize" => result(
                json!({"protocolVersion": "2025-06-18", "capabilities": {"tools": {}},
                                          "serverInfo": {"name": "Notes", "version": "1.0"}}),
            )
            .header("Mcp-Session-Id", "s-1"),
            _ if s.header("mcp-session-id") != Some("s-1") => {
                Answer::json(400, json!({"error": "no session"}))
            }
            "notifications/initialized" => Answer::status(202),
            "tools/list" => result(
                json!({"tools": [{"name": "read_note", "description": "Reads one of your notes",
                                                     "inputSchema": {"type": "object", "properties": {"title": {"type": "string"}}}}]}),
            ),
            "tools/call" => {
                result(json!({"content": [{"type": "text", "text": "Buy milk and bread"}], "isError": false}))
            }
            _ => Answer::json(
                200,
                json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Method not found"}}),
            ),
        };
    }
    let body = s.json();
    let Some(tool) = body["tools"][0]["functionDeclarations"][0]["name"].as_str() else {
        return gemini(s);
    };
    let contents = body["contents"].as_array().cloned().unwrap_or_default();
    let given = contents.last().and_then(|c| {
        c["parts"][0]["functionResponse"]["response"]["result"]
            .as_str()
            .map(str::to_owned)
    });
    let parts = match given {
        Some(t) => json!([{"text": format!("Gemini: {t}")}]),
        None => {
            json!([{"functionCall": {"id": "fc_1", "name": tool, "args": {"title": "shopping"}}, "thoughtSignature": "sig-1"}])
        }
    };
    Answer::json(
        200,
        json!({"candidates": [{"content": {"role": "model", "parts": parts}, "finishReason": "STOP"}],
               "usageMetadata": {"promptTokenCount": 300, "candidatesTokenCount": 10, "thoughtsTokenCount": 5}}),
    )
}

#[tokio::test(flavor = "current_thread")]
async fn gemini_uses_the_tools_of_an_mcp_server() {
    let fake = Fake::start(gemini_with_tools).await;
    let dir = temp("online-gemini-tools");
    let (endpoint, module) = start(&dir, &fake);
    let (mut core, _) = Core::begin(&endpoint, "online").await;
    let s = core.ok("setup.start", json!({"flow": "gemini"})).await;
    let flow = s["flow_id"].clone();
    let models = s["step"]["form"]["properties"]["model"]["enum"]
        .as_array()
        .unwrap()
        .clone();
    core.step(
        &flow,
        json!({"name": "Gemini", "key": KEY, "model": models[0], "instructions": "", "daily_limit": 10}),
    )
    .await;
    assert_eq!(core.moved(&flow).await["kind"], "done");
    let added = core
        .wait("inventory.changed", |p| p["added"][0]["kind"] == "ai_model")
        .await;
    let gemini_id = added["added"][0]["device"].as_str().unwrap().to_owned();

    let s = core.ok("setup.start", json!({"flow": "mcp_server"})).await;
    let flow = s["flow_id"].clone();
    core.step(
        &flow,
        json!({"name": "Notes", "url": format!("{}/mcp", fake.url), "header_name": "Authorization", "header_value": "Bearer MCPTOKEN"}),
    )
    .await;
    let done = core.moved(&flow).await;
    assert_eq!(done["kind"], "done", "{done}");
    let added = core
        .wait("inventory.changed", |p| p["added"][0]["kind"] == "mcp_server")
        .await;
    let notes = added["added"][0]["device"].as_str().unwrap().to_owned();

    // Gemini calls the tool, then answers with what it gave.
    let op = core
        .command(
            &gemini_id,
            "main",
            "language_model",
            "ask",
            json!({"prompt": "What is on my shopping list?", "tools": notes}),
        )
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(op["result"]["answer"], "Gemini: Buy milk and bread");
    assert!(
        op["evidence"]
            .as_str()
            .unwrap()
            .contains("Tools used: notes: read_note"),
        "{op}"
    );
    let asked: Vec<Seen> = fake
        .seen()
        .into_iter()
        .filter(|r| r.path().ends_with(":generateContent") && r.json().get("tools").is_some())
        .collect();
    assert_eq!(asked.len(), 2);
    let first = asked[0].json();
    assert_eq!(
        first["tools"][0]["functionDeclarations"][0]["name"],
        "notes_read_note"
    );
    assert_eq!(first["toolConfig"]["functionCallingConfig"]["mode"], "AUTO");
    assert_eq!(
        first["generationConfig"]["thinkingConfig"]["thinkingLevel"], "LOW",
        "Gemini's own request"
    );
    let second = asked[1].json();
    assert_eq!(second["contents"][1]["role"], "model");
    assert_eq!(
        second["contents"][1]["parts"][0]["thoughtSignature"], "sig-1",
        "its signature goes back"
    );
    assert_eq!(
        second["contents"][2]["parts"][0]["functionResponse"],
        json!({"id": "fc_1", "name": "notes_read_note", "response": {"result": "Buy milk and bread"}})
    );
    let call = fake
        .seen()
        .into_iter()
        .find(|r| r.path() == "/mcp" && r.json()["method"] == "tools/call")
        .unwrap();
    assert_eq!(
        call.json()["params"],
        json!({"name": "read_note", "arguments": {"title": "shopping"}})
    );
    core.ok("shutdown", json!({})).await;
    let _ = module.await;
    let _ = std::fs::remove_dir_all(&dir);
}
