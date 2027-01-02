//! Pictures in chat through the API as the program serves it
//! (docs/contracts/api.md, "Chat kept in HomeSM", "Pictures"):
//! an upload kept and served to
//! the members, a message with a picture and no words, its files gone with
//! the message; every refusal at the door (sizes, pixels, location or
//! device data in each format, another type, a form that does not hold),
//! leaving no file behind; the limits of uploads (2 at once, 5 unused, 10
//! minutes) and the minute that deletes them; 410 for a picture the keeping
//! time took; and a camera's still from the simulated doorbell, run in the
//! test over the module protocol: coming, then arrived or no answer, each a
//! change with its own number that a page holding the conversation gets,
//! hidden from a member who may not see the camera and at a wall panel
//! whose screen does not show it; its small form 404 also once the
//! keeping time took it; one that arrives after chat was turned off,
//! opening no file and settled when chat is on again; one not given
//! within its time; and the stills a start settles in a file.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use homesm_base::time::{MINUTE, now_ms};
use homesm_base::{Cause, CauseBy};
use homesm_rules::MessageKey;
use rusqlite::params;
use serde_json::{Value as Json, json};

use super::pictures::{self, SMALL_BYTES, UNUSED_MS};
use super::scan::tests::{jpeg, png, webp, webp_x};
use super::tests_rights::{House, house};
use super::write::HomeDraft;
use crate::api::tests::{As, call, person, session};
use crate::core::{Config, Core, lock};
use crate::model::Rights;

/// An answer as it came: its status, headers and bytes.
pub(super) struct Raw {
    pub(super) status: StatusCode,
    pub(super) headers: HeaderMap,
    pub(super) body: Vec<u8>,
}

impl Raw {
    pub(super) fn json(&self) -> Json {
        serde_json::from_slice(&self.body).unwrap_or(Json::Null)
    }
    /// The error's status, code and field.
    fn refusal(&self) -> (u16, String, String) {
        let j = self.json();
        (
            self.status.as_u16(),
            j["error"]["code"].as_str().unwrap_or_default().to_owned(),
            j["error"]["field"].as_str().unwrap_or_default().to_owned(),
        )
    }
    pub(super) fn header(&self, name: &str) -> &str {
        self.headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
    }
}

/// A request of `who`'s session through the API's routes, with any body.
pub(super) async fn raw(
    core: &Arc<Core>,
    who: &str,
    method: &str,
    path: &str,
    content_type: Option<&str>,
    body: Vec<u8>,
    extra: &[(&str, &str)],
) -> Raw {
    raw_body(
        core,
        who,
        HERE,
        method,
        path,
        content_type,
        Body::from(body),
        extra,
    )
    .await
}

/// This machine, which is the home network.
const HERE: [u8; 4] = [127, 0, 0, 1];

