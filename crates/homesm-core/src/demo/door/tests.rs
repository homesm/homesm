#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::SocketAddr;
use std::path::Path;

use axum::extract::ConnectInfo;
use futures_util::StreamExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use super::*;
use crate::core::Config;

/// Made up here, for these tests alone.
const KEY: &str = "00112233445566778899aabbccddeeff0123456789abcdeffedcba9876543210";
const SITE: &str = "https://site.example";

struct Home {
    core: Arc<Core>,
    /// The service the program serves, made once: some tests ask it thousands of times.
    app: tower::util::BoxCloneService<Request, Response, std::convert::Infallible>,
    dir: PathBuf,
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn new_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("homesm-door-{}", homesm_base::ids::random(8)));
    std::fs::create_dir_all(dir.join("ui/assets")).unwrap();
    std::fs::write(dir.join("ui/index.html"), "<title>the app itself</title>").unwrap();
    std::fs::write(dir.join("ui/assets/app-abc123.js"), "the app's code").unwrap();
    dir
}

fn file(dir: &Path, text: &str) -> PathBuf {
    let f = dir.join("door");
    std::fs::write(&f, text).unwrap();
    f
}

async fn open(dir: PathBuf, door: Option<Door>) -> Home {
    let cfg = Config {
        data_dir: dir.clone(),
        runtime_dir: dir.join("run"),
        listen: "127.0.0.1:0".into(),
        link_listen: None,
        ui_dir: Some(dir.join("ui")),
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
    };
    let core = Core::open_demo(cfg, door, None).await.unwrap();
    {
        let mut m = lock(&core.model);
        m.meta.name = "The Secret Home".into();
        m.meta.setup_done = true;
    }
    let amy = crate::api::tests::person(&core, "amy", crate::model::Rights::administrator()).await;
    super::super::adopt(&core, core.demo.as_ref().unwrap(), &amy)
        .await
        .unwrap();
    let app = tower::util::BoxCloneService::new(crate::app(core.clone()));
    Home { core, app, dir }
}

async fn public() -> Home {
    open(new_dir(), Door::new(&Opens::WithWork, &[SITE.into()]).unwrap()).await
}

/// A page with a password or without one, and nothing more to say.
fn asks(password: bool) -> Asks {
    Asks {
        password,
        ..Asks::default()
    }
}

/// A preview with this text in its key's file.
async fn preview_of(key: &str) -> Home {
    let dir = new_dir();
    let f = file(&dir, key);
    open(dir, Door::new(&Opens::WithPassword(f), &[SITE.into()]).unwrap()).await
}

async fn preview() -> Home {
    preview_of(KEY).await
}

fn door(h: &Home) -> &Door {
    h.core.demo.as_ref().unwrap().door.as_ref().unwrap()
}

/// This week's password of a preview.
fn word(h: &Home) -> String {
    door(h).secret.as_ref().unwrap().password(machine_ms()).unwrap().0
}

/// A challenge of little work, signed by the door, and its numbers.
fn easy(d: &Door) -> (String, Vec<u32>) {
    let text = Ticket::challenge(machine_ms(), 1)
        .unwrap()
        .text(&d.challenges)
        .unwrap();
    let numbers = work(&text, 1);
    (text, numbers)
}

struct Got {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}

impl Got {
    fn json(&self) -> Json {
        serde_json::from_str(&self.body).unwrap_or(Json::Null)
    }
    fn code(&self) -> String {
        self.json()["error"]["code"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }
    fn closed(&self) -> bool {
        self.status == StatusCode::FORBIDDEN && self.code() == CODE
    }
    fn header(&self, name: &str) -> &str {
        self.headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
    }
}

async fn ask_from(
    h: &Home,
    peer: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Got {
    let peer: SocketAddr = format!("{peer}:50000").parse().unwrap();
    let mut b = Request::builder()
        .method(method)
        .uri(path)
        .extension(ConnectInfo(peer));
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let r = tower::ServiceExt::oneshot(
        h.app.clone(),
        b.body(axum::body::Body::from(body.to_owned())).unwrap(),
    )
    .await
    .unwrap();
    let (status, headers) = (r.status(), r.headers().clone());
    let bytes = to_bytes(r.into_body(), usize::MAX).await.unwrap();
    Got {
        status,
        headers,
        body: String::from_utf8_lossy(&bytes).into_owned(),
    }
}

async fn ask(h: &Home, method: &str, path: &str, headers: &[(&str, &str)]) -> Got {
    ask_from(h, "203.0.113.9", method, path, headers, "").await
}

/// The numbers that solve a challenge, as the page's script finds them.
fn work(challenge: &str, bits: u8) -> Vec<u32> {
    let start = Sha256::new_with_prefix(challenge.as_bytes());
    (0u32..)
        .filter(|n| {
            let h = start.clone().chain_update(format!("{n:08x}")).finalize();
            u32::from_be_bytes([h[0], h[1], h[2], h[3]]).leading_zeros() >= u32::from(bits)
        })
        .take(NUMBERS)
        .collect()
}

/// A challenge as a browser gets it, solved.
async fn solved(h: &Home) -> (String, Vec<u32>) {
    let c = ask(h, "GET", PATH, &[]).await.json();
    let text = c["challenge"].as_str().unwrap().to_owned();
    let numbers = work(&text, u8::try_from(c["zero_bits"].as_u64().unwrap()).unwrap());
    (text, numbers)
}

/// Whether an answer says anything to a page of another site.
fn across(got: &Got) -> bool {
    got.headers
        .keys()
        .any(|k| k.as_str().starts_with("access-control-"))
}

const JSON: (&str, &str) = ("content-type", "application/json");

async fn hand_in(h: &Home, answer: Json) -> Got {
    ask_from(h, "203.0.113.9", "POST", PATH, &[JSON], &answer.to_string()).await
}

/// One full way in; the `Cookie` a browser sends from then on.
async fn enter(h: &Home) -> String {
    let (challenge, numbers) = solved(h).await;
    let mut answer = json!({ "challenge": challenge, "numbers": numbers });
    if door(h).secret.is_some() {
        answer["password"] = word(h).into();
    }
    let got = hand_in(h, answer).await;
    assert_eq!(got.status, StatusCode::NO_CONTENT, "{}", got.body);
    got.header("set-cookie").split(';').next().unwrap().to_owned()
}

/// Every address there is, each with something in its places: the
/// contract's, the literal routes in the core's sources (what the contract
/// does not list), the app's pages and files, and some that do not exist.
fn addresses() -> Vec<String> {
    let mut all: BTreeSet<String> = BTreeSet::new();
    let yaml = include_str!("../../../../../contracts/api/openapi.yaml");
    all.extend(
        yaml.lines()
            .filter_map(|l| l.strip_prefix("  /")?.strip_suffix(':'))
            .map(|p| format!("/api/v1/{p}")),
    );
    assert!(all.len() > 250, "{}", all.len());
    fn read(dir: &Path, all: &mut BTreeSet<String>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                read(&p, all);
            } else if p.extension().is_some_and(|x| x == "rs") {
                let text = std::fs::read_to_string(&p).unwrap();
                for start in [".route(", ".nest(", ".route_service("] {
                    for part in text.split(start).skip(1) {
                        let path = part
                            .trim_start()
                            .strip_prefix('"')
                            .and_then(|r| r.split('"').next());
                        if let Some(path) = path.filter(|p| p.starts_with('/')) {
                            all.insert(path.to_owned());
                            all.insert(format!("/api/v1{path}"));
                        }
                    }
                }
            }
        }
    }
    let before = all.len();
    read(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut all);
    assert!(all.len() > before + 50, "{before}, {}", all.len());
    all.extend(
        [
            "/",
            "/assets/app-abc123.js",
            "/index.html",
            "/manifest.webmanifest",
            "/sw.js",
            "/favicon.ico",
            "/.well-known/oauth-protected-resource",
            "/.well-known/oauth-authorization-server",
            "/.well-known/security.txt",
            "/ws",
            "/ws/v1/events",
            "/mcp",
            "/mcp/v1",
            "/api",
            "/api/v1",
            "/api/v1/health/",
            "/api/v1/health/more",
            "/api/v1/homes/p_home/api/health",
            "/API/v1/health",
            "//api/v1/health",
            "/api/v1/./health",
            "/api/v1/%68ealth",
            "/api/v1/demo",
            "/api/v1/demo/door/",
            "/api/v1/demo/door/password/",
            "/api/v1/demo/cities?q=vienna",
            "/api/v1/demo/cities/",
            "/robots.txt/",
            "/Robots.txt",
            "/robots%2etxt",
            "/nothing/there",
        ]
        .map(str::to_owned),
    );
    // Something in the place of each `{id}` and `{*rest}`.
    let filled = |p: &String| {
        let mut out = String::new();
        let mut rest = p.as_str();
        while let Some((before, after)) = rest.split_once('{') {
            out.push_str(before);
            out.push('x');
            rest = after.split_once('}').map_or("", |(_, r)| r);
        }
        out + rest
    };
    all.iter()
        .map(filled)
        .filter(|p| !["/api/v1/health", "/robots.txt", PATH, PASSWORD_PATH].contains(&p.as_str()))
        .collect()
}

