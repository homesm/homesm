//! Search engines are told to stay out (docs/contracts/api.md, "Search
//! engines"), through the whole service as the program serves it
//! ([`crate::app`]): the header on the web UI's files, the API's answers,
//! what is not found, refusals of every layer, the MCP endpoint, a speech
//! clip's address and the event connection's handshake; `/robots.txt` for
//! anyone, which a file in the UI's folder cannot replace; the pages' own
//! `<meta name="robots">`; a header an answer set itself replaced; the web
//! UI's page at the paths its router draws, which the core knows, and `404`
//! at every other path.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderValue, Method, Request, StatusCode, header};
use axum::response::Response;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use super::{PAGES, ROBOTS_TAG, ROBOTS_TXT, is_page};
use crate::access::Relayed;
use crate::api::COOKIE;
use crate::api::tests::{home, person, session};
use crate::core::{Config, Core};
use crate::model::Rights;

/// The page of the web UI as the repository holds it.
const INDEX_HTML: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../ui/index.html");
/// The web UI's sources, whose router names the paths it draws a page at.
const UI_SRC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../ui/src");

/// A core with a folder of the web UI's files: the real `index.html`, one
/// asset, and a `robots.txt` that lets every crawler in.
struct Served {
    core: Arc<Core>,
    dir: PathBuf,
}

impl Drop for Served {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn served() -> Served {
    let dir = std::env::temp_dir().join(format!("homesm-web-{}", homesm_base::ids::random(8)));
    let ui = dir.join("ui");
    std::fs::create_dir_all(ui.join("assets")).unwrap();
    std::fs::copy(INDEX_HTML, ui.join("index.html")).unwrap();
    std::fs::write(ui.join("assets").join("app.js"), "export {};\n").unwrap();
    std::fs::write(ui.join("robots.txt"), "User-agent: *\nAllow: /\n").unwrap();
    let core = Core::open(Config {
        data_dir: dir.join("data"),
        runtime_dir: dir.join("run"),
        listen: "127.0.0.1:0".into(),
        link_listen: None,
        ui_dir: Some(ui),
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
    })
    .await
    .unwrap();
    Served { core, dir }
}

/// A request through everything the listener answers, signed in as nobody,
/// from this machine.
async fn ask(core: &Arc<Core>, method: Method, path: &str, body: Body) -> Response {
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header("x-requested-with", "test")
        .header("content-type", "application/json")
        .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 50_000))))
        .body(body)
        .unwrap();
    tower::ServiceExt::oneshot(crate::app(core.clone()), req)
        .await
        .unwrap()
}

async fn get(core: &Arc<Core>, path: &str) -> Response {
    ask(core, Method::GET, path, Body::empty()).await
}

/// The answer carries the header once, with the whole value.
#[track_caller]
fn stays_out(what: &str, r: &Response) {
    let all: Vec<_> = r.headers().get_all("x-robots-tag").iter().collect();
    assert_eq!(all, [ROBOTS_TAG], "{what}: {}", r.status());
}

