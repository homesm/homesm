//! MCP servers of the person's own as devices of this module: kind
//! `mcp_server`, one part `main` with `mcp_tools` (how many tools, their
//! names). An AI model's question may name them (`ask`'s `tools`, the
//! module's own ids, which the core gives after checking the asker's right
//! to each); the model may then call their tools before it answers
//! ([`crate::ai_tools`]). They are kept in `mcp.json` (format 1) with their
//! address and the header they ask for, whose value is a secret. Their tools
//! are listed when one is added, when the module starts and with each
//! question that uses it: nothing is asked on a timer.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use homesm_base::{Cause, Data, Quality};
use homesm_modkit::https as http;
use homesm_protocol::{
    Availability, CommandParams, Device, Identifier, Part, PartCapability, Reading, RpcError, SetupStep,
    Step, code,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

use crate::store::Key;
use crate::{Module, ai_tools, mcp, waiting};

pub const FILE: &str = "mcp.json";
pub const FORMAT: u32 = 1;
pub const FLOW: &str = "mcp_server";
pub const CAPABILITY: &str = "mcp_tools";
/// Servers the module keeps at most.
pub const MAX_SERVERS: usize = 16;
/// What `names` keeps of the tools' names.
const MAX_NAMES: usize = 255;
/// Open set-up conversations of servers.
const MAX_FLOWS: usize = 8;
/// A set-up's check, and a listing at start, at most.
const CHECK: Duration = Duration::from_secs(30);
/// A question with tools waits at most this long, whatever its deadline.
pub const MAX_ASK: Duration = Duration::from_secs(60);

/// The header a server asks for, its value a secret.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredHeader {
    pub name: String,
    pub value: Key,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stored {
    /// The device's id in this module, `mcp_` and six letters or digits.
    pub id: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<StoredHeader>,
    /// The server's own name and version, as it says.
    #[serde(default)]
    pub server: String,
    /// Its tools' names when last listed.
    #[serde(default)]
    pub tools: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    pub format: u32,
    #[serde(default)]
    pub servers: Vec<Stored>,
}

impl Default for Kept {
    fn default() -> Kept {
        Kept {
            format: FORMAT,
            servers: Vec::new(),
        }
    }
}

/// What a server's task came back with.
pub enum Event {
    /// A set-up's check: the server's name and tools, or why not.
    Checked {
        flow: String,
        name: String,
        stored: Stored,
        result: Result<(String, Vec<String>), String>,
    },
    /// A listing at start or with a question.
    Listed {
        id: String,
        result: Result<Vec<String>, String>,
    },
    /// A question with tools has come to its last answer.
    Asked {
        id: String,
        op: String,
        cause: Cause,
        asked: i64,
        ids: Vec<String>,
        result: Box<ai_tools::Asked>,
    },
}

/// The servers while the module runs.
pub struct State {
    pub kept: Kept,
    pub broken: Option<String>,
    /// Open set-up conversations: the form's last input.
    flows: HashMap<String, Map<String, Value>>,
    pub tx: mpsc::Sender<Event>,
    pub rx: Option<mpsc::Receiver<Event>>,
    /// Servers whose tools could not be listed, and why.
    problems: BTreeMap<String, String>,
    /// What a question's operation used, for its evidence.
    notes: HashMap<String, String>,
}

impl State {
    pub fn load(dir: &Path) -> State {
        let (kept, broken) = match std::fs::read_to_string(dir.join(FILE)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => (Kept::default(), None),
            Err(e) => (Kept::default(), Some(format!("{FILE}: {e}"))),
            Ok(t) => match serde_json::from_str::<Kept>(&t) {
                Ok(k) if k.format == FORMAT => (k, None),
                Ok(k) => (
                    Kept::default(),
                    Some(format!(
                        "{FILE} has format {}; this module reads {FORMAT}",
                        k.format
                    )),
                ),
                Err(e) => (Kept::default(), Some(format!("{FILE}: {e}"))),
            },
        };
        let (tx, rx) = mpsc::channel(32);
        State {
            kept,
            broken,
            flows: HashMap::new(),
            tx,
            rx: Some(rx),
            problems: BTreeMap::new(),
            notes: HashMap::new(),
        }
    }

    pub fn has(&self, id: &str) -> bool {
        self.kept.servers.iter().any(|s| s.id == id)
    }

    pub fn has_flow(&self, flow: &str) -> bool {
        self.flows.contains_key(flow)
    }

    /// The problems the module's health shows.
    pub fn problems(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .broken
            .iter()
            .map(|b| format!("{b}; fix or remove the file, then restart the module."))
            .collect();
        out.extend(
            self.problems
                .iter()
                .map(|(id, why)| format!("The MCP server {id}: {why}.")),
        );
        out
    }

    /// What an operation's evidence adds: the tools the question used.
    pub fn note(&mut self, op: &str) -> String {
        self.notes.remove(op).unwrap_or_default()
    }

    fn save(&self, dir: &Path) {
        if self.broken.is_some() {
            return;
        }
        if let Err(e) = homesm_modkit::files::save_json(dir, FILE, &self.kept, false) {
            tracing::warn!("writing {FILE} failed: {e}");
        }
    }
}

fn header_of(s: &Stored) -> Option<mcp::Header> {
    s.header.as_ref().map(|h| mcp::Header {
        name: h.name.clone(),
        value: h.value.0.clone(),
    })
}

/// A name for a server's tools that the model sees: the server's own name,
/// short, in letters and digits.
fn short_name(s: &Stored) -> String {
    // "mcp-servers/everything 2.0.1" is "everything", "@acme/notes" "notes".
    let first = s.server.split_whitespace().next().unwrap_or("");
    let base = first.rsplit(['/', '@']).find(|p| !p.is_empty()).unwrap_or("");
    let base: String = base
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(16)
        .collect::<String>()
        .to_ascii_lowercase();
    if base.is_empty() { "mcp".into() } else { base }
}

/// Whether the address is on this machine or the home network.
fn at_home(url: &str) -> bool {
    let Ok(u) = http::parse_url(url) else { return false };
    let h = u.host.trim_start_matches('[').trim_end_matches(']');
    http::is_loopback(h)
        || h.ends_with(".local")
        || h.parse::<std::net::IpAddr>().is_ok_and(|ip| match ip {
            std::net::IpAddr::V4(v4) => v4.is_private() || v4.is_link_local(),
            std::net::IpAddr::V6(v6) => {
                (v6.segments()[0] & 0xfe00) == 0xfc00 || (v6.segments()[0] & 0xffc0) == 0xfe80
            }
        })
}

fn names_text(tools: &[String]) -> String {
    let all = tools.join(", ");
    if all.chars().count() <= MAX_NAMES {
        return all;
    }
    let mut t: String = all.chars().take(MAX_NAMES - 1).collect();
    t.push('…');
    t
}

async fn list(url: String, header: Option<mcp::Header>) -> Result<(String, Vec<String>), String> {
    let client = http::Client::new(Vec::new());
    let r = tokio::time::timeout(CHECK, async {
        let mut s = mcp::Session::open(&client, &url, header).await?;
        let tools = s.tools(&client).await?;
        Ok::<_, String>((s.server.clone(), tools.into_iter().map(|t| t.name).collect()))
    })
    .await;
    r.unwrap_or_else(|_| Err(format!("it did not answer within {} s", CHECK.as_secs())))
}

fn form(values: &Map<String, Value>, error: Option<String>) -> Step {
    let given = |k: &str, d: Value| values.get(k).cloned().unwrap_or(d);
    Step::form(
        "Add an MCP server",
        Some(error.unwrap_or_else(|| {
            "A server of your own that offers tools over the Model Context Protocol (Streamable HTTP), such as one for your files, your calendar or a service you use. An AI model asked a question that names it may call its tools before it answers: what the model writes into a call goes to the server, and what the tool gives goes to the model's service. Everyone who may control this device may use its tools, in questions on the AI model's page and in rules they save. Servers that need you to sign in on a page (OAuth) cannot be added.".into()
        })),
        json!({
            "type": "object",
            "required": ["name", "url"],
            "order": ["name", "url", "header_name", "header_value"],
            "properties": {
                "name": {"type": "string", "title": "Name", "minLength": 1, "maxLength": 60, "default": given("name", json!("MCP server"))},
                "url": {"type": "string", "title": "Address", "maxLength": 500, "default": given("url", json!("https://")),
                        "description": "The server's MCP address, such as https://mcp.example.com/mcp or http://192.168.1.20:8000/mcp."},
                "header_name": {"type": "string", "title": "Header", "maxLength": 60, "default": given("header_name", json!("Authorization")),
                                "description": "A header the server asks for, such as Authorization; leave the value empty when it asks for none."},
                "header_value": {"type": "string", "title": "Header value", "format": "password", "maxLength": 2000,
                                 "description": "Such as Bearer and the server's token. Kept only in this module's data folder and sent only to this server."}
            }
        }),
    )
}

/// The server a form describes, without its id.
fn read(input: &Map<String, Value>) -> Result<(String, Stored), String> {
    let text = |k: &str| {
        input
            .get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned()
    };
    let name = text("name");
    if name.is_empty() || name.chars().count() > 60 {
        return Err("Give it a name of 1 to 60 characters.".into());
    }
    let url = text("url");
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("The address begins with https:// or http://.".into());
    }
    http::parse_url(&url).map_err(|e| format!("The address cannot be read: {e}."))?;
    let (hn, hv) = (text("header_name"), text("header_value"));
    let header = if hv.is_empty() {
        None
    } else {
        let token = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        if !token(&hn) || hn.len() > 60 {
            return Err("The header's name is letters, digits and hyphens, such as Authorization.".into());
        }
        if hv.chars().any(char::is_control) {
            return Err("The header's value is one line.".into());
        }
        Some(StoredHeader {
            name: hn.to_ascii_lowercase(),
            value: Key(hv),
        })
    };
    Ok((
        name,
        Stored {
            id: String::new(),
            url,
            header,
            server: String::new(),
            tools: Vec::new(),
        },
    ))
}

