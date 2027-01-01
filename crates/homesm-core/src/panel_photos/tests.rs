//! The wall panels' photos: who adds, sees and removes them, and how many.

use axum::http::StatusCode;

use super::*;
use crate::api::tests::{As, call, call_raw, home, person, session};
use crate::model::Rights;

fn webp() -> Vec<u8> {
    let mut b = b"RIFF\x24\x00\x00\x00WEBPVP8 ".to_vec();
    b.extend_from_slice(&[0u8; 24]);
    b
}

#[tokio::test]
async fn an_administrator_adds_and_removes_what_anyone_of_the_home_sees() {
    let h = home().await;
    let c = &h.core;
    let ada = person(c, "ada", Rights::administrator()).await;
    let bob = person(c, "bob", Rights::default()).await;
    let (sa, sb) = (session(c, &ada), session(c, &bob));
    let add = |s: String, bytes: Vec<u8>| async move {
        call_raw(
            c,
            As::Cookie(&s),
            None,
            "POST",
            "/panels/photos",
            Some(("image/webp", bytes)),
            &[],
        )
        .await
    };
    let get =
        |s: String, path: String| async move { call(c, As::Cookie(&s), None, "GET", &path, None, &[]).await };
    // None yet; only an administrator adds, and nothing but a picture that is not too large.
    assert_eq!(
        get(sb.clone(), "/panels/photos".into()).await.json,
        json!({ "photos": [] })
    );
    assert_eq!(add(sb.clone(), webp()).await.status, StatusCode::FORBIDDEN);
    assert_eq!(
        add(sa.clone(), b"<svg/>".to_vec()).await.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let mut big = webp();
    big.resize(MAX_BYTES + 1, 0);
    assert_eq!(add(sa.clone(), big).await.status, StatusCode::PAYLOAD_TOO_LARGE);

    let r = add(sa.clone(), webp()).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text);
    let first = r.json["id"].as_str().unwrap().to_owned();
    let second = add(sa.clone(), webp()).await.json["id"]
        .as_str()
        .unwrap()
        .to_owned();
    // Anyone of the home sees them, in the order they came; nobody else does.
    assert_eq!(
        get(sb.clone(), "/panels/photos".into()).await.json,
        json!({ "photos": [{ "id": first }, { "id": second }] })
    );
    let path = format!("/panels/photos/{first}");
    let got = get(sb.clone(), path.clone()).await;
    assert_eq!(got.status, StatusCode::OK);
    assert!(got.text.starts_with("RIFF"));
    for p in ["/panels/photos", path.as_str()] {
        let r = call(c, As::Nobody, None, "GET", p, None, &[]).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{p}");
    }

    // Removed by an administrator, it is gone at once.
    let drop = |s: String, path: String| async move {
        call(c, As::Cookie(&s), None, "DELETE", &path, None, &[])
            .await
            .status
    };
    assert_eq!(drop(sb.clone(), path.clone()).await, StatusCode::FORBIDDEN);
    assert_eq!(drop(sa.clone(), path.clone()).await, StatusCode::NO_CONTENT);
    assert_eq!(drop(sa.clone(), path.clone()).await, StatusCode::NOT_FOUND);
    assert_eq!(get(sb.clone(), path).await.status, StatusCode::NOT_FOUND);
    assert_eq!(
        get(sb, "/panels/photos".into()).await.json,
        json!({ "photos": [{ "id": second }] })
    );
}

#[tokio::test]
async fn a_home_keeps_so_many() {
    let h = home().await;
    let c = &h.core;
    let ada = person(c, "ada", Rights::administrator()).await;
    let s = session(c, &ada);
    for i in 0..=MAX_PHOTOS {
        let r = call_raw(
            c,
            As::Cookie(&s),
            None,
            "POST",
            "/panels/photos",
            Some(("image/webp", webp())),
            &[],
        )
        .await;
        if i < MAX_PHOTOS {
            assert_eq!(r.status, StatusCode::CREATED);
        } else {
            assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
            assert_eq!(r.json["error"]["limit"], "panel_photos");
        }
    }
}
