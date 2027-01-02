//! OAuth for assistants from away, against a core of its own and through the
//! routes as the program serves them: the metadata, the page's questions, a
//! code exchanged, an MCP call with the access token, refresh tokens replaced
//! and replaced ones ending the connection, withdrawing, clients by their own
//! document and by registering, and every limit.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, OnceLock};

use axum::Router;
use axum::body::Body as HttpBody;
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Request as HttpRequest, StatusCode, header};
use homesm_base::time::now_ms;
use serde_json::{Value as Json, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::clients::{self, Fetched, Kind, NotKnown};
use super::grants;
use super::*;
use crate::api::tests::{As, PASSWORD, call, home, person, session, token as tool_token};
use crate::model::{Right, Rights};

/// An address away from home, and one at home.
const AWAY: &str = "203.0.113.7";
const NEAR: &str = "192.168.1.20";
/// The home's public name in these tests, as the contract's examples have it.
const HOST: &str = "k7f2q9.mybrand.example";
const HOME: &str = "https://k7f2q9.mybrand.example";
/// Claude's own client documents, as they were fetched on 13 November 2026
/// (contracts/examples/oauth).
const CLAUDE: &str = "https://claude.ai/oauth/mcp-oauth-client-metadata";
const CLAUDE_DOCUMENT: &str = include_str!("../../../../../contracts/examples/oauth/claude.oauth.json");
const CLAUDE_CODE_DOCUMENT: &str =
    include_str!("../../../../../contracts/examples/oauth/claude-code.oauth.json");
const CALLBACK: &str = "https://claude.ai/api/mcp/auth_callback";
/// RFC 7636, appendix B.
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

// ------------------------------------------------------------------ clients' documents, served to the tests

type Served = Result<Fetched, String>;

fn documents() -> &'static Mutex<HashMap<String, Served>> {
    static DOCUMENTS: OnceLock<Mutex<HashMap<String, Served>>> = OnceLock::new();
    DOCUMENTS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// What fetching `url` answers in tests, if a test set it: the tests reach
/// no host on the internet.
pub(super) fn document_for(url: &str) -> Option<Served> {
    Some(
        documents()
            .lock()
            .unwrap()
            .get(url)
            .cloned()
            .unwrap_or_else(|| Err(format!("{url} is not served to this test"))),
    )
}

fn serve(url: &str, body: &str, max_age: Option<i64>) {
    documents().lock().unwrap().insert(
        url.to_owned(),
        Ok(Fetched {
            body: body.as_bytes().to_vec(),
            max_age,
        }),
    );
}

fn fail(url: &str, why: &str) {
    documents()
        .lock()
        .unwrap()
        .insert(url.to_owned(), Err(why.to_owned()));
}

// ------------------------------------------------------------------ requests

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    json: Json,
}

/// A request to the core's listener as the program serves it, from `from`.
async fn send(
    core: &Arc<Core>,
    from: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<String>,
) -> Answer {
    let body = body.map_or_else(HttpBody::empty, HttpBody::from);
    send_body(core, from, method, path, headers, body).await
}

/// [`send`], with a body of the test's own making.
async fn send_body(
    core: &Arc<Core>,
    from: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: HttpBody,
) -> Answer {
    let app = Router::new()
        .nest("/api/v1", crate::api::routes())
        .merge(crate::mcp::routes())
        .fallback(crate::web::static_file)
        .layer(axum::middleware::map_response(crate::web::headers))
        .with_state(core.clone());
    let mut b = HttpRequest::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, HOST)
        .extension(ConnectInfo(SocketAddr::new(from.parse().unwrap(), 50_000)));
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let req = b.body(body).unwrap();
    let r = tower::ServiceExt::oneshot(app, req).await.unwrap();
    let (status, headers) = (r.status(), r.headers().clone());
    let bytes = axum::body::to_bytes(r.into_body(), usize::MAX).await.unwrap();
    Answer {
        status,
        headers,
        json: serde_json::from_slice(&bytes).unwrap_or(Json::Null),
    }
}

async fn get(core: &Arc<Core>, from: &str, path: &str) -> Answer {
    send(core, from, "GET", path, &[], None).await
}

fn encode(fields: &[(&str, &str)]) -> String {
    fields
        .iter()
        .map(|(k, v)| format!("{k}={}", homesm_modkit::https::encode_component(v)))
        .collect::<Vec<_>>()
        .join("&")
}

/// `POST /oauth/token` (or another form endpoint) from away.
async fn post_form(core: &Arc<Core>, path: &str, fields: &[(&str, &str)]) -> Answer {
    send(
        core,
        AWAY,
        "POST",
        path,
        &[("content-type", "application/x-www-form-urlencoded")],
        Some(encode(fields)),
    )
    .await
}

/// A request of the newest MCP revision with a token, from `from`.
async fn mcp(core: &Arc<Core>, from: &str, token: &str, method: &str, params: Json) -> Answer {
    let mut params = params;
    params["_meta"] = json!({
        "io.modelcontextprotocol/protocolVersion": crate::mcp::MODERN,
        "io.modelcontextprotocol/clientCapabilities": {},
    });
    let name = params["name"].as_str().map(str::to_owned);
    let bearer = format!("Bearer {token}");
    let mut headers = vec![
        ("authorization", bearer.as_str()),
        ("content-type", "application/json"),
        ("mcp-protocol-version", crate::mcp::MODERN),
        ("mcp-method", method),
    ];
    if let Some(n) = name.as_deref() {
        headers.push(("mcp-name", n));
    }
    send(
        core,
        from,
        "POST",
        crate::mcp::PATH,
        &headers,
        Some(json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }).to_string()),
    )
    .await
}

/// The parameters Claude opens the page with.
fn request(client: &str, redirect: &str) -> Json {
    json!({
        "response_type": "code", "client_id": client, "redirect_uri": redirect,
        "code_challenge": CHALLENGE, "code_challenge_method": "S256",
        "resource": format!("{HOME}/mcp/v1"), "scope": "see control", "state": "st4te",
    })
}

/// What the page asks the core, as a signed-in browser from away.
async fn ask(
    core: &Arc<Core>,
    cookie: &str,
    request: &Json,
    decision: Option<&str>,
) -> crate::api::tests::Answer {
    let mut body = json!({ "request": request });
    if let Some(d) = decision {
        body["decision"] = json!(d);
    }
    call(
        core,
        As::Cookie(cookie),
        Some(AWAY),
        "POST",
        "/assistants/authorize",
        Some(body),
        &[("host", HOST)],
    )
    .await
}

/// The parameters of a redirect address's query.
fn query(redirect: &str) -> HashMap<String, String> {
    form(redirect.split_once('?').unwrap().1.as_bytes()).unwrap()
}

/// A home that lets assistants connect from away, with an administrator
/// (Amy) and a person who may only see (Cy).
async fn opened() -> (crate::api::tests::Home, String) {
    let h = home().await;
    let amy = person(&h.core, "amy", Rights::administrator()).await;
    person(
        &h.core,
        "cy",
        Rights {
            home: Right::See,
            ..Default::default()
        },
    )
    .await;
    set_away(&h.core, true, Some(&amy)).await.unwrap();
    serve(CLAUDE, CLAUDE_DOCUMENT, Some(3_600_000));
    (h, amy)
}

/// A person allows Claude from away: the code.
async fn allowed(core: &Arc<Core>, cookie: &str, level: &str) -> String {
    let r = ask(core, cookie, &request(CLAUDE, CALLBACK), Some(level)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    query(r.json["redirect"].as_str().unwrap())["code"].clone()
}

async fn exchanged(core: &Arc<Core>, code: &str) -> Answer {
    post_form(
        core,
        "/oauth/token",
        &[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("client_id", CLAUDE),
            ("code_verifier", VERIFIER),
            ("redirect_uri", CALLBACK),
            ("resource", &format!("{HOME}/mcp/v1")),
        ],
    )
    .await
}

/// A connection made from away for a person: its access and refresh tokens.
async fn connected(core: &Arc<Core>, person: &str, level: &str) -> (String, String) {
    let cookie = session(core, person);
    let code = allowed(core, &cookie, level).await;
    let t = exchanged(core, &code).await;
    assert_eq!(t.status, StatusCode::OK, "{}", t.json);
    (
        t.json["access_token"].as_str().unwrap().to_owned(),
        t.json["refresh_token"].as_str().unwrap().to_owned(),
    )
}

async fn refreshed(core: &Arc<Core>, refresh: &str) -> Answer {
    post_form(
        core,
        "/oauth/token",
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh),
            ("client_id", CLAUDE),
        ],
    )
    .await
}

/// Ends every connection for an AI assistant.
async fn end_all(core: &Arc<Core>) {
    let ids: Vec<String> = lock(&core.tokens)
        .values()
        .filter(|t| t.kind == crate::mcp::KIND)
        .map(|t| t.id.clone())
        .collect();
    for id in ids {
        grants::end(core, &id, None).await;
    }
}

fn assistants(core: &Core) -> usize {
    lock(&core.tokens)
        .values()
        .filter(|t| t.kind == crate::mcp::KIND)
        .count()
}

// ------------------------------------------------------------------ the parts

#[test]
fn the_homes_address_and_its_resource() {
    let host = |h: &str| {
        let mut m = HeaderMap::new();
        m.insert(header::HOST, h.parse().unwrap());
        base(&m)
    };
    assert_eq!(host("K7F2Q9.mybrand.example").as_deref(), Some(HOME));
    assert_eq!(host("k7f2q9.mybrand.example:443").as_deref(), Some(HOME));
    assert_eq!(
        host("home.example:8443").as_deref(),
        Some("https://home.example:8443")
    );
    assert_eq!(host("127.0.0.1:19360").as_deref(), Some("http://127.0.0.1:19360"));
    assert_eq!(host("localhost").as_deref(), Some("http://localhost"));
    assert_eq!(host("localhost:80").as_deref(), Some("http://localhost"));
    for bad in [
        "",
        "a b",
        "[::1]:80",
        "host:port",
        "host:0",
        "-x.example",
        "x.example.",
    ] {
        assert_eq!(host(bad), None, "{bad}");
    }
    assert_eq!(base(&HeaderMap::new()), None, "no Host");

    let mcp = format!("{HOME}/mcp/v1");
    assert!(is_resource(HOME, &mcp));
    assert!(is_resource(HOME, "HTTPS://K7F2Q9.MYBRAND.EXAMPLE:443/mcp/v1"));
    for other in [
        HOME,
        "https://k7f2q9.mybrand.example/mcp/v1/",
        "https://k7f2q9.mybrand.example/MCP/V1",
        "http://k7f2q9.mybrand.example/mcp/v1",
        "https://other.mybrand.example/mcp/v1",
        "https://k7f2q9.mybrand.example/mcp/v1#x",
        "https://u@k7f2q9.mybrand.example/mcp/v1",
        "k7f2q9.mybrand.example/mcp/v1",
    ] {
        assert!(!is_resource(HOME, other), "{other}");
    }
    assert!(is_away(Via::Listener(Some(AWAY.parse().unwrap()))));
    assert!(!is_away(Via::Listener(Some(NEAR.parse().unwrap()))));
    assert!(
        !is_away(Via::Listener(Some("100.64.0.9".parse().unwrap()))),
        "a tailnet is nearby"
    );
    assert!(!is_away(Via::Listener(None)), "the core's own request");
    // Through the relay a request is away by how it arrived, whatever
    // address the relay names for its visitor.
    for visitor in [AWAY, NEAR, "127.0.0.1", "100.64.0.9"] {
        assert!(is_away(Via::Relay(visitor.parse().unwrap())), "{visitor}");
    }
    assert_eq!(Via::Relay(NEAR.parse().unwrap()).peer(), None);
    assert_eq!(
        Via::Relay(NEAR.parse().unwrap()).sender(),
        Some(NEAR.parse().unwrap())
    );

    // A token made for the listing's address says so in how it is written.
    for (token, yes) in [
        ("k7f2q9.g.abc", true),
        ("g.abc", true),
        ("k7f2q9.abc", false),
        ("abc", false),
        ("k7f2q9.g", false),
        ("k7f2q9.g.abc.def", false),
        (".g.abc", false),
        ("k7f2q9.G.abc", false),
        ("", false),
    ] {
        assert_eq!(written_for_gateway(token), yes, "{token}");
    }

    // The token of a request's header, whatever the case of the scheme's
    // name: the connector gateway reads it so and passes the header on as
    // it came.
    let token_of = |value: &str| {
        let mut headers = HeaderMap::new();
        headers.insert(header::AUTHORIZATION, value.parse().unwrap());
        crate::mcp::bearer(&headers).map(str::to_owned)
    };
    for value in [
        "Bearer k7f2q9.g.abc",
        "bearer k7f2q9.g.abc",
        "BEARER k7f2q9.g.abc",
        "bEaReR  k7f2q9.g.abc ",
    ] {
        assert_eq!(token_of(value).as_deref(), Some("k7f2q9.g.abc"), "{value}");
    }
    for value in [
        "Bearer",
        "Bearer ",
        "Basic k7f2q9.g.abc",
        "Bearerk7f2q9.g.abc",
        "k7f2q9.g.abc",
    ] {
        assert_eq!(token_of(value), None, "{value}");
    }
    assert_eq!(crate::mcp::bearer(&HeaderMap::new()), None);
}

