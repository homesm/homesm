//! Cards people make: the document in the file, what is served, and who
//! adds and removes one.

use axum::http::StatusCode;

use super::*;
use crate::api::tests::{As, call, call_raw, home, person, session};
use crate::model::Rights;

fn doc() -> Json {
    json!({
        "format": 1, "interface": 1, "id": "big_dial", "name": "Big dial",
        "summary": "One value on a dial.",
        "sizes": ["wide", "large"],
        "devices": [{ "id": "value", "name": "What it shows", "capability": "temperature_measurement" }],
        "settings": [
            { "id": "colour", "name": "Colour", "type": "colour", "default": "#1769b5" },
            { "id": "least", "name": "Lowest", "type": "number", "default": 0, "min": -40, "max": 60 },
            { "id": "shape", "name": "Shape", "type": "choice", "default": "round",
              "choices": [{ "id": "round", "name": "Round" }, { "id": "flat", "name": "Flat" }] },
            { "id": "ticks", "name": "Ticks", "type": "switch", "default": true },
            { "id": "title", "name": "Title", "type": "text", "default": "" }
        ]
    })
}

fn file(d: &Json) -> String {
    format!(
        "<!DOCTYPE html>\n<title>Dial</title>\n{OPENS}\n{d}\n{CLOSES}\n<svg></svg><script>homesm.show(() => {{}})</script>"
    )
}

#[test]
fn a_card_says_what_it_is() {
    let d = Document::of(&file(&doc())).unwrap();
    assert_eq!(
        (d.id.as_str(), d.sizes[0], d.controls),
        ("big_dial", Size::Wide, false)
    );
    // The number 1 is one number, however it is written.
    let mut whole = doc();
    whole["interface"] = json!(1.0);
    assert_eq!(Document::of(&file(&whole)).unwrap(), d);
    // As it is kept and answered, it says the same.
    let kept: Document = serde_json::from_str(&serde_json::to_string(&d).unwrap()).unwrap();
    assert_eq!(kept, d);
    assert!(
        Document::of("<p>Hello</p>")
            .unwrap_err()
            .contains("does not say what it is")
    );
    assert!(Document::of(OPENS).unwrap_err().contains("has no"));
    let twice = format!("{}{}", file(&doc()), file(&doc()));
    assert!(Document::of(&twice).unwrap_err().contains("twice"));
    let page = format!("{}<IFRAME srcDoc=\"<p>Another\">", file(&doc()));
    assert!(Document::of(&page).unwrap_err().contains("no other page"));
}

#[test]
fn a_card_that_says_something_else_is_refused_with_its_place() {
    for (at, v, says) in [
        ("/format", json!(2), "/format"),
        ("/interface", json!(2), "/interface"),
        ("/id", json!("Big-Dial"), "/id"),
        ("/name", json!(""), "/name"),
        ("/name", json!("x".repeat(61)), "/name"),
        ("/name", json!("Big\u{2028}dial"), "/name"),
        ("/name", json!("\u{feff}Dial"), "/name"),
        ("/summary", json!(null), "null"),
        ("/format", json!(1.5), "a whole number"),
        ("/settings/0/choices", json!([]), "/settings/0/choices"),
        ("/settings/1/min", json!(null), "null"),
        ("/sizes", json!([]), "/sizes"),
        ("/sizes", json!(["wide", "wide"]), "/sizes"),
        ("/sizes", json!(["huge"]), "huge"),
        ("/devices/0/capability", json!("warmth"), "/devices/0/capability"),
        ("/devices/0/id", json!("Value"), "/devices/0/id"),
        ("/settings/0/default", json!("blue"), "/settings/0/default"),
        ("/settings/1/default", json!(61), "/settings/1/default"),
        ("/settings/1/max", json!(-41), "/settings/1/max"),
        ("/settings/2/default", json!("oval"), "/settings/2/default"),
        ("/settings/2/choices", json!([]), "/settings/2/choices"),
        ("/settings/3/default", json!("yes"), "/settings/3/default"),
        ("/settings/4/id", json!("ticks"), "/settings/4/id"),
        ("/settings/4/type", json!("list"), "list"),
    ] {
        let mut d = doc();
        let (of, member) = at.rsplit_once('/').unwrap();
        match d.pointer_mut(of).unwrap() {
            Json::Array(list) => list[member.parse::<usize>().unwrap()] = v,
            it => it[member] = v,
        }
        let e = Document::of(&file(&d)).unwrap_err();
        assert!(e.contains(says), "{at}: {e}");
    }
    let mut d = doc();
    d["network"] = json!(["example.org"]);
    assert!(Document::of(&file(&d)).unwrap_err().contains("network"));
}

