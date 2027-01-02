//! The whole program in demo mode (`homesm --demo`, docs/running.md, "A
//! public demo"): started on an empty data folder it makes the demo home
//! (rooms, the simulated devices in them, people, rules, a scene, two days
//! of history); a visitor reads it without signing in, over the API and the
//! event connection, and every change is refused with `not_in_demo`; only
//! the simulated module runs and nothing names the machine; a second start
//! keeps the home; a first start that failed (the port taken, the program
//! stopped while the home was made) is followed by one that makes the home,
//! never in safe mode; and the program refuses a data folder that is not a
//! demo's with `--demo`, and a demo's without it. Linux only, where the
//! module host starts modules as processes.

#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;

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

/// A request as a visitor sends it: no cookie, no token.
async fn call(port: u16, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    call_as(port, "", method, path, body).await
}

/// A request of a visitor who looks as `person` (none when empty).
async fn call_as(port: u16, person: &str, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    call_on(s, port, person, method, path, body).await
}

/// A request on a connection already made; status 0 when the program ended before it answered.
async fn call_on(
    mut s: TcpStream,
    port: u16,
    person: &str,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (u16, Value) {
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{}Connection: close\r\n\r\n{body}",
        body.len(),
        if person.is_empty() {
            String::new()
        } else {
            format!("Cookie: homesm_demo_as={person}\r\n")
        }
    );
    let _ = s.write_all(req.as_bytes()).await;
    let (head, body) = read_http(&mut s).await;
    let status = head.split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

async fn get(port: u16, path: &str) -> Value {
    let (s, v) = call(port, "GET", path, None).await;
    assert_eq!(s, 200, "GET {path}: {v}");
    v
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn start(dir: &Path, port: u16, demo: bool) -> Child {
    start_with(dir, port, if demo { &["--demo", "--demo-open"] } else { &[] })
}

fn start_with(dir: &Path, port: u16, options: &[&str]) -> Child {
    Command::new(env!("CARGO_BIN_EXE_homesm"))
        .args(["core", "--data"])
        .arg(dir)
        .args(["--listen", &format!("127.0.0.1:{port}")])
        .args(options)
        .env_remove("XDG_RUNTIME_DIR")
        // A test reaches no service: it looks for no updates.
        .env("HOMESM_UPDATES", "")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

/// What a program that stopped by itself said, with its exit code. One that goes on running,
/// because it started where it had to refuse, is stopped after a minute and fails the test.
fn ended(mut core: Child) -> (i32, String) {
    let since = Instant::now();
    let mut by_itself = true;
    while core.try_wait().unwrap().is_none() {
        if since.elapsed() > Duration::from_secs(60) {
            by_itself = false;
            core.kill().unwrap();
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = core.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(by_itself, "the program did not stop by itself: {said}");
    (out.status.code().unwrap_or(-1), said)
}

/// Waits until the program answers that it is well: a demo whose home is
/// still being made says that it is not there yet.
async fn ready(port: u16) {
    let start = Instant::now();
    loop {
        if TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
            let (status, answer) = call(port, "GET", "/api/v1/health", None).await;
            if status == 200 {
                return;
            }
            // A connection a start took with it has no answer.
            assert!(
                status == 0 || answer["error"]["code"] == "service_unavailable",
                "{status} {answer}"
            );
        }
        assert!(
            start.elapsed() < Duration::from_secs(90),
            "the core did not start"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Stops a core as a service manager does, and waits for it; what it said.
fn stop(core: Child) -> String {
    let _ = Command::new("kill")
        .args(["-TERM", &core.id().to_string()])
        .status();
    ended(core).1
}

/// Runs the program until it exits by itself; its exit code and what it said.
fn refused(dir: &Path, demo: bool) -> (i32, String) {
    ended(start(dir, free_port(), demo))
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("homesm-demo-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn a_demo_is_made_read_and_never_changed() {
    let dir = temp("home");
    let port = free_port();
    let core = start(&dir, port, true);
    ready(port).await;

    // It says what it is, and nobody signs in.
    assert_eq!(
        get(port, "/api/v1/health").await,
        json!({ "status": "ok", "demo": true })
    );
    let system = get(port, "/api/v1/system").await;
    assert_eq!(system["demo"], true, "{system}");
    assert_eq!(system["name"], "Demo home");
    assert_eq!(system["setup_needed"], false);
    // The small home built in is told in English alone.
    assert!(system.get("demo_texts").is_none(), "{system}");
    let answer = call(port, "GET", "/api/v1/demo/texts/de", None).await;
    assert_eq!(code(&answer), (404, "not_found"), "{}", answer.1);
    // The program handed the core its build as it started (build.rs, `this_build`): when it was
    // made, and its commit as the build knew it.
    assert_ne!(system["build"]["built"], "1970-01-01T00:00:00Z", "{system}");
    assert_eq!(
        system["build"]["commit"].as_str().unwrap_or(""),
        env!("HOMESM_BUILD_COMMIT"),
        "{system}"
    );
    let session = get(port, "/api/v1/session").await;
    assert_eq!(session["person"]["name"], "Amy", "{session}");

    // The home: rooms, the simulated devices in them, people, rules, a scene.
    let places = get(port, "/api/v1/places").await;
    let rooms: Vec<&str> = places
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["type"] == "room")
        .filter_map(|p| p["name"].as_str())
        .collect();
    assert_eq!(rooms.len(), 5, "{rooms:?}");
    let devices = get(port, "/api/v1/devices").await;
    let devices = devices.as_array().unwrap();
    let sim: Vec<&Value> = devices.iter().filter(|d| d["module"] == "sim").collect();
    assert_eq!(sim.len(), 29, "the simulated module's demo home");
    let in_rooms = sim
        .iter()
        .filter(|d| d["place"].as_str().is_some_and(|p| p != "p_home"))
        .count();
    assert!(in_rooms >= 25, "{in_rooms} devices in rooms");
    let of = |id: &str| {
        sim.iter()
            .find(|d| d["module_device"] == id)
            .and_then(|d| d["id"].as_str())
            .unwrap()
            .to_owned()
    };
    assert_eq!(get(port, "/api/v1/people").await.as_array().unwrap().len(), 2);
    // A demo shows no marketplace, and says so in place of a list.
    assert_eq!(
        get(port, "/api/v1/marketplace").await,
        json!({ "state": "demo", "items": [] })
    );
    // The machine it runs on shows its readings, and not which machine it
    // is: no name, no model, and its kernel in no answer.
    let machine = devices.iter().find(|d| d["module"] == "machine").unwrap();
    assert_eq!(
        (&machine["name"], &machine["model"], machine.get("versions")),
        (&json!("This machine"), &json!("Linux"), None),
        "{machine}"
    );
    let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap();
    assert!(!kernel.trim().is_empty());
    for answer in [&system, &Value::Array(devices.clone())] {
        assert!(!answer.to_string().contains(kernel.trim()), "{answer}");
    }
    assert_eq!(system["machine"]["model"], "Linux", "{system}");
    let rules = get(port, "/api/v1/automation/rules").await;
    assert_eq!(rules.as_array().unwrap().len(), 3, "{rules}");
    assert_eq!(
        get(port, "/api/v1/automation/scenes")
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Its past: two days of a room's temperature, and a lamp switched by a rule.
    let climate = of("living_climate");
    let series = get(
        port,
        &format!(
            "/api/v1/history/samples?device={climate}&part=main&capability=temperature_measurement&value=temperature&from=2020-01-01T00:00:00Z"
        ),
    )
    .await;
    let points = series["points"].as_array().unwrap();
    assert!(points.len() > 400, "{} points", points.len());
    let span = points.last().unwrap()[0].as_i64().unwrap() - points[0][0].as_i64().unwrap();
    assert!(span > 40 * 3_600_000, "{span} ms of history");
    let lamp = of("hall_lamp");
    let activity = get(port, &format!("/api/v1/history/activity?device={lamp}&limit=50")).await;
    let by_rule = activity["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["cause"]["by"] == "rule")
        .count();
    assert!(by_rule >= 2, "{activity}");

    // Only the simulated module runs.
    let modules = get(port, "/api/v1/modules").await;
    for m in modules.as_array().unwrap() {
        if m["id"] == "sim" {
            assert_eq!(m["state"], "running", "{m}");
            assert!(m.get("available").is_none(), "{m}");
        } else {
            assert_eq!(
                (&m["state"], &m["available"]),
                (&json!("stopped"), &json!(false)),
                "{m}"
            );
        }
    }

    // Every change is refused the same way, and changes nothing.
    let room = json!({ "name": "Attic", "type": "room", "parent": "p_home" });
    let command = json!({ "part": "main", "capability": "onoff", "command": "turn_on" });
    for (method, path, body) in [
        ("POST", "/api/v1/places".to_owned(), Some(room)),
        (
            "PUT",
            "/api/v1/quiet-hours".to_owned(),
            Some(json!({ "on": true })),
        ),
        (
            "PATCH",
            "/api/v1/system".to_owned(),
            Some(json!({ "name": "Mine" })),
        ),
        ("DELETE", format!("/api/v1/devices/{lamp}"), None),
        (
            "POST",
            "/api/v1/marketplace/share".to_owned(),
            Some(json!({ "kind": "recipe", "id": "porch_light" })),
        ),
        ("POST", format!("/api/v1/devices/{lamp}/command"), Some(command)),
        (
            "POST",
            "/api/v1/session/sign-in".to_owned(),
            Some(json!({ "user": "amy", "password": "x" })),
        ),
        (
            "PATCH",
            "/api/v1/modules/wled".to_owned(),
            Some(json!({ "enabled": true })),
        ),
    ] {
        let (s, v) = call(port, method, &path, body).await;
        assert_eq!(
            (s, v["error"]["code"].as_str()),
            (403, Some("not_in_demo")),
            "{method} {path}: {v}"
        );
    }
    let (s, v) = call(port, "GET", "/api/v1/system/interfaces", None).await;
    assert_eq!(
        (s, v["error"]["code"].as_str()),
        (403, Some("not_in_demo")),
        "{v}"
    );
    assert_eq!(get(port, "/api/v1/system").await["name"], "Demo home");
    assert_eq!(
        get(port, "/api/v1/devices").await.as_array().unwrap().len(),
        devices.len()
    );

    // The event connection opens without a sign-in and gives the home's state.
    let stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let (mut ws, _) = tokio_tungstenite::client_async(format!("ws://127.0.0.1:{port}/ws/v1/events"), stream)
        .await
        .unwrap();
    ws.send(Message::Text(
        json!({ "op": "sub", "topics": ["devices"] }).to_string().into(),
    ))
    .await
    .unwrap();
    let first = tokio::time::timeout(Duration::from_secs(10), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let first: Value = serde_json::from_str(first.to_text().unwrap()).unwrap();
    assert_eq!(
        (&first["type"], &first["topic"]),
        (&json!("state"), &json!("devices"))
    );
    assert_eq!(first["data"].as_array().unwrap().len(), devices.len());
    // An op that is none of sub, unsub and ping does nothing.
    ws.send(Message::Text(
        json!({ "op": "command", "device": lamp }).to_string().into(),
    ))
    .await
    .unwrap();
    let answer = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let m = ws.next().await.unwrap().unwrap();
            let v: Value = serde_json::from_str(m.to_text().unwrap()).unwrap();
            if v["type"] == "error" {
                return v;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(answer["error"]["code"], "bad_request");
    drop(ws);

    // Started again on its folder, the home is the one that was made.
    stop(core);
    let port = free_port();
    let core = start(&dir, port, true);
    ready(port).await;
    let again = get(port, "/api/v1/devices").await;
    assert_eq!(again.as_array().unwrap().len(), devices.len());
    assert!(again.as_array().unwrap().iter().any(|d| d["id"] == lamp.as_str()));
    assert_eq!(get(port, "/api/v1/session").await["person"]["name"], "Amy");
    assert_eq!(
        get(port, "/api/v1/automation/rules")
            .await
            .as_array()
            .unwrap()
            .len(),
        3
    );
    stop(core);

    // A demo home opens only as a demo.
    let (code, said) = refused(&dir, false);
    assert_eq!(code, 1, "{said}");
    assert!(said.contains("opens only with --demo"), "{said}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_first_start_that_failed_is_made_again() {
    let dir = temp("failed");
    let untouched = || !dir.join("home.db").exists() && !dir.join("history").exists();

    // The port is taken: the program stops before it touches the folder.
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = held.local_addr().unwrap().port();
    let (code, said) = ended(start(&dir, port, true));
    assert_eq!(code, 1, "{said}");
    assert!(said.contains("cannot listen"), "{said}");
    assert!(untouched());
    drop(held);

    // A demo has no safe mode: asked for, it is refused, and nothing is made.
    let (code, said) = ended(start_with(
        &dir,
        free_port(),
        &["--demo", "--demo-open", "--safe-mode"],
    ));
    assert_eq!(code, 1, "{said}");
    assert!(said.contains("--safe-mode does not go with --demo"), "{said}");
    assert!(untouched());

    // Stopped hard while the home is being made: the folder is a demo's,
    // not finished, and opens as nothing else.
    let mut core = start(&dir, free_port(), true);
    let since = Instant::now();
    while !dir.join("state.db").is_file() {
        assert!(
            since.elapsed() < Duration::from_secs(60),
            "the core did not open its folder"
        );
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    core.kill().unwrap();
    let _ = core.wait();
    assert!(dir.join("home.db").is_file());
    let (code, said) = refused(&dir, false);
    assert_eq!(code, 1, "{said}");
    assert!(said.contains("opens only with --demo"), "{said}");

    // The next start makes the home again, whole. Starts that failed before
    // it do not bring the safe mode, which nobody could leave.
    std::fs::write(dir.join("starts"), "5").unwrap();
    let port = free_port();
    let core = start(&dir, port, true);
    ready(port).await;
    assert_eq!(
        get(port, "/api/v1/health").await,
        json!({ "status": "ok", "demo": true })
    );
    let system = get(port, "/api/v1/system").await;
    assert_eq!(
        (&system["name"], &system["safe_mode"]),
        (&json!("Demo home"), &json!(false)),
        "{system}"
    );
    assert_eq!(get(port, "/api/v1/session").await["person"]["name"], "Amy");
    let devices = get(port, "/api/v1/devices").await;
    let sim = devices
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["module"] == "sim")
        .count();
    assert_eq!(sim, 29);
    assert_eq!(
        get(port, "/api/v1/automation/rules")
            .await
            .as_array()
            .unwrap()
            .len(),
        3
    );
    let modules = get(port, "/api/v1/modules").await;
    let running = modules
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["id"] == "sim" && m["state"] == "running");
    assert!(running, "{modules}");
    stop(core);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_demo_never_opens_another_home() {
    // A home people could live in: started once, as ever.
    let dir = temp("real");
    let port = free_port();
    let core = start(&dir, port, false);
    ready(port).await;
    let (s, v) = call(port, "GET", "/api/v1/session", None).await;
    assert_eq!(
        (s, v["error"]["code"].as_str()),
        (401, Some("setup_needed")),
        "{v}"
    );
    assert!(get(port, "/api/v1/system").await.get("demo").is_none());
    stop(core);
    let (code, said) = refused(&dir, true);
    assert_eq!(code, 1, "{said}");
    assert!(
        said.contains("--demo opens only a home that demo mode made"),
        "{said}"
    );
    // It still starts as the home it is.
    let port = free_port();
    let core = start(&dir, port, false);
    ready(port).await;
    assert!(get(port, "/api/v1/system").await.get("demo").is_none());
    stop(core);
    let _ = std::fs::remove_dir_all(&dir);

    // Files with no home among them are not a demo's either.
    let dir = temp("files");
    std::fs::create_dir_all(dir.join("backups")).unwrap();
    let (code, said) = refused(&dir, true);
    assert_eq!(code, 1, "{said}");
    assert!(said.contains("give it an empty data folder"), "{said}");
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------------ a story

/// The story of the tests (homesm-core's src/demo/test-story).
fn story() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../homesm-core/src/demo/test-story")
}

fn list<'a>(v: &'a Value, what: &str) -> &'a Vec<Value> {
    v.as_array().unwrap_or_else(|| panic!("{what}: {v}"))
}

fn word<'a>(v: &'a Value, what: &str) -> &'a str {
    v[what].as_str().unwrap_or_default()
}

fn text(v: &Value) -> String {
    list(&v["parts"], "a message's parts")
        .iter()
        .filter_map(|p| p["alt"].as_str())
        .collect()
}

#[tokio::test]
async fn a_story_is_told_whole_and_never_changed() {
    let dir = temp("story");
    let port = free_port();
    let folder = story();
    let core = start_with(
        &dir,
        port,
        &["--demo", "--demo-open", "--demo-story", folder.to_str().unwrap()],
    );
    ready(port).await;
    let now = homesm_base::time::now_ms();
    let at = |v: &Value| homesm_base::time::parse_rfc3339(v.as_str().unwrap()).unwrap();

    // The home, its rooms and the second one, with the devices moved there.
    let system = get(port, "/api/v1/system").await;
    assert_eq!(
        (&system["name"], &system["demo"], &system["chat"]),
        (&json!("Test house"), &json!(true), &json!(true)),
        "{system}"
    );
    let places = get(port, "/api/v1/places").await;
    let name = |id: &str| {
        list(&places, "places")
            .iter()
            .find(|p| p["id"] == id)
            .map(|p| p["name"].clone())
    };
    assert_eq!(
        name("p_living_room"),
        Some(json!("Living room")),
        "the undo went through"
    );
    let homes = get(port, "/api/v1/installation").await;
    let cabin = list(&homes["homes"], "homes")
        .iter()
        .find(|h| h["name"] == "Cabin by the lake")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let there = get(port, &format!("/api/v1/homes/{cabin}/api/devices")).await;
    let names: Vec<&str> = list(&there, "the cabin's devices")
        .iter()
        .filter(|d| d["module"] == "sim")
        .filter_map(|d| d["module_device"].as_str())
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");

    // What was made in the past stands in the past.
    let people = get(port, "/api/v1/people").await;
    assert_eq!(list(&people, "people").len(), 4);
    let lists = get(port, "/api/v1/lists").await;
    let shop = lists[0]["id"].as_str().unwrap().to_owned();
    let items = get(port, &format!("/api/v1/lists/{shop}")).await;
    let items = list(&items["items"], "items");
    assert_eq!(items[0]["text"], "Milk", "{items:?}");
    let days = (now - at(&items[0]["added"])) as f64 / 86_400_000.0;
    assert!((38.0..42.0).contains(&days), "{days} days ago");
    assert!(items.iter().all(|i| at(&i["added"]) <= now));
    assert!(
        !items
            .iter()
            .any(|i| i["text"].as_str().unwrap().starts_with("Never"))
    );

    // The chat is read: each message by who said it, the home's answer, the button pressed.
    let chats = get(port, "/api/v1/chat/conversations").await;
    let family = chats[0]["id"].as_str().unwrap().to_owned();
    let page = get(port, &format!("/api/v1/chat/conversations/{family}/messages")).await;
    let said = list(&page["messages"], "messages");
    let by = |who: &str| said.iter().filter(|m| m["author"]["id"] == who).count();
    assert_eq!((by("u_amy"), by("u_ben"), by("u_mia")), (3, 2, 1), "{page}");
    let home: Vec<String> = said
        .iter()
        .filter(|m| m["author"]["kind"] == "home" && m["kind"] == "text")
        .map(text)
        .collect();
    assert_eq!(home, ["The lamp is on. Turn it off?", "It is off."]);
    let links = said.iter().filter_map(|m| m["parts"].as_array()).flatten();
    let links: Vec<_> = links.filter(|p| p["kind"] == "ref").collect();
    let named: Vec<_> = links.iter().map(|p| (word(p, "to"), word(p, "alt"))).collect();
    assert_eq!(
        named,
        [
            ("list", "Shopping"),
            ("device", "Strip"),
            ("event", "Swimming"),
            ("place", "Living room"),
            ("routine", "Good night"),
            ("scene", "Evening"),
            ("rule", "The hall's lamp follows"),
        ],
        "the event of today, and none for a day it is not on: {page}"
    );
    assert_eq!(links[0]["id"], shop);
    let (id, day) = (word(links[2], "id"), word(links[2], "starts"));
    let day = day.get(..10).unwrap().replace('-', "");
    assert!(
        word(links[2], "occurrence").starts_with(&format!("{id}~{day}T")),
        "{page}"
    );

    // The run a trigger started is that trigger's, and went on with the clock.
    let runs = get(port, "/api/v1/automation/rules/light_for_a_while/traces").await;
    let run = &list(&runs, "traces")[0];
    assert_eq!(
        (&run["trigger"]["id"], &run["result"]),
        (&json!("leak"), &json!("finished")),
        "{run}"
    );
    assert_eq!((at(&run["ended"]) - at(&run["started"])) / 60_000, 10, "{run}");
    let never = get(port, "/api/v1/automation/rules/never/traces").await;
    assert_eq!(never[0]["condition"]["result"], false, "{never}");

    // Amy has read what the homes told her, but for the holiday; Mia, whom
    // they told too, has read nothing.
    let read = |list: Value| -> Vec<(String, String)> {
        let text = |v: &Value| v.as_str().unwrap_or("open").to_owned();
        let all = list.as_array().unwrap().iter();
        let mut all: Vec<_> = all.map(|n| (text(&n["title"]), text(&n["answered"]))).collect();
        all.sort();
        all
    };
    let is = |title: &str, answered: &str| (title.to_owned(), answered.to_owned());
    assert_eq!(
        read(get(port, "/api/v1/notifications").await),
        [
            is("Frost", "dismissed"),
            is("Holiday", "open"),
            is("Parcel", "dismissed")
        ]
    );
    let (_, mias) = call_as(port, "u_mia", "GET", "/api/v1/notifications", None).await;
    assert_eq!(
        read(mias),
        ["Frost", "Holiday", "Parcel"].map(|title| is(title, "open"))
    );

    // Nothing is changed by a visitor, whoever they look as: not in the
    // chat, not by an undo, not by the way the story ran its rules.
    let changes = get(port, "/api/v1/changes?limit=5").await;
    let change = changes["entries"][0]["id"].as_str().unwrap().to_owned();
    let message = json!({ "client_id": "0123456789abcdef0123456789abcdef", "parts": [{ "type": "text", "text": "Hello" }] });
    for (who, path, body) in [
        ("", format!("/api/v1/changes/{change}/undo"), None),
        ("u_amy", format!("/api/v1/changes/{change}/undo"), None),
        (
            "u_mia",
            format!("/api/v1/chat/conversations/{family}/messages"),
            Some(message),
        ),
        (
            "",
            format!("/api/v1/chat/conversations/{family}/read"),
            Some(json!({ "seq": 1 })),
        ),
        (
            "",
            "/api/v1/automation/rules/light_for_a_while/run".into(),
            Some(json!({ "trigger": "leak" })),
        ),
        (
            "",
            "/api/v1/modules/sim/setup".into(),
            Some(json!({ "flow": "clock" })),
        ),
    ] {
        let (status, v) = call_as(port, who, "POST", &path, body).await;
        assert_eq!(
            (status, &v["error"]["code"]),
            (403, &json!("not_in_demo")),
            "{who} {path}: {v}"
        );
    }
    assert_eq!(get(port, "/api/v1/changes?limit=5").await, changes);
    assert_eq!(
        get(port, &format!("/api/v1/chat/conversations/{family}/messages")).await,
        page
    );
    for path in [
        "/api/v1/chat/export".to_owned(),
        format!("/api/v1/chat/conversations/{family}/export"),
    ] {
        assert_eq!(call(port, "GET", &path, None).await.0, 403, "{path}");
    }

    // A second start keeps the home, its chat and its persons.
    let said = stop(core);
    // Nothing the story starts is waited for in vain, also not who leaves
    // while a run of a rule waits for its next step.
    assert!(!said.contains("goes on without an end"), "{said}");
    // An exception that no notification was ever like is a fault that is
    // said: another parcel, and what was urgent in the other home. The one
    // that keeps a notification open is none.
    let faults: Vec<&str> = said
        .lines()
        .filter(|l| l.contains("a fault in the demo's story: days.json"))
        .collect();
    assert_eq!(faults.len(), 2, "{faults:?}");
    for of in ["Another one", "high"] {
        assert!(faults.iter().any(|f| f.contains(of)), "{of}: {faults:?}");
    }
    let core = start_with(&dir, port, &["--demo", "--demo-open"]);
    ready(port).await;
    assert_eq!(
        list(&get(port, "/api/v1/chat/conversations").await, "chats").len(),
        1
    );
    let (_, mia) = call_as(port, "u_mia", "GET", "/api/v1/session", None).await;
    assert_eq!(mia["person"]["name"], "Mia", "{mia}");
    stop(core);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The home's devices, by the simulated module's id or their name, and what they read.
struct Things(Vec<Value>);

impl Things {
    async fn of(port: u16) -> Things {
        Things(list(&get(port, "/api/v1/devices").await, "devices").clone())
    }
    fn id(&self, of: &str) -> String {
        let found = self
            .0
            .iter()
            .find(|d| d["module_device"] == of || d["name"] == of);
        found.unwrap_or_else(|| panic!("no {of}"))["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }
    async fn is(&self, port: u16, of: &str, value: &str) -> Value {
        let id = self.id(of);
        let values = get(port, &format!("/api/v1/devices/{id}/values")).await;
        list(&values, "values")
            .iter()
            .find(|r| r["value"] == value)
            .map_or(Value::Null, |r| r["data"].clone())
    }
    /// Waits until a value is `want`; how long it took.
    async fn becomes(&self, port: u16, of: &str, value: &str, want: Value) -> Duration {
        let since = Instant::now();
        while self.is(port, of, value).await != want {
            assert!(
                since.elapsed() < Duration::from_secs(40),
                "{of} {value} is not {want}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        since.elapsed()
    }
}

/// The answer's status and the problem's code.
fn code(answer: &(u16, Value)) -> (u16, &str) {
    (answer.0, answer.1["error"]["code"].as_str().unwrap_or(""))
}

const NOT_IN_DEMO: (u16, &str) = (403, "not_in_demo");

#[tokio::test]
async fn a_visitor_tries_the_home_and_it_is_put_back() {
    let dir = temp("tried");
    let port = free_port();
    let folder = story();
    let core = start_with(
        &dir,
        port,
        &["--demo", "--demo-open", "--demo-story", folder.to_str().unwrap()],
    );
    ready(port).await;
    let things = Things::of(port).await;
    let (lamp, lock) = (things.id("lamp"), things.id("lock"));
    let locked = things.is(port, "lock", "state").await;
    let to = |id: &str| format!("/api/v1/devices/{id}/command");
    let on = json!({ "part": "main", "capability": "onoff", "command": "turn_on" });
    let unlock = json!({ "part": "main", "capability": "lock", "command": "unlock" });

    // Every road that ends in a command, with one that is not a visitor's.
    let chats = get(port, "/api/v1/chat/conversations").await;
    let family = chats[0]["id"].as_str().unwrap();
    let page = get(port, &format!("/api/v1/chat/conversations/{family}/messages")).await;
    let asked = list(&page["messages"], "messages")
        .iter()
        .find(|m| m["kind"] == "text" && text(m).ends_with("Turn it off?"))
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let change = get(port, "/api/v1/changes?limit=1").await["entries"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    for (path, body) in [
        (to(&lock), unlock.clone()),
        (
            "/api/v1/places/p_hall/command".into(),
            json!({ "kind": "lock", "capability": "lock", "command": "unlock" }),
        ),
        (
            "/api/v1/places/p_home/command".into(),
            json!({ "kind": "light", "include_inner_places": true, "capability": "light_effect", "command": "set_effect", "args": { "effect": "Hello all" } }),
        ),
        (
            to(&things.id("strip")),
            json!({ "part": "main", "capability": "light_effect", "command": "set_effect", "args": { "effect": "Hello all" } }),
        ),
        ("/api/v1/automation/scenes/leaving/run".into(), json!({})),
        (
            "/api/v1/automation/scenes/evening/run".into(),
            json!({ "dry": true }),
        ),
        (
            "/api/v1/automation/scenes/evening/run".into(),
            json!({ "args": { "text": "Hello all" } }),
        ),
        ("/api/v1/automation/routines/good_night/run".into(), json!({})),
        ("/api/v1/automation/rules/light_for_a_while/run".into(), json!({})),
        (format!("/api/v1/changes/{change}/undo"), json!({})),
        (
            format!("/api/v1/chat/conversations/{family}/messages/{asked}/answer"),
            json!({ "button": "yes" }),
        ),
        (
            "/api/v1/marketplace/items/homesm.left_open/install".into(),
            json!({ "version": "1.1.0" }),
        ),
    ] {
        let answer = call(port, "POST", &path, Some(body)).await;
        assert_eq!(code(&answer), NOT_IN_DEMO, "{path}: {}", answer.1);
    }
    // A replay of a rule that unlocks the door says what it would have done, and sends nothing.
    let from = homesm_base::time::format_rfc3339(homesm_base::time::now_ms() - 25 * 3_600_000);
    let rule = json!({ "format": 1, "type": "rule", "id": "opens", "name": "Opens", "enabled": true,
        "when": [{ "id": "noon", "kind": "time", "at": "12:00" }],
        "then": [{ "id": "unlock", "do": "command", "target": { "device": lock, "part": "main" }, "capability": "lock", "command": "unlock" }] });
    let (s, replay) = call(
        port,
        "POST",
        "/api/v1/automation/replay",
        Some(json!({ "document": rule, "from": from })),
    )
    .await;
    assert_eq!(s, 200, "{replay}");
    assert!(!list(&replay["runs"], "runs").is_empty(), "{replay}");
    assert_eq!(things.is(port, "lock", "state").await, locked);
    assert_eq!(things.is(port, "lamp", "on").await, json!(false));

    // A scene is run, and the rule that hears its lamp runs as it does in any home.
    let answer = call(
        port,
        "POST",
        "/api/v1/automation/scenes/evening/run",
        Some(json!({})),
    )
    .await;
    assert_eq!(answer.0, 202, "{}", answer.1);
    let tried = Instant::now();
    things.becomes(port, "lamp", "on", json!(true)).await;
    things.becomes(port, "strip", "on", json!(true)).await;
    things.becomes(port, "elsewhere", "on", json!(true)).await;

    // A room's lights, a group of them, and one lamp with an argument.
    let off = json!({ "kind": "light", "capability": "onoff", "command": "turn_off" });
    let answer = call(port, "POST", "/api/v1/places/p_living_room/command", Some(off)).await;
    assert_eq!(answer.0, 202, "{}", answer.1);
    things.becomes(port, "strip", "on", json!(false)).await;
    let answer = call(port, "POST", &to(&things.id("Living lights")), Some(on.clone())).await;
    assert_eq!(answer.0, 202, "{}", answer.1);
    things.becomes(port, "strip", "on", json!(true)).await;
    let level =
        json!({ "part": "main", "capability": "level", "command": "set_level", "args": { "level": 33 } });
    let answer = call(port, "POST", &to(&lamp), Some(level)).await;
    assert_eq!(answer.0, 202, "{}", answer.1);
    things.becomes(port, "lamp", "level", json!(33.0)).await;
    // Both times the lamp went on, by the scene and by the group.
    let traces = "/api/v1/automation/rules/hall_follows/traces";
    let runs = list(&get(port, traces).await, "traces").len();
    assert_eq!(runs, 2);

    // The home is put back by itself: the lamps by their plan and the
    // story's scene. What remains is what a home writes of a command.
    things.becomes(port, "lamp", "on", json!(false)).await;
    things.becomes(port, "strip", "on", json!(false)).await;
    things.becomes(port, "elsewhere", "on", json!(false)).await;
    assert!(tried.elapsed() > Duration::from_secs(10), "{:?}", tried.elapsed());
    let activity = get(port, &format!("/api/v1/history/activity?device={lamp}&limit=5")).await;
    assert!(
        activity["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["cause"]["by"] == "system" || e["cause"]["by"] == "scene"),
        "{activity}"
    );
    let after = list(&get(port, traces).await, "traces").len();
    assert_eq!(after, runs, "putting it back starts nothing");
    assert_eq!(things.is(port, "lock", "state").await, locked);

    // One visitor who presses everything has 20 at once and 4 a second, is
    // told how long to wait, and may go on after that.
    let since = Instant::now();
    let press = async || call(port, "POST", &to(&lamp), Some(on.clone())).await;
    let mut passed = 0;
    for _ in 0..40 {
        let answer = press().await;
        if answer.0 == 202 {
            passed += 1;
        } else {
            assert_eq!(code(&answer), (429, "limit_reached"), "{}", answer.1);
            assert_eq!(answer.1["error"]["retry_after_s"], 1, "{}", answer.1);
        }
    }
    let most = 20 + (since.elapsed().as_secs_f64() * 4.0).ceil() as usize;
    assert!((20..=most).contains(&passed), "{passed} passed, {most} at most");
    assert!(passed < 40, "it took {:?}", since.elapsed());
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(press().await.0, 202, "after the wait it was told");
    stop(core);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A demo whose folder grew too large starts itself again, in the same process
/// on Unix, and that start makes the home anew. Until it is there every request
/// is told so.
#[tokio::test]
async fn a_demo_whose_folder_grew_is_made_anew() {
    let dir = temp("anew");
    let folder = story();
    let options = ["--demo", "--demo-open", "--demo-story", folder.to_str().unwrap()];
    let port = free_port();
    let mut core = start_with(&dir, port, &options);
    ready(port).await;
    let system = get(port, "/api/v1/system").await;
    let since_of =
        |system: &Value| homesm_base::time::parse_rfc3339(system["demo_since"].as_str().unwrap()).unwrap();
    let before = since_of(&system);
    let id = Things::of(port).await.id("lamp");
    let homes = get(port, "/api/v1/installation").await;
    for home in list(&homes["homes"], "homes") {
        let path = format!("/api/v1/homes/{}/api/system", home["id"].as_str().unwrap());
        assert_eq!(
            get(port, &path).await["demo_since"],
            system["demo_since"],
            "{home}"
        );
    }
    let filler = dir.join("history/filler");
    let large = std::fs::File::create(&filler).unwrap();
    large.set_len(160_000_000).unwrap();
    drop(large);
    let mut told = false;
    let since = Instant::now();
    loop {
        assert!(since.elapsed() < Duration::from_secs(150), "it was not made anew");
        assert!(core.try_wait().unwrap().is_none(), "the program ended");
        let Ok(s) = TcpStream::connect(("127.0.0.1", port)).await else {
            tokio::time::sleep(Duration::from_millis(5)).await;
            continue;
        };
        let answer = call_on(s, port, "", "GET", "/api/v1/system", None).await;
        if answer.0 == 0 {
            continue;
        }
        if answer.0 == 200 {
            // The home from before, until the program starts again.
            if since_of(&answer.1) == before {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
            assert!(since_of(&answer.1) > before, "{}", answer.1);
            assert_ne!(Things::of(port).await.id("lamp"), id, "another home");
            break;
        }
        assert_eq!(code(&answer), (503, "service_unavailable"), "{}", answer.1);
        assert_eq!(answer.1["error"]["retry_after_s"], 2, "{}", answer.1);
        told = true;
    }
    assert!(told, "the home was there at once");
    assert!(!filler.exists());
    stop(core);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_visitor_looks_as_one_of_the_people() {
    let dir = temp("person");
    let port = free_port();
    let folder = story();
    let core = start_with(
        &dir,
        port,
        &["--demo", "--demo-open", "--demo-story", folder.to_str().unwrap()],
    );
    ready(port).await;
    let things = Things::of(port).await;
    let as_person = async |who: &str, path: &str| {
        let (s, v) = call_as(port, who, "GET", path, None).await;
        assert_eq!(s, 200, "{who} {path}: {v}");
        v
    };

    // Whom a visitor may look as, whom they come as first.
    let system = get(port, "/api/v1/system").await;
    assert_eq!(
        system["demo_visitors"],
        json!([{ "person": "u_amy", "name": "Amy" }, { "person": "u_mia", "name": "Mia" }, { "person": "u_tom", "name": "Tom" }])
    );
    for (who, name) in [
        ("", "Amy"),
        ("u_tom", "Tom"),
        ("u_mia", "Mia"),
        // Who is not offered, and what is no person, is the first.
        ("u_ben", "Amy"),
        ("u_nobody", "Amy"),
        ("../x", "Amy"),
    ] {
        let v = as_person(who, "/api/v1/session").await;
        assert_eq!(v["person"]["name"], name, "{who}");
    }

    // The story in other languages: named in the system, handed out by their
    // tags alone, to whoever a visitor looks as.
    let texts = &system["demo_texts"];
    assert_eq!(texts["languages"], json!(["de"]), "{system}");
    let of = format!(
        "/api/v1/demo/texts/de?v={}",
        texts["version"].as_str().unwrap_or_default()
    );
    let german = as_person("u_tom", &of).await;
    assert_eq!(german["texts"]["Living room"], "Wohnzimmer", "{german}");
    let answer = call(port, "GET", "/api/v1/demo/texts/fr", None).await;
    assert_eq!(code(&answer), (404, "not_found"), "{}", answer.1);
    let answer = call(port, "PUT", "/api/v1/demo/texts/de", Some(json!({}))).await;
    assert_eq!(code(&answer), (403, "not_in_demo"), "{}", answer.1);

    // Everyone sees what is theirs: Tom the hall alone, at any hour, though
    // he may come on Thursday mornings; Mia the living room and the door.
    let of = |v: &Value| {
        let mut names: Vec<String> = list(v, "devices")
            .iter()
            .filter_map(|d| d["module_device"].as_str().map(str::to_owned))
            .collect();
        names.sort();
        names
    };
    assert_eq!(
        of(&as_person("u_tom", "/api/v1/devices").await),
        ["elsewhere", "lock"]
    );
    let mia = of(&as_person("u_mia", "/api/v1/devices").await);
    assert!(
        mia.contains(&"lamp".into()) && mia.contains(&"lock".into()),
        "{mia:?}"
    );
    assert!(!mia.contains(&"elsewhere".into()), "{mia:?}");
    let answer = call_as(port, "u_tom", "GET", "/api/v1/marketplace", None).await;
    assert_eq!(code(&answer), (403, "forbidden"), "{}", answer.1);
    let answer = call_as(port, "u_tom", "GET", "/api/v1/chat/conversations", None).await;
    assert!(
        answer.0 == 403 || answer.1.as_array().is_some_and(Vec::is_empty),
        "{}",
        answer.1
    );
    let chats = as_person("u_mia", "/api/v1/chat/conversations").await;
    assert_eq!(list(&chats, "Mia's chats").len(), 1);

    // What they try is judged by their rights.
    let on = json!({ "part": "main", "capability": "onoff", "command": "turn_on" });
    let unlock = json!({ "part": "main", "capability": "lock", "command": "unlock" });
    for (who, of, body, want) in [
        ("u_tom", "elsewhere", &on, 202),
        ("u_tom", "lamp", &on, 404),
        ("u_tom", "lock", &unlock, 403),
        ("u_mia", "lamp", &on, 202),
        ("u_mia", "elsewhere", &on, 404),
        ("u_mia", "lock", &unlock, 403),
    ] {
        let path = format!("/api/v1/devices/{}/command", things.id(of));
        let (s, v) = call_as(port, who, "POST", &path, Some(body.clone())).await;
        assert_eq!(s, want, "{who} {of}: {v}");
    }

    // The event connection is that person's too, and tells nobody that they write.
    let stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut req = tokio_tungstenite::tungstenite::client::IntoClientRequest::into_client_request(format!(
        "ws://127.0.0.1:{port}/ws/v1/events"
    ))
    .unwrap();
    req.headers_mut()
        .insert("cookie", "homesm_demo_as=u_tom".parse().unwrap());
    let (mut ws, _) = tokio_tungstenite::client_async(req, stream).await.unwrap();
    ws.send(Message::Text(
        json!({ "op": "sub", "topics": ["devices"] }).to_string().into(),
    ))
    .await
    .unwrap();
    let first = tokio::time::timeout(Duration::from_secs(10), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let first: Value = serde_json::from_str(first.to_text().unwrap()).unwrap();
    assert_eq!(of(&first["data"]), ["elsewhere", "lock"]);
    drop(ws);

    // Who took part in the story was last here then; the Marketplace lists what the story brought.
    let people = get(port, "/api/v1/people").await;
    for who in ["Ben", "Mia"] {
        let p = list(&people, "people").iter().find(|p| p["name"] == who).unwrap();
        assert!(p["active"]["last"].is_string(), "{p}");
    }
    let market = get(port, "/api/v1/marketplace").await;
    assert_eq!(
        (&market["state"], list(&market["items"], "items").len()),
        (&json!("ready"), 2),
        "{market}"
    );
    assert!(
        market["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["label"] == "official")
    );
    stop(core);
    let _ = std::fs::remove_dir_all(&dir);
}
