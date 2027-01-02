//! What the tests of the marketplace share: a server on this machine that
//! stands in for the catalogue's host, the items' host and GitHub, items and
//! catalogues as the marketplace publishes them, and a core to ask.

// Each test program uses a part of it.
#![allow(dead_code)]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use homesm_core::{Config, Core};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

pub fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/marketplace")
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}

pub fn sha256(data: &[u8]) -> String {
    aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, data)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A server on this machine that serves files over HTTPS, as the
/// catalogue's host and the items' host do.
#[derive(Clone)]
pub struct Shop {
    pub url: String,
    files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Shop {
    pub async fn start() -> Shop {
        let dir = fixtures();
        let certs: Vec<CertificateDer<'static>> =
            CertificateDer::pem_file_iter(dir.join("test-only-localhost.pem"))
                .unwrap()
                .map(Result::unwrap)
                .collect();
        let key = PrivateKeyDer::from_pem_file(dir.join("test-only-localhost.key.pem")).unwrap();
        let config = homesm_tls::Link::Outside
            .server()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let shop = Shop {
            url: format!("https://localhost:{}", listener.local_addr().unwrap().port()),
            files: Arc::default(),
            asked: Arc::default(),
        };
        let served = shop.clone();
        tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    return;
                };
                let (acceptor, shop) = (acceptor.clone(), served.clone());
                tokio::spawn(async move {
                    let Ok(mut tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let mut head = Vec::new();
                    let mut chunk = [0u8; 2048];
                    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                        match tls.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => head.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let head = String::from_utf8_lossy(&head).to_string();
                    let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
                    shop.asked.lock().unwrap().push(path.clone());
                    let file = shop.files.lock().unwrap().get(&path).cloned();
                    let mut out = match &file {
                        Some(f) => format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            f.len()
                        )
                        .into_bytes(),
                        None => b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
                    };
                    out.extend(file.unwrap_or_default());
                    let _ = tls.write_all(&out).await;
                    let _ = tls.shutdown().await;
                });
            }
        });
        shop
    }

    pub fn put(&self, path: &str, bytes: Vec<u8>) {
        self.files.lock().unwrap().insert(path.to_owned(), bytes);
    }

    pub fn take(&self, path: &str) {
        self.files.lock().unwrap().remove(path);
    }

    pub fn asked(&self, path: &str) -> usize {
        self.asked.lock().unwrap().iter().filter(|p| *p == path).count()
    }
}

/// A ustar archive of these files.
pub fn tar(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, data) in files {
        let mut h = [0u8; 512];
        h[..name.len()].copy_from_slice(name.as_bytes());
        h[100..107].copy_from_slice(b"0000644");
        h[108..115].copy_from_slice(b"0000000");
        h[116..123].copy_from_slice(b"0000000");
        h[124..135].copy_from_slice(format!("{:011o}", data.len()).as_bytes());
        h[136..147].copy_from_slice(b"00000000000");
        h[156] = b'0';
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        h[148..156].copy_from_slice(b"        ");
        let sum: u32 = h.iter().map(|b| u32::from(*b)).sum();
        h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        out.extend_from_slice(&h);
        out.extend_from_slice(data);
        out.resize(out.len().div_ceil(512) * 512, 0);
    }
    out.extend_from_slice(&[0u8; 1024]);
    out
}

/// One version of an item as the marketplace's build publishes it: its
/// manifest, its file (the archive of the manifest and the files it lists,
/// named `<id>-<version>.tar`), and its entry of the catalogue's version
/// list.
pub struct Built {
    pub manifest: Value,
    pub file: Vec<u8>,
    pub path: String,
}

