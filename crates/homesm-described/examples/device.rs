//! The device of a real run of HTTPS with a key in a header: the tests' own
//! plug (`src/testdevice.rs`), in a container of its own, for a core in
//! another, both on a Docker network of the run's own.
//!
//! `device --listen 0.0.0.0:8443 --control 0.0.0.0:8080 --key <key> --name <host name>`
//!
//! It answers over HTTPS on `--listen` with a certificate it makes itself
//! for `--name`, wants `--key` in `X-Api-Key`, and is told what to do on
//! `--control`, plain HTTP for the person running it:
//!
//! - `POST /certificate`: make and show another certificate;
//! - `POST /stolen`: show the first certificate without holding its key;
//! - `POST /redirect`, `POST /too-many`, `POST /silent`: answer 302, 429
//!   with `Retry-After: 30`, or nothing at all, from now on;
//! - `POST /normal`: answer as a plug again;
//! - `GET /state`: what it shows and what it was asked, as JSON.
//!
//! With `--mdns-service _example-plug._tcp --mdns-name example-plug-1a2b3c
//! --mdns-txt model=EP1` (TXT entries separated by commas) it answers mDNS
//! questions for that service type on port 5353 of the group, joined on
//! every interface, with its name, its port and the address it has: started
//! on another address of the network (`docker network connect --ip`), it
//! announces that one.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../src/testdevice.rs"]
mod testdevice;

use std::sync::Arc;
use std::sync::atomic::Ordering;

use serde_json::json;
use testdevice::{Device, Identity, Mode};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Mutex;

fn arg(name: &str, default: &str) -> String {
    let args: Vec<String> = std::env::args().collect();
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1).cloned())
        .unwrap_or_else(|| default.to_owned())
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let name = arg("--name", "localhost");
    let names = [name.as_str(), "localhost"];
    let first = Identity::own(&names);
    let device = Device::start(&arg("--listen", "0.0.0.0:8443"), &first, &arg("--key", "key")).await;
    println!("listening on {}, showing {}", device.addr, first.sha256());
    let service = arg("--mdns-service", "");
    let _announcer = if service.is_empty() {
        None
    } else {
        let txt = arg("--mdns-txt", "");
        let txt: Vec<&str> = txt.split(',').filter(|t| !t.is_empty()).collect();
        let name = arg("--mdns-name", "example-plug-1a2b3c");
        let a = testdevice::Announcer::start_on_group(&service, &name, device.addr.port(), &txt).await;
        println!("announcing {name} as {service} on {}", a.addr);
        Some(a)
    };
    let shown = Arc::new(Mutex::new(first.sha256()));
    let first = Arc::new(first);
    let device = Arc::new(device);
    let control = TcpListener::bind(arg("--control", "0.0.0.0:8080")).await.unwrap();
    loop {
        let Ok((mut s, _)) = control.accept().await else {
            continue;
        };
        let mut buf = vec![0u8; 4096];
        let n = s.read(&mut buf).await.unwrap_or(0);
        let head = String::from_utf8_lossy(&buf[..n]).to_string();
        let line: Vec<&str> = head.lines().next().unwrap_or_default().split(' ').collect();
        let (method, path) = (
            line.first().copied().unwrap_or(""),
            line.get(1).copied().unwrap_or(""),
        );
        let said = match (method, path) {
            ("POST", "/certificate") => {
                let next = Identity::own(&names);
                device.show(&next);
                *shown.lock().await = next.sha256();
                format!("showing {}", next.sha256())
            }
            ("POST", "/stolen") => {
                let thief = Identity::own(&names);
                device.show_stolen(&first, &thief);
                *shown.lock().await = first.sha256();
                "showing the first certificate without its key".to_owned()
            }
            ("POST", "/redirect") => {
                device.answer(Mode::Redirect("https://example.com/elsewhere".into()));
                "answering 302".to_owned()
            }
            ("POST", "/too-many") => {
                device.answer(Mode::TooMany(30));
                "answering 429 with Retry-After: 30".to_owned()
            }
            ("POST", "/silent") => {
                device.answer(Mode::Silent);
                "saying nothing".to_owned()
            }
            ("POST", "/normal") => {
                device.answer(Mode::Normal);
                "answering as a plug".to_owned()
            }
            ("GET", "/state") => {
                let seen = device.seen();
                json!({
                    "shows": *shown.lock().await,
                    "mode": format!("{:?}", *device.state.mode.lock().unwrap()),
                    "connections": device.state.connections.load(Ordering::SeqCst),
                    "requests": seen.len(),
                    "with_the_key": seen.iter().filter(|r| r.headers.get("x-api-key") == Some(&device.state.key)).count(),
                    "last": seen.last().map(|r| format!("{} {} host={}", r.method, r.path, r.headers.get("host").cloned().unwrap_or_default())),
                    "on": device.state.on.load(Ordering::SeqCst),
                })
                .to_string()
            }
            _ => "unknown".to_owned(),
        };
        println!("{method} {path}: {said}");
        let out = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{said}",
            said.len()
        );
        let _ = s.write_all(out.as_bytes()).await;
    }
}
