//! The MCP server against a core of its own: both revisions, every tool,
//! rights, confirmations, limits, and a command through the command path
//! with its cause.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::Response;
use futures_util::StreamExt;
use homesm_protocol as proto;
use rusqlite::params;
use serde_json::{Value as Json, json};

use super::*;
use crate::core::{Config, Core};
use crate::model::{Person, Place, Right, Rights};
use crate::region::{Region, Temperature};

mod drafts;
mod pages;

// ------------------------------------------------------------------ a home

struct Home {
    core: Arc<Core>,
    dir: PathBuf,
    /// A switch helper in the kitchen.
    switch: String,
    /// A number helper in the hall.
    number: String,
    /// A lock of a module that is not running, in the hall.
    lock: String,
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn person(core: &Arc<Core>, id: &str, name: &str, rights: Rights) {
    let (id2, name2, rights2) = (
        id.to_owned(),
        name.to_owned(),
        serde_json::to_string(&rights).unwrap(),
    );
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT INTO person (id, name, user, password_hash, rights, created) VALUES (?1, ?2, ?1, '', ?3, 0)",
                    params![id2, name2, rights2],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    lock(&core.model).people.insert(
        id.into(),
        Person {
            id: id.into(),
            name: name.into(),
            user: Some(id.into()),
            rights: rights.clone(),
            own: rights,
            colour: None,
            region: Default::default(),
            second_step: false,
            kids_name: None,
        },
    );
}

async fn place(core: &Arc<Core>, id: &str, name: &str, kind: &str, parent: Option<&str>) {
    let (a, b, c, d) = (
        id.to_owned(),
        name.to_owned(),
        kind.to_owned(),
        parent.map(str::to_owned),
    );
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT INTO place (id, name, type, parent, ord) VALUES (?1, ?2, ?3, ?4, 0)",
                    params![a, b, c, d],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    lock(&core.model).places.insert(
        id.into(),
        Place {
            id: id.into(),
            name: name.into(),
            kind: kind.into(),
            parent: parent.map(Into::into),
            order: 0,
            icon: None,
            home: "p_home".into(),
        },
    );
}

async fn home() -> Home {
    let dir = std::env::temp_dir().join(format!("homesm-mcp-{}", homesm_base::ids::random(8)));
    let core = Core::open(Config {
        data_dir: dir.clone(),
        runtime_dir: dir.join("run"),
        listen: "127.0.0.1:0".into(),
        link_listen: None,
        ui_dir: None,
        exe: std::env::current_exe().unwrap(),
        safe_mode: false,
        remote_link: Default::default(),
        zeesm: None,
        zwsm: None,
        mtsm: None,
        thsm: None,
        tssm: None,
        service_modules: Vec::new(),
        developer: Default::default(),
        beside: Default::default(),
    })
    .await
    .unwrap();
    {
        let mut m = lock(&core.model);
        m.meta.name = "Test home".into();
        m.meta.setup_done = true;
    }
    place(&core, "p_home", "Test home", "home", None).await;
    place(&core, "p_kitchen", "Kitchen", "room", Some("p_home")).await;
    place(&core, "p_hall", "Hall", "room", Some("p_home")).await;
    person(&core, "u_amy", "Amy", Rights::administrator()).await;
    let mut kitchen = BTreeMap::new();
    kitchen.insert("p_kitchen".to_owned(), Right::Control);
    person(
        &core,
        "u_bo",
        "Bo",
        Rights {
            home: Right::See,
            places: kitchen.clone(),
            devices: BTreeMap::new(),
            protected_kinds: false,
            ..Default::default()
        },
    )
    .await;
    kitchen.insert("p_kitchen".to_owned(), Right::See);
    person(
        &core,
        "u_cy",
        "Cy",
        Rights {
            home: Right::None,
            places: kitchen,
            devices: BTreeMap::new(),
            protected_kinds: false,
            ..Default::default()
        },
    )
    .await;
    let toggle = crate::helpers::Settings {
        kind: "toggle".into(),
        ..Default::default()
    };
    let switch = crate::helpers::add(&core, "p_home", "Kitchen light", Some("p_kitchen".into()), toggle)
        .await
        .unwrap();
    let number = crate::helpers::Settings {
        kind: "number".into(),
        min: Some(0.0),
        max: Some(100.0),
        ..Default::default()
    };
    let number = crate::helpers::add(&core, "p_home", "Hall level", Some("p_hall".into()), number)
        .await
        .unwrap();
    let mut cap = proto::PartCapability::new("lock");
    cap.values.clear();
    core.module_devices(
        "fake",
        vec![
            proto::Device::new(
                "front",
                vec![],
                proto::Availability::Online,
                vec![proto::Part::new("main", vec![cap]).kind("lock")],
            )
            .kind("lock")
            .suggested_name("Front door"),
        ],
        false,
    );
    let lock_id = lock(&core.model).device_id_for("fake", "front").cloned().unwrap();
    {
        let mut m = lock(&core.model);
        let d = m.devices.get_mut(&lock_id).unwrap();
        d.place = Some("p_hall".into());
        d.name = "Front door".into();
    }
    let routine = json!({
        "format": 1, "type": "routine", "id": "lights_off", "name": "Lights off",
        "mode": { "kind": "restart" },
        "steps": [{ "id": "off", "do": "command", "target": { "device": switch, "part": "main" }, "capability": "onoff", "command": "turn_off" }],
    });
    let unlock = json!({
        "format": 1, "type": "routine", "id": "let_in", "name": "Let in",
        "mode": { "kind": "restart" },
        "steps": [{ "id": "open", "do": "command", "target": { "device": lock_id, "part": "main" }, "capability": "lock", "command": "unlock" }],
    });
    crate::automation::load_documents(
        &core,
        vec![
            (
                "p_home".into(),
                "routine".into(),
                "lights_off".into(),
                routine.to_string(),
                0,
                None,
            ),
            (
                "p_home".into(),
                "routine".into(),
                "let_in".into(),
                unlock.to_string(),
                0,
                None,
            ),
        ],
    );
    Home {
        core,
        dir,
        switch,
        number,
        lock: lock_id,
    }
}

async fn connect(core: &Arc<Core>, person: &str, level: Right) -> (String, String) {
    let (rec, secret) = add_connection(core, person, "p_home", "Claude on the laptop", level)
        .await
        .unwrap();
    (rec.id, secret)
}

// ------------------------------------------------------------------ requests

fn headers(token: &str, extra: &[(&str, &str)]) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(
        "authorization",
        HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
    );
    h.insert("content-type", HeaderValue::from_static("application/json"));
    h.insert(
        "accept",
        HeaderValue::from_static("application/json, text/event-stream"),
    );
    for (k, v) in extra {
        h.insert(
            HeaderName::from_bytes(k.as_bytes()).unwrap(),
            HeaderValue::from_str(v).unwrap(),
        );
    }
    h
}

async fn body_json(r: Response) -> Json {
    let b = axum::body::to_bytes(r.into_body(), usize::MAX).await.unwrap();
    if b.is_empty() {
        Json::Null
    } else {
        serde_json::from_slice(&b).unwrap()
    }
}

async fn send(core: &Arc<Core>, h: &HeaderMap, body: &Json) -> (StatusCode, HeaderMap, Json) {
    let r = handle(core, h, Bytes::from(body.to_string()), Via::Listener(None)).await;
    let (status, hs) = (r.status(), r.headers().clone());
    (status, hs, body_json(r).await)
}

fn meta(elicitation: bool) -> Json {
    let caps = if elicitation {
        json!({ "elicitation": {} })
    } else {
        json!({})
    };
    json!({
        "io.modelcontextprotocol/protocolVersion": MODERN,
        "io.modelcontextprotocol/clientInfo": { "name": "test", "version": "1" },
        "io.modelcontextprotocol/clientCapabilities": caps,
    })
}

