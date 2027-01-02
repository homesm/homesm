//! The clock of a demo that is made from a story (demo/maker.rs): the whole
//! program lives in the home's past while it is told, and at the machine's
//! time afterwards, also when it could not be told. Its own test binary with
//! one test, because a process has one clock.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use homesm_base::time::{DAY, machine_ms, now_ms, parse_rfc3339, past};
use homesm_core::Config;
use serde_json::{Value as Json, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// A story of one list, whose second moment is `last`.
fn story(folder: &Path, last: Json) {
    std::fs::create_dir_all(folder).unwrap();
    let doc = json!({
        "format": 2,
        "first_run": { "home_name": "Ours", "person": { "name": "Amy", "user": "amy" }, "time_zone": "Europe/London" },
        "visitors": [{ "person": "amy" }],
        "include": ["days.json"]
    });
    let days = json!([
        { "at": "-40d 18:00", "do": [{ "method": "POST", "path": "/lists", "body": { "name": "Shopping" }, "keep": "shop" }] },
        { "at": "-3d 18:00", "do": [last] }
    ]);
    std::fs::write(folder.join("days.json"), days.to_string()).unwrap();
    std::fs::write(folder.join("story.json"), doc.to_string()).unwrap();
}

fn config(dir: &Path, port: u16) -> Config {
    std::fs::create_dir_all(dir).unwrap();
    Config {
        data_dir: dir.to_path_buf(),
        runtime_dir: dir.join("run"),
        listen: format!("127.0.0.1:{port}"),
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

/// A path's answer once the home is made.
async fn get(port: u16, path: &str) -> Json {
    for _ in 0..600 {
        if let Ok(mut s) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await {
            let ask = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
            s.write_all(ask.as_bytes()).await.unwrap();
            let mut said = String::new();
            let _ = s.read_to_string(&mut said).await;
            if said.starts_with("HTTP/1.1 200") {
                return serde_json::from_str(said.split_once("\r\n\r\n").unwrap().1).unwrap();
            }
            assert!(said.is_empty() || said.starts_with("HTTP/1.1 503"), "{said}");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the home was not made")
}

/// A demo that tells this story, without its door.
fn told(story: PathBuf) -> homesm_core::DemoOptions {
    homesm_core::DemoOptions {
        story: Some(story),
        door: homesm_core::demo::door::Opens::Always,
        sites: Vec::new(),
        newest: None,
        map: None,
    }
}

#[tokio::test(flavor = "current_thread")]
async fn the_clock_is_the_machines_again() {
    let dir = std::env::temp_dir().join(format!("homesm-demo-clock-{}", homesm_base::ids::random(8)));

    // A story that is refused on the way.
    let wrong = dir.join("wrong");
    story(
        &wrong,
        json!({ "method": "POST", "path": "/lists/{shop}/items", "body": { "words": "Milk" } }),
    );
    let said = homesm_core::run_demo(config(&dir.join("a"), 0), told(wrong))
        .await
        .unwrap_err();
    assert!(said.contains("moment 2"), "{said}");
    assert_eq!(past(), 0, "after a story that could not be told");
    // One that is not even read.
    let none = homesm_core::run_demo(config(&dir.join("b"), 0), told(dir.join("nothing"))).await;
    assert!(none.is_err());
    assert_eq!(past(), 0, "after a story that is not there");

    // One that is told.
    let good = dir.join("good");
    story(
        &good,
        json!({ "method": "POST", "path": "/lists/{shop}/items", "body": { "text": "Milk" } }),
    );
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let home = tokio::spawn(homesm_core::run_demo(config(&dir.join("c"), port), told(good)));
    let lists = get(port, "/api/v1/lists").await;
    assert_eq!(past(), 0, "once the home is made");
    assert!((machine_ms() - now_ms()).abs() < 1_000);
    let list = get(
        port,
        &format!("/api/v1/lists/{}", lists[0]["id"].as_str().unwrap()),
    )
    .await;
    let added = parse_rfc3339(list["items"][0]["added"].as_str().unwrap()).unwrap();
    let days = (now_ms() - added) / DAY;
    assert!((2..=3).contains(&days), "{days} days ago");
    home.abort();
    let _ = std::fs::remove_dir_all(&dir);
}