#[tokio::test]
async fn nothing_is_open_without_a_pass() {
    for h in [public().await, preview().await] {
        let all = addresses();
        for path in &all {
            for method in [
                "GET", "HEAD", "OPTIONS", "POST", "PUT", "PATCH", "DELETE", "PROPFIND",
            ] {
                let got = ask(&h, method, path, &[]).await;
                assert_eq!(got.status, StatusCode::FORBIDDEN, "{method} {path}");
                assert!(!got.body.contains("Secret"), "{method} {path}: {}", got.body);
                assert_eq!(got.header("cache-control"), "no-store", "{method} {path}");
                assert!(got.header("x-robots-tag").contains("noindex"));
                assert_eq!(got.header("www-authenticate"), "", "{path}");
                assert_eq!(got.header("set-cookie"), "", "{path}");
                assert!(!across(&got), "{method} {path}");
                if method != "HEAD" {
                    assert_eq!(got.code(), CODE, "{method} {path}");
                }
            }
            // A page's request: the door's page outside the API, at every
            // address the same but for its challenge.
            let got = ask(&h, "GET", path, &[("sec-fetch-mode", "navigate")]).await;
            assert_eq!(got.status, StatusCode::FORBIDDEN, "{path}");
            let lower = path.starts_with("/api") || path.starts_with("/ws") || path.starts_with("/mcp");
            assert_eq!(got.code() == CODE, lower, "{path}");
            assert_eq!(got.body.contains("id=\"door\""), !lower, "{path}");
            assert!(!got.body.contains("the app") && !got.body.contains("Secret"));
        }
        // Nothing a request says of itself opens it.
        for headers in [
            [("cookie", "homesm_demo_pass=")],
            [("cookie", "homesm_demo_as=u_amy")],
            [("cookie", "homesm_session=x")],
            [("authorization", "Bearer x")],
            [("authorization", "Basic YTpi")],
            [("x-forwarded-for", "127.0.0.1")],
            [("x-forwarded-uri", "/robots.txt")],
            [("x-original-url", "/robots.txt")],
            [("x-http-method-override", "GET")],
            [("host", "localhost")],
            [("origin", "http://localhost")],
            [("origin", SITE)],
            [("sec-fetch-mode", "websocket")],
        ] {
            for path in ["/api/v1/devices", "/ws/v1/events", "/assets/app-abc123.js", "/"] {
                assert!(
                    ask(&h, "GET", path, &headers).await.closed(),
                    "{path} {headers:?}"
                );
            }
        }
    }
}

#[tokio::test]
async fn what_is_open_says_nothing() {
    let h = preview().await;
    let robots = ask(&h, "GET", "/robots.txt", &[]).await;
    assert_eq!(robots.status, StatusCode::OK);
    assert!(robots.body.contains("Disallow: /"));
    let health = ask(&h, "GET", "/api/v1/health", &[]).await;
    assert_eq!(health.status, StatusCode::OK);
    assert_eq!(health.json(), json!({ "status": "ok", "demo": true }));
    assert_eq!(
        ask(&h, "HEAD", "/api/v1/health", &[]).await.status,
        StatusCode::OK
    );
    for method in ["POST", "OPTIONS", "DELETE"] {
        for path in ["/robots.txt", "/api/v1/health"] {
            assert!(ask(&h, method, path, &[]).await.closed(), "{method} {path}");
        }
    }
    let state = ask(&h, "GET", PATH, &[]).await;
    assert_eq!(state.header("cache-control"), "no-store");
    let keys: BTreeSet<String> = state.json().as_object().unwrap().keys().cloned().collect();
    assert_eq!(
        keys.iter().collect::<Vec<_>>(),
        ["challenge", "numbers", "open", "password", "valid_s", "zero_bits"]
    );
    for method in ["PUT", "DELETE", "OPTIONS", "PATCH"] {
        for path in [PATH, PASSWORD_PATH] {
            assert!(ask(&h, method, path, &[]).await.closed(), "{method} {path}");
        }
    }
    assert!(ask(&h, "GET", PASSWORD_PATH, &[]).await.closed());
}

#[tokio::test]
async fn a_known_crawler_is_given_no_work_and_nothing_for_a_pass() {
    let h = public().await;
    let pass = enter(&h).await;
    for bot in [
        "Mozilla/5.0 (compatible; GPTBot/1.2)",
        "Googlebot/2.1",
        "Claude-User/1.0",
    ] {
        for cookie in ["", pass.as_str()] {
            let headers = [
                ("user-agent", bot),
                ("accept", "text/html"),
                ("sec-fetch-mode", "navigate"),
                ("origin", SITE),
                ("cookie", cookie),
            ];
            for (method, path) in [
                ("GET", "/"),
                ("GET", PATH),
                ("POST", PATH),
                ("POST", PASSWORD_PATH),
                ("GET", "/api/v1/devices"),
            ] {
                let got = ask(&h, method, path, &headers).await;
                assert_eq!(got.status, StatusCode::FORBIDDEN, "{bot} {method} {path}");
                assert_eq!(got.code(), "forbidden", "{bot} {method} {path}");
                assert!(!across(&got), "{bot} {method} {path}");
            }
            let robots = ask(&h, "GET", "/robots.txt", &headers).await;
            assert_eq!(robots.status, StatusCode::OK, "{bot}");
        }
    }
}