async fn text(r: Response) -> String {
    let bytes = axum::body::to_bytes(r.into_body(), usize::MAX).await.unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn meta() -> String {
    format!("<meta name=\"robots\" content=\"{ROBOTS_TAG}\"")
}

#[test]
fn the_header_names_every_way_of_keeping_a_page() {
    assert_eq!(
        ROBOTS_TAG,
        "noindex, nofollow, noarchive, nosnippet, noimageindex"
    );
    assert_eq!(
        ROBOTS_TXT,
        "User-agent: *\nDisallow: /\n\nUser-agent: __usage_ai-training\nDisallow: /\n"
    );
}

#[tokio::test]
async fn every_answer_tells_search_engines_to_stay_out() {
    let h = served().await;
    let c = &h.core;
    // The web UI's files: the page, pages of the app, an asset.
    for path in ["/", "/move-in", "/room/r_1", "/assets/app.js"] {
        let r = get(c, path).await;
        assert_eq!(r.status(), StatusCode::OK, "{path}");
        stays_out(path, &r);
    }
    // The API: an answer, a refusal for want of signing in.
    for (path, status) in [
        ("/api/v1/health", StatusCode::OK),
        ("/api/v1/system", StatusCode::OK),
        ("/api/v1/session", StatusCode::UNAUTHORIZED),
        // A home of this installation named in the path, chosen before routing.
        ("/api/v1/homes/p_home/api/health", StatusCode::OK),
    ] {
        let r = get(c, path).await;
        assert_eq!(r.status(), status, "{path}");
        stays_out(path, &r);
    }
    // What is not there: in the API, among the files, a clip's address,
    // OAuth discovery beside the MCP endpoint.
    for path in [
        "/api/v1/nothing",
        "/assets/nothing.js",
        "/nothing.txt",
        "/nothing/at/all",
        "/clips/nothing.mp3",
        "/.well-known/oauth-protected-resource",
    ] {
        let r = get(c, path).await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND, "{path}");
        stays_out(path, &r);
    }
    // Refusals the routes themselves never see: a method a path does not
    // have, a body over the limit, an event connection that is no upgrade.
    let r = ask(c, Method::PUT, "/api/v1/health", Body::empty()).await;
    assert_eq!(r.status(), StatusCode::METHOD_NOT_ALLOWED);
    stays_out("a method not allowed", &r);
    let r = ask(c, Method::POST, "/robots.txt", Body::empty()).await;
    assert_eq!(r.status(), StatusCode::METHOD_NOT_ALLOWED);
    stays_out("a method /robots.txt does not have", &r);
    let large = Body::from(vec![b' '; crate::MAX_BODY + 1]);
    let r = ask(c, Method::POST, "/api/v1/session/sign-in", large).await;
    assert!(r.status().is_client_error(), "{}", r.status());
    stays_out("a body over the limit", &r);
    let r = get(c, "/ws/v1/events").await;
    assert!(r.status().is_client_error(), "{}", r.status());
    stays_out("an event connection that is no upgrade", &r);
    // The MCP endpoint, without a connection's token.
    let r = ask(c, Method::POST, "/mcp/v1", Body::from("{}")).await;
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    stays_out("the MCP endpoint", &r);
}

/// Every text in `source` that stands between `before` and the next `end`.
fn between<'a>(source: &'a str, before: &str, end: char) -> Vec<&'a str> {
    source
        .split(before)
        .skip(1)
        .filter_map(|rest| rest.split_once(end).map(|(found, _)| found))
        .collect()
}

/// The files under `dir` whose names end in `.ts` or `.tsx`.
fn sources(dir: &std::path::Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|e| e == "ts" || e == "tsx") {
            found.push(path);
        }
    }
}