/// [`raw`], from `from`, with a body as it comes.
#[allow(clippy::too_many_arguments)]
async fn raw_body(
    core: &Arc<Core>,
    who: &str,
    from: [u8; 4],
    method: &str,
    path: &str,
    content_type: Option<&str>,
    body: Body,
    extra: &[(&str, &str)],
) -> Raw {
    let s = session(core, who);
    let app = Router::new()
        .nest("/api/v1", crate::api::routes())
        .layer(axum::middleware::from_fn_with_state(
            core.clone(),
            crate::changes::track,
        ))
        .with_state(core.clone());
    let app = tower::Layer::layer(&axum::middleware::from_fn(crate::installation::route_home), app);
    let here = axum::extract::ConnectInfo(std::net::SocketAddr::from((from, 50_000)));
    let mut b = Request::builder()
        .method(method)
        .uri(format!("/api/v1{path}"))
        .header("x-requested-with", "test")
        .header("cookie", format!("{}={s}", crate::api::COOKIE))
        .extension(here);
    if let Some(ct) = content_type {
        b = b.header("content-type", ct);
    }
    for (k, v) in extra {
        b = b.header(*k, *v);
    }
    let r = tower::ServiceExt::oneshot(app, b.body(body).unwrap())
        .await
        .unwrap();
    let (status, headers) = (r.status(), r.headers().clone());
    let body = axum::body::to_bytes(r.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec();
    Raw {
        status,
        headers,
        body,
    }
}

/// An upload of a picture and its small form.
pub(super) async fn upload(core: &Arc<Core>, who: &str, picture: &[u8], small: &[u8]) -> Raw {
    let (b, body) = super::form::tests::body(&[("picture", picture), ("small", small)]);
    let ct = format!("multipart/form-data; boundary={b}");
    raw(core, who, "POST", "/chat/pictures", Some(&ct), body, &[]).await
}

/// An upload that is kept: its id.
pub(super) async fn kept(core: &Arc<Core>, who: &str) -> String {
    let r = upload(core, who, &webp(1600, 1200), &webp(320, 240)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json());
    r.json()["id"].as_str().unwrap().to_owned()
}

pub(super) async fn get(core: &Arc<Core>, who: &str, path: &str) -> Raw {
    raw(core, who, "GET", path, None, Vec::new(), &[]).await
}

async fn send(core: &Arc<Core>, who: &str, method: &str, path: &str, body: Json) -> Raw {
    raw(
        core,
        who,
        method,
        path,
        Some("application/json"),
        body.to_string().into_bytes(),
        &[],
    )
    .await
}

fn key() -> String {
    homesm_base::ids::random(32)
        .chars()
        .map(|c| if c.is_ascii_hexdigit() { c } else { 'a' })
        .collect()
}

/// Writes a message with a picture and no words.
pub(super) async fn with_picture(core: &Arc<Core>, who: &str, cv: &str, cp: &str) -> Raw {
    send(
        core,
        who,
        "POST",
        &format!("/chat/conversations/{cv}/messages"),
        json!({ "client_id": key(), "parts": [], "picture": cp }),
    )
    .await
}

async fn family(x: &House) -> String {
    let r = get(x.core(), "u_amy", "/chat/conversations").await;
    r.json()[0]["id"].as_str().unwrap().to_owned()
}

/// The names in a home's pictures folder, sorted.
fn files(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir.join("chat/p_home/pictures"))
        .map(|d| {
            d.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// A big PNG chunk, to make a file of about `bytes`.
fn png_of(w: u32, h: u32, bytes: usize) -> Vec<u8> {
    let data = vec![0u8; bytes];
    png(w, h, &[(b"IDAT", data.as_slice())])
}

#[tokio::test]
async fn a_picture_without_words_is_kept_served_to_members_and_goes_with_its_message() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    let (pic, small) = (webp(1600, 1200), webp(320, 240));
    let r = upload(core, "u_amy", &pic, &small).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json());
    let cp = r.json()["id"].as_str().unwrap().to_owned();
    assert!(pictures::id_ok(&cp), "{cp}");
    assert_eq!(
        (r.json()["width"].clone(), r.json()["height"].clone()),
        (json!(1600), json!(1200))
    );
    assert_eq!(
        files(&x.h.dir),
        [cp.clone(), format!("{cp}.small")],
        "both in their places, nothing half-written"
    );
    // A message with the picture and no words.
    let r = with_picture(core, "u_amy", &fam, &cp).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json());
    let m = r.json()["message"].clone();
    assert_eq!(
        m["attachment"],
        json!({ "kind": "picture", "from": "person", "id": cp, "small": true, "width": 1600, "height": 1200 })
    );
    assert_eq!(m["parts"], json!([]));
    // Used once: it is no upload to name again.
    let r = with_picture(core, "u_amy", &fam, &cp).await;
    assert_eq!(r.refusal(), (422, "invalid".into(), "/picture".into()));
    // Served to a member as a download a browser never runs, byte for byte.
    let r = get(core, "u_ted", &format!("/chat/pictures/{cp}")).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body, pic);
    assert_eq!(r.header("content-type"), "image/webp");
    assert_eq!(r.header("x-content-type-options"), "nosniff");
    assert_eq!(r.header("content-security-policy"), "default-src 'none'; sandbox");
    assert_eq!(r.header("cache-control"), "private, no-store");
    assert_eq!(r.header("content-length"), pic.len().to_string());
    let r = get(core, "u_ted", &format!("/chat/pictures/{cp}/small")).await;
    assert_eq!((r.status, r.body), (StatusCode::OK, small));
    // Not to someone who is no member, nor anything that is no picture of
    // a message: never whether it exists.
    for path in [
        format!("/chat/pictures/{cp}"),
        format!("/chat/pictures/{cp}/small"),
    ] {
        let r = get(core, "u_gina", &path).await;
        assert_eq!(r.refusal(), (404, "not_found".into(), String::new()), "{path}");
    }
    let unused = kept(core, "u_amy").await;
    for path in [
        "/chat/pictures/cp_notthere".to_owned(),
        "/chat/pictures/x".to_owned(),
        format!("/chat/pictures/{unused}"),
    ] {
        let r = get(core, "u_amy", &path).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{path}");
    }
    // Someone else's upload is not one to name.
    let r = with_picture(core, "u_ted", &fam, &unused).await;
    assert_eq!(r.refusal(), (422, "invalid".into(), "/picture".into()));
    // Removed with its message: its files go at once.
    let r = send(
        core,
        "u_amy",
        "DELETE",
        &format!("/chat/conversations/{fam}/messages/{}", m["id"].as_str().unwrap()),
        Json::Null,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json());
    assert!(r.json()["message"].get("attachment").is_none());
    assert_eq!(files(&x.h.dir), [unused.clone(), format!("{unused}.small")]);
    let r = get(core, "u_ted", &format!("/chat/pictures/{cp}")).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // A tool's token is refused; chat off is chat_off.
    let tool = crate::api::tests::token(core, "u_amy", "tool", Rights::administrator());
    let r = call(
        core,
        As::Bearer(&tool),
        None,
        "GET",
        &format!("/chat/pictures/{unused}"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // Turned off: what was not used goes, and nothing more comes.
    x.put("PUT", "/chat", json!({ "on": false })).await;
    assert!(files(&x.h.dir).is_empty(), "{:?}", files(&x.h.dir));
    let r = upload(core, "u_amy", &webp(10, 10), &webp(10, 10)).await;
    assert_eq!(r.refusal(), (409, "chat_off".into(), String::new()));
}

#[tokio::test]
async fn what_the_door_refuses_and_leaves_nothing_behind() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    let fine = webp(100, 80);
    let exif = jpeg(100, 80, Some(b"Exif\0\0MM\0*"));
    let xmp = jpeg(100, 80, Some(b"http://ns.adobe.com/xap/1.0/\0<x/>"));
    // What is sent, its picture and small form, and the refusal: status, code, field.
    type Case = (&'static str, Vec<u8>, Vec<u8>, (u16, &'static str, &'static str));
    let cases: Vec<Case> = vec![
        // Sizes in bytes, then in pixels.
        (
            "a picture over 512 KiB",
            png_of(10, 10, 520 * 1024),
            fine.clone(),
            (413, "too_large", "/picture"),
        ),
        (
            "a small form over 16 KiB",
            fine.clone(),
            png_of(10, 10, usize::try_from(SMALL_BYTES).unwrap() + 1),
            (413, "too_large", "/small"),
        ),
        (
            "a picture over 1,600 px",
            png(1601, 900, &[]),
            fine.clone(),
            (413, "too_large", "/picture"),
        ),
        (
            "a small form over 320 px",
            fine.clone(),
            png(200, 321, &[]),
            (413, "too_large", "/small"),
        ),
        // Location or device data in each format.
        ("a JPEG's Exif", exif, fine.clone(), (422, "invalid", "/picture")),
        ("a JPEG's XMP", fine.clone(), xmp, (422, "invalid", "/small")),
        (
            "a PNG's eXIf",
            png(10, 10, &[(b"eXIf", &b"MM\0*"[..])]),
            fine.clone(),
            (422, "invalid", "/picture"),
        ),
        (
            "a PNG's tEXt",
            png(10, 10, &[(b"tEXt", &b"GPS\0north"[..])]),
            fine.clone(),
            (422, "invalid", "/picture"),
        ),
        (
            "a PNG's iTXt",
            fine.clone(),
            png(10, 10, &[(b"iTXt", &b"Model\0\0\0\0\0x"[..])]),
            (422, "invalid", "/small"),
        ),
        (
            "a PNG's zTXt",
            png(10, 10, &[(b"zTXt", &b"Raw\0\0x"[..])]),
            fine.clone(),
            (422, "invalid", "/picture"),
        ),
        (
            "a WebP's EXIF",
            webp_x(10, 10, &[(b"EXIF", b"MM\0*".to_vec())]),
            fine.clone(),
            (422, "invalid", "/picture"),
        ),
        (
            "a WebP's XMP",
            webp_x(10, 10, &[(b"XMP ", b"<x/>".to_vec())]),
            fine.clone(),
            (422, "invalid", "/picture"),
        ),
        // Another type, whatever it is named, and a picture cut short.
        (
            "a GIF",
            b"GIF89a\x01\0\x01\0\0\0\0;".to_vec(),
            fine.clone(),
            (422, "invalid", "/picture"),
        ),
        (
            "an SVG",
            fine.clone(),
            b"<svg xmlns='http://www.w3.org/2000/svg'/>".to_vec(),
            (422, "invalid", "/small"),
        ),
        (
            "a picture cut short",
            webp(10, 10)[..20].to_vec(),
            fine.clone(),
            (422, "invalid", "/picture"),
        ),
    ];
    for (what, picture, small, want) in cases {
        let r = upload(core, "u_amy", &picture, &small).await;
        let (s, c, f) = r.refusal();
        assert_eq!((s, c.as_str(), f.as_str()), want, "{what}: {}", r.json());
        assert!(files(&x.h.dir).is_empty(), "{what}: {:?}", files(&x.h.dir));
    }
    // A form that is not one, or lacks a part, or has one twice or another.
    let r = raw(
        core,
        "u_amy",
        "POST",
        "/chat/pictures",
        Some("image/webp"),
        fine.clone(),
        &[],
    )
    .await;
    assert_eq!(r.refusal(), (422, "invalid".into(), String::new()));
    let (b, body) = super::form::tests::body(&[("picture", &fine)]);
    let ct = format!("multipart/form-data; boundary={b}");
    let r = raw(core, "u_amy", "POST", "/chat/pictures", Some(&ct), body, &[]).await;
    assert_eq!(r.refusal(), (422, "invalid".into(), "/small".into()));
    let (b, body) = super::form::tests::body(&[("picture", &fine), ("picture", &fine), ("small", &fine)]);
    let ct = format!("multipart/form-data; boundary={b}");
    let r = raw(core, "u_amy", "POST", "/chat/pictures", Some(&ct), body, &[]).await;
    assert_eq!(r.refusal(), (422, "invalid".into(), "/picture".into()));
    let (b, body) = super::form::tests::body(&[("picture", &fine), ("small", &fine), ("other", b"x")]);
    let ct = format!("multipart/form-data; boundary={b}");
    let r = raw(core, "u_amy", "POST", "/chat/pictures", Some(&ct), body, &[]).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    let (b, mut body) = super::form::tests::body(&[("picture", &fine), ("small", &fine)]);
    body.truncate(body.len() - 8);
    let ct = format!("multipart/form-data; boundary={b}");
    let r = raw(core, "u_amy", "POST", "/chat/pictures", Some(&ct), body, &[]).await;
    assert_eq!(r.refusal(), (422, "invalid".into(), String::new()));
    // A body announced larger than any upload is refused before it is read.
    let (b, body) = super::form::tests::body(&[("picture", &fine), ("small", &fine)]);
    let ct = format!("multipart/form-data; boundary={b}");
    let big = (pictures::MAX_FORM + 1).to_string();
    let r = raw(
        core,
        "u_amy",
        "POST",
        "/chat/pictures",
        Some(&ct),
        body,
        &[("content-length", &big)],
    )
    .await;
    assert_eq!(r.refusal(), (413, "too_large".into(), String::new()));
    assert!(files(&x.h.dir).is_empty(), "{:?}", files(&x.h.dir));
    // What the door took is a picture of the message, byte for byte.
    let cp = kept(core, "u_amy").await;
    let r = with_picture(core, "u_amy", &fam, &cp).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json());
}

