//! A person's drafted pages in the API: who sees and deletes them, how
//! their home screen says so, and when they go.

use axum::http::StatusCode;

use super::*;
use crate::api::tests::{As, call, home, person, session};
use crate::model::{Right, Rights};

fn caller(who: &str) -> Caller {
    let rights = Rights {
        home: Right::Control,
        ..Default::default()
    };
    Caller {
        conn: "t_helper".into(),
        conn_name: "Claude".into(),
        person: who.into(),
        person_name: who.into(),
        level: Right::Control,
        rights,
        read_all: false,
        peer: None,
        building: false,
        home: "p_home".into(),
        away: false,
    }
}

fn page(id: &str) -> Json {
    json!({ "format": 1, "type": "page", "id": id, "name": "Garden", "cards": [{ "type": "clock" }] })
}

async fn get(c: &Arc<Core>, s: &str, path: &str) -> (StatusCode, Json) {
    let r = call(c, As::Cookie(s), None, "GET", path, None, &[]).await;
    (r.status, r.json)
}

#[tokio::test]
async fn a_person_sees_and_deletes_their_own() {
    let h = home().await;
    let c = &h.core;
    let ada = person(c, "ada", Rights::administrator()).await;
    let bob = person(c, "bob", Rights::default()).await;
    let (sa, sb) = (session(c, &ada), session(c, &bob));
    let screen = format!("/people/{bob}/screen");
    assert_eq!(get(c, &sb, "/screen/drafts").await, (StatusCode::OK, json!([])));
    assert!(get(c, &sb, &screen).await.1.get("drafts").is_none());

    let drafted = put(c, &caller(&bob), page("garden"), Some("  The garden.  "), false)
        .await
        .unwrap();
    assert_eq!(drafted.why, "The garden.");
    let (_, list) = get(c, &sb, "/screen/drafts").await;
    assert_eq!(list[0]["id"], "garden");
    assert_eq!(list[0]["assistant"], "Claude");
    assert_eq!(list[0]["document"], page("garden"));
    // Their home screen says so to them; nobody else hears of it, not even
    // an administrator who arranges it.
    assert_eq!(get(c, &sb, &screen).await.1["drafts"], 1);
    let (status, seen) = get(c, &sa, &screen).await;
    assert_eq!(status, StatusCode::OK);
    assert!(seen.get("drafts").is_none(), "{seen}");
    assert_eq!(get(c, &sa, "/screen/drafts").await.1, json!([]));

    let drop = |s: String| async move {
        call(
            c,
            As::Cookie(&s),
            None,
            "DELETE",
            "/screen/drafts/garden",
            None,
            &[],
        )
        .await
        .status
    };
    assert_eq!(drop(sa).await, StatusCode::NOT_FOUND);
    assert_eq!(drop(sb.clone()).await, StatusCode::NO_CONTENT);
    assert_eq!(drop(sb.clone()).await, StatusCode::NOT_FOUND);
    assert!(get(c, &sb, &screen).await.1.get("drafts").is_none());
    let r = call(c, As::Nobody, None, "GET", "/screen/drafts", None, &[]).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn open_pages_hear_of_them() {
    let h = home().await;
    let c = &h.core;
    let bob = person(c, "bob", Rights::default()).await;
    let mut bus = c.bus.subscribe();
    let who = caller(&bob);
    put(c, &who, page("garden"), Some("The garden."), false)
        .await
        .unwrap();
    withdraw(c, &who, "garden").await.unwrap();
    let owner = format!("drafts:{bob}");
    let mut heard = 0;
    while let Ok(m) = bus.try_recv() {
        if format!("{m:?}").contains(&owner) {
            heard += 1;
        }
    }
    assert_eq!(heard, 2);
}

#[tokio::test]
async fn they_go_with_their_person() {
    let h = home().await;
    let c = &h.core;
    let bob = person(c, "bob", Rights::default()).await;
    let eve = person(c, "eve", Rights::default()).await;
    let home = "p_home";
    for p in [&bob, &eve] {
        put(c, &caller(p), page("garden"), Some("The garden."), false)
            .await
            .unwrap();
    }
    crate::building::end_membership(c, home, &bob).await.unwrap();
    assert_eq!(count(c, home, &bob).await.unwrap(), 0);
    let gone = eve.clone();
    c.db.call(move |dbs| {
        dbs.home
            .execute("DELETE FROM person WHERE id = ?1", [gone])
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap();
    assert_eq!(count(c, home, &eve).await.unwrap(), 0);
}