impl Module {
    fn mcp_device(&self, s: &Stored, availability: Availability) -> Device {
        let host = http::parse_url(&s.url)
            .map(|u| u.host)
            .unwrap_or_else(|_| s.url.clone());
        Device::new(
            s.id.clone(),
            vec![Identifier::new("vendor", format!("online:{}", s.id))],
            availability,
            vec![Part::new("main", vec![PartCapability::new(CAPABILITY)])],
        )
        .maker(if s.server.is_empty() { "MCP server".to_owned() } else { s.server.clone() })
        .model("MCP server")
        .kind("mcp_server")
        .local(at_home(&s.url))
        .service(true)
        .suggested_name(self.names.get(&s.id).cloned())
        .description(format!(
            "Tools of {host} over the Model Context Protocol, for questions to an AI model that name it. Everyone who may control it may use them."
        ))
    }

    fn mcp_values(&self, s: &Stored, quality: Quality) {
        for (value, data) in [
            ("tools", Data::Number(s.tools.len() as f64)),
            ("names", Data::Text(names_text(&s.tools))),
        ] {
            self.notifier
                .reading(Reading::new(&s.id, "main", CAPABILITY, value, data).quality(quality));
        }
    }

    /// At start: each server announced with the tools it had, then listed again.
    pub(crate) fn mcp_start(&mut self) {
        for s in self.mcp.kept.servers.clone() {
            self.notifier.device(self.mcp_device(&s, Availability::Unknown));
            self.mcp_values(&s, Quality::Stale);
            self.mcp_list(&s);
        }
    }

