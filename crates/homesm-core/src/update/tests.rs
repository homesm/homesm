//! The update's tests: a local HTTPS server (a test-only certificate, trusted as `--extra-roots`
//! makes an authority trusted), the channel files it serves, and the record in the data folder
//! as the program the machine starts reads it.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::StatusCode;
use homesm_lists::ChannelName;
use serde_json::{Value as Json, json};
use sha2::{Digest, Sha512};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::state::{self, Last, Me, PROGRAM, Release, Stored};
use super::{InstalledAs, Options};
use crate::api::tests::{As, Home, call, home, person, session};
use crate::core::{Core, lock};
use crate::looks::{For, Looks};
use crate::model::Rights;

const CA: &str = include_str!("testdata/test-only-ca.pem");
const SERVER: &str = include_str!("testdata/test-only-server.pem");
const SERVER_KEY: &str = include_str!("testdata/test-only-server.key.pem");

/// What the test server answers for a path.
#[derive(Clone)]
enum Reply {
    /// The bytes, with their length announced.
    Bytes(Vec<u8>),
    /// The bytes with no length announced: the connection's end ends them.
    Unannounced(Vec<u8>),
    /// The bytes as GitHub answers a file of a branch: named as plain text, and packed.
    Plain(Vec<u8>),
    /// Sent on to another address.
    Redirect(String),
}

/// A local HTTPS server: one answer per connection, as the core asks.
struct Server {
    port: u16,
    replies: Arc<Mutex<HashMap<String, Reply>>>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Server {
    async fn start() -> Server {
        use rustls::pki_types::pem::PemObject;
        use rustls::pki_types::{CertificateDer, PrivateKeyDer};
        let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(SERVER.as_bytes())
            .collect::<Result<_, _>>()
            .unwrap();
        let key = PrivateKeyDer::from_pem_slice(SERVER_KEY.as_bytes()).unwrap();
        let config = homesm_tls::Link::Outside
            .server()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let replies: Arc<Mutex<HashMap<String, Reply>>> = Arc::default();
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let (r2, a2) = (replies.clone(), asked.clone());
        tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    return;
                };
                let (acceptor, replies, asked) = (acceptor.clone(), r2.clone(), a2.clone());
                tokio::spawn(async move {
                    let Ok(mut tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let mut head = Vec::new();
                    let mut piece = [0u8; 1024];
                    while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < 8192 {
                        match tls.read(&mut piece).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => head.extend_from_slice(&piece[..n]),
                        }
                    }
                    let head = String::from_utf8_lossy(&head).into_owned();
                    let path = head.split_whitespace().nth(1).unwrap_or("/").to_owned();
                    asked.lock().unwrap().push(path.clone());
                    let reply = replies.lock().unwrap().get(&path).cloned();
                    let answer = match reply {
                        Some(Reply::Bytes(b)) => {
                            let mut a =
                                format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", b.len())
                                    .into_bytes();
                            a.extend_from_slice(&b);
                            a
                        }
                        Some(Reply::Unannounced(b)) => {
                            let mut a = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_vec();
                            a.extend_from_slice(&b);
                            a
                        }
                        Some(Reply::Plain(b)) => {
                            let b = gzip(&b);
                            let mut a = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nX-Content-Type-Options: nosniff\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                b.len()
                            )
                            .into_bytes();
                            a.extend_from_slice(&b);
                            a
                        }
                        Some(Reply::Redirect(to)) => format!(
                            "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        )
                        .into_bytes(),
                        None => b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
                    };
                    let _ = tls.write_all(&answer).await;
                    let _ = tls.shutdown().await;
                });
            }
        });
        Server { port, replies, asked }
    }

    fn address(&self) -> String {
        format!("https://127.0.0.1:{}", self.port)
    }

    fn put(&self, path: &str, reply: Reply) {
        self.replies.lock().unwrap().insert(path.to_owned(), reply);
    }

    fn asked(&self, path: &str) -> usize {
        self.asked.lock().unwrap().iter().filter(|p| *p == path).count()
    }
}

/// The channel file of a document: the document itself.
fn file_of(document: &Json) -> Vec<u8> {
    document.to_string().into_bytes()
}

fn now_s() -> u64 {
    (homesm_base::time::now_ms() / 1000) as u64
}

/// A channel document that offers `version`, built from `build`, made `made`, with the file
/// for this machine at `url`.
fn channel(channel: &str, version: &str, build: &str, made: u64, url: &str, file: &[u8]) -> Json {
    let now = now_s();
    let made = made.min(now);
    json!({
        "kind": "channel", "channel": channel, "version": version, "build": build,
        "made": made, "released": made, "issued": now,
        "notes": format!("https://brand.example/releases/{version}"),
        "files": [{
            "platform": crate::api::target(), "url": url,
            "sha512": Sha512::digest(file).iter().map(|b| format!("{b:02x}")).collect::<String>(),
            "size": file.len(),
        }],
    })
}

/// One ustar entry.
fn tar_entry(name: &str, kind: u8, mode: u32, data: &[u8]) -> Vec<u8> {
    let mut h = [0u8; 512];
    h[..name.len()].copy_from_slice(name.as_bytes());
    h[100..108].copy_from_slice(format!("{mode:07o}\0").as_bytes());
    h[108..116].copy_from_slice(b"0000000\0");
    h[116..124].copy_from_slice(b"0000000\0");
    h[124..136].copy_from_slice(format!("{:011o}\0", data.len()).as_bytes());
    h[136..148].copy_from_slice(b"00000000000\0");
    h[148..156].copy_from_slice(b"        ");
    h[156] = kind;
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    let sum: u32 = h.iter().map(|b| u32::from(*b)).sum();
    h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    let mut out = h.to_vec();
    out.extend_from_slice(data);
    out.resize(out.len().div_ceil(512) * 512, 0);
    out
}

/// A gzip file around bytes.
fn gzip(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3];
    out.extend_from_slice(&miniz_oxide::deflate::compress_to_vec(data, 6));
    out.extend_from_slice(&homesm_modkit::https::crc32(data).to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out
}

/// A release's archive as `packaging/dist.sh` makes it: a folder with the program, which
/// says `says` when asked for its version, the marker and the web UI.
fn archive(says: &str) -> Vec<u8> {
    let top = "homesm-9.9.9-linux-x86_64";
    let program = format!("#!/bin/sh\necho \"{says}\"\n");
    let mut tar = Vec::new();
    tar.extend(tar_entry(&format!("{top}/"), b'5', 0o755, b""));
    tar.extend(tar_entry(
        &format!("{top}/{PROGRAM}"),
        b'0',
        0o755,
        program.as_bytes(),
    ));
    tar.extend(tar_entry(
        &format!("{top}/installed-as"),
        b'0',
        0o644,
        b"archive\n",
    ));
    tar.extend(tar_entry(&format!("{top}/ui/"), b'5', 0o755, b""));
    tar.extend(tar_entry(
        &format!("{top}/ui/index.html"),
        b'0',
        0o644,
        b"<!doctype html><title>new</title>",
    ));
    // A name longer than 100 bytes, as GNU tar writes it: an entry of its own first.
    let long = format!("{top}/ui/assets/{}.js", "a".repeat(120));
    let mut name = long.clone().into_bytes();
    name.push(0);
    tar.extend(tar_entry("././@LongLink", b'L', 0o644, &name));
    tar.extend(tar_entry(&long[..100], b'0', 0o644, b"console.log(1)"));
    tar.extend([0u8; 1024]);
    gzip(&tar)
}