#[test]
fn the_script_stands_before_anything_of_the_card() {
    let p = page(&file(&doc()));
    assert!(p.starts_with("<!doctype html><meta charset=\"utf-8\"><style>"));
    assert_eq!(p.to_ascii_lowercase().matches("<!doctype").count(), 1);
    assert!(p.find("'homesm'").unwrap() < p.find("<title>Dial").unwrap());
    // Its own script does not end where it should not.
    assert!(!HELPER.contains("</script") && !STYLES.contains("</style"));
    // Nothing is loaded, sent or read, and nothing of HomeSM's is its own.
    for part in [
        "default-src 'none'",
        "sandbox allow-scripts",
        "form-action 'none'",
        "frame-ancestors 'self'",
        "require-trusted-types-for 'script'; trusted-types default",
    ] {
        assert!(POLICY.contains(part));
    }
    assert!(!POLICY.contains("allow-same-origin") && !POLICY.contains("http"));
}

#[test]
fn ids_of_items() {
    for ok in ["amy.dial", "amy-b2.big_dial", "my_home.dial", "2x.a"] {
        assert!(is_item(ok), "{ok}");
    }
    for bad in [
        "dial", "Amy.dial", ".dial", "amy.", "amy.Dial", "amy.2x", "-a.b", "a.b.c", "a/b.c",
    ] {
        assert!(!is_item(bad), "{bad}");
    }
}

#[tokio::test]
async fn an_administrator_adds_a_card_and_everyone_sees_it() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let bob = person(c, "bob", Rights::default()).await;
    let (sa, sb) = (session(c, &amy), session(c, &bob));
    let add = |who: String, d: Json| async move {
        let body = Some(("text/html", file(&d).into_bytes()));
        call_raw(c, As::Cookie(&who), None, "POST", "/cards", body, &[]).await
    };
    assert_eq!(add(sb.clone(), doc()).await.status, StatusCode::FORBIDDEN);
    let r = add(sa.clone(), json!({ "id": "x" })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    let r = add(sa.clone(), doc()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.json["item"], "my_home.big_dial");

    let list = call(c, As::Cookie(&sb), None, "GET", "/cards", None, &[])
        .await
        .json;
    assert_eq!(list, json!([r.json]));
    assert_eq!(list[0]["document"]["settings"][1]["min"], json!(-40.0));
    let address = list[0]["address"].as_str().unwrap().to_owned();
    let path = format!("/cards/my_home.big_dial/{address}");
    let got = call(c, As::Cookie(&sb), None, "GET", &path, None, &[]).await;
    assert_eq!(got.status, StatusCode::OK);
    assert!(got.text.contains("<title>Dial</title>"));
    assert_eq!(
        call(c, As::Nobody, None, "GET", &path, None, &[]).await.status,
        StatusCode::UNAUTHORIZED
    );

    // Added again, changed: another address, the same card.
    let mut d = doc();
    d["version"] = json!("1.1.0");
    let r = add(sa.clone(), d).await;
    assert_ne!(r.json["address"], json!(address));
    let list = call(c, As::Cookie(&sb), None, "GET", "/cards", None, &[])
        .await
        .json;
    assert_eq!(list.as_array().unwrap().len(), 1);

    let one = "/cards/my_home.big_dial";
    let gone = |who: String| async move {
        call(c, As::Cookie(&who), None, "DELETE", one, None, &[])
            .await
            .status
    };
    assert_eq!(gone(sb).await, StatusCode::FORBIDDEN);
    assert_eq!(gone(sa.clone()).await, StatusCode::NO_CONTENT);
    assert_eq!(gone(sa).await, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn an_installed_card_is_removed_only_by_the_marketplace() {
    let h = home().await;
    let c = &h.core;
    let amy = person(c, "amy", Rights::administrator()).await;
    let s = session(c, &amy);
    let html = file(&doc());
    let d = Document::of(&html).unwrap();
    c.db.call(move |dbs| put(&dbs.home, "bea.big_dial", &d, &html, false))
        .await
        .unwrap();
    let r = call(
        c,
        As::Cookie(&s),
        None,
        "DELETE",
        "/cards/bea.big_dial",
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let list = call(c, As::Cookie(&s), None, "GET", "/cards", None, &[])
        .await
        .json;
    assert_eq!(list[0]["own"], json!(false));
}

#[tokio::test]
async fn an_installation_keeps_so_many() {
    let h = home().await;
    let html = file(&doc());
    let d = Document::of(&html).unwrap();
    h.core
        .db
        .call(move |dbs| {
            for i in 0..MAX_CARDS {
                assert!(put(&dbs.home, &format!("amy.c{i}"), &d, &html, false)?);
            }
            assert!(!put(&dbs.home, "amy.one_more", &d, &html, false)?);
            // One that is there is replaced all the same.
            assert!(put(&dbs.home, "amy.c0", &d, &html, false)?);
            Ok(())
        })
        .await
        .unwrap();
}

#[test]
fn the_starter_card_the_app_hands_out_is_one() {
    let html = include_str!("../../../../ui/src/pages/settings/starter.card.html");
    let d = Document::of(html).unwrap();
    assert!(d.controls && html.len() <= MAX_BYTES);
    // It speaks to the script in front of it by the names that one has.
    for name in ["homesm.show", "homesm.command", "homesm.height"] {
        assert!(html.contains(name), "{name}");
    }
}
