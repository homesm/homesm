//! Serves the web UI's files from its folder, its page at the paths it draws
//! ([`PAGES`]) and `/robots.txt`, and finishes every answer to a request with
//! the headers it carries ([`headers`]).

use std::collections::HashMap;
use std::io::SeekFrom;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncSeekExt, BufReader};

use crate::core::Core;

/// The largest file served (the UI's files are far smaller).
const MAX_FILE: u64 = 8 * 1024 * 1024;

/// What every answer tells search engines and other crawlers, in the header
/// `X-Robots-Tag` and in the pages' `<meta name="robots">`: a home is never
/// meant to be found by one, so there is no setting (architecture.md, A58).
pub const ROBOTS_TAG: &str = "noindex, nofollow, noarchive, nosnippet, noimageindex";

/// `/robots.txt`: every crawler, the whole home; and the same to crawlers
/// that collect pages to train AI models and read that name.
pub const ROBOTS_TXT: &str = "User-agent: *\nDisallow: /\n\nUser-agent: __usage_ai-training\nDisallow: /\n";

/// The paths the web UI draws a page at, as its router names them
/// (`ui/src/app.tsx`, whose routes a test compares with these): a segment
/// that starts with `:` stands for any one segment. The core answers the
/// UI's page at these paths and `404` at every other path that is no file of
/// the UI, so that a home answers nothing at an address it does not have
/// (docs/contracts/api.md, "Search engines").
pub const PAGES: &[&str] = &[
    "/",
    "/homes",
    "/building",
    "/move-in",
    "/room/:id",
    "/room/:id/lighting",
    "/page-draft/:id",
    "/page/:id",
    "/device/:id",
    "/places",
    "/add",
    "/add/descriptions",
    "/add/:how",
    "/devices",
    "/lists",
    "/lists/:id",
    "/calendar",
    "/calendar/:id",
    "/networks",
    "/networks/machine",
    "/networks/machine/:name",
    "/networks/:kind",
    "/networks/:module/:id",
    "/settings/networks/:kind",
    "/settings/networks/:module/:id",
    "/modules",
    "/automation",
    "/automation/:type",
    "/automation/:type/new",
    "/automation/:type/:id/runs",
    "/automation/:type/:id",
    "/notifications",
    "/chat",
    "/chat/notifications",
    "/chat/:cv",
    "/energy",
    "/energy/:tab",
    "/radar",
    "/plan",
    "/people",
    "/people/map",
    "/people/groups/:id",
    "/people/:id",
    "/people/:id/calendar-apps",
    "/settings",
    "/settings/connection/:name",
    "/settings/marketplace/:publisher/:name",
    "/settings/:section",
    // Drawn before the router: the page that connects an AI assistant.
    "/oauth/authorize",
];

/// Whether the web UI draws a page at `path`, one of [`PAGES`], compared as
/// its router compares: letters without regard to case, a `:` segment
/// matching any segment that is not empty, one `/` at the end allowed.
pub fn is_page(path: &str) -> bool {
    // `/` itself is the empty path with the one `/` at the end.
    let path = path.strip_suffix('/').unwrap_or(path);
    let segments: Vec<&str> = match path.strip_prefix('/') {
        _ if path.is_empty() => Vec::new(),
        Some(rest) => rest.split('/').collect(),
        None => return false,
    };
    PAGES.iter().any(|page| {
        let mut parts = page.split('/').filter(|p| !p.is_empty());
        let mut given = segments.iter();
        loop {
            match (parts.next(), given.next()) {
                (None, None) => return true,
                (Some(part), Some(segment)) => {
                    let fits = if part.starts_with(':') {
                        !segment.is_empty()
                    } else {
                        part.eq_ignore_ascii_case(segment)
                    };
                    if !fits {
                        return false;
                    }
                }
                _ => return false,
            }
        }
    })
}

/// The UI's page that a web page on a card stands in (`ui/public/frame.html`,
/// docs/development/ui.md, "Web pages on a card"): the one file of the UI
/// that a page may frame, and only one of this origin.
const FRAME: &str = "frame.html";

/// The page shown where the web UI's files are not installed.
const NO_UI: &str = "<!doctype html><meta name=\"robots\" content=\"noindex, nofollow, noarchive, nosnippet, noimageindex\"><title>HomeSM</title><p>HomeSM is running. Its web UI is not installed next to the program (a <code>ui</code> folder), so only the API answers: <a href=\"/api/v1/system\">/api/v1/system</a>.</p>";

/// `GET /robots.txt`, for anyone, signed in or not. It is a route of the
/// core, so a file of that name in the UI's folder never stands in for it.
pub async fn robots() -> Response {
    ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], ROBOTS_TXT).into_response()
}

fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "webmanifest" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