/// A 2026-07-28 request, with its headers.
async fn modern_call(
    core: &Arc<Core>,
    token: &str,
    method: &str,
    mut params: Json,
    elicitation: bool,
) -> (StatusCode, Json) {
    params["_meta"] = meta(elicitation);
    let name = params["name"].as_str().map(str::to_owned);
    let mut extra = vec![("mcp-protocol-version", MODERN), ("mcp-method", method)];
    if let Some(n) = name.as_deref() {
        extra.push(("mcp-name", n));
    }
    let (s, _, j) = send(
        core,
        &headers(token, &extra),
        &json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params }),
    )
    .await;
    (s, j)
}

async fn tool(core: &Arc<Core>, token: &str, name: &str, args: Json) -> Json {
    let (s, j) = modern_call(
        core,
        token,
        "tools/call",
        json!({ "name": name, "arguments": args }),
        false,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{j}");
    let r = j["result"].clone();
    assert_eq!(r["resultType"], "complete", "{j}");
    assert!(
        r["content"][0]["text"].as_str().is_some_and(|t| !t.is_empty()),
        "{j}"
    );
    assert!(r["structuredContent"].is_object(), "{j}");
    r
}

fn text(r: &Json) -> String {
    r["content"][0]["text"].as_str().unwrap_or("").to_owned()
}

// ------------------------------------------------------------------ tests

#[test]
fn tools_come_from_the_contract() {
    let names = tools::names();
    for n in [
        "list_places",
        "list_devices",
        "describe_device",
        "read_history",
        "read_activity",
        "read_list",
        "read_calendar",
        "list_automations",
        "read_automation",
        "read_traces",
        "send_command",
        "add_event",
        "run_automation",
        "read_rule_format",
        "draft_automation",
        "read_page_format",
        "draft_page",
        "list_drafts",
        "change_draft",
        "withdraw_draft",
    ] {
        assert!(names.contains(n), "{n}");
    }
    let see = tools::list(Right::See);
    let control = tools::list(Right::Control);
    assert_eq!(control.len(), names.len());
    assert_eq!(see.len(), names.len() - 8);
    assert!(
        control
            .iter()
            .all(|t| t.get("level").is_none() && t["inputSchema"]["type"] == "object")
    );
    assert!(!see.iter().any(|t| t["name"] == "send_command"));
}

#[test]
fn narrowing_and_addresses() {
    let mut r = Rights::administrator();
    r.places.insert("p_x".into(), Right::Configure);
    let n = narrow(&r, Right::See);
    assert_eq!(n.home, Right::See);
    assert_eq!(n.places["p_x"], Right::See);
    assert!(!n.protected_kinds);
    let n = narrow(&r, Right::Control);
    assert_eq!(n.home, Right::Control);
    assert!(n.protected_kinds && !n.is_admin());
    for ok in [
        "127.0.0.1",
        "10.1.2.3",
        "172.16.0.9",
        "192.168.1.20",
        "169.254.1.1",
        "100.100.1.2",
        "::1",
        "fd00::1",
        "fe80::1",
        "::ffff:192.168.1.2",
    ] {
        assert!(nearby(ok.parse().unwrap()), "{ok}");
    }
    for bad in [
        "8.8.8.8",
        "172.32.0.1",
        "100.128.0.1",
        "2001:db8::1",
        "::ffff:1.1.1.1",
    ] {
        assert!(!nearby(bad.parse().unwrap()), "{bad}");
    }
    let far = Via::Listener(Some("8.8.8.8".parse().unwrap()));
    assert_eq!(
        refusal(far, &HeaderMap::new()).unwrap().status(),
        StatusCode::FORBIDDEN
    );
    // A request without an address of the home's listener: one the core
    // sends itself, and one that arrived through the relay, whatever
    // address the relay names for its visitor.
    assert_eq!(
        refusal(Via::Listener(None), &HeaderMap::new()).unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        refusal(Via::Relay("192.168.1.5".parse().unwrap()), &HeaderMap::new())
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let near = Via::Listener(Some("192.168.1.5".parse().unwrap()));
    let mut h = HeaderMap::new();
    h.insert("host", HeaderValue::from_static("hub.local:8090"));
    assert!(refusal(near, &h).is_none());
    h.insert("origin", HeaderValue::from_static("http://hub.local:8090"));
    assert!(refusal(near, &h).is_none());
    h.insert("origin", HeaderValue::from_static("http://evil.example"));
    assert_eq!(refusal(near, &h).unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(
        base64_decode("SGVsbG8sIOS4lueVjA==").unwrap(),
        "Hello, 世界".as_bytes()
    );
}

#[tokio::test]
async fn initialize_then_list_and_call_in_a_session() {
    let h = home().await;
    let (_, token) = connect(&h.core, "u_amy", Right::Control).await;
    let (s, hs, j) = send(
        &h.core,
        &headers(&token, &[]),
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "old", "version": "1" } } }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{j}");
    assert_eq!(j["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(j["result"]["serverInfo"]["name"], "homesm");
    assert!(j["result"]["capabilities"]["tools"].is_object());
    let sid = hs.get("mcp-session-id").unwrap().to_str().unwrap().to_owned();
    let sh = headers(
        &token,
        &[("mcp-session-id", &sid), ("mcp-protocol-version", "2025-06-18")],
    );
    let (s, _, _) = send(
        &h.core,
        &sh,
        &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
    )
    .await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let (_, _, j) = send(
        &h.core,
        &sh,
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }),
    )
    .await;
    assert_eq!(j["result"], json!({}));
    let (_, _, j) = send(
        &h.core,
        &sh,
        &json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }),
    )
    .await;
    assert_eq!(j["result"]["tools"].as_array().unwrap().len(), 21);
    assert!(j["result"].get("resultType").is_none());
    let (_, _, j) = send(
        &h.core,
        &sh,
        &json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": "list_places", "arguments": {} } }),
    )
    .await;
    assert_eq!(j["result"]["isError"], false, "{j}");
    assert!(text(&j["result"]).contains("Kitchen [p_kitchen]"), "{j}");
    // Another revision in the header, an unknown method, a session that ended.
    let bad = headers(
        &token,
        &[("mcp-session-id", &sid), ("mcp-protocol-version", "2025-11-25")],
    );
    let (s, _, _) = send(
        &h.core,
        &bad,
        &json!({ "jsonrpc": "2.0", "id": 5, "method": "ping" }),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _, j) = send(
        &h.core,
        &sh,
        &json!({ "jsonrpc": "2.0", "id": 6, "method": "resources/list" }),
    )
    .await;
    assert_eq!((s, j["error"]["code"].as_i64()), (StatusCode::OK, Some(-32601)));
    assert!(h.core.mcp.close_session(
        &sid,
        &lock(&h.core.tokens).values().find(|t| t.kind == KIND).unwrap().id
    ));
    let (s, _, _) = send(
        &h.core,
        &sh,
        &json!({ "jsonrpc": "2.0", "id": 7, "method": "ping" }),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // An unknown revision gets the newest of the session era.
    let (_, _, j) = send(
        &h.core,
        &headers(&token, &[]),
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2024-11-05", "capabilities": {} } }),
    )
    .await;
    assert_eq!(j["result"]["protocolVersion"], "2025-11-25");
}

#[tokio::test]
async fn the_assistant_is_told_how_its_person_reads() {
    let h = home().await;
    let (_, token) = connect(&h.core, "u_amy", Right::Control).await;
    if let Some(p) = lock(&h.core.model).people.get_mut("u_amy") {
        p.region = Region {
            language: Some("fr".into()),
            temperature: Some(Temperature::Fahrenheit),
            country: Some("US".into()),
            clock: Some(Clock::H12),
            ..Region::default()
        };
    }
    let (_, j) = modern_call(&h.core, &token, "server/discover", json!({}), false).await;
    let told = j["result"]["instructions"].as_str().unwrap();
    assert!(
        told.ends_with(
            " To the person, give temperatures in °F, times on a 12-hour clock, numbers and dates as they are written in US (ISO 3166-1). They read HomeSM in fr (BCP 47): answer in it unless they write in another language."
        ),
        "{told}"
    );
}