/// Runs `f` on the home's chat file on the writer.
async fn on_file<T: Send + 'static>(
    core: &Arc<Core>,
    f: impl FnOnce(&mut crate::db::ChatFile) -> T + Send + 'static,
) -> T {
    core.db
        .call(move |d| {
            let fl = d
                .chat("p_home", crate::db::ChatOpen::Existing, now_ms())?
                .unwrap();
            Ok(f(fl))
        })
        .await
        .unwrap()
}

/// An upload of `whole` as the form `ct`, its body given in pieces of
/// 4 KiB, with `announced` as its Content-Length: the answer, and how much
/// of the body was read before it.
async fn upload_counted(
    core: &Arc<Core>,
    who: &str,
    ct: &str,
    whole: &[u8],
    announced: Option<u64>,
) -> (Raw, usize) {
    upload_counted_from(core, who, HERE, ct, whole, announced).await
}

/// [`upload_counted`], from `from`.
async fn upload_counted_from(
    core: &Arc<Core>,
    who: &str,
    from: [u8; 4],
    ct: &str,
    whole: &[u8],
    announced: Option<u64>,
) -> (Raw, usize) {
    use futures_util::StreamExt;
    let taken = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let t = taken.clone();
    let pieces: Vec<bytes::Bytes> = whole
        .chunks(4 * 1024)
        .map(bytes::Bytes::copy_from_slice)
        .collect();
    let stream = futures_util::stream::iter(pieces).map(move |b| {
        t.fetch_add(b.len(), std::sync::atomic::Ordering::Relaxed);
        Ok::<_, std::io::Error>(b)
    });
    let len = announced.map(|n| n.to_string());
    let extra: Vec<(&str, &str)> = len.iter().map(|l| ("content-length", l.as_str())).collect();
    let r = raw_body(
        core,
        who,
        from,
        "POST",
        "/chat/pictures",
        Some(ct),
        Body::from_stream(stream),
        &extra,
    )
    .await;
    (r, taken.load(std::sync::atomic::Ordering::Relaxed))
}

/// Every refusal of a signed-in person's upload made at its door, before
/// its body is read, is answered once the rest of the body is read, so
/// that the page reads it whole: two at once (429, with its
/// retry_after_s), five unused (429), a person with no chat (403), one whose
/// rights refuse them where they are now (403, judged with their session),
/// no form (422) and chat off (409), each with a body of 400 KiB within the
/// bound; one announced past the bound is refused on its headers, its body
/// unread.
#[tokio::test]
async fn a_refusal_at_the_door_is_answered_once_the_body_is_read() {
    let x = house().await;
    let core = x.core();
    let (b, whole) =
        super::form::tests::body(&[("picture", &png_of(10, 10, 400 * 1024)), ("small", &webp(10, 10))]);
    let form = format!("multipart/form-data; boundary={b}");
    let n = whole.len();
    assert!(n > 400 * 1024 && n as u64 <= pictures::MAX_FORM, "{n}");
    let announced = Some(n as u64);
    // Two at once in the installation.
    {
        let _held = core.chat_readers.pictures.hold_uploads();
        let (r, read) = upload_counted(core, "u_amy", &form, &whole, announced).await;
        assert_eq!(r.refusal(), (429, "limit_reached".into(), String::new()));
        assert_eq!(r.json()["error"]["retry_after_s"], pictures::UPLOAD_RETRY_S);
        assert_eq!(read, n, "two at once: the whole body was read before the answer");
        // Announced past the bound: refused on its headers, nothing of it read.
        let (r, read) = upload_counted(core, "u_amy", &form, &whole, Some(pictures::MAX_FORM + 1)).await;
        assert_eq!(r.refusal(), (413, "too_large".into(), String::new()));
        assert_eq!(read, 0, "past the bound: left unread");
    }
    // No form.
    let (r, read) = upload_counted(core, "u_amy", "image/png", &whole, announced).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json());
    assert_eq!(read, n, "no form: the whole body was read");
    // A person with no chat.
    x.set_group_chat("g_young_ones", json!({ "level": "none" })).await;
    let (r, read) = upload_counted(core, "u_ted", &form, &whole, announced).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json());
    assert_eq!(read, n, "no chat: the whole body was read");
    // Held to the home network, and away: refused with the session, read whole too.
    lock(&core.model)
        .people
        .get_mut("u_ted")
        .unwrap()
        .rights
        .home_network_only = true;
    let away = [203, 0, 113, 7];
    let (r, read) = upload_counted_from(core, "u_ted", away, &form, &whole, announced).await;
    assert_eq!(r.refusal(), (403, "home_network_only".into(), String::new()));
    assert_eq!(read, n, "away: the whole body was read");
    // Five unused.
    for _ in 0..pictures::MAX_UNUSED {
        kept(core, "u_amy").await;
    }
    let (r, read) = upload_counted(core, "u_amy", &form, &whole, announced).await;
    assert_eq!(r.refusal(), (429, "limit_reached".into(), String::new()));
    assert_eq!(r.json()["error"]["limit"], "chat_uploads");
    assert_eq!(read, n, "five unused: the whole body was read");
    // Chat off; no length announced, as a body sent in chunks comes.
    x.put("PUT", "/chat", json!({ "on": false })).await;
    let (r, read) = upload_counted(core, "u_amy", &form, &whole, None).await;
    assert_eq!(r.refusal(), (409, "chat_off".into(), String::new()));
    assert_eq!(read, n, "chat off: the whole body was read");
    assert!(files(&x.h.dir).is_empty(), "{:?}", files(&x.h.dir));
}

#[tokio::test]
async fn two_uploads_at_once_five_unused_each_for_ten_minutes() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    // Two at once in the installation: the next is told when to try again.
    {
        let held = core.chat_readers.pictures.hold_uploads();
        assert_eq!(held.len(), pictures::UPLOADS);
        let r = upload(core, "u_amy", &webp(10, 10), &webp(10, 10)).await;
        assert_eq!(r.refusal(), (429, "limit_reached".into(), String::new()));
        assert_eq!(r.json()["error"]["limit"], "chat_uploads");
        assert_eq!(r.json()["error"]["retry_after_s"], pictures::UPLOAD_RETRY_S);
        assert_eq!(r.header("retry-after"), pictures::UPLOAD_RETRY_S.to_string());
    }
    assert_eq!(core.chat_readers.pictures.uploads_free(), pictures::UPLOADS);
    // Five unused for a person; Ted's own count is his.
    let mut ids = Vec::new();
    for _ in 0..pictures::MAX_UNUSED {
        ids.push(kept(core, "u_amy").await);
    }
    let r = upload(core, "u_amy", &webp(10, 10), &webp(10, 10)).await;
    assert_eq!(r.refusal(), (429, "limit_reached".into(), String::new()));
    assert_eq!(r.json()["error"]["limit"], "chat_uploads");
    assert!(r.json()["error"].get("retry_after_s").is_none());
    kept(core, "u_ted").await;
    // One unused for its 10 minutes is no longer counted, nor taken.
    let old = ids[0].clone();
    let o2 = old.clone();
    on_file(core, move |f| {
        f.conn
            .execute(
                "UPDATE picture SET at = at - ?2 WHERE id = ?1",
                params![o2, UNUSED_MS + 1],
            )
            .unwrap()
    })
    .await;
    let r = with_picture(core, "u_amy", &fam, &old).await;
    assert_eq!(r.refusal(), (422, "invalid".into(), "/picture".into()));
    ids.push(kept(core, "u_amy").await);
    // The minute deletes it with its files, and keeps the file open while
    // unused ones are left.
    let now = now_ms();
    let names = files(&x.h.dir);
    assert!(names.contains(&old) && names.contains(&format!("{old}.small")));
    super::idle::minute(core, now + super::IDLE_MS + 1).await;
    let names = files(&x.h.dir);
    assert!(
        !names.contains(&old) && !names.contains(&format!("{old}.small")),
        "{names:?}"
    );
    assert_eq!(names.len(), 12, "Amy's five and Ted's one: {names:?}");
    assert!(
        core.db.call(|d| Ok(d.chat_is_open("p_home"))).await.unwrap(),
        "kept open while it holds unused uploads"
    );
    // After their 10 minutes all go, and the file closes.
    super::idle::minute(core, now + UNUSED_MS + MINUTE).await;
    assert!(files(&x.h.dir).is_empty(), "{:?}", files(&x.h.dir));
    assert!(!core.db.call(|d| Ok(d.chat_is_open("p_home"))).await.unwrap());
    let n: i64 = on_file(core, |f| {
        f.conn
            .query_row("SELECT count(*) FROM picture", [], |r| r.get(0))
            .unwrap()
    })
    .await;
    assert_eq!(n, 0);
}