#[test]
fn the_core_knows_every_path_the_web_ui_draws_a_page_at() {
    // The router is in one file: a route anywhere else would be a page the
    // core does not know.
    let mut files = Vec::new();
    sources(std::path::Path::new(UI_SRC), &mut files);
    let routers: Vec<_> = files
        .iter()
        .filter(|f| std::fs::read_to_string(f).unwrap().contains("<Route "))
        .map(|f| f.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(routers, ["app.tsx"], "files with routes of the web UI");
    let app = std::fs::read_to_string(format!("{UI_SRC}/app.tsx")).unwrap();
    // The router's routes, and the paths the app draws before the router.
    let mut drawn: Vec<&str> = between(&app, "<Route path=\"", '"');
    drawn.extend(between(&app, "location.pathname === '", '\''));
    drawn.sort_unstable();
    drawn.dedup();
    let mut known = PAGES.to_vec();
    known.sort_unstable();
    assert_eq!(drawn, known, "the paths of ui/src/app.tsx and web::PAGES");
    // Only what the core compares as the router does: no optional segment,
    // no wildcard, no pattern of its own.
    for page in PAGES {
        assert!(page.starts_with('/'), "{page}");
        assert!(!page.contains(['*', '?', '(', '[']), "{page}");
    }
}

#[test]
fn a_path_is_a_page_as_the_router_reads_it() {
    for path in [
        "/",
        "/room/r_1",
        "/room/r_1/",
        "/ROOM/r_1/Lighting",
        "/settings",
        "/settings/networks",
        "/settings/networks/zigbee",
        "/settings/networks/zeesm/n_1",
        "/automation/rules/new",
        "/energy",
        "/energy/electricity",
        "/oauth/authorize",
    ] {
        assert!(is_page(path), "{path}");
    }
    for path in [
        "//",
        "/nothing",
        "/room",
        "/room/",
        "/room//lighting",
        "/room/r_1//",
        "/room/r_1/nothing",
        "/homes/move-in",
        "/sign-in",
        "/settings/networks/zeesm/n_1/more",
        "/energy/electricity/more",
        "room/r_1",
    ] {
        assert!(!is_page(path), "{path}");
    }
}

#[tokio::test]
async fn a_path_the_web_ui_has_no_page_at_is_not_found() {
    let h = served().await;
    let c = &h.core;
    // A page of the app opened directly is the app's page.
    let page = std::fs::read_to_string(INDEX_HTML).unwrap();
    for path in [
        "/move-in",
        "/room/r_1/lighting",
        "/settings/networks/zigbee",
        "/networks",
    ] {
        let r = get(c, path).await;
        assert_eq!(r.status(), StatusCode::OK, "{path}");
        stays_out(path, &r);
        assert_eq!(text(r).await, page, "{path}");
    }
    // Any other path, from the home's network and through the relay.
    let away = SocketAddr::from(([203, 0, 113, 7], 50_000));
    for path in [
        "/nothing",
        "/anything/at/all",
        "/homes/move-in",
        "/room",
        "/wp-login.php",
    ] {
        let r = get(c, path).await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND, "{path}");
        stays_out(path, &r);
        assert!(text(r).await.is_empty(), "{path}");
        let req = Request::builder()
            .uri(path)
            .header(
                header::USER_AGENT,
                "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0",
            )
            .extension(Relayed {
                remote: away,
                post_quantum: true,
            })
            .body(Body::empty())
            .unwrap();
        let r = tower::ServiceExt::oneshot(crate::app(c.clone()), req)
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::NOT_FOUND, "{path} through the relay");
        stays_out(path, &r);
    }
    // Where the web UI is not installed: its note at a page of the app, 404
    // at every other path.
    let bare = home().await;
    let r = get(&bare.core, "/settings").await;
    assert_eq!(r.status(), StatusCode::OK);
    assert!(text(r).await.contains(&meta()));
    for path in ["/nothing/at/all", "/assets/nothing.js", "/favicon.ico"] {
        let r = get(&bare.core, path).await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND, "{path} without the web UI");
        stays_out(path, &r);
    }
}

#[tokio::test]
async fn robots_txt_answers_anyone_and_no_file_replaces_it() {
    // The UI's folder holds a robots.txt that lets crawlers in: the core's answers.
    let h = served().await;
    let r = get(&h.core, "/robots.txt").await;
    assert_eq!(r.status(), StatusCode::OK);
    stays_out("/robots.txt", &r);
    assert_eq!(
        r.headers().get(header::CONTENT_TYPE),
        Some(&HeaderValue::from_static("text/plain; charset=utf-8"))
    );
    assert_eq!(
        text(r).await,
        "User-agent: *\nDisallow: /\n\nUser-agent: __usage_ai-training\nDisallow: /\n"
    );
    let r = ask(&h.core, Method::HEAD, "/robots.txt", Body::empty()).await;
    assert_eq!(r.status(), StatusCode::OK);
    stays_out("HEAD /robots.txt", &r);
    // Without the web UI's files too.
    let bare = home().await;
    let r = get(&bare.core, "/robots.txt").await;
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(text(r).await, ROBOTS_TXT);
}

#[tokio::test]
async fn the_pages_say_it_themselves() {
    // The web UI's page, as the repository holds it and as it is served.
    let page = std::fs::read_to_string(INDEX_HTML).unwrap();
    assert!(page.contains(&meta()), "ui/index.html: {page}");
    let h = served().await;
    let r = get(&h.core, "/").await;
    assert_eq!(
        r.headers().get(header::CONTENT_TYPE),
        Some(&HeaderValue::from_static("text/html; charset=utf-8"))
    );
    assert!(text(r).await.contains(&meta()));
    // The page shown where the web UI is not installed.
    let bare = home().await;
    let r = get(&bare.core, "/").await;
    assert_eq!(r.status(), StatusCode::OK);
    stays_out("the page without the web UI", &r);
    assert!(text(r).await.contains(&meta()));
}

