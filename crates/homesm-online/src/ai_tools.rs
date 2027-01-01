//! A question to an AI model with tools of the person's MCP servers
//! ([`crate::mcp`]). The conversation and its rounds are the same for every
//! model: the question; then, as long as the model asks for tools and the
//! bounds allow, the model's turn as it gave it and the tools' results;
//! then its answer. What differs per model is only how tools are offered
//! and asked for, so each model's own request (its key, model, system
//! instruction and limits, as `ai.rs` and `gemini.rs` write them) is taken
//! as it is and given the conversation and the tools: Claude's `tools` and
//! `tool_use`, Gemini's `functionDeclarations` and `functionCall`. The last
//! answer is read by the model's own code, as an answer without tools is.

use std::time::Duration;

use homesm_modkit::https as http;
use serde_json::{Value, json};
use tokio::time::Instant;

use crate::mcp;

/// Servers one question may use.
pub const MAX_SERVERS: usize = 4;
/// Tools offered to the model at most, of all its servers.
pub const MAX_OFFERED: usize = 128;
/// Rounds of tool calls in one question; the round after the last offers
/// no tools, so that the model answers.
pub const MAX_ROUNDS: usize = 6;
/// Tool calls in one question at most.
pub const MAX_CALLS: usize = 16;

/// A server a question may use.
#[derive(Debug, Clone)]
pub struct Server {
    /// Its name, which its tools' names begin with for the model.
    pub name: String,
    pub url: String,
    pub header: Option<mcp::Header>,
}

/// A tool as the model is offered it.
#[derive(Debug, Clone)]
pub struct Offered {
    pub name: String,
    pub server: usize,
    pub tool: mcp::Tool,
}

/// One turn of the conversation.
#[derive(Debug, Clone, PartialEq)]
pub enum Turn {
    Question(String),
    /// The model's own turn, as it gave it (Claude's content blocks,
    /// Gemini's parts, with their thinking and signatures).
    Model(Value),
    Results(Vec<Outcome>),
}

/// A tool the model asks for.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub id: String,
    pub name: String,
    pub input: Value,
}

/// What a tool gave, for the model.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub id: String,
    pub name: String,
    pub text: String,
    pub error: bool,
}

/// What the model said in a round.
#[derive(Debug, Clone, PartialEq)]
pub enum Said {
    /// It asks for tools, and was billed these tokens for the round.
    Calls {
        turn: Value,
        calls: Vec<Call>,
        input_tokens: u64,
        output_tokens: u64,
    },
    /// An answer, a refusal or an error: read by the model's own code.
    Final,
}

/// How a model is offered tools and asks for them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// Anthropic's Messages API.
    Claude,
    /// Google's Gemini API (`generateContent`).
    Gemini,
}

fn edit_body(mut req: http::Request, f: impl FnOnce(&mut Value)) -> http::Request {
    if let Some((ty, bytes)) = req.body.take() {
        let mut v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        f(&mut v);
        req.body = Some((ty, serde_json::to_vec(&v).unwrap_or(bytes)));
    }
    req
}

impl Style {
    /// The model's own request for a question, given the conversation so
    /// far and the tools; `last` offers none, so that it answers.
    pub fn request(
        self,
        base: http::Request,
        convo: &[Turn],
        tools: &[Offered],
        last: bool,
    ) -> http::Request {
        edit_body(base, |body| match self {
            Style::Claude => {
                let messages: Vec<Value> = convo
                    .iter()
                    .map(|t| match t {
                        Turn::Question(q) => json!({"role": "user", "content": q}),
                        Turn::Model(content) => json!({"role": "assistant", "content": content}),
                        Turn::Results(rs) => json!({"role": "user", "content": rs.iter().map(|r| json!({
                            "type": "tool_result", "tool_use_id": r.id, "content": r.text, "is_error": r.error
                        })).collect::<Vec<_>>()}),
                    })
                    .collect();
                body["messages"] = json!(messages);
                if !tools.is_empty() {
                    body["tools"] = json!(tools
                        .iter()
                        .map(|o| json!({"name": o.name, "description": o.tool.description, "input_schema": o.tool.schema}))
                        .collect::<Vec<_>>());
                    body["tool_choice"] = json!({"type": if last { "none" } else { "auto" }});
                }
            }
            Style::Gemini => {
                let contents: Vec<Value> = convo
                    .iter()
                    .map(|t| match t {
                        Turn::Question(q) => json!({"role": "user", "parts": [{"text": q}]}),
                        Turn::Model(parts) => json!({"role": "model", "parts": parts}),
                        Turn::Results(rs) => json!({"role": "user", "parts": rs.iter().map(|r| {
                            let response = if r.error { json!({"error": r.text}) } else { json!({"result": r.text}) };
                            json!({"functionResponse": {"id": r.id, "name": r.name, "response": response}})
                        }).collect::<Vec<_>>()}),
                    })
                    .collect();
                body["contents"] = json!(contents);
                if !tools.is_empty() {
                    body["tools"] = json!([{"functionDeclarations": tools
                        .iter()
                        .map(|o| json!({"name": o.name, "description": o.tool.description, "parametersJsonSchema": o.tool.schema}))
                        .collect::<Vec<_>>()}]);
                    body["toolConfig"] =
                        json!({"functionCallingConfig": {"mode": if last { "NONE" } else { "AUTO" }}});
                }
            }
        })
    }

