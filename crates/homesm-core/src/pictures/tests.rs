//! A person's picture: who may change it, what is taken, and how it is
//! served.

use axum::http::StatusCode;

use super::*;
use crate::api::tests::{As, call, home, person, session};
use crate::model::Rights;

/// A WebP's first bytes and a little more: the core reads only its kind.
fn webp() -> Vec<u8> {
    let mut b = b"RIFF\x24\x00\x00\x00WEBPVP8 ".to_vec();
    b.extend_from_slice(&[0u8; 24]);
    b
}

#[test]
fn kinds_by_their_first_bytes() {
    assert_eq!(kind_of(&webp()), Some("image/webp"));
    assert_eq!(kind_of(&[0xFF, 0xD8, 0xFF, 0xE0, 0, 0]), Some("image/jpeg"));
    assert_eq!(kind_of(b"\x89PNG\r\n\x1a\nrest"), Some("image/png"));
    assert_eq!(kind_of(b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>"), None);
    assert_eq!(kind_of(b"GIF89a"), None);
}

#[tokio::test]
async fn a_person_sets_their_picture_and_others_see_it() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let bob = person(c, "bob", Rights::default()).await;
    let (sa, sb) = (session(c, &amy), session(c, &bob));
    let put = |who: String, whose: String, body: Vec<u8>| async move {
        let app = Router::new()
            .nest("/api/v1", crate::api::routes())
            .with_state(c.clone());
        let req = axum::http::Request::builder()
            .method("PUT")
            .uri(format!("/api/v1/people/{whose}/picture"))
            .header("x-requested-with", "test")
            .header("cookie", format!("{}={who}", crate::api::COOKIE))
            .header("content-type", "image/webp")
            .body(axum::body::Body::from(body))
            .unwrap();
        let r = tower::ServiceExt::oneshot(app, req).await.unwrap();
        r.status()
    };
    // Bob may not change Amy's; a text is not a picture; too big is refused.
    assert_eq!(put(sb.clone(), amy.clone(), webp()).await, StatusCode::FORBIDDEN);
    assert_eq!(
        put(sb.clone(), bob.clone(), b"hello".to_vec()).await,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let mut big = webp();
    big.resize(MAX_BYTES + 1, 0);
    assert_eq!(
        put(sb.clone(), bob.clone(), big).await,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    // His own, and Amy for him as an administrator.
    assert_eq!(put(sb.clone(), bob.clone(), webp()).await, StatusCode::OK);
    let v = version(&lock(&c.model), &bob).expect("a version");
    let a = call(
        c,
        As::Cookie(&sa),
        None,
        "GET",
        &format!("/people/{bob}"),
        None,
        &[],
    )
    .await;
    assert_eq!(a.json["picture"], v.as_str(), "{}", a.json);
    assert_eq!(put(sa.clone(), bob.clone(), webp()).await, StatusCode::OK);
    // It is served with long caching.
    let a = call(
        c,
        As::Cookie(&sa),
        None,
        "GET",
        &format!("/people/{bob}/picture"),
        None,
        &[],
    )
    .await;
    assert_eq!(a.status, StatusCode::OK);
    // Removed, there is none.
    let a = call(
        c,
        As::Cookie(&sb),
        None,
        "DELETE",
        &format!("/people/{bob}/picture"),
        None,
        &[],
    )
    .await;
    assert_eq!(a.status, StatusCode::NO_CONTENT);
    let a = call(
        c,
        As::Cookie(&sa),
        None,
        "GET",
        &format!("/people/{bob}/picture"),
        None,
        &[],
    )
    .await;
    assert_eq!(a.status, StatusCode::NOT_FOUND);
    assert!(version(&lock(&c.model), &bob).is_none());
}