#[test]
fn the_metadata_is_the_contracts() {
    // The examples of the contract are what the home answers at that address.
    let resource: Json = serde_json::from_str(include_str!(
        "../../../../../contracts/examples/oauth/resource-metadata.oauth.json"
    ))
    .unwrap();
    let server: Json = serde_json::from_str(include_str!(
        "../../../../../contracts/examples/oauth/server-metadata.oauth.json"
    ))
    .unwrap();
    assert_eq!(resource_metadata(HOME), resource);
    assert_eq!(server_metadata(HOME), server);
}

#[test]
fn forms() {
    let f = form(b"grant_type=authorization_code&code=a%2Eb+c&redirect_uri=https%3A%2F%2Fx.example%2Fcb%3Fa%3D1&code=second&empty=&flag").unwrap();
    assert_eq!(f["grant_type"], "authorization_code");
    assert_eq!(f["code"], "a.b c", "the first value is kept");
    assert_eq!(f["redirect_uri"], "https://x.example/cb?a=1");
    assert_eq!(f["empty"], "");
    assert_eq!(f["flag"], "");
    assert!(form(b"a=%zz").is_none());
    assert!(form(b"a=%f").is_none());
    assert!(form(&[b'a', b'=', 0xff]).is_none(), "not UTF-8");
    assert!(form(b"a=%FF").is_none(), "not UTF-8 once read");
    let many: Vec<String> = (0..=MAX_PARAMS).map(|i| format!("k{i}=v")).collect();
    assert!(form(many.join("&").as_bytes()).is_none(), "too many fields");
}

#[test]
fn pkce_and_tokens() {
    assert_eq!(grants::challenge_of(VERIFIER), CHALLENGE, "RFC 7636, appendix B");
    assert!(grants::pkce_text(VERIFIER) && grants::pkce_text(CHALLENGE));
    assert!(!grants::pkce_text("short"));
    assert!(!grants::pkce_text(&"a".repeat(129)));
    assert!(!grants::pkce_text(&format!("{}=", "a".repeat(43))));
    assert_eq!(grants::scope_of(Right::See), "see");
    assert_eq!(grants::scope_of(Right::Control), "see control");
}

#[test]
fn redirect_addresses() {
    for ok in [
        CALLBACK,
        "https://x.example/cb?a=1",
        "http://localhost/callback",
        "http://localhost:3118/callback",
        "http://127.0.0.1:8080/",
        "http://[::1]:9000/cb",
    ] {
        assert!(clients::redirect_valid(ok), "{ok}");
    }
    for bad in [
        "http://x.example/cb",
        "https://x.example/cb#frag",
        "https://u:p@x.example/cb",
        "cursor://callback",
        "https:///cb",
        "https://x.example/c b",
        "http://192.168.1.5/cb",
        "",
    ] {
        assert!(!clients::redirect_valid(bad), "{bad}");
    }
    assert!(!clients::redirect_valid(&format!(
        "https://x.example/{}",
        "a".repeat(MAX_PARAM)
    )));
    assert!(!clients::redirect_valid(&format!(
        "https://{}.example/cb",
        "a".repeat(MAX_HOST)
    )));

    // Claude Code's own document: a port chosen anew each time.
    let code: Json = serde_json::from_str(CLAUDE_CODE_DOCUMENT).unwrap();
    let registered: Vec<String> = code["redirect_uris"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r.as_str().unwrap().to_owned())
        .collect();
    for ok in [
        "http://localhost:3118/callback",
        "http://127.0.0.1:51234/callback",
        "http://localhost/callback",
    ] {
        assert!(clients::redirect_allowed(&registered, ok), "{ok}");
    }
    for bad in [
        "http://localhost:3118/other",
        "http://localhost:3118/callback?x=1",
        "https://localhost:3118/callback",
        "http://[::1]:3118/callback",
        "http://evil.example/callback",
    ] {
        assert!(!clients::redirect_allowed(&registered, bad), "{bad}");
    }
    // Anywhere else the address is the client's exactly, port and all.
    let web = vec![CALLBACK.to_owned()];
    assert!(clients::redirect_allowed(&web, CALLBACK));
    for bad in [
        "https://claude.ai:8443/api/mcp/auth_callback",
        "https://claude.ai/api/mcp/auth_callback/",
        "https://claude.ai/api/mcp/auth_callback?x=1",
        "https://claude.ai.evil.example/api/mcp/auth_callback",
    ] {
        assert!(!clients::redirect_allowed(&web, bad), "{bad}");
    }
    assert!(clients::on_own_computer("http://localhost:1/cb"));
    assert!(!clients::on_own_computer(CALLBACK));
    assert_eq!(clients::host_of(CALLBACK).as_deref(), Some("claude.ai"));
    assert_eq!(
        clients::host_of("http://LOCALHOST:3118/callback").as_deref(),
        Some("localhost:3118")
    );
    assert_eq!(
        clients::answer(CALLBACK, &[("code", "a.b"), ("state", "x y&z")]),
        "https://claude.ai/api/mcp/auth_callback?code=a.b&state=x%20y%26z"
    );
    assert_eq!(
        clients::answer("https://x.example/cb?a=1", &[("iss", HOME)]),
        "https://x.example/cb?a=1&iss=https%3A%2F%2Fk7f2q9.mybrand.example"
    );
    assert_eq!(clients::clean_name("  Claude\u{0}\n  Code  "), "Claude Code");
    assert_eq!(clients::clean_name(&"é".repeat(80)).chars().count(), MAX_NAME);
    // Nothing that turns the direction of the text beside it, or hides.
    assert_eq!(
        clients::clean_name("Claude\u{202e}\u{2066} (claude.ai)\u{200b}\u{feff}\u{ad}"),
        "Claude (claude.ai)"
    );
    assert_eq!(clients::clean_name("\u{202e}\u{200b}"), "");
}

#[test]
fn a_clients_document() {
    for ok in [
        CLAUDE,
        "https://claude.ai/oauth/claude-code-client-metadata",
        "https://app.example.com:8443/oauth/client.json?v=2",
    ] {
        assert!(clients::document_address(ok).is_some(), "{ok}");
    }
    for bad in [
        "http://claude.ai/oauth/x",
        "https://claude.ai",
        "https://claude.ai/",
        "https://claude.ai/a/../b",
        "https://claude.ai/./b",
        "https://claude.ai/x#f",
        "https://u@claude.ai/x",
        "https://localhost/x",
        "https://192.0.2.1/x",
        "https://[2001:db8::1]/x",
        "oc_abc",
    ] {
        assert!(clients::document_address(bad).is_none(), "{bad}");
    }
    // The documents Claude serves are ones the home takes.
    let (name, redirects) = clients::read_document(CLAUDE, CLAUDE_DOCUMENT.as_bytes()).unwrap();
    assert_eq!(
        (name.as_str(), redirects.as_slice()),
        ("Claude", &[CALLBACK.to_owned()][..])
    );
    let (name, redirects) = clients::read_document(
        "https://claude.ai/oauth/claude-code-client-metadata",
        CLAUDE_CODE_DOCUMENT.as_bytes(),
    )
    .unwrap();
    assert_eq!(name, "Claude Code");
    assert_eq!(redirects.len(), 2);
    let read = |doc: Json| clients::read_document("https://x.example/c", doc.to_string().as_bytes());
    let good = json!({ "client_id": "https://x.example/c", "client_name": "X", "redirect_uris": ["https://x.example/cb"] });
    assert!(read(good.clone()).is_ok());
    let with = |k: &str, v: Json| {
        let mut d = good.clone();
        d[k] = v;
        d
    };
    for (bad, why) in [
        (
            with("client_id", json!("https://x.example/other")),
            "another address",
        ),
        (
            with("client_id", json!("https://x.example/c/")),
            "not exactly its address",
        ),
        (with("client_secret", json!("s")), "a secret"),
        (
            with("token_endpoint_auth_method", json!("client_secret_basic")),
            "a confidential client",
        ),
        (
            with("token_endpoint_auth_method", json!("private_key_jwt")),
            "a signed assertion",
        ),
        (with("client_name", json!("")), "no name"),
        (with("client_name", json!(7)), "a name that is no text"),
        (with("redirect_uris", json!([])), "no redirect address"),
        (
            with("redirect_uris", json!(["http://x.example/cb"])),
            "plain http",
        ),
        (
            with(
                "redirect_uris",
                json!(
                    (0..11)
                        .map(|i| format!("https://x.example/{i}"))
                        .collect::<Vec<_>>()
                ),
            ),
            "eleven",
        ),
        (json!([good.clone()]), "not an object"),
    ] {
        assert!(read(bad).is_err(), "{why}");
    }
    assert!(clients::read_document("https://x.example/c", b"<html>").is_err());

    assert_eq!(clients::max_age(Some("public, max-age=600")), Some(600_000));
    assert_eq!(clients::max_age(Some("MAX-AGE=5")), Some(5_000));
    assert_eq!(clients::max_age(Some("no-store")), Some(0));
    assert_eq!(clients::max_age(Some("private")), None);
    assert_eq!(clients::max_age(None), None);
}

#[test]
fn only_public_addresses_are_fetched() {
    for public in [
        "160.79.104.10",
        "8.8.8.8",
        "1.1.1.1",
        "2606:4700::6810:1",
        "2a00:1450:4001::64",
    ] {
        assert!(clients::public_address(public.parse().unwrap()), "{public}");
    }
    for not in [
        "127.0.0.1",
        "10.0.0.5",
        "172.16.9.1",
        "192.168.1.1",
        "169.254.169.254",
        "100.64.0.1",
        "0.0.0.0",
        "0.1.2.3",
        "192.0.0.8",
        "192.0.2.1",
        "198.51.100.1",
        "203.0.113.1",
        "198.18.0.1",
        "224.0.0.1",
        "240.0.0.1",
        "255.255.255.255",
        "::1",
        "::",
        "fe80::1",
        "fd00::1",
        "ff02::1",
        "2001:db8::1",
        "2001::1",
        "2002:c0a8:101::1",
        "::ffff:192.168.1.1",
        "::ffff:127.0.0.1",
        "64:ff9b::c0a8:101",
    ] {
        assert!(!clients::public_address(not.parse().unwrap()), "{not}");
    }
}

#[test]
fn crawlers_by_name() {
    let list = "# search and AI crawlers\nGPTBot\n\n  ClaudeBot  \nbingbot\n";
    assert!(names_crawler(
        list,
        "Mozilla/5.0 (compatible; GPTBot/1.4; +https://openai.com/gptbot)"
    ));
    assert!(names_crawler(list, "mozilla/5.0 (compatible; BINGBOT/2.0)"));
    assert!(names_crawler(list, "ClaudeBot/1.0"));
    assert!(!names_crawler(
        list,
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) Firefox/145.0"
    ));
    assert!(
        !names_crawler("", "GPTBot"),
        "a build without the list refuses nobody"
    );
    // What an assistant's own servers call is never refused for a name.
    for path in [
        "/mcp/v1",
        "/.well-known/oauth-protected-resource",
        "/.well-known/oauth-protected-resource/mcp/v1",
        "/.well-known/oauth-protected-resource/x",
        "/.well-known/oauth-authorization-server",
        "/.well-known/oauth-authorization-server/mcp/v1",
        "/oauth/token",
        "/oauth/register",
        "/oauth/revoke",
    ] {
        assert!(for_assistants(path), "{path}");
    }
    for path in [
        "/oauth/authorize",
        "/",
        "/api/v1/system",
        "/settings",
        // Not everything that begins like a metadata address is one.
        "/.well-known/oauth-x",
        "/.well-known/oauth-protected-resources",
        "/.well-known/oauth-authorization-server.txt",
        // A slash with nothing behind it: no route, so the web UI's page.
        "/.well-known/oauth-protected-resource/",
        "/.well-known/oauth-authorization-server/",
    ] {
        assert!(!for_assistants(path), "{path}");
    }
}

/// One answer of a web server, to the request that comes on `listener`.
async fn answer_once(listener: tokio::net::TcpListener, answer: Vec<u8>) -> String {
    let (mut s, _) = listener.accept().await.unwrap();
    let mut seen = Vec::new();
    let mut buf = [0u8; 1024];
    while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = s.read(&mut buf).await.unwrap();
        if n == 0 {
            break;
        }
        seen.extend_from_slice(&buf[..n]);
    }
    s.write_all(&answer).await.unwrap();
    let _ = s.shutdown().await;
    String::from_utf8_lossy(&seen).into_owned()
}

async fn fetched(answer: Vec<u8>) -> (Result<Fetched, String>, String) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(answer_once(listener, answer));
    let io = tokio::net::TcpStream::connect(addr).await.unwrap();
    let got = clients::get(io, "client.example", "/oauth/client.json").await;
    (got, server.await.unwrap())
}

