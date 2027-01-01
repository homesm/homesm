//! The door of a demo as the whole program opens it (docs/running.md, "The
//! door"): `homesm --demo --demo-password` gives nothing without this week's
//! password, tells it to the website it was given, as `homesm demo-password`
//! prints it, opens with it, says none of it in its log, and lets who was let
//! in before in again after a restart; without a key it does not start, and
//! touches nothing; and options that do not go together are refused. Linux
//! only, where the module host starts modules as processes.

#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Made up here, for this test alone.
const KEY: &str = "ffeeddccbbaa99887766554433221100f0e1d2c3b4a5968778695a4b3c2d1e0f";
const SITE: &str = "https://site.example";

fn homesm() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_homesm"));
    c.env_remove("XDG_RUNTIME_DIR").env("HOMESM_UPDATES", "");
    c
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("homesm-door-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn free_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

/// `homesm demo-password` with these arguments: its exit code, and all it said.
fn printed(args: &[&str]) -> (i32, String, String) {
    let out = homesm().arg("demo-password").args(args).output().unwrap();
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    (
        out.status.code().unwrap_or(-1),
        text(&out.stdout),
        text(&out.stderr),
    )
}

fn start(dir: &Path, port: u16, options: &[&str]) -> Child {
    homesm()
        .args(["core", "--data"])
        .arg(dir)
        .args(["--listen", &format!("127.0.0.1:{port}")])
        .args(options)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn ended(core: Child) -> (i32, String) {
    let out = core.wait_with_output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn stop(core: Child) -> String {
    let _ = Command::new("kill")
        .args(["-TERM", &core.id().to_string()])
        .status();
    ended(core).1
}

/// A request: the status, the head and the JSON of the answer.
fn call(port: u16, method: &str, path: &str, cookie: &str, body: &Value) -> (u16, String, Value) {
    let Ok(mut s) = TcpStream::connect(("127.0.0.1", port)) else {
        return (0, String::new(), Value::Null);
    };
    let body = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    let _ = write!(
        s,
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: {SITE}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut all = Vec::new();
    let _ = s.read_to_end(&mut all);
    let text = String::from_utf8_lossy(&all).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    (
        head.split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0),
        head.to_owned(),
        serde_json::from_str(body).unwrap_or(Value::Null),
    )
}

fn get(port: u16, path: &str, cookie: &str) -> (u16, Value) {
    let (status, _, v) = call(port, "GET", path, cookie, &Value::Null);
    (status, v)
}

/// The health address answers without a pass: a service manager waits for it.
fn ready(port: u16) {
    let since = Instant::now();
    while get(port, "/api/v1/health", "").0 != 200 {
        assert!(since.elapsed() < Duration::from_secs(90), "it did not start");
        // Nothing of the home is given while it is made either.
        let (status, _) = get(port, "/api/v1/devices", "");
        assert!(status == 403 || status == 0, "{status}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Does the work and hands it in at one of the door's addresses.
fn knock(port: u16, path: &str, password: &str) -> (u16, String, Value) {
    let (_, door) = get(port, "/api/v1/demo/door", "");
    let challenge = door["challenge"].as_str().unwrap();
    let bits = u32::try_from(door["zero_bits"].as_u64().unwrap()).unwrap();
    let most = usize::try_from(door["numbers"].as_u64().unwrap()).unwrap();
    let numbers: Vec<u32> = (0u32..)
        .filter(|n| {
            let h = Sha256::digest(format!("{challenge}{n:08x}"));
            u32::from_be_bytes([h[0], h[1], h[2], h[3]]).leading_zeros() >= bits
        })
        .take(most)
        .collect();
    let answer = json!({ "challenge": challenge, "numbers": numbers, "password": password });
    call(port, "POST", path, "", &answer)
}

#[test]
fn a_preview_from_the_command_line() {
    let dir = temp("preview");
    let data = dir.join("data");
    let file = dir.join("key");
    let path = file.to_str().unwrap();
    std::fs::write(&file, format!("{KEY}\n")).unwrap();
    let options = ["--demo", "--demo-password", path, "--demo-site", SITE];
    let port = free_port();
    let core = start(&data, port, &options);
    ready(port);
    assert_eq!(
        get(port, "/api/v1/health", "").1,
        json!({ "status": "ok", "demo": true })
    );
    for path in ["/", "/api/v1/devices", "/ws/v1/events", "/mcp/v1", "/assets/x.js"] {
        let (status, v) = get(port, path, "");
        assert_eq!(
            (status, &v["error"]["code"]),
            (403, &json!("demo_door")),
            "{path}"
        );
    }
    let (status, head, told) = knock(port, "/api/v1/demo/door/password", "");
    assert_eq!(status, 200, "{head}");
    assert!(head.contains(&format!("access-control-allow-origin: {SITE}")));
    let word = told["password"].as_str().unwrap().to_owned();
    let (code, line, said) = printed(&[path]);
    assert_eq!((code, said.as_str()), (0, ""));
    assert_eq!(line, format!("{word}\n"));
    let (status, _, v) = knock(port, "/api/v1/demo/door", "another-made-up-word");
    assert_eq!((status, &v["error"]["code"]), (403, &json!("wrong_password")));
    let (status, head, _) = knock(port, "/api/v1/demo/door", &word);
    assert_eq!(status, 204, "{head}");
    let pass = head
        .lines()
        .find_map(|l| {
            l.to_ascii_lowercase()
                .starts_with("set-cookie: ")
                .then(|| &l[12..])
        })
        .and_then(|c| c.split(';').next())
        .unwrap()
        .to_owned();
    assert_eq!(get(port, "/api/v1/devices", &pass).0, 200);
    let said = stop(core);
    for secret in [
        KEY,
        word.as_str(),
        "another-made-up-word",
        &pass[pass.len() - 40..],
    ] {
        assert!(!said.contains(secret), "the log says it");
    }

    // The next start knows who was let in; one without the password does not.
    let core = start(&data, port, &options);
    ready(port);
    assert_eq!(get(port, "/api/v1/devices", &pass).0, 200);
    stop(core);
    let core = start(&data, port, &["--demo"]);
    ready(port);
    assert_eq!(get(port, "/api/v1/devices", &pass).0, 403);
    assert_eq!(get(port, "/api/v1/demo/door", "").1["password"], false);
    stop(core);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_preview_without_its_password_does_not_start() {
    let dir = temp("none");
    let data = dir.join("data");
    let file = dir.join("key");
    let path = file.to_str().unwrap();
    for text in [None, Some(""), Some("made-up test word\n"), Some(&KEY[..40])] {
        if let Some(t) = text {
            std::fs::write(&file, t).unwrap();
        }
        let (code, said) = ended(start(&data, free_port(), &["--demo", "--demo-password", path]));
        assert_eq!(code, 1, "{said}");
        assert!(said.contains("--demo-password: "), "{said}");
        assert!(!said.contains("made-up test word") && !said.contains(&KEY[..40]));
        assert!(!data.join("home.db").exists(), "nothing was made");
        let (code, line, said) = printed(&[path]);
        assert_eq!((code, line.as_str()), (1, ""), "{said}");
    }
    for args in [&[][..], &[path, path]] {
        assert_eq!(printed(args).0, 2);
    }
    // A website that is none.
    std::fs::write(&file, KEY).unwrap();
    let options = ["--demo", "--demo-password", path, "--demo-site", "site.example"];
    let (code, said) = ended(start(&data, free_port(), &options));
    assert_eq!(code, 1, "{said}");
    assert!(!data.join("home.db").exists(), "nothing was made");
    // A slip in the options opens nothing.
    for options in [
        &["--demo", "--demo-password"][..],
        &["--demo-password", path],
        &["--demo-site", SITE],
        &["--demo", "--demo-site"],
        &["--demo-open"],
        &["--demo", "--demo-open", "--demo-site", SITE],
        &["--demo", "--demo-open", "--demo-password", path],
        &["--demo", "--demo-password", path, "--demo-password", path],
        &["--demo", "--demo-pasword", path],
    ] {
        let (code, said) = ended(start(&data, free_port(), options));
        assert_eq!(code, 2, "{options:?}: {said}");
        assert!(!data.join("home.db").exists(), "nothing was made");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
