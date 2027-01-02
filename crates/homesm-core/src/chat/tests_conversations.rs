//! Conversations and their members through the API as the program serves
//! it (docs/contracts/api.md, "Chat kept in HomeSM"): Family made with who
//! lives here, who is left out and the administrators told; a new resident
//! joining with a line; changes of people applied right after, and when a
//! closed file is next opened; direct conversations found again; group
//! conversations made, named, widened by hand with earlier messages shown,
//! the home added; taking out, leaving and who runs it after; a narrowing
//! taking people out at once; the asker's alerts and mute; the limits; chat
//! off; the counter.

use std::sync::Arc;

use axum::http::StatusCode;
use rusqlite::params;
use serde_json::{Value as Json, json};

use super::tests_rights::{House, house};
use super::{held, store};
use crate::api::tests::{Answer, As, call, session, token};
use crate::core::{Core, lock};
use crate::model::Rights;

const HERE: Option<&str> = Some("127.0.0.1");

async fn ask(x: &House, who: &str, method: &str, path: &str, body: Option<Json>) -> Answer {
    let s = session(x.core(), who);
    call(x.core(), As::Cookie(&s), HERE, method, path, body, &[]).await
}

/// A fresh key, as a client makes one.
fn key() -> String {
    format!("{:0>32}", homesm_base::ids::random(20)).replace(|c: char| !c.is_ascii_hexdigit(), "a")
}

async fn family_id(x: &House) -> String {
    let r = ask(x, "u_amy", "GET", "/chat/conversations", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    r.json[0]["id"].as_str().unwrap().to_owned()
}

/// The ids of a list of people or members.
fn ids(v: &Json) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["id"].as_str().map(str::to_owned))
        .collect()
}

/// A conversation's lines (`system`) from place 1, read from the file.
async fn lines(core: &Arc<Core>, cv: &str) -> Vec<(i64, Json)> {
    let cv = cv.to_owned();
    core.db
        .call(move |d| {
            let f = d.chat("p_home", crate::db::ChatOpen::Existing, 0)?.unwrap();
            store::lines(&f.conn, &cv, 1, 1000)
        })
        .await
        .unwrap()
}

fn events(l: &[(i64, Json)]) -> Vec<String> {
    l.iter()
        .map(|(_, s)| {
            let mut e = s["event"].as_str().unwrap_or_default().to_owned();
            for k in ["person", "by", "through"] {
                if let Some(v) = s[k].as_str() {
                    e.push_str(&format!(" {k}={v}"));
                }
            }
            if let Some(v) = s.get("value") {
                e.push_str(&format!(" value={v}"));
            }
            e
        })
        .collect()
}

async fn group(x: &House, who: &str, members: Json, name: Option<&str>) -> Answer {
    let mut b = json!({ "kind": "group", "client_id": key(), "members": members });
    if let Some(n) = name {
        b["name"] = json!(n);
    }
    ask(x, who, "POST", "/chat/conversations", Some(b)).await
}

async fn direct(x: &House, who: &str, with: &str, k: &str) -> Answer {
    ask(
        x,
        who,
        "POST",
        "/chat/conversations",
        Some(json!({ "kind": "direct", "client_id": k, "members": [{ "kind": "person", "id": with }] })),
    )
    .await
}

#[tokio::test]
async fn family_is_made_with_who_lives_here_and_the_administrators_are_told_who_is_left_out() {
    let x = house().await;
    let r = ask(&x, "u_amy", "GET", "/chat/conversations", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let list = r.json.as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["kind"], json!("home"));
    assert_eq!(list[0]["name"], Json::Null);
    assert_eq!(list[0]["seq"], json!(1));
    assert_eq!(list[0]["alerts"], json!("all"));
    let fam = list[0]["id"].as_str().unwrap().to_owned();
    let r = ask(&x, "u_amy", "GET", &format!("/chat/conversations/{fam}"), None).await;
    let h = &r.json;
    // Who lives here: Amy, and the children Mia and Ted; Leo the lodger and
    // Pat, whom the children's list does not name, are left out; Gina,
    // Gran and Carl visit.
    assert_eq!(ids(&h["people"]), ["u_amy", "u_mia", "u_ted"]);
    assert_eq!(
        h["people"][0]["admin"],
        json!(true),
        "the administrators who are in it run it"
    );
    assert_eq!(
        h["left_out"],
        json!([{ "id": "u_leo", "name": "leo" }, { "id": "u_pat", "name": "pat" }]),
        "each with their name, since they are no members"
    );
    assert_eq!(
        h["members"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["kind"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["home", "residents"]
    );
    assert_eq!(h["home_hears"], json!("mentions"));
    assert_eq!((h["start"].clone(), h["seq"].clone()), (json!(1), json!(1)));
    assert_eq!(h["mine"], json!({ "alerts": "all" }));
    // Amy may see rules: "Who reads this" names them for her.
    assert_eq!(h["automations"], json!({ "count": 0, "documents": [] }));
    assert_eq!(h["pins"], json!([]));
    // Its first people read the welcome, and no line says they joined.
    assert_eq!(events(&lines(x.core(), &fam).await), ["welcome"]);
    // The administrators were told, by a notification of the core's own.
    let told: Vec<String> = lock(&x.core().notifications)
        .iter()
        .filter(|n| n.person == "u_amy")
        .filter_map(|n| n.body["message"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(told.len(), 2, "{told:?}");
    assert!(
        told.iter().any(|t| t.starts_with("leo was left out of Family")),
        "{told:?}"
    );
    assert!(
        told.iter().any(|t| t.starts_with("pat was left out of Family")),
        "{told:?}"
    );
    // Someone who is not its runner sees no one left out; who is out of it
    // gets not_member, as for a conversation that is not there.
    let r = ask(&x, "u_ted", "GET", &format!("/chat/conversations/{fam}"), None).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.json.get("left_out").is_none());
    for who in ["u_leo", "u_gina", "u_gran"] {
        let r = ask(&x, who, "GET", &format!("/chat/conversations/{fam}"), None).await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::NOT_FOUND, "not_member"),
            "{who}"
        );
        let r = ask(&x, who, "GET", "/chat/conversations", None).await;
        assert_eq!(r.json, json!([]), "{who}");
    }
    for bad in ["cv_nothere", "nothing", "cv_UPPER"] {
        let r = ask(&x, "u_amy", "GET", &format!("/chat/conversations/{bad}"), None).await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::NOT_FOUND, "not_member"),
            "{bad}"
        );
    }
}