#[tokio::test]
async fn a_document_is_one_get_without_a_redirect_and_small() {
    let body = r#"{"client_id":"https://client.example/oauth/client.json"}"#;
    let ok = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncache-control: max-age=120\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    let (got, asked) = fetched(ok.into_bytes()).await;
    let got = got.unwrap();
    assert_eq!(got.body, body.as_bytes());
    assert_eq!(got.max_age, Some(120_000));
    assert!(
        asked.starts_with("GET /oauth/client.json HTTP/1.1\r\n"),
        "{asked}"
    );
    let asked = asked.to_ascii_lowercase();
    assert!(asked.contains("host: client.example\r\n"), "{asked}");
    assert!(asked.contains("accept: application/json\r\n"), "{asked}");
    assert!(
        !asked.contains("cookie") && !asked.contains("authorization"),
        "{asked}"
    );

    // A redirect is an error, never followed.
    let (got, _) = fetched(
        b"HTTP/1.1 302 Found\r\nlocation: https://elsewhere.example/c.json\r\ncontent-length: 0\r\n\r\n"
            .to_vec(),
    )
    .await;
    assert_eq!(got.unwrap_err(), "client.example answered HTTP 302");
    let (got, _) = fetched(b"HTTP/1.1 403 Forbidden\r\ncontent-length: 0\r\n\r\n".to_vec()).await;
    assert_eq!(got.unwrap_err(), "client.example answered HTTP 403");

    // More than 5 KiB is not read.
    let big = "x".repeat(DOCUMENT_BYTES + 1);
    let (got, _) =
        fetched(format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n{big}", big.len()).into_bytes()).await;
    assert!(got.unwrap_err().contains("larger than 5 KiB"));
    let exact = "x".repeat(DOCUMENT_BYTES);
    let (got, _) = fetched(
        format!(
            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n{exact}",
            exact.len()
        )
        .into_bytes(),
    )
    .await;
    assert_eq!(got.unwrap().body.len(), DOCUMENT_BYTES);
}

// ------------------------------------------------------------------ through the routes

#[tokio::test]
async fn nothing_answers_until_an_administrator_lets_assistants_in() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let cy = person(
        c,
        "cy",
        Rights {
            home: Right::See,
            ..Default::default()
        },
    )
    .await;
    let everything = [
        "/.well-known/oauth-protected-resource/mcp/v1",
        "/.well-known/oauth-protected-resource",
        "/.well-known/oauth-authorization-server",
        "/oauth/authorize?response_type=code",
    ];
    // Off: nothing of OAuth exists, at home or away, and the MCP endpoint
    // refuses a caller from away as it always did.
    assert!(!c.mcp.oauth.away());
    for from in [NEAR, AWAY] {
        for path in everything {
            let r = get(c, from, path).await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{from} {path}");
            assert_eq!(r.json["error"]["code"], "not_found", "{from} {path}");
        }
        for path in ["/oauth/token", "/oauth/register", "/oauth/revoke"] {
            let r = send(c, from, "POST", path, &[], Some("{}".into())).await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{from} {path}");
        }
    }
    let r = mcp(c, AWAY, "none", "tools/list", json!({})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = mcp(c, NEAR, "none", "tools/list", json!({})).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.headers["www-authenticate"], "Bearer realm=\"HomeSM\"");

    // Only an administrator turns it on; the page's question does not exist
    // meanwhile.
    let (amy_c, cy_c) = (session(c, &amy), session(c, &cy));
    let r = call(
        c,
        As::Cookie(&cy_c),
        Some(NEAR),
        "PATCH",
        "/assistants",
        Some(json!({ "away": true })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    let r = ask(c, &amy_c, &request(CLAUDE, CALLBACK), None).await;
    assert_eq!((r.status, r.code()), (StatusCode::NOT_FOUND, "not_found"));
    let r = call(
        c,
        As::Cookie(&amy_c),
        Some(NEAR),
        "PATCH",
        "/assistants",
        Some(json!({ "away": "yes" })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
    let r = call(
        c,
        As::Cookie(&amy_c),
        Some(NEAR),
        "PATCH",
        "/assistants",
        Some(json!({ "away": true })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json, json!({ "away": true, "connections": [] }));
    assert!(c.mcp.oauth.away());
    let said = lock(&c.history).recent_activity().any(|a| {
        a.text.as_deref() == Some("let AI assistants connect from away")
            && a.cause_id.as_deref() == Some(amy.as_str())
    });
    assert!(said, "the change is in the activity log, by its person");

    // On: at home nothing changes; from away the metadata answers.
    for path in everything {
        assert_eq!(get(c, NEAR, path).await.status, StatusCode::NOT_FOUND, "{path}");
    }
    let r = mcp(c, NEAR, "none", "tools/list", json!({})).await;
    assert_eq!(r.headers["www-authenticate"], "Bearer realm=\"HomeSM\"");
    let r = get(c, AWAY, "/.well-known/oauth-protected-resource/mcp/v1").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json, resource_metadata(HOME));
    assert_eq!(r.headers["x-robots-tag"], ROBOTS);
    assert_eq!(
        get(c, AWAY, "/.well-known/oauth-protected-resource").await.json,
        resource_metadata(HOME)
    );
    assert_eq!(
        get(c, AWAY, "/.well-known/oauth-protected-resource/other")
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    let r = get(c, AWAY, "/.well-known/oauth-authorization-server").await;
    assert_eq!((r.status, &r.json), (StatusCode::OK, &server_metadata(HOME)));
    assert_eq!(
        get(c, AWAY, "/.well-known/oauth-authorization-server/mcp/v1")
            .await
            .status,
        StatusCode::NOT_FOUND,
        "the issuer has no path"
    );
    // A request with no token is told where to sign in; one with a token
    // that does not serve, that too.
    let r = send(
        c,
        AWAY,
        "POST",
        crate::mcp::PATH,
        &[("content-type", "application/json")],
        Some("{}".into()),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        r.headers["www-authenticate"],
        format!("Bearer resource_metadata=\"{HOME}/.well-known/oauth-protected-resource/mcp/v1\"")
    );
    let r = mcp(c, AWAY, "none", "tools/list", json!({})).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let said = r.headers["www-authenticate"].to_str().unwrap();
    assert!(
        said.starts_with("Bearer error=\"invalid_token\"")
            && said.contains("resource_metadata=\"https://k7f2q9"),
        "{said}"
    );
    // The scheme's name is read without regard to case, here as at the
    // endpoint: a token written for the connector gateway's address is told
    // the gateway's metadata however the client wrote `Bearer`, and one of
    // the home's own kind the home's.
    for scheme in ["Bearer", "bearer", "BEARER"] {
        for (token, metadata) in [
            ("k7f2q9.g.gone", crate::remote_link::DEFAULT_GATEWAY),
            ("k7f2q9.gone", HOME),
        ] {
            let r = send(
                c,
                AWAY,
                "POST",
                crate::mcp::PATH,
                &[
                    ("authorization", format!("{scheme} {token}").as_str()),
                    ("content-type", "application/json"),
                ],
                Some("{}".into()),
            )
            .await;
            assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{scheme} {token}");
            assert_eq!(
                r.headers["www-authenticate"],
                format!(
                    "Bearer error=\"invalid_token\", error_description=\"the access token does not serve here\", resource_metadata=\"{metadata}/.well-known/oauth-protected-resource/mcp/v1\""
                ),
                "{scheme} {token}"
            );
        }
    }
    // Another origin is no reason to refuse from away.
    let r = send(
        c,
        AWAY,
        "POST",
        crate::mcp::PATH,
        &[
            ("origin", "https://claude.ai"),
            ("content-type", "application/json"),
        ],
        Some("{}".into()),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "not 403");

    // The page: without the web UI's files the home says so.
    let r = get(c, AWAY, "/oauth/authorize?response_type=code").await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(r.headers["x-robots-tag"], ROBOTS);

    // Off again: connections stay, and nothing answers from away.
    let r = call(
        c,
        As::Cookie(&amy_c),
        Some(NEAR),
        "PATCH",
        "/assistants",
        Some(json!({ "away": false })),
        &[],
    )
    .await;
    assert_eq!(r.json["away"], false);
    assert_eq!(
        get(c, AWAY, "/.well-known/oauth-authorization-server")
            .await
            .status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn the_whole_flow_with_claudes_own_document() {
    let (h, amy) = opened().await;
    let c = &h.core;
    let toggle = crate::helpers::Settings {
        kind: "toggle".into(),
        ..Default::default()
    };
    let lamp = crate::helpers::add(c, "p_home", "Hall light", Some("p_hall".into()), toggle)
        .await
        .unwrap();

    // The person signs in on the home's own page, from away.
    let r = call(
        c,
        As::Nobody,
        Some(AWAY),
        "POST",
        "/session/sign-in",
        Some(json!({ "user": "amy", "password": PASSWORD })),
        &[("host", HOST)],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let cookie = r.cookie.unwrap();

    // The page asks who the client is: Claude, by its own document.
    let asked = request(CLAUDE, CALLBACK);
    let r = ask(c, &cookie, &asked, None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        r.json,
        json!({
            "client": { "name": "Claude", "host": "claude.ai", "redirect_host": "claude.ai", "own_computer": false, "known_by": "document" },
            "levels": ["see", "control"],
        })
    );
    assert_eq!(assistants(c), 0, "asking makes nothing");

    // The person allows it: the browser goes back to Claude with the code.
    let r = ask(c, &cookie, &asked, Some("control")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let redirect = r.json["redirect"].as_str().unwrap();
    assert!(
        redirect.starts_with("https://claude.ai/api/mcp/auth_callback?code="),
        "{redirect}"
    );
    let q = query(redirect);
    assert_eq!(q["state"], "st4te");
    assert_eq!(q["iss"], HOME);
    assert_eq!(q.len(), 3);
    let code = q["code"].clone();
    assert_eq!(code.len(), 43, "no name in front while the home has none");

    // Claude's servers exchange the code.
    let t = exchanged(c, &code).await;
    assert_eq!(t.status, StatusCode::OK, "{}", t.json);
    assert_eq!(t.headers["cache-control"], "no-store");
    assert_eq!(t.headers["x-robots-tag"], ROBOTS);
    assert_eq!(t.json["token_type"], "Bearer");
    assert_eq!(t.json["scope"], "see control");
    // An hour, less what the answer took on a busy machine.
    let left = t.json["expires_in"].as_i64().unwrap();
    assert!((3540..=3600).contains(&left), "{left}");
    assert_eq!(t.json.as_object().unwrap().len(), 5);
    let access = t.json["access_token"].as_str().unwrap().to_owned();
    let refresh = t.json["refresh_token"].as_str().unwrap().to_owned();
    assert_eq!((access.len(), refresh.len()), (43, 77));
    // What is kept is hashes: no secret is in the database.
    let kept: Vec<String> =
        c.db.call(|dbs| {
            let mut out = Vec::new();
            for sql in [
                "SELECT hash FROM token",
                "SELECT refresh || ' ' || family FROM oauth_grant",
            ] {
                let mut st = dbs.home.prepare(sql).map_err(|e| e.to_string())?;
                let rows = st
                    .query_map([], |r| r.get::<_, String>(0))
                    .map_err(|e| e.to_string())?;
                out.extend(rows.flatten());
            }
            Ok(out)
        })
        .await
        .unwrap();
    assert!(kept.len() >= 2);
    assert!(
        kept.iter()
            .all(|k| !k.contains(&access) && !k.contains(&refresh[12..])),
        "{kept:?}"
    );
    assert!(kept.contains(&crate::access::hash_secret(&access)));

    // The connection is a token of kind ai_assistant, listed as from away.
    let r = call(
        c,
        As::Cookie(&cookie),
        Some(AWAY),
        "GET",
        "/assistants",
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let conn = r.json["connections"][0].clone();
    assert_eq!(r.json["connections"].as_array().unwrap().len(), 1);
    assert_eq!(
        (
            conn["name"].as_str(),
            conn["level"].as_str(),
            conn["away"].as_bool(),
            conn["host"].as_str()
        ),
        (Some("Claude"), Some("control"), Some(true), Some("claude.ai"))
    );
    assert_eq!(
        (conn["person"].as_str(), conn["person_name"].as_str()),
        (Some(amy.as_str()), Some("amy"))
    );
    assert!(conn["ends"].is_string() && conn["made"].is_string());
    let id = conn["id"].as_str().unwrap().to_owned();
    let said = lock(&c.history).recent_activity().any(|a| {
        a.text.as_deref()
            == Some("connected the AI assistant “Claude” (claude.ai) from away, to view and control")
            && a.cause_id.as_deref() == Some(amy.as_str())
    });
    assert!(said, "making it is in the activity log");

    // An MCP call from away with the access token.
    let r = mcp(c, AWAY, &access, "tools/list", json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["result"]["tools"].as_array().unwrap().len(), 21);
    // What it does is recorded as done by the assistant for its person.
    let r = mcp(
        c,
        AWAY,
        &access,
        "tools/call",
        json!({ "name": "send_command", "arguments": { "device": lamp, "part": "main", "capability": "onoff", "command": "turn_on" } }),
    )
    .await;
    assert_eq!(r.json["result"]["isError"], false, "{}", r.json);
    let entry = lock(&c.history)
        .recent_activity()
        .find(|a| a.what == "command" && a.device.as_deref() == Some(lamp.as_str()))
        .cloned()
        .unwrap();
    assert_eq!(entry.cause_by.as_deref(), Some("person"));
    assert_eq!(entry.cause_id.as_deref(), Some(amy.as_str()));
    assert_eq!(entry.parent.as_deref(), Some(id.as_str()));
    let data: Json = serde_json::from_str(entry.data.as_deref().unwrap()).unwrap();
    assert_eq!(data["assistant"], "Claude");
    // The API and the event connection refuse the token, as any assistant's.
    let r = call(c, As::Bearer(&access), Some(AWAY), "GET", "/devices", None, &[]).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    // A refresh: new tokens, and the access token before it ends.
    let n = refreshed(c, &refresh).await;
    assert_eq!(n.status, StatusCode::OK, "{}", n.json);
    let access2 = n.json["access_token"].as_str().unwrap().to_owned();
    let refresh2 = n.json["refresh_token"].as_str().unwrap().to_owned();
    assert!(access2 != access && refresh2 != refresh);
    assert_eq!(n.json["scope"], "see control");
    assert_eq!(
        mcp(c, AWAY, &access, "tools/list", json!({})).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        mcp(c, AWAY, &access2, "tools/list", json!({})).await.status,
        StatusCode::OK
    );
    assert_eq!(assistants(c), 1, "one connection, whatever is renewed");

    // The person withdraws it: nothing of it serves any more.
    let r = call(
        c,
        As::Cookie(&cookie),
        Some(AWAY),
        "DELETE",
        &format!("/assistants/{id}"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    let r = mcp(c, AWAY, &access2, "tools/list", json!({})).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let n = refreshed(c, &refresh2).await;
    assert_eq!(
        (n.status, n.json["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_grant"))
    );
    let r = call(
        c,
        As::Cookie(&cookie),
        Some(AWAY),
        "GET",
        "/assistants",
        None,
        &[],
    )
    .await;
    assert_eq!(r.json["connections"], json!([]));
    let left: i64 = c
        .db
        .call(|dbs| {
            dbs.home
                .query_row("SELECT (SELECT count(*) FROM oauth_grant) + (SELECT count(*) FROM token WHERE kind = 'ai_assistant')", [], |r| r.get(0))
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(left, 0, "nothing of it is kept");
    let said = lock(&c.history)
        .recent_activity()
        .any(|a| a.text.as_deref() == Some("withdrew the AI assistant “Claude”"));
    assert!(said);
    let r = call(
        c,
        As::Cookie(&cookie),
        Some(AWAY),
        "DELETE",
        &format!("/assistants/{id}"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_code_is_used_once_by_its_client_with_its_verifier() {
    let (h, amy) = opened().await;
    let c = &h.core;
    let cookie = session(c, &amy);
    let token = |fields: Vec<(&'static str, String)>| async move {
        let f: Vec<(&str, &str)> = fields.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let r = post_form(c, "/oauth/token", &f).await;
        (r.status, r.json["error"].as_str().unwrap_or_default().to_owned())
    };
    let with = |code: &str, change: (&'static str, &str)| {
        let mut f = vec![
            ("grant_type", "authorization_code".to_owned()),
            ("code", code.to_owned()),
            ("client_id", CLAUDE.to_owned()),
            ("code_verifier", VERIFIER.to_owned()),
        ];
        f.retain(|(k, _)| *k != change.0);
        if !change.1.is_empty() {
            f.push((change.0, change.1.to_owned()));
        }
        f
    };
    let bad = StatusCode::BAD_REQUEST;

    // A wrong verifier: refused, and the code is gone with it.
    let code = allowed(c, &cookie, "see").await;
    let wrong = "x".repeat(43);
    assert_eq!(
        token(with(&code, ("code_verifier", &wrong))).await,
        (bad, "invalid_grant".into())
    );
    assert_eq!(
        token(with(&code, ("", ""))).await,
        (bad, "invalid_grant".into()),
        "the code went with the wrong try"
    );
    assert_eq!(assistants(c), 0);
    // A verifier that is not written as one, another client, another
    // redirect address, another resource.
    for change in [
        ("code_verifier", "short"),
        ("client_id", "https://other.example/client.json"),
        ("redirect_uri", "https://claude.ai/other"),
    ] {
        let code = allowed(c, &cookie, "see").await;
        assert_eq!(
            token(with(&code, change)).await,
            (bad, "invalid_grant".into()),
            "{change:?}"
        );
    }
    let code = allowed(c, &cookie, "see").await;
    assert_eq!(
        token(with(&code, ("resource", "https://other.mybrand.example/mcp/v1"))).await,
        (bad, "invalid_target".into())
    );
    // What is missing.
    for missing in ["code", "client_id", "code_verifier"] {
        let code = allowed(c, &cookie, "see").await;
        let mut f = with(&code, ("", ""));
        f.retain(|(k, _)| *k != missing);
        assert_eq!(token(f).await, (bad, "invalid_request".into()), "{missing}");
        // The code was not looked at: it still serves, once.
        if missing != "code" {
            assert_eq!(token(with(&code, ("", ""))).await.0, StatusCode::OK, "{missing}");
        }
    }
    assert_eq!(
        token(with("made-up", ("", ""))).await,
        (bad, "invalid_grant".into())
    );
    assert_eq!(
        token(vec![("grant_type", "password".into())]).await,
        (bad, "unsupported_grant_type".into())
    );
    assert_eq!(
        token(vec![("code", "x".into())]).await,
        (bad, "invalid_request".into())
    );
    let r = send(
        c,
        AWAY,
        "POST",
        "/oauth/token",
        &[("content-type", "application/json")],
        Some("{}".into()),
    )
    .await;
    assert_eq!(
        (r.status, r.json["error"].as_str()),
        (bad, Some("invalid_request")),
        "not a form"
    );
    let huge = format!("grant_type=authorization_code&code={}", "a".repeat(MAX_FORM));
    let r = send(
        c,
        AWAY,
        "POST",
        "/oauth/token",
        &[("content-type", "application/x-www-form-urlencoded")],
        Some(huge),
    )
    .await;
    assert_eq!(
        (r.status, r.json["error"].as_str()),
        (bad, Some("invalid_request")),
        "over 16 KiB"
    );

    // A code that has ended: 60 seconds.
    end_all(c).await;
    let code = allowed(c, &cookie, "see").await;
    for kept in lock(&c.mcp.oauth.st).codes.values_mut() {
        kept.made -= CODE_MS;
    }
    assert_eq!(
        token(with(&code, ("", ""))).await,
        (bad, "invalid_grant".into()),
        "ended"
    );
    assert_eq!(assistants(c), 0);

    // A code used a second time ends the connection made with it.
    let code = allowed(c, &cookie, "control").await;
    let t = exchanged(c, &code).await;
    assert_eq!(t.status, StatusCode::OK, "{}", t.json);
    let access = t.json["access_token"].as_str().unwrap().to_owned();
    assert_eq!(
        mcp(c, AWAY, &access, "tools/list", json!({})).await.status,
        StatusCode::OK
    );
    let again = exchanged(c, &code).await;
    assert_eq!(
        (again.status, again.json["error"].as_str()),
        (bad, Some("invalid_grant"))
    );
    assert_eq!(
        mcp(c, AWAY, &access, "tools/list", json!({})).await.status,
        StatusCode::UNAUTHORIZED
    );
    let n = refreshed(c, t.json["refresh_token"].as_str().unwrap()).await;
    assert_eq!(n.json["error"], "invalid_grant");
    assert_eq!(assistants(c), 0);
    let said = lock(&c.history).recent_activity().any(|a| {
        a.text.as_deref() == Some("the AI assistant “Claude” was disconnected: its code came a second time")
    });
    assert!(said);
}

#[tokio::test]
async fn a_refresh_token_is_replaced_and_a_replaced_one_ends_the_connection() {
    let (h, amy) = opened().await;
    let c = &h.core;
    let (access0, refresh0) = connected(c, &amy, "control").await;
    let ok = StatusCode::OK;
    let bad = StatusCode::BAD_REQUEST;

    let first = refreshed(c, &refresh0).await;
    assert_eq!(first.status, ok, "{}", first.json);
    let (access1, refresh1) = (
        first.json["access_token"].as_str().unwrap().to_owned(),
        first.json["refresh_token"].as_str().unwrap().to_owned(),
    );
    // The same refresh token again within ten seconds (the request went
    // twice, or the answer was lost): the same new tokens, and nothing ends.
    // The activity log says so, once for the renewal however often it comes:
    // a copy of the token riding along looks the same.
    let twice = |c: &Arc<Core>| {
        lock(&c.history)
            .recent_activity()
            .filter(|a| {
                a.text.as_deref()
                    == Some("the AI assistant “Claude” renewed its connection twice within 10 seconds and was answered the same tokens")
            })
            .count()
    };
    assert_eq!(twice(c), 0);
    for _ in 0..2 {
        let same = refreshed(c, &refresh0).await;
        assert_eq!(same.status, ok, "{}", same.json);
        assert_eq!(
            (
                same.json["access_token"].as_str(),
                same.json["refresh_token"].as_str()
            ),
            (Some(access1.as_str()), Some(refresh1.as_str()))
        );
        assert_eq!(twice(c), 1);
    }
    assert_eq!(mcp(c, AWAY, &access1, "tools/list", json!({})).await.status, ok);
    assert_eq!(
        mcp(c, AWAY, &access0, "tools/list", json!({})).await.status,
        StatusCode::UNAUTHORIZED
    );
    // The new one serves, and goes on.
    let second = refreshed(c, &refresh1).await;
    assert_eq!(second.status, ok, "{}", second.json);
    let refresh2 = second.json["refresh_token"].as_str().unwrap().to_owned();
    // The one before the last is two behind: no answer is kept for it.
    // A made-up token with the connection's id but not its family part
    // changes nothing.
    let id = &refresh2[..12];
    let forged = format!("{id}{}{}", "A".repeat(22), "B".repeat(43));
    let r = refreshed(c, &forged).await;
    assert_eq!((r.status, r.json["error"].as_str()), (bad, Some("invalid_grant")));
    let r = refreshed(c, "nonsense").await;
    assert_eq!((r.status, r.json["error"].as_str()), (bad, Some("invalid_grant")));
    assert_eq!(assistants(c), 1, "a guess ends nothing");
    // Another client's name, another resource, more than was allowed.
    for (k, v, error) in [
        ("client_id", "https://other.example/c.json", "invalid_grant"),
        ("resource", "https://other.example/mcp/v1", "invalid_target"),
    ] {
        let r = post_form(
            c,
            "/oauth/token",
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", &refresh2),
                (k, v),
            ],
        )
        .await;
        assert_eq!((r.status, r.json["error"].as_str()), (bad, Some(error)), "{k}");
    }
    assert_eq!(assistants(c), 1);
    // Without client_id the token itself says whose it is.
    let third = post_form(
        c,
        "/oauth/token",
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", &refresh2),
            ("scope", "see"),
        ],
    )
    .await;
    assert_eq!(third.status, ok, "{}", third.json);
    let (access3, refresh3) = (
        third.json["access_token"].as_str().unwrap().to_owned(),
        third.json["refresh_token"].as_str().unwrap().to_owned(),
    );

    // A replaced refresh token that comes again later, whatever its age,
    // ends the connection: the home cannot tell a thief from the client.
    lock(&c.mcp.oauth.st).again.clear(); // the ten seconds are over
    let r = refreshed(c, &refresh0).await;
    assert_eq!((r.status, r.json["error"].as_str()), (bad, Some("invalid_grant")));
    assert_eq!(assistants(c), 0);
    assert_eq!(
        mcp(c, AWAY, &access3, "tools/list", json!({})).await.status,
        StatusCode::UNAUTHORIZED
    );
    let r = refreshed(c, &refresh3).await;
    assert_eq!(r.json["error"], "invalid_grant", "the newest went with it");
    let said = lock(&c.history).recent_activity().any(|a| {
        a.text.as_deref()
            == Some("the AI assistant “Claude” was disconnected: a refresh token that had been replaced came again")
    });
    assert!(said);

    // A connection that may only view cannot ask for more when it renews.
    let (_, see) = connected(c, &amy, "see").await;
    let r = post_form(
        c,
        "/oauth/token",
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", &see),
            ("scope", "see control"),
        ],
    )
    .await;
    assert_eq!((r.status, r.json["error"].as_str()), (bad, Some("invalid_scope")));
    let r = refreshed(c, &see).await;
    assert_eq!((r.status, r.json["scope"].as_str()), (ok, Some("see")));

    // 30 days without a renewal: the connection is gone, and no longer listed.
    for t in lock(&c.tokens)
        .values_mut()
        .filter(|t| t.kind == crate::mcp::KIND)
    {
        t.expires = Some(now_ms() - 1);
    }
    let r = refreshed(c, r.json["refresh_token"].as_str().unwrap()).await;
    assert_eq!(r.json["error"], "invalid_grant");
    assert_eq!(assistants(c), 0);
}

#[tokio::test]
async fn a_renewal_that_cannot_be_written_did_not_happen() {
    let (h, amy) = opened().await;
    let c = &h.core;
    let (access, refresh) = connected(c, &amy, "control").await;
    let rename = |from: &'static str, to: &'static str| async move {
        c.db.call(move |dbs| {
            dbs.home
                .execute(&format!("ALTER TABLE {from} RENAME TO {to}"), [])
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    };
    let kept = || async {
        c.db.call(|dbs| {
            dbs.home
                .query_row("SELECT hash FROM token WHERE kind = 'ai_assistant'", [], |r| {
                    r.get::<_, String>(0)
                })
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap()
    };
    let before = kept().await;
    assert_eq!(before, crate::access::hash_secret(&access));

    // home.db takes no renewal: the client is told to try again, and not
    // that its token no longer serves.
    rename("oauth_grant", "oauth_grant_away").await;
    let r = refreshed(c, &refresh).await;
    assert_eq!(
        (r.status, r.json["error"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("temporarily_unavailable")),
        "{}",
        r.json
    );
    assert!(r.json.get("access_token").is_none());
    // Memory says what home.db says: the access token still serves, the
    // refresh token is the one that serves, and no answer is kept to give
    // again.
    assert_eq!(kept().await, before, "nothing was written");
    assert_eq!(
        mcp(c, AWAY, &access, "tools/list", json!({})).await.status,
        StatusCode::OK
    );
    assert!(lock(&c.mcp.oauth.st).again.is_empty());
    let r = refreshed(c, &refresh).await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE, "and again");
    assert_eq!(assistants(c), 1, "nothing ended");

    // Written again, the same refresh token renews.
    rename("oauth_grant_away", "oauth_grant").await;
    let r = refreshed(c, &refresh).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let renewed = r.json["access_token"].as_str().unwrap();
    assert_eq!(kept().await, crate::access::hash_secret(renewed));
    assert_eq!(
        mcp(c, AWAY, &access, "tools/list", json!({})).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        mcp(c, AWAY, renewed, "tools/list", json!({})).await.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn a_code_that_comes_again_while_it_is_exchanged_ends_the_connection() {
    let (h, amy) = opened().await;
    let c = &h.core;
    let cookie = session(c, &amy);
    let code = allowed(c, &cookie, "control").await;
    // Two requests with one code at once. The second finds the code used
    // while the first is still writing its connection, which then ends as
    // soon as it is made; were the first done already, the second would
    // end it. Either way nothing of the code serves afterwards.
    let (first, second) = tokio::join!(exchanged(c, &code), exchanged(c, &code));
    assert_eq!(
        (second.status, second.json["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_grant")),
        "{}",
        second.json
    );
    assert!(
        first.status == StatusCode::OK || first.json["error"] == "invalid_grant",
        "{}",
        first.json
    );
    assert_eq!(assistants(c), 0, "the connection made with it is ended");
    assert!(lock(&c.mcp.oauth.st).grants.is_empty());
    if let Some(access) = first.json["access_token"].as_str() {
        assert_eq!(
            mcp(c, AWAY, access, "tools/list", json!({})).await.status,
            StatusCode::UNAUTHORIZED
        );
    }
    let said = lock(&c.history).recent_activity().any(|a| {
        a.text.as_deref() == Some("the AI assistant “Claude” was disconnected: its code came a second time")
    });
    assert!(said);
    // A code that was refused for its verifier is used all the same.
    let code = allowed(c, &cookie, "see").await;
    let wrong = "x".repeat(43);
    let try_with = |verifier: String| {
        let code = code.clone();
        async move {
            post_form(
                c,
                "/oauth/token",
                &[
                    ("grant_type", "authorization_code"),
                    ("code", &code),
                    ("client_id", CLAUDE),
                    ("code_verifier", &verifier),
                ],
            )
            .await
        }
    };
    assert_eq!(try_with(wrong).await.json["error"], "invalid_grant");
    let r = try_with(VERIFIER.to_owned()).await;
    assert_eq!(
        r.json["error_description"], "the code was used already: a code is used once",
        "{}",
        r.json
    );
    assert_eq!(assistants(c), 0);
}

#[tokio::test]
async fn an_access_token_lives_an_hour_and_a_connection_can_be_revoked() {
    let (h, amy) = opened().await;
    let c = &h.core;
    let (access, refresh) = connected(c, &amy, "see").await;
    assert_eq!(
        mcp(c, AWAY, &access, "tools/list", json!({})).await.status,
        StatusCode::OK
    );
    // A view-only connection is offered the tools that read.
    let r = mcp(c, AWAY, &access, "tools/list", json!({})).await;
    let names: Vec<&str> = r.json["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"list_devices") && !names.contains(&"send_command"),
        "{names:?}"
    );
    // The hour is over: the access token no longer serves; a refresh does.
    for g in lock(&c.mcp.oauth.st).grants.values_mut() {
        g.access_until = now_ms() - 1;
    }
    let r = mcp(c, AWAY, &access, "tools/list", json!({})).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert!(
        r.headers["www-authenticate"]
            .to_str()
            .unwrap()
            .contains("invalid_token")
    );
    let n = refreshed(c, &refresh).await;
    assert_eq!(n.status, StatusCode::OK, "{}", n.json);
    let access = n.json["access_token"].as_str().unwrap().to_owned();
    let refresh = n.json["refresh_token"].as_str().unwrap().to_owned();
    assert_eq!(
        mcp(c, AWAY, &access, "tools/list", json!({})).await.status,
        StatusCode::OK
    );

    // Revoking: anything that is no token of a connection changes nothing.
    let r = post_form(c, "/oauth/revoke", &[("token", "made-up")]).await;
    assert_eq!(r.status, StatusCode::OK);
    let r = post_form(c, "/oauth/revoke", &[("token_type_hint", "access_token")]).await;
    assert_eq!(
        (r.status, r.json["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_request"))
    );
    assert_eq!(assistants(c), 1);
    // A connection made in Settings is not ended there.
    let (made, secret) = crate::mcp::add_connection(c, &amy, "p_home", "Claude on the laptop", Right::See)
        .await
        .unwrap();
    assert_eq!(
        post_form(c, "/oauth/revoke", &[("token", &secret)]).await.status,
        StatusCode::OK
    );
    assert_eq!(assistants(c), 2);
    // The refresh token ends its connection; so does the access token.
    assert_eq!(
        post_form(c, "/oauth/revoke", &[("token", &refresh), ("client_id", CLAUDE)])
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        mcp(c, AWAY, &access, "tools/list", json!({})).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(assistants(c), 1);
    let (access, refresh) = connected(c, &amy, "see").await;
    assert_eq!(
        post_form(c, "/oauth/revoke", &[("token", &access)]).await.status,
        StatusCode::OK
    );
    assert_eq!(refreshed(c, &refresh).await.json["error"], "invalid_grant");
    assert_eq!(assistants(c), 1);
    let said = lock(&c.history)
        .recent_activity()
        .filter(|a| a.text.as_deref() == Some("the AI assistant “Claude” disconnected"))
        .count();
    assert_eq!(said, 2);

    // A connection made at home stays at home: from away its token is told
    // to sign in; one made from away serves at home too.
    let r = mcp(c, AWAY, &secret, "tools/list", json!({})).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert!(
        r.headers["www-authenticate"]
            .to_str()
            .unwrap()
            .contains("resource_metadata=")
    );
    assert_eq!(
        mcp(c, NEAR, &secret, "tools/list", json!({})).await.status,
        StatusCode::OK
    );
    let (access, _) = connected(c, &amy, "see").await;
    assert_eq!(
        mcp(c, NEAR, &access, "tools/list", json!({})).await.status,
        StatusCode::OK
    );
    // `DELETE /tokens/{id}` ends either kind; what was kept beside goes too.
    let cookie = session(c, &amy);
    let id = lock(&c.tokens)
        .values()
        .find(|t| t.kind == crate::mcp::KIND && t.id != made.id)
        .map(|t| t.id.clone())
        .unwrap();
    let r = call(
        c,
        As::Cookie(&cookie),
        Some(NEAR),
        "DELETE",
        &format!("/tokens/{id}"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(
        mcp(c, AWAY, &access, "tools/list", json!({})).await.status,
        StatusCode::UNAUTHORIZED
    );
    let r = call(
        c,
        As::Cookie(&cookie),
        Some(NEAR),
        "GET",
        "/assistants",
        None,
        &[],
    )
    .await;
    assert_eq!(r.json["connections"].as_array().unwrap().len(), 1);
    assert_eq!(r.json["connections"][0]["away"], false);
    assert!(
        lock(&c.mcp.oauth.st).grants.is_empty(),
        "listing drops what a withdrawn connection left"
    );
}

#[tokio::test]
async fn the_page_asks_a_signed_in_person_from_away() {
    let (h, amy) = opened().await;
    let c = &h.core;
    let cy = "u_cy";
    let (amy_c, cy_c) = (session(c, &amy), session(c, cy));
    let asked = request(CLAUDE, CALLBACK);
    let with = |k: &str, v: Json| {
        let mut r = asked.clone();
        if v.is_null() {
            r.as_object_mut().unwrap().remove(k);
        } else {
            r[k] = v;
        }
        r
    };

    // Who may ask: a signed-in browser, from away.
    let body = json!({ "request": asked });
    let r = call(
        c,
        As::Nobody,
        Some(AWAY),
        "POST",
        "/assistants/authorize",
        Some(body.clone()),
        &[("host", HOST)],
    )
    .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let tool = tool_token(c, &amy, "tool", Rights::administrator());
    let r = call(
        c,
        As::Bearer(&tool),
        Some(AWAY),
        "POST",
        "/assistants/authorize",
        Some(body.clone()),
        &[("host", HOST)],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "a token allows no assistant");
    let r = call(
        c,
        As::Cookie(&amy_c),
        Some(NEAR),
        "POST",
        "/assistants/authorize",
        Some(body.clone()),
        &[("host", HOST)],
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "at home there is no such page");
    let r = call(
        c,
        As::Cookie(&amy_c),
        Some(AWAY),
        "POST",
        "/assistants/authorize",
        Some(json!({ "request": asked, "more": 1 })),
        &[("host", HOST)],
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    // A person limited to the home's network is not let in from away.
    let lan = person(
        c,
        "lan",
        Rights {
            home: Right::Control,
            home_network_only: true,
            ..Default::default()
        },
    )
    .await;
    let r = call(
        c,
        As::Cookie(&session(c, &lan)),
        Some(AWAY),
        "POST",
        "/assistants/authorize",
        Some(body),
        &[("host", HOST)],
    )
    .await;
    assert_eq!((r.status, r.code()), (StatusCode::FORBIDDEN, "home_network_only"));

    // What may be chosen: a person who may only see is offered that alone,
    // and so is anyone when the client asks to view only.
    let r = ask(c, &cy_c, &asked, None).await;
    assert_eq!(r.json["levels"], json!(["see"]), "{}", r.json);
    let r = ask(c, &cy_c, &asked, Some("control")).await;
    assert_eq!(
        (r.status, r.json["error"]["field"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("/decision"))
    );
    for (scope, levels) in [
        (json!("see"), json!(["see"])),
        (json!("control"), json!(["see", "control"])),
        (json!("see  control offline_access"), json!(["see", "control"])),
        (json!(""), json!(["see", "control"])),
        (Json::Null, json!(["see", "control"])),
    ] {
        let r = ask(c, &amy_c, &with("scope", scope.clone()), None).await;
        assert_eq!(r.json["levels"], levels, "{scope}");
    }
    let r = ask(c, &amy_c, &with("scope", json!("see")), Some("control")).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    // What is granted is what the person chose.
    let r = ask(c, &amy_c, &asked, Some("see")).await;
    let t = exchanged(c, &query(r.json["redirect"].as_str().unwrap())["code"]).await;
    assert_eq!(t.json["scope"], "see", "{}", t.json);

    // Cancel tells the client so, with its state and the home's address.
    let r = ask(c, &amy_c, &asked, Some("deny")).await;
    let q = query(r.json["redirect"].as_str().unwrap());
    assert_eq!(
        (q["error"].as_str(), q["state"].as_str(), q["iss"].as_str()),
        ("access_denied", "st4te", HOME)
    );
    assert!(!q.contains_key("code"));

    // Faults the client is told, with or without a decision.
    for (change, error) in [
        (with("response_type", json!("token")), "unsupported_response_type"),
        (with("response_type", Json::Null), "unsupported_response_type"),
        (with("code_challenge", Json::Null), "invalid_request"),
        (with("code_challenge", json!("short")), "invalid_request"),
        (with("code_challenge_method", json!("plain")), "invalid_request"),
        (with("code_challenge_method", Json::Null), "invalid_request"),
        (with("state", json!("s".repeat(MAX_PARAM + 1))), "invalid_request"),
        (with("scope", json!("admin")), "invalid_scope"),
        (with("scope", json!("s".repeat(MAX_SCOPE + 1))), "invalid_scope"),
        (
            with("resource", json!("https://other.mybrand.example/mcp/v1")),
            "invalid_target",
        ),
        (with("resource", json!(HOME)), "invalid_target"),
    ] {
        for decision in [None, Some("control")] {
            let r = ask(c, &amy_c, &change, decision).await;
            assert_eq!(r.status, StatusCode::OK, "{error}: {}", r.json);
            let redirect = r.json["redirect"].as_str().unwrap();
            assert!(redirect.starts_with(CALLBACK), "{redirect}");
            let q = query(redirect);
            assert_eq!(q["error"], error, "{redirect}");
            assert_eq!(q["iss"], HOME);
            assert!(!q.contains_key("code") && q.contains_key("error_description"));
        }
    }
    // No resource named is this home's; no state named, none is given back.
    let r = ask(c, &amy_c, &with("resource", Json::Null), Some("see")).await;
    assert!(
        query(r.json["redirect"].as_str().unwrap()).contains_key("code"),
        "{}",
        r.json
    );
    let r = ask(c, &amy_c, &with("state", Json::Null), Some("see")).await;
    assert!(!query(r.json["redirect"].as_str().unwrap()).contains_key("state"));

    // A client or a redirect address that is wrong is never sent on.
    for (change, code, status) in [
        (
            with("client_id", json!("oc_nosuchclient0000")),
            "client_unknown",
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            with("client_id", json!("claude")),
            "client_unknown",
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            with("client_id", json!("http://claude.ai/oauth/x")),
            "client_unknown",
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            with("client_id", json!("https://10.0.0.1/client.json")),
            "client_unknown",
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            with("client_id", Json::Null),
            "client_unknown",
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            with("client_id", json!("https://unserved.example/client.json")),
            "client_unreadable",
            StatusCode::BAD_GATEWAY,
        ),
        (
            with("redirect_uri", json!("https://evil.example/cb")),
            "redirect_refused",
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            with(
                "redirect_uri",
                json!("https://claude.ai/api/mcp/auth_callback?x=1"),
            ),
            "redirect_refused",
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        for decision in [None, Some("control"), Some("deny")] {
            let r = ask(c, &amy_c, &change, decision).await;
            assert_eq!((r.status, r.code()), (status, code), "{}", r.json);
            assert!(r.json.get("redirect").is_none());
        }
    }
    let r = ask(c, &amy_c, &with("client_id", json!(7)), None).await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::UNPROCESSABLE_ENTITY, "invalid")
    );
    // The one redirect address of a client may be left out.
    let r = ask(c, &amy_c, &with("redirect_uri", Json::Null), Some("deny")).await;
    assert!(
        r.json["redirect"].as_str().unwrap().starts_with(CALLBACK),
        "{}",
        r.json
    );

    // Five codes wait for one person at most; each lasts a minute.
    end_all(c).await;
    lock(&c.mcp.oauth.st).codes.clear();
    for _ in 0..CODES_PER_PERSON {
        assert_eq!(ask(c, &amy_c, &asked, Some("see")).await.status, StatusCode::OK);
    }
    let r = ask(c, &amy_c, &asked, Some("see")).await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::TOO_MANY_REQUESTS, "limit_reached")
    );
    assert_eq!(r.json["error"]["retry_after_s"], 60);
    assert_eq!(
        ask(c, &cy_c, &asked, Some("see")).await.status,
        StatusCode::OK,
        "another person's are their own"
    );
    for kept in lock(&c.mcp.oauth.st).codes.values_mut() {
        kept.made -= CODE_MS;
    }
    assert_eq!(
        ask(c, &amy_c, &asked, Some("see")).await.status,
        StatusCode::OK,
        "a minute later"
    );

    // Ten connections for one person, made here or in Settings.
    lock(&c.mcp.oauth.st).codes.clear();
    for i in 0..9 {
        crate::mcp::add_connection(c, &amy, "p_home", &format!("Assistant {i}"), Right::See)
            .await
            .unwrap();
    }
    let r = ask(c, &amy_c, &asked, Some("see")).await;
    let tenth = query(r.json["redirect"].as_str().unwrap())["code"].clone();
    let r = ask(c, &amy_c, &asked, Some("see")).await;
    let eleventh = query(r.json["redirect"].as_str().unwrap())["code"].clone();
    assert_eq!(exchanged(c, &tenth).await.status, StatusCode::OK);
    let r = exchanged(c, &eleventh).await;
    assert_eq!(
        (r.status, r.json["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_grant")),
        "the eleventh"
    );
    let r = ask(c, &amy_c, &asked, Some("see")).await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::TOO_MANY_REQUESTS, "limit_reached")
    );
    let r = ask(c, &amy_c, &asked, None).await;
    assert_eq!(r.status, StatusCode::OK, "asking who it is still answers");
    assert_eq!(
        connected(c, cy, "see").await.0.len(),
        43,
        "another person's count is their own"
    );

    // An administrator sees everyone's and withdraws any; others their own.
    let r = call(c, As::Cookie(&amy_c), Some(NEAR), "GET", "/assistants", None, &[]).await;
    assert_eq!(r.json["connections"].as_array().unwrap().len(), 11);
    let r = call(c, As::Cookie(&cy_c), Some(NEAR), "GET", "/assistants", None, &[]).await;
    let own = r.json["connections"].as_array().unwrap();
    assert_eq!(own.len(), 1);
    assert_eq!(own[0]["person"], cy);
    let anas = lock(&c.tokens)
        .values()
        .find(|t| t.kind == crate::mcp::KIND && t.person == amy)
        .map(|t| t.id.clone())
        .unwrap();
    let r = call(
        c,
        As::Cookie(&cy_c),
        Some(NEAR),
        "DELETE",
        &format!("/assistants/{anas}"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "not another person's");
    let cys = own[0]["id"].as_str().unwrap();
    let r = call(
        c,
        As::Cookie(&amy_c),
        Some(NEAR),
        "DELETE",
        &format!("/assistants/{cys}"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let said = lock(&c.history).recent_activity().any(|a| {
        a.text.as_deref() == Some("withdrew the AI assistant “Claude” of cy")
            && a.cause_id.as_deref() == Some(amy.as_str())
    });
    assert!(said);
}

#[tokio::test]
async fn a_clients_document_is_kept_and_its_last_good_copy_serves() {
    let (h, _) = opened().await;
    let c = &h.core;
    let url = "https://kept.example/oauth/client.json";
    let doc = |name: &str| {
        json!({ "client_id": url, "client_name": name, "redirect_uris": ["https://kept.example/cb"] })
            .to_string()
    };
    let now = now_ms();
    // Not served: unreadable, and nothing is kept of the try.
    fail(url, "kept.example answered HTTP 403");
    assert_eq!(
        clients::resolve(c, url, now).await,
        Err(NotKnown::Unreadable("kept.example answered HTTP 403".into()))
    );
    assert!(!lock(&c.mcp.oauth.st).clients.contains_key(url));
    // Fetched: kept for what its cache header says, within 5 minutes and a day.
    serve(url, &doc("First"), Some(1000));
    let first = clients::resolve(c, url, now).await.unwrap();
    assert_eq!(
        (first.name.as_str(), first.kind, first.fresh),
        ("First", Kind::Document, now + DOCUMENT_FRESH_MIN_MS)
    );
    serve(url, &doc("Second"), Some(7 * DAY));
    assert_eq!(
        clients::resolve(c, url, now + DOCUMENT_FRESH_MIN_MS - 1)
            .await
            .unwrap()
            .name,
        "First",
        "the copy serves"
    );
    let later = now + DOCUMENT_FRESH_MIN_MS;
    let second = clients::resolve(c, url, later).await.unwrap();
    assert_eq!(
        (second.name.as_str(), second.fresh),
        ("Second", later + DOCUMENT_FRESH_MAX_MS),
        "asked again"
    );
    // The host refuses for a while: the last good copy serves, for 30 days.
    fail(url, "kept.example answered HTTP 403");
    let stale = later + DOCUMENT_FRESH_MAX_MS + 1;
    assert_eq!(clients::resolve(c, url, stale).await.unwrap().name, "Second");
    assert!(matches!(
        clients::resolve(c, url, later + DOCUMENT_STALE_MS).await,
        Err(NotKnown::Unreadable(_))
    ));
    // A document that is no longer one is never replaced by its old copy.
    serve(url, &doc(""), None);
    assert!(matches!(
        clients::resolve(c, url, stale).await,
        Err(NotKnown::Unreadable(_))
    ));
    // It is in home.db, and read again when the core starts.
    serve(url, &doc("Third"), None);
    clients::resolve(c, url, stale).await.unwrap();
    let kept: (String, String) =
        c.db.call(move |dbs| {
            dbs.home
                .query_row("SELECT kind, name FROM oauth_client WHERE id = ?1", [url], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert_eq!(kept, ("document".into(), "Third".into()));
    // At most 20 documents: the one unused longest goes.
    for i in 0..MAX_DOCUMENTS {
        let other = format!("https://many.example/client-{i}.json");
        serve(&other, &json!({ "client_id": other, "client_name": "Many", "redirect_uris": ["https://many.example/cb"] }).to_string(), None);
        clients::resolve(c, &other, stale + 1 + i as i64).await.unwrap();
    }
    let st = lock(&c.mcp.oauth.st);
    assert_eq!(
        st.clients.values().filter(|x| x.kind == Kind::Document).count(),
        MAX_DOCUMENTS
    );
    assert!(!st.clients.contains_key(url), "the oldest went");
}

#[tokio::test]
async fn a_client_registers_and_fifty_are_kept() {
    let (h, amy) = opened().await;
    let c = &h.core;
    let register = |body: Json| async move {
        send(
            c,
            AWAY,
            "POST",
            "/oauth/register",
            &[("content-type", "application/json")],
            Some(body.to_string()),
        )
        .await
    };
    // As the contract's example registers.
    let asked: Json = serde_json::from_str(include_str!(
        "../../../../../contracts/examples/oauth/registration.oauth.json"
    ))
    .unwrap();
    let r = register(asked).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(r.headers["cache-control"], "no-store");
    let id = r.json["client_id"].as_str().unwrap().to_owned();
    assert!(id.starts_with("oc_") && id.len() == 19, "{id}");
    let mut expected: Json = serde_json::from_str(include_str!(
        "../../../../../contracts/examples/oauth/registered.oauth.json"
    ))
    .unwrap();
    expected["client_id"] = json!(id);
    expected["client_id_issued_at"] = r.json["client_id_issued_at"].clone();
    assert_eq!(r.json, expected, "the answer is the contract's, with no secret");

    // The page knows it by its registration, and vouches with where it is sent.
    let cookie = session(c, &amy);
    let r = ask(c, &cookie, &request(&id, CALLBACK), None).await;
    assert_eq!(
        r.json["client"],
        json!({ "name": "Claude", "host": "claude.ai", "redirect_host": "claude.ai", "own_computer": false, "known_by": "registration" })
    );
    // What is wrong with its request is said on the page and the browser
    // stays: anyone registers any redirect address, and a link to the page
    // sends nobody there unasked. Cancel, the person's own click, goes there.
    for (k, v, field) in [
        (
            "resource",
            json!("https://other.example/mcp/v1"),
            "/request/resource",
        ),
        ("response_type", json!("token"), "/request/response_type"),
        ("code_challenge", json!("short"), "/request/code_challenge"),
        (
            "code_challenge_method",
            json!("plain"),
            "/request/code_challenge_method",
        ),
        ("scope", json!("admin"), "/request/scope"),
        ("state", json!("s".repeat(MAX_PARAM + 1)), "/request/state"),
    ] {
        let mut wrong = request(&id, CALLBACK);
        wrong[k] = v;
        for decision in [None, Some("see"), Some("deny")] {
            let r = ask(c, &cookie, &wrong, decision).await;
            assert_eq!(
                (r.status, r.code(), r.json["error"]["field"].as_str()),
                (StatusCode::UNPROCESSABLE_ENTITY, "invalid", Some(field)),
                "{}",
                r.json
            );
            assert!(r.json.get("redirect").is_none(), "{k}");
        }
    }
    let r = ask(c, &cookie, &request(&id, CALLBACK), Some("deny")).await;
    let q = query(r.json["redirect"].as_str().unwrap());
    assert_eq!((q["error"].as_str(), q["iss"].as_str()), ("access_denied", HOME));
    // A program on the person's own computer, on whatever port it chose.
    let r =
        register(json!({ "redirect_uris": ["http://127.0.0.1/callback"], "client_name": "  A\u{7} tool " }))
            .await;
    let local = r.json["client_id"].as_str().unwrap().to_owned();
    assert_eq!(r.json["client_name"], "A tool");
    let asked = request(&local, "http://127.0.0.1:43117/callback");
    let r = ask(c, &cookie, &asked, None).await;
    assert_eq!(
        r.json["client"],
        json!({ "name": "A tool", "host": "127.0.0.1:43117", "redirect_host": "127.0.0.1:43117", "own_computer": true, "known_by": "registration" })
    );
    let r = ask(c, &cookie, &asked, Some("see")).await;
    let redirect = r.json["redirect"].as_str().unwrap();
    assert!(
        redirect.starts_with("http://127.0.0.1:43117/callback?code="),
        "{redirect}"
    );
    let t = post_form(
        c,
        "/oauth/token",
        &[
            ("grant_type", "authorization_code"),
            ("code", &query(redirect)["code"]),
            ("client_id", &local),
            ("code_verifier", VERIFIER),
        ],
    )
    .await;
    assert_eq!(t.status, StatusCode::OK, "{}", t.json);
    // Its port must be named: only the program knows it.
    let mut no_redirect = asked.clone();
    no_redirect.as_object_mut().unwrap().remove("redirect_uri");
    assert_eq!(
        ask(c, &cookie, &no_redirect, None).await.code(),
        "redirect_refused"
    );
    // A name left out is the host it is sent to.
    let r = register(json!({ "redirect_uris": ["https://app.example/cb", "https://app.example/cb"] })).await;
    assert_eq!(
        (
            r.json["client_name"].as_str(),
            r.json["redirect_uris"].as_array().map(Vec::len)
        ),
        (Some("app.example"), Some(1))
    );

    // What cannot be taken.
    for (body, error) in [
        (json!({}), "invalid_redirect_uri"),
        (json!({ "redirect_uris": [] }), "invalid_redirect_uri"),
        (
            json!({ "redirect_uris": "https://x.example/cb" }),
            "invalid_redirect_uri",
        ),
        (
            json!({ "redirect_uris": ["http://x.example/cb"] }),
            "invalid_redirect_uri",
        ),
        (
            json!({ "redirect_uris": ["https://x.example/cb#f"] }),
            "invalid_redirect_uri",
        ),
        (json!({ "redirect_uris": [7] }), "invalid_redirect_uri"),
        (
            json!({ "redirect_uris": (0..11).map(|i| format!("https://x.example/{i}")).collect::<Vec<_>>() }),
            "invalid_redirect_uri",
        ),
        (
            json!({ "redirect_uris": ["https://x.example/cb"], "client_name": 7 }),
            "invalid_client_metadata",
        ),
        (json!([1]), "invalid_client_metadata"),
    ] {
        // From another address: registrations are counted for each address.
        let r = send(
            c,
            "198.51.100.9",
            "POST",
            "/oauth/register",
            &[],
            Some(body.to_string()),
        )
        .await;
        assert_eq!(
            (r.status, r.json["error"].as_str()),
            (StatusCode::BAD_REQUEST, Some(error)),
            "{body}"
        );
    }
    let r = send(
        c,
        "198.51.100.10",
        "POST",
        "/oauth/register",
        &[],
        Some(format!(
            "{{\"redirect_uris\":[\"https://x.example/{}\"]}}",
            "a".repeat(MAX_FORM)
        )),
    )
    .await;
    assert_eq!(
        (r.status, r.json["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_client_metadata")),
        "over 16 KiB"
    );
    // Three addresses of 1,900 characters each are more than 4,000 together.
    let long: Vec<String> = (0..3)
        .map(|i| format!("https://x.example/{i}{}", "a".repeat(1900)))
        .collect();
    let r = send(
        c,
        "198.51.100.10",
        "POST",
        "/oauth/register",
        &[],
        Some(json!({ "redirect_uris": long }).to_string()),
    )
    .await;
    assert_eq!(
        (r.status, r.json["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_redirect_uri")),
        "over 4,000 characters together"
    );

    // Ten registrations a minute from one address; others go on. They are
    // counted by the minute of the clock: a run that crosses into the next
    // minute starts again.
    loop {
        let minute = minute_now();
        {
            let mut st = lock(&c.mcp.oauth.st);
            st.counted.clear();
            st.registered = (minute, 0);
        }
        let mut made = Vec::new();
        for _ in 0..REGISTRATIONS_PER_MINUTE {
            made.push(
                register(json!({ "redirect_uris": ["https://x.example/cb"] }))
                    .await
                    .status,
            );
        }
        let over = register(json!({ "redirect_uris": ["https://x.example/cb"] })).await;
        let other = send(
            c,
            "198.51.100.4",
            "POST",
            "/oauth/register",
            &[],
            Some(json!({ "redirect_uris": ["https://y.example/cb"] }).to_string()),
        )
        .await;
        if minute_now() != minute {
            continue;
        }
        assert!(made.iter().all(|s| *s == StatusCode::CREATED), "{made:?}");
        assert_eq!(
            (over.status, over.json["error"].as_str()),
            (StatusCode::TOO_MANY_REQUESTS, Some("temporarily_unavailable"))
        );
        let wait = over.headers["retry-after"].to_str().unwrap();
        assert!(wait.parse::<u32>().unwrap() <= 60, "{wait}");
        assert_eq!(other.status, StatusCode::CREATED, "another address");
        break;
    }

    // Fifty are kept. Anyone on the internet registers, so who goes for a
    // new one decides whether strangers can make the home forget the
    // clients people use: first one that no signed-in person's page ever
    // asked about, the oldest of them. Here `id` was asked about by Amy's
    // page and `local` has her connection; the rest are strangers'.
    let now = now_ms();
    lock(&c.mcp.oauth.st)
        .clients
        .retain(|k, _| *k == id || *k == local);
    let stranger = |i: usize, at: i64| async move {
        let asked = json!({ "redirect_uris": [format!("https://c{i}.example/cb")] });
        clients::register(c, asked.as_object().unwrap(), at)
            .await
            .unwrap()
            .id
    };
    let mut strangers = Vec::new();
    for i in 0..MAX_CLIENTS - 2 {
        strangers.push(stranger(i, now + 10 + i as i64).await);
    }
    assert_eq!(lock(&c.mcp.oauth.st).clients.len(), MAX_CLIENTS);
    // Fifty more of them displace each other, and nobody else.
    let mut newest = String::new();
    for i in 0..MAX_CLIENTS {
        newest = stranger(100 + i, now + 1000 + i as i64).await;
    }
    {
        let st = lock(&c.mcp.oauth.st);
        assert_eq!(st.clients.len(), MAX_CLIENTS);
        assert!(
            st.clients.contains_key(&id),
            "one a person's page asked about stays"
        );
        assert!(st.clients.contains_key(&local), "one with a connection stays");
        assert!(
            strangers.iter().all(|s| !st.clients.contains_key(s)),
            "those never asked about went, the oldest first"
        );
        assert!(st.clients.contains_key(&newest));
    }
    assert_eq!(
        ask(c, &cookie, &request(&id, CALLBACK), None).await.status,
        StatusCode::OK,
        "the client a person uses is still known"
    );
    let (gone, new) = (strangers[0].clone(), newest.clone());
    let kept: (i64, i64) =
        c.db.call(move |dbs| {
            let count = |id: &str| {
                dbs.home
                    .query_row("SELECT count(*) FROM oauth_client WHERE id = ?1", [id], |r| {
                        r.get(0)
                    })
                    .map_err(|e| e.to_string())
            };
            Ok((count(&gone)?, count(&new)?))
        })
        .await
        .unwrap();
    assert_eq!(kept, (0, 1), "home.db follows");
    // When every one without a connection was asked about, the one asked
    // about longest ago goes; one with a connection never does, however
    // long ago it was asked about.
    {
        let mut st = lock(&c.mcp.oauth.st);
        let local_made = st.clients[&local].made;
        for cl in st.clients.values_mut() {
            cl.used = now + 50_000;
        }
        st.clients.get_mut(&local).unwrap().used = local_made + 1;
        st.clients.get_mut(&id).unwrap().used = local_made + 2;
    }
    let newest = stranger(200, now + 60_000).await;
    {
        let st = lock(&c.mcp.oauth.st);
        assert_eq!(st.clients.len(), MAX_CLIENTS);
        assert!(
            !st.clients.contains_key(&id),
            "the one asked about longest ago went"
        );
        assert!(st.clients.contains_key(&newest) && st.clients.contains_key(&local));
    }
    assert_eq!(
        ask(c, &cookie, &request(&id, CALLBACK), None).await.code(),
        "client_unknown"
    );
    // When every one of the fifty has a connection there is no room, and
    // the registration is told to come again.
    {
        let mut st = lock(&c.mcp.oauth.st);
        st.registered = (0, 0);
        let model = st.grants.values().next().unwrap().clone();
        let ids: Vec<String> = st.clients.keys().cloned().collect();
        for (i, client) in ids.into_iter().enumerate() {
            let token = format!("t_fake{i:05}");
            st.grants.insert(
                token.clone(),
                grants::Grant {
                    token,
                    client,
                    ..model.clone()
                },
            );
        }
    }
    let r = send(
        c,
        "198.51.100.77",
        "POST",
        "/oauth/register",
        &[],
        Some(json!({ "redirect_uris": ["https://no-room.example/cb"] }).to_string()),
    )
    .await;
    assert_eq!(
        (r.status, r.json["error"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("temporarily_unavailable")),
        "{}",
        r.json
    );
    {
        let mut st = lock(&c.mcp.oauth.st);
        assert_eq!(st.clients.len(), MAX_CLIENTS);
        assert!(
            !st.clients
                .values()
                .any(|x| x.redirects == ["https://no-room.example/cb"])
        );
        st.grants.retain(|k, _| !k.starts_with("t_fake"));
    }
    let (gone, new) = (id.clone(), newest.clone());
    let kept: (i64, i64) =
        c.db.call(move |dbs| {
            let count = |id: &str| {
                dbs.home
                    .query_row("SELECT count(*) FROM oauth_client WHERE id = ?1", [id], |r| {
                        r.get(0)
                    })
                    .map_err(|e| e.to_string())
            };
            Ok((count(&gone)?, count(&new)?))
        })
        .await
        .unwrap();
    assert_eq!(kept, (0, 1), "home.db follows");
    let r = refreshed_as(c, t.json["refresh_token"].as_str().unwrap(), &local).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // One unused for 30 days is forgotten.
    assert!(matches!(
        clients::resolve(c, &local, now + CLIENT_IDLE_MS + 2000).await,
        Err(NotKnown::Unknown)
    ));
    let r = refreshed_as(c, r.json["refresh_token"].as_str().unwrap(), &local).await;
    assert_eq!(r.status, StatusCode::OK, "the connection goes on");
}

async fn refreshed_as(core: &Arc<Core>, refresh: &str, client: &str) -> Answer {
    post_form(
        core,
        "/oauth/token",
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh),
            ("client_id", client),
        ],
    )
    .await
}

#[tokio::test]
async fn token_requests_are_counted_for_each_address() {
    let (h, _) = opened().await;
    let c = &h.core;
    let try_one = |from: &'static str, path: &'static str| async move {
        send(
            c,
            from,
            "POST",
            path,
            &[("content-type", "application/x-www-form-urlencoded")],
            Some("grant_type=refresh_token&refresh_token=x&token=x".into()),
        )
        .await
    };
    // Requests are counted by the minute of the clock: a run that crosses
    // into the next minute starts again.
    loop {
        let minute = minute_now();
        lock(&c.mcp.oauth.st).counted.clear();
        let mut within = Vec::new();
        for i in 0..TOKEN_CALLS_PER_MINUTE {
            let path = if i % 2 == 0 {
                "/oauth/token"
            } else {
                "/oauth/revoke"
            };
            within.push(try_one(AWAY, path).await.status);
        }
        let mut over = Vec::new();
        for path in ["/oauth/token", "/oauth/revoke"] {
            over.push((path, try_one(AWAY, path).await));
        }
        let other = try_one("198.51.100.4", "/oauth/token").await;
        if minute_now() != minute {
            continue;
        }
        assert!(
            within.iter().all(|s| *s != StatusCode::TOO_MANY_REQUESTS),
            "{within:?}"
        );
        for (path, r) in over {
            assert_eq!(
                (r.status, r.json["error"].as_str()),
                (StatusCode::TOO_MANY_REQUESTS, Some("temporarily_unavailable")),
                "{path}"
            );
            assert!(r.headers.contains_key("retry-after"));
        }
        assert_eq!(other.status, StatusCode::BAD_REQUEST, "another address");
        break;
    }
}

/// The minute of the clock, by which requests are counted.
fn minute_now() -> i64 {
    now_ms().div_euclid(MINUTE)
}

#[test]
fn an_ipv6_address_is_counted_as_its_network() {
    let as_ = |ip: &str| counted_as(ip.parse().unwrap());
    assert_eq!(as_("203.0.113.7"), "203.0.113.7");
    assert_eq!(
        as_("::ffff:203.0.113.7"),
        "203.0.113.7",
        "an IPv4 address in IPv6 clothes"
    );
    assert_eq!(as_("2001:db8:5:6::1"), "2001:db8:5:6::/64");
    assert_eq!(
        as_("2001:db8:5:6:ffff:ffff:ffff:ffff"),
        "2001:db8:5:6::/64",
        "the same network"
    );
    assert_eq!(as_("2001:db8:5:7::1"), "2001:db8:5:7::/64", "the next one");

    // The table of what is counted: 1,024 keys in a minute. A further key
    // is not counted and is told so, which is not a refusal; one that is
    // counted goes on to its own limit; the next minute starts empty.
    let o = OAuth::default();
    let now = 1_700_000_000_000;
    for i in 0..MAX_COUNTED {
        assert_eq!(o.count(&format!("token:{i}"), now, 2), Counted::Within);
    }
    assert_eq!(o.count("token:further", now, 2), Counted::Full(40));
    assert_eq!(lock(&o.st).counted.len(), MAX_COUNTED, "nothing more is kept");
    assert_eq!(o.count("token:0", now, 2), Counted::Within);
    assert_eq!(o.count("token:0", now, 2), Counted::Over(40));
    assert_eq!(o.count("token:further", now + MINUTE, 2), Counted::Within);
    assert_eq!(lock(&o.st).counted.len(), 1);
    // Registrations in all are counted beside the table.
    for _ in 0..REGISTRATIONS_PER_MINUTE_IN_ALL {
        assert_eq!(o.count_registration(now), None);
    }
    assert_eq!(o.count_registration(now), Some(40));
    assert_eq!(o.count_registration(now + MINUTE), None);
}

#[tokio::test]
async fn one_sender_with_many_addresses_shuts_no_assistant_out() {
    let (h, _) = opened().await;
    let c = &h.core;
    let post = |from: &str, path: &'static str| {
        let from = from.to_owned();
        async move {
            let (kind, body) = if path == "/oauth/register" {
                (
                    "application/json",
                    r#"{"redirect_uris":["https://x.example/cb"]}"#,
                )
            } else {
                (
                    "application/x-www-form-urlencoded",
                    "grant_type=refresh_token&refresh_token=x&token=x",
                )
            };
            send(
                c,
                &from,
                "POST",
                path,
                &[("content-type", kind)],
                Some(body.into()),
            )
            .await
        }
    };

    // Sixty requests from sixty addresses of one IPv6 network are that
    // network's sixty: a network of 64 bits is one sender.
    loop {
        let minute = minute_now();
        lock(&c.mcp.oauth.st).counted.clear();
        let mut within = Vec::new();
        for i in 0..TOKEN_CALLS_PER_MINUTE {
            within.push(post(&format!("2001:db8:5:6::{i:x}"), "/oauth/token").await.status);
        }
        let same_network = post("2001:db8:5:6:aaaa:bbbb:cccc:dddd", "/oauth/token").await;
        let next_network = post("2001:db8:5:7::1", "/oauth/token").await;
        if minute_now() != minute {
            continue;
        }
        assert!(within.iter().all(|s| *s == StatusCode::BAD_REQUEST), "{within:?}");
        assert_eq!(
            (
                same_network.status,
                same_network.json["error_description"].as_str()
            ),
            (
                StatusCode::TOO_MANY_REQUESTS,
                Some("too many requests from this address: at most 60 a minute")
            )
        );
        assert_eq!(next_network.status, StatusCode::BAD_REQUEST);
        assert_eq!(lock(&c.mcp.oauth.st).counted.len(), 2);
        break;
    }

    // 1,024 networks are counted in this minute, one address at its limit:
    // the table is full. Claude's servers, which sent nothing yet, renew and
    // revoke all the same, uncounted; a registration, which writes, waits
    // and is told why; who is over their own limit still is.
    loop {
        let minute = minute_now();
        {
            let mut st = lock(&c.mcp.oauth.st);
            st.counted.clear();
            for i in 0..MAX_COUNTED - 1 {
                st.counted
                    .insert(format!("token:2001:db8:0:{i:x}::/64"), (minute, 1));
            }
            st.counted
                .insert("token:198.51.100.200".into(), (minute, TOKEN_CALLS_PER_MINUTE));
        }
        let token = post("160.79.105.77", "/oauth/token").await;
        let revoke = post("160.79.105.78", "/oauth/revoke").await;
        let register = post("160.79.105.79", "/oauth/register").await;
        let over = post("198.51.100.200", "/oauth/token").await;
        let (size, clients) = {
            let st = lock(&c.mcp.oauth.st);
            (st.counted.len(), st.clients.len())
        };
        if minute_now() != minute {
            continue;
        }
        assert_eq!(
            (token.status, token.json["error"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_grant")),
            "an address not counted is answered: {}",
            token.json
        );
        assert_eq!(revoke.status, StatusCode::OK);
        assert_eq!(
            (register.status, register.json["error_description"].as_str()),
            (
                StatusCode::TOO_MANY_REQUESTS,
                Some("too many addresses are sending requests: a registration waits for the next minute")
            )
        );
        let wait: u32 = register.headers["retry-after"].to_str().unwrap().parse().unwrap();
        assert!((1..=60).contains(&wait));
        assert_eq!(
            (over.status, over.json["error_description"].as_str()),
            (
                StatusCode::TOO_MANY_REQUESTS,
                Some("too many requests from this address: at most 60 a minute")
            )
        );
        assert_eq!((size, clients), (MAX_COUNTED, 0), "nothing more is kept");
        break;
    }
    // The next minute the table starts again.
    {
        let mut st = lock(&c.mcp.oauth.st);
        for (m, _) in st.counted.values_mut() {
            *m -= 1;
        }
    }
    assert_eq!(
        post("160.79.105.79", "/oauth/register").await.status,
        StatusCode::CREATED
    );
    assert!(lock(&c.mcp.oauth.st).counted.len() <= 2);
}

#[tokio::test]
async fn a_persons_page_has_few_documents_fetched() {
    let (h, amy) = opened().await;
    let c = &h.core;
    let (cookie, cy) = (session(c, &amy), session(c, "u_cy"));
    let who = |cookie: &str, client: &str| {
        let (cookie, asked) = (cookie.to_owned(), request(client, CALLBACK));
        async move {
            let r = ask(c, &cookie, &asked, None).await;
            (
                r.status,
                r.code().to_owned(),
                r.json["error"]["retry_after_s"].as_i64(),
            )
        }
    };
    let unreadable = (StatusCode::BAD_GATEWAY, "client_unreadable".to_owned(), None);
    assert_eq!(who(&cookie, CLAUDE).await.0, StatusCode::OK, "fetched and kept");

    // Six fetches a minute for one person, whatever comes of them. A copy
    // that is fresh is not fetched and not counted; another person's count
    // is their own.
    loop {
        let minute = minute_now();
        lock(&c.mcp.oauth.st).counted.clear();
        let mut answers = Vec::new();
        for i in 0..=FETCHES_PER_MINUTE {
            answers.push(who(&cookie, &format!("https://probe{i}.example/client.json")).await);
        }
        let kept = who(&cookie, CLAUDE).await;
        let other = who(&cy, "https://probe-cy.example/client.json").await;
        if minute_now() != minute {
            continue;
        }
        let (last, first) = answers.split_last().unwrap();
        assert!(first.iter().all(|a| *a == unreadable), "{first:?}");
        assert_eq!(
            (last.0, last.1.as_str()),
            (StatusCode::TOO_MANY_REQUESTS, "limit_reached")
        );
        assert!(last.2.is_some_and(|s| (1..=60).contains(&s)), "{last:?}");
        assert_eq!(kept.0, StatusCode::OK);
        assert_eq!(other, unreadable);
        break;
    }

    // Four at one time for the home: a fifth waits, or is served the last
    // good copy when one is kept. A fetch gives its place back whatever
    // came of it.
    {
        let mut st = lock(&c.mcp.oauth.st);
        st.counted.clear();
        st.fetching = FETCHES_AT_ONCE;
    }
    assert_eq!(
        who(&cookie, "https://busy.example/client.json").await,
        (
            StatusCode::TOO_MANY_REQUESTS,
            "limit_reached".to_owned(),
            Some(DOCUMENT_FETCH.as_secs() as i64)
        )
    );
    lock(&c.mcp.oauth.st).clients.get_mut(CLAUDE).unwrap().fresh = 0;
    assert_eq!(
        who(&cookie, CLAUDE).await.0,
        StatusCode::OK,
        "the copy kept serves"
    );
    assert_eq!(lock(&c.mcp.oauth.st).fetching, FETCHES_AT_ONCE);
    lock(&c.mcp.oauth.st).fetching = 0;
    assert_eq!(who(&cookie, "https://busy.example/client.json").await, unreadable);
    assert_eq!(who(&cookie, CLAUDE).await.0, StatusCode::OK);
    assert_eq!(lock(&c.mcp.oauth.st).fetching, 0);
}

#[tokio::test]
async fn what_is_kept_is_read_again_when_the_core_starts() {
    let (h, amy) = opened().await;
    let c = &h.core;
    let (access, refresh) = connected(c, &amy, "control").await;
    let asked = json!({ "redirect_uris": ["https://app.example/cb"], "client_name": "App" });
    let app = clients::register(c, asked.as_object().unwrap(), now_ms())
        .await
        .unwrap();
    // An ended connection and a client long unused, which a start drops.
    let (_, old) = connected(c, &amy, "see").await;
    let old_id = old[..12].to_owned();
    let stale = clients::register(
        c,
        json!({ "redirect_uris": ["https://stale.example/cb"] })
            .as_object()
            .unwrap(),
        now_ms(),
    )
    .await
    .unwrap();
    let (old2, stale2) = (old_id.clone(), stale.id.clone());
    c.db.call(move |dbs| {
        let e = |e: rusqlite::Error| e.to_string();
        dbs.home
            .execute("UPDATE token SET expires = 1 WHERE id = ?1", [old2])
            .map_err(e)?;
        dbs.home
            .execute("UPDATE oauth_client SET used = 1 WHERE id = ?1", [stale2])
            .map_err(e)?;
        Ok(())
    })
    .await
    .unwrap();

    // A second core on the same files: what the first one wrote.
    let again = Core::open(crate::core::Config {
        data_dir: h.dir.clone(),
        runtime_dir: h.dir.join("run2"),
        listen: "127.0.0.1:0".into(),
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
    })
    .await
    .unwrap();
    lock(&again.model).meta.setup_done = true;
    assert!(again.mcp.oauth.away(), "the setting");
    {
        let st = lock(&again.mcp.oauth.st);
        assert_eq!(st.grants.len(), 1, "the connection that lives");
        assert!(st.clients.contains_key(&app.id) && st.clients.contains_key(CLAUDE));
        assert!(!st.clients.contains_key(&stale.id), "unused for 30 days");
        assert_eq!(st.clients[CLAUDE].kind, Kind::Document);
        assert_eq!(st.clients[&app.id].redirects, ["https://app.example/cb"]);
    }
    assert!(!lock(&again.tokens).values().any(|t| t.id == old_id), "ended");
    assert_eq!(
        mcp(&again, AWAY, &access, "tools/list", json!({})).await.status,
        StatusCode::OK
    );
    let n = refreshed(&again, &refresh).await;
    assert_eq!(n.status, StatusCode::OK, "{}", n.json);
    assert_eq!(refreshed(&again, &old).await.json["error"], "invalid_grant");
}

/// A body that sends `part` and then nothing more, given up 50 ms later as
/// the listeners give one up after their time (serving.rs).
fn stopping(part: &'static str) -> HttpBody {
    use futures_util::StreamExt;
    let parts = futures_util::stream::iter([Ok::<_, std::io::Error>(bytes::Bytes::from_static(
        part.as_bytes(),
    ))])
    .chain(futures_util::stream::pending());
    HttpBody::new(crate::serving::Paced::new(
        HttpBody::from_stream(parts),
        std::time::Duration::from_millis(50),
    ))
}

/// A body that stopped arriving (serving.rs) is answered at once, as OAuth
/// answers a request it cannot take: `400` with `invalid_request`, its
/// description saying that the body stopped arriving, and not to be kept,
/// at the token, revocation and registration endpoints alike. One too large
/// is no body, which each endpoint refuses as it says.
#[tokio::test]
async fn a_body_that_stopped_is_an_invalid_request() {
    let (h, _) = opened().await;
    let form = "application/x-www-form-urlencoded";
    for (path, kind, part) in [
        ("/oauth/token", form, "grant_type=refresh_tok"),
        ("/oauth/revoke", form, "token=tk"),
        ("/oauth/register", "application/json", r#"{"redirect_uris":"#),
    ] {
        let a = send_body(
            &h.core,
            AWAY,
            "POST",
            path,
            &[("content-type", kind)],
            stopping(part),
        )
        .await;
        assert_eq!(a.status, StatusCode::BAD_REQUEST, "{path}: {}", a.json);
        assert_eq!(a.json["error"], "invalid_request", "{path}: {}", a.json);
        assert!(
            a.json["error_description"]
                .as_str()
                .is_some_and(|d| d.starts_with("the request's body stopped arriving")),
            "{path}: {}",
            a.json
        );
        assert_eq!(
            a.headers.get(header::CACHE_CONTROL).map(|v| v.as_bytes()),
            Some(&b"no-store"[..]),
            "{path}"
        );
    }
    let large = HttpBody::from(vec![b'a'; MAX_FORM + 1]);
    assert!(matches!(read(large).await, Ok(None)));
}
