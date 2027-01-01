//! Apps from the marketplace against a core and the program as it is built
//! (docs/contracts/apps.md). The app is `examples/desk-plug.rs`, a module as
//! an author writes one; a server of the test stands in for the catalogue's
//! host and for GitHub, and another for a plug on the home network.
//!
//! - from the list: listed only with files of its own repository, looked at, installed,
//!   a plug added and switched, updated with its devices kept, a withdrawn
//!   version and a blocked repository stopped with the reason and brought
//!   back, still blocked when an older catalogue is served again, there after a start of
//!   the core and in a backup, removed with its devices and files;
//! - what does not run: a file that is no program, one that ends at once, no
//!   program for this machine, a later module protocol, with nothing left
//!   behind and the version before running;
//! - from its repository's link: what is no address, no repository and no
//!   release; looked at, installed, updated; another owner; a repository the
//!   catalogue blocks, and one it lists; ten looks a minute;
//! - what must hold when someone means harm, or the machine stops in between:
//!   a file that says something else than the list, a block that no update
//!   ends, two apps of one module's id, an update that was cut off, a person
//!   who turns the app off while it is updated, and an app that ends beside
//!   another.
//!
//! Linux only, where the module host starts modules as processes.

#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use homesm_core::marketplace::{Source, package};
use homesm_core::{Core, apps, roots};
use serde_json::{Value, json};
use shop::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[path = "marketplace/shop.rs"]
mod shop;

const ID: &str = "octo-cat.desk_plug";
const REPOSITORY: &str = "octo-cat/desk-plug";
/// The numbers GitHub gives the repository and its owner.
const NUMBERS: (u64, u64) = (900_100, 583_231);

// ------------------------------------------------------------------ an app's versions

/// The program of the app: `examples/desk-plug.rs`, which a whole `cargo test` builds
/// beside this test.
fn desk_plug() -> String {
    let built = Path::new(env!("CARGO_BIN_EXE_homesm")).with_file_name("examples/desk-plug");
    assert!(
        built.exists(),
        "{} is not built: cargo build -p homesm --example desk-plug",
        built.display()
    );
    format!("#!/bin/sh\nexec {} \"$@\"\n", built.display())
}

/// The path of its program for this machine, inside its file.
fn here() -> String {
    let machine = apps::TARGET.unwrap().split('-').next().unwrap();
    format!("bin/desk-plug.{machine}")
}

/// The app as a version, with other manifest members.
fn version(version: &str, change: impl FnOnce(&mut Value)) -> Built {
    let mut manifest = json!({
        "format": 1, "id": ID, "name": "Desk plug", "version": version, "item": "module",
        "summary": "Plugs with the Desk firmware: on and off, and the power they use.",
        "publisher": { "id": "octo-cat", "name": "octo-cat", "url": "https://github.com/octo-cat" },
        "licence": "Apache-2.0", "source": "https://github.com/octo-cat/desk-plug", "homesm": ">=0.1.0",
        "module": { "protocol": [1], "runs": { "program": "bin/desk-plug" }, "memory_mib": 16 },
    });
    change(&mut manifest);
    of(manifest, desk_plug().as_bytes())
}

/// A release with this manifest and this program for this machine, beside
/// another machine's.
fn of(mut manifest: Value, program: &[u8]) -> Built {
    let (here, other) = (here(), b"another machine's program");
    manifest["files"] = json!([
        { "path": "bin/desk-plug.other", "sha256": sha256(other), "target": "other-linux-musl" },
        { "path": here, "sha256": sha256(program), "target": apps::TARGET },
    ]);
    packed(manifest, program)
}

fn packed(manifest: Value, program: &[u8]) -> Built {
    let text = manifest.to_string();
    let version = manifest["version"].as_str().unwrap().to_owned();
    let files = manifest["files"].as_array().unwrap().clone();
    let mut members: Vec<(&str, &[u8])> = vec![("manifest.json", text.as_bytes())];
    for file in &files {
        let mine = file["target"].as_str() == apps::TARGET;
        let data: &[u8] = if mine {
            program
        } else {
            b"another machine's program"
        };
        members.push((file["path"].as_str().unwrap(), data));
    }
    Built {
        file: tar(&members),
        path: format!("/{REPOSITORY}/releases/download/v{version}/homesm-app.tar"),
        manifest,
    }
}

/// The app as the catalogue lists it, with the repository whose releases hold its versions.
fn listed(shop: &Shop, versions: &[&Built]) -> Value {
    let mut item = item(shop, "community", versions);
    let (repository, _) = versions[0].path[1..].split_once("/releases/").unwrap();
    item["repository"] = json!({ "name": repository, "id": NUMBERS.0, "owner": NUMBERS.1 });
    item
}

/// Makes a version the newest release of the repository.
fn release(shop: &Shop, app: &Built) {
    shop.put(&app.path, app.file.clone());
    let says = json!({
        "format": 1, "kind": "app", "manifest": app.manifest,
        "file": { "sha256": sha256(&app.file), "size": app.file.len() },
    });
    shop.put(
        &format!("/{REPOSITORY}/releases/latest/download/homesm-app.json"),
        says.to_string().into_bytes(),
    );
}

/// What GitHub says of the repository.
fn numbers(shop: &Shop, repository: u64, owner: u64) {
    let says = json!({ "id": repository, "full_name": "Octo-Cat/Desk-Plug", "owner": { "id": owner, "login": "Octo-Cat" } });
    shop.put(&format!("/api/repos/{REPOSITORY}"), says.to_string().into_bytes());
}

