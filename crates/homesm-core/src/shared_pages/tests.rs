//! Shared pages: what one may hold, and the list everyone reads.

use axum::http::StatusCode;

use super::*;
use crate::api::tests::{As, call, home, person, session};
use crate::model::Rights;

fn garden() -> Json {
    serde_json::from_str(include_str!(
        "../../../../contracts/examples/pages/garden.page.json"
    ))
    .unwrap()
}

fn read(d: &Json) -> Check<Document> {
    Document::of(&d.to_string())
}

#[test]
fn the_examples_are_pages() {
    let d = read(&garden()).unwrap();
    assert_eq!((d.id.as_str(), d.name.as_str()), ("garden", "Garden"));
    // The names of a blank and of a card are read by a person too.
    let named: Vec<&str> = d.texts.iter().map(|(at, _)| at.as_str()).collect();
    assert_eq!(
        named,
        [
            "/name",
            "/summary",
            "/blanks/0/name",
            "/blanks/1/name",
            "/blanks/2/name",
            "/blanks/3/name",
            "/cards/2/name"
        ]
    );
    // It is kept as it was written, its blanks still blanks.
    assert_eq!(d.json, garden());
    Document::of(include_str!(
        "../../../../contracts/examples/pages/quiet-evening.page.json"
    ))
    .unwrap();
}

#[test]
fn a_whole_number_is_one_however_it_is_written() {
    let mut d = garden();
    d["format"] = json!(1.0);
    d["cards"][6]["options"]["items"] = json!(5.0);
    assert_eq!(read(&d).unwrap().json, garden());
    d["format"] = json!(1.5);
    assert!(read(&d).unwrap_err().starts_with("/format"));
}

#[test]
fn what_does_not_fit_is_said_with_its_place() {
    for (at, v, says) in [
        ("/id", json!("Garden"), "/id"),
        ("/name", json!("two\nlines"), "/name"),
        ("/summary", json!(null), "/summary"),
        ("/icon", json!("Leaf!"), "/icon"),
        ("/background", json!("sp_abcdefgh"), "/background"),
        ("/blanks/0/id", json!("Lights"), "/blanks/0/id"),
        ("/blanks/0/type", json!("person"), "/blanks/0/type"),
        ("/blanks/2/kind", json!("light"), "/blanks/2/kind"),
        ("/cards", json!([]), "/cards"),
        ("/cards/1/id", json!("c_1"), "/cards/1/id"),
        ("/cards/1/size", json!("huge"), "/cards/1/size"),
        ("/cards/1/place", json!({ "blank": "garden" }), "/cards/1/place"),
        (
            "/cards/1/device",
            json!({ "blank": "garden" }),
            "/cards/1/device/blank",
        ),
        ("/cards/1/device", json!("d_lamp"), "/cards/1/device"),
        (
            "/cards/2/options/routine",
            json!("r_water"),
            "/cards/2/options/routine",
        ),
        ("/cards/3/options/value", json!("mood"), "/cards/3/options/value"),
        (
            "/cards/4/when/value/part",
            json!("main"),
            "/cards/4/when/value/part",
        ),
        ("/cards/4/when/person", json!("u_ann"), "/cards/4/when/person"),
    ] {
        let mut d = garden();
        let (of, member) = at.rsplit_once('/').unwrap();
        d.pointer_mut(of).unwrap()[member] = v;
        let e = read(&d).unwrap_err();
        assert!(e.starts_with(&format!("{says}:")), "{at}: {e}");
    }
    let long = format!("{}{}", garden(), " ".repeat(MAX_BYTES));
    assert!(Document::of(&long).unwrap_err().contains("60 KiB"));
}

#[test]
fn the_schema_and_the_check_know_the_same_capabilities() {
    for (capability, value, fits) in [
        ("temperature_measurement", "temperature", true),
        ("vendor.acme.wobble", "level", true),
        ("vendor.acme", "level", false),
        ("vendor.Acme.wobble", "level", false),
        ("vendor.acme.Wobble", "level", false),
    ] {
        let mut d = garden();
        d["cards"][3]["options"] = json!({ "capability": capability, "value": value });
        assert_eq!(read(&d).is_ok(), fits, "{capability}");
    }
}

#[tokio::test]
async fn everyone_signed_in_reads_the_pages_that_are_here() {
    let h = home().await;
    let c = &h.core;
    let bob = person(c, "bob", Rights::default()).await;
    let s = session(c, &bob);
    let list = || async { call(c, As::Cookie(&s), None, "GET", "/pages", None, &[]).await };
    assert_eq!(list().await.json, json!([]));
    let d = read(&garden()).unwrap();
    c.db.call(move |dbs| put(&dbs.home, "ann.garden", &d))
        .await
        .unwrap();
    assert_eq!(
        list().await.json,
        json!([{ "item": "ann.garden", "document": garden() }])
    );
    assert_eq!(
        call(c, As::Nobody, None, "GET", "/pages", None, &[]).await.status,
        StatusCode::UNAUTHORIZED
    );
    c.db.call(|dbs| take(&dbs.home, "ann.garden")).await.unwrap();
    assert_eq!(list().await.json, json!([]));
}

#[tokio::test]
async fn an_installation_keeps_so_many() {
    let h = home().await;
    let d = read(&garden()).unwrap();
    h.core
        .db
        .call(move |dbs| {
            for i in 0..MAX_PAGES {
                assert!(put(&dbs.home, &format!("ann.p{i}"), &d)?);
            }
            assert!(!put(&dbs.home, "ann.one_more", &d)?);
            // One that is there is replaced all the same.
            assert!(put(&dbs.home, "ann.p0", &d)?);
            Ok(())
        })
        .await
        .unwrap();
}
