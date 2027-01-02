//! Demo mode against a core of its own: the rule (what passes, what is
//! refused, every MCP tool), a visitor through the service the program
//! serves, `crate::app` (no sign-in, everything read, nothing changed, the
//! same problem code for every change, the headers of every answer on a
//! refusal too), the modules that do not start, the services that are not
//! reached, the machine that is not named, the visitors' limit, the data
//! folder a demo opens and makes again, also after a hard stop in the middle
//! of a write, and the past it writes.

use std::collections::HashSet;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use axum::extract::ConnectInfo;
use axum::http::HeaderMap;
use rusqlite::params;

use homesm_base::catalogue::Catalogue;
use homesm_base::time::{HOUR, MINUTE};

use super::folder::{MAKING, NEW_HOME};
use super::home::{
    Description, HOME, MAX_HOURS, MAX_INTERVALS, MAX_REQUESTS, STEP_MS, Series, noise, points, switches,
};
use super::when::minutes;
use super::*;
use crate::core::Config;
use crate::mcp::tools::{Confirmation, Step};
use crate::model::FIRST_HOME;
use crate::model::{Place, Right};

struct Home {
    core: Arc<Core>,
    dir: PathBuf,
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn config(dir: &Path) -> Config {
    Config {
        data_dir: dir.to_path_buf(),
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
    }
}

fn new_dir(what: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("homesm-demo-{what}-{}", homesm_base::ids::random(8)));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A demo core whose home has two rooms and the resident Amy, an
/// administrator, whom every visitor is.
async fn home() -> Home {
    let dir = new_dir("core");
    let core = Core::open_demo(config(&dir), None, None).await.unwrap();
    {
        let mut m = lock(&core.model);
        m.meta.name = "Demo home".into();
        m.meta.setup_done = true;
    }
    for (id, kind, parent) in [("p_home", "home", None), ("p_hall", "room", Some("p_home"))] {
        let (a, b, c) = (id.to_owned(), kind.to_owned(), parent.map(str::to_owned));
        core.db
            .call(move |dbs| {
                dbs.home
                    .execute(
                        "INSERT INTO place (id, name, type, parent, ord) VALUES (?1, ?1, ?2, ?3, 0)",
                        params![a, b, c],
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
                name: id.into(),
                kind: kind.into(),
                parent: parent.map(Into::into),
                order: 0,
                icon: None,
                home: "p_home".into(),
            },
        );
    }
    let amy = crate::api::tests::person(&core, "amy", Rights::administrator()).await;
    adopt(&core, core.demo.as_ref().unwrap(), &amy).await.unwrap();
    Home { core, dir }
}

/// A request with no credential to the service the program serves
/// (`crate::app`, which holds the demo's guard): its answer.
async fn answer(core: &Arc<Core>, method: &str, path: &str, body: Option<Json>) -> Response {
    let app = crate::app(core.clone());
    let peer: SocketAddr = "203.0.113.9:50000".parse().unwrap();
    let b = Request::builder()
        .method(method)
        .uri(path)
        .extension(ConnectInfo(peer));
    let req = match body {
        Some(j) => b
            .header("content-type", "application/json")
            .body(Body::from(j.to_string())),
        None => b.body(Body::empty()),
    }
    .unwrap();
    tower::ServiceExt::oneshot(app, req).await.unwrap()
}

/// As [`answer`]: the status and the body.
async fn call(core: &Arc<Core>, method: &str, path: &str, body: Option<Json>) -> (StatusCode, Json) {
    let r = answer(core, method, path, body).await;
    let status = r.status();
    let bytes = axum::body::to_bytes(r.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Json::Null))
}

fn refused(answer: &(StatusCode, Json)) -> bool {
    answer.0 == StatusCode::FORBIDDEN && answer.1["error"]["code"] == CODE
}

#[test]
fn the_rule() {
    let passes = |method: &str, path: &str| {
        refusal(&Method::from_bytes(method.as_bytes()).unwrap(), path, false).is_none()
    };
    // Reading passes: the API, the event connection, the web UI's files.
    for path in [
        "/api/v1/devices",
        "/api/v1/devices/d_door/still",
        "/api/v1/session",
        "/api/v1/history/samples",
        "/api/v1/modules",
        "/ws/v1/events",
        "/",
        "/assets/app.js",
        "/robots.txt",
    ] {
        assert!(passes("GET", path), "{path}");
        assert!(passes("HEAD", path), "{path}");
    }
    // Everything that could change anything is refused, whatever the route.
    for method in ["POST", "PUT", "PATCH", "DELETE"] {
        for path in [
            "/api/v1/devices/d_1/command",
            "/api/v1/places",
            "/api/v1/system",
            "/api/v1/system/setup",
            "/api/v1/session/sign-in",
            "/api/v1/people/u_amy",
            "/api/v1/modules/wled",
            "/api/v1/system/backups",
            "/api/v1/webhooks/w_1",
            "/api/v1/a/route/added/later",
            "/",
        ] {
            let e = refusal(&Method::from_bytes(method.as_bytes()).unwrap(), path, false).unwrap();
            assert_eq!(
                (e.status, e.code),
                (StatusCode::FORBIDDEN, CODE),
                "{method} {path}"
            );
        }
    }
    // Two requests that change nothing pass: MCP's transport, a document's check.
    assert!(passes("POST", "/mcp/v1") && passes("DELETE", "/mcp/v1"));
    assert!(passes("POST", "/api/v1/automation/check"));
    assert!(!passes("PUT", "/api/v1/automation/check"));
    assert!(!passes("POST", "/api/v1/automation/replay"));
    // In the home of a story the rule editor also asks when a draft would
    // run and what it would have done; chat is there, to read.
    let told = |method: &str, path: &str| {
        refusal(&Method::from_bytes(method.as_bytes()).unwrap(), path, true).is_none()
    };
    assert!(told("POST", "/api/v1/automation/replay") && told("POST", "/api/v1/automation/moments"));
    assert!(!told("POST", "/api/v1/automation/rules") && !told("POST", "/api/v1/automation/scenes/s/stop"));
    assert!(told("GET", "/api/v1/chat/conversations") && !told("POST", "/api/v1/chat/conversations"));
    assert!(!told("GET", "/api/v1/chat/export") && !passes("GET", "/api/v1/chat/conversations"));
    // What a visitor does not read: this machine's addresses, the home as a file.
    for path in [
        "/api/v1/system/interfaces",
        "/api/v1/system/backups",
        "/api/v1/system/backups/b_1",
        "/api/v1/package",
        "/api/v1/export",
        "/api/v1/export/history.csv",
    ] {
        assert!(!passes("GET", path), "{path}");
    }
    assert!(passes("GET", "/api/v1/system"));
    assert!(passes("GET", "/api/v1/exports"));
}

#[test]
fn every_mcp_tool_is_judged() {
    let tools = crate::mcp::tools::list(Right::Control);
    assert!(tools.len() >= 10);
    let reads = |name: &str| {
        let def = tools.iter().find(|t| t["name"] == name).unwrap();
        tool_refusal(def).is_none()
    };
    for t in &tools {
        let name = t["name"].as_str().unwrap();
        assert_eq!(
            reads(name),
            t["annotations"]["readOnlyHint"] == json!(true),
            "{name}"
        );
    }
    for name in [
        "list_devices",
        "read_history",
        "read_automation",
        "read_page_format",
        "list_drafts",
    ] {
        assert!(reads(name), "{name}");
    }
    for name in [
        "send_command",
        "run_automation",
        "draft_automation",
        "draft_page",
        "change_draft",
        "withdraw_draft",
    ] {
        assert!(!reads(name), "{name}");
    }
    // A tool with no mark is not taken to read.
    assert!(tool_refusal(&json!({ "name": "new_tool" })).is_some());
}

#[tokio::test]
async fn a_visitor_reads_everything_and_changes_nothing() {
    let h = home().await;
    let core = &h.core;
    // No sign-in: the session is the resident's, and the system says it is a demo.
    let (s, session) = call(core, "GET", "/api/v1/session", None).await;
    assert_eq!(s, StatusCode::OK, "{session}");
    assert_eq!(session["person"]["id"], "u_amy");
    assert_eq!(session["rights"]["home"], "administer");
    let (_, system) = call(core, "GET", "/api/v1/system", None).await;
    assert_eq!(system["demo"], true, "{system}");
    assert_eq!(system["setup_needed"], false);
    let (_, health) = call(core, "GET", "/api/v1/health", None).await;
    assert_eq!(health, json!({ "status": "ok", "demo": true }));
    for path in [
        "/api/v1/devices",
        "/api/v1/places",
        "/api/v1/people",
        "/api/v1/modules",
        "/api/v1/automation/rules",
        "/api/v1/homes/p_home/api/places",
    ] {
        let (s, v) = call(core, "GET", path, None).await;
        assert_eq!(s, StatusCode::OK, "{path}: {v}");
    }
    // A credential changes nothing: none is read.
    let (s, _) = call(core, "GET", "/api/v1/places", None).await;
    assert_eq!(s, StatusCode::OK);

    // Every kind of change gets the one problem code, and nothing is changed.
    let changes = [
        (
            "POST",
            "/api/v1/places",
            Some(json!({ "name": "Attic", "type": "room", "parent": "p_home" })),
        ),
        (
            "PATCH",
            "/api/v1/places/p_hall",
            Some(json!({ "name": "Entrance" })),
        ),
        ("DELETE", "/api/v1/places/p_hall", None),
        ("PUT", "/api/v1/quiet-hours", Some(json!({ "on": true }))),
        ("PATCH", "/api/v1/system", Some(json!({ "name": "Mine now" }))),
        ("POST", "/api/v1/people", Some(json!({ "name": "Eve" }))),
        ("DELETE", "/api/v1/people/u_amy", None),
        ("PATCH", "/api/v1/modules/wled", Some(json!({ "enabled": true }))),
        ("POST", "/api/v1/system/backups", None),
        ("POST", "/api/v1/system/safe-mode", Some(json!({ "on": true }))),
        ("POST", "/api/v1/tokens", Some(json!({ "name": "t" }))),
        (
            "POST",
            "/api/v1/session/sign-in",
            Some(json!({ "user": "amy", "password": "x" })),
        ),
        ("POST", "/api/v1/session/sign-out", None),
        ("POST", "/api/v1/system/setup", Some(json!({}))),
        ("POST", "/api/v1/webhooks/w_1", Some(json!({}))),
        (
            "POST",
            "/api/v1/homes/p_home/api/places",
            Some(json!({ "name": "Attic", "type": "room", "parent": "p_home" })),
        ),
    ];
    for (method, path, body) in changes {
        let a = call(core, method, path, body).await;
        assert!(refused(&a), "{method} {path}: {a:?}");
    }
    let (_, places) = call(core, "GET", "/api/v1/places", None).await;
    let names: Vec<&str> = places
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["id"].as_str())
        .collect();
    assert_eq!(names.len(), 2, "{places}");
    assert!(names.contains(&"p_hall"));
    let (_, system) = call(core, "GET", "/api/v1/system", None).await;
    assert_eq!(system["name"], "Demo home");
    assert!(!core.is_safe_mode());
    assert_eq!(lock(&core.model).people.len(), 1);