#[tokio::test]
async fn a_picture_from_before_a_members_start_is_not_found() {
    let x = house().await;
    let core = x.core();
    let r = send(
        core,
        "u_amy",
        "POST",
        "/chat/conversations",
        json!({ "kind": "group", "client_id": key(), "name": "Garden", "members": [{ "kind": "person", "id": "u_gran" }] }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json());
    let cv = r.json()["id"].as_str().unwrap().to_owned();
    let before = kept(core, "u_amy").await;
    let r = with_picture(core, "u_amy", &cv, &before).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json());
    let r = send(
        core,
        "u_amy",
        "POST",
        &format!("/chat/conversations/{cv}/members"),
        json!({ "members": [{ "kind": "person", "id": "u_pat" }] }),
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json());
    let after = kept(core, "u_gran").await;
    let r = with_picture(core, "u_gran", &cv, &after).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json());
    // Pat joined after the first: never whether it exists. The one written
    // since is his to see, and the first stays Gran's.
    for path in [
        format!("/chat/pictures/{before}"),
        format!("/chat/pictures/{before}/small"),
    ] {
        let r = get(core, "u_pat", &path).await;
        assert_eq!(r.refusal(), (404, "not_found".into(), String::new()), "{path}");
    }
    assert_eq!(
        get(core, "u_pat", &format!("/chat/pictures/{after}"))
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        get(core, "u_gran", &format!("/chat/pictures/{before}"))
            .await
            .status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn the_minute_deletes_at_most_its_share_of_unused_uploads_in_a_file() {
    let x = house().await;
    let core = x.core();
    family(&x).await;
    // More unused uploads past their 10 minutes than one minute deletes.
    let old = now_ms() - UNUSED_MS - MINUTE;
    on_file(core, move |f| {
        for i in 0..=pictures::SWEEP {
            f.conn
                .execute(
                    "INSERT INTO picture (id, kind, type, by, at, bytes) VALUES (?1, 'person', 'png', 'u_amy', ?2, 1)",
                    params![format!("cp_old{i}"), old],
                )
                .unwrap();
        }
    })
    .await;
    let left = || async {
        on_file_of(core, |c| {
            c.query_row("SELECT count(*) FROM picture", [], |r| r.get::<_, i64>(0))
                .unwrap()
        })
        .await
    };
    super::idle::minute(core, now_ms()).await;
    assert_eq!(left().await, 1, "one minute deletes at most {}", pictures::SWEEP);
    assert!(
        core.db.call(|d| Ok(d.chat_is_open("p_home"))).await.unwrap(),
        "kept open while one is left"
    );
    super::idle::minute(core, now_ms()).await;
    assert_eq!(left().await, 0);
}

#[tokio::test]
async fn a_picture_the_keeping_time_took_answers_410() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    let cp = kept(core, "u_amy").await;
    let r = with_picture(core, "u_amy", &fam, &cp).await;
    let m = r.json()["message"].clone();
    let place = m["place"].as_i64().unwrap();
    // The night's step takes it away; its files go once it is on the disk.
    let c2 = cp.clone();
    let changed = on_file(core, move |f| {
        let crate::db::ChatFile { conn, held, .. } = f;
        pictures::take_away(conn, held, &c2).unwrap()
    })
    .await
    .unwrap();
    pictures::unlink(&x.h.dir.join("chat/p_home/pictures"), std::slice::from_ref(&cp));
    assert_eq!(
        (changed.place, changed.conversation.as_str()),
        (place, fam.as_str())
    );
    assert!(
        changed.seq > m["rev"].as_i64().unwrap(),
        "a change with its own number"
    );
    assert!(files(&x.h.dir).is_empty());
    for path in [
        format!("/chat/pictures/{cp}"),
        format!("/chat/pictures/{cp}/small"),
    ] {
        let r = get(core, "u_ted", &path).await;
        assert_eq!(r.refusal(), (410, "not_found".into(), String::new()), "{path}");
    }
    let r = get(
        core,
        "u_ted",
        &format!("/chat/conversations/{fam}/messages/{}", m["id"].as_str().unwrap()),
    )
    .await;
    let m2 = r.json()["message"].clone();
    assert_eq!(
        m2["attachment"],
        json!({ "kind": "picture", "from": "person", "gone": true, "id": cp })
    );
    assert_eq!(m2["rev"].as_i64(), Some(changed.seq));
    // Taken once: a second time changes nothing.
    let c2 = cp.clone();
    let again = on_file(core, move |f| {
        let crate::db::ChatFile { conn, held, .. } = f;
        pictures::take_away(conn, held, &c2).unwrap()
    })
    .await;
    assert!(again.is_none());
}

#[test]
fn a_stills_address_is_only_one_of_this_machines_stills() {
    let t = "q3vk7m2x9c4h8n1t6w5z0b3f7j2r9d4s";
    assert_eq!(
        pictures::address_of(&format!("http://127.0.0.1:41873/p/{t}.jpg")),
        Some((41873, format!("/p/{t}.jpg")))
    );
    for bad in [
        format!("http://127.0.0.2:41873/p/{t}.jpg"),
        format!("https://127.0.0.1:41873/p/{t}.jpg"),
        format!("http://127.0.0.1:+41873/p/{t}.jpg"),
        format!("http://127.0.0.1:0/p/{t}.jpg"),
        format!("http://127.0.0.1:41873/s/{t}.mp3"),
        format!("http://127.0.0.1:41873/p/{t}x.jpg"),
        format!("http://127.0.0.1:41873/p/../{t}.jpg"),
        "http://127.0.0.1:41873/p/short.jpg".to_owned(),
    ] {
        assert_eq!(pictures::address_of(&bad), None, "{bad}");
    }
    assert!(pictures::still(None, &Cause::new(CauseBy::Rule, "r")).is_none());
}

// ------------------------------------------------------------------ a camera's still