#[tokio::test]
async fn an_answer_cannot_let_search_engines_in() {
    let mut r = Response::new(Body::empty());
    r.headers_mut()
        .append("x-robots-tag", HeaderValue::from_static("all"));
    r.headers_mut()
        .append("x-robots-tag", HeaderValue::from_static("index, follow"));
    let r = super::headers(r).await;
    stays_out("an answer that set the header itself", &r);
}

#[tokio::test]
async fn the_event_connections_handshake_says_it() {
    let h = home().await;
    let amy = person(&h.core, "amy", Rights::administrator()).await;
    let cookie = session(&h.core, &amy);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = crate::app(h.core.clone());
    tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            axum::ServiceExt::<axum::extract::Request>::into_make_service_with_connect_info::<SocketAddr>(
                app,
            ),
        )
        .await;
    });
    let mut req = format!("ws://{addr}/ws/v1/events").into_client_request().unwrap();
    req.headers_mut()
        .insert("cookie", format!("{COOKIE}={cookie}").parse().unwrap());
    let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let (_ws, answer) = tokio_tungstenite::client_async(req, stream).await.unwrap();
    assert_eq!(answer.status(), StatusCode::SWITCHING_PROTOCOLS);
    let all: Vec<_> = answer.headers().get_all("x-robots-tag").iter().collect();
    assert_eq!(all, [ROBOTS_TAG]);
}

/// The web UI's texts as they are installed: one file a language
/// (`ui/scripts/pack.mjs`), from which each text is sent as if it stood in
/// its folder, compressed or not as the browser takes it.
#[tokio::test]
async fn a_text_comes_out_of_its_languages_one_file() {
    let h = served().await;
    let texts = h.dir.join("ui").join("assets").join("texts");
    std::fs::create_dir_all(&texts).unwrap();
    let (first, second) = ("{\"a\":\"Übersicht\"}", "{\"b\":\"Zurück\"}");
    let (one, two) = (
        crate::maps::gzip(first.as_bytes()),
        crate::maps::gzip(second.as_bytes()),
    );
    let mut pack = format!(
        "{{\"main-1.json\":[0,{}],\"pages.Add-2.json\":[{},{}],\"far.json\":[99999,10]}}\n",
        one.len(),
        one.len(),
        two.len()
    )
    .into_bytes();
    pack.extend(one.iter().chain(&two));
    std::fs::write(texts.join("sr-Latn.pack"), pack).unwrap();
    for (file, text) in [("main-1.json", first), ("pages.Add-2.json", second)] {
        let path = format!("/assets/texts/sr-Latn/{file}");
        for takes in ["gzip, br", "identity"] {
            let req = Request::builder()
                .uri(&path)
                .header(header::ACCEPT_ENCODING, takes)
                .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 50_000))))
                .body(Body::empty())
                .unwrap();
            let r = tower::ServiceExt::oneshot(crate::app(h.core.clone()), req)
                .await
                .unwrap();
            assert_eq!(r.status(), StatusCode::OK, "{path}");
            assert_eq!(r.headers()[header::CONTENT_TYPE], "application/json");
            assert!(
                r.headers()[header::CACHE_CONTROL]
                    .to_str()
                    .unwrap()
                    .contains("immutable")
            );
            let compressed = r
                .headers()
                .get(header::CONTENT_ENCODING)
                .is_some_and(|e| e == "gzip");
            assert_eq!(compressed, takes != "identity");
            let bytes = axum::body::to_bytes(r.into_body(), usize::MAX).await.unwrap();
            let said = if compressed {
                super::unpacked(&bytes).unwrap()
            } else {
                bytes.to_vec()
            };
            assert_eq!(String::from_utf8(said).unwrap(), text);
        }
    }
    for path in [
        "/assets/texts/sr-Latn/none.json",
        "/assets/texts/sr-Latn/far.json",
        "/assets/texts/de/main-1.json",
        "/assets/texts/sr-Latn",
        "/assets/texts/../texts/sr-Latn/main-1.json",
    ] {
        assert_eq!(get(&h.core, path).await.status(), StatusCode::NOT_FOUND, "{path}");
    }
}