    fn mcp_list(&self, s: &Stored) {
        let (tx, id, url, header) = (self.mcp.tx.clone(), s.id.clone(), s.url.clone(), header_of(s));
        tokio::spawn(async move {
            let result = list(url, header).await.map(|(_, t)| t);
            let _ = tx.send(Event::Listed { id, result }).await;
        });
    }

    pub(crate) fn mcp_setup_start(&mut self) -> SetupStep {
        let id = format!("f_{}", homesm_base::ids::random(10));
        if let Some(why) = &self.mcp.broken {
            return SetupStep::new(
                id,
                Step::error("The MCP servers cannot be read", Some(why.clone())),
            );
        }
        if self.mcp.kept.servers.len() >= MAX_SERVERS {
            return SetupStep::new(
                id,
                Step::error(
                    "No more MCP servers",
                    Some(format!("At most {MAX_SERVERS}. Remove one first.")),
                ),
            );
        }
        if self.mcp.flows.len() >= MAX_FLOWS {
            self.mcp.flows.clear();
        }
        self.mcp.flows.insert(id.clone(), Map::new());
        SetupStep::new(id, form(&Map::new(), None))
    }

    /// The form's answer: checked by opening a session and listing the
    /// tools, the conversation told when that has come back.
    pub(crate) fn mcp_setup_step(&mut self, flow: &str, input: &Map<String, Value>) -> SetupStep {
        let (name, stored) = match read(input) {
            Ok(x) => x,
            Err(why) => return SetupStep::new(flow.to_owned(), form(input, Some(why))),
        };
        self.mcp.flows.insert(flow.to_owned(), input.clone());
        let (tx, flow_id) = (self.mcp.tx.clone(), flow.to_owned());
        tokio::spawn(async move {
            let result = list(stored.url.clone(), header_of(&stored)).await;
            let _ = tx
                .send(Event::Checked {
                    flow: flow_id,
                    name,
                    stored,
                    result,
                })
                .await;
        });
        SetupStep::new(
            flow.to_owned(),
            waiting(
                "Asking the MCP server",
                Some("A session is opened and its tools are listed.".into()),
            ),
        )
    }