#[tokio::test]
async fn the_newest_revision_without_a_session() {
    let h = home().await;
    let (_, token) = connect(&h.core, "u_amy", Right::Control).await;
    let (s, j) = modern_call(&h.core, &token, "server/discover", json!({}), false).await;
    assert_eq!(s, StatusCode::OK, "{j}");
    let r = &j["result"];
    assert_eq!(r["resultType"], "complete");
    assert_eq!(
        r["supportedVersions"],
        json!(["2026-07-28", "2025-11-25", "2025-06-18"])
    );
    assert_eq!(r["_meta"]["io.modelcontextprotocol/serverInfo"]["name"], "homesm");
    assert_eq!(r["cacheScope"], "private");
    let told = r["instructions"].as_str().unwrap();
    assert!(
        told.ends_with("in HomeSM. To the person, give temperatures in °C."),
        "{told}"
    );
    let (_, j) = modern_call(&h.core, &token, "tools/list", json!({}), false).await;
    assert_eq!(j["result"]["tools"].as_array().unwrap().len(), 21);
    assert_eq!(j["result"]["cacheScope"], "private");
    assert!(j["result"]["ttlMs"].as_i64().is_some_and(|t| t > 0));
    // A subscription is acknowledged with nothing and ended at once.
    let params = json!({ "notifications": { "toolsListChanged": true }, "_meta": meta(false) });
    let r = handle(
        &h.core,
        &headers(
            &token,
            &[
                ("mcp-protocol-version", MODERN),
                ("mcp-method", "subscriptions/listen"),
            ],
        ),
        Bytes::from(
            json!({ "jsonrpc": "2.0", "id": 9, "method": "subscriptions/listen", "params": params })
                .to_string(),
        ),
        Via::Listener(None),
    )
    .await;
    assert_eq!(r.headers()["content-type"], "text/event-stream");
    let b = axum::body::to_bytes(r.into_body(), usize::MAX).await.unwrap();
    let b = String::from_utf8(b.to_vec()).unwrap();
    assert!(
        b.contains("notifications/subscriptions/acknowledged") && b.contains("\"notifications\":{}"),
        "{b}"
    );
    assert!(b.contains("\"resultType\":\"complete\""), "{b}");
}

#[tokio::test]
async fn transport_errors() {
    let h = home().await;
    let (_, token) = connect(&h.core, "u_amy", Right::See).await;
    // No token, a person's REST token, a wrong one.
    let r = handle(
        &h.core,
        &HeaderMap::new(),
        Bytes::from_static(b"{}"),
        Via::Listener(None),
    )
    .await;
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    assert!(r.headers().contains_key("www-authenticate"));
    let r = handle(
        &h.core,
        &headers("nonsense", &[]),
        Bytes::from_static(b"{}"),
        Via::Listener(None),
    )
    .await;
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    // The connection's token is refused by the API.
    let api = headers(&token, &[]);
    assert!(
        crate::api::principal(&h.core, &api, &axum::http::Method::GET, None, None)
            .unwrap()
            .is_none()
    );
    let (s, _, j) = send(
        &h.core,
        &api,
        &json!([{ "jsonrpc": "2.0", "id": 1, "method": "ping" }]),
    )
    .await;
    assert_eq!(
        (s, j["error"]["code"].as_i64()),
        (StatusCode::BAD_REQUEST, Some(-32600))
    );
    let r = handle(
        &h.core,
        &api,
        Bytes::from_static(b"not json"),
        Via::Listener(None),
    )
    .await;
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    assert_eq!(body_json(r).await["error"]["code"], -32700);
    let (s, _, j) = send(
        &h.core,
        &api,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
    )
    .await;
    assert_eq!(
        (s, j["error"]["code"].as_i64()),
        (StatusCode::BAD_REQUEST, Some(-32602))
    );
    // Headers that do not match, a revision it does not speak, no capabilities.
    let body =
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": { "_meta": meta(false) } });
    let (s, _, j) = send(
        &h.core,
        &headers(
            &token,
            &[("mcp-protocol-version", MODERN), ("mcp-method", "tools/call")],
        ),
        &body,
    )
    .await;
    assert_eq!(
        (s, j["error"]["code"].as_i64()),
        (StatusCode::BAD_REQUEST, Some(-32020))
    );
    let (s, _, j) = send(&h.core, &headers(&token, &[("mcp-method", "tools/list")]), &body).await;
    assert_eq!(
        (s, j["error"]["code"].as_i64()),
        (StatusCode::BAD_REQUEST, Some(-32020))
    );
    let mut old = body.clone();
    old["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"] = json!("2030-01-01");
    let (s, _, j) = send(
        &h.core,
        &headers(
            &token,
            &[
                ("mcp-protocol-version", "2030-01-01"),
                ("mcp-method", "tools/list"),
            ],
        ),
        &old,
    )
    .await;
    assert_eq!(
        (s, j["error"]["code"].as_i64()),
        (StatusCode::BAD_REQUEST, Some(-32022))
    );
    assert_eq!(j["error"]["data"]["supported"][0], MODERN);
    let mut bare = body.clone();
    bare["params"]["_meta"]
        .as_object_mut()
        .unwrap()
        .remove("io.modelcontextprotocol/clientCapabilities");
    let (s, _, j) = send(
        &h.core,
        &headers(
            &token,
            &[("mcp-protocol-version", MODERN), ("mcp-method", "tools/list")],
        ),
        &bare,
    )
    .await;
    assert_eq!(
        (s, j["error"]["code"].as_i64()),
        (StatusCode::BAD_REQUEST, Some(-32602))
    );
    let (s, j) = modern_call(&h.core, &token, "resources/list", json!({}), false).await;
    assert_eq!(
        (s, j["error"]["code"].as_i64()),
        (StatusCode::NOT_FOUND, Some(-32601))
    );
    let (s, j) = modern_call(
        &h.core,
        &token,
        "tools/call",
        json!({ "name": "fly", "arguments": {} }),
        false,
    )
    .await;
    assert_eq!((s, j["error"]["code"].as_i64()), (StatusCode::OK, Some(-32602)));
    // The tool's name in Mcp-Name, Base64 when written so.
    let mut call = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "list_places", "arguments": {}, "_meta": meta(false) } });
    let (s, _, _) = send(
        &h.core,
        &headers(
            &token,
            &[
                ("mcp-protocol-version", MODERN),
                ("mcp-method", "tools/call"),
                ("mcp-name", "list_devices"),
            ],
        ),
        &call,
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _, j) = send(
        &h.core,
        &headers(
            &token,
            &[
                ("mcp-protocol-version", MODERN),
                ("mcp-method", "tools/call"),
                ("mcp-name", "=?base64?bGlzdF9wbGFjZXM=?="),
            ],
        ),
        &call,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{j}");
    call["params"]["arguments"] = json!({ "nonsense": 1 });
    let (_, _, j) = send(
        &h.core,
        &headers(
            &token,
            &[
                ("mcp-protocol-version", MODERN),
                ("mcp-method", "tools/call"),
                ("mcp-name", "list_places"),
            ],
        ),
        &call,
    )
    .await;
    assert_eq!(j["result"]["isError"], true, "{j}");
    assert_eq!(j["result"]["structuredContent"]["error"]["code"], "invalid");
}