/// A plug at `127.0.0.<n>:8080`: `GET /state`, and `POST /state` with `on`.
/// It runs until the test ends.
async fn plug(n: u8) -> String {
    let address = format!("127.0.0.{n}:8080");
    let l = tokio::net::TcpListener::bind(&address).await.unwrap();
    tokio::spawn(async move {
        let mut on = true;
        loop {
            let Ok((mut s, _)) = l.accept().await else { return };
            let mut got = String::new();
            let mut buf = [0u8; 2048];
            while !got.contains("\r\n\r\n") || (got.starts_with("POST") && !got.contains('}')) {
                match s.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => got.push_str(&String::from_utf8_lossy(&buf[..n])),
                }
            }
            if got.starts_with("POST") {
                on = got.contains("true");
            }
            let body =
                json!({ "id": "a1b2c3", "name": "Desk plug", "on": on, "power": if on { 12.5 } else { 0.0 } })
                    .to_string();
            let answer = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = s.write_all(answer.as_bytes()).await;
        }
    });
    address
}

// ------------------------------------------------------------------ a home

struct Home {
    core: Arc<Core>,
    dir: PathBuf,
    cookie: String,
    shop: Shop,
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Home {
    async fn start() -> Home {
        let dir = std::env::temp_dir().join(format!("homesm-app-{}-{}", std::process::id(), now_ns()));
        std::fs::create_dir_all(&dir).unwrap();
        let core = open(&dir, Path::new(env!("CARGO_BIN_EXE_homesm"))).await;
        let cookie = first_run(&core).await;
        let home = Home {
            core,
            dir,
            cookie,
            shop: Shop::start().await,
        };
        home.again();
        home
    }

    /// The core stops and another starts on the same data, as after a restart.
    async fn start_again(&mut self) {
        homesm_core::host::Host::stop_all(&self.core).await;
        self.core = open(&self.dir, Path::new(env!("CARGO_BIN_EXE_homesm"))).await;
        homesm_core::host::Host::start_enabled(&self.core);
        self.again();
    }

    /// The shop is HomeSM's own address and GitHub; the catalogue is read when
    /// it is next asked for.
    fn again(&self) {
        self.core.market.point_at(Source {
            catalogue: format!("{}/catalogue.json", self.shop.url),
            roots: roots::read(&fixtures().join("test-only-ca.pem")).unwrap(),
            official: true,
            github: self.shop.url.clone(),
            github_api: format!("{}/api", self.shop.url),
            github_files: Vec::new(),
        });
    }

    /// Publishes a catalogue and has the core read it.
    async fn publish(&self, document: &Value) -> Value {
        self.shop
            .put("/catalogue.json", document.to_string().into_bytes());
        self.again();
        self.get("/marketplace").await
    }

    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let (status, body, _) = ask(&self.core, Some(&self.cookie), method, path, body).await;
        (status, body)
    }

    async fn get(&self, path: &str) -> Value {
        let (status, body) = self.call("GET", path, None).await;
        assert_eq!(status, StatusCode::OK, "GET {path}: {body}");
        body
    }