    /// What the model said: tool calls, or something its own code reads.
    pub fn said(self, r: &http::Response) -> Said {
        if r.status != 200 {
            return Said::Final;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&r.body) else {
            return Said::Final;
        };
        match self {
            Style::Claude => {
                if v["stop_reason"] != "tool_use" {
                    return Said::Final;
                }
                let calls: Vec<Call> = v["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|b| b["type"] == "tool_use")
                    .filter_map(|b| {
                        Some(Call {
                            id: b["id"].as_str()?.to_owned(),
                            name: b["name"].as_str()?.to_owned(),
                            input: b["input"].clone(),
                        })
                    })
                    .collect();
                if calls.is_empty() {
                    return Said::Final;
                }
                let u = &v["usage"];
                let n = |k: &str| u[k].as_u64().unwrap_or(0);
                Said::Calls {
                    turn: v["content"].clone(),
                    calls,
                    input_tokens: n("input_tokens")
                        .saturating_add(n("cache_creation_input_tokens"))
                        .saturating_add(n("cache_read_input_tokens")),
                    output_tokens: n("output_tokens"),
                }
            }
            Style::Gemini => {
                let parts = &v["candidates"][0]["content"]["parts"];
                let calls: Vec<Call> = parts
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|p| p.get("functionCall"))
                    .enumerate()
                    .filter_map(|(i, f)| {
                        Some(Call {
                            id: f["id"]
                                .as_str()
                                .map_or_else(|| format!("call_{i}"), str::to_owned),
                            name: f["name"].as_str()?.to_owned(),
                            input: f["args"].clone(),
                        })
                    })
                    .collect();
                if calls.is_empty() {
                    return Said::Final;
                }
                let u = &v["usageMetadata"];
                let n = |k: &str| u[k].as_u64().unwrap_or(0);
                Said::Calls {
                    turn: parts.clone(),
                    calls,
                    input_tokens: n("promptTokenCount"),
                    output_tokens: n("candidatesTokenCount").saturating_add(n("thoughtsTokenCount")),
                }
            }
        }
    }
}

/// What a question with tools came to.
#[derive(Debug)]
pub struct Asked {
    /// The last answer, for the model's own code to read.
    pub last: Result<http::Response, String>,
    /// Tokens of the rounds before the last.
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Requests sent to the model.
    pub requests: u32,
    /// The tools called, as "server: tool".
    pub used: Vec<String>,
    /// Servers that could not be used, and why.
    pub missing: Vec<String>,
}

/// The tools of the servers, named for the model.
pub async fn offer(
    client: &http::Client,
    servers: &[Server],
    until: Instant,
) -> (Vec<Option<mcp::Session>>, Vec<Offered>, Vec<String>) {
    let mut sessions = Vec::new();
    let mut offered: Vec<Offered> = Vec::new();
    let mut missing = Vec::new();
    for (i, s) in servers.iter().take(MAX_SERVERS).enumerate() {
        let got = tokio::time::timeout_at(until, async {
            let mut session = mcp::Session::open(client, &s.url, s.header.clone()).await?;
            let tools = session.tools(client).await?;
            Ok::<_, String>((session, tools))
        })
        .await
        .unwrap_or_else(|_| Err("it did not answer in time".into()));
        match got {
            Ok((session, tools)) => {
                for t in tools {
                    if offered.len() >= MAX_OFFERED {
                        break;
                    }
                    let taken: Vec<String> = offered.iter().map(|o| o.name.clone()).collect();
                    offered.push(Offered {
                        name: mcp::offered_name(&s.name, &t.name, &taken),
                        server: i,
                        tool: t,
                    });
                }
                sessions.push(Some(session));
            }
            Err(why) => {
                missing.push(format!("{}: {why}", s.name));
                sessions.push(None);
            }
        }
    }
    // Sessions by the server's place; a server that failed has none, and
    // none of its tools is offered.
    (sessions, offered, missing)
}