/// A home whose core reads its channel files from the test server, with an administrator's
/// session. The server is another address than HomeSM's own, so files below it are taken too.
async fn updating(server: &Server, installed_as: InstalledAs) -> (Home, String) {
    use rustls::pki_types::CertificateDer;
    use rustls::pki_types::pem::PemObject;
    let h = home().await;
    let admin = person(&h.core, "amy", Rights::administrator()).await;
    let cookie = session(&h.core, &admin);
    let ca = CertificateDer::from_pem_slice(CA.as_bytes()).unwrap();
    *lock(&h.core.update.options) = Options {
        updates: server.address(),
        extra_roots: vec![ca.as_ref().to_vec()],
        installed_as,
        launched: None,
    };
    (h, cookie)
}

async fn get(core: &Arc<Core>, cookie: &str) -> Json {
    let a = call(core, As::Cookie(cookie), None, "GET", "/system/update", None, &[]).await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.text);
    a.json
}

/// Looks now, whenever the last look was.
async fn look_again(core: &Arc<Core>, cookie: &str) -> Json {
    lock(&core.update.status).seen = [None, None, None];
    let a = call(
        core,
        As::Cookie(cookie),
        None,
        "POST",
        "/system/update/check",
        None,
        &[],
    )
    .await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.text);
    a.json
}