pub async fn static_file(State(core): State<Arc<Core>>, uri: Uri, headers: HeaderMap) -> Response {
    let path = uri.path();
    if path.starts_with("/api/") || path.starts_with("/ws/") {
        return crate::api::ApiError::not_found("resource").into_response();
    }
    let Some(dir) = core.cfg.ui_dir.clone() else {
        if !is_page(path) {
            return StatusCode::NOT_FOUND.into_response();
        }
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            NO_UI,
        )
            .into_response();
    };
    let rel = path.trim_start_matches('/');
    let mut file = PathBuf::new();
    for c in Path::new(rel).components() {
        match c {
            Component::Normal(x) => file.push(x),
            _ => return StatusCode::NOT_FOUND.into_response(),
        }
    }
    let mut full = dir.join(&file);
    let is_asset = rel.starts_with("assets/");
    let gzip_ok = takes_gzip(&headers);
    if is_asset
        && !full.is_file()
        && let Some(text) = packed_text(&dir, rel).await
    {
        return match gzip_ok {
            true => answer(text, &full, is_asset, true),
            false => match unpacked(&text) {
                Some(text) => answer(text, &full, is_asset, false),
                None => StatusCode::NOT_FOUND.into_response(),
            },
        };
    }
    if rel.is_empty() || !full.is_file() {
        if is_asset || file.extension().is_some() || !is_page(path) {
            return StatusCode::NOT_FOUND.into_response();
        }
        // A page of the app: the app's own router draws it.
        full = dir.join("index.html");
    }
    let gz = PathBuf::from(format!("{}.gz", full.display()));
    let (serve, encoded) = if gzip_ok && gz.is_file() {
        (gz, true)
    } else {
        (full.clone(), false)
    };
    let Ok(meta) = tokio::fs::metadata(&serve).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if meta.len() > MAX_FILE {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(bytes) = tokio::fs::read(&serve).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    answer(bytes, &full, is_asset, encoded)
}

/// A file's bytes with the headers of its kind; `encoded` is one compressed
/// with gzip.
fn answer(bytes: Vec<u8>, file: &Path, is_asset: bool, encoded: bool) -> Response {
    let mut resp = Response::new(Body::from(bytes));
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type(file)));
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(if is_asset {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        }),
    );
    if file.file_name().is_some_and(|n| n == FRAME) {
        h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("SAMEORIGIN"));
        h.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("frame-ancestors 'self'"),
        );
    }
    if encoded {
        h.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        h.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    resp
}

/// The longest line of a language's file that says where its texts are.
const MAX_INDEX: u64 = 256 * 1024;

/// A text of the web UI, `assets/texts/<language>/<file>`, compressed with
/// gzip, out of its language's one file as it is installed,
/// `assets/texts/<language>.pack` (`ui/scripts/pack.mjs`): a line of JSON,
/// each text's offset after the line and its length by its name, then the
/// texts. None where there is no such file, or no such text in it.
async fn packed_text(dir: &Path, path: &str) -> Option<Vec<u8>> {
    let (language, name) = path.strip_prefix("assets/texts/")?.split_once('/')?;
    let pack = dir.join("assets/texts").join(format!("{language}.pack"));
    let mut file = BufReader::new(tokio::fs::File::open(pack).await.ok()?);
    let mut line = Vec::new();
    (&mut file)
        .take(MAX_INDEX)
        .read_until(b'\n', &mut line)
        .await
        .ok()?;
    let index: HashMap<String, (u64, u64)> = serde_json::from_slice(&line).ok()?;
    let (at, length) = *index.get(name).filter(|(_, length)| *length <= MAX_FILE)?;
    file.seek(SeekFrom::Start(line.len() as u64 + at)).await.ok()?;
    let mut text = vec![0; length as usize];
    file.read_exact(&mut text).await.ok()?;
    Some(text)
}

/// What a gzip file without a name in its header holds.
fn unpacked(gz: &[u8]) -> Option<Vec<u8>> {
    let body = gz.get(10..gz.len().checked_sub(8)?)?;
    miniz_oxide::inflate::decompress_to_vec_with_limit(body, MAX_FILE as usize).ok()
}

/// Whether who asks takes an answer compressed with gzip.
pub(crate) fn takes_gzip(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("gzip"))
}

/// Finishes every answer to a request: the outermost layer of
/// [`crate::app`], around every route, the fallback and every other layer, so
/// that no answer leaves without these headers, whatever made it. Search
/// engines are told to stay out whatever the answer set itself. (Bytes that
/// are no HTTP request never become one: hyper refuses them itself, with a
/// 400, 414 or 431 that is bare on the home's own listener; on a visitor's
/// connection through the relay it carries `X-Robots-Tag` when it answers
/// what the connection sent first, `remote_link::marked`.)
pub async fn headers(mut resp: Response) -> Response {
    let h = resp.headers_mut();
    h.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    // Only a card someone made and the frame of a web page on a card say
    // otherwise themselves (cards.rs, [`FRAME`]): this page may frame them.
    if !h.contains_key(header::X_FRAME_OPTIONS) {
        h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    }
    // A link that leads out of a home's pages tells the site it leads to
    // nothing of the home's address.
    h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    h.insert("x-robots-tag", HeaderValue::from_static(ROBOTS_TAG));
    if !h.contains_key(header::CACHE_CONTROL) {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    resp
}

#[cfg(test)]
mod tests;