#[tokio::test]
async fn the_page_is_whole_and_tells_nothing_of_the_home() {
    for (h, password) in [(public().await, false), (preview().await, true)] {
        let mut seen = BTreeSet::new();
        for lang in ["en", "de-AT,de;q=0.9", "it", "pl,en;q=0.5", "xx", ""] {
            let got = ask(
                &h,
                "GET",
                "/settings",
                &[
                    ("accept", "text/html,application/xhtml+xml"),
                    ("accept-language", lang),
                ],
            )
            .await;
            assert_eq!(got.status, StatusCode::FORBIDDEN);
            assert_eq!(got.header("content-type"), "text/html; charset=utf-8");
            assert_eq!(got.header("cache-control"), "no-store");
            let page = &got.body;
            assert!(page.len() < 30 * 1024, "{}", page.len());
            assert!(!page.contains("{{"), "{lang}: {page}");
            assert!(page.contains("name=\"robots\"") && page.contains("<noscript>"));
            assert_eq!(page.contains("<input"), password);
            // The way to the website that shows the password, in the page's
            // own language; only where one is needed.
            let folder = match lang.get(..2) {
                Some(l @ ("de" | "it" | "pl")) => format!("/{l}"),
                _ => String::new(),
            };
            let link = format!("href=\"{SITE}{folder}/demo/#open\"");
            assert_eq!(page.contains(&link), password, "{lang}");
            assert_eq!(page.matches("https://").count(), usize::from(password));
            assert!(!password || page.contains(" site.example"), "{lang}");
            assert!(!password || !page.contains(&word(&h)), "{lang}");
            // The version, and the day it was made as every script can read it.
            assert!(page.contains(env!("CARGO_PKG_VERSION")), "{lang}");
            let day = page
                .split_once("<time id=\"built\">")
                .unwrap()
                .1
                .get(..17)
                .unwrap();
            assert!(day.starts_with("20") && day.ends_with("</time>"), "{lang}: {day}");
            assert!(!page.contains("class=\"pill"), "{lang}");
            // No list of cities beside this demo's story: nothing asks for one.
            assert!(
                !page.contains("id=\"city\"") && !page.contains("GeoNames"),
                "{lang}"
            );
            // What it says of its data stands in the page itself, so it is
            // read without JavaScript too.
            assert_eq!(page.matches("NanoBanana3").count(), 1, "{lang}");
            for secret in [KEY, "Secret", "u_amy", "http://", "value="] {
                assert!(
                    !page.contains(secret) || secret == "http://" && page.contains("http://www.w3.org"),
                    "{lang}: {secret}"
                );
            }
            // The policy lets its own two blocks run, as they are sent.
            let policy = got.header("content-security-policy");
            assert!(policy.starts_with("default-src 'none'; "), "{policy}");
            assert!(!policy.contains("unsafe"), "{policy}");
            for (open, close) in [("<style>", "</style>"), ("<script>", "</script>")] {
                assert_eq!(page.matches(open).count(), 1, "{open}");
                let block = page
                    .split_once(open)
                    .and_then(|(_, r)| r.split_once(close))
                    .unwrap()
                    .0;
                let hash = STANDARD.encode(Sha256::digest(block.as_bytes()));
                assert!(policy.contains(&format!("'sha256-{hash}'")), "{open}");
            }
            // The door's state within it is JSON with a challenge of its own.
            let state = page
                .split_once("id=\"door\">")
                .and_then(|(_, r)| r.split_once("</script>"))
                .unwrap()
                .0;
            let state: Json = serde_json::from_str(state).unwrap();
            assert_eq!(state["password"], password);
            assert!(state["texts"].as_object().unwrap().values().all(|t| t != ""));
            assert!(seen.insert(state["challenge"].as_str().unwrap().to_owned()));
        }
        assert!(
            ask(&h, "HEAD", "/", &[("sec-fetch-mode", "navigate")])
                .await
                .status
                == StatusCode::FORBIDDEN
        );
        // A page asked for by a script is a file to it, not a page.
        assert!(
            ask(
                &h,
                "GET",
                "/",
                &[("sec-fetch-mode", "cors"), ("accept", "text/html")]
            )
            .await
            .closed()
        );
    }
}

/// The language chosen on the page goes before the browser's, and the page
/// offers every language of the app.
#[tokio::test]
async fn the_page_speaks_the_language_chosen_on_it() {
    let h = preview().await;
    for (browser, chosen, spoken) in [
        ("pl", "", "pl"),
        ("xx", "", "en"),
        ("pl", "homesm_demo_lang=de", "de"),
        ("", "a=b; homesm_demo_lang=it", "it"),
        ("de", "homesm_demo_lang=xx", "de"),
        ("de", "homesm_demo_lang=\"><script>", "de"),
        ("de", "homesm_demo_lang=", "de"),
    ] {
        let got = ask(
            &h,
            "GET",
            "/",
            &[
                ("accept", "text/html"),
                ("accept-language", browser),
                ("cookie", chosen),
            ],
        )
        .await;
        let page = &got.body;
        assert_eq!(got.status, StatusCode::FORBIDDEN);
        assert!(
            page.contains(&format!("<html lang=\"{spoken}\">")),
            "{chosen}: {page}"
        );
        assert_eq!(page.matches(" selected>").count(), 1, "{chosen}");
        assert!(
            page.contains(&format!("<option lang=\"{spoken}\" selected>")),
            "{chosen}"
        );
        for l in LANGUAGES {
            assert_eq!(page.matches(&format!("<option lang=\"{l}\"")).count(), 1, "{l}");
        }
    }
    let html = Page::new(None).unwrap().html("en", &asks(false), json!({}));
    assert!(!html.contains("<select"));
    // The web app opens in it: both keep it under one name.
    let app = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../ui/src/text/own.ts"));
    assert!(app.contains("const LANG = 'homesm.lang';") && SCRIPT.contains("const STORE = 'homesm.lang';"));
}

#[test]
fn the_page_is_whole_in_every_language() {
    let page = Page::new(Some(SITE.into())).unwrap();
    let mut names = BTreeSet::new();
    for (lang, name) in languages() {
        assert!(names.insert(name), "{lang}");
        for password in [true, false] {
            let html = page.html(lang, &asks(password), json!({}));
            assert!(!html.contains("{{") && !html.contains("></p>\n</main>"), "{lang}");
            assert!(html.contains(&format!("<html lang=\"{lang}\">")), "{lang}");
        }
        // The website's folders are in lower case.
        let folder = match lang {
            "en" => String::new(),
            l => format!("/{}", l.to_lowercase()),
        };
        assert!(
            page.html(lang, &asks(true), json!({}))
                .contains(&format!("{SITE}{folder}/demo/")),
            "{lang}"
        );
    }
    assert_eq!(names.len(), LANGUAGES.len());
    assert_eq!(languages()[0], ("en", "English"));
    let page = Page::new(None).unwrap();
    // With no website to lead to, the page asks for the password alone.
    let html = page.html("en", &asks(true), json!({}));
    assert!(html.contains("<input") && !html.contains("<a "));
}

#[tokio::test]
async fn the_work_opens_the_demo() {
    let h = public().await;
    let (challenge, numbers) = solved(&h).await;
    let answer = json!({ "challenge": challenge, "numbers": numbers });
    let got = hand_in(&h, answer.clone()).await;
    assert_eq!((got.status, got.body.as_str()), (StatusCode::NO_CONTENT, ""));
    let cookie = got.header("set-cookie").to_owned();
    for part in ["Path=/", "Max-Age=43200", "HttpOnly", "SameSite=Lax", "Secure"] {
        assert!(cookie.split("; ").any(|p| p == part), "{cookie}");
    }
    let pass = cookie.split(';').next().unwrap().to_owned();
    // The same answer opens nothing twice, however often it comes.
    for _ in 0..2 {
        let again = hand_in(&h, answer.clone()).await;
        assert!(again.closed() && again.header("set-cookie").is_empty());
    }
    let with = [("cookie", pass.as_str())];
    let app = ask(&h, "GET", "/", &[with[0], ("sec-fetch-mode", "navigate")]).await;
    assert_eq!(app.status, StatusCode::OK);
    assert!(app.body.contains("the app itself"));
    // A file of the app is kept by the browser, by nothing on the way.
    let asset = ask(&h, "GET", "/assets/app-abc123.js", &with).await;
    assert_eq!(
        (asset.status, asset.body.as_str()),
        (StatusCode::OK, "the app's code")
    );
    let kept = asset.header("cache-control");
    assert!(kept.contains("private") && !kept.contains("public"), "{kept}");
    assert_eq!(
        ask(&h, "GET", "/api/v1/devices", &with).await.status,
        StatusCode::OK
    );
    assert_eq!(ask(&h, "GET", PATH, &with).await.json(), json!({ "open": true }));
    // Beside other cookies, and one of the same name that is none.
    let many = format!("a=b; {PASS}=x; {pass}; homesm_demo_as=u_amy");
    let got = ask(&h, "GET", "/api/v1/session", &[("cookie", &many)]).await;
    assert_eq!(got.status, StatusCode::OK);
    // The demo's own rule still holds behind it.
    assert_eq!(
        ask(&h, "DELETE", "/api/v1/people/u_amy", &with).await.code(),
        "not_in_demo"
    );
    // Over plain http a browser would not keep a Secure cookie.
    let (challenge, numbers) = solved(&h).await;
    let got = ask_from(
        &h,
        "127.0.0.1",
        "POST",
        PATH,
        &[JSON, ("origin", "http://localhost:8080")],
        &json!({ "challenge": challenge, "numbers": numbers }).to_string(),
    )
    .await;
    assert_eq!(got.status, StatusCode::NO_CONTENT);
    assert!(!got.header("set-cookie").contains("Secure"));
}