#[tokio::test]
async fn every_tool_answers() {
    let h = home().await;
    let (_, token) = connect(&h.core, "u_amy", Right::Control).await;
    let c = &h.core;
    let r = tool(c, &token, "list_places", json!({})).await;
    assert_eq!(r["structuredContent"]["places"].as_array().unwrap().len(), 3);
    let r = tool(c, &token, "list_devices", json!({})).await;
    assert_eq!(r["structuredContent"]["total"], 3, "{r}");
    let r = tool(c, &token, "list_devices", json!({ "place": "p_kitchen" })).await;
    let devices = r["structuredContent"]["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0]["id"], h.switch.as_str());
    assert_eq!(
        devices[0]["parts"][0]["capabilities"][0]["commands"],
        json!(["turn_on", "turn_off", "toggle"])
    );
    let r = tool(c, &token, "list_devices", json!({ "kind": "lock" })).await;
    assert_eq!(
        r["structuredContent"]["devices"][0]["parts"][0]["protected"],
        true
    );
    let r = tool(c, &token, "list_devices", json!({ "name": "LEVEL" })).await;
    assert_eq!(r["structuredContent"]["devices"][0]["id"], h.number.as_str());
    let r = tool(c, &token, "describe_device", json!({ "device": h.number })).await;
    let cap = &r["structuredContent"]["device"]["parts"][0]["capabilities"][0];
    assert_eq!(cap["capability"], "number");
    assert!(
        cap["commands"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["id"] == "set_value"),
        "{r}"
    );
    // A command, then the history of the value it set.
    let r = tool(
        c,
        &token,
        "send_command",
        json!({ "device": h.number, "capability": "number", "command": "set_value", "args": { "value": 42 } }),
    )
    .await;
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(r["structuredContent"]["operation"]["state"], "confirmed", "{r}");
    let r = tool(
        c,
        &token,
        "read_history",
        json!({ "device": h.number, "capability": "number", "value": "value", "last": "PT1H" }),
    )
    .await;
    let s = &r["structuredContent"];
    assert_eq!(s["resolution"], "raw");
    assert_eq!(s["statistics"]["last"], 42.0, "{r}");
    let r = tool(
        c,
        &token,
        "read_history",
        json!({ "device": h.number, "capability": "number", "value": "value", "resolution": "1h" }),
    )
    .await;
    assert_eq!(r["structuredContent"]["resolution"], "1h");
    tool(
        c,
        &token,
        "send_command",
        json!({ "device": h.switch, "capability": "onoff", "command": "turn_on" }),
    )
    .await;
    let r = tool(
        c,
        &token,
        "read_history",
        json!({ "device": h.switch, "capability": "onoff", "value": "on" }),
    )
    .await;
    assert!(r["structuredContent"]["statistics"]["time_in"].is_object(), "{r}");
    let r = tool(
        c,
        &token,
        "read_history",
        json!({ "device": h.switch, "capability": "onoff", "value": "on", "last": "P30D" }),
    )
    .await;
    assert_eq!(r["isError"], true, "a state reaches back 14 days at most");
    let r = tool(c, &token, "read_activity", json!({ "limit": 10 })).await;
    assert!(
        !r["structuredContent"]["entries"].as_array().unwrap().is_empty(),
        "{r}"
    );
    let r = tool(c, &token, "list_automations", json!({})).await;
    assert_eq!(r["structuredContent"]["total"], 2, "{r}");
    let r = tool(
        c,
        &token,
        "read_automation",
        json!({ "type": "routine", "id": "lights_off" }),
    )
    .await;
    assert_eq!(r["structuredContent"]["document"]["name"], "Lights off");
    let r = tool(
        c,
        &token,
        "run_automation",
        json!({ "type": "routine", "id": "lights_off" }),
    )
    .await;
    assert_eq!(r["isError"], false, "{r}");
    assert!(
        r["structuredContent"]["run"]
            .as_str()
            .is_some_and(|x| x.starts_with("op_run")),
        "{r}"
    );
    tokio::task::yield_now().await;
    let r = tool(
        c,
        &token,
        "read_traces",
        json!({ "type": "routine", "id": "lights_off" }),
    )
    .await;
    assert_eq!(
        r["structuredContent"]["traces"].as_array().unwrap().len(),
        1,
        "{r}"
    );
    let r = tool(
        c,
        &token,
        "read_automation",
        json!({ "type": "rule", "id": "nothing" }),
    )
    .await;
    assert_eq!(r["isError"], true);
    assert_eq!(r["structuredContent"]["error"]["code"], "not_found");
}

#[tokio::test]
async fn a_command_goes_through_the_command_path_with_its_cause() {
    let h = home().await;
    let (conn, token) = connect(&h.core, "u_bo", Right::Control).await;
    let r = tool(
        &h.core,
        &token,
        "send_command",
        json!({ "device": h.switch, "part": "main", "capability": "onoff", "command": "turn_on" }),
    )
    .await;
    assert_eq!(r["structuredContent"]["operation"]["state"], "confirmed", "{r}");
    let key = (
        h.switch.clone(),
        "main".to_owned(),
        "onoff".to_owned(),
        "on".to_owned(),
    );
    assert_eq!(
        lock(&h.core.model).values[&key].data,
        homesm_base::Data::Bool(true)
    );
    let entry = lock(&h.core.history)
        .recent_activity()
        .find(|a| a.what == "command" && a.device.as_deref() == Some(h.switch.as_str()))
        .cloned()
        .unwrap();
    assert_eq!(entry.cause_by.as_deref(), Some("person"));
    assert_eq!(entry.cause_id.as_deref(), Some("u_bo"));
    assert_eq!(entry.parent.as_deref(), Some(conn.as_str()));
    let data: Json = serde_json::from_str(entry.data.as_deref().unwrap()).unwrap();
    assert_eq!(data["assistant"], "Claude on the laptop");
    assert_eq!(entry.outcome.as_deref(), Some("confirmed"));
    let r = tool(&h.core, &token, "read_activity", json!({ "device": h.switch })).await;
    assert!(
        text(&r).contains("by the AI assistant “Claude on the laptop” for Bo"),
        "{}",
        text(&r)
    );
    // The change that followed carries the same cause.
    let change = lock(&h.core.history)
        .recent_activity()
        .find(|a| a.what == "change" && a.device.as_deref() == Some(h.switch.as_str()))
        .cloned()
        .unwrap();
    assert_eq!(change.parent.as_deref(), Some(conn.as_str()));
}

#[tokio::test]
async fn rights_are_the_persons_narrowed_to_the_level() {
    let h = home().await;
    let c = &h.core;
    // Read only: the control tools are not offered, and refuse.
    let (_, see) = connect(c, "u_amy", Right::See).await;
    let (_, j) = modern_call(c, &see, "tools/list", json!({}), false).await;
    assert_eq!(j["result"]["tools"].as_array().unwrap().len(), 13);
    let r = tool(
        c,
        &see,
        "send_command",
        json!({ "device": h.switch, "capability": "onoff", "command": "turn_on" }),
    )
    .await;
    assert_eq!(r["isError"], true);
    assert!(text(&r).contains("may only read"));
    // Who is home, read even by a connection that only reads.
    let amy = c
        .model
        .lock()
        .map(|m| m.people.contains_key("u_amy"))
        .unwrap_or(false);
    assert!(amy);
    crate::presence::set(
        c,
        crate::presence::HOME,
        "u_amy",
        crate::presence::Set::Home,
        crate::presence::By::Manual { person: None },
        homesm_base::Cause::new(homesm_base::CauseBy::Person, "u_amy".to_owned()),
    )
    .unwrap();
    crate::presence::set(
        c,
        crate::presence::HOME,
        "u_amy",
        crate::presence::Set::Asleep,
        crate::presence::By::Manual { person: None },
        homesm_base::Cause::new(homesm_base::CauseBy::Person, "u_amy".to_owned()),
    )
    .unwrap();
    let r = tool(c, &see, "read_presence", json!({})).await;
    assert_eq!(r["structuredContent"]["occupancy"], "everyone_asleep", "{r}");
    assert!(text(&r).contains("asleep"), "{}", text(&r));
    let r = tool(
        c,
        &see,
        "run_automation",
        json!({ "type": "routine", "id": "lights_off" }),
    )
    .await;
    assert_eq!(r["isError"], true);
    // Bo controls the kitchen only, and sees the rest.
    let (_, bo) = connect(c, "u_bo", Right::Control).await;
    let r = tool(
        c,
        &bo,
        "send_command",
        json!({ "device": h.number, "capability": "number", "command": "set_value", "args": { "value": 1 } }),
    )
    .await;
    assert_eq!(r["structuredContent"]["error"]["code"], "forbidden", "{r}");
    let r = tool(
        c,
        &bo,
        "send_command",
        json!({ "device": h.lock, "capability": "lock", "command": "unlock" }),
    )
    .await;
    assert_eq!(r["structuredContent"]["error"]["code"], "forbidden", "{r}");
    // Cy sees the kitchen only: the hall's devices are not there for her.
    let (_, cy) = connect(c, "u_cy", Right::See).await;
    let r = tool(c, &cy, "list_devices", json!({})).await;
    assert_eq!(r["structuredContent"]["total"], 1, "{r}");
    let r = tool(c, &cy, "describe_device", json!({ "device": h.number })).await;
    assert_eq!(r["structuredContent"]["error"]["code"], "not_found");
    let r = tool(
        c,
        &cy,
        "read_history",
        json!({ "device": h.lock, "capability": "lock", "value": "state" }),
    )
    .await;
    assert_eq!(r["structuredContent"]["error"]["code"], "not_found");
    // A person who may only see gets no connection that controls.
    let e = add_connection(c, "u_cy", "p_home", "x", Right::Control)
        .await
        .unwrap_err();
    assert_eq!(e.code, "invalid");
    assert_eq!(
        add_connection(c, "u_cy", "p_home", "x", Right::Configure)
            .await
            .unwrap_err()
            .code,
        "invalid"
    );
    // Narrowing a person's rights takes effect at the next call.
    lock(&c.model)
        .people
        .get_mut("u_bo")
        .unwrap()
        .rights
        .places
        .clear();
    let r = tool(
        c,
        &bo,
        "send_command",
        json!({ "device": h.switch, "capability": "onoff", "command": "turn_on" }),
    )
    .await;
    assert_eq!(r["structuredContent"]["error"]["code"], "forbidden", "{r}");
    // Removing the person ends the connection.
    lock(&c.model).people.remove("u_cy");
    let r = handle(
        c,
        &headers(&cy, &[]),
        Bytes::from_static(b"{}"),
        Via::Listener(None),
    )
    .await;
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn protected_kinds_need_a_confirmation() {
    let h = home().await;
    let c = &h.core;
    let (_, token) = connect(c, "u_amy", Right::Control).await;
    let unlock = json!({ "name": "send_command", "arguments": { "device": h.lock, "capability": "lock", "command": "unlock" } });
    // A client that cannot be asked is refused.
    let (_, j) = modern_call(c, &token, "tools/call", unlock.clone(), false).await;
    assert_eq!(
        j["result"]["structuredContent"]["error"]["code"], "confirmation_needed",
        "{j}"
    );
    // A client that can be asked gets the question.
    let (_, j) = modern_call(c, &token, "tools/call", unlock.clone(), true).await;
    let r = &j["result"];
    assert_eq!(r["resultType"], "input_required", "{j}");
    let ask = &r["inputRequests"]["confirm"];
    assert_eq!(ask["method"], "elicitation/create");
    assert!(ask["params"]["message"].as_str().unwrap().contains("Front door"));
    assert_eq!(
        ask["params"]["requestedSchema"]["properties"]["confirm"]["type"],
        "boolean"
    );
    let state = r["requestState"].as_str().unwrap().to_owned();
    assert_eq!(c.mcp.pending(), 1);
    // A yes for other arguments is not a yes for these.
    let mut other = unlock.clone();
    other["arguments"]["command"] = json!("lock");
    other["requestState"] = json!(state);
    other["inputResponses"] = json!({ "confirm": { "action": "accept", "content": { "confirm": true } } });
    let (_, j) = modern_call(c, &token, "tools/call", other, true).await;
    assert_eq!(
        j["result"]["structuredContent"]["error"]["code"], "confirmation_expired",
        "{j}"
    );
    // Asked again, and answered yes: it goes to the command path, where the
    // lock's module is not running.
    let (_, j) = modern_call(c, &token, "tools/call", unlock.clone(), true).await;
    let state = j["result"]["requestState"].as_str().unwrap().to_owned();
    let mut yes = unlock.clone();
    yes["requestState"] = json!(state);
    yes["inputResponses"] = json!({ "confirm": { "action": "accept", "content": { "confirm": true } } });
    let (_, j) = modern_call(c, &token, "tools/call", yes.clone(), true).await;
    assert_eq!(
        j["result"]["structuredContent"]["error"]["code"], "module_unavailable",
        "{j}"
    );
    // A state is used once.
    let (_, j) = modern_call(c, &token, "tools/call", yes, true).await;
    assert_eq!(
        j["result"]["structuredContent"]["error"]["code"], "confirmation_expired",
        "{j}"
    );
    // A no sends nothing.
    let (_, j) = modern_call(c, &token, "tools/call", unlock.clone(), true).await;
    let mut no = unlock.clone();
    no["requestState"] = j["result"]["requestState"].clone();
    no["inputResponses"] = json!({ "confirm": { "action": "decline" } });
    let (_, j) = modern_call(c, &token, "tools/call", no, true).await;
    assert_eq!(
        j["result"]["structuredContent"]["error"]["code"], "not_confirmed",
        "{j}"
    );
    // A routine that unlocks is asked about too; a dry run is not.
    let run = json!({ "name": "run_automation", "arguments": { "type": "routine", "id": "let_in" } });
    let (_, j) = modern_call(c, &token, "tools/call", run, true).await;
    assert_eq!(j["result"]["resultType"], "input_required", "{j}");
    let r = tool(
        c,
        &token,
        "run_automation",
        json!({ "type": "routine", "id": "let_in", "dry": true }),
    )
    .await;
    assert_eq!(r["isError"], false, "{r}");
    // Confirmations waiting are bounded.
    for _ in 0..(PENDING_PER_CONNECTION + 3) {
        modern_call(c, &token, "tools/call", unlock.clone(), true).await;
    }
    assert!(c.mcp.pending() <= PENDING_PER_CONNECTION);
}

#[tokio::test]
async fn a_session_asks_on_the_answers_stream() {
    let h = home().await;
    let c = &h.core;
    let (_, token) = connect(c, "u_amy", Right::Control).await;
    let (_, hs, _) = send(
        c,
        &headers(&token, &[]),
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-11-25", "capabilities": { "elicitation": { "form": {} } } } }),
    )
    .await;
    let sid = hs.get("mcp-session-id").unwrap().to_str().unwrap().to_owned();
    let sh = headers(
        &token,
        &[("mcp-session-id", &sid), ("mcp-protocol-version", "2025-11-25")],
    );
    let call = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "send_command",
        "arguments": { "device": h.lock, "capability": "lock", "command": "unlock" } } });
    let r = handle(c, &sh, Bytes::from(call.to_string()), Via::Listener(None)).await;
    assert_eq!(r.headers()["content-type"], "text/event-stream");
    let mut stream = r.into_body().into_data_stream();
    let first = String::from_utf8(stream.next().await.unwrap().unwrap().to_vec()).unwrap();
    let ask: Json =
        serde_json::from_str(first.trim().strip_prefix("event: message\ndata: ").unwrap()).unwrap();
    assert_eq!(ask["method"], "elicitation/create");
    assert_eq!(ask["params"]["mode"], "form");
    // A second call that needs asking waits its turn.
    let (_, _, j) = send(c, &sh, &call).await;
    assert_eq!(
        j["result"]["structuredContent"]["error"]["code"], "conflict",
        "{j}"
    );
    let answer = json!({ "jsonrpc": "2.0", "id": ask["id"], "result": { "action": "accept", "content": { "confirm": true } } });
    let (s, _, _) = send(c, &sh, &answer).await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let (s, _, _) = send(c, &sh, &answer).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "an answer counts once");
    let last = String::from_utf8(stream.next().await.unwrap().unwrap().to_vec()).unwrap();
    let done: Json =
        serde_json::from_str(last.trim().strip_prefix("event: message\ndata: ").unwrap()).unwrap();
    assert_eq!(done["id"], 2);
    assert_eq!(
        done["result"]["structuredContent"]["error"]["code"], "module_unavailable",
        "{done}"
    );
    assert!(stream.next().await.is_none());
    // Without elicitation the session's client is refused.
    let (_, hs, _) = send(
        c,
        &headers(&token, &[]),
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "capabilities": {} } }),
    )
    .await;
    let sid = hs.get("mcp-session-id").unwrap().to_str().unwrap().to_owned();
    let sh = headers(&token, &[("mcp-session-id", &sid)]);
    let (_, _, j) = send(c, &sh, &call).await;
    assert_eq!(
        j["result"]["structuredContent"]["error"]["code"], "confirmation_needed",
        "{j}"
    );
}