/// A home with the simulated module run in the test as the service
/// manager would run it, with a doorbell that answers after 1.5 s and a
/// camera that refuses; Amy runs the home, Pat may see no device.
async fn with_sim() -> (
    crate::api::tests::Home,
    tokio::task::JoinHandle<std::io::Result<()>>,
) {
    let dir = std::env::temp_dir().join(format!("homesm-stills-{}", homesm_base::ids::random(8)));
    let run_dir = dir.join("run");
    std::fs::create_dir_all(&run_dir).unwrap();
    let sim_data = dir.join("sim");
    std::fs::create_dir_all(&sim_data).unwrap();
    std::fs::write(
        sim_data.join("home.yaml"),
        "format: 1\ndevices:\n  - {id: front_door, type: doorbell, delay_ms: 1500}\n  - {id: broken_cam, type: camera, answer: failed}\n",
    )
    .unwrap();
    let endpoint = homesm_protocol::transport::endpoint_for(&run_dir, "sim");
    let sim = tokio::spawn(homesm_sim::run(homesm_modkit::Args {
        endpoint: endpoint.clone(),
        data_dir: sim_data,
        memory_mib: None,
        core_uid: None,
        rest: Vec::new(),
    }));
    let core = Core::open(Config {
        data_dir: dir.clone(),
        runtime_dir: run_dir,
        listen: "127.0.0.1:0".into(),
        link_listen: None,
        ui_dir: None,
        exe: dir.join("no such program"),
        safe_mode: false,
        remote_link: Default::default(),
        zeesm: None,
        zwsm: None,
        mtsm: None,
        thsm: None,
        tssm: None,
        service_modules: vec!["sim".into()],
        developer: Default::default(),
        beside: Default::default(),
    })
    .await
    .unwrap();
    {
        let mut m = lock(&core.model);
        m.meta.name = "Our home".into();
        m.meta.setup_done = true;
    }
    core.db
        .call(|dbs| {
            dbs.home
                .execute(
                    "INSERT INTO place (id, name, type, parent, ord) VALUES ('p_home', 'p_home', 'home', NULL, 0)",
                    [],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    lock(&core.model).places.insert(
        "p_home".into(),
        crate::model::Place {
            id: "p_home".into(),
            name: "p_home".into(),
            kind: "home".into(),
            parent: None,
            order: 0,
            icon: None,
            home: "p_home".into(),
        },
    );
    let h = crate::api::tests::Home { core, dir };
    let core = &h.core;
    crate::groups::settle(core).await.unwrap();
    person(core, "amy", Rights::administrator()).await;
    person(
        core,
        "pat",
        Rights {
            home: crate::model::Right::None,
            ..Default::default()
        },
    )
    .await;
    let amy = session(core, "u_amy");
    let r = call(
        core,
        As::Cookie(&amy),
        None,
        "PATCH",
        "/people/u_amy",
        Some(json!({ "groups": ["g_hosts"] })),
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let r = call(
        core,
        As::Cookie(&amy),
        None,
        "PUT",
        "/chat",
        Some(json!({ "on": true })),
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    for _ in 0..200 {
        if Path::new(&endpoint).exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    crate::host::Host::start(core, "sim");
    until("the simulated devices", || {
        let m = lock(&core.model);
        ["front_door", "broken_cam"]
            .iter()
            .all(|d| m.by_module.contains_key(&("sim".to_owned(), (*d).to_owned())))
    })
    .await;
    (h, sim)
}

async fn until(what: &str, f: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(tokio::time::Instant::now() < deadline, "never: {what}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Chat's share of the disk the home is counted to take since the last
/// night measured it (no night runs in these tests: the core's deadlines
/// are not served here).
fn used(core: &Core) -> u64 {
    lock(&core.model)
        .chat
        .homes
        .get("p_home")
        .map_or(0, |c| c.night.used)
}

fn device(core: &Core, id: &str) -> String {
    lock(&core.model)
        .by_module
        .get(&("sim".to_owned(), id.to_owned()))
        .cloned()
        .unwrap()
}

/// A message of the home in `cv` with the still of `camera`, as a rule's
/// step writes one: its id and place.
async fn rang(core: &Arc<Core>, cv: &str, camera: &str, pass: u32) -> (String, i64) {
    let now = now_ms();
    let d = HomeDraft {
        key: MessageKey {
            run: "op_run_door".into(),
            step: "show".into(),
            pass,
        },
        conversation: cv.to_owned(),
        parts: json!([{ "kind": "text", "text": "Someone rang at the front door." }]),
        mention: None,
        reply_to: None,
        still: pictures::still(
            Some((camera.to_owned(), "main".to_owned())),
            &Cause::new(CauseBy::Rule, "op_run_door"),
        ),
        buttons: Vec::new(),
        wait_until: None,
        quiet: false,
        source: None,
        store_by: now + 8_000,
        saver: Some("u_amy".into()),
    };
    match super::rules::write_message(core, "p_home", d, now).await {
        // Found by its key again when the step runs again.
        homesm_rules::Stored::Stored(id) | homesm_rules::Stored::Again { id, .. } => {
            let place = super::ids::place_of(&id).unwrap();
            (id, place)
        }
        other => panic!("not stored: {other:?}"),
    }
}

async fn message(core: &Arc<Core>, who: &str, cv: &str, id: &str) -> Json {
    let r = get(core, who, &format!("/chat/conversations/{cv}/messages/{id}")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json());
    r.json()["message"].clone()
}

/// Waits until a message's still is no longer coming.
async fn settled(core: &Arc<Core>, cv: &str, id: &str) -> Json {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let m = message(core, "u_amy", cv, id).await;
        if m["attachment"].get("state") != Some(&json!("coming")) {
            return m;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the still never came: {m}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn a_camera_still_follows_its_message_through_the_simulated_doorbell() {
    let (h, sim) = with_sim().await;
    let core = &h.core;
    let (door, broken) = (device(core, "front_door"), device(core, "broken_cam"));
    assert_eq!(lock(&core.model).device_home(&door), Some("p_home"));
    // A group conversation of Amy and Pat with the home in it.
    let r = send(
        core,
        "u_amy",
        "POST",
        "/chat/conversations",
        json!({ "kind": "group", "client_id": key(), "name": "Door", "members": [{ "kind": "person", "id": "u_pat" }] }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json());
    let cv = r.json()["id"].as_str().unwrap().to_owned();
    let r = send(
        core,
        "u_amy",
        "POST",
        &format!("/chat/conversations/{cv}/members"),
        json!({ "members": [{ "kind": "home" }] }),
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json());
    // Amy's page holds the conversation.
    let t = format!("chat:{cv}");
    let mut page = crate::api::tests::events(core, &session(core, "u_amy")).await;
    {
        use futures_util::SinkExt;
        let sub = json!({ "op": "sub", "topics": [t] }).to_string();
        page.send(tokio_tungstenite::tungstenite::Message::Text(sub.into()))
            .await
            .unwrap();
    }
    let st = crate::api::tests::next_json(&mut page).await;
    assert_eq!((&st["type"], &st["topic"]), (&json!("state"), &json!(t)), "{st}");

    // Stored at once, its picture coming, with no id yet; the message
    // counted, the still not yet.
    let (id, place) = rang(core, &cv, &door, 1).await;
    let before = used(core);
    let m = message(core, "u_amy", &cv, &id).await;
    assert_eq!(
        m["attachment"],
        json!({ "kind": "picture", "from": "camera", "state": "coming" })
    );
    assert_eq!(m["rev"].as_i64(), Some(place));
    // The still arrives as a change of the message with its own number.
    let m = settled(core, &cv, &id).await;
    let a = &m["attachment"];
    let cp = a["id"].as_str().unwrap().to_owned();
    // Kept: its bytes count in chat's share of the disk.
    let size = std::fs::metadata(h.dir.join(format!("chat/p_home/pictures/{cp}")))
        .unwrap()
        .len();
    until("the still's bytes counted", || used(core) == before + size).await;
    assert_eq!(
        (
            &a["kind"],
            &a["from"],
            a.get("state"),
            a.get("small"),
            a.get("camera")
        ),
        (&json!("picture"), &json!("camera"), None, None, None),
        "{a}"
    );
    assert_eq!((&a["width"], &a["height"]), (&json!(160), &json!(120)));
    assert_eq!(m["rev"].as_i64(), Some(place + 1));
    // The page that holds the conversation got the message, then the
    // still's arrival as a change with its own number.
    let mut seen = Vec::new();
    while seen.len() < 2 {
        let v = crate::api::tests::next_json(&mut page).await;
        if v["type"] == json!("changed") && v["topic"] == json!(t) {
            seen.push(v["data"].clone());
        }
    }
    assert_eq!(
        (
            seen[0]["seq"].as_i64(),
            &seen[0]["message"]["attachment"]["state"]
        ),
        (Some(place), &json!("coming"))
    );
    assert_eq!(
        (seen[1]["seq"].as_i64(), &seen[1]["message"]["attachment"]["id"]),
        (Some(place + 1), &json!(cp))
    );
    drop(page);
    let r = get(
        core,
        "u_amy",
        &format!("/chat/conversations/{cv}/messages?since={place}"),
    )
    .await;
    assert_eq!(r.json()["messages"][0]["id"], json!(id), "{}", r.json());
    assert_eq!(r.json()["upto"].as_i64(), Some(place + 1));
    // As the module gave it: the simulated still, a JPEG of 215 bytes.
    let r = get(core, "u_amy", &format!("/chat/pictures/{cp}")).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.header("content-type"), "image/jpeg");
    assert_eq!(r.body.len(), 215);
    assert!(r.body.starts_with(&[0xFF, 0xD8, 0xFF]) && r.body.ends_with(&[0xFF, 0xD9]));
    assert!(super::scan::tests::scan(&r.body, 64).is_ok());
    // A still has no small form.
    let r = get(core, "u_amy", &format!("/chat/pictures/{cp}/small")).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // Pat may not see the doorbell: hidden, naming no camera, and refused.
    let m = message(core, "u_pat", &cv, &id).await;
    assert_eq!(
        m["attachment"],
        json!({ "kind": "picture", "from": "camera", "hidden": true })
    );
    for path in [
        format!("/chat/pictures/{cp}"),
        format!("/chat/pictures/{cp}/small"),
    ] {
        let r = get(core, "u_pat", &path).await;
        assert_eq!(r.refusal(), (403, "forbidden".into(), String::new()), "{path}");
    }
    // At a wall panel, when the doorbell's card is on the screen the panel
    // shows.
    let panel = |name: &'static str| async move {
        let r = send(core, "u_amy", "POST", "/panels", json!({ "name": name })).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.json());
        r.json()["id"].as_str().unwrap().to_owned()
    };
    let (kitchen, hall) = (panel("Kitchen").await, panel("Hall").await);
    let at = |pn: &str| format!("/chat/pictures/{cp}?panel={pn}");
    let shown = |who: &'static str, pn: String| {
        let path = at(&pn);
        async move { get(core, who, &path).await.status }
    };
    // No layer saved: the page makes the screen, and the panel shows the
    // stills of every camera its sign-in may see.
    assert_eq!(shown("u_amy", kitchen.clone()).await, StatusCode::OK);
    assert_eq!(shown("u_pat", kitchen.clone()).await, StatusCode::FORBIDDEN);
    // A panel that is no panel of this home shows none.
    assert_eq!(shown("u_amy", "pn_nosuch".into()).await, StatusCode::FORBIDDEN);
    // A page in panel mode in a browser the hub does not know as a panel
    // names none (`?panel=`): it is shown no still, though its sign-in
    // may see the camera.
    assert_eq!(shown("u_amy", String::new()).await, StatusCode::FORBIDDEN);
    // The home's layer saved for everyone: only where it names the camera.
    set_layer(core, "home", json!({ "format": 2, "favourites": ["d_lamp"] })).await;
    assert_eq!(shown("u_amy", kitchen.clone()).await, StatusCode::FORBIDDEN);
    set_layer(
        core,
        "home",
        json!({ "format": 2, "favourites": [format!("{door}/main")] }),
    )
    .await;
    assert_eq!(shown("u_amy", kitchen.clone()).await, StatusCode::OK);
    assert_eq!(shown("u_amy", hall.clone()).await, StatusCode::OK);
    // The panel's own layer or the home's: the Kitchen's own names
    // only a clock, and the home's doorbell still shows there; then the
    // Kitchen's hides the doorbell, which shows there no more, and still in
    // the Hall.
    let own = format!("panel:{kitchen}");
    let clock =
        json!({ "format": 2, "places": { "p_home": { "add": [{ "id": "c_clock1", "type": "clock" }] } } });
    set_layer(core, &own, clock).await;
    assert_eq!(
        shown("u_amy", kitchen.clone()).await,
        StatusCode::OK,
        "the home's names it"
    );
    set_layer(
        core,
        &own,
        json!({ "format": 2, "places": { "p_home": { "hide": [format!("{door}/main")] } } }),
    )
    .await;
    assert_eq!(
        shown("u_amy", kitchen.clone()).await,
        StatusCode::FORBIDDEN,
        "hidden by the panel's layer"
    );
    assert_eq!(
        shown("u_amy", hall.clone()).await,
        StatusCode::OK,
        "the Hall shows the home's"
    );
    // With the home's naming it no more: the doorbell in the Kitchen's
    // layout for a wall panel, in the rest beside such a layout, and only
    // for a phone.
    set_layer(core, "home", json!({ "format": 2, "favourites": ["d_lamp"] })).await;
    set_layer(
        core,
        &own,
        json!({ "format": 2, "screens": { "panel": { "favourites": [format!("{door}/main")] } } }),
    )
    .await;
    assert_eq!(shown("u_amy", kitchen.clone()).await, StatusCode::OK);
    assert_eq!(
        shown("u_pat", kitchen.clone()).await,
        StatusCode::FORBIDDEN,
        "nor more than the sign-in may see"
    );
    set_layer(
        core,
        &own,
        json!({ "format": 2, "favourites": [format!("{door}/main")], "screens": { "panel": { "favourites": [] } } }),
    )
    .await;
    assert_eq!(
        shown("u_amy", kitchen.clone()).await,
        StatusCode::FORBIDDEN,
        "a layout for a wall panel in place of the rest"
    );
    set_layer(
        core,
        &own,
        json!({ "format": 2, "screens": { "phone": { "favourites": [format!("{door}/main")] } } }),
    )
    .await;
    assert_eq!(
        shown("u_amy", kitchen.clone()).await,
        StatusCode::FORBIDDEN,
        "a phone's only"
    );

    // The step run again stores nothing twice and takes no second still.
    let (again, _) = rang(core, &cv, &door, 1).await;
    assert_eq!(again, id);
    // A camera that refuses: the message says so, a change of its own.
    let (id2, place2) = rang(core, &cv, &broken, 2).await;
    let m = settled(core, &cv, &id2).await;
    assert_eq!(
        m["attachment"],
        json!({ "kind": "picture", "from": "camera", "state": "no_answer" })
    );
    assert_eq!(m["rev"].as_i64(), Some(place2 + 1));
    // A camera that is not there at all, the same; and since nobody may
    // see it now, its message names no camera to anyone.
    let (id3, place3) = rang(core, &cv, "d_notthere", 3).await;
    let a = stored(core, &cv, place3).await;
    assert_eq!(
        (a["state"].clone(), a.get("id")),
        (json!("no_answer"), None),
        "{a}"
    );
    let m = message(core, "u_amy", &cv, &id3).await;
    assert_eq!(
        m["attachment"],
        json!({ "kind": "picture", "from": "camera", "hidden": true })
    );
    assert_eq!(
        files(&h.dir),
        std::slice::from_ref(&cp),
        "only the still that came"
    );
    let n: i64 = on_file_of(core, |c| {
        c.query_row("SELECT count(*) FROM picture", [], |r| r.get(0))
            .unwrap()
    })
    .await;
    assert_eq!(n, 1);
    // The keeping time takes the still: it answers 410, and its small form,
    // which it never had, still 404.
    let c2 = cp.clone();
    on_file(core, move |f| {
        let crate::db::ChatFile { conn, held, .. } = f;
        pictures::take_away(conn, held, &c2).unwrap()
    })
    .await
    .unwrap();
    let r = get(core, "u_amy", &format!("/chat/pictures/{cp}")).await;
    assert_eq!(r.status, StatusCode::GONE);
    let r = get(core, "u_amy", &format!("/chat/pictures/{cp}/small")).await;
    assert_eq!(r.refusal().0, 404);
    sim.abort();
}

/// A camera's still on the live pages of two members whose rights differ:
/// the frame of each change and the alert are made for each of them as
/// they may see it, so the one who may not see the doorbell gets the
/// still hidden on every page and in the alert, naming no camera, and the
/// one who may gets it.
#[tokio::test]
async fn a_cameras_still_on_the_pages_of_two_members_is_hidden_live_from_the_one_who_may_not_see_the_camera()
{
    let (h, sim) = with_sim().await;
    let core = &h.core;
    let door = device(core, "front_door");
    let r = send(
        core,
        "u_amy",
        "POST",
        "/chat/conversations",
        json!({ "kind": "group", "client_id": key(), "name": "Door", "members": [{ "kind": "person", "id": "u_pat" }] }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json());
    let cv = r.json()["id"].as_str().unwrap().to_owned();
    let r = send(
        core,
        "u_amy",
        "POST",
        &format!("/chat/conversations/{cv}/members"),
        json!({ "members": [{ "kind": "home" }] }),
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json());
    // Two pages of each hold the conversation.
    let t = format!("chat:{cv}");
    let mut pages = Vec::new();
    for who in ["u_amy", "u_amy", "u_pat", "u_pat"] {
        let mut page = crate::api::tests::events(core, &session(core, who)).await;
        {
            use futures_util::SinkExt;
            let sub = json!({ "op": "sub", "topics": [t] }).to_string();
            page.send(tokio_tungstenite::tungstenite::Message::Text(sub.into()))
                .await
                .unwrap();
        }
        let st = crate::api::tests::next_json(&mut page).await;
        assert_eq!((&st["type"], &st["topic"]), (&json!("state"), &json!(t)), "{st}");
        pages.push((who, page));
    }
    let (id, place) = rang(core, &cv, &door, 1).await;
    let cp = settled(core, &cv, &id).await["attachment"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let hidden = json!({ "kind": "picture", "from": "camera", "hidden": true });
    for (who, page) in &mut pages {
        // The message with its still coming, the still's arrival, and the
        // message's alert, in whatever order the bus and the queue beside
        // it give them.
        let (mut changes, mut alert) = (Vec::new(), None);
        for _ in 0..20 {
            if changes.len() == 2 && alert.is_some() {
                break;
            }
            let v = crate::api::tests::next_json(page).await;
            if v["type"] == json!("changed") && v["topic"] == json!(t) {
                changes.push(v["data"].clone());
            } else if v["type"] == json!("chat_alert") {
                alert = Some(v["data"].clone());
            }
        }
        let alert = alert.unwrap_or_else(|| panic!("{who}: no alert"));
        assert_eq!(changes.len(), 2, "{who}: {changes:?}");
        assert_eq!(
            (changes[0]["seq"].as_i64(), changes[1]["seq"].as_i64()),
            (Some(place), Some(place + 1)),
            "{who}"
        );
        let got: Vec<&Json> = changes.iter().map(|c| &c["message"]["attachment"]).collect();
        if *who == "u_pat" {
            assert_eq!(got, [&hidden, &hidden], "{who}");
            assert_eq!(alert["picture_hidden"], json!(true), "{who}: {alert}");
        } else {
            assert_eq!(got[0]["state"], json!("coming"), "{who}");
            assert_eq!(got[1]["id"], json!(cp), "{who}");
            assert!(alert.get("picture_hidden").is_none(), "{who}: {alert}");
        }
        for c in &changes {
            assert!(
                !c.to_string().contains(&door),
                "{who}: a camera is never named: {c}"
            );
        }
        assert!(!alert.to_string().contains(&door), "{who}: {alert}");
        assert_eq!(alert["message"], json!(id), "{who}");
    }
    sim.abort();
}

/// A rule's `send_message` with a camera's picture, run by
/// the engine, is stored at once with its picture coming, and the
/// simulated doorbell's still arrives as a change of that message with its
/// own number; a member who may not see the doorbell sees it hidden.
#[tokio::test]
async fn a_rules_message_with_a_cameras_picture_gets_the_simulated_doorbells_still() {
    let (h, sim) = with_sim().await;
    let core = &h.core;
    let door = device(core, "front_door");
    let r = send(
        core,
        "u_amy",
        "POST",
        "/automation/rules",
        json!({ "format": 1, "type": "rule", "id": "door_still", "name": "Who is at the door",
            "enabled": true,
            "when": [{ "id": "rang", "kind": "event", "target": { "device": door, "part": "doorbell" },
                       "capability": "button", "event": "pressed" }],
            "then": [{ "id": "show", "do": "send_message", "to": "home",
                       "text": [{ "text": "Someone rang at the front door." }],
                       "picture": { "device": door, "part": "main" } }] }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json());
    assert!(
        !r.json()["state"].to_string().contains("problems\":[{"),
        "{}",
        r.json()
    );
    let r = send(
        core,
        "u_amy",
        "POST",
        "/automation/rules/door_still/run",
        json!({}),
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json());
    // The home's message in Family, stored before its still.
    let fam = get(core, "u_amy", "/chat/conversations").await.json()[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let first = loop {
        let r = get(core, "u_amy", &format!("/chat/conversations/{fam}/messages")).await;
        let found = r.json()["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|m| m["author"]["kind"] == json!("home") && m["kind"] == json!("text"))
            .cloned();
        if let Some(m) = found {
            break m;
        }
        assert!(tokio::time::Instant::now() < deadline, "no message of the home");
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    let id = first["id"].as_str().unwrap().to_owned();
    let place = super::ids::place_of(&id).unwrap();
    // Written by the step at once: the doorbell answers after 1.5 s.
    assert_eq!(
        first["attachment"],
        json!({ "kind": "picture", "from": "camera", "state": "coming" }),
        "{first}"
    );
    assert_eq!(first["rev"].as_i64(), Some(place));
    // The still in the message, a change of its own number.
    let m = settled(core, &fam, &id).await;
    let a = &m["attachment"];
    assert_eq!((&a["from"], a.get("state")), (&json!("camera"), None), "{a}");
    assert_eq!((&a["width"], &a["height"]), (&json!(160), &json!(120)));
    assert_eq!(m["rev"].as_i64(), Some(place + 1));
    let cp = a["id"].as_str().unwrap();
    let r = get(core, "u_amy", &format!("/chat/pictures/{cp}")).await;
    assert_eq!(
        (r.status, r.header("content-type"), r.body.len()),
        (StatusCode::OK, "image/jpeg", 215)
    );
    // The run finished, its step not failed.
    let t = lock(&core.auto)
        .engine("p_home")
        .map(|e| e.traces(homesm_rules::DocKind::Rule, "door_still"))
        .unwrap_or_default();
    let t = &t[0];
    assert_eq!(t.result, "finished", "{t:#?}");
    let show = t.steps.iter().find(|s| s.id == "show").unwrap();
    assert_ne!(show.result.as_deref(), Some("failed"), "{t:#?}");
    // Pat lives here and may see no device: the still is hidden from him.
    let m = message(core, "u_pat", &fam, &id).await;
    assert_eq!(
        m["attachment"],
        json!({ "kind": "picture", "from": "camera", "hidden": true })
    );
    sim.abort();
}

#[tokio::test]
async fn a_still_that_arrives_after_chat_was_turned_off_opens_no_file_and_says_no_answer_when_it_is_on_again()
{
    let (h, sim) = with_sim().await;
    let core = &h.core;
    let door = device(core, "front_door");
    let r = get(core, "u_amy", "/chat/conversations").await;
    let fam = r.json()[0]["id"].as_str().unwrap().to_owned();
    // The doorbell answers 1.5 s after it is asked; chat is turned off
    // before.
    let (id, place) = rang(core, &fam, &door, 1).await;
    let before = used(core);
    let r = send(core, "u_amy", "PUT", "/chat", json!({ "on": false })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json());
    // The camera answered, its still was fetched and left: no file opened,
    // nothing kept.
    until("the camera answered", || {
        lock(&core.ops)
            .iter()
            .any(|o| o.command.as_deref() == Some("snapshot") && o.is_final())
    })
    .await;
    until("nothing being written", || files(&h.dir).is_empty()).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(files(&h.dir).is_empty(), "{:?}", files(&h.dir));
    assert!(
        !core.db.call(|d| Ok(d.chat_is_open("p_home"))).await.unwrap(),
        "no chat file opened while chat is off"
    );
    assert_eq!(used(core), before, "nothing kept, nothing counted");
    // Turned on again: it will not come, a change of its own.
    let r = send(core, "u_amy", "PUT", "/chat", json!({ "on": true })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json());
    let m = message(core, "u_amy", &fam, &id).await;
    assert_eq!(
        m["attachment"],
        json!({ "kind": "picture", "from": "camera", "state": "no_answer" })
    );
    assert_eq!(m["rev"].as_i64(), Some(place + 1));
    sim.abort();
}

#[tokio::test]
async fn a_still_not_given_within_its_time_says_no_answer() {
    let (h, sim) = with_sim().await;
    let core = &h.core;
    let door = device(core, "front_door");
    let r = get(core, "u_amy", "/chat/conversations").await;
    let fam = r.json()[0]["id"].as_str().unwrap().to_owned();
    // A message of the home with the doorbell's still coming, which the
    // doorbell gives only after 1.5 s: given 300 ms, its camera did not
    // answer, at once.
    let s = pictures::still(
        Some((door, "main".into())),
        &Cause::new(CauseBy::Rule, "op_run_x"),
    )
    .unwrap();
    let (f2, s2) = (fam.clone(), s.clone());
    let row = on_file(core, move |f| {
        let crate::db::ChatFile { conn, held, .. } = f;
        let place = held.next(conn, &f2).unwrap();
        let att = pictures::coming(conn, &f2, place, &s2, now_ms()).unwrap();
        conn.execute(
            "INSERT INTO message (conversation, place, id, rev, wording, at, kind, author_kind, parts, attachment)
             VALUES (?1, ?2, ?3, ?2, ?2, ?4, 'text', 'home', '[]', ?5)",
            params![f2, place, super::ids::message(place), now_ms(), att.to_string()],
        )
        .unwrap();
        super::message::at_place(conn, &f2, place).unwrap().unwrap()
    })
    .await;
    let t0 = std::time::Instant::now();
    pictures::follow_within(core, "p_home", &row, s, 300);
    let a = stored(core, &fam, row.place).await;
    assert_eq!(
        (a["state"].clone(), a.get("id")),
        (json!("no_answer"), None),
        "{a}"
    );
    assert!(
        t0.elapsed() < Duration::from_millis(1_400),
        "settled at its deadline, before the camera answered: {:?}",
        t0.elapsed()
    );
    sim.abort();
}

#[tokio::test]
async fn at_a_start_at_most_a_thousand_stills_left_coming_are_settled_in_a_file() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    // More stills left coming than one start settles; their messages went.
    let f2 = fam.clone();
    let before = now_ms();
    on_file(core, move |f| {
        let tx = f.conn.unchecked_transaction().unwrap();
        for i in 0..=pictures::MAX_AT_START {
            tx.execute(
                "INSERT INTO picture (id, kind, type, at, bytes, camera, conversation, place, state)
                 VALUES (?1, 'camera', 'jpeg', ?2, 0, '{}', ?3, ?4, 'coming')",
                params![format!("cp_left{i}"), before - MINUTE, f2, 1_000 + i],
            )
            .unwrap();
        }
        tx.commit().unwrap();
    })
    .await;
    let coming = || async {
        on_file_of(core, |c| {
            c.query_row("SELECT count(*) FROM picture WHERE state = 'coming'", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap()
        })
        .await
    };
    assert_eq!(
        pictures::settle_coming(core, "p_home", before).await,
        usize::try_from(pictures::MAX_AT_START).unwrap()
    );
    assert_eq!(coming().await, 1, "the rest at the next start");
    assert_eq!(pictures::settle_coming(core, "p_home", before).await, 1);
    assert_eq!(coming().await, 0);
}

/// Saves a layer of the home screen as it is kept (`screen.owner`), as the
/// layer's route keeps a document it took.
async fn set_layer(core: &Arc<Core>, owner: &str, doc: Json) {
    let owner = owner.to_owned();
    core.db
        .call(move |dbs| {
            dbs.home
                .execute(
                    "INSERT OR REPLACE INTO screen (home, owner, document, changed) VALUES ('p_home', ?1, ?2, 0)",
                    params![owner, doc.to_string()],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
}

/// A message's attachment as the chat file keeps it, once its still is no
/// longer coming.
async fn stored(core: &Arc<Core>, cv: &str, place: i64) -> Json {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let cv2 = cv.to_owned();
        let a: Json = on_file_of(core, move |c| {
            let s: Option<String> = c
                .query_row(
                    "SELECT attachment FROM message WHERE conversation = ?1 AND place = ?2",
                    params![cv2, place],
                    |r| r.get(0),
                )
                .unwrap();
            s.and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or(Json::Null)
        })
        .await;
        if a.get("state") != Some(&json!("coming")) {
            return a;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the still never settled: {a}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn on_file_of<T: Send + 'static>(
    core: &Arc<Core>,
    f: impl FnOnce(&rusqlite::Connection) -> T + Send + 'static,
) -> T {
    on_file(core, move |fl| f(&fl.conn)).await
}

#[tokio::test]
async fn a_still_a_stop_left_coming_says_no_answer_at_the_next_start() {
    let x = house().await;
    let core = x.core();
    let fam = family(&x).await;
    // A message of the home whose still was coming when the core stopped.
    let f2 = fam.clone();
    let (place, cp) = on_file(core, move |f| {
        let crate::db::ChatFile { conn, held, .. } = f;
        let place = held.next(conn, &f2).unwrap();
        let s = pictures::still(
            Some(("d_door".into(), "main".into())),
            &Cause::new(CauseBy::Rule, "op_run_x"),
        )
        .unwrap();
        let att = pictures::coming(conn, &f2, place, &s, now_ms() - MINUTE).unwrap();
        conn.execute(
            "INSERT INTO message (conversation, place, id, rev, wording, at, kind, author_kind, parts, attachment)
             VALUES (?1, ?2, ?3, ?2, ?2, ?4, 'text', 'home', '[]', ?5)",
            params![f2, place, super::ids::message(place), now_ms() - MINUTE, att.to_string()],
        )
        .unwrap();
        (place, att["id"].as_str().unwrap().to_owned())
    })
    .await;
    // Its file being written, and one moved into its place before the step
    // that keeps it was on the disk.
    std::fs::write(x.h.dir.join(format!("chat/p_home/pictures/.{cp}.up")), b"half").unwrap();
    std::fs::write(x.h.dir.join(format!("chat/p_home/pictures/{cp}")), b"whole").unwrap();
    pictures::at_start(core, now_ms()).await;
    let r = get(
        core,
        "u_amy",
        &format!("/chat/conversations/{fam}/messages?since={}", place - 1),
    )
    .await;
    let m = r.json()["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["place"] == json!(place))
        .cloned()
        .unwrap();
    assert!(m["rev"].as_i64().unwrap() > place, "a change with its own number");
    // No camera d_door is here: nobody sees it, and the message says so
    // without naming it; as kept, its camera did not answer.
    assert_eq!(
        m["attachment"],
        json!({ "kind": "picture", "from": "camera", "hidden": true })
    );
    let a = stored(core, &fam, place).await;
    assert_eq!(
        (a["state"].clone(), a.get("id")),
        (json!("no_answer"), None),
        "{a}"
    );
    assert!(files(&x.h.dir).is_empty(), "{:?}", files(&x.h.dir));
    let rows: i64 = on_file_of(core, |c| {
        c.query_row("SELECT count(*) FROM picture", [], |r| r.get(0))
            .unwrap()
    })
    .await;
    assert_eq!(rows, 0);
}
