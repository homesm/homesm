//! MCP servers of the person's own, over HTTP: the client side of the Model
//! Context Protocol's Streamable HTTP transport, as far as an AI model's
//! tools need it. A session is opened (`initialize`, then
//! `notifications/initialized`), its tools are listed (`tools/list`, page
//! by page) and called (`tools/call`). Every message is a JSON-RPC request
//! POSTed to the server's one address; the answer comes as JSON or as a
//! short event stream that holds it. The server's session id, when it gives
//! one, goes with every later request, with the protocol version agreed.
//!
//! Nothing here knows any AI model: the tools are given as name,
//! description and input schema, and a call's result as text.

use std::time::Duration;

use homesm_modkit::https as http;
use serde_json::{Value, json};

/// The protocol version asked for; the server may answer with another it
/// speaks, which is then used.
pub const PROTOCOL: &str = "2025-06-18";
/// Versions this client speaks.
const SPOKEN: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26"];
/// Tools of one server at most.
pub const MAX_TOOLS: usize = 64;
/// Pages of `tools/list` at most.
const MAX_PAGES: usize = 8;
/// One answer of a server at most.
pub const BODY_LIMIT: usize = 1024 * 1024;
/// A tool's description and input schema as offered, at most.
pub const MAX_DESCRIPTION: usize = 1000;
pub const MAX_SCHEMA: usize = 8 * 1024;
/// What a tool's result gives the model, at most (characters).
pub const MAX_RESULT: usize = 8000;
/// One request to a server at most.
pub const TIMEOUT: Duration = Duration::from_secs(20);

/// A header the server asks for, such as `Authorization: Bearer …`. Its
/// value is a secret.
#[derive(Clone, PartialEq)]
pub struct Header {
    pub name: String,
    pub value: String,
}

impl std::fmt::Debug for Header {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Header({}: …)", self.name)
    }
}

/// A tool as the server describes it.
#[derive(Debug, Clone, PartialEq)]
pub struct Tool {
    pub name: String,
    pub description: String,
    /// A JSON Schema of its arguments (an object).
    pub schema: Value,
}

/// A tool's result: its text, and whether the tool said it failed.
#[derive(Debug, Clone, PartialEq)]
pub struct Called {
    pub text: String,
    pub error: bool,
}

/// An open session with one server.
#[derive(Debug, Clone)]
pub struct Session {
    url: String,
    header: Option<Header>,
    id: Option<String>,
    version: String,
    /// The version is agreed: it goes with every request after `initialize`.
    agreed: bool,
    next: u64,
    /// The server's name and version, as it says.
    pub server: String,
}