#[tokio::test]
async fn changes_of_people_reach_family_at_once_and_a_closed_file_when_it_opens() {
    let x = house().await;
    let fam = family_id(&x).await;
    // Bob comes to live here: he joins from that day, with a line.
    crate::api::tests::person(x.core(), "bob", Rights::default()).await;
    x.put("PATCH", "/people/u_bob", json!({ "groups": ["g_hosts"] }))
        .await;
    let r = ask(&x, "u_bob", "GET", &format!("/chat/conversations/{fam}"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["start"], json!(2));
    assert_eq!(r.json["seq"], json!(2));
    assert_eq!(
        events(&lines(x.core(), &fam).await),
        ["welcome", "joined person=u_bob"]
    );
    // With the file closed, a change opens nothing; it is applied when the
    // file is next opened, before anything is served.
    x.core()
        .db
        .call(|d| {
            d.chat_close("p_home");
            Ok(())
        })
        .await
        .unwrap();
    x.put("PATCH", "/people/u_leo", json!({ "groups": ["g_hosts"] }))
        .await;
    tokio::task::yield_now().await;
    assert_eq!(x.core().db.chat_files_open(), 0);
    let r = ask(&x, "u_leo", "GET", &format!("/chat/conversations/{fam}"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["start"], json!(3));
    let r = ask(&x, "u_amy", "GET", &format!("/chat/conversations/{fam}"), None).await;
    assert_eq!(
        r.json["left_out"],
        json!([{ "id": "u_pat", "name": "pat" }]),
        "an administrator is left out by nobody"
    );
    // Bob moves out of the home's groups to visit: he no longer lives
    // here, and is out.
    x.put("PATCH", "/people/u_bob", json!({ "groups": ["g_guests"] }))
        .await;
    let r = ask(&x, "u_bob", "GET", &format!("/chat/conversations/{fam}"), None).await;
    assert_eq!(r.code(), "not_member");
    let l = events(&lines(x.core(), &fam).await);
    assert_eq!(l[2..], ["joined person=u_leo", "left person=u_bob"]);
}

#[tokio::test]
async fn a_direct_conversation_is_one_for_each_pair_found_again_and_run_by_nobody() {
    let x = house().await;
    let k = key();
    let r = direct(&x, "u_ted", "u_gran", &k).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let cv = r.json["id"].as_str().unwrap().to_owned();
    assert_eq!(r.json["kind"], json!("direct"));
    assert_eq!(ids(&r.json["people"]), ["u_gran", "u_ted"]);
    assert!(
        r.json["people"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p.get("admin").is_none())
    );
    assert_eq!(
        (r.json["seq"].clone(), r.json["start"].clone()),
        (json!(0), json!(0))
    );
    // The same key, and either of the two starting it again: the same one.
    for (who, with, k) in [("u_ted", "u_gran", k.clone()), ("u_gran", "u_ted", key())] {
        let r = direct(&x, who, with, &k).await;
        assert_eq!(
            (r.status, r.json["id"].as_str()),
            (StatusCode::OK, Some(cv.as_str())),
            "{who}"
        );
    }
    // Two who may not talk have none; a guest starts one only with an
    // administrator.
    assert_eq!(
        direct(&x, "u_ted", "u_leo", &key()).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        direct(&x, "u_gina", "u_leo", &key()).await.status,
        StatusCode::FORBIDDEN
    );
    let r = direct(&x, "u_gina", "u_amy", &key()).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    // An administrator who is not in it sees nothing of it.
    let r = ask(&x, "u_amy", "GET", &format!("/chat/conversations/{cv}"), None).await;
    assert_eq!(r.code(), "not_member");
    let r = ask(&x, "u_amy", "GET", "/chat/conversations", None).await;
    assert!(!ids(&r.json).contains(&cv));
    // Nobody runs it, it gains no third member, and nobody leaves it.
    let p = format!("/chat/conversations/{cv}");
    let r = ask(&x, "u_ted", "PATCH", &p, Some(json!({ "name": "Us" }))).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = ask(
        &x,
        "u_ted",
        "POST",
        &format!("{p}/members"),
        Some(json!({ "members": [{ "kind": "person", "id": "u_mia" }] })),
    )
    .await;
    assert_eq!((r.status, r.code()), (StatusCode::CONFLICT, "conflict"));
    let r = ask(&x, "u_ted", "POST", &format!("{p}/leave"), None).await;
    assert_eq!((r.status, r.code()), (StatusCode::CONFLICT, "conflict"));
    // What is asked is checked.
    for (b, field) in [
        (
            json!({ "kind": "direct", "client_id": "nothex", "members": [{ "kind": "person", "id": "u_gran" }] }),
            "/client_id",
        ),
        (
            json!({ "kind": "direct", "client_id": key(), "members": [{ "kind": "person", "id": "u_ted" }] }),
            "/members/0/id",
        ),
        (
            json!({ "kind": "direct", "client_id": key(), "members": [{ "kind": "person", "id": "u_nobody" }] }),
            "/members/0/id",
        ),
        (
            json!({ "kind": "direct", "client_id": key(), "name": "Us", "members": [{ "kind": "person", "id": "u_gran" }] }),
            "/name",
        ),
        (
            json!({ "kind": "direct", "client_id": key(), "members": [{ "kind": "person", "id": "u_gran" }, { "kind": "person", "id": "u_mia" }] }),
            "/members",
        ),
        (
            json!({ "kind": "own", "client_id": key(), "members": [{ "kind": "person", "id": "u_gran" }] }),
            "/kind",
        ),
    ] {
        let r = ask(&x, "u_ted", "POST", "/chat/conversations", Some(b)).await;
        assert_eq!(
            (r.status, r.json["error"]["field"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some(field)),
            "{}",
            r.json
        );
    }
}

#[tokio::test]
async fn a_group_is_run_by_who_makes_it_and_never_holds_two_who_may_not_talk() {
    let x = house().await;
    let football = x.football.clone();
    let r = group(
        &x,
        "u_amy",
        json!([{ "kind": "person", "id": "u_ted" }, { "kind": "person", "id": "u_leo" }, { "kind": "group", "id": football }]),
        Some("Trip"),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let h = &r.json;
    assert_eq!(
        (h["kind"].clone(), h["name"].clone()),
        (json!("group"), json!("Trip"))
    );
    // Mia is in through Football; Leo and Carl may not be with Ted.
    assert_eq!(ids(&h["people"]), ["u_amy", "u_mia", "u_ted"]);
    assert_eq!(h["people"][0]["admin"], json!(true));
    assert_eq!(h["people"][1]["through"], json!(football));
    assert_eq!(
        h["not_added"],
        json!([{ "person": "u_leo", "name": "leo", "with": "u_ted" }, { "person": "u_carl", "name": "carl", "with": "u_ted" }])
    );
    assert!(h.get("home_hears").is_none(), "the home is not in it");
    let cv = h["id"].as_str().unwrap().to_owned();
    // Ted may not see Football: he sees Mia, and not how she is in it.
    let r = ask(&x, "u_ted", "GET", &format!("/chat/conversations/{cv}"), None).await;
    assert!(r.json["people"][1].get("through").is_none(), "{}", r.json);
    assert!(
        r.json["members"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["kind"] != json!("group")),
        "{}",
        r.json
    );
    // Mia sees it: she is in Football.
    let r = ask(&x, "u_mia", "GET", &format!("/chat/conversations/{cv}"), None).await;
    assert_eq!(r.json["people"][1]["through"], json!(football));
    // A child starts one; a guest does not; a name is 1 to 40 characters.
    let r = group(&x, "u_ted", json!([{ "kind": "person", "id": "u_mia" }]), None).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(r.json["name"], Json::Null);
    let r = group(&x, "u_gina", json!([{ "kind": "person", "id": "u_amy" }]), None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = group(
        &x,
        "u_amy",
        json!([{ "kind": "person", "id": "u_ted" }]),
        Some(&"x".repeat(41)),
    )
    .await;
    assert_eq!(r.json["error"]["field"], json!("/name"));
    // A group only one the asker may see.
    let r = group(&x, "u_ted", json!([{ "kind": "group", "id": football }]), None).await;
    assert_eq!(r.json["error"]["field"], json!("/members/0/id"), "{}", r.json);
}

#[tokio::test]
async fn who_runs_it_names_it_adds_people_and_the_home_and_each_change_is_a_line() {
    let x = house().await;
    let r = group(
        &x,
        "u_amy",
        json!([{ "kind": "person", "id": "u_ted" }]),
        Some("Trip"),
    )
    .await;
    let cv = r.json["id"].as_str().unwrap().to_owned();
    let p = format!("/chat/conversations/{cv}");
    let r = ask(
        &x,
        "u_amy",
        "PATCH",
        &p,
        Some(json!({ "name": "Summer", "pass_on": true })),
    )
    .await;
    assert_eq!(
        (r.status, r.json["name"].clone(), r.json["pass_on"].clone()),
        (StatusCode::OK, json!("Summer"), json!(true))
    );
    let r = ask(
        &x,
        "u_amy",
        "PATCH",
        &p,
        Some(json!({ "home_hears": "everything" })),
    )
    .await;
    assert_eq!(
        r.json["error"]["field"],
        json!("/home_hears"),
        "the home is not in it"
    );
    let r = ask(&x, "u_ted", "PATCH", &p, Some(json!({ "name": "Mine" }))).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "only who runs it");
    // The home is added, and hears only what is said to it until changed.
    let r = ask(
        &x,
        "u_amy",
        "POST",
        &format!("{p}/members"),
        Some(json!({ "members": [{ "kind": "home" }] })),
    )
    .await;
    assert_eq!(r.json["home_hears"], json!("mentions"), "{}", r.json);
    let r = ask(
        &x,
        "u_amy",
        "PATCH",
        &p,
        Some(json!({ "home_hears": "everything", "name": null })),
    )
    .await;
    assert_eq!(
        (r.json["home_hears"].clone(), r.json["name"].clone()),
        (json!("everything"), Json::Null)
    );
    // Gran joins with the earlier messages shown: she reads from Amy's start.
    let r = ask(
        &x,
        "u_amy",
        "POST",
        &format!("{p}/members"),
        Some(json!({ "members": [{ "kind": "person", "id": "u_gran" }], "earlier": true })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(ids(&r.json["people"]), ["u_amy", "u_gran", "u_ted"]);
    let r = ask(&x, "u_gran", "GET", &p, None).await;
    assert_eq!(r.json["start"], json!(0));
    // Mia joins from now.
    ask(
        &x,
        "u_amy",
        "POST",
        &format!("{p}/members"),
        Some(json!({ "members": [{ "kind": "person", "id": "u_mia" }] })),
    )
    .await;
    let r = ask(&x, "u_mia", "GET", &p, None).await;
    let start = r.json["start"].as_i64().unwrap();
    assert_eq!(r.json["seq"].as_i64(), Some(start));
    assert_eq!(
        events(&lines(x.core(), &cv).await),
        [
            "renamed by=u_amy value=\"Summer\"",
            "pass_on by=u_amy value=true",
            "home_added by=u_amy",
            "renamed by=u_amy value=null",
            "home_hears by=u_amy value=\"everything\"",
            "joined person=u_gran",
            "earlier_shown person=u_gran by=u_amy",
            "joined person=u_mia",
        ]
    );
    // The same again changes nothing and writes no line.
    let before = lines(x.core(), &cv).await.len();
    ask(
        &x,
        "u_amy",
        "PATCH",
        &p,
        Some(json!({ "home_hears": "everything", "pass_on": true })),
    )
    .await;
    ask(
        &x,
        "u_amy",
        "POST",
        &format!("{p}/members"),
        Some(json!({ "members": [{ "kind": "person", "id": "u_mia" }, { "kind": "home" }] })),
    )
    .await;
    assert_eq!(lines(x.core(), &cv).await.len(), before);
    // Who may not talk with someone in it is not added, and named.
    let r = ask(
        &x,
        "u_amy",
        "POST",
        &format!("{p}/members"),
        Some(json!({ "members": [{ "kind": "person", "id": "u_leo" }] })),
    )
    .await;
    assert_eq!(
        r.json["not_added"],
        json!([{ "person": "u_leo", "name": "leo", "with": "u_ted" }])
    );
    // The home's people only.
    let r = ask(
        &x,
        "u_amy",
        "POST",
        &format!("{p}/members"),
        Some(json!({ "members": [{ "kind": "person", "id": "u_nobody" }] })),
    )
    .await;
    assert_eq!(r.json["error"]["field"], json!("/members/0/id"));
}

#[tokio::test]
async fn taking_out_and_leaving_are_lines_and_who_is_out_reads_nothing_more() {
    let x = house().await;
    let football = x.football.clone();
    let r = group(
        &x,
        "u_amy",
        json!([{ "kind": "person", "id": "u_ted" }, { "kind": "person", "id": "u_gran" }, { "kind": "group", "id": football }]),
        Some("Trip"),
    )
    .await;
    let cv = r.json["id"].as_str().unwrap().to_owned();
    let p = format!("/chat/conversations/{cv}");
    let r = ask(&x, "u_amy", "DELETE", &format!("{p}/members?member=u_gran"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(ids(&r.json["people"]), ["u_amy", "u_mia", "u_ted"]);
    let r = ask(&x, "u_gran", "GET", &p, None).await;
    assert_eq!(r.code(), "not_member");
    let r = ask(
        &x,
        "u_amy",
        "DELETE",
        &format!("{p}/members?member=residents"),
        None,
    )
    .await;
    assert_eq!(r.code(), "invalid");
    let r = ask(&x, "u_ted", "DELETE", &format!("{p}/members?member=u_amy"), None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "only who runs it");
    // Ted leaves; a group he joins later does not bring him back.
    let r = ask(&x, "u_ted", "POST", &format!("{p}/leave"), None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    let r = ask(&x, "u_ted", "GET", &p, None).await;
    assert_eq!(r.code(), "not_member");
    x.put(
        "PATCH",
        "/people/u_ted",
        json!({ "groups": ["g_young_ones", football] }),
    )
    .await;
    let r = ask(&x, "u_amy", "GET", &p, None).await;
    assert_eq!(ids(&r.json["people"]), ["u_amy", "u_mia"]);
    // Amy leaves: the one in it longest runs it, Mia.
    let r = ask(&x, "u_amy", "POST", &format!("{p}/leave"), None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = ask(&x, "u_mia", "GET", &p, None).await;
    assert_eq!(r.json["people"][0]["admin"], json!(true), "{}", r.json);
    // Football taken out: Mia came through it, and is out herself; it is
    // done, with no conversation of hers to answer.
    let r = ask(
        &x,
        "u_mia",
        "DELETE",
        &format!("{p}/members?member={football}"),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    assert_eq!(ask(&x, "u_mia", "GET", &p, None).await.code(), "not_member");
    assert_eq!(
        events(&lines(x.core(), &cv).await),
        [
            "taken_out person=u_gran by=u_amy".to_owned(),
            "left person=u_ted".to_owned(),
            "left person=u_amy".to_owned(),
            "runs person=u_mia".to_owned(),
            format!("left person=u_mia through={football}"),
        ]
    );
    // Nobody leaves Family, nor takes themselves out of it.
    let fam = family_id(&x).await;
    let f = format!("/chat/conversations/{fam}");
    let r = ask(&x, "u_ted", "POST", &format!("{f}/leave"), None).await;
    assert_eq!(r.code(), "conflict");
    let r = ask(&x, "u_amy", "DELETE", &format!("{f}/members?member=u_amy"), None).await;
    assert_eq!(r.code(), "conflict");
    // An administrator takes a child out of Family, and that holds.
    let r = ask(&x, "u_amy", "DELETE", &format!("{f}/members?member=u_mia"), None).await;
    assert_eq!(
        r.json["left_out"],
        json!([{ "id": "u_leo", "name": "leo" }, { "id": "u_mia", "name": "mia" }, { "id": "u_pat", "name": "pat" }])
    );
    x.put("PATCH", "/people/u_mia", json!({ "groups": ["g_young_ones"] }))
        .await;
    let r = ask(&x, "u_mia", "GET", &f, None).await;
    assert_eq!(r.code(), "not_member");
    // Added again by hand, she is in.
    let r = ask(
        &x,
        "u_amy",
        "POST",
        &format!("{f}/members"),
        Some(json!({ "members": [{ "kind": "person", "id": "u_mia" }] })),
    )
    .await;
    assert!(ids(&r.json["people"]).contains(&"u_mia".to_owned()));
}

#[tokio::test]
async fn group_changes_reach_conversations_at_once_and_a_narrowing_takes_people_out() {
    let x = house().await;
    let football = x.football.clone();
    let r = group(
        &x,
        "u_amy",
        json!([{ "kind": "person", "id": "u_ted" }, { "kind": "person", "id": "u_gran" }, { "kind": "group", "id": football }]),
        Some("Trip"),
    )
    .await;
    let cv = r.json["id"].as_str().unwrap().to_owned();
    let d = direct(&x, "u_ted", "u_gran", &key()).await.json["id"]
        .as_str()
        .unwrap()
        .to_owned();
    // Bob joins Football: he joins Trip through it, from now.
    crate::api::tests::person(x.core(), "bob", Rights::default()).await;
    x.put(
        "PATCH",
        "/people/u_bob",
        json!({ "groups": ["g_inner_circle", football] }),
    )
    .await;
    let r = ask(&x, "u_bob", "GET", &format!("/chat/conversations/{cv}"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["start"], json!(1));
    // And out again when he leaves it.
    x.put("PATCH", "/people/u_bob", json!({ "groups": ["g_inner_circle"] }))
        .await;
    let r = ask(&x, "u_bob", "GET", &format!("/chat/conversations/{cv}"), None).await;
    assert_eq!(r.code(), "not_member");
    // The children may now talk only with Hosts and each other: Gran is
    // taken out of Trip
    // at once, Mia stays, and the direct conversation of Ted and Gran
    // stays for both to read.
    x.set_group_chat(
        "g_young_ones",
        json!({ "level": "full", "with": ["g_hosts", "g_young_ones"] }),
    )
    .await;
    let r = ask(&x, "u_amy", "GET", &format!("/chat/conversations/{cv}"), None).await;
    assert_eq!(ids(&r.json["people"]), ["u_amy", "u_mia", "u_ted"]);
    for who in ["u_ted", "u_gran"] {
        let r = ask(&x, who, "GET", &format!("/chat/conversations/{d}"), None).await;
        assert_eq!(r.json["read_only"], json!(true), "{who}: {}", r.json);
        let r = ask(&x, who, "GET", "/chat/conversations", None).await;
        let s = r
            .json
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == json!(d))
            .cloned()
            .unwrap();
        assert_eq!(s["read_only"], json!(true));
    }
    assert_eq!(
        events(&lines(x.core(), &cv).await),
        [
            format!("joined person=u_bob through={football}"),
            format!("left person=u_bob through={football}"),
            "taken_out person=u_gran".to_owned(),
        ]
    );
}

#[tokio::test]
async fn the_askers_alerts_and_mute_are_their_own() {
    let x = house().await;
    let fam = family_id(&x).await;
    let p = format!("/chat/conversations/{fam}/mine");
    let r = ask(
        &x,
        "u_ted",
        "PATCH",
        &p,
        Some(json!({ "alerts": "mentions", "muted": true })),
    )
    .await;
    assert_eq!(
        (r.status, &r.json),
        (StatusCode::OK, &json!({ "alerts": "mentions", "muted": true }))
    );
    let until = homesm_base::time::format_rfc3339(homesm_base::time::now_ms() + 3_600_000);
    let r = ask(&x, "u_ted", "PATCH", &p, Some(json!({ "muted": until }))).await;
    assert_eq!(r.json, json!({ "alerts": "mentions", "muted": until }));
    let r = ask(&x, "u_ted", "PATCH", &p, Some(json!({ "muted": false }))).await;
    assert_eq!(r.json, json!({ "alerts": "mentions" }));
    let r = ask(
        &x,
        "u_ted",
        "PATCH",
        &p,
        Some(json!({ "muted": "2026-01-01T00:00:00.000Z" })),
    )
    .await;
    assert_eq!(
        r.json,
        json!({ "alerts": "mentions" }),
        "a mute that ended is none"
    );
    let r = ask(&x, "u_mia", "GET", &format!("/chat/conversations/{fam}"), None).await;
    assert_eq!(r.json["mine"], json!({ "alerts": "all" }), "Mia's are hers");
    let r = ask(&x, "u_ted", "PATCH", &p, Some(json!({ "alerts": "loud" }))).await;
    assert_eq!(r.json["error"]["field"], json!("/alerts"));
    let r = ask(&x, "u_leo", "PATCH", &p, Some(json!({ "alerts": "none" }))).await;
    assert_eq!(r.code(), "not_member");
}

#[tokio::test]
async fn at_most_200_conversations_in_a_home_and_10_new_ones_a_day_for_a_person() {
    let x = house().await;
    // Ten a day for a person; a conversation found again costs nothing.
    let k = key();
    assert_eq!(direct(&x, "u_ted", "u_mia", &k).await.status, StatusCode::CREATED);
    for _ in 0..9 {
        let r = group(&x, "u_ted", json!([{ "kind": "person", "id": "u_mia" }]), None).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    }
    let r = group(&x, "u_ted", json!([{ "kind": "person", "id": "u_mia" }]), None).await;
    assert_eq!(
        (r.status, r.json["error"]["limit"].as_str()),
        (StatusCode::TOO_MANY_REQUESTS, Some("chat_pace"))
    );
    assert!(r.json["error"]["retry_after_s"].as_i64().unwrap() > 86_000);
    assert_eq!(direct(&x, "u_ted", "u_mia", &k).await.status, StatusCode::OK);
    assert_eq!(direct(&x, "u_mia", "u_ted", &key()).await.status, StatusCode::OK);
    // 200 in a home: the file holds 11 now, Family among them.
    x.core()
        .db
        .call(|d| {
            let f = d.chat("p_home", crate::db::ChatOpen::Existing, 0)?.unwrap();
            for i in 0..189 {
                f.conn
                    .execute(
                        "INSERT INTO conversation (id, kind, made) VALUES (?1, 'group', 0)",
                        params![format!("cv_filler{i}")],
                    )
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        })
        .await
        .unwrap();
    let r = group(&x, "u_amy", json!([{ "kind": "person", "id": "u_mia" }]), None).await;
    assert_eq!(
        (r.status, r.json["error"]["limit"].as_str()),
        (StatusCode::TOO_MANY_REQUESTS, Some("chat_conversations")),
        "{}",
        r.json
    );
    // More than 100 members asked for at once is refused before anything.
    let many: Vec<Json> = (0..101)
        .map(|i| json!({ "kind": "person", "id": format!("u_p{i}") }))
        .collect();
    let r = group(&x, "u_amy", json!(many), None).await;
    assert_eq!(r.json["error"]["field"], json!("/members"));
}

/// The Chat card (docs/contracts/api.md): only a member places it, in any
/// layer, with chat on or off; a card kept as it was is not asked again.
#[tokio::test]
async fn only_a_member_places_a_conversations_card_on_a_screen() {
    let x = house().await;
    let r = group(
        &x,
        "u_amy",
        json!([{ "kind": "person", "id": "u_mia" }]),
        Some("Trip"),
    )
    .await;
    let trip = r.json["id"].as_str().unwrap().to_owned();
    let layer = |cards: &[(&str, &str)]| {
        let l: Vec<Json> = cards
            .iter()
            .map(|(id, cv)| json!({ "id": id, "type": "chat", "options": { "conversation": cv } }))
            .collect();
        json!({ "format": 2, "favourites": l })
    };
    let own = |who: &str| format!("/people/{who}/screen");
    // Ted is not in it, nor is anybody in one that does not exist: the same answer.
    for cv in [trip.as_str(), "cv_nosuch"] {
        let r = ask(&x, "u_ted", "PUT", &own("u_ted"), Some(layer(&[("c_t", cv)]))).await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::NOT_FOUND, "not_member"),
            "{}",
            r.json
        );
        assert_eq!(r.json["error"]["field"], "/favourites/0", "{}", r.json);
    }
    let r = ask(&x, "u_ted", "GET", &own("u_ted"), None).await;
    assert_eq!(r.json["own"], false, "a refused layer is not kept: {}", r.json);
    // Mia is: on her own screen, and Amy on the home's.
    let r = ask(&x, "u_mia", "PUT", &own("u_mia"), Some(layer(&[("c_t", &trip)]))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = ask(
        &x,
        "u_amy",
        "PUT",
        "/system/screen",
        Some(layer(&[("c_t", &trip)])),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // Out of it she keeps the card as it was and places no other.
    let r = ask(
        &x,
        "u_mia",
        "POST",
        &format!("/chat/conversations/{trip}/leave"),
        None,
    )
    .await;
    assert!(r.status.is_success(), "{}", r.json);
    let r = ask(&x, "u_mia", "PUT", &own("u_mia"), Some(layer(&[("c_t", &trip)]))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let two = layer(&[("c_t", &trip), ("c_u", &trip)]);
    let r = ask(&x, "u_mia", "PUT", &own("u_mia"), Some(two)).await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::NOT_FOUND, "not_member"),
        "{}",
        r.json
    );
    assert_eq!(r.json["error"]["field"], "/favourites/1", "{}", r.json);
    // With chat off it is judged as well.
    x.put("PUT", "/chat", json!({ "on": false })).await;
    let r = ask(&x, "u_ted", "PUT", &own("u_ted"), Some(layer(&[("c_t", &trip)]))).await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::NOT_FOUND, "not_member"),
        "{}",
        r.json
    );
}

#[tokio::test]
async fn with_chat_off_the_list_has_names_only_and_nothing_else_answers() {
    let x = house().await;
    let r = group(
        &x,
        "u_amy",
        json!([{ "kind": "person", "id": "u_ted" }]),
        Some("Trip"),
    )
    .await;
    let cv = r.json["id"].as_str().unwrap().to_owned();
    x.put("PUT", "/chat", json!({ "on": false })).await;
    let r = ask(&x, "u_ted", "GET", "/chat/conversations", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    for s in r.json.as_array().unwrap() {
        let mut keys: Vec<&str> = s.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["epoch", "id", "kind", "name"], "{s}");
    }
    assert_eq!(r.json.as_array().unwrap().len(), 2);
    for (m, path, body) in [
        ("GET", format!("/chat/conversations/{cv}"), None),
        (
            "PATCH",
            format!("/chat/conversations/{cv}"),
            Some(json!({ "name": "x" })),
        ),
        (
            "POST",
            "/chat/conversations".to_owned(),
            Some(
                json!({ "kind": "group", "client_id": key(), "members": [{ "kind": "person", "id": "u_mia" }] }),
            ),
        ),
        ("POST", format!("/chat/conversations/{cv}/leave"), None),
        (
            "PATCH",
            format!("/chat/conversations/{cv}/mine"),
            Some(json!({ "alerts": "none" })),
        ),
        (
            "POST",
            format!("/chat/conversations/{cv}/members"),
            Some(json!({ "members": [{ "kind": "home" }] })),
        ),
        (
            "DELETE",
            format!("/chat/conversations/{cv}/members?member=home"),
            None,
        ),
    ] {
        let r = ask(&x, "u_ted", m, &path, body).await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::CONFLICT, "chat_off"),
            "{m} {path}"
        );
    }
    // Nothing of chat is held while it is off.
    assert!(lock(&x.core().model).chat.homes["p_home"].live.is_none());
    // A tool's token is refused whatever the switch.
    let t = token(x.core(), "u_amy", "tool", Rights::administrator());
    let r = call(
        x.core(),
        As::Bearer(&t),
        HERE,
        "GET",
        "/chat/conversations",
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn the_counter_is_worked_out_from_the_file_and_held_while_it_is_open() {
    let x = house().await;
    let r = group(
        &x,
        "u_amy",
        json!([{ "kind": "person", "id": "u_ted" }]),
        Some("Trip"),
    )
    .await;
    let cv = r.json["id"].as_str().unwrap().to_owned();
    let p = format!("/chat/conversations/{cv}");
    for n in ["a", "b", "c"] {
        ask(&x, "u_amy", "PATCH", &p, Some(json!({ "name": n }))).await;
    }
    let r = ask(&x, "u_amy", "GET", &p, None).await;
    assert_eq!(r.json["seq"], json!(3));
    let cv2 = cv.clone();
    let (held_n, counted) = x
        .core()
        .db
        .call(move |d| {
            let f = d.chat("p_home", crate::db::ChatOpen::Existing, 0)?.unwrap();
            Ok((f.held.counters(), held::counted(&f.conn, &cv2)?))
        })
        .await
        .unwrap();
    assert!(held_n >= 2, "Family's and Trip's");
    assert_eq!(counted, 3);
    // Closed and opened again, it goes on from the file.
    x.core()
        .db
        .call(|d| {
            d.chat_close("p_home");
            Ok(())
        })
        .await
        .unwrap();
    ask(&x, "u_amy", "PATCH", &p, Some(json!({ "name": "d" }))).await;
    let r = ask(&x, "u_amy", "GET", &p, None).await;
    assert_eq!(r.json["seq"], json!(4));
    let places: Vec<i64> = lines(x.core(), &cv).await.iter().map(|(p, _)| *p).collect();
    assert_eq!(places, [1, 2, 3, 4], "every number once, in order");
}

#[tokio::test]
async fn whoever_starts_or_stops_living_here_by_their_own_role_joins_or_leaves_family_at_once() {
    let x = house().await;
    let fam = family_id(&x).await;
    // Zoe helps run the home and is in no group: her own role says whether
    // she lives here, and she does.
    let admin = serde_json::to_value(Rights::administrator()).unwrap();
    x.put(
        "POST",
        "/people",
        json!({ "name": "Zoe", "user": "zoe", "password": crate::api::tests::PASSWORD, "rights": admin }),
    )
    .await;
    let r = ask(&x, "u_zoe", "GET", &format!("/chat/conversations/{fam}"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    // An administrator says she only visits: she is out of Family at once.
    let path = "/people/u_zoe/presence";
    let mut p = ask(&x, "u_amy", "GET", path, None).await.json;
    p["role"] = json!("visitor");
    x.put("PUT", path, p.clone()).await;
    let r = ask(&x, "u_zoe", "GET", &format!("/chat/conversations/{fam}"), None).await;
    assert_eq!(r.code(), "not_member", "{}", r.json);
    // She comes to live here again: she joins again, from now.
    p["role"] = json!("resident");
    x.put("PUT", path, p).await;
    let r = ask(&x, "u_zoe", "GET", &format!("/chat/conversations/{fam}"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        events(&lines(x.core(), &fam).await)[1..],
        ["joined person=u_zoe", "left person=u_zoe", "joined person=u_zoe"]
    );
    assert_eq!(r.json["start"], json!(4));
}

#[tokio::test]
async fn a_group_conversation_holds_at_most_100_people() {
    let x = house().await;
    // A hundred more people of the home who have chat.
    {
        let mut m = lock(&x.core().model);
        for i in 0..100 {
            let id = format!("u_p{i:03}");
            m.people.insert(
                id.clone(),
                crate::model::Person {
                    id: id.clone(),
                    name: id.clone(),
                    user: Some(id.clone()),
                    rights: Rights::default(),
                    own: Rights::default(),
                    region: Default::default(),
                    second_step: false,
                    colour: None,
                    kids_name: None,
                },
            );
        }
    }
    crate::chat::members::people_changed(x.core());
    let members = |n: usize| -> Json {
        json!(
            (0..n)
                .map(|i| json!({ "kind": "person", "id": format!("u_p{i:03}") }))
                .collect::<Vec<_>>()
        )
    };
    // Amy and 100 others are 101 people.
    let r = group(&x, "u_amy", members(100), None).await;
    assert_eq!(
        (r.status, r.json["error"]["limit"].as_str()),
        (StatusCode::TOO_MANY_REQUESTS, Some("chat_members")),
        "{}",
        r.json
    );
    // Amy and 99 are 100; one more by hand is one too many.
    let r = group(&x, "u_amy", members(99), None).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(r.json["people"].as_array().unwrap().len(), 100);
    let cv = r.json["id"].as_str().unwrap().to_owned();
    let r = ask(
        &x,
        "u_amy",
        "POST",
        &format!("/chat/conversations/{cv}/members"),
        Some(json!({ "members": [{ "kind": "person", "id": "u_p099" }] })),
    )
    .await;
    assert_eq!(
        (r.status, r.json["error"]["limit"].as_str()),
        (StatusCode::TOO_MANY_REQUESTS, Some("chat_members")),
        "{}",
        r.json
    );
}

#[tokio::test]
async fn who_could_not_be_added_when_a_group_grew_is_named_for_who_runs_it() {
    let x = house().await;
    // Amy makes a group of Ted and Football (Mia, Carl): Carl may not talk
    // with Ted and is not added.
    let r = group(
        &x,
        "u_amy",
        json!([{ "kind": "person", "id": "u_ted" }, { "kind": "group", "id": x.football }]),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(
        r.json["not_added"],
        json!([{ "person": "u_carl", "name": "carl", "with": "u_ted" }])
    );
    let cv = r.json["id"].as_str().unwrap().to_owned();
    // Pat joins Football: Football grew, and Pat may not talk with Ted.
    x.put("PATCH", "/people/u_pat", json!({ "groups": [x.football] }))
        .await;
    let p = format!("/chat/conversations/{cv}");
    let r = ask(&x, "u_amy", "GET", &p, None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(!ids(&r.json["people"]).contains(&"u_pat".to_owned()));
    let mut named: Vec<Json> = r.json["not_added"].as_array().cloned().unwrap_or_default();
    named.sort_by_key(|v| v["person"].as_str().unwrap_or_default().to_owned());
    assert_eq!(
        named,
        [
            json!({ "person": "u_carl", "name": "carl", "with": "u_mia" }),
            json!({ "person": "u_pat", "name": "pat", "with": "u_mia" }),
        ],
        "{}",
        r.json
    );
    // Only for who runs it.
    let r = ask(&x, "u_ted", "GET", &p, None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(r.json.get("not_added").is_none(), "{}", r.json);
    // Pat leaves Football: no way in, and named no more.
    x.put("PATCH", "/people/u_pat", json!({ "groups": [] })).await;
    let r = ask(&x, "u_amy", "GET", &p, None).await;
    assert_eq!(
        r.json["not_added"],
        json!([{ "person": "u_carl", "name": "carl", "with": "u_mia" }]),
        "{}",
        r.json
    );
}

#[tokio::test]
async fn a_direct_conversation_is_found_again_before_the_right_to_start_one_is_asked() {
    let x = house().await;
    // Ted and Gran start one; then Gran's chat leaves Ted out.
    let r = direct(&x, "u_ted", "u_gran", &key()).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let cv = r.json["id"].as_str().unwrap().to_owned();
    x.set_group_chat("g_inner_circle", json!({ "level": "full", "with": ["g_hosts"] }))
        .await;
    // A new one would be refused; the one they have is found again, to
    // read.
    let r = direct(&x, "u_ted", "u_gran", &key()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["id"], json!(cv));
    assert_eq!(r.json["read_only"], json!(true));
    let r = direct(&x, "u_ted", "u_mia", &key()).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let r = direct(&x, "u_mia", "u_carl", &key()).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
}

#[tokio::test]
async fn who_was_left_out_is_told_in_each_ones_language_only_of_who_lives_here_and_never_while_chat_is_off() {
    let x = house().await;
    let core = x.core();
    let told = || -> Vec<(Option<String>, String)> {
        lock(&core.notifications)
            .iter()
            .filter(|n| n.person == "u_amy")
            .map(|n| {
                (
                    n.body["title"].as_str().map(str::to_owned),
                    n.body["message"].as_str().unwrap_or_default().to_owned(),
                )
            })
            .collect()
    };
    let before = told().len();
    // Amy reads German. Pat lives here and is left out; Gina visits and is
    // named to nobody.
    if let Some(p) = lock(&core.model).people.get_mut("u_amy") {
        p.region.language = Some("de".into());
    }
    let r = super::roster::get(&mut lock(&core.model), "p_home");
    let notes = || super::members::Notes {
        left_out: vec![
            ("u_pat".to_owned(), "u_ted".to_owned()),
            ("u_gina".to_owned(), "u_ted".to_owned()),
        ],
        ..Default::default()
    };
    super::members::tell(core, "p_home", &r, notes());
    let now = told();
    assert_eq!(now.len(), before + 1, "{now:?}");
    let (title, message) = &now[before];
    assert_eq!(title.as_deref(), Some(super::words::words("de").left_out_title));
    assert!(message.starts_with("pat ist nicht in Familie"), "{message}");
    // While chat is off nothing of it is told.
    x.put("PUT", "/chat", json!({ "on": false })).await;
    super::members::tell(core, "p_home", &r, notes());
    assert_eq!(told().len(), before + 1);
}

/// The asker's summary of one conversation in the overview.
async fn summary_of(x: &House, who: &str, cv: &str) -> Json {
    let r = ask(x, who, "GET", "/chat/conversations", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    r.json
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == json!(cv))
        .cloned()
        .unwrap_or_else(|| panic!("{cv} is not in {}", r.json))
}

#[tokio::test]
async fn a_direct_conversation_is_only_to_read_while_one_is_out_and_had_again_when_they_have_chat_again() {
    let x = house().await;
    let r = direct(&x, "u_ted", "u_gran", &key()).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let cv = r.json["id"].as_str().unwrap().to_owned();
    let p = format!("/chat/conversations/{cv}");
    let write = |who: &'static str, words: &'static str| {
        let (x, p) = (&x, p.clone());
        async move {
            ask(
                x,
                who,
                "POST",
                &format!("{p}/messages"),
                Some(json!({ "client_id": key(), "parts": [{ "kind": "text", "text": words }] })),
            )
            .await
        }
    };
    let r = write("u_gran", "Tea on Sunday?").await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    // An evening when Young ones have no chat: Ted is out of it.
    x.set_group_chat("g_young_ones", json!({ "level": "none" })).await;
    let r = ask(&x, "u_ted", "GET", &p, None).await;
    assert!(!r.status.is_success(), "{}", r.json);
    // Gran reads it, and writes nothing into it: it is only to read.
    let r = ask(&x, "u_gran", "GET", &p, None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["read_only"], json!(true), "{}", r.json);
    // Still named by Ted, who is out of it but of the home: among its
    // people, `out`, by his name, on its page and in the overview alike.
    assert_eq!(ids(&r.json["people"]), ["u_gran", "u_ted"], "{}", r.json);
    let ted = r.json["people"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == json!("u_ted"))
        .cloned()
        .unwrap();
    assert_eq!(
        (ted["name"].clone(), ted["out"].clone()),
        (json!("ted"), json!(true)),
        "{ted}"
    );
    assert!(ted.get("gone").is_none(), "{ted}");
    let s = summary_of(&x, "u_gran", &cv).await;
    assert_eq!(s["read_only"], json!(true));
    assert_eq!(s["faces"], json!([ted]), "{s}");
    let r = write("u_gran", "Are you there?").await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::CONFLICT, "conflict"),
        "{}",
        r.json
    );
    // The default back the next day: Ted is in it again, reading it from
    // his start as before, and Gran writes there again.
    x.set_group_chat("g_young_ones", Json::Null).await;
    let r = ask(&x, "u_ted", "GET", &p, None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(ids(&r.json["people"]), ["u_gran", "u_ted"]);
    assert_eq!(r.json["start"], json!(0), "{}", r.json);
    assert!(r.json.get("read_only").is_none(), "{}", r.json);
    // Starting it again finds it, for either of them.
    for (who, with) in [("u_ted", "u_gran"), ("u_gran", "u_ted")] {
        let r = direct(&x, who, with, &key()).await;
        assert_eq!(
            (r.status, r.json["id"].as_str()),
            (StatusCode::OK, Some(cv.as_str())),
            "{who}: {}",
            r.json
        );
        assert_eq!(ids(&r.json["people"]), ["u_gran", "u_ted"]);
    }
    let r = write("u_gran", "Sunday then").await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let r = ask(&x, "u_ted", "GET", &format!("{p}/messages"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let words: Vec<&str> = r.json["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["parts"][0]["text"].as_str())
        .collect();
    assert_eq!(words, ["Tea on Sunday?", "Sunday then"], "{}", r.json);
}

#[tokio::test]
async fn a_member_taken_out_with_the_asker_is_done_and_answered_with_no_content() {
    let x = house().await;
    // Amy starts it with Young ones and leaves: one of its two, in through
    // the group, runs it.
    let r = group(
        &x,
        "u_amy",
        json!([{ "kind": "group", "id": "g_young_ones" }]),
        Some("Kids"),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let cv = r.json["id"].as_str().unwrap().to_owned();
    let p = format!("/chat/conversations/{cv}");
    let r = ask(&x, "u_amy", "POST", &format!("{p}/leave"), None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    let r = ask(&x, "u_ted", "GET", &p, None).await;
    let runner = r.json["people"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["admin"] == json!(true))
        .and_then(|p| p["id"].as_str())
        .unwrap_or_else(|| panic!("nobody runs it: {}", r.json))
        .to_owned();
    // They take out the group they are in by: it is done, they are out,
    // and the answer has no conversation to give them.
    let r = ask(
        &x,
        &runner,
        "DELETE",
        &format!("{p}/members?member=g_young_ones"),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    assert!(r.text.is_empty(), "{}", r.text);
    let r = ask(&x, &runner, "GET", &p, None).await;
    assert_eq!(r.code(), "not_member");
    let l = events(&lines(x.core(), &cv).await);
    assert!(
        l.contains(&format!("left person={runner} through=g_young_ones")),
        "{l:?}"
    );
    // Taking oneself out by name is so too.
    let r = group(
        &x,
        "u_amy",
        json!([{ "kind": "person", "id": "u_mia" }]),
        Some("Lunch"),
    )
    .await;
    let lunch = format!("/chat/conversations/{}", r.json["id"].as_str().unwrap());
    let r = ask(
        &x,
        "u_mia",
        "DELETE",
        &format!("{lunch}/members?member=u_mia"),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    assert_eq!(ask(&x, "u_mia", "GET", &lunch, None).await.code(), "not_member");
    // Taking out someone else answers the conversation as it is now.
    let r = group(
        &x,
        "u_amy",
        json!([{ "kind": "person", "id": "u_gran" }, { "kind": "person", "id": "u_leo" }]),
        Some("Garden"),
    )
    .await;
    let garden = format!("/chat/conversations/{}", r.json["id"].as_str().unwrap());
    let r = ask(
        &x,
        "u_amy",
        "DELETE",
        &format!("{garden}/members?member=u_gran"),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(ids(&r.json["people"]), ["u_amy", "u_leo"]);
}

#[tokio::test]
async fn a_group_taken_out_while_its_people_stay_in_by_name_writes_no_line_and_takes_a_number() {
    let x = house().await;
    // Ted and Mia, Young ones both, are in it by name; the group too.
    let r = group(
        &x,
        "u_amy",
        json!([{ "kind": "person", "id": "u_ted" }, { "kind": "person", "id": "u_mia" }]),
        Some("Trip"),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let cv = r.json["id"].as_str().unwrap().to_owned();
    let p = format!("/chat/conversations/{cv}");
    let r = ask(
        &x,
        "u_amy",
        "POST",
        &format!("{p}/members"),
        Some(json!({ "members": [{ "kind": "group", "id": "g_young_ones" }] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let before = r.json["seq"].as_i64().unwrap();
    let said = events(&lines(x.core(), &cv).await);
    // Taken out: nobody leaves, so no line, and the header takes a number.
    let r = ask(
        &x,
        "u_amy",
        "DELETE",
        &format!("{p}/members?member=g_young_ones"),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["seq"], json!(before + 1), "{}", r.json);
    assert!(
        r.json["members"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["id"] != json!("g_young_ones")),
        "{}",
        r.json
    );
    assert_eq!(ids(&r.json["people"]), ["u_amy", "u_mia", "u_ted"]);
    assert_eq!(events(&lines(x.core(), &cv).await), said, "no line");
}