    pub(crate) fn mcp_remove(&mut self, id: &str) -> Result<(), RpcError> {
        let before = self.mcp.kept.servers.len();
        self.mcp.kept.servers.retain(|s| s.id != id);
        if self.mcp.kept.servers.len() == before {
            return Err(RpcError::new(code::UNKNOWN_DEVICE, format!("no device {id}")));
        }
        self.mcp.save(&self.dir);
        self.mcp.problems.remove(id);
        self.notifier.removed(id);
        self.report_health();
        tracing::info!("removed {id}");
        Ok(())
    }

    pub(crate) fn on_mcp(&mut self, e: Event) {
        match e {
            Event::Checked {
                flow,
                name,
                mut stored,
                result,
            } => {
                let values = self.mcp.flows.get(&flow).cloned().unwrap_or_default();
                let step = match result {
                    Err(why) => form(
                        &values,
                        Some(format!(
                            "The server did not answer as an MCP server: {why}. Check the address and the header."
                        )),
                    ),
                    Ok((_, tools)) if tools.is_empty() => {
                        form(&values, Some("The server answered, but offers no tools.".into()))
                    }
                    Ok((server, tools)) => {
                        self.mcp.flows.remove(&flow);
                        stored.id = format!("mcp_{}", homesm_base::ids::random(6));
                        stored.server = server;
                        stored.tools = tools;
                        self.names.insert(stored.id.clone(), name.clone());
                        self.mcp.kept.servers.push(stored.clone());
                        self.mcp.save(&self.dir);
                        self.notifier
                            .device(self.mcp_device(&stored, Availability::Online));
                        self.mcp_values(&stored, Quality::Fresh);
                        tracing::info!("added {}", stored.id);
                        Step::done(
                            format!("{name} added"),
                            Some(format!(
                                "{} tools: {}. A question to an AI model may now name it, on the AI model's page or in a rule's step Ask the AI. Give it to people as you give any device.",
                                stored.tools.len(),
                                names_text(&stored.tools)
                            )),
                        )
                    }
                };
                self.notifier.setup_updated(SetupStep::new(flow, step));
            }
            Event::Listed { id, result } => {
                let Some(i) = self.mcp.kept.servers.iter().position(|s| s.id == id) else {
                    return;
                };
                match result {
                    Ok(tools) => {
                        let changed = self.mcp.kept.servers[i].tools != tools;
                        self.mcp.kept.servers[i].tools = tools;
                        if changed {
                            self.mcp.save(&self.dir);
                        }
                        self.mcp.problems.remove(&id);
                        self.notifier.availability(&id, Availability::Online);
                        let s = self.mcp.kept.servers[i].clone();
                        self.mcp_values(&s, Quality::Fresh);
                    }
                    Err(why) => {
                        self.mcp.problems.insert(id.clone(), why);
                        self.notifier.availability(&id, Availability::Offline);
                    }
                }
                self.report_health();
            }
            Event::Asked {
                id,
                op,
                cause,
                asked,
                ids,
                result,
            } => {
                let a = *result;
                let mut note = String::new();
                if !a.used.is_empty() {
                    note.push_str(&format!(" Tools used: {}.", a.used.join(", ")));
                }
                if !a.missing.is_empty() {
                    note.push_str(&format!(" Not used: {}.", a.missing.join("; ")));
                }
                self.mcp.notes.insert(op.clone(), note);
                // The rounds before the last are billed too.
                self.add_tokens(&id, a.input_tokens, a.output_tokens);
                for server in ids {
                    if a.missing.iter().all(|m| !m.starts_with(&format!("{server}:"))) {
                        self.mcp.problems.remove(&server);
                    }
                }
                self.on_ask(&id, &op, cause, asked, a.last);
            }
        }
    }