    async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
        self.call("POST", path, Some(body)).await
    }

    async fn done(&self, path: &str, body: Value) -> Value {
        let (status, answer) = self.post(path, body).await;
        assert!(status.is_success(), "POST {path}: {status} {answer}");
        answer
    }

    /// The app's module, or null when there is none.
    async fn module(&self, id: &str) -> Value {
        let (status, m) = self.call("GET", &format!("/modules/{id}"), None).await;
        if status == StatusCode::OK { m } else { Value::Null }
    }

    /// The app's module once `wanted` holds.
    async fn until(&self, id: &str, wanted: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..600 {
            let m = self.module(id).await;
            if wanted(&m) {
                return m;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("not in 30 s: {}", self.module(id).await);
    }

    async fn runs(&self, id: &str) -> Value {
        self.until(id, |m| m["state"] == "running").await
    }

    /// Adds the plug at `address`, and answers its device.
    async fn add(&self, module: &str, address: &str) -> String {
        let start = self
            .done(&format!("/modules/{module}/setup"), json!({ "flow": "add" }))
            .await;
        assert_eq!(start["step"]["kind"], "form", "{start}");
        let flow = start["flow_id"].as_str().unwrap();
        let step = self
            .done(
                &format!("/setup/{flow}/step"),
                json!({ "input": { "address": address } }),
            )
            .await;
        assert_eq!(step["step"]["kind"], "done", "{step}");
        for _ in 0..100 {
            if let Some(d) = self.devices(module).await.first() {
                return d["id"].as_str().unwrap().to_owned();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no device came of it");
    }

    async fn devices(&self, module: &str) -> Vec<Value> {
        let all = self.get("/devices").await;
        let all = all.as_array().unwrap().iter();
        all.filter(|d| d["module"] == module).cloned().collect()
    }

    /// Whether the plug is on, once the home knows it as `on`.
    async fn is(&self, device: &str, on: bool) {
        let mut seen = Value::Null;
        for _ in 0..200 {
            seen = self.get(&format!("/devices/{device}/values")).await;
            let found = seen.as_array().is_some_and(|all| {
                all.iter()
                    .any(|r| r["value"] == "on" && r["data"].as_bool() == Some(on))
            });
            if found {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the plug is not {on}: {seen}");
    }

    async fn switch(&self, device: &str, command: &str) {
        let part = self.get(&format!("/devices/{device}")).await["parts"][0]["id"].clone();
        let body = json!({ "part": part, "capability": "onoff", "command": command });
        self.done(&format!("/devices/{device}/command"), body).await;
    }
}

// ------------------------------------------------------------------ the tests

#[tokio::test]
async fn an_app_from_the_list() {
    let mut home = Home::start().await;
    let address = plug(81).await;
    let v1 = version("1.0.0", |_| {});
    let issued = now() - 3000;
    let first = catalogue(issued, vec![listed(&home.shop, &[&v1])], json!([]));

    // An app whose file is not a release of the repository the list names for it is not
    // listed, and not installed: the same file at another account's, and on the list's host.
    for path in [
        "/octo-cat-x/desk-plug/releases/download/v1.0.0/homesm-app.tar",
        "/items/homesm-app.tar",
    ] {
        home.shop.put(path, v1.file.clone());
        let mut elsewhere = first.clone();
        elsewhere["items"][0]["versions"][0]["url"] = json!(format!("{}{path}", home.shop.url));
        let m = home.publish(&elsewhere).await;
        assert_eq!(
            (&m["state"], &m["items"], &m["apps"]),
            (&json!("ready"), &json!([]), &json!(true)),
            "{m}"
        );
        let install = format!("/marketplace/items/{ID}/install");
        let answer = home.post(&install, json!({ "version": "1.0.0" })).await;
        assert_eq!(code(&answer), (404, "not_found"), "{answer:?}");
    }
    // With its own repository's file it is listed.
    let m = home.publish(&first).await;
    assert_eq!(m["state"], "ready", "{m}");
    assert_eq!(
        m["share_app_address"],
        "https://github.com/homesm/homesm-marketplace/issues/new?template=app.yml"
    );
    let i = item_of(&m, ID);
    assert_eq!(
        (&i["kind"], &i["label"], &i["installable"], &i["repository"]),
        (
            &json!("module"),
            &json!("community"),
            &json!(true),
            &json!(REPOSITORY)
        ),
        "{i}"
    );
    let (status, look) = home
        .post(
            &format!("/marketplace/items/{ID}/preview"),
            json!({ "version": "1.0.0" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{look}");
    assert_eq!(
        (&look["sha256"], &look["descriptions"], &look["reach_changed"]),
        (&json!(sha256(&v1.file)), &json!([]), &json!(false)),
        "{look}"
    );
    assert_eq!(
        home.get("/modules")
            .await
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| !m["app"].is_null())
            .count(),
        0
    );

    // Installed, it runs, and is an app with its label.
    let install = format!("/marketplace/items/{ID}/install");
    let i = home
        .done(&install, json!({ "version": "1.0.0", "sha256": look["sha256"] }))
        .await;
    assert_eq!(
        (&i["installed"]["version"], &i["installed"]["label"]),
        (&json!("1.0.0"), &json!("community"))
    );
    let module = i["installed"]["module"].as_str().unwrap().to_owned();
    assert!(module.starts_with("app_") && module.len() == 14, "{module}");
    let m = home.runs(&module).await;
    assert_eq!(
        m["app"],
        json!({ "item": ID, "label": "community", "author": "octo-cat" }),
        "{m}"
    );
    assert_eq!(
        (&m["name"], &m["version"]),
        (&json!("Desk plug"), &json!("1.0.0")),
        "{m}"
    );
    assert!(m["memory_bytes"].as_u64().is_some_and(|b| b > 0), "{m}");
    assert_eq!(m["memory_cap_bytes"], json!(16 * 1024 * 1024));
    assert_eq!(
        code(&home.post(&install, json!({ "version": "1.0.0" })).await),
        (409, "conflict")
    );

    // A plug is added and switched.
    let device = home.add(&module, &address).await;
    home.is(&device, true).await;
    home.switch(&device, "turn_off").await;
    home.is(&device, false).await;

    // Turned off and on by a person.
    for on in [false, true] {
        let (status, m) = home
            .call(
                "PATCH",
                &format!("/modules/{module}"),
                Some(json!({ "enabled": on })),
            )
            .await;
        assert_eq!((status, &m["enabled"]), (StatusCode::OK, &json!(on)), "{m}");
        let state = if on { "running" } else { "stopped" };
        home.until(&module, |m| m["state"] == state).await;
    }

    // A backup holds the app and its state.
    let backup = homesm_core::backup::make(&home.core).await.unwrap();
    let backup = std::fs::read(home.dir.join(format!("backups/{backup}.tar"))).unwrap();
    let holds = |file: &str| {
        let name = format!("modules/{module}/{file}");
        backup.windows(name.len()).any(|w| w == name.as_bytes())
    };
    for file in [&format!("app/{}", here()), "app/manifest.json", "state.json"] {
        assert!(holds(file), "{file}");
    }
    assert!(
        !holds("app/bin/desk-plug.other"),
        "another machine's program is not kept"
    );

    // The core starts again: the app is there, with its plug.
    home.start_again().await;
    let m = home.runs(&module).await;
    assert_eq!(m["app"]["item"], ID);
    home.is(&device, false).await;
    home.switch(&device, "turn_on").await;
    home.is(&device, true).await;

    // Update installs the next version, and the plug stays.
    let v2 = version("1.1.0", |_| {});
    let m = home
        .publish(&catalogue(
            issued + 60,
            vec![listed(&home.shop, &[&v2, &v1])],
            json!([]),
        ))
        .await;
    assert_eq!(item_of(&m, ID)["installed"]["update"], "1.1.0");
    let update = format!("/marketplace/items/{ID}/update");
    let (status, i) = home.call("POST", &update, None).await;
    assert_eq!(
        (status, &i["installed"]["version"]),
        (StatusCode::OK, &json!("1.1.0")),
        "{i}"
    );
    assert_eq!(home.runs(&module).await["version"], "1.1.0");
    home.is(&device, true).await;
    home.switch(&device, "turn_off").await;
    home.is(&device, false).await;

    // As an install of the version that is named does.
    let v3 = version("1.2.0", |_| {});
    home.publish(&catalogue(
        issued + 120,
        vec![listed(&home.shop, &[&v3, &v2])],
        json!([]),
    ))
    .await;
    home.done(&install, json!({ "version": "1.2.0" })).await;
    assert_eq!(home.runs(&module).await["version"], "1.2.0");
    home.is(&device, false).await;

    // The catalogue withdraws it: it stops, says why, and cannot be turned on.
    let withdrawn = json!([{ "id": ID, "version": "1.2.0", "reason": "It switched plugs on by itself." }]);
    let m = home
        .publish(&catalogue(
            issued + 180,
            vec![listed(&home.shop, &[&v3, &v2])],
            withdrawn.clone(),
        ))
        .await;
    let i = item_of(&m, ID);
    assert_eq!(
        (
            &i["installed"]["withdrawn"]["reason"],
            &i["installed"]["stopped"],
            &i["offered"]
        ),
        (
            &json!("It switched plugs on by itself."),
            &json!(true),
            &json!("1.1.0")
        ),
        "{i}"
    );
    let m = home.until(&module, |m| m["state"] == "stopped").await;
    assert_eq!(m["app"]["stopped"]["reason"], "It switched plugs on by itself.");
    assert_eq!(home.devices(&module).await.len(), 1, "its plug stays");
    let on = home
        .call(
            "PATCH",
            &format!("/modules/{module}"),
            Some(json!({ "enabled": true })),
        )
        .await;
    assert_eq!(code(&on), (409, "withdrawn"));
    assert_eq!(
        code(&home.post(&format!("/modules/{module}/restart"), json!({})).await),
        (409, "withdrawn")
    );
    // Not after a start of the core either, and no catalogue that leaves the
    // entry out lets it go.
    home.start_again().await;
    home.publish(&catalogue(
        issued + 181,
        vec![listed(&home.shop, &[&v3, &v2])],
        json!([]),
    ))
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(home.module(&module).await["state"], "stopped");

    // The version that is good again brings it back, with its plug.
    let v4 = version("1.2.1", |_| {});
    home.publish(&catalogue(
        issued + 240,
        vec![listed(&home.shop, &[&v4, &v3, &v2])],
        withdrawn,
    ))
    .await;
    let (status, i) = home.call("POST", &update, None).await;
    assert_eq!(
        (status, &i["installed"]["stopped"]),
        (StatusCode::OK, &Value::Null),
        "{i}"
    );
    home.runs(&module).await;
    home.is(&device, false).await;

    // Its whole repository is blocked.
    let mut blocks = catalogue(issued + 300, vec![listed(&home.shop, &[&v4])], json!([]));
    blocks["blocked"] =
        json!([{ "repository": REPOSITORY, "reason": "Its author's account was taken over." }]);
    let m = home.publish(&blocks).await;
    let i = item_of(&m, ID);
    assert_eq!(
        (
            &i["blocked"]["reason"],
            &i["installable"],
            &i["not_installable"],
            &i["installed"]["stopped"]
        ),
        (
            &json!("Its author's account was taken over."),
            &json!(false),
            &json!("blocked"),
            &json!(true)
        ),
        "{i}"
    );
    home.until(&module, |m| m["state"] == "stopped").await;
    // An older catalogue served again does not end the block.
    let m = home
        .publish(&catalogue(
            issued + 299,
            vec![listed(&home.shop, &[&v4])],
            json!([]),
        ))
        .await;
    assert_eq!(
        (&m["state"], &m["failure"]),
        (&json!("ready"), &Value::Null),
        "{m}"
    );
    assert_eq!(item_of(&m, ID)["installed"]["stopped"], true);
    // Nor does a file that is no catalogue, and the list held stays.
    home.shop.put("/catalogue.json", b"<html>".to_vec());
    home.again();
    let m = home.get("/marketplace").await;
    assert_eq!(
        (&m["state"], &m["failure"]["refused"]),
        (&json!("ready"), &json!("malformed")),
        "{m}"
    );
    assert_eq!(item_of(&m, ID)["installed"]["stopped"], true);
    // A later one without the block lets it run again.
    let m = home
        .publish(&catalogue(
            issued + 360,
            vec![listed(&home.shop, &[&v4])],
            json!([]),
        ))
        .await;
    assert_eq!(item_of(&m, ID)["installed"]["stopped"], Value::Null, "{m}");
    home.runs(&module).await;
    home.is(&device, false).await;

    // The repository has another owner: nothing is taken from there, and the app runs on.
    let v5 = version("1.3.0", |_| {});
    let mut sold = listed(&home.shop, &[&v5, &v4]);
    sold["repository"]["owner"] = json!(NUMBERS.1 + 1);
    let m = home
        .publish(&catalogue(issued + 420, vec![sold], json!([])))
        .await;
    let i = item_of(&m, ID);
    assert_eq!(
        (&i["installed"]["new_owner"], &i["installed"]["update"]),
        (&json!(true), &Value::Null),
        "{i}"
    );
    assert_eq!(
        code(&home.call("POST", &update, None).await),
        (409, "owner_changed")
    );
    assert_eq!(home.module(&module).await["state"], "running");

    // Removed: its module, its plug and its files.
    let (status, _) = home
        .call("DELETE", &format!("/marketplace/items/{ID}"), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(home.module(&module).await, Value::Null);
    assert!(home.devices(&module).await.is_empty());
    assert!(!home.dir.join("modules").join(&module).exists());
}

#[tokio::test]
async fn what_does_not_run_is_not_installed() {
    let home = Home::start().await;
    let install = format!("/marketplace/items/{ID}/install");
    let nothing = |home: &Home| {
        let left = std::fs::read_dir(home.dir.join("modules"));
        let left: Vec<_> = left
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name())
            .filter(|n| n.to_string_lossy().starts_with("app_"))
            .collect();
        assert!(left.is_empty(), "{left:?}");
    };
    let good = version("1.0.0", |_| {});
    let issued = now() - 3000;

    // A file that is no program, and a program that ends at once.
    for (n, (program, said)) in [
        (b"\x7fnot a program at all".as_slice(), "cannot start"),
        (b"#!/bin/sh\nexit 3\n", "exit status: 3"),
    ]
    .into_iter()
    .enumerate()
    {
        let broken = of(good.manifest.clone(), program);
        home.publish(&catalogue(
            issued + n as u64,
            vec![listed(&home.shop, &[&broken])],
            json!([]),
        ))
        .await;
        let answer = home.post(&install, json!({ "version": "1.0.0" })).await;
        assert_eq!(code(&answer), (422, "item_refused"), "{answer:?}");
        assert!(
            answer.1["error"]["message"].as_str().unwrap().contains(said),
            "{answer:?}"
        );
        nothing(&home);
    }

    // A later module protocol, no program for this machine, and no program at
    // all: listed, with why.
    let later = version("1.0.0", |m| m["module"]["protocol"] = json!([2]));
    let mut elsewhere = good.manifest.clone();
    elsewhere["files"].as_array_mut().unwrap().truncate(1);
    let elsewhere = packed(elsewhere, b"");
    let role = version("1.0.0", |m| m["module"]["runs"] = json!({ "role": "sim" }));
    for (n, (app, why)) in [(later, "version"), (elsewhere, "machine"), (role, "kind")]
        .into_iter()
        .enumerate()
    {
        let m = home
            .publish(&catalogue(
                issued + 60 * (n as u64 + 1),
                vec![listed(&home.shop, &[&app])],
                json!([]),
            ))
            .await;
        let i = item_of(&m, ID);
        assert_eq!(
            (&i["installable"], &i["not_installable"]),
            (&json!(false), &json!(why)),
            "{i}"
        );
        assert_eq!(
            code(&home.post(&install, json!({ "version": "1.0.0" })).await),
            (422, "not_installable")
        );
    }
    nothing(&home);

    // An update that cannot run leaves the version before as it was, and running.
    let bad = of(version("1.1.0", |_| {}).manifest, b"#!/bin/sh\nexit 1\n");
    home.publish(&catalogue(
        issued + 300,
        vec![listed(&home.shop, &[&bad, &good])],
        json!([]),
    ))
    .await;
    let i = home.done(&install, json!({ "version": "1.0.0" })).await;
    let module = i["installed"]["module"].as_str().unwrap();
    home.runs(module).await;
    let answer = home
        .call("POST", &format!("/marketplace/items/{ID}/update"), None)
        .await;
    assert_eq!(code(&answer), (422, "item_refused"), "{answer:?}");
    let m = home.runs(module).await;
    assert_eq!(m["version"], "1.0.0", "{m}");
    let left: Vec<_> = std::fs::read_dir(home.dir.join("modules").join(module))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().into_string().unwrap())
        .filter(|n| n.starts_with("app"))
        .collect();
    assert_eq!(left, ["app"]);
}

#[tokio::test]
async fn an_app_from_its_link() {
    let home = Home::start().await;
    let link = json!({ "address": "https://github.com/Octo-Cat/Desk-Plug" });
    // Without a catalogue at hand a link works all the same.
    let answer = home
        .post(
            "/marketplace/link",
            json!({ "address": "https://example.com/a/b" }),
        )
        .await;
    assert_eq!(
        (code(&answer), &answer.1["error"]["field"]),
        ((422, "invalid"), &json!("/address"))
    );
    let answer = home.post("/marketplace/link", link.clone()).await;
    assert_eq!(code(&answer), (404, "not_found"), "no repository");
    numbers(&home.shop, NUMBERS.0, NUMBERS.1);
    let answer = home.post("/marketplace/link", link.clone()).await;
    assert_eq!(code(&answer), (404, "not_found"), "no release");

    // Looked at: not listed, and nothing saved.
    let v1 = version("1.0.0", |_| {});
    release(&home.shop, &v1);
    let found = home.done("/marketplace/link", link.clone()).await;
    assert_eq!(
        (
            &found["listed"],
            &found["item"]["label"],
            &found["item"]["repository"],
            &found["item"]["offered"]
        ),
        (
            &json!(false),
            &json!("unlisted"),
            &json!(REPOSITORY),
            &json!("1.0.0")
        ),
        "{found}"
    );
    assert_eq!(found["preview"]["sha256"], json!(sha256(&v1.file)));
    assert_eq!(home.get("/marketplace").await["items"], json!([]));

    // Installed as it was shown, and nothing else.
    let mut asked = json!({
        "address": "github.com/octo-cat/desk-plug", "version": "1.0.0", "sha256": sha256(b"another file"),
    });
    assert_eq!(
        code(&home.post("/marketplace/link/install", asked.clone()).await),
        (409, "item_changed")
    );
    asked["sha256"] = found["preview"]["sha256"].clone();
    let i = home.done("/marketplace/link/install", asked.clone()).await;
    let module = i["installed"]["module"].as_str().unwrap().to_owned();
    let m = home.runs(&module).await;
    assert_eq!(
        m["app"],
        json!({ "item": ID, "label": "unlisted", "from": REPOSITORY }),
        "{m}"
    );
    let m = home.get("/marketplace").await;
    let i = item_of(&m, ID);
    assert_eq!(
        (
            &i["label"],
            &i["repository"],
            &i["not_installable"],
            &i["installed"]["label"]
        ),
        (
            &json!("unlisted"),
            &json!(REPOSITORY),
            &json!("unlisted"),
            &json!("unlisted")
        ),
        "{i}"
    );

    // A new release: installed once it was looked at.
    let v2 = version("1.1.0", |_| {});
    release(&home.shop, &v2);
    let found = home.done("/marketplace/link", link.clone()).await;
    assert_eq!(found["preview"]["installed"], "1.0.0", "{found}");
    assert_eq!(
        code(&home.post("/marketplace/link/install", asked.clone()).await),
        (409, "item_changed")
    );
    asked["version"] = json!("1.1.0");
    asked["sha256"] = found["preview"]["sha256"].clone();
    home.done("/marketplace/link/install", asked.clone()).await;
    assert_eq!(home.runs(&module).await["version"], "1.1.0");

    // The eleventh look in a minute waits.
    let mut answer = home.post("/marketplace/link", link.clone()).await;
    for _ in 0..10 {
        if answer.0 == StatusCode::TOO_MANY_REQUESTS {
            break;
        }
        answer = home.post("/marketplace/link", link.clone()).await;
    }
    assert_eq!(
        (code(&answer), &answer.1["error"]["limit"]),
        ((429, "limit_reached"), &json!("catalogue_reads")),
        "{answer:?}"
    );
}

#[tokio::test]
async fn a_link_of_a_new_owner_a_blocked_one_and_a_listed_one() {
    let home = Home::start().await;
    let link = json!({ "address": "https://github.com/octo-cat/desk-plug/" });
    numbers(&home.shop, NUMBERS.0, NUMBERS.1);
    let v1 = version("1.0.0", |_| {});
    release(&home.shop, &v1);
    let issued = now() - 3000;
    let plain = |blocked: Value, issued: u64| {
        let mut c = catalogue(issued, vec![], json!([]));
        c["blocked"] = blocked;
        c
    };
    // Installed.
    let asked = json!({ "address": link["address"], "version": "1.0.0", "sha256": sha256(&v1.file) });
    let i = home.done("/marketplace/link/install", asked.clone()).await;
    let module = i["installed"]["module"].as_str().unwrap().to_owned();
    home.runs(&module).await;

    // The catalogue blocks its repository: an app in no list stops too, and the link is refused.
    let reason = "It asks people for their passwords.";
    let m = home
        .publish(&plain(
            json!([{ "repository": REPOSITORY, "reason": reason }]),
            issued,
        ))
        .await;
    let i = item_of(&m, ID);
    assert_eq!(
        (&i["blocked"]["reason"], &i["installed"]["stopped"]),
        (&json!(reason), &json!(true)),
        "{i}"
    );
    let m = home.until(&module, |m| m["state"] == "stopped").await;
    assert_eq!(m["app"]["stopped"]["reason"], reason);
    assert_eq!(
        code(&home.post("/marketplace/link", link.clone()).await),
        (409, "withdrawn")
    );
    home.publish(&plain(json!([]), issued + 60)).await;
    home.runs(&module).await;

    // The catalogue lists the app: the link leads to the list.
    let v2 = version("1.1.0", |_| {});
    home.publish(&catalogue(
        issued + 120,
        vec![listed(&home.shop, &[&v2, &v1])],
        json!([]),
    ))
    .await;
    let found = home.done("/marketplace/link", link.clone()).await;
    assert_eq!(
        (
            &found["listed"],
            &found["item"]["label"],
            &found["item"]["installed"]["label"],
            &found["preview"]
        ),
        (
            &json!(true),
            &json!("community"),
            &json!("unlisted"),
            &Value::Null
        ),
        "{found}"
    );
    assert_eq!(
        code(&home.post("/marketplace/link/install", asked.clone()).await),
        (409, "conflict")
    );
    // Its update comes from the list then, under the list's label.
    let (status, i) = home
        .call("POST", &format!("/marketplace/items/{ID}/update"), None)
        .await;
    assert_eq!(
        (status, &i["installed"]["label"]),
        (StatusCode::OK, &json!("community")),
        "{i}"
    );
    assert_eq!(home.runs(&module).await["app"]["label"], "community");

    // GitHub gives the repository's owner another number.
    home.publish(&plain(json!([]), issued + 180)).await;
    numbers(&home.shop, NUMBERS.0, NUMBERS.1 + 1);
    assert_eq!(
        code(&home.post("/marketplace/link", link.clone()).await),
        (409, "owner_changed")
    );
    let m = home.get("/marketplace").await;
    assert_eq!(item_of(&m, ID)["installed"]["new_owner"], true, "{m}");
    assert_eq!(home.module(&module).await["state"], "running");
}

/// The app of another item of the same author.
fn named(name: &str) -> Built {
    let mut app = version("1.0.0", |m| m["id"] = json!(format!("octo-cat.{name}")));
    app.path = format!("/octo-cat/{name}/releases/download/v1.0.0/homesm-app.tar");
    app
}

#[tokio::test]
async fn a_file_that_says_something_else_than_the_list_is_refused() {
    let home = Home::start().await;
    // The list and the release name a smaller app than the file does.
    let mut false_word = version("1.1.0", |m| m["module"]["memory_mib"] = json!(200));
    false_word.manifest["module"]["memory_mib"] = json!(16);
    home.publish(&catalogue(
        now() - 3000,
        vec![listed(&home.shop, &[&false_word])],
        json!([]),
    ))
    .await;
    for path in ["preview", "install"] {
        let path = format!("/marketplace/items/{ID}/{path}");
        let answer = home.post(&path, json!({ "version": "1.1.0" })).await;
        assert_eq!(code(&answer), (422, "item_refused"), "{path}: {answer:?}");
    }
    numbers(&home.shop, NUMBERS.0 + 1, NUMBERS.1);
    release(&home.shop, &false_word);
    home.publish(&catalogue(now() - 2000, vec![], json!([]))).await;
    let link = json!({ "address": "github.com/octo-cat/desk-plug" });
    let answer = home.post("/marketplace/link", link).await;
    assert_eq!(code(&answer), (422, "item_refused"), "{answer:?}");
}

#[tokio::test]
async fn a_block_ends_with_no_update_and_an_id_stays_with_its_owner() {
    let mut home = Home::start().await;
    numbers(&home.shop, NUMBERS.0, NUMBERS.1);
    let v1 = version("1.0.0", |_| {});
    release(&home.shop, &v1);
    let of = |app: &Built, address: &str| json!({ "address": address, "version": app.manifest["version"], "sha256": sha256(&app.file) });
    let old_name = "https://github.com/octo-cat/desk-plug";
    let i = home.done("/marketplace/link/install", of(&v1, old_name)).await;
    let module = i["installed"]["module"].as_str().unwrap().to_owned();
    home.runs(&module).await;

    // The owner takes another name on GitHub: the app keeps its id, and is updated.
    let new_name = "https://github.com/octo-kitten/desk-plug";
    let renamed = |v: &str| {
        let mut app = version(v, |_| {});
        app.path = app.path.replace("octo-cat", "octo-kitten");
        home.shop.put(&app.path, app.file.clone());
        let says = json!({ "format": 1, "kind": "app", "manifest": app.manifest,
            "file": { "sha256": sha256(&app.file), "size": app.file.len() } });
        home.shop.put(
            "/octo-kitten/desk-plug/releases/latest/download/homesm-app.json",
            says.to_string().into_bytes(),
        );
        app
    };
    let v2 = renamed("1.1.0");
    let says = json!({ "id": NUMBERS.0, "full_name": "octo-kitten/desk-plug", "owner": { "id": NUMBERS.1 } });
    home.shop
        .put("/api/repos/octo-kitten/desk-plug", says.to_string().into_bytes());
    let i = home.done("/marketplace/link/install", of(&v2, new_name)).await;
    assert_eq!(
        (&i["id"], &i["installed"]["version"]),
        (&json!(ID), &json!("1.1.0")),
        "{i}"
    );
    home.runs(&module).await;

    // Blocked; then the home has no list at all, and the author another release.
    let mut blocks = catalogue(now() - 3000, vec![], json!([]));
    blocks["blocked"] = json!([{ "id": ID, "reason": "It asks for passwords." }]);
    home.publish(&blocks).await;
    home.until(&module, |m| m["state"] == "stopped").await;
    let v3 = renamed("1.2.0");
    home.shop.put("/catalogue.json", b"gone".to_vec());
    std::fs::remove_dir_all(home.dir.join("marketplace")).unwrap();
    home.start_again().await;
    let answer = home.post("/marketplace/link/install", of(&v3, new_name)).await;
    assert_eq!(code(&answer), (409, "withdrawn"), "{answer:?}");
    let m = home.module(&module).await;
    assert_eq!(
        (&m["state"], &m["version"]),
        (&json!("stopped"), &json!("1.1.0")),
        "{m}"
    );
}

#[tokio::test]
async fn two_apps_of_one_module_id_are_not_installed_together() {
    let home = Home::start().await;
    // Two ids whose SHA-256 begin with the same ten digits.
    let (a, b) = (named("puqh"), named("pja9q"));
    home.publish(&catalogue(
        now() - 3000,
        vec![listed(&home.shop, &[&a]), listed(&home.shop, &[&b])],
        json!([]),
    ))
    .await;
    let i = home
        .done(
            "/marketplace/items/octo-cat.puqh/install",
            json!({ "version": "1.0.0" }),
        )
        .await;
    let module = i["installed"]["module"].as_str().unwrap();
    home.runs(module).await;
    let answer = home
        .post(
            "/marketplace/items/octo-cat.pja9q/install",
            json!({ "version": "1.0.0" }),
        )
        .await;
    assert_eq!(code(&answer), (409, "conflict"), "{answer:?}");
    assert_eq!(home.runs(module).await["app"]["item"], "octo-cat.puqh");
}

#[tokio::test]
async fn an_update_that_is_cut_off_leaves_the_version_of_the_record() {
    let mut home = Home::start().await;
    let v1 = version("1.0.0", |_| {});
    home.publish(&catalogue(
        now() - 3000,
        vec![listed(&home.shop, &[&v1])],
        json!([]),
    ))
    .await;
    let i = home
        .done(
            &format!("/marketplace/items/{ID}/install"),
            json!({ "version": "1.0.0" }),
        )
        .await;
    let module = i["installed"]["module"].as_str().unwrap().to_owned();
    home.runs(&module).await;
    let folder = home.dir.join("modules").join(&module);
    let next = version("1.1.0", |_| {});
    let next = package::open(&next.file).unwrap();
    // Cut off after both moves, before the record; and between the two moves.
    for both in [true, false] {
        homesm_core::host::Host::stop_all(&home.core).await;
        std::fs::rename(folder.join("app"), folder.join("app.old")).unwrap();
        let there = folder.join(if both { "app" } else { "app.new" });
        std::fs::create_dir_all(there.join("bin")).unwrap();
        std::fs::write(there.join("manifest.json"), &next.manifest_text).unwrap();
        for file in &next.files {
            std::fs::write(there.join(&file.path), &file.data).unwrap();
        }
        home.start_again().await;
        let m = home.runs(&module).await;
        assert_eq!(m["version"], "1.0.0", "{m}");
        let kept = std::fs::read(folder.join("app/manifest.json")).unwrap();
        let kept: Value = serde_json::from_slice(&kept).unwrap();
        assert_eq!(kept["version"], "1.0.0");
        assert!(!folder.join("app.old").exists() && !folder.join("app.new").exists());
    }
}

#[tokio::test]
async fn turned_off_in_the_middle_of_an_update_it_stays_off() {
    let home = Home::start().await;
    let versions: Vec<Built> = ["1.0.0", "1.0.1", "1.0.2", "1.0.3"]
        .iter()
        .map(|v| version(v, |_| {}))
        .collect();
    let all: Vec<&Built> = versions.iter().rev().collect();
    home.publish(&catalogue(
        now() - 3000,
        vec![listed(&home.shop, &all)],
        json!([]),
    ))
    .await;
    let install = format!("/marketplace/items/{ID}/install");
    let i = home.done(&install, json!({ "version": "1.0.0" })).await;
    let module = i["installed"]["module"].as_str().unwrap().to_owned();
    home.runs(&module).await;
    let turn = |on: bool| {
        let (home, path) = (&home, format!("/modules/{module}"));
        async move { home.call("PATCH", &path, Some(json!({ "enabled": on }))).await }
    };
    // Off and on again at once: the last word holds, however long the first run takes to end.
    for _ in 0..3 {
        turn(false).await;
        turn(true).await;
    }
    home.runs(&module).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(home.module(&module).await["state"], "running");
    turn(false).await;
    home.until(&module, |m| m["state"] == "stopped").await;
    turn(true).await;
    home.runs(&module).await;

    for (n, v) in ["1.0.1", "1.0.2", "1.0.3"].iter().enumerate() {
        let off = async {
            tokio::time::sleep(Duration::from_millis(60 * (n as u64) * (n as u64 + 1))).await;
            turn(false).await
        };
        let (_, off) = tokio::join!(home.post(&install, json!({ "version": v })), off);
        assert_eq!(off.0, StatusCode::OK, "{off:?}");
        let m = home.until(&module, |m| m["state"] == "stopped").await;
        assert_eq!(m["enabled"], false, "{m}");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(home.module(&module).await["state"], "stopped", "{v}");
        turn(true).await;
        home.runs(&module).await;
    }
}

/// The process of an app.
fn process_of(home: &Home, module: &str) -> Option<String> {
    let mark = home.dir.join("modules").join(module);
    let mark = mark.to_str().unwrap().as_bytes();
    std::fs::read_dir("/proc").unwrap().flatten().find_map(|e| {
        let said = std::fs::read(e.path().join("cmdline")).ok()?;
        let ours = said.windows(mark.len()).any(|w| w == mark);
        ours.then(|| e.file_name().into_string().unwrap())
    })
}

/// Each app is a process of its own: when one ends it is started again, and
/// the others do not notice.
#[tokio::test]
async fn an_app_that_ends_starts_again_and_leaves_the_others_running() {
    let home = Home::start().await;
    let (a, b) = (named("one"), named("two"));
    home.publish(&catalogue(
        now() - 3000,
        vec![listed(&home.shop, &[&a]), listed(&home.shop, &[&b])],
        json!([]),
    ))
    .await;
    let mut modules = Vec::new();
    for name in ["one", "two"] {
        let path = format!("/marketplace/items/octo-cat.{name}/install");
        let i = home.done(&path, json!({ "version": "1.0.0" })).await;
        modules.push(i["installed"]["module"].as_str().unwrap().to_owned());
    }
    let (one, two) = (&modules[0], &modules[1]);
    let other = process_of(&home, two).expect("the other app");
    let pid = process_of(&home, one).expect("an app");
    let killed = std::process::Command::new("kill").args(["-9", &pid]).status();
    assert!(killed.unwrap().success());
    let m = home.until(one, |m| m["state"] != "running").await;
    assert!(m["detail"].as_str().unwrap().contains("starting again"), "{m}");
    home.runs(one).await;
    assert_ne!(process_of(&home, one), Some(pid));
    assert_eq!(home.module(two).await["state"], "running");
    assert_eq!(process_of(&home, two), Some(other));
}