    // What is closed to reading is refused the same way, in a named home too.
    for path in [
        "/api/v1/system/interfaces",
        "/api/v1/system/backups",
        "/api/v1/package",
        "/api/v1/homes/p_home/api/system/interfaces",
    ] {
        let a = call(core, "GET", path, None).await;
        assert!(refused(&a), "{path}: {a:?}");
    }
    // A document's check keeps nothing, and answers.
    let (s, v) = call(
        core,
        "POST",
        "/api/v1/automation/check",
        Some(json!({ "format": 1 })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v["problems"].is_array(), "{v}");
}

#[tokio::test]
async fn a_core_that_is_no_demo_is_untouched() {
    let dir = new_dir("plain");
    let core = Core::open(config(&dir)).await.unwrap();
    assert!(!core.is_demo());
    // The guard passes everything on: the first run is asked for as ever.
    let (s, v) = call(&core, "GET", "/api/v1/session", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "{v}");
    assert_eq!(v["error"]["code"], "setup_needed");
    let (_, system) = call(&core, "GET", "/api/v1/system", None).await;
    assert!(system.get("demo").is_none(), "{system}");
    let (_, health) = call(&core, "GET", "/api/v1/health", None).await;
    assert_eq!(health, json!({ "status": "ok" }));
    let (s, v) = call(&core, "POST", "/api/v1/places", Some(json!({}))).await;
    assert_ne!(v["error"]["code"], CODE, "{s} {v}");
    // The address of a demo's other languages is none here: it is answered as any that is not there.
    let none = call(&core, "GET", "/api/v1/no/such/address", None).await;
    assert_eq!(call(&core, "GET", "/api/v1/demo/texts/de", None).await, none);
    assert!(system.get("demo_texts").is_none(), "{system}");
    assert!(
        core.host
            .list_json(&core)
            .iter()
            .all(|m| m.get("available").is_none())
    );
    drop(core);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn only_the_simulated_module_starts() {
    let h = home().await;
    let core = &h.core;
    let (_, modules) = call(core, "GET", "/api/v1/modules", None).await;
    let modules = modules.as_array().unwrap();
    assert!(modules.len() > 10);
    for m in modules {
        let sim = m["id"] == MODULE;
        assert_eq!(m.get("available").is_none(), sim, "{m}");
        if !sim {
            assert_eq!(m["available"], false);
            assert_eq!(m["state"], "stopped");
        }
    }
    // Asked to start, inside the core, another module stays stopped.
    crate::host::Host::start(core, "wled");
    crate::host::Host::start(core, "online");
    crate::host::Host::start_enabled(core);
    for id in ["wled", "online"] {
        assert_eq!(core.host.json(core, id).unwrap()["state"], "stopped", "{id}");
        assert!(!core.host.is_running(id));
    }
    // Nothing outside this machine is reached: no map service, no radar.
    let e = core
        .maps
        .tile(crate::maps::OPENFREEMAP, 3, 1, 2)
        .await
        .unwrap_err();
    assert!(
        e.message.contains("not a map service HomeSM reaches"),
        "{}",
        e.message
    );
    let (_, system) = call(core, "GET", "/api/v1/system", None).await;
    assert_eq!(system["maps"]["drawn"], true, "{system}");
    let e = core.maps.search("London", "en").await.unwrap_err();
    assert!(
        e.message.contains("not a map service HomeSM reaches"),
        "{}",
        e.message
    );
}

#[tokio::test]
async fn mcp_reads_and_changes_nothing() {
    let h = home().await;
    let core = &h.core;
    // No token: the visitor is the caller, offered every tool.
    let c = crate::mcp::caller(core, &HeaderMap::new()).unwrap();
    assert_eq!((c.person.as_str(), c.level), ("u_amy", Right::Control));
    let Step::Done(read) =
        crate::mcp::tools::call(core, &c, "list_places", &json!({}), Confirmation::None).await
    else {
        panic!("a confirmation")
    };
    assert_eq!(read["isError"], false, "{read}");
    for (tool, args) in [
        (
            "send_command",
            json!({ "device": "d_1", "capability": "onoff", "command": "turn_on" }),
        ),
        ("run_automation", json!({ "type": "scene", "id": "s" })),
        ("draft_automation", json!({})),
        ("draft_page", json!({})),
        ("withdraw_draft", json!({ "id": "x" })),
    ] {
        let Step::Done(r) = crate::mcp::tools::call(core, &c, tool, &args, Confirmation::Given).await else {
            panic!("a confirmation")
        };
        assert_eq!(r["isError"], true, "{tool}: {r}");
        assert_eq!(r["structuredContent"]["error"]["code"], CODE, "{tool}: {r}");
    }
    // Its transport is not refused by the rule: MCP's own answer comes.
    let (s, v) = call(
        core,
        "POST",
        "/mcp/v1",
        Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" })),
    )
    .await;
    assert_ne!(v["error"]["code"], CODE, "{s} {v}");
}

#[test]
fn the_visitors_limit() {
    let d = Demo::default();
    let now = 1_000_000;
    let all = REQUESTS.0 as usize;
    let each = REQUESTS_EACH.0 as usize;
    // Each request from another address: all together have so many.
    let of_many = |now: i64, from: u64| {
        (0..2 * all as u64)
            .filter(|i| d.admit(now, from + i, 1).is_ok())
            .count()
    };
    assert_eq!(of_many(now, 0), all);
    assert_eq!(d.admit(now, 1_000_000, 1), Err(1));
    // A second later a second's worth may come, and no more.
    assert_eq!(of_many(now + 1000, 10_000), 100);
    // Unused, it never grows past the burst.
    assert_eq!(of_many(now + 3_600_000, 20_000), all);
    // One address has its part: a burst, then a fifth of every second.
    let d = Demo::default();
    let of_one = |now: i64, who: u64| (0..2 * all).filter(|_| d.admit(now, who, 1).is_ok()).count();
    assert_eq!(of_one(now, 1), each);
    assert_eq!(of_one(now + 1000, 1), 20);
    // Three that ask for all they can use up what is there at once, and for
    // some 15 seconds what comes: then their bursts are gone, and each second
    // has a page's requests for someone else.
    for s in 60..140 {
        let now = now + s * 1000;
        for who in 1..=3 {
            of_one(now, who);
        }
        if s > 80 {
            assert_eq!(
                (0..40)
                    .filter(|_| d.admit(now, 1000 + s as u64, 1).is_ok())
                    .count(),
                40,
                "second {s}"
            );
        }
    }
}

/// Uses up the visitors' requests as of `at`: more than there are takes all.
fn use_up(demo: &Demo, at: i64) {
    lock(&demo.limits).requests.count(at, u64::MAX, REQUESTS.0);
}

#[tokio::test]
async fn a_request_past_the_limit_waits() {
    let h = home().await;
    let core = &h.core;
    let (s, _) = call(core, "GET", "/api/v1/health", None).await;
    assert_eq!(s, StatusCode::OK);
    let demo = core.demo.as_ref().unwrap();
    for (method, path) in [
        ("GET", "/api/v1/places"),
        ("POST", "/api/v1/places"),
        ("POST", "/mcp/v1"),
    ] {
        // The visitors' requests are used up as of a minute from now, before
        // each call: a call counts from its own time on, so the time the
        // call before it took would otherwise bring a request back.
        use_up(demo, now_ms() + 60_000);
        let (s, v) = call(core, method, path, None).await;
        assert_eq!(s, StatusCode::TOO_MANY_REQUESTS, "{path}: {v}");
        assert_eq!(v["error"]["code"], "limit_reached");
        assert_eq!(v["error"]["limit"], "demo_requests");
        assert_eq!(v["error"]["retry_after_s"], 1);
    }
    // Whether it lives is answered all the same: a service manager that was
    // told of too many visitors would start the demo again under them. The
    // web UI's page and files are not counted, nor what a crawler asks
    // first. (This home has no web UI installed: its note at a page of the
    // app, 404 for a file.)
    for (path, status) in [
        ("/api/v1/health", StatusCode::OK),
        ("/", StatusCode::OK),
        ("/assets/app.js", StatusCode::NOT_FOUND),
        ("/robots.txt", StatusCode::OK),
    ] {
        let (s, _) = call(core, "GET", path, None).await;
        assert_eq!(s, status, "{path}");
    }
}

/// The names of what a folder holds, in order.
fn holds(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn mark_of(dir: &Path) -> Option<String> {
    let c = crate::db::open_read(&dir.join("home.db")).unwrap();
    c.query_row("SELECT value FROM meta WHERE key = 'demo'", [], |r| r.get(0))
        .ok()
}

/// The demo home is made through the program's one service, as an undo's
/// steps are sent: no router is built for it, its requests
/// pass the guard that stands in that service as the core's own, and the
/// guard still refuses a visitor's change once the home is made. The
/// simulated module runs in the test as the service manager would run it.
#[tokio::test]
async fn the_demo_home_is_made_through_the_programs_one_service() {
    let dir = new_dir("made");
    let run = dir.join("run");
    std::fs::create_dir_all(&run).unwrap();
    prepare_folder(&dir, true).unwrap();
    let sim_data = dir.join("sim-data");
    std::fs::create_dir_all(&sim_data).unwrap();
    let sim = tokio::spawn(homesm_sim::run(homesm_modkit::Args {
        endpoint: homesm_protocol::transport::endpoint_for(&run, MODULE),
        data_dir: sim_data,
        memory_mib: None,
        core_uid: None,
        rest: Vec::new(),
    }));
    let mut cfg = config(&dir);
    cfg.service_modules = vec![MODULE.into()];
    let core = Core::open_demo(cfg, None, None).await.unwrap();
    // As the program starts it: the machine's device, which the description names.
    crate::machine::start(&core);
    let app = crate::app(core.clone());
    let built = crate::api::routers_built();
    start(&core, &app, None).await.unwrap();
    assert_eq!(
        crate::api::routers_built(),
        built,
        "making the demo home built no router"
    );
    let resident = mark_of(&dir).unwrap();
    assert!(
        resident.starts_with("u_"),
        "the mark names the resident: {resident}"
    );
    assert!(lock(&core.model).meta.setup_done);
    let d: Description = serde_json::from_str(HOME).unwrap();
    assert!(
        d.devices.iter().all(|id| device(&core, id).is_some()),
        "every device of the description"
    );
    // The past has its statistics too, per 5 minutes and per hour, though
    // the devices' readings of now came first.
    let (did, part) = lock(&core.model)
        .values
        .keys()
        .find(|k| k.2 == "temperature_measurement" && k.3 == "temperature")
        .map(|k| (k.0.clone(), k.1.clone()))
        .unwrap();
    let now = now_ms();
    for (resolution, at_least) in [("5m", 500), ("1h", 45)] {
        let (s, v) = call(
            &core,
            "GET",
            &format!(
                "/api/v1/history/samples?device={did}&part={part}&capability=temperature_measurement&value=temperature&from={}&to={}&resolution={resolution}",
                homesm_base::time::format_rfc3339(now - 47 * HOUR),
                homesm_base::time::format_rfc3339(now)
            ),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let points = v["points"].as_array().cloned().unwrap_or_default();
        assert!(
            points.len() >= at_least,
            "{resolution}: {} points: {v}",
            points.len()
        );
        assert!(
            points.iter().all(|p| p.as_array().is_some_and(|p| p.len() == 4)),
            "no flags: {v}"
        );
    }
    // A visitor's change, through the same service, is still refused.
    let r = call(
        &core,
        "POST",
        "/api/v1/places",
        Some(json!({ "name": "Attic", "type": "room", "parent": FIRST_HOME })),
    )
    .await;
    assert!(refused(&r), "{r:?}");
    sim.abort();
    drop(core);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn the_data_folder_a_demo_opens() {
    // An empty folder: a home may start there, and a demo takes it with its
    // mark, before anything else is written.
    let empty = new_dir("empty");
    std::fs::create_dir_all(empty.join("run")).unwrap();
    std::fs::write(empty.join("starts"), "1").unwrap();
    assert!(prepare_folder(&empty, false).is_ok());
    assert_eq!(holds(&empty), ["run", "starts"]);
    assert!(prepare_folder(&empty, true).is_ok());
    assert_eq!(holds(&empty), ["home.db", "run", "starts"]);
    assert_eq!(mark_of(&empty).as_deref(), Some(MAKING));
    // From then on it is a demo's: no home starts there.
    let e = prepare_folder(&empty, false).unwrap_err();
    assert!(e.contains("opens only with --demo"), "{e}");

    // A home people live in: never as a demo, set up or not, and left as it is.
    let real = new_dir("real");
    let core = Core::open(config(&real)).await.unwrap();
    drop(core);
    let before = holds(&real);
    let e = prepare_folder(&real, true).unwrap_err();
    assert!(e.contains("--demo opens only a home that demo mode made"), "{e}");
    assert_eq!(holds(&real), before);
    assert!(prepare_folder(&real, false).is_ok());

    // Files without a home (a kept backup, say) are not a demo's either.
    let files = new_dir("files");
    std::fs::create_dir_all(files.join("backups")).unwrap();
    assert!(prepare_folder(&files, true).is_err());
    assert_eq!(holds(&files), ["backups"]);
    assert!(prepare_folder(&files, false).is_ok());

    // A demo's `home.db` that was not put in place is no home: the folder is taken again.
    let half = new_dir("half");
    std::fs::write(half.join(NEW_HOME), "not finished").unwrap();
    assert!(prepare_folder(&half, true).is_ok());
    assert_eq!(holds(&half), ["home.db"]);
    assert_eq!(mark_of(&half).as_deref(), Some(MAKING));

    for d in [empty, real, files, half] {
        let _ = std::fs::remove_dir_all(d);
    }
}

/// Leaves `home.db` as a program does that was killed in the middle of a write: some pages of a
/// transaction that never ended are in the file, and what they held before is in the journal
/// beside it, from which SQLite puts them back at the next open that may write.
fn killed_while_writing(dir: &Path) {
    let files = ["home.db", "home.db-journal"].map(|n| dir.join(n));
    let c = rusqlite::Connection::open(&files[0]).unwrap();
    // More than so small a page cache holds: it is written out before the transaction ends.
    c.execute_batch(
        "PRAGMA journal_mode = DELETE; PRAGMA cache_size = 1;
         BEGIN;
         CREATE TABLE half (n INTEGER, text TEXT);
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 500)
         INSERT INTO half SELECT i, hex(randomblob(200)) FROM n;",
    )
    .unwrap();
    let left = files.each_ref().map(|f| std::fs::read(f).unwrap());
    drop(c);
    for (file, bytes) in files.iter().zip(left) {
        std::fs::write(file, bytes).unwrap();
    }
    // It is what this is about: a connection that only reads gets no answer from it.
    let asked = crate::db::open_read(&files[0])
        .unwrap()
        .query_row("SELECT count(*) FROM meta", [], |r| r.get::<_, i64>(0));
    assert!(asked.is_err(), "{asked:?}");
}

#[test]
fn a_demo_killed_while_writing_is_no_home_to_live_in() {
    let dir = new_dir("killed");
    prepare_folder(&dir, true).unwrap();
    killed_while_writing(&dir);
    let e = prepare_folder(&dir, false).unwrap_err();
    assert!(e.contains("opens only with --demo"), "{e}");
    assert_eq!(mark_of(&dir).as_deref(), Some(MAKING));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_demo_killed_while_writing_comes_back_by_itself() {
    let dir = new_dir("killed-again");
    prepare_folder(&dir, true).unwrap();
    std::fs::create_dir_all(dir.join("history")).unwrap();
    killed_while_writing(&dir);
    prepare_folder(&dir, true).unwrap();
    assert_eq!(holds(&dir), ["home.db"]);
    assert_eq!(mark_of(&dir).as_deref(), Some(MAKING));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_home_killed_while_writing_is_never_a_demos_and_loses_nothing() {
    let real = new_dir("killed-real");
    rusqlite::Connection::open(real.join("home.db"))
        .unwrap()
        .execute_batch(
            "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO meta (key, value) VALUES ('name', 'Our home');",
        )
        .unwrap();
    std::fs::create_dir_all(real.join("history")).unwrap();
    killed_while_writing(&real);
    let e = prepare_folder(&real, true).unwrap_err();
    assert!(e.contains("--demo opens only a home that demo mode made"), "{e}");
    assert!(prepare_folder(&real, false).is_ok());
    assert_eq!(holds(&real), ["history", "home.db"]);
    let c = crate::db::open_read(&real.join("home.db")).unwrap();
    let (name, tables): (String, i64) = c
        .query_row(
            "SELECT value, (SELECT count(*) FROM sqlite_master WHERE type = 'table') FROM meta WHERE key = 'name'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((name.as_str(), tables), ("Our home", 1));
    drop(c);

    // A file that is no database is no demo's, and is left as it is for the core to say so.
    std::fs::write(
        real.join("home.db"),
        "not a database, and long enough to be looked at",
    )
    .unwrap();
    let before = std::fs::read(real.join("home.db")).unwrap();
    assert!(prepare_folder(&real, true).is_err());
    assert!(prepare_folder(&real, false).is_ok());
    assert_eq!(std::fs::read(real.join("home.db")).unwrap(), before);
    let _ = std::fs::remove_dir_all(real);
}

#[tokio::test]
async fn a_demo_home_that_was_not_finished_is_made_again() {
    // A first start that failed: the folder was taken and the core opened
    // in it, and the home was never finished.
    let dir = new_dir("unfinished");
    std::fs::create_dir_all(dir.join("run")).unwrap();
    prepare_folder(&dir, true).unwrap();
    let core = Core::open_demo(config(&dir), None, None).await.unwrap();
    core.db
        .call(|dbs| {
            dbs.home
                .execute(
                    "INSERT INTO place (id, name, type, parent, ord) VALUES ('p_half', 'Half', 'room', NULL, 0)",
                    [],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    // The core made its tables in the file that held the mark, and kept the mark.
    assert_eq!(mark_of(&dir).as_deref(), Some(MAKING));
    drop(core);
    std::fs::write(dir.join("run").join("sim.sock"), "").unwrap();
    assert!(dir.join("secrets.db").is_file() && dir.join("history").is_dir());
    assert!(prepare_folder(&dir, false).is_err());

    // The next start empties the folder and takes it again: the mark says
    // that a demo made all of it.
    prepare_folder(&dir, true).unwrap();
    assert_eq!(holds(&dir), ["home.db", "run"]);
    assert!(dir.join("run").join("sim.sock").is_file());
    assert_eq!(mark_of(&dir).as_deref(), Some(MAKING));
    let c = crate::db::open_read(&dir.join("home.db")).unwrap();
    let tables: i64 = c
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(tables, 1, "only the mark's table");
    drop(c);
    // A core opens in it as in a new folder, with nothing of the half home.
    let core = Core::open_demo(config(&dir), None, None).await.unwrap();
    assert!(!lock(&core.model).meta.setup_done);
    assert!(!lock(&core.model).places.contains_key("p_half"));

    // Once the home is finished its mark names the resident, and a start keeps all of it.
    mark(&core, "u_amy").await.unwrap();
    drop(core);
    let before = holds(&dir);
    assert!(before.contains(&"secrets.db".to_owned()));
    prepare_folder(&dir, true).unwrap();
    assert_eq!(holds(&dir), before);
    assert_eq!(mark_of(&dir).as_deref(), Some("u_amy"));
    let e = prepare_folder(&dir, false).unwrap_err();
    assert!(e.contains("opens only with --demo"), "{e}");

    // A core in a folder that was not taken makes no home there.
    let plain = new_dir("unmarked");
    let core = Core::open_demo(config(&plain), None, None).await.unwrap();
    let e = start(&core, &crate::app(core.clone()), None).await.unwrap_err();
    assert!(e.contains("not a demo's"), "{e}");
    drop(core);
    for d in [dir, plain] {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[tokio::test]
async fn a_refusal_carries_the_headers_of_every_answer() {
    let h = home().await;
    let core = &h.core;
    // What `web::headers` puts on an answer, read from one that a route made.
    let plain = answer(core, "GET", "/api/v1/health", None).await;
    assert_eq!(plain.status(), StatusCode::OK);
    let every: Vec<_> = plain
        .headers()
        .iter()
        .filter(|(n, _)| {
            n.as_str().starts_with("x-") || *n == "referrer-policy" || *n == header::CACHE_CONTROL
        })
        .map(|(n, v)| (n.clone(), v.clone()))
        .collect();
    assert!(
        every.iter().any(|(n, _)| n == "x-content-type-options"),
        "{every:?}"
    );
    // The guard's own answers leave through the same layer.
    let refused = answer(core, "POST", "/api/v1/places", Some(json!({}))).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let demo = core.demo.as_ref().unwrap();
    use_up(demo, now_ms() + 60_000);
    let limited = answer(core, "GET", "/api/v1/places", None).await;
    assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
    for r in [&refused, &limited] {
        for (name, value) in &every {
            assert_eq!(r.headers().get(name), Some(value), "{name} on {}", r.status());
        }
    }
}

#[tokio::test]
async fn the_machine_is_not_named() {
    let h = home().await;
    let core = &h.core;
    crate::machine::start(core);
    let r = answer(core, "GET", "/api/v1/devices", None).await;
    let bytes = axum::body::to_bytes(r.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let devices: Json = serde_json::from_slice(&bytes).unwrap();
    let machine = devices
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["module"] == crate::machine::MODULE)
        .unwrap();
    // Its readings are there; its name, model and system are not.
    assert_eq!(machine["name"], "This machine", "{machine}");
    assert_eq!(machine["model"], crate::machine::UNKNOWN_MODEL, "{machine}");
    assert!(machine.get("versions").is_none(), "{machine}");
    assert!(machine["parts"].as_array().unwrap().len() >= 3);
    let (_, system) = call(core, "GET", "/api/v1/system", None).await;
    assert_eq!(
        system["machine"]["model"],
        crate::machine::UNKNOWN_MODEL,
        "{system}"
    );
    // No answer says which kernel the machine runs.
    if let Ok(release) = std::fs::read_to_string("/proc/sys/kernel/osrelease") {
        let release = release.trim();
        assert!(!release.is_empty());
        assert!(!text.contains(release), "{text}");
        assert!(!system.to_string().contains(release), "{system}");
    }
}

#[tokio::test]
async fn the_rain_radar_reaches_no_service() {
    let h = home().await;
    let core = &h.core;
    // A place that has a radar source, which a demo never asks.
    lock(&core.model).meta.location = Some((53.55, 9.99));
    let plan = crate::radar::plan(core, "p_home").unwrap();
    let listing = core.radar.listing(&plan, now_ms()).await;
    assert!(listing.frames.is_empty());
    assert_eq!(
        listing.problem.as_deref(),
        Some("a demo reaches no radar service")
    );
    // The API says so with an answer that lists no pictures.
    let (s, v) = call(core, "GET", "/api/v1/maps/radar", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["frames"], json!([]), "{v}");
    assert_eq!(v["problem"], "a demo reaches no radar service", "{v}");
    assert_eq!(v["source"]["id"], plan.source.id);
    // A picture is none of the listed ones: nothing is fetched for it.
    let frame = format!(
        "/api/v1/maps/radar/{}/{}/{}.png",
        plan.source.id,
        plan.area,
        crate::radar::stamp(now_ms())
    );
    let (s, v) = call(core, "GET", &frame, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
}

#[test]
fn the_past_is_drawn_around_now() {
    let tz = TimeZone::named("Europe/London").unwrap();
    let s = Series {
        capability: "temperature_measurement".into(),
        value: "temperature".into(),
        swing: 1.0,
        peak_hour: 15.0,
        noise: 0.05,
        step: 0.1,
        min: None,
        max: Some(23.0),
    };
    let now = 1_800_000_000_000;
    let pts = points(&s, &tz, 7, 21.5, now - 48 * HOUR, now);
    assert_eq!(pts.len(), 48 * 12);
    assert!(pts.windows(2).all(|w| w[1].0 - w[0].0 == STEP_MS));
    assert!(pts.last().unwrap().0 < now);
    // It ends where the device reads now, moves over the day and keeps its bounds.
    assert!((pts.last().unwrap().1 - 21.5).abs() < 0.3, "{:?}", pts.last());
    let (lo, hi) = pts
        .iter()
        .fold((f64::MAX, f64::MIN), |(lo, hi), (_, v)| (lo.min(*v), hi.max(*v)));
    assert!(hi - lo > 1.5 && hi <= 23.0, "{lo} {hi}");
    // The same every time it is made.
    assert_eq!(pts, points(&s, &tz, 7, 21.5, now - 48 * HOUR, now));
    assert!((0..1000).all(|n| (-1.0..=1.0).contains(&noise(3, n))));

    // On from 06:40 to 07:25 every day: switched on and off once a day.
    let on = [(minutes("06:40").unwrap(), minutes("07:25").unwrap())];
    let sw = switches(&on, &tz, now - 48 * HOUR, now);
    assert_eq!(sw.len(), 4, "{sw:?}");
    assert!(
        sw.chunks(2)
            .all(|p| p[0].1 && !p[1].1 && p[1].0 - p[0].0 == 45 * MINUTE)
    );
    let c = tz.civil(sw[0].0);
    assert_eq!((c.hour, c.minute), (6, 40));
    // Still on now: the last switching on is left to the device itself.
    let all_day = [(0, 24 * 60)];
    assert!(switches(&all_day, &tz, now - 48 * HOUR, now).is_empty());
    assert_eq!(minutes("24:00"), None);
}

#[test]
fn the_description_is_read() {
    let d: Description = serde_json::from_str(HOME).unwrap();
    assert_eq!(d.format, 1);
    assert_eq!(d.first_run["person"]["user"], "amy");
    assert!(d.first_run["person"].get("password").is_none());
    assert!(!d.rooms.is_empty() && d.requests.len() <= MAX_REQUESTS);
    // Every device the requests and the past name is one the home waits for.
    let mut mentioned = Vec::new();
    fn collect(v: &Json, out: &mut Vec<String>) {
        match v {
            Json::String(s) => out.extend(s.strip_prefix("sim:").map(str::to_owned)),
            Json::Array(a) => a.iter().for_each(|x| collect(x, out)),
            Json::Object(o) => o.values().for_each(|x| collect(x, out)),
            _ => {}
        }
    }
    for r in &d.requests {
        collect(&r.body, &mut mentioned);
        mentioned.extend(
            r.path
                .split('/')
                .filter_map(|seg| seg.strip_prefix("sim:"))
                .map(str::to_owned),
        );
        assert!(
            refusal(
                &Method::from_bytes(r.method.as_bytes()).unwrap(),
                &format!("/api/v1{}", r.path),
                false
            )
            .is_some()
        );
    }
    for s in &d.history.switched {
        mentioned.extend(s.device.strip_prefix("sim:").map(str::to_owned));
        assert!(s.on.len() <= MAX_INTERVALS);
        assert!(
            s.on.iter()
                .all(|(a, b)| minutes(a) < minutes(b) && minutes(a).is_some())
        );
    }
    assert!(!mentioned.is_empty());
    for id in mentioned {
        assert!(d.devices.contains(&id), "{id}");
    }
    assert!((1..=MAX_HOURS).contains(&d.history.hours));
    let cat = Catalogue::get();
    for s in &d.history.series {
        let v = cat.capability(&s.capability).and_then(|c| c.value(&s.value));
        assert!(v.is_some(), "{}.{}", s.capability, s.value);
    }
}

/// The simulated households count their days from the story's now, which is
/// not the machine's when a demo is tried at another time.
#[test]
fn the_households_are_made_when_the_demo_starts() {
    let now = homesm_base::time::parse_rfc3339("2026-07-14T09:30:00Z").unwrap();
    let made = |file: &str| {
        let out = maker::lived_in(file, now).unwrap();
        let read: Json = serde_saphyr::from_str(&out).unwrap();
        (read["house"]["made"].clone(), read)
    };
    for file in [
        "format: 1\nhouse:\n  homes:\n    family: {}\ndevices: []\n", // text-spaces: meant
        "format: 1\nhouse:\n    # Who lives here.\n\n    homes: {family: {}}\ndevices: []\n", // text-spaces: meant
        "format: 1\nhouse: {homes: {family: {}}}\ndevices: []",
    ] {
        let (at, read) = made(file);
        assert_eq!(at, "2026-07-14T09:30:00.000Z", "{file}");
        assert!(read["house"]["homes"]["family"].is_object(), "{file}");
        assert!(read["devices"].is_array(), "{file}");
    }
    // Devices without a household stay as they are written.
    let plain = "format: 1\ndevices:\n  - {id: lamp, type: white_lamp, label: house}\n";
    assert_eq!(maker::lived_in(plain, now).unwrap(), plain);
    let said = "house:\n  made: \"2020-01-01T00:00:00Z\"\n  homes: {}\n";
    assert!(
        maker::lived_in(said, now)
            .unwrap_err()
            .contains("not the file's to say")
    );
}

/// Adds the devices the simulated module brings in the story: the one in
/// place of a broken `x`, which the story then puts in its place, is `x_new`.
fn replaced(entry: &Json, there: &mut HashSet<String>) {
    match entry {
        Json::Array(all) => all.iter().for_each(|e| replaced(e, there)),
        Json::Object(o) => {
            let old = o
                .get("path")
                .and_then(Json::as_str)
                .and_then(|p| p.strip_prefix("/devices/sim:")?.strip_suffix("/replace"));
            if let Some(old) = old.filter(|old| there.contains(*old)) {
                let new = format!("{old}_new");
                if entry["body"]["with"] == format!("sim:{new}") {
                    there.insert(new);
                }
            }
            o.values().for_each(|e| replaced(e, there));
        }
        _ => {}
    }
}

/// The story the program ships is one it can tell: read as a start reads it,
/// at times of the year and of the day that leave out other moments, and
/// every simulated device it names is one of its home file.
#[test]
fn the_demos_own_story_is_sound() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../demo");
    for start in [
        "2026-12-30T04:00:00+00:00",
        "2027-01-01T18:30:00+00:00",
        "2027-03-28T11:00:00+01:00",
        "2027-07-14T15:20:00+01:00",
    ] {
        let now = homesm_base::time::parse_rfc3339(start).unwrap();
        if let Err(faults) = story::read(&folder, |_| now) {
            panic!("a demo that starts at {start}:\n{faults}");
        }
    }
    let home = std::fs::read_to_string(folder.join("home.yaml")).unwrap();
    let home: Json = serde_saphyr::from_str(&home).unwrap();
    let there: HashSet<&str> = home["devices"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|d| d["id"].as_str())
        .collect();
    let mut there: HashSet<String> = there.into_iter().map(str::to_owned).collect();
    let mut texts = Vec::new();
    for f in std::fs::read_dir(&folder).unwrap().flatten().map(|f| f.path()) {
        if f.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let text = std::fs::read_to_string(&f).unwrap();
        replaced(&serde_json::from_str(&text).unwrap(), &mut there);
        texts.push((f.file_name().unwrap().display().to_string(), text));
    }
    let mut nowhere = std::collections::BTreeSet::new();
    for (file, text) in &texts {
        for part in text.split("sim:").skip(1) {
            let id: String = part
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if !id.is_empty() && !there.contains(&id) {
                nowhere.insert(format!("{file}: sim:{id}"));
            }
        }
    }
    assert!(nowhere.is_empty(), "not in home.yaml: {nowhere:?}");
}

/// Who writes a story sees every fault that can be known before it is told,
/// not the first alone.
#[test]
fn a_story_says_each_of_its_faults() {
    let dir = new_dir("faults");
    let write = |days: Json| {
        let doc = json!({
            "format": 2,
            "first_run": { "home_name": "Ours", "person": { "name": "Amy", "user": "amy" }, "time_zone": "Europe/London" },
            "visitors": [{ "person": "amy" }, { "person": "ben" }],
            "include": ["days.json", "none.json"],
        });
        std::fs::write(dir.join("story.json"), doc.to_string()).unwrap();
        std::fs::write(dir.join("days.json"), days.to_string()).unwrap();
        let said = story::read(&dir, |_| homesm_base::time::now_ms())
            .map(|_| ())
            .unwrap_err();
        said.lines().map(str::to_owned).collect::<Vec<_>>()
    };
    let list = |name: &str| json!({ "method": "POST", "path": "/lists", "body": { "name": name } });
    // What cannot be read, in every file; what follows from it is not said.
    let said = write(json!([
        { "at": "-2d 10:00", "months": "7", "do": [list("{nobody}")] },
        { "at": "-2d", "do": [list("a")] },
        { "at": "-1d 10:00", "do": [list("fine")] }
    ]));
    assert_eq!(said.len(), 3, "{said:#?}");
    assert!(
        said[0].starts_with("days.json, moment 1 (\"-2d 10:00\"): \"7\" are no months"),
        "{said:#?}"
    );
    assert!(said[1].starts_with("days.json, moment 2"), "{said:#?}");
    assert!(said[2].starts_with("none.json cannot be read"), "{said:#?}");
    // Then the names and the files, each where it stands.
    std::fs::write(dir.join("none.json"), "[]").unwrap();
    let said = write(json!([
        { "at": "-2d 10:00", "do": [list("{later}"), { "method": "POST", "path": "/lists", "keep": "shop" }] },
        { "at": "-1d 10:00", "do": [
            { "method": "POST", "path": "/lists", "keep": "shop" },
            { "method": "POST", "path": "/lists", "keep": "later" },
            { "method": "PUT", "path": "/people/{amy}/picture", "file": "pictures/none.webp" }
        ] }
    ]));
    let has = |what: &str| said.iter().any(|l| l.contains(what));
    assert_eq!(said.len(), 4, "{said:#?}");
    assert!(
        has("{later} is kept only later") && has("\"shop\" is kept twice"),
        "{said:#?}"
    );
    assert!(
        has("nobody is always kept as \"ben\"") && has("pictures/none.webp cannot be read"),
        "{said:#?}"
    );
    // Someone reads their notifications: who, and by which fields one stays.
    let said = write(json!([
        { "at": "-2d 10:00", "do": [{ "read": "notifications", "but": [{ "text": "Holiday" }] }] },
        { "at": "-2d 11:00", "do": [{ "read": "notifications", "but": [{}] }] },
        { "at": "-2d 12:00", "do": [{ "read": "messages" }] },
    ]));
    assert_eq!(said.len(), 3, "{said:#?}");
    assert!(
        said[0].contains("unknown field `text`, expected one of `title`, `message`, `importance`, `home`"),
        "{said:#?}"
    );
    assert!(said[1].contains("but: {} is every notification"), "{said:#?}");
    assert!(
        said[2].contains("read: \"messages\" is \"notifications\""),
        "{said:#?}"
    );
    let said = write(json!([
        { "at": "-3d 10:00", "do": [{ "method": "POST", "path": "/people", "keep": "ben" }] },
        { "at": "-2d 10:00", "do": [{ "read": "notifications", "as": "eva", "but": [{ "home": "{cabin.id}" }] }] },
    ]));
    assert_eq!(said.len(), 2, "{said:#?}");
    assert!(
        said.iter().any(|l| l.contains("nothing is kept as {eva}"))
            && said.iter().any(|l| l.contains("nothing is kept as {cabin}")),
        "{said:#?}"
    );
    // A line of a chat links a list by the name it is kept under.
    let said = write(json!([
        { "at": "-3d 10:00", "do": [{ "method": "POST", "path": "/lists", "keep": "shop" }] },
        { "at": "-2d 10:00", "do": [{ "chat": "{shop}", "say": [
            { "as": "amy", "text": "Look", "link": { "list": "{shop}" } },
            { "as": "amy", "link": [{ "list": "{shop}" }, { "list": "{films}" }] }
        ] }] },
    ]));
    let kept: Vec<_> = said.iter().filter(|l| l.contains("nothing is kept")).collect();
    assert_eq!(kept.len(), 1, "{said:#?}");
    assert!(kept[0].contains("{films}"), "{said:#?}");
    // A device by its name anywhere in a story, an event by its title and the
    // name its calendar is kept under, and nothing else.
    let said = write(json!([
        { "at": "-3d 10:00", "do": [{ "method": "POST", "path": "/calendars", "keep": "club" }] },
        { "at": "-2d 10:00", "do": [{ "chat": "{club}", "say": [
            { "as": "amy", "link": [{ "device": "sim:kettle" }, { "device": "sim:kettle", "part": "main" }] },
            { "as": "amy", "link": { "event": "Party", "calendar": "{party}", "day": "@day:+0" } },
            { "as": "amy", "link": [{ "place": "{hall}" }, { "document": "scenes/evening" }] }
        ] }] },
    ]));
    let kept: Vec<_> = said.iter().filter(|l| l.contains("nothing is kept")).collect();
    assert_eq!(kept.len(), 2, "{said:#?}");
    assert!(
        kept[0].contains("{hall}") && kept[1].contains("{party}"),
        "{said:#?}"
    );
    for link in [
        json!({ "document": "evening" }),
        json!({ "document": "recipes/evening" }),
        json!({ "place": "{club}", "list": "{club}" }),
        json!({ "device": "kettle" }),
        json!({ "event": "Party" }),
        json!({ "event": "Party", "calendar": "{club}", "day": "tomorrow" }),
        json!({ "list": "{club}", "device": "sim:kettle" }),
    ] {
        let said = write(json!([
            { "at": "-3d 10:00", "do": [{ "method": "POST", "path": "/calendars", "keep": "club" }] },
            { "at": "-2d 10:00", "do": [{ "chat": "{club}", "say": [{ "as": "amy", "link": link }] }] },
        ]));
        assert!(
            said.iter().any(|l| l.contains("link is a list")),
            "{link}: {said:#?}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Where a test's core listens, served as the program serves it, until the
/// test's runtime ends.
async fn served(core: &Arc<Core>) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    let listener = crate::proxy::Listener::new(listener).unwrap();
    let core = core.clone();
    tokio::spawn(async move { crate::serve_home(&core, listener, crate::app(core.clone())).await });
    at
}

type Live = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

/// An event connection of whoever the proxy says asks from `from`, or the
/// refusal's status, `limit` and `retry_after_s`.
async fn connect(at: SocketAddr, from: &str) -> Result<Live, (u16, String, i64)> {
    use tokio_tungstenite::tungstenite::{Error, client::IntoClientRequest};
    let mut req = format!("ws://{at}/ws/v1/events").into_client_request().unwrap();
    req.headers_mut()
        .insert("x-forwarded-for", HeaderValue::from_str(from).unwrap());
    let stream = tokio::net::TcpStream::connect(at).await.unwrap();
    match tokio_tungstenite::client_async(req, stream).await {
        Ok((ws, _)) => Ok(ws),
        Err(Error::Http(r)) => {
            let v: Json = serde_json::from_slice(r.body().as_deref().unwrap_or_default()).unwrap_or_default();
            Err((
                r.status().as_u16(),
                v["error"]["limit"].as_str().unwrap_or_default().to_owned(),
                v["error"]["retry_after_s"].as_i64().unwrap_or_default(),
            ))
        }
        Err(e) => panic!("{e}"),
    }
}

/// One address holds its part of the event connections, however many it asks
/// for at once, and all together theirs; a place comes back with its end.
#[tokio::test]
async fn one_address_cannot_hold_every_event_connection() {
    let h = home().await;
    let at = served(&h.core).await;
    let full = |r: &Result<Live, (u16, String, i64)>| matches!(r, Err((status, limit, _)) if *status == 429 && limit == "connections");
    let many =
        |from: &'static str, n: usize| futures_util::future::join_all((0..n).map(move |_| connect(at, from)));
    let mut open: Vec<Live> = Vec::new();
    // Asked for all at once, by one address that writes others before its own.
    let got = many("192.0.2.1, 198.51.100.1", EACH_CONNECTIONS + 20).await;
    assert_eq!(got.iter().filter(|r| full(r)).count(), 20);
    open.extend(got.into_iter().flatten());
    assert_eq!(open.len(), EACH_CONNECTIONS);
    assert!(full(&connect(at, "198.51.100.1").await));
    // Others have theirs, until all together have the most there are.
    for from in ["198.51.100.2", "198.51.100.3", "198.51.100.4", "2001:db8:1:1::5"] {
        open.extend(many(from, EACH_CONNECTIONS).await.into_iter().map(Result::unwrap));
    }
    assert_eq!(open.len(), MAX_CONNECTIONS);
    assert!(full(&connect(at, "198.51.100.6").await));
    // An IPv6 address counts by its network.
    drop(open.pop());
    let since = tokio::time::Instant::now();
    let demo = h.core.demo.as_ref().unwrap();
    while demo.open.total() == MAX_CONNECTIONS {
        assert!(
            since.elapsed() < Duration::from_secs(10),
            "its place did not come back"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let again = connect(at, "2001:db8:1:1::77").await;
    assert!(again.is_ok());
    assert!(full(&connect(at, "2001:db8:1:1::78").await));
    drop((open, again));
    while demo.open.total() > 0 {
        assert!(
            since.elapsed() < Duration::from_secs(20),
            "places are held by nobody"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Sends on one half of a connection while the other is read, until the
/// core ends it or all is sent and answered: the close code, and how many
/// answers came.
async fn say_all(ws: Live, messages: impl Iterator<Item = Json>) -> (Option<u16>, usize) {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    let (mut tx, mut rx) = ws.split();
    let send = async {
        for m in messages {
            if tx.send(Message::text(m.to_string())).await.is_err() {
                return;
            }
        }
        let _ = tx.send(Message::text(json!({ "op": "end" }).to_string())).await;
    };
    let read = async {
        let mut answers = 0;
        while let Some(Ok(m)) = rx.next().await {
            match m {
                Message::Close(c) => return (c.map(|c| c.code.into()), answers),
                Message::Text(t) if t.contains("unknown op") => return (None, answers),
                Message::Text(_) => answers += 1,
                _ => {}
            }
        }
        (None, answers)
    };
    let both = async { tokio::join!(send, read).1 };
    tokio::time::timeout(Duration::from_secs(30), both).await.unwrap()
}

/// Every message on an event connection counts, and every topic it names:
/// whoever says too much is let go, opens no other at once and is let in
/// again soon; others notice nothing.
#[tokio::test]
async fn who_says_too_much_is_let_go_and_comes_back() {
    const AGAIN: Option<u16> = Some(1013);
    let h = home().await;
    let at = served(&h.core).await;
    let (loud, calm) = ("198.51.100.1", "198.51.100.2");
    let taken = |r: Result<Live, (u16, String, i64)>| match r {
        Err((429, limit, wait)) if limit == "demo_requests" => (1..=2).contains(&wait),
        _ => false,
    };
    // The whole home asked for again and again.
    let topics = ["devices", "places"];
    let over = (0..3000).map(|i| json!({ "op": if i % 2 == 0 { "sub" } else { "unsub" }, "topics": topics }));
    let ws = connect(at, loud).await.unwrap();
    let (code, answers) = say_all(ws, over).await;
    assert_eq!(code, AGAIN);
    // Six for two states: a message and two topics to ask, and to leave.
    let most = SAID_EACH.0 as usize / 3;
    assert!((most - 10..most + 200).contains(&answers), "{answers}");
    // The next connection waits a moment, which a page does longer each time.
    assert!(taken(connect(at, loud).await));
    // Someone else meanwhile: a page's first subscriptions and pings.
    let page = |n: usize| (0..n).map(|_| json!({ "op": "ping" }));
    let ws = connect(at, calm).await.unwrap();
    assert_eq!(say_all(ws, page(100)).await, (None, 100));
    let since = tokio::time::Instant::now();
    let back = loop {
        match connect(at, loud).await {
            Ok(ws) => break ws,
            r => assert!(taken(r)),
        }
        assert!(
            since.elapsed() < Duration::from_secs(10),
            "it was not let in again"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    assert_eq!(say_all(back, page(20)).await, (None, 20));
    // One message that names more than there is: nothing of it is answered.
    let ws = connect(at, "198.51.100.3").await.unwrap();
    let much = vec!["x"; SAID_EACH.0 as usize + 1];
    let (code, answers) = say_all(ws, std::iter::once(json!({ "op": "sub", "topics": much }))).await;
    assert_eq!((code, answers), (AGAIN, 0));
    assert!(taken(connect(at, "198.51.100.3").await));
}

/// What the web app says, as counted in a browser: 8 messages with 18 topics
/// when a page opens, and 35 with 45 on the first way through twelve pages.
/// Ten people behind one address, three pages each, are within the limit.
#[test]
fn a_family_behind_one_address_looks_around() {
    let mut said = Limits::default().said;
    let mut now = 1_800_000_000_000;
    let mut say = |now: i64, n: u32| {
        assert_eq!(said.wait_own(now, 1, n), None);
        said.count(now, 1, n);
    };
    for _ in 0..30 {
        say(now, 8 + 18);
    }
    for _ in 0..12 {
        now += 700;
        for _ in 0..10 {
            say(now, (35 + 45_u32).div_ceil(12));
        }
    }
}

/// Two files of the energy's hours are made at once, for all visitors.
#[tokio::test]
async fn two_files_of_the_energys_hours_are_made_at_once() {
    let h = home().await;
    let core = &h.core;
    crate::api::tests::energy_on(core, FIRST_HOME).await;
    let demo = core.demo.as_ref().unwrap();
    let file = "/api/v1/energy/export?period=day";
    let held = [demo.export().unwrap(), demo.export().unwrap()];
    let (s, v) = call(core, "GET", file, None).await;
    assert_eq!(
        (s, &v["error"]["limit"]),
        (StatusCode::TOO_MANY_REQUESTS, &json!("demo_requests")),
        "{v}"
    );
    assert!(v["error"]["retry_after_s"].is_number(), "{v}");
    drop(held);
    // Each gives its place back once it is made.
    for _ in 0..4 {
        let (s, v) = call(core, "GET", file, None).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let since = tokio::time::Instant::now();
        while demo.exports.total() > 0 {
            assert!(
                since.elapsed() < Duration::from_secs(10),
                "its place is still taken"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

/// A replay of a rule works for two seconds at most, and counts for many of
/// its visitor's requests; in a home nothing of it is another.
#[tokio::test]
async fn a_replay_takes_from_its_visitor() {
    let h = home().await;
    let core = &h.core;
    let demo = core.demo.as_ref().unwrap();
    // As in the home of a story, where replays are answered.
    demo.story.store(true, Ordering::Relaxed);
    assert_eq!(crate::replay::work_ms(core), 2_000);
    let replay = |n: i64| {
        let from = homesm_base::time::format_rfc3339(now_ms() - n * HOUR);
        let rule = json!({ "format": 1, "type": "rule", "id": "noon", "name": "Noon", "enabled": true,
            "when": [{ "id": "noon", "kind": "time", "at": "12:00" }],
            "then": [{ "id": "wait", "do": "delay", "for": { "duration": "PT1S" } }] });
        json!({ "document": rule, "from": from })
    };
    let path = "/api/v1/automation/replay";
    for n in 1..=6 {
        let (s, v) = call(core, "POST", path, Some(replay(n))).await;
        assert_eq!(s, StatusCode::OK, "{n}: {v}");
    }
    let (s, v) = call(core, "POST", path, Some(replay(7))).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS, "{v}");
    assert_eq!(v["error"]["limit"], "demo_requests", "{v}");
    assert!(
        (1..=5).contains(&v["error"]["retry_after_s"].as_i64().unwrap()),
        "{v}"
    );
    // Someone else has theirs.
    assert_eq!(demo.admit(now_ms(), 1, REPLAY_REQUESTS), Ok(()));

    let dir = new_dir("replay");
    let plain = Core::open(config(&dir)).await.unwrap();
    assert_eq!(crate::replay::work_ms(&plain), 10_000);
    drop(plain);
    let _ = std::fs::remove_dir_all(&dir);
}
