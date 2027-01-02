//! The CalDAV server over a store in memory, for trying it with clients
//! that are not HomeSM's own (the Python `caldav` library, replays of
//! iPhone and DAVx5 requests): `memory_server <address> <login> <password>`.
//! It holds one calendar the login may write, "Family", and one it sees
//! below `full`, "Ben", whose event is read-only. Basic sign-in with the
//! login and password; `/.well-known/caldav` leads to `/dav/`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::convert::Infallible;
use std::sync::Arc;

use base64::Engine;
use bytes::Bytes;
use homesm_dav::server::{self, Req, memory::Memory};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;

const BEN: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//HomeSM//test//EN\r\nBEGIN:VEVENT\r\nUID:ben-1@homesm\r\nDTSTAMP:20261124T070000Z\r\nDTSTART:20261125T090000Z\r\nDTEND:20261125T100000Z\r\nSUMMARY:Busy\r\nCLASS:PRIVATE\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

async fn answer(req: Request<Incoming>, store: Arc<Memory>, auth: Arc<String>) -> Response<Full<Bytes>> {
    let path = req.uri().path().to_owned();
    if path.starts_with("/.well-known/caldav") {
        return Response::builder()
            .status(301)
            .header("location", "/dav/")
            .body(Full::new(Bytes::new()))
            .unwrap();
    }
    let ok = req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v == auth.as_str());
    if !ok {
        return Response::builder()
            .status(401)
            .header("www-authenticate", "Basic realm=\"HomeSM\"")
            .body(Full::new(Bytes::new()))
            .unwrap();
    }
    let method = req.method().as_str().to_owned();
    let h = |n: &str| {
        req.headers()
            .get(n)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    let (depth, if_match, if_none_match) = (h("depth"), h("if-match"), h("if-none-match"));
    let body = match Limited::new(req.into_body(), server::MAX_PUT + 1).collect().await {
        Ok(b) => b.to_bytes(),
        Err(_) => {
            return Response::builder()
                .status(413)
                .body(Full::new(Bytes::new()))
                .unwrap();
        }
    };
    let a = server::handle(
        store.as_ref(),
        Req {
            method: &method,
            path: &path,
            depth: depth.as_deref(),
            if_match: if_match.as_deref(),
            if_none_match: if_none_match.as_deref(),
            body: &body,
        },
    )
    .await;
    eprintln!("{method} {path} -> {}", a.status);
    let mut b = Response::builder().status(a.status);
    for (n, v) in a.headers {
        b = b.header(n, v);
    }
    b.body(Full::new(Bytes::from(a.body))).unwrap()
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let addr = args.get(1).cloned().unwrap_or_else(|| "0.0.0.0:8100".into());
    let login = args.get(2).cloned().unwrap_or_else(|| "amy-iphone".into());
    let password = args
        .get(3)
        .cloned()
        .unwrap_or_else(|| "made-up-test-password".into());
    let auth = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{login}:{password}"))
    );
    let store = Arc::new(Memory::new(&login));
    store.add_calendar("h1~d_family", "Family", true);
    store.add_calendar("h1~d_ben", "Ben", false);
    store.add_object("h1~d_ben", "ben-1.ics", BEN, false);
    let listener = tokio::net::TcpListener::bind(&addr).await.expect("the address");
    eprintln!("listening on {addr}");
    let auth = Arc::new(auth);
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            continue;
        };
        let (store, auth) = (store.clone(), auth.clone());
        tokio::spawn(async move {
            let service = hyper::service::service_fn(move |req| {
                let (store, auth) = (store.clone(), auth.clone());
                async move { Ok::<_, Infallible>(answer(req, store, auth).await) }
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(stream), service)
                .await;
        });
    }
}
