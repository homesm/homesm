//! The pictures of a home's screens: what is taken, who is served, and
//! which are removed.

use axum::http::StatusCode;

use super::*;
use crate::api::tests::{As, call, call_raw, home, person, session};
use crate::model::Rights;

fn webp() -> Vec<u8> {
    let mut b = b"RIFF\x24\x00\x00\x00WEBPVP8 ".to_vec();
    b.extend_from_slice(&[0u8; 24]);
    b
}

#[test]
fn an_id_is_pic_and_sixteen_letters() {
    assert!(is_id("pic_k3m9q2rtv7c3j5za"));
    assert!(is_id(&format!("pic_{}", homesm_base::ids::random(ID_LEN))));
    for bad in [
        "pic_",
        "k3m9q2rtv7c3j5za",
        "pic_K3m9q2rtv7c3j5za",
        "pic_k3m9q2rtv7c3j5z",
        "pic_../../etc/passwd",
    ] {
        assert!(!is_id(bad), "{bad}");
    }
}

#[tokio::test]
async fn a_picture_is_kept_served_and_removed_when_no_screen_names_it() {
    let h = home().await;
    let c = &h.core;
    let bob = person(c, "bob", Rights::default()).await;
    let s = session(c, &bob);
    let add = |bytes: Vec<u8>| async {
        call_raw(
            c,
            As::Cookie(&s),
            None,
            "POST",
            "/screen/pictures",
            Some(("image/webp", bytes)),
            &[],
        )
        .await
    };
    // Anyone of the home adds one; nobody else, and nothing but a picture.
    let r = add(webp()).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text);
    let kept = r.json["picture"].as_str().unwrap().to_owned();
    assert!(is_id(&kept));
    assert_eq!(
        add(b"<svg/>".to_vec()).await.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let mut big = webp();
    big.resize(MAX_BYTES + 1, 0);
    assert_eq!(add(big).await.status, StatusCode::PAYLOAD_TOO_LARGE);
    let path = format!("/screen/pictures/{kept}");
    let nobody = call(c, As::Nobody, None, "GET", &path, None, &[]).await;
    assert_eq!(nobody.status, StatusCode::UNAUTHORIZED);
    let got = call(c, As::Cookie(&s), None, "GET", &path, None, &[]).await;
    assert_eq!(got.status, StatusCode::OK);
    assert!(got.text.starts_with("RIFF"));

    // Two more: one behind a page, one on a picture card of a kind of screen.
    let page = add(webp()).await.json["picture"].as_str().unwrap().to_owned();
    let card = add(webp()).await.json["picture"].as_str().unwrap().to_owned();
    let layer = json!({
        "format": 2,
        "pages": [{ "id": "garden", "name": "Garden", "background": { "picture": page } }],
        "screens": { "wide": { "pages": [{ "id": "plan", "name": "Plan", "add": [
            { "id": "c_a", "type": "picture", "options": { "picture": card } }
        ] }] } }
    });
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "PUT",
        &format!("/people/{bob}/screen"),
        Some(layer),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    // None is a day old: none goes. A day later the first does, alone.
    let left = |before: i64| async move {
        c.db.call(move |dbs| {
            let gone = remove_unused(&dbs.home, before)?;
            let n: i64 = dbs
                .home
                .query_row("SELECT count(*) FROM screen_picture", [], |r| r.get(0))
                .map_err(|e| e.to_string())?;
            Ok((gone, n))
        })
        .await
        .unwrap()
    };
    assert_eq!(left(now_ms() - UNUSED_MS).await, (0, 3));
    assert_eq!(left(now_ms() + 1).await, (1, 2));
    let got = call(c, As::Cookie(&s), None, "GET", &path, None, &[]).await;
    assert_eq!(got.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_home_keeps_so_many() {
    let h = home().await;
    let c = &h.core;
    let bob = person(c, "bob", Rights::default()).await;
    let s = session(c, &bob);
    for i in 0..=MAX_PICTURES {
        let r = call_raw(
            c,
            As::Cookie(&s),
            None,
            "POST",
            "/screen/pictures",
            Some(("image/webp", webp())),
            &[],
        )
        .await;
        if i < MAX_PICTURES {
            assert_eq!(r.status, StatusCode::CREATED);
        } else {
            assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
            assert_eq!(r.json["error"]["limit"], "screen_pictures");
        }
    }
}