#[tokio::test]
async fn an_answer_that_is_none_opens_nothing() {
    let h = public().await;
    let (challenge, numbers) = solved(&h).await;
    let with = |numbers: &[u32]| json!({ "challenge": challenge, "numbers": numbers });
    let mut turned = numbers.clone();
    turned.reverse();
    let mut wrong = numbers.clone();
    wrong[0] = if wrong[0] > 0 { wrong[0] - 1 } else { 1 };
    let mut more = numbers.clone();
    more.push(more[NUMBERS - 1] + 1);
    for numbers in [
        Vec::new(),
        vec![numbers[0]],
        vec![numbers[0]; NUMBERS],
        numbers[1..].to_vec(),
        turned,
        wrong,
        more,
    ] {
        assert!(hand_in(&h, with(&numbers)).await.closed(), "{numbers:?}");
    }
    // One bit of the challenge changed, anywhere in it: another's signature.
    let raw = URL_SAFE_NO_PAD.decode(&challenge).unwrap();
    for i in 0..raw.len() {
        let mut other = raw.clone();
        other[i] ^= 1;
        assert!(Ticket::read(&URL_SAFE_NO_PAD.encode(&other), &door(&h).challenges).is_none());
    }
    // One of another door: another key.
    let other = public().await;
    let (theirs, solved_there) = solved(&other).await;
    let got = hand_in(&h, json!({ "challenge": theirs, "numbers": solved_there })).await;
    assert!(got.closed());
    // Not JSON's type, too long, no answer at all.
    let right = with(&numbers).to_string();
    for (headers, body) in [
        (vec![], right.clone()),
        (vec![("content-type", "text/plain")], right.clone()),
        (
            vec![("content-type", "application/x-www-form-urlencoded")],
            right.clone(),
        ),
        (vec![JSON], String::new()),
        (vec![JSON], "{}".into()),
        (vec![JSON], "[1,2".into()),
        (vec![JSON], format!("{right}{}", " ".repeat(MAX_BODY))),
        (vec![JSON], with(&numbers).to_string().replace("[", "[-1,")),
    ] {
        let got = ask_from(&h, "203.0.113.9", "POST", PATH, &headers, &body).await;
        assert!(
            matches!(
                got.status,
                StatusCode::BAD_REQUEST | StatusCode::PAYLOAD_TOO_LARGE
            ),
            "{headers:?} {}",
            got.status
        );
        assert!(got.header("set-cookie").is_empty());
    }
    // None of it used the challenge up: whoever solved it still gets in.
    assert_eq!(hand_in(&h, with(&numbers)).await.status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn an_old_challenge_and_an_old_pass_are_none() {
    let h = public().await;
    let d = door(&h);
    let now = machine_ms();
    for (at, good) in [
        (now, true),
        (now - CHALLENGE_MS + 5_000, true),
        (now - CHALLENGE_MS - 1, false),
        (now + CHALLENGE_MS + 60_000, false),
        (0, false),
        (i64::MIN / 4, false),
        (i64::MAX / 4, false),
    ] {
        let text = Ticket::challenge(at, 4).unwrap().text(&d.challenges).unwrap();
        let got = hand_in(&h, json!({ "challenge": text, "numbers": work(&text, 4) })).await;
        assert_eq!(got.status == StatusCode::NO_CONTENT, good, "{at}");
    }
    let opens = |text: String| {
        let headers = HeaderMap::from_iter([(
            header::COOKIE,
            HeaderValue::from_str(&format!("{PASS}={text}")).unwrap(),
        )]);
        d.pass(&headers, now).is_some()
    };
    let pass = |ends: i64, key: &Key| Ticket::pass(ends).unwrap().text(key).unwrap();
    assert!(opens(pass(now + 1_000, &d.passes)));
    assert!(opens(pass(now + PASS_MS, &d.passes)));
    assert!(!opens(pass(now - 1, &d.passes)));
    // Longer than any is given for: made while a clock was wrong.
    assert!(!opens(pass(now + PASS_MS + 1, &d.passes)));
    // A challenge is no pass, though its moment would do.
    assert!(!opens(pass(now + 1_000, &d.challenges)));
    assert!(!opens(pass(now + 1_000, &[0; 32])));
    // Written another way it is another text: one ticket, one text.
    let good = pass(now + 1_000, &d.passes);
    assert!(!opens(format!("{good}=")) && !opens(format!("{good}A")) && !opens(good[1..].into()));
    assert!(!opens(String::new()));
}

#[test]
fn a_flood_makes_no_challenge_count_twice() {
    let mut used = Used::default();
    let now = 1_800_000_000_000;
    let first = Ticket::challenge(now, 17).unwrap();
    assert!(used.take(now, first) && !used.take(now, first));
    assert_eq!(used.bits(now), ZERO_BITS);
    let mut dearest = 0;
    for i in 0..(MAX_USED as i64 * 2) {
        assert!(used.take(now + 1 + i, Ticket::challenge(now + 1 + i, 17).unwrap()));
        dearest = dearest.max(used.bits(now + 1 + i));
        assert!(used.there.len() <= MAX_USED);
    }
    assert_eq!(dearest, ZERO_BITS + 2);
    // The first was forgotten for others; it still counts no second time.
    assert!(!used.there.contains(&first));
    assert!(!used.take(now + 10_000, first));
    // Some minutes later all is as before.
    let later = now + 20_000 + CHALLENGE_MS;
    assert_eq!(used.bits(later), ZERO_BITS);
    assert!(used.there.is_empty());
    assert!(used.take(later, Ticket::challenge(later, 17).unwrap()));
}

#[tokio::test]
async fn asking_makes_the_work_dearer_for_nobody() {
    let h = public().await;
    for _ in 0..FOUR_TIMES_FROM {
        ask(&h, "GET", PATH, &[]).await;
    }
    let state = ask(&h, "GET", PATH, &[]).await.json();
    assert_eq!(state["zero_bits"], u64::from(ZERO_BITS));
    // The work asked for is signed: less of it on a dear challenge is none.
    let d = door(&h);
    let dear = Ticket::challenge(machine_ms(), 12)
        .unwrap()
        .text(&d.challenges)
        .unwrap();
    let little = work(&dear, 4);
    assert!(!solves(&dear, 12, &little));
    assert!(
        hand_in(&h, json!({ "challenge": dear, "numbers": little }))
            .await
            .closed()
    );
}

/// The same work by the script of the door's page and by the website's: a
/// vector for each to be tried with.
#[test]
fn the_work_is_what_the_pages_do() {
    let challenge = "AAABm3Yx2oARg0m1Jm0fF1wC7m3s0w9sQb4mJ3m0Wq8Zc1u5rJ2kT7eV6yXaPnLd";
    for (bits, numbers) in [
        (
            17,
            [38467, 43372, 80380, 97381, 137_783, 163_853, 208_939, 227_673],
        ),
        (10, [146, 1174, 1643, 3366, 3537, 3993, 5027, 5345]),
    ] {
        assert_eq!(work(challenge, bits), numbers);
        assert!(solves(challenge, bits, &numbers));
    }
}

#[tokio::test]
async fn a_preview_asks_for_this_weeks_password() {
    let h = preview().await;
    let word = word(&h);
    // Without the work the password is not even looked at.
    let got = hand_in(&h, json!({ "challenge": "x", "numbers": [], "password": word })).await;
    assert!(got.closed());
    for password in ["maple", "", KEY, &word[1..], &format!("{word}0")] {
        let (challenge, numbers) = solved(&h).await;
        let answer =
            |password: &str| json!({ "challenge": challenge, "numbers": numbers, "password": password });
        let got = hand_in(&h, answer(password)).await;
        assert_eq!(
            (got.status, got.code().as_str()),
            (StatusCode::FORBIDDEN, "wrong_password")
        );
        assert!(got.header("set-cookie").is_empty());
        assert!(!got.body.contains(&word));
        // The work is spent all the same.
        assert!(hand_in(&h, answer(&word)).await.closed());
    }
    let long = json!({ "challenge": "x", "numbers": [], "password": "w".repeat(65) });
    assert_eq!(hand_in(&h, long).await.status, StatusCode::BAD_REQUEST);
    // As a phone's keyboard writes it.
    let typed = format!(" {} ", word.replace('-', " ").to_uppercase());
    let (challenge, numbers) = solved(&h).await;
    let got = hand_in(
        &h,
        json!({ "challenge": challenge, "numbers": numbers, "password": typed }),
    )
    .await;
    assert_eq!(got.status, StatusCode::NO_CONTENT);
    assert!(got.header("set-cookie").contains("Max-Age=604800"));
    let pass = got.header("set-cookie").split(';').next().unwrap().to_owned();
    let got = ask(&h, "GET", "/api/v1/devices", &[("cookie", &pass)]).await;
    assert_eq!(got.status, StatusCode::OK);
}

fn secret(key: &str) -> Secret {
    let dir = new_dir();
    let s = Secret::read(&file(&dir, key)).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    s
}

#[test]
fn the_password_is_another_every_monday() {
    let s = secret(KEY);
    let at = |t: &str| homesm_base::time::parse_rfc3339(t).unwrap();
    let (this, until) = s.password(at("2026-12-30T12:00:00Z")).unwrap();
    assert_eq!(until, at("2027-01-04T00:00:00Z"));
    let monday = at("2027-01-04T00:00:00Z");
    assert_eq!(s.password(at("2026-12-28T00:00:00Z")).unwrap().0, this);
    assert_eq!(s.password(monday - 1).unwrap(), (this.clone(), monday));
    let (next, until) = s.password(monday).unwrap();
    assert_eq!(until, at("2027-01-11T00:00:00Z"));
    assert_ne!(next, this);
    // Last week's for a day longer; next week's not a moment before.
    assert!(s.takes(&this, monday).unwrap() && s.takes(&next, monday).unwrap());
    assert!(s.takes(&this, monday + DAY - 1).unwrap());
    assert!(!s.takes(&this, monday + DAY).unwrap());
    assert!(!s.takes(&next, monday - 1).unwrap());
    // Another key, another password; the same key, the same after a restart.
    assert_eq!(secret(KEY).password(monday).unwrap().0, next);
    let other = secret(&KEY.replace('0', "1"));
    assert_ne!(other.password(monday).unwrap().0, next);
    assert!(!other.takes(&next, monday).unwrap());
    // Ten years of weeks: each is as the contract says, few come twice.
    let form = |p: &str| {
        let parts: Vec<_> = p.split('-').collect();
        let word = |w: &str| (3..=8).contains(&w.len()) && w.bytes().all(|b| b.is_ascii_lowercase());
        let two = |n: &str| n.len() == 2 && n.bytes().all(|b| b.is_ascii_digit());
        parts.len() == 3 && word(parts[0]) && word(parts[1]) && parts[0] != parts[1] && two(parts[2])
    };
    let mut all = BTreeSet::new();
    for n in 0..520 {
        let p = s.password(monday + n * 7 * DAY).unwrap().0;
        assert!(form(&p), "{p}");
        all.insert(p);
    }
    assert!(all.len() > 515, "{}", all.len());
}

#[test]
fn a_password_counts_however_it_is_typed() {
    let s = secret(KEY);
    let now = 1_800_000_000_000;
    let word = s.password(now).unwrap().0;
    let parts: Vec<_> = word.split('-').collect();
    for joined in [
        parts.join("-"),
        parts.join(" "),
        parts.join(" - "),
        parts.join("\u{2013}"),
        parts.join("\u{a0}"),
        parts.concat(),
        format!("\t{word}\n"),
        word.to_uppercase(),
        word[..1].to_uppercase() + &word[1..],
    ] {
        assert!(s.takes(&joined, now).unwrap(), "{joined:?}");
    }
    for joined in [
        "",
        "-",
        parts[0],
        &parts[..2].join("-"),
        &[parts[1], parts[0], parts[2]].join("-"),
        &parts.join("."),
        &format!("{word}{word}"),
    ] {
        assert!(!s.takes(joined, now).unwrap(), "{joined:?}");
    }
}

/// The word list's own rules (docs/development/security.md): what a program
/// can check of them.
#[test]
fn the_words_are_easy_to_tell_apart() {
    let text = include_str!("words.txt");
    let words: Vec<&str> = text.lines().collect();
    assert!(words.len() >= 512, "{}", words.len());
    assert!(words.is_sorted() && text.ends_with('\n'));
    let near = |a: &[u8], b: &[u8]| {
        // The same but for one letter that is another, more or missing.
        let same = a.iter().zip(b).take_while(|(x, y)| x == y).count();
        let (a, b) = (&a[same..], &b[same..]);
        let after = |s: &[u8]| s.get(1..).unwrap_or_default().to_vec();
        after(a) == after(b) || after(a) == b || a == after(b)
    };
    for (i, w) in words.iter().enumerate() {
        assert!(
            (3..=8).contains(&w.len()) && w.bytes().all(|b| b.is_ascii_lowercase()),
            "{w}"
        );
        for v in &words[i + 1..] {
            assert!(!v.starts_with(w) && !w.starts_with(v), "{w} {v}");
            assert!(!near(w.as_bytes(), v.as_bytes()), "{w} {v}");
        }
    }
}

const FROM_SITE: (&str, &str) = ("origin", SITE);

async fn ask_password(h: &Home, headers: &[(&str, &str)], answer: &Json) -> Got {
    let mut all = vec![JSON];
    all.extend(headers);
    ask_from(h, "203.0.113.9", "POST", PASSWORD_PATH, &all, &answer.to_string()).await
}

#[tokio::test]
async fn the_website_is_told_the_password() {
    let h = preview().await;
    let d = door(&h);
    // As a browser does it: a challenge, the question before, the question.
    let state = ask(&h, "GET", PATH, &[FROM_SITE]).await;
    assert_eq!(state.header("access-control-allow-origin"), SITE);
    assert_eq!(state.header("vary"), "Origin");
    assert_eq!(state.json()["password"], true);
    let before = ask(
        &h,
        "OPTIONS",
        PASSWORD_PATH,
        &[
            FROM_SITE,
            ("access-control-request-method", "POST"),
            ("access-control-request-headers", "content-type"),
        ],
    )
    .await;
    assert_eq!((before.status, &*before.body), (StatusCode::NO_CONTENT, ""));
    assert_eq!(before.header("access-control-allow-origin"), SITE);
    assert_eq!(before.header("access-control-allow-methods"), "POST");
    assert_eq!(before.header("access-control-allow-headers"), "content-type");
    assert_eq!(before.header("vary"), "Origin");
    let (challenge, numbers) = solved(&h).await;
    let answer = json!({ "challenge": challenge, "numbers": numbers });
    let got = ask_password(&h, &[FROM_SITE], &answer).await;
    assert_eq!(got.status, StatusCode::OK, "{}", got.body);
    assert_eq!(got.header("cache-control"), "no-store");
    assert_eq!(got.header("access-control-allow-origin"), SITE);
    assert_eq!(got.header("access-control-allow-credentials"), "");
    assert!(got.header("set-cookie").is_empty());
    let told = got.json();
    assert_eq!(told.as_object().unwrap().len(), 2);
    assert_eq!(told["password"], word(&h));
    let until = homesm_base::time::parse_rfc3339(told["until"].as_str().unwrap()).unwrap();
    assert!((0..=7 * DAY).contains(&(until - machine_ms())));
    // Once for one challenge, here and at the door.
    let again = ask_password(&h, &[FROM_SITE], &answer).await;
    assert!(again.closed());
    assert_eq!(again.header("access-control-allow-origin"), SITE);
    assert!(hand_in(&h, answer).await.closed());
    // What it told opens the door.
    let (challenge, numbers) = easy(d);
    let answer = json!({ "challenge": challenge, "numbers": numbers, "password": told["password"] });
    assert_eq!(hand_in(&h, answer).await.status, StatusCode::NO_CONTENT);
    // Made-up work is told nothing, whatever else the request says.
    for answer in [
        json!({}),
        json!({ "challenge": "x", "numbers": [] }),
        json!({ "challenge": easy(d).0, "numbers": [1, 2, 3] }),
    ] {
        let got = ask_password(&h, &[FROM_SITE], &answer).await;
        assert!(!got.status.is_success() && !got.body.contains(&word(&h)));
        assert_eq!(got.header("access-control-allow-origin"), SITE);
    }
}

#[tokio::test]
async fn another_website_is_told_nothing() {
    let h = preview().await;
    let d = door(&h);
    let method = ("access-control-request-method", "POST");
    for origin in [
        "",
        "null",
        "https://other.example",
        "https://site.example.other",
        "https://site.example/",
        "https://site.example:443",
        "http://site.example",
        "HTTPS://SITE.EXAMPLE",
        "https://site.example, https://other.example",
    ] {
        let mut headers = vec![("origin", origin)];
        if origin.is_empty() {
            headers.clear();
        }
        let (challenge, numbers) = easy(d);
        let answer = json!({ "challenge": challenge, "numbers": numbers });
        let got = ask_password(&h, &headers, &answer).await;
        assert_eq!(
            (got.status, got.code().as_str()),
            (StatusCode::FORBIDDEN, "demo_site"),
            "{origin}"
        );
        assert!(!across(&got) && !got.body.contains(&word(&h)), "{origin}");
        assert_eq!(got.header("vary"), "Origin");
        let state = ask(&h, "GET", PATH, &headers).await;
        assert_eq!(state.status, StatusCode::OK);
        assert!(!across(&state) && state.header("vary") == "Origin", "{origin}");
        headers.push(method);
        for path in [PATH, PASSWORD_PATH] {
            let got = ask(&h, "OPTIONS", path, &headers).await;
            assert!(got.closed() && !across(&got), "{origin} {path}");
        }
        // Its work was not used up by this.
        assert_eq!(
            ask_password(&h, &[FROM_SITE], &answer).await.status,
            StatusCode::OK,
            "{origin}"
        );
    }
    // Two origins are none.
    let (challenge, numbers) = easy(d);
    let answer = json!({ "challenge": challenge, "numbers": numbers });
    let got = ask_password(&h, &[FROM_SITE, ("origin", "https://other.example")], &answer).await;
    assert_eq!(got.code(), "demo_site");
    // Nor may the website open the door in its visitor's place, or ask
    // anything else, also not with the visitor's pass.
    let pass = enter(&h).await;
    for cookie in ["", pass.as_str()] {
        for (path, asks) in [
            (PATH, "POST"),
            (PATH, "PUT"),
            (PASSWORD_PATH, "GET"),
            (PASSWORD_PATH, "DELETE"),
            ("/api/v1/devices", "GET"),
            ("/api/v1/health", "GET"),
            ("/", "GET"),
        ] {
            let headers = [
                FROM_SITE,
                ("cookie", cookie),
                ("access-control-request-method", asks),
            ];
            let got = ask(&h, "OPTIONS", path, &headers).await;
            assert!(!across(&got), "{path} {asks}");
        }
        for path in ["/api/v1/devices", "/api/v1/health", "/robots.txt", "/"] {
            let got = ask(&h, "GET", path, &[FROM_SITE, ("cookie", cookie)]).await;
            assert!(!across(&got), "{path}");
        }
    }
    let (challenge, numbers) = easy(d);
    let answer = json!({ "challenge": challenge, "numbers": numbers, "password": word(&h) });
    let got = ask_from(
        &h,
        "203.0.113.9",
        "POST",
        PATH,
        &[JSON, FROM_SITE],
        &answer.to_string(),
    )
    .await;
    assert!(!across(&got));
}

#[tokio::test]
async fn a_public_demo_says_that_it_has_no_password() {
    let h = public().await;
    let state = ask(&h, "GET", PATH, &[FROM_SITE]).await;
    assert_eq!(state.json()["password"], false);
    assert_eq!(state.header("access-control-allow-origin"), SITE);
    let got = ask_password(&h, &[FROM_SITE], &json!({})).await;
    assert_eq!(
        (got.status, got.code().as_str()),
        (StatusCode::CONFLICT, "no_password")
    );
    assert_eq!(got.header("access-control-allow-origin"), SITE);
}

#[tokio::test]
async fn the_password_is_told_so_many_times() {
    let h = preview().await;
    let d = door(&h);
    let ask_as = async |via: &str| {
        let (challenge, numbers) = easy(d);
        let answer = json!({ "challenge": challenge, "numbers": numbers });
        let headers = [JSON, FROM_SITE, ("x-forwarded-for", via)];
        ask_from(
            &h,
            "127.0.0.1",
            "POST",
            PASSWORD_PATH,
            &headers,
            &answer.to_string(),
        )
        .await
    };
    for _ in 0..TOLD_EACH.0 {
        assert_eq!(ask_as("198.51.100.1").await.status, StatusCode::OK);
    }
    let got = ask_as("198.51.100.1").await;
    assert_eq!(
        (got.status, got.code().as_str()),
        (StatusCode::TOO_MANY_REQUESTS, "too_many_attempts")
    );
    assert_eq!(got.header("access-control-allow-origin"), SITE);
    let wait = got.json()["error"]["retry_after_s"].as_i64().unwrap();
    assert!((1..=30).contains(&wait), "{wait}");
    // Strangers who ask from ever other addresses use up nobody's.
    for i in 0..400 {
        let got = ask_as(&format!("192.0.{}.{}", 2 + i / 200, i % 200)).await;
        assert_eq!(got.status, StatusCode::OK, "{i}: {}", got.body);
    }
    assert_eq!(ask_as("203.0.113.200").await.status, StatusCode::OK);
    // Who has the password is let in all the same.
    let (challenge, numbers) = easy(d);
    let answer = json!({ "challenge": challenge, "numbers": numbers, "password": word(&h) });
    assert_eq!(hand_in(&h, answer).await.status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn few_wrong_passwords_are_tried() {
    let h = preview().await;
    let d = door(&h);
    let word = &word(&h);
    let try_as = async |peer: &str, via: &str, password: &str| {
        let (challenge, numbers) = easy(d);
        let body = json!({ "challenge": challenge, "numbers": numbers, "password": password });
        let mut headers = vec![JSON];
        if !via.is_empty() {
            headers.push(("x-forwarded-for", via));
        }
        ask_from(&h, peer, "POST", PATH, &headers, &body.to_string()).await
    };
    for _ in 0..WRONG_EACH.0 {
        assert_eq!(
            try_as("127.0.0.1", "198.51.100.1", "wrong").await.code(),
            "wrong_password"
        );
    }
    let got = try_as("127.0.0.1", "198.51.100.1", "wrong").await;
    assert_eq!(
        (got.status, got.code().as_str()),
        (StatusCode::TOO_MANY_REQUESTS, "too_many_attempts")
    );
    let wait = got.json()["error"]["retry_after_s"].as_i64().unwrap();
    assert!((1..=60).contains(&wait), "{wait}");
    // The right one is not looked at now either: nothing tells it apart.
    assert_eq!(
        try_as("127.0.0.1", "198.51.100.1", word).await.code(),
        "too_many_attempts"
    );
    // Someone else behind the same proxy is not held up, and a name in the
    // header the proxy did not write last changes nothing.
    assert_eq!(
        try_as("127.0.0.1", "198.51.100.2", word).await.status,
        StatusCode::NO_CONTENT
    );
    let forged = try_as("127.0.0.1", "192.0.2.7, 198.51.100.1", word).await;
    assert_eq!(forged.code(), "too_many_attempts");
    // From ever other addresses: all together have a limit of wrong ones too.
    let mut let_through = 0;
    for i in 0..100 {
        let got = try_as("127.0.0.1", &format!("192.0.2.{i}"), "wrong").await;
        let_through += usize::from(got.code() == "wrong_password");
    }
    assert!((40..=70).contains(&let_through), "{let_through}");
    // It refuses wrong ones alone: who has the right one is let in, from a new
    // address and from one that tried a wrong one meanwhile.
    for right in ["203.0.113.200", "192.0.2.99"] {
        let got = try_as("127.0.0.1", right, word).await;
        assert_eq!(got.status, StatusCode::NO_CONTENT, "{right}: {}", got.body);
    }
    // Past it an address still guesses no more than its own limit allows: six
    // wrong ones, and then the right one is not looked at either.
    for _ in 0..WRONG_EACH.0 {
        let got = try_as("127.0.0.1", "203.0.113.201", "wrong").await;
        assert!(["too_many_attempts", "wrong_password"].contains(&&*got.code()));
    }
    assert_eq!(
        try_as("127.0.0.1", "203.0.113.201", word).await.code(),
        "too_many_attempts"
    );
    // Whoever has a pass notices nothing.
    let pass = Ticket::pass(machine_ms() + 60_000)
        .unwrap()
        .text(&d.passes)
        .unwrap();
    let cookie = format!("{PASS}={pass}");
    let got = ask(&h, "GET", "/api/v1/devices", &[("cookie", &cookie)]).await;
    assert_eq!(got.status, StatusCode::OK);
}

#[test]
fn tries_come_back_and_are_bounded() {
    let mut t = Counted::new(WRONG_EACH, Some(WRONG_ALL));
    let now = 1_800_000_000_000;
    for who in 0..(MAX_APART as u64 * 2) {
        t.count(now + who as i64 * 10_000, who, 1);
        assert!(t.each.len() <= MAX_APART);
    }
    let now = now + DAY;
    for _ in 0..WRONG_EACH.0 {
        assert_eq!(t.wait(now, 1, 1), None);
        t.count(now, 1, 1);
    }
    assert!(t.wait(now, 1, 1).is_some_and(|w| (59..=61).contains(&w)));
    assert_eq!(t.wait(now, 2, 1), None);
    assert_eq!(t.wait(now + 61_000, 1, 1), None);
    t.count(now + 61_000, 1, 1);
    assert!(t.wait(now + 61_000, 1, 1).is_some());
}

#[tokio::test]
async fn passes_of_a_preview_outlive_a_restart_and_end_with_the_key() {
    let first = preview().await;
    let pass = enter(&first).await;
    let opens = async |h: &Home| {
        ask(h, "GET", "/api/v1/devices", &[("cookie", &pass)])
            .await
            .status
            == StatusCode::OK
    };
    assert!(opens(&first).await);
    // Started again, with another home behind it and the same key.
    assert!(opens(&preview().await).await);
    assert!(!opens(&preview_of(&KEY.replace('0', "1")).await).await);
    // A public demo knows no pass of the preview, nor of its own last run.
    let (one, two) = (public().await, public().await);
    assert!(!opens(&one).await);
    let pass = enter(&one).await;
    let got = ask(&two, "GET", "/api/v1/devices", &[("cookie", &pass)]).await;
    assert!(got.closed());
    // Each key is one of its own, and none is the file's.
    let d = door(&first);
    let hex = |k: &Key| k.iter().map(|b| format!("{b:02x}")).collect::<String>();
    assert!(hex(&d.passes) != KEY && d.passes != d.challenges);
}

#[test]
fn a_file_that_holds_no_key_starts_nothing() {
    let dir = new_dir();
    let opens = |text: &str| Door::new(&Opens::WithPassword(file(&dir, text)), &[]);
    let raw: Vec<u8> = (0..32u8).map(|i| i.wrapping_mul(7) ^ 0xfb).collect();
    let good = [
        KEY.to_owned(),
        KEY.to_uppercase(),
        format!("{KEY}{KEY}\r\n"),
        STANDARD.encode(&raw),
        URL_SAFE_NO_PAD.encode(&raw) + "\n",
    ];
    for text in &good {
        assert!(opens(text).unwrap().is_some(), "{text}");
    }
    // One key, however it is written.
    let made = |text: &str| secret(text).password(0).unwrap();
    assert_eq!(made(KEY), made(&good[1]));
    assert_eq!(made(&good[3]), made(&good[4]));
    for bad in [
        "",
        "\n",
        "maple-lantern-27",
        &KEY[..62],
        &KEY[..63],
        &format!("{KEY}\n{KEY}"),
        &format!("{} {}", &KEY[..32], &KEY[32..]),
        &STANDARD.encode(&raw[..31]),
        "a key of more than thirty-two characters, typed by a person",
        &"0".repeat(5000),
    ] {
        let e = opens(bad).unwrap_err();
        assert!(e.starts_with("--demo-password: "), "{e}");
        // What the file holds is not said.
        assert!(bad.len() < 9 || !e.contains(&bad[..9]), "{e}");
    }
    assert!(Door::new(&Opens::WithPassword(dir.join("missing")), &[]).is_err());
    assert!(Door::new(&Opens::WithPassword(dir.clone()), &[]).is_err());
    assert!(Door::new(&Opens::Always, &[]).unwrap().is_none());
    // Nor does the door itself say it.
    let d = opens(KEY).unwrap().unwrap();
    assert_eq!(format!("{d:?}"), "Door(password: true)");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_website_is_given_as_a_browser_names_it() {
    for good in [
        "https://home-sm.com",
        "https://staging.site.example:8443",
        "http://127.0.0.1:18270",
        "http://localhost:5173",
        "http://[::1]:80800".trim_end_matches('0'),
    ] {
        assert_eq!(site(good).unwrap(), good);
    }
    for bad in [
        "",
        "*",
        "null",
        "home-sm.com",
        "https://",
        "https://home-sm.com/",
        "https://home-sm.com/demo",
        "https://home-sm.com:443",
        "https://Home-sm.com",
        "https://a@home-sm.com",
        "https://*.home-sm.com",
        "https://home-sm.com https://other.example",
        "https://home-sm.com\"",
        "http://home-sm.com",
        "http://localhost:80",
        "ftp://home-sm.com",
    ] {
        let e = site(bad).unwrap_err();
        assert!(e.starts_with("--demo-site: "), "{e}");
    }
    let sites = |n: usize| vec![SITE.to_owned(); n];
    assert!(Door::new(&Opens::WithWork, &sites(MAX_SITES)).unwrap().is_some());
    assert!(Door::new(&Opens::WithWork, &sites(MAX_SITES + 1)).is_err());
    assert!(Door::new(&Opens::WithWork, &["home-sm.com".into()]).is_err());
    assert!(Door::new(&Opens::Always, &sites(1)).is_err());
}

/// Over a real connection: the event connection is not opened without a
/// pass, is with one, and ends with it.
#[tokio::test]
async fn the_event_connection_needs_a_pass_and_ends_with_it() {
    let h = public().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    let listener = crate::proxy::Listener::new(listener).unwrap();
    let core = h.core.clone();
    let server =
        tokio::spawn(async move { crate::serve_home(&core, listener, crate::app(core.clone())).await });
    let connect = async |cookie: &str| {
        let mut req = format!("ws://{at}/ws/v1/events").into_client_request().unwrap();
        if !cookie.is_empty() {
            req.headers_mut()
                .insert("cookie", HeaderValue::from_str(cookie).unwrap());
        }
        let stream = tokio::net::TcpStream::connect(at).await.unwrap();
        tokio_tungstenite::client_async(req, stream).await
    };
    for cookie in ["", "homesm_demo_pass=x", "homesm_demo_as=u_amy"] {
        match connect(cookie).await {
            Err(tokio_tungstenite::tungstenite::Error::Http(r)) => {
                assert_eq!(r.status(), StatusCode::FORBIDDEN);
            }
            other => panic!("{other:?}"),
        }
    }
    let pass = Ticket::pass(machine_ms() + 1_500)
        .unwrap()
        .text(&door(&h).passes)
        .unwrap();
    let (mut ws, _) = connect(&format!("{PASS}={pass}")).await.unwrap();
    assert_eq!(h.core.events_open.total(), 1);
    let ended = tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(Ok(_)) = ws.next().await {}
    });
    assert!(ended.await.is_ok(), "the connection outlived its pass");
    // A request whose body is long and never comes is answered all the same.
    let mut s = tokio::net::TcpStream::connect(at).await.unwrap();
    s.write_all(b"POST /api/v1/places HTTP/1.1\r\nHost: x\r\nContent-Length: 1000000\r\n\r\n")
        .await
        .unwrap();
    let mut b = [0u8; 12];
    tokio::time::timeout(Duration::from_secs(5), s.read_exact(&mut b))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&b, b"HTTP/1.1 403");
    server.abort();
}

/// A demo with no door, and any home that is no demo, have none of it.
#[tokio::test]
async fn elsewhere_there_is_no_door() {
    let h = open(new_dir(), None).await;
    let got = ask(&h, "GET", "/", &[("sec-fetch-mode", "navigate")]).await;
    assert_eq!(got.status, StatusCode::OK);
    assert!(got.body.contains("the app itself"));
    let asset = ask(&h, "GET", "/assets/app-abc123.js", &[]).await;
    assert!(asset.header("cache-control").contains("public"));
    assert_eq!(
        ask(&h, "GET", "/api/v1/devices", &[]).await.status,
        StatusCode::OK
    );
    assert_eq!(ask(&h, "GET", PATH, &[]).await.status, StatusCode::NOT_FOUND);
    assert_eq!(ask(&h, "POST", PATH, &[JSON]).await.code(), "not_in_demo");
    let got = ask_password(&h, &[FROM_SITE], &json!({})).await;
    assert!(got.code() == "not_in_demo" && !across(&got));
}

/// What the page says of its version, in every language: nothing where
/// nothing is known.
#[test]
fn the_page_says_whether_it_is_the_newest() {
    let page = Page::new(None).unwrap();
    for lang in LANGUAGES {
        let html = |newest| {
            let asks = Asks { newest, ..asks(true) };
            page.html(lang, &asks, json!({}))
        };
        assert!(!html(None).contains("class=\"pill"), "{lang}");
        let latest = html(Some(newest::Says::Latest));
        assert!(latest.contains(&format!(
            "<span class=\"pill latest\">{}</span>",
            text(lang, key!("door.latest"))
        )));
        let newer = html(Some(newest::Says::Newer("9.8.7".into())));
        let pill = newer.split_once("<span class=\"pill\">").unwrap().1;
        assert!(pill.split_once("</span>").unwrap().0.contains("9.8.7"), "{lang}");
    }
}

/// The file reaches the page a browser is given.
#[tokio::test]
async fn the_file_of_the_newest_is_read_for_the_page() {
    let dir = new_dir();
    let file = dir.join("newest");
    // This build knows no commit in a test: nothing is claimed of it.
    std::fs::write(&file, "9.8.7 0a1b2c3 9999999999\n").unwrap();
    let door = Door::new(&Opens::WithWork, &[]).unwrap().unwrap();
    let h = open(dir, Some(door.that_knows_the_newest(Some(file)))).await;
    let got = ask(&h, "GET", "/", &[("accept", "text/html")]).await;
    assert_eq!(got.status, StatusCode::FORBIDDEN);
    assert!(!got.body.contains("class=\"pill") && !got.body.contains("9.8.7"));
}

/// The cities are searched before there is a pass, and nothing else is.
#[tokio::test]
async fn the_page_asks_for_a_city_where_there_is_a_list() {
    for (h, password) in [(preview().await, true), (public().await, false)] {
        let story = h.dir.join("story");
        std::fs::create_dir_all(&story).unwrap();
        std::fs::write(
            story.join("cities.tsv"),
            "London\tGB\t51.51\t-0.13\tEurope/London\tLondres\n\
             Vienna\tAT\t48.21\t16.37\tEurope/Vienna\tWien|Dunaj\n",
        )
        .unwrap();
        let demo = h.core.demo.as_ref().unwrap();
        assert!(!demo.has_cities());
        demo.told_in(&h.core.cfg.exe, Some(&story));
        assert!(demo.has_cities());
        lock(&h.core.model).meta.location = Some((51.51, -0.13));
        let page = ask(&h, "GET", "/", &[("accept", "text/html")]).await.body;
        assert_eq!(page.contains("id=\"city\""), password);
        assert_eq!(page.contains("href=\"https://www.geonames.org/\""), password);
        // First the password, then the language, then the city, then the button.
        let fields = ["password", "lang", "city", "open"].map(|id| page.find(&format!(" id=\"{id}\"")));
        assert!(!password || fields.iter().all(Option::is_some) && fields.is_sorted());
        assert!(!page.contains("{{"), "{page}");
        // The page's own requests, and its answer that a cache on the way may keep.
        let path = "/api/v1/demo/cities?q=wien&lang=de";
        let got = ask(&h, "GET", path, &[("sec-fetch-mode", "cors")]).await;
        assert_eq!(got.status, StatusCode::OK, "{}", got.body);
        assert_eq!(got.header("cache-control"), "public, max-age=604800");
        assert!(!across(&got));
        assert_eq!(
            got.json(),
            json!({ "cities": [{ "name": "Wien", "country": "AT", "latitude": 48.21, "longitude": 16.37 }] })
        );
        for (method, path) in [
            ("POST", path),
            ("DELETE", path),
            ("OPTIONS", path),
            ("GET", "/api/v1/demo/cities/x"),
            ("GET", "/api/v1/demo/texts/de"),
            ("GET", "/api/v1/system"),
        ] {
            assert!(ask(&h, method, path, &[]).await.closed(), "{method} {path}");
        }
        // Whoever says to be a crawler is not served here either.
        let robot = [("user-agent", "Googlebot/2.1")];
        assert_eq!(ask(&h, "GET", path, &robot).await.code(), "forbidden");
        // Who is in asks the same.
        let pass = enter(&h).await;
        let got = ask(&h, "GET", path, &[("cookie", &pass)]).await;
        assert_eq!(got.status, StatusCode::OK);
        let system = ask(&h, "GET", "/api/v1/system", &[("cookie", &pass)]).await;
        assert_eq!(
            system.json()["demo_cities"],
            json!({ "latitude": 51.51, "longitude": -0.13 })
        );
        assert!(ask(&h, "POST", path, &[("cookie", &pass)]).await.code() == "not_in_demo");
    }
}
