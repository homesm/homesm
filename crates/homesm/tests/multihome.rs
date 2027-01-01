//! The whole program, twice: two homes, each a core started as it is
//! installed with the simulated module, linked with a one-time code
//! (Multihome). Amy looks after both; Bob lives in the first and has not
//! turned Multihome on. Checked: nothing of it runs or shows before a link
//! and for Bob; the Homes page with both homes; the other home opened
//! through this core with the link's narrowed rights; a device of the other
//! home shown here (the module `homes`, a process of its own) and used in a
//! rule; the other home stopped: "not reachable" and the rule's trace; the
//! link cut in the other home: refused at once, its event connection
//! closed; the last link withdrawn here: the module stops. Linux only,
//! where the module host starts modules as processes.

#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

const PASSWORD: &str = "a long enough password";
const HOOK: &str = "w_multihometest0123";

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
    port: u16,
    cookie: String,
}

impl Api {
    async fn call(&mut self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).await.unwrap();
        let body = body.map(|b| b.to_string()).unwrap_or_default();
        let req = format!(
            "{method} /api/v1{path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-Requested-With: homesm\r\nCookie: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.port,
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

    async fn ok(&mut self, method: &str, path: &str, body: Option<Value>) -> Value {
        let (s, v) = self.call(method, path, body).await;
        assert!((200..300).contains(&s), "{method} {path}: {s} {v}");
        v
    }

    /// Asks until `ok` holds for the answer, for up to 30 s.
    async fn until(&mut self, path: &str, ok: impl Fn(&Value) -> bool) -> Value {
        let start = Instant::now();
        loop {
            let (_, v) = self.call("GET", path, None).await;
            if ok(&v) {
                return v;
            }
            assert!(start.elapsed() < Duration::from_secs(30), "{path}: {v}");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

struct Home {
    core: Option<Child>,
    dir: PathBuf,
    port: u16,
}

impl Home {
    fn start(name: &str, port: Option<u16>) -> Home {
        let dir = std::env::temp_dir().join(format!("homesm-multihome-{name}-{}", std::process::id()));
        let port = port.unwrap_or_else(|| {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        });
        let mut h = Home {
            core: None,
            dir,
            port,
        };
        h.run();
        h
    }

    fn run(&mut self) {
        self.core = Some(
            Command::new(env!("CARGO_BIN_EXE_homesm"))
                .args(["core", "--data"])
                .arg(&self.dir)
                .args(["--listen", &format!("127.0.0.1:{}", self.port)])
                .env_remove("XDG_RUNTIME_DIR")
                // A test reaches no service: it looks for no updates.
                .env("HOMESM_UPDATES", "")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
    }

    fn stop(&mut self) {
        if let Some(mut c) = self.core.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    async fn ready(&self) -> Api {
        let start = Instant::now();
        while TcpStream::connect(("127.0.0.1", self.port)).await.is_err() {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "the core did not start"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Api {
            port: self.port,
            cookie: String::new(),
        }
    }

    fn address(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        self.stop();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A new home with Amy as its administrator and the simulated demo home.
async fn set_up(h: &Home, name: &str) -> Api {
    let mut api = h.ready().await;
    api.ok(
        "POST",
        "/system/setup",
        Some(json!({"home_name": name, "time_zone": "Europe/London",
            "person": {"name": "Amy", "user": "amy", "password": PASSWORD}})),
    )
    .await;
    api.ok("PATCH", "/modules/sim", Some(json!({"enabled": true})))
        .await;
    api.until("/modules/sim", |m| m["state"] == "running").await;
    let r = api
        .ok("POST", "/modules/sim/setup", Some(json!({"flow": "demo"})))
        .await;
    assert_eq!(r["step"]["kind"], "done", "{r}");
    api
}

fn device<'a>(list: &'a Value, name: &str) -> &'a Value {
    list.as_array()
        .unwrap()
        .iter()
        .find(|d| d["name"] == name)
        .unwrap_or_else(|| panic!("no {name}"))
}

/// Whether the module `homes` runs as a process of its own.
fn module_process(dir: &Path) -> bool {
    let wanted = dir.join("modules").join("homes");
    std::fs::read_dir("/proc").unwrap().flatten().any(|e| {
        std::fs::read(e.path().join("cmdline")).is_ok_and(|c| {
            let c = String::from_utf8_lossy(&c);
            c.contains("module\0homes") && c.contains(wanted.to_string_lossy().as_ref())
        })
    })
}

#[tokio::test(flavor = "current_thread")]
async fn two_homes_linked_seen_opened_shared_and_cut() {
    let mut flat = Home::start("flat", None);
    let mut holiday = Home::start("holiday", None);
    let mut a = set_up(&flat, "Amy's flat").await;
    let mut b = set_up(&holiday, "Holiday house").await;

    // Bob lives in the flat and controls it; he never turns Multihome on.
    let bob = a
        .ok(
            "POST",
            "/people",
            Some(json!({"name": "Bob", "user": "bob", "password": PASSWORD, "rights": {"home": "control"}})),
        )
        .await;
    let mut bob_api = flat.ready().await;
    bob_api
        .ok(
            "POST",
            "/session/sign-in",
            Some(json!({"user": "bob", "password": PASSWORD})),
        )
        .await;

    // Before any link: nothing of Multihome runs or shows.
    let s = a.ok("GET", "/session", None).await;
    assert!(s.get("multihome").is_none(), "{s}");
    let (st, e) = a.call("GET", "/homes", None).await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (403, Some("multihome_off")),
        "{e}"
    );
    let m = a.ok("GET", "/modules/homes", None).await;
    assert_eq!(
        (m["enabled"].as_bool(), m["state"].as_str()),
        (Some(false), Some("stopped")),
        "{m}"
    );
    assert!(!module_process(&flat.dir));

    // Amy turns it on in the flat: the Homes page has this home alone.
    let me = s["person"]["id"].as_str().unwrap().to_owned();
    a.ok(
        "PUT",
        &format!("/people/{me}/multihome"),
        Some(json!({"on": true})),
    )
    .await;
    let homes = a.ok("GET", "/homes", None).await;
    assert_eq!(homes["homes"].as_array().unwrap().len(), 1, "{homes}");
    assert_eq!(homes["homes"][0]["id"], "here");
    assert_eq!(homes["homes"][0]["summary"]["name"], "Amy's flat");
    assert!(
        homes["homes"][0]["summary"]["devices"].as_u64().unwrap() > 10,
        "{homes}"
    );
    assert_eq!(
        a.ok("GET", "/modules/homes", None).await["enabled"],
        false,
        "no link yet, no module"
    );

    // In the holiday house Amy makes a code; in the flat she adds that home with it.
    let code = b.ok("POST", "/homes/codes", Some(json!({}))).await;
    let code = code["code"].as_str().unwrap().to_owned();
    let (st, e) = a
        .call(
            "POST",
            "/homes",
            Some(json!({"address": holiday.address(), "code": "zzzz-zzzz-zzzz"})),
        )
        .await;
    assert_eq!(
        (st, e["error"]["field"].as_str()),
        (422, Some("/code")),
        "a wrong code: {e}"
    );
    let card = a
        .ok(
            "POST",
            "/homes",
            Some(json!({"address": holiday.address(), "code": code})),
        )
        .await;
    let link = card["id"].as_str().unwrap().to_owned();
    assert_eq!(
        (card["name"].as_str(), card["state"].as_str()),
        (Some("Holiday house"), Some("online")),
        "{card}"
    );
    assert!(card["summary"]["devices"].as_u64().unwrap() > 10, "{card}");
    let (st, _) = a
        .call(
            "POST",
            "/homes",
            Some(json!({"address": holiday.address(), "code": code})),
        )
        .await;
    assert_eq!(st, 422, "a code works once");

    // The module of other homes runs from the first link.
    a.until("/modules/homes", |m| m["state"] == "running").await;
    assert!(module_process(&flat.dir));

    // The Homes page: both homes.
    let homes = a.ok("GET", "/homes", None).await;
    let names: Vec<&str> = homes["homes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Amy's flat", "Holiday house"]);

    // Bob sees nothing of it, though the flat holds Amy's link.
    let s = bob_api.ok("GET", "/session", None).await;
    assert!(s.get("multihome").is_none(), "{s}");
    let (st, _) = bob_api.call("GET", "/homes", None).await;
    assert_eq!(st, 403);
    let (st, _) = bob_api
        .call("GET", &format!("/homes/{link}/api/devices"), None)
        .await;
    assert_eq!(st, 403, "nor may he open Amy's link");

    // Opening the holiday house through the flat: its session with the link's narrowed rights.
    let s = a.ok("GET", &format!("/homes/{link}/api/session"), None).await;
    assert_eq!(s["link"], "Amy's flat", "{s}");
    assert_eq!(
        s["rights"]["home"], "control",
        "an administrator there, a link controls: {s}"
    );
    let there = a.ok("GET", &format!("/homes/{link}/api/devices"), None).await;
    assert!(there.as_array().unwrap().len() > 10);
    let (st, e) = a
        .call(
            "PATCH",
            &format!("/homes/{link}/api/system"),
            Some(json!({"name": "Mine"})),
        )
        .await;
    assert_eq!(st, 403, "a link changes no settings there: {e}");
    let (st, _) = a
        .call(
            "POST",
            &format!("/homes/{link}/api/tokens"),
            Some(json!({"name": "x", "rights": {"home": "see"}})),
        )
        .await;
    assert_eq!(st, 403, "nor makes a token");
    let (st, _) = a
        .call("POST", &format!("/homes/{link}/api/homes/codes"), Some(json!({})))
        .await;
    assert_eq!(st, 403, "nor a code");
    let lamp = device(&there, "Hall lamp");
    let lamp_there = lamp["id"].as_str().unwrap().to_owned();
    let op = a
        .ok(
            "POST",
            &format!("/homes/{link}/api/devices/{lamp_there}/command"),
            Some(json!({"part": "main", "capability": "onoff", "command": "turn_on"})),
        )
        .await;
    assert_eq!(op["kind"], "command", "a link controls: {op}");

    // The hall lamp of the holiday house, shown in the flat and used in a rule.
    let mine = a
        .ok(
            "POST",
            &format!("/homes/{link}/devices"),
            Some(json!({"device": lamp_there})),
        )
        .await;
    let id = mine["id"].as_str().unwrap().to_owned();
    assert_eq!(
        (mine["module"].as_str(), mine["network"].as_str()),
        (Some("homes"), Some(link.as_str())),
        "{mine}"
    );
    assert_eq!(
        mine["name"], "Hall lamp",
        "its own name, though the flat has a hall lamp too: {mine}"
    );
    let places = a.ok("GET", "/places", None).await;
    let room = places[0]["id"].as_str().unwrap().to_owned();
    let (st, e) = a
        .call("PATCH", &format!("/devices/{id}"), Some(json!({"place": room})))
        .await;
    assert_eq!(
        (st, e["error"]["field"].as_str()),
        (422, Some("/place")),
        "a lamp of another home has no room here: {e}"
    );
    let again = a
        .ok(
            "POST",
            &format!("/homes/{link}/devices"),
            Some(json!({"device": lamp_there})),
        )
        .await;
    assert_eq!(again["id"], mine["id"], "shown once");
    assert!(
        bob_api
            .ok("GET", "/devices", None)
            .await
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["id"] == id.as_str()),
        "a device shown here is this home's, for Bob too"
    );
    a.until(&format!("/devices/{id}/values"), |v| {
        v.as_array()
            .is_some_and(|l| l.iter().any(|r| r["capability"] == "onoff" && r["data"] == true))
    })
    .await;
    let rule = json!({
        "format": 1, "type": "rule", "id": "holiday_lamp", "name": "Holiday lamp", "enabled": true,
        "when": [{"id": "hook", "kind": "webhook", "webhook": HOOK}],
        "then": [{"id": "off", "do": "command", "target": {"device": id, "part": "main"},
                  "capability": "onoff", "command": "turn_off"}]
    });
    let e = a.ok("POST", "/automation/rules", Some(rule)).await;
    assert_eq!(e["state"]["depends_on"], json!([link]), "{e}");
    a.ok("POST", &format!("/webhooks/{HOOK}"), Some(json!({}))).await;
    a.until(&format!("/homes/{link}/api/devices/{lamp_there}/values"), |v| {
        v.as_array()
            .is_some_and(|l| l.iter().any(|r| r["capability"] == "onoff" && r["data"] == false))
    })
    .await;
    let traces = a
        .until("/automation/rules/holiday_lamp/traces", |t| {
            t[0]["result"] == "finished"
        })
        .await;
    assert_eq!(traces[0]["steps"][0]["result"], "confirmed", "{traces}");

    // The holiday house stops: not reachable, and the rule does not start.
    holiday.stop();
    a.until(&format!("/devices/{id}"), |d| d["availability"] == "offline")
        .await;
    a.until("/modules/homes", |m| m["networks"][0]["state"] == "failed")
        .await;
    let card = a.ok("GET", &format!("/homes/{link}"), None).await;
    assert_eq!(card["state"], "unreachable", "{card}");
    let (st, e) = a.call("GET", &format!("/homes/{link}/api/devices"), None).await;
    assert_eq!((st, e["error"]["code"].as_str()), (502, Some("home_unreachable")));
    a.ok("POST", &format!("/webhooks/{HOOK}"), Some(json!({}))).await;
    let traces = a
        .until("/automation/rules/holiday_lamp/traces", |t| {
            t[0]["result"] == "ignored"
        })
        .await;
    assert_eq!(
        traces[0]["trigger"]["facts"]["note"], "Holiday house cannot be reached",
        "{traces}"
    );

    // Back again; the holiday house cuts the link. It ends at once.
    holiday.run();
    let mut b = holiday.ready().await;
    b.ok(
        "POST",
        "/session/sign-in",
        Some(json!({"user": "amy", "password": PASSWORD})),
    )
    .await;
    a.until("/modules/homes", |m| m["networks"][0]["state"] == "running")
        .await;
    a.until(&format!("/devices/{id}"), |d| d["availability"] == "online")
        .await;
    let granted = b.ok("GET", "/homes/granted", None).await;
    assert_eq!(granted.as_array().unwrap().len(), 1, "{granted}");
    assert_eq!(granted[0]["home"], "Amy's flat");
    let mut req = format!("ws://127.0.0.1:{}/api/v1/homes/{link}/events", flat.port)
        .into_client_request()
        .unwrap();
    req.headers_mut().insert("cookie", a.cookie.parse().unwrap());
    let stream = TcpStream::connect(("127.0.0.1", flat.port)).await.unwrap();
    let (mut ws, _) = tokio_tungstenite::client_async(req, stream).await.unwrap();
    b.ok(
        "DELETE",
        &format!("/homes/granted/{}", granted[0]["id"].as_str().unwrap()),
        None,
    )
    .await;
    let closed = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(Ok(m)) = ws.next().await {
            if m.is_close() {
                break;
            }
        }
    })
    .await;
    assert!(closed.is_ok(), "the proxied event connection closes at once");
    let (st, e) = a.call("GET", &format!("/homes/{link}/api/devices"), None).await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (403, Some("link_withdrawn")),
        "{e}"
    );
    let card = a.ok("GET", &format!("/homes/{link}"), None).await;
    assert_eq!(card["state"], "withdrawn", "{card}");

    // The flat withdraws it too: the last link, so the module stops; Bob is untouched.
    a.ok("DELETE", &format!("/homes/{link}"), None).await;
    a.until("/modules/homes", |m| {
        m["enabled"] == false && m["state"] == "stopped"
    })
    .await;
    let (st, _) = a.call("GET", &format!("/devices/{id}"), None).await;
    assert_eq!(st, 404, "the devices shown from it go");
    let start = Instant::now();
    while module_process(&flat.dir) {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the module's process ends"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        a.ok("GET", "/homes", None).await["homes"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let _ = bob;
    flat.stop();
}