#[tokio::test]
async fn a_stream_that_waits_for_a_person_is_never_silent_for_long() {
    let h = home().await;
    let c = &h.core;
    let (_, token) = connect(c, "u_amy", Right::Control).await;
    let (_, hs, _) = send(
        c,
        &headers(&token, &[]),
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-11-25", "capabilities": { "elicitation": { "form": {} } } } }),
    )
    .await;
    let sid = hs.get("mcp-session-id").unwrap().to_str().unwrap().to_owned();
    let sh = headers(
        &token,
        &[("mcp-session-id", &sid), ("mcp-protocol-version", "2025-11-25")],
    );
    let call = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "send_command",
        "arguments": { "device": h.lock, "capability": "lock", "command": "unlock" } } });
    let r = handle(c, &sh, Bytes::from(call.to_string()), Via::Listener(None)).await;
    let mut stream = r.into_body().into_data_stream();
    let first = String::from_utf8(stream.next().await.unwrap().unwrap().to_vec()).unwrap();
    assert!(
        first.starts_with(
            "event: message
data: "
        ),
        "{first}"
    );
    // The clock stands still from here and moves only as the test says.
    tokio::time::pause();
    let before = tokio::time::Instant::now();
    for n in 1..=3u32 {
        let piece = stream.next().await.unwrap().unwrap();
        assert_eq!(
            &piece[..],
            b": waiting

",
            "a comment line, which a client passes over"
        );
        let waited = before.elapsed().as_millis() as i64;
        assert!(
            (waited - i64::from(n) * QUIET_MS).abs() < 1000,
            "the {n}. line after {waited} ms"
        );
    }
    tokio::time::resume();
    // The person's answer still ends the call on the same stream.
    let ask: Json = serde_json::from_str(
        first
            .trim()
            .strip_prefix(
                "event: message
data: ",
            )
            .unwrap(),
    )
    .unwrap();
    let answer = json!({ "jsonrpc": "2.0", "id": ask["id"], "result": { "action": "decline" } });
    let (s, _, _) = send(c, &sh, &answer).await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let last = String::from_utf8(stream.next().await.unwrap().unwrap().to_vec()).unwrap();
    let done: Json = serde_json::from_str(
        last.trim()
            .strip_prefix(
                "event: message
data: ",
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(done["id"], 2);
    assert!(stream.next().await.is_none());
}

#[tokio::test]
async fn limits() {
    let h = home().await;
    let c = &h.core;
    let (conn, token) = connect(c, "u_amy", Right::See).await;
    // Sessions: the least recently used goes when a connection opens more.
    let init = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "capabilities": {} } });
    let mut sids = Vec::new();
    for _ in 0..=SESSIONS_PER_CONNECTION {
        let (_, hs, _) = send(c, &headers(&token, &[]), &init).await;
        sids.push(hs.get("mcp-session-id").unwrap().to_str().unwrap().to_owned());
    }
    assert_eq!(c.mcp.sessions(), SESSIONS_PER_CONNECTION);
    let (s, _, _) = send(
        c,
        &headers(&token, &[("mcp-session-id", &sids[0])]),
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _, _) = send(
        c,
        &headers(&token, &[("mcp-session-id", &sids[1])]),
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    // Another connection cannot use a session of this one.
    let (_, other) = connect(c, "u_amy", Right::See).await;
    let (s, _, _) = send(
        c,
        &headers(&other, &[("mcp-session-id", &sids[1])]),
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // A body over 64 KiB.
    let big = Bytes::from(vec![b' '; MAX_BODY + 1]);
    assert_eq!(
        handle(c, &headers(&token, &[]), big, Via::Listener(None))
            .await
            .status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
    // Requests per minute, counted in a minute of their own.
    let later = (now_ms() / MINUTE + 10) * MINUTE;
    for _ in 0..CALLS_PER_MINUTE {
        assert!(c.mcp.count(&conn, later).is_none());
    }
    assert_eq!(c.mcp.count(&conn, later), Some(60));
    assert!(
        c.mcp.count(&conn, later + MINUTE).is_none(),
        "a new minute starts again"
    );
    let mut refused = false;
    for _ in 0..2 {
        lock(&c.mcp.state)
            .counted
            .insert(conn.clone(), (now_ms().div_euclid(MINUTE), CALLS_PER_MINUTE));
        let r = handle(
            c,
            &headers(&token, &[]),
            Bytes::from_static(b"{}"),
            Via::Listener(None),
        )
        .await;
        if r.status() == StatusCode::TOO_MANY_REQUESTS {
            assert!(r.headers().contains_key("retry-after"));
            assert_eq!(body_json(r).await["error"]["code"], 429);
            refused = true;
            break;
        }
    }
    assert!(refused);
    // Connections per person.
    for i in 0..MAX_CONNECTIONS {
        if add_connection(c, "u_bo", "p_home", &format!("c{i}"), Right::See)
            .await
            .is_err()
        {
            panic!("connection {i} was refused");
        }
    }
    assert_eq!(
        add_connection(c, "u_bo", "p_home", "one more", Right::See)
            .await
            .unwrap_err()
            .code,
        "limit_reached"
    );
    // History reaches back as far as written down.
    let (_, amy) = connect(c, "u_amy", Right::See).await;
    let r = tool(c, &amy, "read_history", json!({ "device": h.number, "capability": "number", "value": "value", "last": "P2D", "resolution": "raw" })).await;
    assert_eq!(r["isError"], true);
    let r = tool(
        c,
        &amy,
        "read_history",
        json!({ "device": h.number, "capability": "number", "value": "value", "last": "P367D" }),
    )
    .await;
    assert_eq!(r["isError"], true);
}

/// A body the endpoint cannot read whole is too large (413) only past
/// 64 KiB, the limit's error being among the error's sources. One that
/// stops arriving, as every way in gives up a body that pauses (the
/// listeners' and the relay's [`crate::serving::Paced`]), is answered 408;
/// one that breaks off 400.
#[tokio::test]
async fn only_a_body_past_the_limit_is_too_large() {
    use axum::body::Body;
    let read = |body: Body| async move {
        let r = body_refused(axum::body::to_bytes(body, MAX_BODY).await.unwrap_err());
        let status = r.status();
        (status, body_json(r).await["error"].clone())
    };
    let (status, e) = read(Body::from(vec![b' '; MAX_BODY + 1])).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        (e["code"].clone(), e["message"].clone()),
        (json!(413), json!("a request's body is at most 64 KiB"))
    );
    let silent = Body::from_stream(futures_util::stream::pending::<Result<Bytes, std::io::Error>>());
    let stopped = Body::new(crate::serving::Paced::new(
        silent,
        std::time::Duration::from_millis(50),
    ));
    let (status, e) = read(stopped).await;
    assert_eq!(status, StatusCode::REQUEST_TIMEOUT, "{e}");
    assert_eq!(e["code"], json!(408));
    assert!(
        e["message"]
            .as_str()
            .is_some_and(|m| m.starts_with("the request's body stopped arriving")),
        "{e}"
    );
    let broken = Body::from_stream(futures_util::stream::iter([
        Ok(Bytes::from_static(b"{\"jsonrpc\"")),
        Err(std::io::Error::other("connection reset")),
    ]));
    let (status, e) = read(broken).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{e}");
    assert_eq!(
        (e["code"].clone(), e["message"].clone()),
        (json!(400), json!("the request's body broke off"))
    );
}

#[tokio::test]
async fn read_list_reads_the_main_list_of_a_kind_and_names_it() {
    use crate::lists::{self, Act, Kind, by_person, shop::Given};
    let h = home().await;
    let c = &h.core;
    let (_, amy) = connect(c, "u_amy", Right::See).await;
    let (_, cy) = connect(c, "u_cy", Right::See).await;
    let shop = lists::add_list(c, "p_home", "Shopping", None, Some(Kind::Shopping))
        .await
        .unwrap();
    let weekend = lists::add_list(
        c,
        "p_home",
        "Weekend",
        Some("p_kitchen".into()),
        Some(Kind::Shopping),
    )
    .await
    .unwrap();
    let jobs = lists::add_list(c, "p_home", "Jobs", None, Some(Kind::Todo))
        .await
        .unwrap();
    let act = Act {
        by: Some(by_person("u_amy")),
        at: homesm_base::time::now_ms(),
    };
    let given = |q: Option<&str>, s: Option<&str>| Given {
        quantity: q.map(|q| Some(q.to_owned())),
        section: s.map(|s| Some(s.to_owned())),
    };
    lists::add_item(
        c,
        &shop,
        "Milk",
        None,
        given(Some("2 l"), Some("dairy")),
        &act,
        None,
    )
    .await
    .unwrap();
    lists::add_item(c, &shop, "Apples", None, given(None, Some("produce")), &act, None)
        .await
        .unwrap();
    let (salt, _) = lists::add_item(c, &shop, "Salt", None, given(None, None), &act, None)
        .await
        .unwrap();
    let tick = lists::ItemChange {
        done: Some(true),
        ..Default::default()
    };
    lists::change_item(c, &shop, &salt.id, tick, &act, false, None)
        .await
        .unwrap();
    lists::add_item(c, &weekend, "Honey", None, given(None, None), &act, None)
        .await
        .unwrap();
    lists::add_item(
        c,
        &jobs,
        "Call the plumber",
        lists::Due::parse("2026-11-20"),
        given(None, None),
        &act,
        None,
    )
    .await
    .unwrap();
    // No list named: the lists.
    let r = tool(c, &amy, "read_list", json!({})).await;
    assert_eq!(
        r["structuredContent"]["lists"].as_array().unwrap().len(),
        3,
        "{r}"
    );
    assert!(text(&r).starts_with("3 lists: Shopping ["), "{}", text(&r));
    // A kind: its main list, named first, in the shop's order.
    let r = tool(c, &amy, "read_list", json!({ "kind": "shopping" })).await;
    assert_eq!(r["structuredContent"]["list"]["id"], shop.as_str(), "{r}");
    assert_eq!(
        r["structuredContent"]["list"]["items"].as_array().unwrap().len(),
        2
    );
    let t = text(&r);
    assert!(
        t.starts_with(&format!(
            "Shopping [{shop}], the home's main shopping list: 2 to do.\n- Apples (Fruit and vegetables)\n- Milk, 2 l (Dairy and eggs)\n"
        )),
        "{t}"
    );
    assert!(t.contains("Other lists: Weekend ["), "{t}");
    // Another chosen as the main one; with what is done.
    lists::out::make_main(c, &weekend).await;
    let r = tool(c, &amy, "read_list", json!({ "kind": "shopping" })).await;
    assert!(
        text(&r).starts_with(&format!(
            "Weekend [{weekend}], the home's main shopping list: 1 to do."
        )),
        "{}",
        text(&r)
    );
    let r = tool(c, &amy, "read_list", json!({ "list": shop, "done": true })).await;
    assert!(text(&r).contains("- [done] Salt"), "{}", text(&r));
    assert!(
        text(&r).starts_with(&format!(
            "Shopping [{shop}], a shopping list: 2 to do, 1 ticked off."
        )),
        "{}",
        text(&r)
    );
    let r = tool(c, &amy, "read_list", json!({ "kind": "todo" })).await;
    assert!(
        text(&r).contains("- Call the plumber, due 2026-11-20"),
        "{}",
        text(&r)
    );
    // Cy sees the kitchen only: the list there, and no other.
    let r = tool(c, &cy, "read_list", json!({ "kind": "shopping" })).await;
    assert_eq!(r["structuredContent"]["list"]["id"], weekend.as_str(), "{r}");
    assert_eq!(r["structuredContent"]["lists"].as_array().unwrap().len(), 1);
    let r = tool(c, &cy, "read_list", json!({ "list": shop })).await;
    assert_eq!(r["isError"], true);
    assert_eq!(r["structuredContent"]["error"]["code"], "not_found");
    let r = tool(c, &cy, "read_list", json!({ "kind": "todo" })).await;
    assert_eq!(r["isError"], true, "{r}");
}

/// A list of chores read by an assistant carries the asker's own stars,
/// never another person's (api.md, "More options").
#[tokio::test]
async fn read_list_answers_only_the_askers_own_stars() {
    use crate::lists::{self, Act, Kind, by_person, shop::Given};
    let h = home().await;
    let c = &h.core;
    let (_, bo) = connect(c, "u_bo", Right::See).await;
    let (_, cy) = connect(c, "u_cy", Right::See).await;
    let jobs = lists::add_list(c, "p_home", "Jobs", Some("p_kitchen".into()), Some(Kind::Chores))
        .await
        .unwrap();
    for (text, stars, who) in [("Feed the cat", 3, "u_bo"), ("Tidy up", 2, "u_cy")] {
        let act = |p: &str| Act {
            by: Some(by_person(p)),
            at: homesm_base::time::now_ms(),
        };
        let (it, _) = lists::add_item(c, &jobs, text, None, Given::default(), &act("u_amy"), None)
            .await
            .unwrap();
        let set = lists::ItemChange {
            stars: Some(json!(stars)),
            ..Default::default()
        };
        lists::change_item(c, &jobs, &it.id, set, &act("u_amy"), false, None)
            .await
            .unwrap();
        let tick = lists::ItemChange {
            done: Some(true),
            ..Default::default()
        };
        lists::change_item(c, &jobs, &it.id, tick, &act(who), false, None)
            .await
            .unwrap();
    }
    for (token, own) in [(&bo, json!({ "u_bo": 3 })), (&cy, json!({ "u_cy": 2 }))] {
        let r = tool(c, token, "read_list", json!({ "list": jobs })).await;
        assert_eq!(r["structuredContent"]["list"]["stars"], own, "{r}");
    }
}

/// 5-minute statistics asked for further back than they are kept read the
/// hourly rows there: the mean weighs each row by its time, an hour as
/// twelve 5 minutes, so 4 days at 10 °C and 10 days at 20 °C are a mean of
/// about 17 °C, not of the rows.
#[tokio::test]
async fn a_mean_across_hourly_and_five_minute_rows_weighs_each_by_its_time() {
    use homesm_base::time::{DAY, HOUR, MINUTE, format_rfc3339, now_ms, parse_rfc3339};
    let h = home().await;
    let c = &h.core;
    let (_, token) = connect(c, "u_amy", Right::See).await;
    let key = (
        h.number.clone(),
        "main".to_owned(),
        "number".to_owned(),
        "value".to_owned(),
    );
    let vid = *lock(&c.model).value_ids.get(&key).unwrap();
    let now = now_ms();
    let to = now - now.rem_euclid(HOUR) - HOUR;
    let from = to - 14 * DAY;
    let kept = crate::history::five_min_kept_from(now);
    // 10 in hourly rows before 5-minute rows are kept, 20 in 5-minute rows.
    let mut rows: Vec<(&str, i64, i64, f64)> = Vec::new();
    let mut t = from - from.rem_euclid(HOUR) + HOUR;
    while t < kept {
        rows.push(("stat_hour", t, HOUR, 10.0));
        t += HOUR;
    }
    let mut t = kept;
    while t <= to {
        rows.push(("stat_5min", t, 5 * MINUTE, 20.0));
        t += 5 * MINUTE;
    }
    let stored = rows.clone();
    c.db.call(move |dbs| {
        let tx = dbs.stats.unchecked_transaction().map_err(|e| e.to_string())?;
        for (table, start, _, mean) in &stored {
            let (col, len) = crate::history::stat_bucket(table);
            tx.execute(
                &format!(
                    "INSERT INTO {table} ({col}, value_id, start, mean, min, max, last, n) VALUES (?2 / {len}, ?1, ?2, ?3, ?3, ?3, ?3, 1)"
                ),
                params![vid, start, mean],
            )
            .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())
    })
    .await
    .unwrap();
    let r = tool(
        c,
        &token,
        "read_history",
        json!({ "device": h.number, "capability": "number", "value": "value",
                "from": format_rfc3339(from), "to": format_rfc3339(to), "resolution": "5m" }),
    )
    .await;
    let s = &r["structuredContent"];
    let before = parse_rfc3339(s["hourly_before"].as_str().unwrap()).unwrap();
    // What was read: hourly rows before `hourly_before`, 5-minute rows after.
    let read: Vec<&(&str, i64, i64, f64)> = rows
        .iter()
        .filter(|(table, start, _, _)| (*table == "stat_hour") == (*start < before))
        .collect();
    let time: f64 = read.iter().map(|r| r.2 as f64).sum();
    let want = read.iter().map(|r| r.2 as f64 * r.3).sum::<f64>() / time;
    assert!((want - 17.14).abs() < 0.1, "{want}");
    let mean = s["statistics"]["mean"].as_f64().unwrap();
    assert!(
        (mean - want).abs() < 1e-9,
        "{mean}, not {want}: {}",
        s["statistics"]
    );
    assert_eq!(s["statistics"]["count"], read.len(), "{}", s["statistics"]);
}

/// `read_history` gives a total's hourly or 5-minute rows as the view of
/// `GET /history/samples` does: the periods that ended and wait for the
/// next batch and the one that runs, each in place of a stored row of
/// its period. A plug reads 1,000 Wh at 10:05 and 1,100 Wh at 10:20; a
/// backup stores the hour from 10:00 with 100 Wh; then 1,400 Wh at 10:40,
/// so the hour holds 400 Wh. Then 1,500, 1,700 and 2,000 Wh at 11:10, 12:10
/// and 13:10 with no batch: the four hours hold 1,000 Wh.
#[tokio::test]
async fn read_history_holds_a_total_s_periods_not_written_yet() {
    let h = home().await;
    let c = &h.core;
    let (_, token) = connect(c, "u_amy", Right::Control).await;
    c.module_devices(
        "fake",
        vec![
            proto::Device::new(
                "plug",
                vec![],
                proto::Availability::Online,
                vec![proto::Part::new(
                    "main",
                    vec![proto::PartCapability::new("energy_meter")],
                )],
            )
            .kind("plug"),
        ],
        false,
    );
    let plug = lock(&c.model).device_id_for("fake", "plug").cloned().unwrap();
    let t = |s: &str| format!("2026-11-02T{s}Z");
    let at = |s: &str| homesm_base::time::parse_rfc3339(&t(s)).unwrap();
    let energy = |x: f64, s: &str| {
        proto::Reading::new(
            "plug",
            "main",
            "energy_meter",
            "imported",
            homesm_base::Data::Number(x),
        )
        .at(at(s))
        .quality(homesm_base::Quality::Fresh)
    };
    let hours = |from: &str, to: &str| {
        json!({
            "device": plug, "capability": "energy_meter", "value": "imported",
            "from": t(from), "to": t(to), "resolution": "1h",
        })
    };
    c.module_readings("fake", vec![energy(1000.0, "10:05:00")]);
    c.module_readings("fake", vec![energy(1100.0, "10:20:00")]);
    c.flush(true).await;
    c.module_readings("fake", vec![energy(1400.0, "10:40:00")]);
    let r = tool(c, &token, "read_history", hours("10:00:00", "11:00:00")).await;
    assert_eq!(
        r["structuredContent"]["statistics"],
        json!({ "count": 1, "sum": 400.0 }),
        "{r}"
    );
    for (x, s) in [(1500.0, "11:10:00"), (1700.0, "12:10:00"), (2000.0, "13:10:00")] {
        c.module_readings("fake", vec![energy(x, s)]);
    }
    let r = tool(c, &token, "read_history", hours("10:00:00", "14:00:00")).await;
    assert_eq!(
        r["structuredContent"]["statistics"],
        json!({ "count": 4, "sum": 1000.0 }),
        "{r}"
    );
}

/// `read_history`'s raw series read queued across the batch whose
/// write fails (the disk is full), as `GET /history/samples` reads them: a
/// plug reads 1,000 Wh at 10:10 and 1,100 Wh at 10:20 and is switched on at
/// 10:15 and off at 10:25; the batch is taken, the two series are asked and
/// wait on the database thread behind the write, and what the write did not
/// keep is put back before they read. Each has every reading and every
/// change once, before the next batch writes them and after.
#[tokio::test]
async fn read_history_s_raw_series_across_a_failing_write_has_each_reading_once() {
    let h = home().await;
    let c = &h.core;
    let (_, token) = connect(c, "u_amy", Right::Control).await;
    c.module_devices(
        "fake",
        vec![
            proto::Device::new(
                "plug",
                vec![],
                proto::Availability::Online,
                vec![proto::Part::new(
                    "main",
                    vec![
                        proto::PartCapability::new("energy_meter"),
                        proto::PartCapability::new("onoff"),
                    ],
                )],
            )
            .kind("plug"),
        ],
        false,
    );
    let plug = lock(&c.model).device_id_for("fake", "plug").cloned().unwrap();
    let t = |s: &str| format!("2026-11-02T{s}Z");
    let at = |s: &str| homesm_base::time::parse_rfc3339(&t(s)).unwrap();
    use homesm_base::Data;
    for (cap, value, data, s) in [
        ("energy_meter", "imported", Data::Number(1000.0), "10:10:00"),
        ("onoff", "on", Data::Bool(true), "10:15:00"),
        ("energy_meter", "imported", Data::Number(1100.0), "10:20:00"),
        ("onoff", "on", Data::Bool(false), "10:25:00"),
    ] {
        let r = proto::Reading::new("plug", "main", cap, value, data)
            .at(at(s))
            .quality(homesm_base::Quality::Fresh);
        c.module_readings("fake", vec![r]);
    }
    // The readings of the energy and the changes of the switch, as read.
    let ask = |switch: bool| {
        let (c, token, plug) = (c.clone(), token.clone(), plug.clone());
        tokio::spawn(async move {
            let (cap, value, key) = if switch {
                ("onoff", "on", "changes")
            } else {
                ("energy_meter", "imported", "points")
            };
            let args = json!({
                "device": plug, "capability": cap, "value": value,
                "from": "2026-11-02T10:00:00Z", "to": "2026-11-02T11:00:00Z", "resolution": "raw",
            });
            tool(&c, &token, "read_history", args).await["structuredContent"][key].clone()
        })
    };
    let shown = |s: &str| format!("2026-11-02T{s}.000Z");
    let each_once = [
        json!([[shown("10:10:00"), 1000.0], [shown("10:20:00"), 1100.0]]),
        json!([[shown("10:15:00"), true], [shown("10:25:00"), false]]),
    ];
    let read = async |asked: [tokio::task::JoinHandle<Json>; 2]| {
        let [a, b] = asked;
        [a.await.unwrap(), b.await.unwrap()]
    };
    assert_eq!(read([ask(false), ask(true)]).await, each_once);
    let week = at("10:00:00");
    let fail = |on: bool| {
        let sql = if on {
            "CREATE TEMP TRIGGER no_sample BEFORE INSERT ON sample BEGIN SELECT RAISE(ABORT, 'full'); END;
             CREATE TEMP TRIGGER no_state BEFORE INSERT ON state_change BEGIN SELECT RAISE(ABORT, 'full'); END;"
        } else {
            "DROP TRIGGER temp.no_sample; DROP TRIGGER temp.no_state;"
        };
        c.db.call(move |dbs| dbs.history(week)?.execute_batch(sql).map_err(|e| e.to_string()))
    };
    fail(true).await.unwrap();
    let (release, held) = crate::api::tests::hold_db(c).await;
    let c2 = c.clone();
    let flush = tokio::spawn(async move { c2.flush(false).await });
    crate::api::tests::writer_waiting(c, 1).await;
    let asked = [ask(false), ask(true)];
    crate::api::tests::writer_waiting(c, 3).await;
    assert_eq!(c.db.waiting(), 3, "the reads wait behind the write");
    release.send(()).unwrap();
    assert_eq!(read(asked).await, each_once);
    flush.await.unwrap();
    held.await.unwrap();
    fail(false).await.unwrap();
    c.flush(false).await;
    assert_eq!(read([ask(false), ask(true)]).await, each_once);
}