/// Waits until the install has ended (at most 30 s), and answers the update.
async fn installed(core: &Arc<Core>, cookie: &str) -> Json {
    for _ in 0..600 {
        let u = get(core, cookie).await;
        if u.get("install").is_none() || u["install"]["state"] == "restarting" {
            return u;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the install did not end");
}

const NEWER: &str = "9.9.9";
const BUILD: &str = "abcdef0123456";

#[tokio::test]
async fn a_newer_release_is_offered_and_an_older_one_is_not() {
    let server = Server::start().await;
    let (h, cookie) = updating(&server, InstalledAs::Archive).await;
    let file = archive("homesm 9.9.9");
    let url = format!("{}/releases/homesm.tar.gz", server.address());

    // Before any look: what is installed and how, the settings as they start, nothing offered.
    let u = get(&h.core, &cookie).await;
    assert_eq!(u["installed"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(u["installed_as"], "archive");
    assert_eq!(u["installs_itself"], true);
    assert_eq!(u["channel"], "stable");
    assert!(u.get("available").is_none() && u.get("checked").is_none() && u.get("problem").is_none());
    assert!(u["next_check"].is_string());

    // A higher version: offered, with the notes' address, the text of what is new, the size of
    // this machine's file and about how long it takes. The list comes as GitHub sends it: as
    // plain text, packed.
    let mut document = channel("stable", NEWER, BUILD, now_s(), &url, &file);
    document["changes"] = json!("- Lists open faster.\n- The calendar shows a week.");
    server.put("/stable.json", Reply::Plain(file_of(&document)));
    let u = look_again(&h.core, &cookie).await;
    assert_eq!(u["available"]["version"], NEWER);
    assert_eq!(u["available"]["build"], BUILD);
    assert_eq!(u["available"]["notes"], "https://brand.example/releases/9.9.9");
    assert_eq!(
        u["available"]["changes"],
        "- Lists open faster.\n- The calendar shows a week."
    );
    assert_eq!(u["available"]["bytes"], file.len());
    assert_eq!(u["available"]["minutes"], 1);
    assert!(u["available"].get("download").is_none(), "{u}");
    assert!(u.get("problem").is_none() && u["checked"].is_string());
    assert_eq!(server.asked("/stable.json"), 1);
    // Nothing of the release was fetched: an administrator has not confirmed.
    assert_eq!(server.asked("/releases/homesm.tar.gz"), 0);

    // A second look within a minute fetches nothing and answers the same.
    let a = call(
        &h.core,
        As::Cookie(&cookie),
        None,
        "POST",
        "/system/update/check",
        None,
        &[],
    )
    .await;
    assert_eq!(a.json["available"]["version"], NEWER);
    assert_eq!(server.asked("/stable.json"), 1);

    // While a look or an install is in progress, a look that is asked for answers at once
    // with the update as it is, and fetches nothing.
    {
        let _held = h.core.update.working.lock().await;
        let u = tokio::time::timeout(Duration::from_secs(5), look_again(&h.core, &cookie))
            .await
            .expect("an answer at once");
        assert_eq!(u["available"]["version"], NEWER);
        assert_eq!(server.asked("/stable.json"), 1);
    }

    // The accepted file is kept as it came and read again at a start, with every check.
    let kept = state::folder(&h.dir).join(super::KEPT);
    let as_it_came = std::fs::read(&kept).unwrap();
    assert_eq!(
        serde_json::from_slice::<Json>(&as_it_came).unwrap()["version"],
        NEWER
    );
    lock(&h.core.update.status).offered = None;
    super::reopen(&h.core);
    assert_eq!(get(&h.core, &cookie).await["available"]["version"], NEWER);
    // One that names a file from anywhere else is not taken from the disk either: nothing is
    // offered, and it goes.
    let elsewhere = String::from_utf8(as_it_came.clone()).unwrap().replace(
        &server.address(),
        "https://github.com/homesm-x/homesm/releases/download",
    );
    std::fs::write(&kept, elsewhere).unwrap();
    lock(&h.core.update.status).offered = None;
    super::reopen(&h.core);
    assert!(get(&h.core, &cookie).await.get("available").is_none());
    assert!(!kept.exists());
    std::fs::write(&kept, &as_it_came).unwrap();

    // The next look is a day after this one, also for a core that starts again.
    let ms = |v: &Json| homesm_base::time::parse_rfc3339(v.as_str().unwrap()).unwrap();
    assert_eq!(ms(&u["next_check"]), ms(&u["checked"]) + homesm_base::time::DAY);
    let kept: Vec<(String, String)> = h
        .core
        .db
        .call(|dbs| {
            let mut st = dbs
                .home
                .prepare("SELECT key, value FROM meta")
                .map_err(|e| e.to_string())?;
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .and_then(Iterator::collect)
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    let again = Looks::read(|key| kept.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()));
    assert_eq!(again.last(For::Updates), Some(ms(&u["checked"])));
    assert_eq!(again.last(For::Catalogue), None);

    // The same version from another commit, made before this program was built: older.
    let mine = env!("CARGO_PKG_VERSION");
    server.put(
        "/stable.json",
        Reply::Bytes(file_of(&channel(
            "stable",
            mine,
            BUILD,
            super::built() - 10,
            &url,
            &file,
        ))),
    );
    let u = look_again(&h.core, &cookie).await;
    assert!(u.get("available").is_none() && u.get("problem").is_none(), "{u}");
    // And made after it: the newer build of one version.
    server.put(
        "/stable.json",
        Reply::Bytes(file_of(&channel(
            "stable",
            mine,
            BUILD,
            super::built() + 10,
            &url,
            &file,
        ))),
    );
    // (`channel` holds `made` at now, which is later than the build.)
    let u = look_again(&h.core, &cookie).await;
    assert_eq!(u["available"]["build"], BUILD, "{u}");
    // A lower version is never offered: a home does not go back.
    server.put(
        "/stable.json",
        Reply::Bytes(file_of(&channel("stable", "0.0.1", BUILD, now_s(), &url, &file))),
    );
    let u = look_again(&h.core, &cookie).await;
    assert!(u.get("available").is_none() && u.get("problem").is_none(), "{u}");

    // A release with no file for this machine is told, and cannot be installed here.
    let mut other = channel("stable", NEWER, BUILD, now_s(), &url, &file);
    other["files"][0]["platform"] = json!("made_up-machine");
    server.put("/stable.json", Reply::Bytes(file_of(&other)));
    let u = look_again(&h.core, &cookie).await;
    assert_eq!(u["available"]["version"], NEWER);
    assert!(u["available"].get("bytes").is_none() && u["available"].get("minutes").is_none());
    let a = call(
        &h.core,
        As::Cookie(&cookie),
        None,
        "POST",
        "/system/update/install",
        Some(json!({ "version": NEWER, "build": BUILD })),
        &[],
    )
    .await;
    assert_eq!(
        (a.status, a.code()),
        (StatusCode::CONFLICT, "conflict"),
        "{}",
        a.text
    );
}

#[tokio::test]
async fn a_file_that_is_refused_says_why() {
    let server = Server::start().await;
    let (h, cookie) = updating(&server, InstalledAs::Unknown).await;
    let url = format!("{}/releases/homesm.tar.gz", server.address());
    let good = channel("stable", NEWER, BUILD, now_s(), &url, b"file");

    // No file at the address: out of reach, and nothing is offered.
    let u = look_again(&h.core, &cookie).await;
    assert_eq!(u["problem"]["code"], "unreachable", "{u}");
    assert!(u["problem"].get("word").is_none() && u.get("available").is_none());
    assert_eq!(u["installs_itself"], false);

    // Another kind of file: a catalogue is never taken for a channel document.
    let catalogue = json!({ "kind": "catalogue", "issued": now_s(), "items": [], "withdrawn": [] });
    server.put("/stable.json", Reply::Bytes(file_of(&catalogue)));
    let u = look_again(&h.core, &cookie).await;
    assert_eq!(
        (&u["problem"]["code"], &u["problem"]["word"]),
        (&json!("refused"), &json!("kind")),
        "{u}"
    );
    assert!(u.get("available").is_none());

    // Another channel's document, served at this channel's address.
    server.put(
        "/stable.json",
        Reply::Bytes(file_of(&channel("beta", NEWER, BUILD, now_s(), &url, b"file"))),
    );
    let u = look_again(&h.core, &cookie).await;
    assert_eq!(u["problem"]["word"], "channel", "{u}");
    assert!(u.get("available").is_none());

    // A release from anywhere but HomeSM's repository and the address the channel files come
    // from: another repository, an account with a similar name, another host with the right
    // path, a step up, no encryption. Nothing of the document is used.
    for elsewhere in [
        "https://github.com/homesm/another/releases/download/v9.9.9/homesm.tar.gz".to_owned(),
        "https://github.com/homesm-x/homesm/releases/download/v9.9.9/homesm.tar.gz".to_owned(),
        "https://downloads.example.org/homesm/homesm/releases/download/v9.9.9/homesm.tar.gz".to_owned(),
        "https://github.com@downloads.example.org/homesm/homesm/releases/download/x".to_owned(),
        "https://github.com/homesm/homesm/releases/download/../../../../x/y/homesm.tar.gz".to_owned(),
        format!("https://127.0.0.1:{}0/homesm.tar.gz", server.port),
        format!("{}/../homesm.tar.gz", server.address()),
    ] {
        let mut other = good.clone();
        other["files"][0]["url"] = json!(elsewhere);
        server.put("/stable.json", Reply::Bytes(file_of(&other)));
        let u = look_again(&h.core, &cookie).await;
        assert_eq!(
            (&u["problem"]["code"], &u["problem"]["word"]),
            (&json!("refused"), &json!("address")),
            "{elsewhere}: {u}"
        );
        assert!(u["problem"]["message"].as_str().unwrap().contains(&elsewhere));
        assert!(u.get("available").is_none());
    }
    let mut plain = good.clone();
    plain["files"][0]["url"] =
        json!("http://github.com/homesm/homesm/releases/download/v9.9.9/homesm.tar.gz");
    server.put("/stable.json", Reply::Bytes(file_of(&plain)));
    assert_eq!(look_again(&h.core, &cookie).await["problem"]["word"], "document");
    // HomeSM's own releases are taken as well as the server's.
    let mut ours = good.clone();
    ours["files"][0]["url"] =
        json!("https://github.com/homesm/homesm/releases/download/v9.9.9/homesm.tar.gz");
    server.put("/stable.json", Reply::Bytes(file_of(&ours)));
    let u = look_again(&h.core, &cookie).await;
    assert_eq!(u["available"]["version"], NEWER, "{u}");

    // Not JSON at all, and one longer than a channel file may be.
    server.put("/stable.json", Reply::Bytes(b"<html>not found</html>".to_vec()));
    assert_eq!(look_again(&h.core, &cookie).await["problem"]["word"], "malformed");
    server.put(
        "/stable.json",
        Reply::Bytes(vec![b' '; homesm_lists::CHANNEL_MAX_BYTES + 1]),
    );
    assert_eq!(look_again(&h.core, &cookie).await["problem"]["word"], "too_large");

    // The good file: the problem goes. A program that came with no package is told of the
    // version, and installs nothing itself.
    server.put("/stable.json", Reply::Bytes(file_of(&good)));
    let u = look_again(&h.core, &cookie).await;
    assert!(u.get("problem").is_none());
    assert_eq!(u["available"]["version"], NEWER);
    let a = call(
        &h.core,
        As::Cookie(&cookie),
        None,
        "POST",
        "/system/update/install",
        Some(json!({ "version": NEWER, "build": BUILD })),
        &[],
    )
    .await;
    assert_eq!(
        (a.status, a.code()),
        (StatusCode::CONFLICT, "conflict"),
        "{}",
        a.text
    );
    // The file went out of reach: what was offered stays, with the reason.
    server.replies.lock().unwrap().clear();
    let u = look_again(&h.core, &cookie).await;
    assert_eq!(u["problem"]["code"], "unreachable");
    assert_eq!(u["available"]["version"], NEWER);
}

#[tokio::test]
async fn a_home_started_with_no_address_never_looks() {
    let server = Server::start().await;
    let (h, cookie) = updating(&server, InstalledAs::Archive).await;
    server.put("/stable.json", Reply::Bytes(b"{}".to_vec()));
    // `--updates ""`; what a core opened without the program's options has too.
    lock(&h.core.update.options).updates = super::address(Some(String::new())).unwrap();
    let u = look_again(&h.core, &cookie).await;
    assert_eq!(u["problem"]["code"], "off", "{u}");
    assert!(u.get("next_check").is_none() && u.get("checked").is_none());
    assert_eq!(server.asked("/stable.json"), 0);
    assert_eq!(Options::default().updates, "");
}

/// The address the channel files are read from, as `--updates` names it, and where a release's
/// file may lie with it.
#[test]
fn a_home_takes_files_from_homesm_s_one_repository() {
    let with = |given: Option<&str>| Options {
        updates: super::address(given.map(str::to_owned)).unwrap(),
        ..Options::default()
    };
    let ours = "https://github.com/homesm/homesm/releases/download/";
    // HomeSM's own address, named or not: from the repository alone, not from the address.
    for given in [
        None,
        Some("https://raw.githubusercontent.com/homesm/homesm/updates"),
        Some(" https://raw.githubusercontent.com/homesm/homesm/updates/ "),
    ] {
        assert_eq!(super::release_files(&with(given)), [ours], "{given:?}");
    }
    // Another address: files below it as well.
    assert_eq!(
        super::release_files(&with(Some("https://updates.example.org/homesm/"))),
        [ours, "https://updates.example.org/homesm/"]
    );
    assert_eq!(super::release_files(&with(Some(""))), [ours]);

    // The contract's own example is read by a home with either address. With a file at the
    // address of the channel files, only the one with that address reads it.
    let example = include_str!("../../../../contracts/examples/updates/dev.channel.json");
    let read = |given: Option<&str>, file: &str| {
        super::read_file(&with(given), file.as_bytes(), ChannelName::Dev)
            .map(|c| c.version.to_string())
            .map_err(|e| e.code())
    };
    let another = Some("https://updates.example.org");
    assert_eq!(read(None, example), Ok("0.1.0".into()));
    assert_eq!(read(another, example), Ok("0.1.0".into()));
    let from = |place: &str| example.replacen(ours, place, 1);
    assert_eq!(
        read(
            None,
            &from("https://raw.githubusercontent.com/homesm/homesm/updates/")
        ),
        Err("address")
    );
    assert_eq!(read(None, &from("https://updates.example.org/")), Err("address"));
    assert_eq!(
        read(another, &from("https://updates.example.org/")),
        Ok("0.1.0".into())
    );
    assert_eq!(
        read(another, &from("https://updates.example.org.example.net/")),
        Err("address")
    );

    // Only over HTTPS; the program does not start with an address it cannot use.
    for given in [
        "http://updates.example.org",
        "updates.example.org",
        "off",
        "ftp://updates.example.org",
        "https://",
        "https://updates.example.org/?a=b",
    ] {
        assert!(super::address(Some(given.into())).is_err(), "{given}");
    }
}

#[tokio::test]
async fn only_an_administrator_sees_and_runs_the_update() {
    let server = Server::start().await;
    let (h, cookie) = updating(&server, InstalledAs::Archive).await;
    let mut rights = Rights::administrator();
    rights.home = crate::model::Right::Configure;
    let other = person(&h.core, "ben", rights).await;
    let theirs = session(&h.core, &other);
    for (method, path, body) in [
        ("GET", "/system/update", None),
        ("POST", "/system/update/check", None),
        ("PATCH", "/system/update", Some(json!({ "channel": "beta" }))),
        (
            "POST",
            "/system/update/install",
            Some(json!({ "version": NEWER, "build": BUILD })),
        ),
    ] {
        let a = call(
            &h.core,
            As::Cookie(&theirs),
            None,
            method,
            path,
            body.clone(),
            &[],
        )
        .await;
        assert_eq!(
            (a.status, a.code()),
            (StatusCode::FORBIDDEN, "forbidden"),
            "{method} {path}"
        );
        let a = call(&h.core, As::Nobody, None, method, path, body, &[]).await;
        assert_eq!(a.status, StatusCode::UNAUTHORIZED, "{method} {path}");
    }
    assert_eq!(server.asked("/stable.json"), 0);

    // The channel: kept with the installation's settings, and a new one is read at once.
    let a = call(
        &h.core,
        As::Cookie(&cookie),
        None,
        "PATCH",
        "/system/update",
        Some(json!({})),
        &[],
    )
    .await;
    assert_eq!(a.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", a.text);
    let a = call(
        &h.core,
        As::Cookie(&cookie),
        None,
        "PATCH",
        "/system/update",
        Some(json!({ "channel": "nightly" })),
        &[],
    )
    .await;
    assert_eq!(a.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", a.text);
    let a = call(
        &h.core,
        As::Cookie(&cookie),
        None,
        "PATCH",
        "/system/update",
        Some(json!({ "channel": "beta" })),
        &[],
    )
    .await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.text);
    assert_eq!(a.json["channel"], "beta");
    for _ in 0..200 {
        if server.asked("/beta.json") > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(server.asked("/beta.json"), 1);
    // It is read again when a core starts.
    lock(&h.core.update.status).channel = ChannelName::Stable;
    super::load_settings(&h.core).await;
    assert_eq!(get(&h.core, &cookie).await["channel"], "beta");
}

#[tokio::test]
async fn with_the_look_by_itself_turned_off_homesm_looks_only_when_it_is_asked() {
    let server = Server::start().await;
    let (h, cookie) = updating(&server, InstalledAs::Archive).await;
    let url = format!("{}/releases/homesm.tar.gz", server.address());
    let document = channel("stable", NEWER, BUILD, now_s(), &url, b"file");
    server.put("/stable.json", Reply::Bytes(file_of(&document)));
    let set = async |body: Json| {
        let a = call(
            &h.core,
            As::Cookie(&cookie),
            None,
            "PATCH",
            "/system/update",
            Some(body),
            &[],
        )
        .await;
        assert_eq!(a.status, StatusCode::OK, "{}", a.text);
        a.json
    };
    let on = get(&h.core, &cookie).await;
    assert_eq!(on["automatic"], true, "{on}");
    assert!(on["next_check"].is_string());

    let off = set(json!({ "automatic": false })).await;
    assert_eq!(
        (&off["automatic"], &off["channel"]),
        (&json!(false), &json!("stable"))
    );
    assert!(off.get("next_check").is_none(), "{off}");
    assert_eq!(server.asked("/stable.json"), 0);
    // It stays so for the next start.
    h.core.update.automatic.send_replace(true);
    super::load_settings(&h.core).await;
    assert_eq!(get(&h.core, &cookie).await["automatic"], false);
    // An administrator who asks is answered, and the offer stands as any other.
    let u = look_again(&h.core, &cookie).await;
    assert_eq!(u["available"]["version"], NEWER, "{u}");
    assert!(u.get("next_check").is_none(), "{u}");
    assert_eq!(server.asked("/stable.json"), 1);

    // On again: the next look is a day after that one.
    let on = set(json!({ "automatic": true })).await;
    assert_eq!(on["automatic"], true);
    let ms = |v: &Json| homesm_base::time::parse_rfc3339(v.as_str().unwrap()).unwrap();
    assert_eq!(ms(&on["next_check"]), ms(&u["checked"]) + homesm_base::time::DAY);
    assert_eq!(server.asked("/stable.json"), 1);
    super::load_settings(&h.core).await;
    assert_eq!(get(&h.core, &cookie).await["automatic"], true);
}

/// Serves a release and its channel file, and confirms its install.
async fn confirm(server: &Server, h: &Home, cookie: &str, document: &Json) -> Json {
    server.put("/stable.json", Reply::Bytes(file_of(document)));
    let u = look_again(&h.core, cookie).await;
    assert_eq!(u["available"]["version"], NEWER, "{u}");
    let a = call(
        &h.core,
        As::Cookie(cookie),
        None,
        "POST",
        "/system/update/install",
        Some(json!({ "version": NEWER, "build": BUILD })),
        &[],
    )
    .await;
    assert_eq!(a.status, StatusCode::ACCEPTED, "{}", a.text);
    assert_eq!(a.json["install"]["state"], "downloading");
    installed(&h.core, cookie).await
}

#[cfg(unix)]
#[tokio::test]
async fn a_release_whose_file_is_not_the_stated_one_is_not_installed() {
    let server = Server::start().await;
    let (h, cookie) = updating(&server, InstalledAs::Archive).await;
    let file = archive("homesm 9.9.9");
    let url = format!("{}/releases/homesm.tar.gz", server.address());
    let document = channel("stable", NEWER, BUILD, now_s(), &url, &file);
    let versions = state::versions(&h.dir);
    let nothing_left = |h: &Home| {
        assert!(!versions.join(state::dir_name(NEWER, BUILD)).exists());
        assert!(!state::folder(&h.dir).join("download.part").exists());
        assert!(
            state::read(&h.dir).unwrap().installed.is_none()
                && !h.core.restart.load(std::sync::atomic::Ordering::Relaxed)
        );
    };

    // The version asked for is not the one on offer.
    server.put("/stable.json", Reply::Bytes(file_of(&document)));
    look_again(&h.core, &cookie).await;
    let a = call(
        &h.core,
        As::Cookie(&cookie),
        None,
        "POST",
        "/system/update/install",
        Some(json!({ "version": NEWER, "build": "0000000" })),
        &[],
    )
    .await;
    assert_eq!(
        (a.status, a.code()),
        (StatusCode::CONFLICT, "conflict"),
        "{}",
        a.text
    );

    // A wrong checksum: other bytes of the same length.
    let mut other = file.clone();
    let last = other.len() - 1;
    other[last] ^= 0xff;
    server.put("/releases/homesm.tar.gz", Reply::Bytes(other));
    let u = confirm(&server, &h, &cookie, &document).await;
    assert_eq!(
        (&u["last"]["outcome"], &u["last"]["reason"]),
        (&json!("failed"), &json!("checksum")),
        "{u}"
    );
    assert_eq!(u["last"]["version"], NEWER);
    nothing_left(&h);

    // Larger than stated, announced: nothing of it is read.
    let mut longer = file.clone();
    longer.extend_from_slice(&[0u8; 4096]);
    server.put("/releases/homesm.tar.gz", Reply::Bytes(longer.clone()));
    let u = confirm(&server, &h, &cookie, &document).await;
    assert_eq!(
        (&u["last"]["outcome"], &u["last"]["reason"]),
        (&json!("failed"), &json!("too_large")),
        "{u}"
    );
    nothing_left(&h);
    // Larger than stated, not announced: it stops at the stated size.
    server.put("/releases/homesm.tar.gz", Reply::Unannounced(longer));
    let u = confirm(&server, &h, &cookie, &document).await;
    assert_eq!(u["last"]["reason"], "too_large", "{u}");
    nothing_left(&h);

    // Shorter than stated.
    server.put(
        "/releases/homesm.tar.gz",
        Reply::Bytes(file[..file.len() - 7].to_vec()),
    );
    let u = confirm(&server, &h, &cookie, &document).await;
    assert_eq!(u["last"]["reason"], "checksum", "{u}");

    // No such file.
    server.replies.lock().unwrap().remove("/releases/homesm.tar.gz");
    let u = confirm(&server, &h, &cookie, &document).await;
    assert_eq!(u["last"]["reason"], "download", "{u}");

    // The right bytes, which are no archive of HomeSM.
    let junk = b"this is not an archive".to_vec();
    server.put("/releases/homesm.tar.gz", Reply::Bytes(junk.clone()));
    let u = confirm(
        &server,
        &h,
        &cookie,
        &channel("stable", NEWER, BUILD, now_s(), &url, &junk),
    )
    .await;
    assert_eq!(u["last"]["reason"], "archive", "{u}");
    nothing_left(&h);

    // An archive whose program is another version than the release names.
    let wrong = archive("homesm 1.2.3");
    server.put("/releases/homesm.tar.gz", Reply::Bytes(wrong.clone()));
    let u = confirm(
        &server,
        &h,
        &cookie,
        &channel("stable", NEWER, BUILD, now_s(), &url, &wrong),
    )
    .await;
    assert_eq!(u["last"]["reason"], "cannot_run", "{u}");
    nothing_left(&h);

    // The channel moved on between the offer and the confirmation's own look.
    server.put("/releases/homesm.tar.gz", Reply::Bytes(file.clone()));
    server.put("/stable.json", Reply::Bytes(file_of(&document)));
    look_again(&h.core, &cookie).await;
    server.put(
        "/stable.json",
        Reply::Bytes(file_of(&channel(
            "stable",
            NEWER,
            "fedcba9876543",
            now_s(),
            &url,
            &file,
        ))),
    );
    let a = call(
        &h.core,
        As::Cookie(&cookie),
        None,
        "POST",
        "/system/update/install",
        Some(json!({ "version": NEWER, "build": BUILD })),
        &[],
    )
    .await;
    assert_eq!(a.status, StatusCode::ACCEPTED, "{}", a.text);
    let u = installed(&h.core, &cookie).await;
    assert_eq!(u["last"]["reason"], "changed", "{u}");
    nothing_left(&h);
}

#[cfg(unix)]
#[tokio::test]
async fn a_confirmed_release_is_unpacked_the_home_backed_up_and_the_next_start_runs_it() {
    let server = Server::start().await;
    let (h, cookie) = updating(&server, InstalledAs::Archive).await;
    let file = archive("homesm 9.9.9");
    // The channel names an address that sends the request on, as a release's host does.
    let url = format!("{}/releases/homesm.tar.gz", server.address());
    server.put(
        "/releases/homesm.tar.gz",
        Reply::Redirect(format!("{}/store/blob", server.address())),
    );
    server.put("/store/blob", Reply::Bytes(file.clone()));
    let made = now_s();
    let u = confirm(
        &server,
        &h,
        &cookie,
        &channel("stable", NEWER, BUILD, made, &url, &file),
    )
    .await;
    assert_eq!(u["install"]["state"], "restarting", "{u}");
    assert!(h.core.restart.load(std::sync::atomic::Ordering::Relaxed));
    // A second confirmation while one runs is refused.
    let a = call(
        &h.core,
        As::Cookie(&cookie),
        None,
        "POST",
        "/system/update/install",
        Some(json!({ "version": NEWER, "build": BUILD })),
        &[],
    )
    .await;
    assert_eq!((a.status, a.code()), (StatusCode::CONFLICT, "conflict"));
    // A look that is asked for meanwhile answers the install as it stands, and reads nothing.
    let asked = server.asked("/stable.json");
    let u = look_again(&h.core, &cookie).await;
    assert_eq!(u["install"]["state"], "restarting", "{u}");
    assert_eq!(server.asked("/stable.json"), asked);

    // The version lies beside the program that runs, whole, and nothing else changed.
    let dir = state::dir_name(NEWER, BUILD);
    let version = state::versions(&h.dir).join(&dir);
    assert_eq!(
        std::fs::read_to_string(version.join("installed-as")).unwrap(),
        "archive\n"
    );
    assert!(version.join("ui/index.html").is_file());
    assert!(
        version
            .join(format!("ui/assets/{}.js", "a".repeat(120)))
            .is_file()
    );
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &str| std::fs::metadata(version.join(p)).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode("homesm"), mode("ui/index.html")), (0o755, 0o644));
    }
    assert!(!state::folder(&h.dir).join("download.part").exists());
    let stored = state::read(&h.dir).unwrap();
    let release = stored.installed.clone().unwrap();
    assert_eq!((release.version.as_str(), release.made), (NEWER, made));
    let last = stored.last.unwrap();
    assert_eq!(
        (last.version.as_str(), last.outcome.as_str()),
        (NEWER, state::INSTALLED)
    );
    // The backup made before it is a kept backup.
    let backups = std::fs::read_dir(crate::backup::backups_dir(&h.dir))
        .unwrap()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "tar"))
        .count();
    assert_eq!(backups, 1);

    // The program the machine starts gives way to the new version, at every start.
    let me = super::me();
    for _ in 0..3 {
        assert_eq!(
            state::newer(&h.dir, InstalledAs::Archive, &me),
            Some(release.clone())
        );
    }
    assert_eq!(state::program(&h.dir, &release.dir), version.join("homesm"));
}

/// An SMHUB and a container install their own updates as an installation from the Linux archive
/// does: the same channel entry, the same folder. The version is told by the program the
/// machine started how HomeSM was installed.
#[cfg(unix)]
#[tokio::test]
async fn an_smhub_and_a_container_install_their_own_updates_as_the_archive_does() {
    for (kind, word) in [
        (InstalledAs::SmhubPackage, "smhub_package"),
        (InstalledAs::Image, "image"),
    ] {
        let server = Server::start().await;
        let (h, cookie) = updating(&server, kind).await;
        let u = get(&h.core, &cookie).await;
        assert_eq!(u["installed_as"], word);
        assert_eq!(u["installs_itself"], true);
        let file = archive("homesm 9.9.9");
        let url = format!("{}/releases/homesm.tar.gz", server.address());
        server.put("/releases/homesm.tar.gz", Reply::Bytes(file.clone()));
        let document = channel("stable", NEWER, BUILD, now_s(), &url, &file);
        let u = confirm(&server, &h, &cookie, &document).await;
        assert_eq!(u["install"]["state"], "restarting", "{u}");
        // The version lies in the data folder, with the marker of the archive it was unpacked
        // from.
        let release = state::newer(&h.dir, kind, &super::me()).unwrap();
        let version = state::versions(&h.dir).join(&release.dir);
        assert_eq!(
            std::fs::read_to_string(version.join(super::MARKER)).unwrap(),
            "archive\n"
        );
        assert_eq!(InstalledAs::of_program(&version, Some(kind.as_str())), kind);
    }
}

/// The app HomeSM Server is told of a new version by the entry `android-app`, with the address
/// the browser downloads it from; nothing is installed by HomeSM.
#[tokio::test]
async fn the_android_app_names_the_file_a_person_downloads() {
    let server = Server::start().await;
    let (h, cookie) = updating(&server, InstalledAs::AndroidApp).await;
    let url = format!("{}/homesm.tar.gz", server.address());
    let app = "https://github.com/homesm/homesm/releases/download/v9.9.9/homesm-server-9.9.9-android.apk";
    let mut document = channel("stable", NEWER, BUILD, now_s(), &url, b"file");
    // No file for the app: told, with nothing to download.
    server.put("/stable.json", Reply::Bytes(file_of(&document)));
    let u = look_again(&h.core, &cookie).await;
    assert_eq!(
        (&u["installed_as"], &u["installs_itself"]),
        (&json!("android_app"), &json!(false))
    );
    assert_eq!(u["available"]["version"], NEWER);
    assert!(u["available"].get("bytes").is_none() && u["available"].get("download").is_none());
    let mut file = document["files"][0].clone();
    file["platform"] = json!("android-app");
    file["url"] = json!(app);
    file["size"] = json!(61_210_344);
    document["files"].as_array_mut().unwrap().push(file);
    server.put("/stable.json", Reply::Bytes(file_of(&document)));
    let u = look_again(&h.core, &cookie).await;
    assert_eq!(u["available"]["download"], app, "{u}");
    assert_eq!(
        (&u["available"]["bytes"], &u["available"]["minutes"]),
        (&json!(61_210_344), &json!(3))
    );
    let a = call(
        &h.core,
        As::Cookie(&cookie),
        None,
        "POST",
        "/system/update/install",
        Some(json!({ "version": NEWER, "build": BUILD })),
        &[],
    )
    .await;
    assert_eq!((a.status, a.code()), (StatusCode::CONFLICT, "conflict"));
}

#[test]
fn an_update_takes_about_as_long_as_its_file_is_large() {
    for (bytes, minutes) in [
        (1, 1),
        // A minute for the backup and the restart, and one second for each 1 MB.
        (30_000_000, 2),
        (60_000_000, 2),
        (61_000_000, 3),
        (600_000_000, 11),
        (u64::MAX, 60),
    ] {
        assert_eq!(super::minutes(bytes), minutes, "{bytes}");
    }
}

/// A version in the data folder, named in the record as the installed one.
fn install(dir: &Path, version: &str, build: &str, made: u64) -> Release {
    let release = Release {
        version: version.into(),
        build: build.into(),
        made,
        dir: state::dir_name(version, build),
    };
    let program = state::program(dir, &release.dir);
    std::fs::create_dir_all(program.parent().unwrap()).unwrap();
    std::fs::write(&program, b"program").unwrap();
    let stored = Stored {
        installed: Some(release.clone()),
        last: Some(Last::installed(&release)),
    };
    state::write(dir, &stored).unwrap();
    release
}

/// The program a person installed, as the tests of the choice take it.
const ME: Me<'static> = Me {
    version: "1.0.0",
    build: Some("1111111"),
    built: 1_000,
};

#[test]
fn the_program_the_machine_starts_chooses_the_version_that_runs() {
    let dir = std::env::temp_dir().join(format!("homesm-update-{}", homesm_base::ids::random(8)));
    std::fs::create_dir_all(&dir).unwrap();
    let newer = || state::newer(&dir, InstalledAs::Archive, &ME);
    // No record: it runs itself.
    assert_eq!(newer(), None);

    // An installed version that is newer runs in its place: a higher version, or another
    // build of the same version made later.
    let r = install(&dir, "1.1.0", "2222222", 500);
    assert_eq!(newer(), Some(r));
    let r = install(&dir, "1.0.0", "2222222", 2_000);
    assert_eq!(newer(), Some(r));
    // A newer archive was unpacked by hand, or a newer image pulled: this program is the newer
    // one, and the version goes.
    for (version, build, made) in [
        ("0.9.0", "2222222", 9_000),
        ("1.0.0", "2222222", 500),
        ("1.0.0", "1111111", 9_000),
    ] {
        install(&dir, version, build, made);
        assert_eq!(newer(), None, "{version} {build} {made}");
        let s = state::read(&dir).unwrap();
        assert_eq!(s, Stored::default());
        assert!(!state::versions(&dir).exists());
    }
    // The installed version's program is gone, or the whole folder of versions, as a person
    // removes it to go back to the program they installed: this one runs.
    let r = install(&dir, "1.1.0", "2222222", 500);
    std::fs::remove_file(state::program(&dir, &r.dir)).unwrap();
    assert_eq!(newer(), None);
    install(&dir, "1.1.0", "2222222", 500);
    std::fs::remove_dir_all(state::versions(&dir)).unwrap();
    assert_eq!(newer(), None);
    assert!(state::read(&dir).unwrap().installed.is_none());

    // The machine could not start it: the version is forgotten, the record says so, and this
    // program runs from then on.
    let r = install(&dir, "1.1.0", "2222222", 500);
    state::not_started(&dir, &r, "exec format error");
    assert_eq!(newer(), None);
    assert!(!state::versions(&dir).exists());
    let last = state::read(&dir).unwrap().last.unwrap();
    assert_eq!(
        (
            last.version.as_str(),
            last.outcome.as_str(),
            last.reason.as_deref()
        ),
        ("1.1.0", state::FAILED, Some("not_started"))
    );
    assert!(last.detail.unwrap().contains("exec format error"));

    // A name in the record that is not one folder's name starts nothing.
    let mut stored = Stored::default();
    let r = install(&dir, "9.0.0", "4444444", 1);
    std::fs::write(dir.join(PROGRAM), b"program").unwrap();
    stored.installed = Some(Release {
        dir: "..".into(),
        ..r
    });
    state::write(&dir, &stored).unwrap();
    assert_eq!(newer(), None);
    // A record a later version wrote, with fields this one does not know, is read.
    std::fs::write(
        state::folder(&dir).join("state.json"),
        br#"{"later":true,"last":{"version":"1.0.0","build":"1111111","outcome":"installed","at":7,"more":1}}"#,
    )
    .unwrap();
    assert_eq!(state::read(&dir).unwrap().last.unwrap().at, 7);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn only_a_program_that_installs_updates_gives_way_to_a_version_in_the_data_folder() {
    let dir = std::env::temp_dir().join(format!("homesm-handover-{}", homesm_base::ids::random(8)));
    let release = install(&dir, "1.1.0", "2222222", 2_000);
    let file = state::folder(&dir).join("state.json");
    let before = std::fs::read(&file).unwrap();
    // Under the Android app, or a program with no marker, nothing of it is started and nothing
    // of it is changed.
    for kind in [InstalledAs::AndroidApp, InstalledAs::Unknown] {
        assert_eq!(state::newer(&dir, kind, &ME), None, "{kind:?}");
        assert_eq!(std::fs::read(&file).unwrap(), before, "{kind:?}");
        assert!(state::program(&dir, &release.dir).is_file());
    }
    for kind in [
        InstalledAs::Archive,
        InstalledAs::Image,
        InstalledAs::SmhubPackage,
        InstalledAs::Windows,
    ] {
        assert_eq!(state::newer(&dir, kind, &ME), Some(release.clone()), "{kind:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_archive_that_is_not_a_release_is_not_unpacked() {
    use super::unpack::{Refused, unpack};
    let dir = std::env::temp_dir().join(format!("homesm-unpack-{}", homesm_base::ids::random(8)));
    std::fs::create_dir_all(&dir).unwrap();
    let try_it = |name: &str, tar: Vec<u8>| {
        let from = dir.join(format!("{name}.tar.gz"));
        let mut tar = tar;
        tar.extend([0u8; 1024]);
        std::fs::write(&from, gzip(&tar)).unwrap();
        unpack(&from, &dir.join(name))
    };
    let file = |name: &str| tar_entry(name, b'0', 0o644, b"x");
    // A path that leaves the folder, a link, a second folder at the top, a file at the top.
    for (name, tar) in [
        ("leaves", file("top/../../escaped")),
        ("absolute", file("/etc/passwd")),
        ("link", tar_entry("top/link", b'2', 0o777, b"")),
        ("two", [file("top/a"), file("other/b")].concat()),
        ("bare", file("homesm")),
    ] {
        assert!(matches!(try_it(name, tar), Err(Refused::Archive(_))), "{name}");
    }
    assert!(!dir.join("escaped").exists() && !dir.parent().unwrap().join("escaped").exists());
    // Not gzip, and gzip that breaks off.
    std::fs::write(dir.join("plain"), b"plain text, not gzip").unwrap();
    assert!(matches!(
        unpack(&dir.join("plain"), &dir.join("p")),
        Err(Refused::Archive(_))
    ));
    let whole = gzip(&[file("top/a"), vec![0u8; 1024]].concat());
    std::fs::write(dir.join("cut"), &whole[..whole.len() / 2]).unwrap();
    assert!(matches!(
        unpack(&dir.join("cut"), &dir.join("c")),
        Err(Refused::Archive(_))
    ));
    // A good one: its files, without the top folder.
    assert_eq!(try_it("good", [file("top/a"), file("top/in/b")].concat()), Ok(2));
    assert!(dir.join("good/a").is_file() && dir.join("good/in/b").is_file());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A zip archive of files, each stored or deflated, as Python's `zipfile` writes it.
fn zip(files: &[(&str, &[u8], bool)]) -> Vec<u8> {
    let (mut out, mut list) = (Vec::new(), Vec::new());
    for (name, data, deflated) in files {
        let packed = if *deflated {
            miniz_oxide::deflate::compress_to_vec(data, 6)
        } else {
            data.to_vec()
        };
        let mut head = Vec::new();
        head.extend_from_slice(&[20, 0, 0, 0, if *deflated { 8 } else { 0 }, 0, 0, 0, 0, 0]);
        head.extend_from_slice(&homesm_modkit::https::crc32(data).to_le_bytes());
        head.extend_from_slice(&(packed.len() as u32).to_le_bytes());
        head.extend_from_slice(&(data.len() as u32).to_le_bytes());
        head.extend_from_slice(&(name.len() as u16).to_le_bytes());
        head.extend_from_slice(&[0, 0]);
        list.extend_from_slice(b"PK\x01\x02\x14\x03");
        list.extend_from_slice(&head);
        list.extend_from_slice(&[0; 10]);
        list.extend_from_slice(&(out.len() as u32).to_le_bytes());
        list.extend_from_slice(name.as_bytes());
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&head);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&packed);
    }
    let at = out.len() as u32;
    out.extend_from_slice(&list);
    out.extend_from_slice(b"PK\x05\x06\0\0\0\0");
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(list.len() as u32).to_le_bytes());
    out.extend_from_slice(&at.to_le_bytes());
    out.extend_from_slice(&[0, 0]);
    out
}

#[test]
fn the_archive_for_windows_is_unpacked() {
    use super::unpack::{Refused, unpack};
    let dir = std::env::temp_dir().join(format!("homesm-zip-{}", homesm_base::ids::random(8)));
    std::fs::create_dir_all(&dir).unwrap();
    let try_it = |name: &str, zip: &[u8]| {
        let from = dir.join(format!("{name}.zip"));
        std::fs::write(&from, zip).unwrap();
        unpack(&from, &dir.join(name))
    };
    let large: Vec<u8> = (0..300_000u32).flat_map(|n| (n % 251).to_le_bytes()).collect();
    let good = zip(&[
        ("top/", b"", false),
        ("top/homesm.exe", &large, true),
        ("top/installed-as", b"windows\n", false),
        ("top/ui/", b"", false),
        ("top/ui/index.html", b"<!doctype html>", true),
        ("top/ui/empty.txt", b"", false),
    ]);
    assert_eq!(try_it("good", &good), Ok(4));
    assert_eq!(std::fs::read(dir.join("good/homesm.exe")).unwrap(), large);
    assert_eq!(
        std::fs::read(dir.join("good/installed-as")).unwrap(),
        b"windows\n"
    );
    assert!(dir.join("good/ui/empty.txt").is_file());
    // A path that leaves the folder, a second folder at the top, a file at the top.
    for (name, files) in [
        ("leaves", vec![("top/../../escaped", b"x".as_slice(), false)]),
        (
            "backwards",
            vec![("top\\..\\..\\escaped", b"x".as_slice(), false)],
        ),
        ("drive", vec![("top/C:/escaped", b"x".as_slice(), false)]),
        (
            "two",
            vec![("top/a", b"x".as_slice(), false), ("other/b", b"x", false)],
        ),
        ("bare", vec![("homesm.exe", b"x".as_slice(), true)]),
    ] {
        assert!(
            matches!(try_it(name, &zip(&files)), Err(Refused::Archive(_))),
            "{name}"
        );
    }
    assert!(!dir.join("escaped").exists() && !dir.parent().unwrap().join("escaped").exists());
    // One that breaks off, one whose list is damaged, one packed in another way.
    assert!(matches!(
        try_it("cut", &good[..good.len() / 2]),
        Err(Refused::Archive(_))
    ));
    let list = good.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
    let mut damaged = good.clone();
    damaged[list] = b'X';
    assert!(matches!(try_it("damaged", &damaged), Err(Refused::Archive(_))));
    let mut other = zip(&[("top/a", b"x", false)]);
    let list = other.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
    other[list + 10] = 12;
    assert!(matches!(try_it("other", &other), Err(Refused::Archive(_))));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_marker_says_how_homesm_was_installed() {
    let dir = std::env::temp_dir().join(format!("homesm-marker-{}", homesm_base::ids::random(8)));
    std::fs::create_dir_all(&dir).unwrap();
    assert_eq!(InstalledAs::of_program(&dir, None), InstalledAs::Unknown);
    for (word, kind, installs) in [
        ("archive", InstalledAs::Archive, true),
        ("image", InstalledAs::Image, true),
        ("smhub_package", InstalledAs::SmhubPackage, true),
        ("windows", InstalledAs::Windows, true),
        ("android_app", InstalledAs::AndroidApp, false),
        ("unknown", InstalledAs::Unknown, false),
    ] {
        std::fs::write(dir.join(super::MARKER), format!("{word}\n")).unwrap();
        assert_eq!(InstalledAs::of_program(&dir, None), kind);
        assert_eq!((kind.as_str(), kind.installs_itself()), (word, installs));
        // What the program that started this one says stands above the marker beside it, which
        // is the archive's for a version an SMHUB or a container starts.
        std::fs::write(dir.join(super::MARKER), "archive\n").unwrap();
        assert_eq!(InstalledAs::of_program(&dir, Some(word)), kind);
    }
    std::fs::write(dir.join(super::MARKER), "something else\n").unwrap();
    assert_eq!(InstalledAs::of_program(&dir, None), InstalledAs::Unknown);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn the_topic_carries_the_update_to_administrators() {
    let server = Server::start().await;
    let (h, cookie) = updating(&server, InstalledAs::Archive).await;
    let principal = |cookie: &str| {
        let hash = crate::access::hash_secret(cookie);
        let token = lock(&h.core.tokens).get(&hash).cloned().unwrap();
        token.person
    };
    // The state of the topic is what `GET /system/update` answers.
    let _ = principal(&cookie);
    let u = get(&h.core, &cookie).await;
    assert_eq!(super::json(&h.core), u);
    // A look tells the bus.
    let mut bus = h.core.bus.subscribe();
    server.put(
        "/stable.json",
        Reply::Bytes(file_of(&channel(
            "stable",
            NEWER,
            BUILD,
            now_s(),
            "https://127.0.0.1:1/file",
            b"file",
        ))),
    );
    look_again(&h.core, &cookie).await;
    let mut told = false;
    while let Ok(event) = bus.try_recv() {
        told |= matches!(event.topic, crate::events::Topic::Update);
    }
    assert!(told);
}

#[test]
fn what_a_cut_off_install_left_is_removed() {
    let dir = std::env::temp_dir().join(format!("homesm-sweep-{}", homesm_base::ids::random(8)));
    let versions = state::versions(&dir);
    let installed = install(&dir, "1.1.0", "2222222", 1);
    for name in ["1.0.5-4444444", "1.3.0-5555555"] {
        std::fs::create_dir_all(versions.join(name).join("ui")).unwrap();
        std::fs::write(versions.join(name).join(PROGRAM), b"program").unwrap();
    }
    std::fs::write(versions.join("stray"), b"a file").unwrap();
    std::fs::write(state::folder(&dir).join(state::DOWNLOAD), b"half a release").unwrap();
    state::sweep(&dir, &state::read(&dir).unwrap());
    let left: Vec<String> = std::fs::read_dir(&versions)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(left, [installed.dir]);
    assert!(!state::folder(&dir).join(state::DOWNLOAD).exists());
    // No record of a version: everything in `versions/` is left over.
    state::sweep(&dir, &Stored::default());
    assert_eq!(std::fs::read_dir(&versions).unwrap().count(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn each_channels_file_is_read_once_a_minute_however_often_the_channel_changes() {
    let server = Server::start().await;
    let (h, cookie) = updating(&server, InstalledAs::Image).await;
    let url = format!("{}/releases/homesm.tar.gz", server.address());
    // The dev channel offers a release; the stable channel's file is out of reach.
    server.put(
        "/dev.json",
        Reply::Bytes(file_of(&channel("dev", NEWER, BUILD, now_s(), &url, b"file"))),
    );
    let u = look_again(&h.core, &cookie).await;
    assert_eq!(u["problem"]["code"], "unreachable", "{u}");
    let set = async |channel: &str| {
        let a = call(
            &h.core,
            As::Cookie(&cookie),
            None,
            "PATCH",
            "/system/update",
            Some(json!({ "channel": channel })),
            &[],
        )
        .await;
        assert_eq!(a.status, StatusCode::OK, "{}", a.text);
        a.json
    };
    for round in 0..3 {
        let mut u = set("dev").await;
        if round == 0 {
            // Never read before: it is read at once, and the answer is pushed.
            for _ in 0..200 {
                u = get(&h.core, &cookie).await;
                if u.get("available").is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }
        // Read within the last minute: what that look found stands, with no request.
        assert_eq!(u["available"]["version"], NEWER, "round {round}: {u}");
        assert!(u.get("problem").is_none(), "round {round}: {u}");
        let u = set("stable").await;
        assert!(u.get("available").is_none(), "round {round}: {u}");
        assert_eq!(u["problem"]["code"], "unreachable", "round {round}: {u}");
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!((server.asked("/stable.json"), server.asked("/dev.json")), (1, 1));
    // The offer that was put back is kept for the next start as any other.
    set("dev").await;
    lock(&h.core.update.status).offered = None;
    super::reopen(&h.core);
    assert_eq!(get(&h.core, &cookie).await["available"]["version"], NEWER);
    // A minute after its last look a channel is read again when it is chosen.
    set("stable").await;
    for seen in lock(&h.core.update.status).seen.iter_mut().flatten() {
        seen.at -= 61_000;
    }
    set("dev").await;
    for _ in 0..200 {
        if server.asked("/dev.json") == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!((server.asked("/stable.json"), server.asked("/dev.json")), (1, 2));
}

#[tokio::test]
async fn the_event_connection_gives_the_update_to_administrators_only() {
    use crate::api::tests::{events, next_json};
    use futures_util::SinkExt;
    use tokio_tungstenite::tungstenite::Message;
    let server = Server::start().await;
    let (h, cookie) = updating(&server, InstalledAs::Archive).await;
    let mut rights = Rights::administrator();
    rights.home = crate::model::Right::Configure;
    let other = person(&h.core, "ben", rights).await;
    let theirs = session(&h.core, &other);
    let sub = |topics: Json| Message::Text(json!({ "op": "sub", "topics": topics }).to_string().into());
    let ping = || Message::Text(json!({ "op": "ping" }).to_string().into());

    // Someone who does not administer the installation is refused the topic, and stays
    // connected.
    let mut ws = events(&h.core, &theirs).await;
    ws.send(sub(json!(["update"]))).await.unwrap();
    let refused = next_json(&mut ws).await;
    assert_eq!(
        (&refused["type"], &refused["topic"], &refused["error"]["code"]),
        (&json!("error"), &json!("update"), &json!("forbidden")),
        "{refused}"
    );
    // An administrator gets the update as `GET /system/update` answers it.
    let mut admin = events(&h.core, &cookie).await;
    admin.send(sub(json!(["update"]))).await.unwrap();
    let state = next_json(&mut admin).await;
    assert_eq!(
        (&state["type"], &state["topic"]),
        (&json!("state"), &json!("update"))
    );
    assert_eq!(state["data"], get(&h.core, &cookie).await);

    // A look: the administrator's connection carries the update again, whole; the other
    // connection carries nothing of it, and answers its next message.
    server.put(
        "/stable.json",
        Reply::Bytes(file_of(&channel(
            "stable",
            NEWER,
            BUILD,
            now_s(),
            &format!("{}/file", server.address()),
            b"file",
        ))),
    );
    look_again(&h.core, &cookie).await;
    let changed = next_json(&mut admin).await;
    assert_eq!(
        (
            &changed["type"],
            &changed["topic"],
            &changed["data"]["available"]["version"]
        ),
        (&json!("changed"), &json!("update"), &json!(NEWER)),
        "{changed}"
    );
    ws.send(ping()).await.unwrap();
    assert_eq!(next_json(&mut ws).await, json!({ "type": "pong" }));
}