/// Asks the question with the servers' tools, round by round, until the
/// model answers or a bound is reached; `base` is the model's own request
/// for the question, `until` when the answer must have come.
pub async fn ask(
    client: &http::Client,
    style: Style,
    base: &http::Request,
    question: &str,
    servers: &[Server],
    until: Instant,
) -> Asked {
    let mut out = Asked {
        last: Err(String::new()),
        input_tokens: 0,
        output_tokens: 0,
        requests: 0,
        used: Vec::new(),
        missing: Vec::new(),
    };
    let (mut sessions, offered, missing) = offer(client, servers, until).await;
    out.missing = missing;
    let mut convo = vec![Turn::Question(question.to_owned())];
    let mut calls_made = 0;
    for round in 0..=MAX_ROUNDS {
        let last = round == MAX_ROUNDS || calls_made >= MAX_CALLS;
        let req = style.request(base.clone(), &convo, &offered, last);
        let left = until.saturating_duration_since(Instant::now());
        if left < Duration::from_secs(1) {
            out.last = Err("the question took longer than its time with its tools".into());
            return out;
        }
        let wait = req.timeout.min(left);
        let req = req.timeout(wait);
        out.requests += 1;
        let r = client.send(&req).await;
        let said = match &r {
            Ok(resp) if !last => style.said(resp),
            _ => Said::Final,
        };
        let Said::Calls {
            turn,
            calls,
            input_tokens,
            output_tokens,
        } = said
        else {
            out.last = r;
            return out;
        };
        out.input_tokens = out.input_tokens.saturating_add(input_tokens);
        out.output_tokens = out.output_tokens.saturating_add(output_tokens);
        let mut results = Vec::new();
        for c in calls {
            calls_made += 1;
            let found = offered.iter().find(|o| o.name == c.name);
            let (text, error) = match found {
                _ if calls_made > MAX_CALLS => (
                    format!("not called: a question calls at most {MAX_CALLS} tools"),
                    true,
                ),
                None => (format!("there is no tool {}", c.name), true),
                Some(o) => {
                    out.used
                        .push(format!("{}: {}", servers[o.server].name, o.tool.name));
                    match sessions.get_mut(o.server).and_then(Option::as_mut) {
                        None => ("the server could not be reached".to_owned(), true),
                        Some(session) => {
                            match tokio::time::timeout_at(
                                until,
                                session.call(client, &o.tool.name, c.input.clone()),
                            )
                            .await
                            {
                                Ok(Ok(called)) => (called.text, called.error),
                                Ok(Err(why)) => (format!("the tool could not be called: {why}"), true),
                                Err(_) => ("the tool did not answer in time".to_owned(), true),
                            }
                        }
                    }
                }
            };
            results.push(Outcome {
                id: c.id,
                name: c.name,
                text,
                error,
            });
        }
        convo.push(Turn::Model(turn));
        convo.push(Turn::Results(results));
    }
    out.last = Err("the model kept asking for tools".into());
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn offered() -> Vec<Offered> {
        vec![Offered {
            name: "files_read".into(),
            server: 0,
            tool: mcp::Tool {
                name: "read".into(),
                description: "Reads a file".into(),
                schema: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
            },
        }]
    }

    fn convo() -> Vec<Turn> {
        vec![
            Turn::Question("What is in notes.txt?".into()),
            Turn::Model(
                json!([{"type": "tool_use", "id": "tu_1", "name": "files_read", "input": {"path": "notes.txt"}}]),
            ),
            Turn::Results(vec![Outcome {
                id: "tu_1".into(),
                name: "files_read".into(),
                text: "Buy milk".into(),
                error: false,
            }]),
        ]
    }

    fn body(r: &http::Request) -> Value {
        serde_json::from_slice(&r.body.as_ref().unwrap().1).unwrap()
    }

    #[test]
    fn claude_is_offered_tools_and_given_their_results() {
        let base = http::Request::post("http://a/v1/messages", 1024).json(&json!({
            "model": "claude-haiku-5-5", "max_tokens": 1024, "system": "S",
            "messages": [{"role": "user", "content": "What is in notes.txt?"}]
        }));
        let b = body(&Style::Claude.request(base.clone(), &convo(), &offered(), false));
        assert_eq!(b["model"], "claude-haiku-5-5");
        assert_eq!(b["system"], "S");
        assert_eq!(b["messages"].as_array().unwrap().len(), 3);
        assert_eq!(b["messages"][1]["role"], "assistant");
        assert_eq!(
            b["messages"][2]["content"][0],
            json!({"type": "tool_result", "tool_use_id": "tu_1", "content": "Buy milk", "is_error": false})
        );
        assert_eq!(b["tools"][0]["name"], "files_read");
        assert_eq!(
            b["tools"][0]["input_schema"]["properties"]["path"]["type"],
            "string"
        );
        assert_eq!(b["tool_choice"]["type"], "auto");
        let b = body(&Style::Claude.request(base, &convo(), &offered(), true));
        assert_eq!(b["tool_choice"]["type"], "none");

        let r = http::Response {
            status: 200,
            headers: Vec::new(),
            body: br#"{"stop_reason":"tool_use","content":[{"type":"thinking","thinking":"","signature":"s"},{"type":"tool_use","id":"tu_2","name":"files_read","input":{"path":"a"}}],"usage":{"input_tokens":300,"output_tokens":40}}"#.to_vec(),
        };
        let Said::Calls {
            turn,
            calls,
            input_tokens,
            output_tokens,
        } = Style::Claude.said(&r)
        else {
            panic!()
        };
        assert_eq!(
            turn.as_array().unwrap().len(),
            2,
            "the thinking goes back with the call"
        );
        assert_eq!(
            calls,
            vec![Call {
                id: "tu_2".into(),
                name: "files_read".into(),
                input: json!({"path": "a"})
            }]
        );
        assert_eq!((input_tokens, output_tokens), (300, 40));
        let answered = http::Response {
            status: 200,
            headers: Vec::new(),
            body: br#"{"stop_reason":"end_turn","content":[{"type":"text","text":"Milk."}]}"#.to_vec(),
        };
        assert_eq!(Style::Claude.said(&answered), Said::Final);
    }

    #[test]
    fn gemini_is_offered_functions_and_given_their_responses() {
        let base =
            http::Request::post("http://g/v1beta/models/gemini-3-flash:generateContent", 1024).json(&json!({
                "systemInstruction": {"parts": [{"text": "S"}]},
                "contents": [{"role": "user", "parts": [{"text": "What is in notes.txt?"}]}],
                "generationConfig": {"maxOutputTokens": 1024}
            }));
        let mut c = convo();
        c[1] = Turn::Model(
            json!([{"functionCall": {"id": "f1", "name": "files_read", "args": {"path": "notes.txt"}}, "thoughtSignature": "sig"}]),
        );
        c[2] = Turn::Results(vec![Outcome {
            id: "f1".into(),
            name: "files_read".into(),
            text: "Buy milk".into(),
            error: false,
        }]);
        let b = body(&Style::Gemini.request(base, &c, &offered(), false));
        assert_eq!(b["generationConfig"]["maxOutputTokens"], 1024);
        assert_eq!(b["contents"][1]["role"], "model");
        assert_eq!(b["contents"][1]["parts"][0]["thoughtSignature"], "sig");
        assert_eq!(
            b["contents"][2]["parts"][0]["functionResponse"],
            json!({"id": "f1", "name": "files_read", "response": {"result": "Buy milk"}})
        );
        assert_eq!(
            b["tools"][0]["functionDeclarations"][0]["parametersJsonSchema"]["type"],
            "object"
        );
        assert_eq!(b["toolConfig"]["functionCallingConfig"]["mode"], "AUTO");

        let r = http::Response {
            status: 200,
            headers: Vec::new(),
            body: br#"{"candidates":[{"content":{"role":"model","parts":[{"functionCall":{"name":"files_read","args":{"path":"b"}}}]}}],"usageMetadata":{"promptTokenCount":200,"candidatesTokenCount":10,"thoughtsTokenCount":5}}"#.to_vec(),
        };
        let Said::Calls {
            calls,
            input_tokens,
            output_tokens,
            ..
        } = Style::Gemini.said(&r)
        else {
            panic!()
        };
        assert_eq!(calls[0].id, "call_0");
        assert_eq!(calls[0].input, json!({"path": "b"}));
        assert_eq!((input_tokens, output_tokens), (200, 15));
    }
}