    /// The servers a question names, by the module's ids (the core gave
    /// them after checking the asker's right).
    pub(crate) fn mcp_servers_of(
        &self,
        p: &CommandParams,
    ) -> Result<Option<Vec<(String, ai_tools::Server)>>, RpcError> {
        let Some(t) = p.args.get("tools").and_then(Data::as_str) else {
            return Ok(None);
        };
        let ids: Vec<&str> = t.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
        if ids.is_empty() {
            return Ok(None);
        }
        if ids.len() > ai_tools::MAX_SERVERS {
            return Err(RpcError::new(
                code::INVALID_ARGUMENTS,
                format!("tools names at most {} MCP servers", ai_tools::MAX_SERVERS),
            ));
        }
        let mut out = Vec::new();
        for id in ids {
            let s = self
                .mcp
                .kept
                .servers
                .iter()
                .find(|s| s.id == id)
                .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no MCP server {id}")))?;
            out.push((
                s.id.clone(),
                ai_tools::Server {
                    name: short_name(s),
                    url: s.url.clone(),
                    header: header_of(s),
                },
            ));
        }
        Ok(Some(out))
    }
}

/// Asks with the servers' tools in a task of its own: the model's own
/// request for the question, then rounds of tool calls, then its last
/// answer back to [`Module::on_ask`] through `tx`.
pub(crate) fn ask_with_tools(
    tx: mpsc::Sender<Event>,
    p: &CommandParams,
    style: ai_tools::Style,
    req: http::Request,
    prompt: &str,
    servers: Vec<(String, ai_tools::Server)>,
    asked: i64,
) {
    let wait =
        Duration::from_millis(p.deadline_ms.saturating_sub(1000)).clamp(Duration::from_secs(1), MAX_ASK);
    let until = tokio::time::Instant::now() + wait;
    let (id, op, cause, prompt) = (p.device.clone(), p.op.clone(), p.cause.clone(), prompt.to_owned());
    let ids: Vec<String> = servers.iter().map(|(i, _)| i.clone()).collect();
    let servers: Vec<ai_tools::Server> = servers.into_iter().map(|(_, s)| s).collect();
    let client = Arc::new(http::Client::new(Vec::new()));
    tokio::spawn(async move {
        let result = ai_tools::ask(&client, style, &req, &prompt, &servers, until).await;
        let _ = tx
            .send(Event::Asked {
                id,
                op,
                cause,
                asked,
                ids,
                result: Box::new(result),
            })
            .await;
    });
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn a_form_is_read_and_its_header_kept_secret() {
        let input = json!({"name": "Files", "url": "http://192.168.1.20:8000/mcp", "header_name": "Authorization", "header_value": "Bearer S3CRET"});
        let (name, s) = read(input.as_object().unwrap()).unwrap();
        assert_eq!(name, "Files");
        assert_eq!(s.header.as_ref().unwrap().name, "authorization");
        assert!(!format!("{s:?}").contains("S3CRET"));
        assert!(at_home(&s.url));
        assert!(!at_home("https://mcp.example.com/mcp"));
        let bad = json!({"name": "Files", "url": "ftp://x"});
        assert!(read(bad.as_object().unwrap()).is_err());
        let no_header = json!({"name": "Files", "url": "https://mcp.example.com/mcp", "header_name": "Authorization", "header_value": ""});
        assert!(read(no_header.as_object().unwrap()).unwrap().1.header.is_none());
        let stored = Stored {
            id: "mcp_a".into(),
            url: String::new(),
            header: None,
            server: "GitHub MCP 1.2".into(),
            tools: Vec::new(),
        };
        assert_eq!(short_name(&stored), "github");
        let everything = Stored {
            server: "mcp-servers/everything 2.0.1".into(),
            ..stored.clone()
        };
        assert_eq!(short_name(&everything), "everything");
        assert_eq!(names_text(&["a".repeat(300)]).chars().count(), MAX_NAMES);
    }
}