pub fn built(id: &str, kind: &str, version: &str, files: &[(&str, &[u8])]) -> Built {
    let (publisher, _) = id.split_once('.').unwrap();
    let listed: Vec<Value> = files
        .iter()
        .map(|(path, data)| json!({ "path": path, "sha256": sha256(data) }))
        .collect();
    let manifest = json!({
        "format": 1, "id": id, "name": format!("Item {id}"), "summary": "For a test.",
        "version": version, "item": kind,
        "publisher": { "id": publisher, "name": "Test Publisher" },
        "licence": "Apache-2.0", "homesm": ">=0.1.0", "files": listed,
    });
    // As the marketplace writes it: the manifest with two spaces of indent
    // and a line feed at its end, first in the archive.
    let text = format!("{}\n", serde_json::to_string_pretty(&manifest).unwrap());
    let mut all: Vec<(&str, &[u8])> = vec![("manifest.json", text.as_bytes())];
    all.extend_from_slice(files);
    Built {
        file: tar(&all),
        manifest,
        path: format!("/items/{id}/{version}/{id}-{version}.tar"),
    }
}

impl Built {
    pub fn version(&self, shop: &Shop) -> Value {
        json!({
            "version": self.manifest["version"], "homesm": self.manifest["homesm"],
            "url": format!("{}{}", shop.url, self.path),
            "sha256": sha256(&self.file), "size": self.file.len(),
        })
    }
}

/// An item of the catalogue from its versions, the newest first, each
/// published on the shop. A community item's author is the GitHub account
/// its id begins with.
pub fn item(shop: &Shop, level: &str, versions: &[&Built]) -> Value {
    for v in versions {
        shop.put(&v.path, v.file.clone());
    }
    let login = versions[0].manifest["publisher"]["id"].as_str().unwrap();
    let author = if level == "official" {
        json!({ "name": "HomeSM" })
    } else {
        json!({ "name": login, "login": login, "id": 583_231 })
    };
    json!({
        "level": level,
        "author": author,
        "manifest": versions[0].manifest,
        "versions": versions.iter().map(|v| v.version(shop)).collect::<Vec<_>>(),
    })
}

pub fn catalogue(issued: u64, items: Vec<Value>, withdrawn: Value) -> Value {
    json!({ "kind": "catalogue", "issued": issued, "items": items, "withdrawn": withdrawn })
}

pub async fn ask(
    core: &Arc<Core>,
    cookie: Option<&str>,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value, Option<String>) {
    let app = homesm_core::app(core.clone());
    let peer: SocketAddr = "192.168.1.20:50000".parse().unwrap();
    let mut b = Request::builder()
        .method(method)
        .uri(format!("/api/v1{path}"))
        .header("x-requested-with", "homesm")
        .extension(ConnectInfo(peer));
    if let Some(c) = cookie {
        b = b.header("cookie", c);
    }
    let req = match body {
        Some(j) => b
            .header("content-type", "application/json")
            .body(Body::from(j.to_string())),
        None => b.body(Body::empty()),
    }
    .unwrap();
    let r = tower::ServiceExt::oneshot(app, req).await.unwrap();
    let status = r.status();
    let cookie = r
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .map(str::to_owned);
    let bytes = axum::body::to_bytes(r.into_body(), usize::MAX).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        cookie,
    )
}

pub fn now_ns() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
}

pub fn item_of<'a>(market: &'a Value, id: &str) -> &'a Value {
    market["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == id)
        .unwrap_or_else(|| panic!("no item {id} in {market}"))
}

pub fn code(answer: &(StatusCode, Value)) -> (u16, &str) {
    (
        answer.0.as_u16(),
        answer.1["error"]["code"].as_str().unwrap_or_default(),
    )
}

/// A core on the data folder `dir`, whose modules are processes of the
/// program `exe`.
pub async fn open(dir: &Path, exe: &Path) -> Arc<Core> {
    std::fs::create_dir_all(dir.join("run")).unwrap();
    Core::open(Config {
        data_dir: dir.to_owned(),
        runtime_dir: dir.join("run"),
        listen: "127.0.0.1:0".into(),
        link_listen: None,
        ui_dir: None,
        exe: exe.to_owned(),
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
    .unwrap()
}

/// Sets a new home up with an administrator, and answers their session.
pub async fn first_run(core: &Arc<Core>) -> String {
    let person = json!({
        "home_name": "Test home", "time_zone": "Europe/London",
        "person": { "name": "Amy", "user": "amy", "password": "a long test password" },
    });
    let (status, _, cookie) = ask(core, None, "POST", "/system/setup", Some(person)).await;
    assert_eq!(status, StatusCode::OK, "the first run");
    cookie.expect("a session")
}