fn shortened(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// The JSON-RPC answer with this id, from a JSON body or an event stream.
pub fn answer_of(r: &http::Response, id: u64) -> Result<Value, String> {
    let text = String::from_utf8_lossy(&r.body);
    let is_stream = r
        .header("content-type")
        .is_some_and(|t| t.to_ascii_lowercase().starts_with("text/event-stream"));
    let mut found = Vec::new();
    if is_stream {
        // Events are separated by a blank line; an event's data is its
        // `data:` lines joined.
        for event in text.replace("\r\n", "\n").split("\n\n") {
            let data: Vec<&str> = event
                .lines()
                .filter_map(|l| l.strip_prefix("data:"))
                .map(|l| l.strip_prefix(' ').unwrap_or(l))
                .collect();
            if let Ok(v) = serde_json::from_str::<Value>(&data.join("\n")) {
                found.push(v);
            }
        }
    } else {
        match serde_json::from_str::<Value>(text.trim()) {
            Ok(Value::Array(a)) => found.extend(a),
            Ok(v) => found.push(v),
            Err(_) => return Err("the server's answer is not JSON".into()),
        }
    }
    let msg = found
        .into_iter()
        .find(|m| m["id"].as_u64() == Some(id))
        .ok_or("the server's answer has no reply to the request")?;
    if let Some(e) = msg.get("error") {
        return Err(format!(
            "the server answered with an error {}: {}",
            e["code"].as_i64().unwrap_or(0),
            shortened(e["message"].as_str().unwrap_or("no message"), 200)
        ));
    }
    Ok(msg["result"].clone())
}

fn status_error(r: &http::Response) -> String {
    match r.status {
        401 | 403 => format!(
            "the server refused the request (HTTP {}); it may need another header, or sign-in, which HomeSM does not do",
            r.status
        ),
        404 => "the server has no MCP endpoint at this address (404)".into(),
        s => format!("the server answered HTTP {s}"),
    }
}

impl Session {
    fn post(&self, body: &Value) -> http::Request {
        let mut req = http::Request::post(self.url.clone(), BODY_LIMIT)
            .private()
            .json(body)
            .accept("application/json, text/event-stream")
            .timeout(TIMEOUT);
        if let Some(h) = &self.header {
            req = req.header(h.name.clone(), h.value.clone());
        }
        if let Some(id) = &self.id {
            req = req.header("mcp-session-id", id.clone());
        }
        if self.agreed {
            req = req.header("mcp-protocol-version", self.version.clone());
        }
        req
    }

    async fn call_rpc(
        &mut self,
        client: &http::Client,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        let id = self.next;
        self.next += 1;
        let body = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let r = client.send(&self.post(&body)).await?;
        if !(200..300).contains(&r.status) {
            return Err(status_error(&r));
        }
        answer_of(&r, id)
    }

    /// Opens a session: `initialize`, then `notifications/initialized`.
    pub async fn open(client: &http::Client, url: &str, header: Option<Header>) -> Result<Session, String> {
        let mut s = Session {
            url: url.to_owned(),
            header,
            id: None,
            version: PROTOCOL.to_owned(),
            agreed: false,
            next: 1,
            server: String::new(),
        };
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": PROTOCOL,
            "capabilities": {},
            "clientInfo": {"name": "homesm", "version": env!("CARGO_PKG_VERSION")}
        }});
        s.next = 2;
        let r = client.send(&s.post(&body)).await?;
        if !(200..300).contains(&r.status) {
            return Err(status_error(&r));
        }
        s.id = r.header("mcp-session-id").map(str::to_owned);
        let result = answer_of(&r, 1)?;
        let version = result["protocolVersion"].as_str().unwrap_or(PROTOCOL);
        if !SPOKEN.contains(&version) {
            return Err(format!("the server speaks MCP {version}, which HomeSM does not"));
        }
        if result["capabilities"].get("tools").is_none() {
            return Err("the server offers no tools".into());
        }
        s.version = version.to_owned();
        s.agreed = true;
        s.server = shortened(
            format!(
                "{} {}",
                result["serverInfo"]["name"].as_str().unwrap_or("MCP server"),
                result["serverInfo"]["version"].as_str().unwrap_or("")
            )
            .trim(),
            100,
        );
        let note = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        let r = client.send(&s.post(&note)).await?;
        if !(200..300).contains(&r.status) {
            return Err(status_error(&r));
        }
        Ok(s)
    }

    /// The server's tools, at most [`MAX_TOOLS`], page by page.
    pub async fn tools(&mut self, client: &http::Client) -> Result<Vec<Tool>, String> {
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let params = match &cursor {
                Some(c) => json!({"cursor": c}),
                None => json!({}),
            };
            let result = self.call_rpc(client, "tools/list", params).await?;
            for t in result["tools"].as_array().into_iter().flatten() {
                let Some(name) = t["name"].as_str().filter(|n| !n.is_empty() && n.len() <= 128) else {
                    continue;
                };
                let schema = match &t["inputSchema"] {
                    Value::Object(o) if o.get("type").and_then(Value::as_str) == Some("object") => {
                        Value::Object(o.clone())
                    }
                    _ => json!({"type": "object"}),
                };
                if schema.to_string().len() > MAX_SCHEMA {
                    continue;
                }
                out.push(Tool {
                    name: name.to_owned(),
                    description: shortened(
                        t["description"].as_str().or(t["title"].as_str()).unwrap_or(""),
                        MAX_DESCRIPTION,
                    ),
                    schema,
                });
                if out.len() >= MAX_TOOLS {
                    return Ok(out);
                }
            }
            match result["nextCursor"].as_str() {
                Some(c) if !c.is_empty() => cursor = Some(c.to_owned()),
                _ => break,
            }
        }
        Ok(out)
    }

    /// Calls a tool. A tool that says it failed is a result too, which the
    /// model reads; an error of the protocol or the connection is not.
    pub async fn call(
        &mut self,
        client: &http::Client,
        name: &str,
        arguments: Value,
    ) -> Result<Called, String> {
        let arguments = match arguments {
            Value::Object(o) => Value::Object(o),
            _ => json!({}),
        };
        let result = self
            .call_rpc(
                client,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )
            .await?;
        let mut parts = Vec::new();
        for c in result["content"].as_array().into_iter().flatten() {
            match c["type"].as_str() {
                Some("text") => parts.push(c["text"].as_str().unwrap_or("").to_owned()),
                Some("resource") => {
                    if let Some(t) = c["resource"]["text"].as_str() {
                        parts.push(t.to_owned());
                    }
                }
                Some(other) => parts.push(format!("[{other} left out]")),
                None => {}
            }
        }
        if parts.is_empty()
            && let Some(s) = result.get("structuredContent")
        {
            parts.push(s.to_string());
        }
        Ok(Called {
            text: shortened(parts.join("\n").trim(), MAX_RESULT),
            error: result["isError"].as_bool().unwrap_or(false),
        })
    }
}

/// A name for a tool that the AI model sees: letters, digits and `_`,
/// at most 64 characters, the server's short name first so that two
/// servers' tools of one name stay apart.
pub fn offered_name(prefix: &str, tool: &str, taken: &[String]) -> String {
    let clean = |s: &str| -> String {
        s.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    };
    let base: String = format!("{}_{}", clean(prefix), clean(tool))
        .chars()
        .take(60)
        .collect();
    let mut name = base.clone();
    let mut n = 2;
    while taken.contains(&name) {
        name = format!("{base}_{n}");
        n += 1;
    }
    name
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn response(content_type: &str, body: &str) -> http::Response {
        http::Response {
            status: 200,
            headers: vec![("content-type", content_type.to_owned())],
            body: body.as_bytes().to_vec(),
        }
    }

    #[test]
    fn answers_come_as_json_or_as_events() {
        let r = response(
            "application/json",
            r#"{"jsonrpc":"2.0","id":3,"result":{"tools":[]}}"#,
        );
        assert_eq!(answer_of(&r, 3).unwrap(), json!({"tools": []}));
        let r = response(
            "text/event-stream",
            "event: message\r\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\r\n\r\nevent: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":4,\ndata: \"result\":{\"ok\":true}}\n\n",
        );
        assert_eq!(answer_of(&r, 4).unwrap(), json!({"ok": true}));
        let r = response(
            "application/json",
            r#"{"jsonrpc":"2.0","id":5,"error":{"code":-32602,"message":"Unknown tool"}}"#,
        );
        assert!(answer_of(&r, 5).unwrap_err().contains("Unknown tool"));
        assert!(answer_of(&r, 6).is_err());
    }

    #[test]
    fn names_the_model_sees_stay_apart() {
        let taken = vec!["files_read_file".to_owned()];
        assert_eq!(offered_name("files", "read-file", &[]), "files_read_file");
        assert_eq!(offered_name("files", "read.file", &taken), "files_read_file_2");
        assert!(offered_name("x", &"a".repeat(100), &[]).len() <= 64);
        assert_eq!(
            format!(
                "{:?}",
                Header {
                    name: "authorization".into(),
                    value: "Bearer S".into()
                }
            ),
            "Header(authorization: …)"
        );
    }
}
