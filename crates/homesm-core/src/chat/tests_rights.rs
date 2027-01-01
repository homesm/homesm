//! Who may use chat, and with whom (`Rights.chat`), through the
//! API as the program serves it: the table of who may talk to whom for a
//! child, a child in one more group, a guest, a grandparent in Inner
//! circle, a lodger, a person in no group and a visitor in a group of
//! their own; the ready-made groups' defaults shown as their own; levels
//! and `with` joined (any setter imposes `with`, the lists add up, `none`
//! on a person takes nothing away, a removed group drops out, an empty
//! `with` leaves the administrators, `{}` sets nothing); and
//! `GET /chat/people`.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::http::StatusCode;
use serde_json::{Value as Json, json};

use super::rights::{self, Level};
use crate::api::tests::{As, call, person, session};
use crate::core::{Core, lock};
use crate::model::{Right, Rights};

pub(super) struct House {
    pub(super) h: crate::api::tests::Home,
    pub(super) amy_s: String,
    pub(super) football: String,
}

impl House {
    pub(super) fn core(&self) -> &Arc<Core> {
        &self.h.core
    }
    pub(super) fn me(&self) -> As<'_> {
        As::Cookie(&self.amy_s)
    }
    pub(super) async fn put(&self, method: &str, path: &str, body: Json) -> Json {
        let r = call(self.core(), self.me(), None, method, path, Some(body), &[]).await;
        assert!(r.status.is_success(), "{method} {path}: {} {}", r.status, r.json);
        r.json
    }
    fn chat(&self, id: &str) -> rights::Chat {
        rights::of(&lock(&self.core().model), "p_home", id)
    }
    fn talk(&self, a: &str, b: &str) -> bool {
        let m = lock(&self.core().model);
        let ab = rights::may_talk(&m, "p_home", a, b);
        assert_eq!(
            ab,
            rights::may_talk(&m, "p_home", b, a),
            "{a} {b}: the same both ways"
        );
        ab
    }
    async fn people(&self, who: &str) -> (StatusCode, Vec<String>) {
        let s = session(self.core(), who);
        let r = call(
            self.core(),
            As::Cookie(&s),
            Some("127.0.0.1"),
            "GET",
            "/chat/people",
            None,
            &[],
        )
        .await;
        let ids = r
            .json
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|c| c["id"].as_str().unwrap_or_default().to_owned())
                    .collect()
            })
            .unwrap_or_default();
        (r.status, ids)
    }
    pub(super) async fn set_group_chat(&self, group: &str, chat: Json) {
        let r = call(
            self.core(),
            self.me(),
            None,
            "GET",
            &format!("/people/groups/{group}"),
            None,
            &[],
        )
        .await;
        let mut rights = r.json["rights"].clone();
        if chat.is_null() {
            rights.as_object_mut().unwrap().remove("chat");
        } else {
            rights["chat"] = chat;
        }
        self.put(
            "PATCH",
            &format!("/people/groups/{group}"),
            json!({ "rights": rights }),
        )
        .await;
    }
}

/// A household: Amy runs it (Hosts); Ted and Mia are children (Young ones),
/// Mia in Football too; Gina is a guest; Gran is in Inner circle; Leo
/// lodges (Lodgers, who live here, set nothing for chat); Pat is in no
/// group; Carl is in Football alone, a group of visitors.
pub(super) async fn house() -> House {
    house_with(Vec::new()).await
}

/// [`house`], its core connecting to `service_modules` as the service
/// manager runs them (a test stands one in).
pub(super) async fn house_with(service_modules: Vec<String>) -> House {
    let h = crate::api::tests::home_with(service_modules).await;
    let core = &h.core;
    crate::groups::settle(core).await.unwrap();
    let amy = person(core, "amy", Rights::administrator()).await;
    let amy_s = session(core, &amy);
    let nothing = Rights {
        home: Right::None,
        ..Default::default()
    };
    for u in ["ted", "mia", "gina", "gran", "leo", "pat", "carl"] {
        person(core, u, nothing.clone()).await;
    }
    let house = House {
        h,
        amy_s,
        football: String::new(),
    };
    let football = house
        .put(
            "POST",
            "/people/groups",
            json!({ "name": "Football", "rights": { "home": "none" }, "role": "visitor" }),
        )
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let lodgers = house
        .put(
            "POST",
            "/people/groups",
            json!({ "name": "Lodgers", "rights": { "home": "none" }, "role": "resident" }),
        )
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    for (u, groups) in [
        ("amy", json!(["g_hosts"])),
        ("ted", json!(["g_young_ones"])),
        ("mia", json!(["g_young_ones", football])),
        ("gina", json!(["g_guests"])),
        ("gran", json!(["g_inner_circle"])),
        ("leo", json!([lodgers])),
        ("carl", json!([football])),
    ] {
        house
            .put("PATCH", &format!("/people/u_{u}"), json!({ "groups": groups }))
            .await;
    }
    house.put("PUT", "/chat", json!({ "on": true })).await;
    House { football, ..house }
}

fn set(ids: &[&str]) -> Option<BTreeSet<String>> {
    Some(ids.iter().map(|s| (*s).to_owned()).collect())
}

#[tokio::test]
async fn who_may_talk_to_whom() {
    let x = house().await;
    let young = set(&["g_hosts", "g_inner_circle", "g_young_ones"]);
    // The levels and limits each has.
    for (u, level, with) in [
        ("u_amy", Level::Full, None),
        ("u_ted", Level::Full, young.clone()),
        ("u_mia", Level::Full, young.clone()),
        ("u_gina", Level::Invited, None),
        ("u_gran", Level::Full, None),
        ("u_leo", Level::Full, None),
        ("u_pat", Level::Full, None),
        ("u_carl", Level::Invited, None),
    ] {
        let c = x.chat(u);
        assert_eq!((c.level, &c.with), (level, &with), "{u}");
        assert_eq!(c.admin, u == "u_amy");
    }
    // The table of who may be in one conversation with whom.
    let yes = [
        ("u_ted", "u_amy"),
        ("u_ted", "u_gran"),
        ("u_ted", "u_mia"),
        ("u_mia", "u_gran"),
        ("u_gina", "u_amy"),
        ("u_gina", "u_leo"),
        ("u_gina", "u_gran"),
        ("u_leo", "u_pat"),
        ("u_leo", "u_amy"),
        ("u_pat", "u_carl"),
        ("u_gran", "u_carl"),
    ];
    let no = [
        ("u_ted", "u_leo"),
        ("u_ted", "u_pat"),
        ("u_ted", "u_gina"),
        ("u_ted", "u_carl"),
        // One more group, which sets nothing, does not lift a child's limit.
        ("u_mia", "u_carl"),
        ("u_mia", "u_leo"),
    ];
    for (a, b) in yes {
        assert!(x.talk(a, b), "{a} and {b} may talk");
    }
    for (a, b) in no {
        assert!(!x.talk(a, b), "{a} and {b} may not talk");
    }
    // A group added to one child's own `with` lets that child alone talk with its people.
    let football = x.football.clone();
    x.put(
        "PATCH",
        "/people/u_mia",
        json!({ "rights": { "home": "none", "chat": { "with": [football] } } }),
    )
    .await;
    assert!(x.talk("u_mia", "u_carl"));
    assert!(!x.talk("u_ted", "u_carl"));
    assert!(!x.talk("u_mia", "u_leo"), "the lists add up; the limit stays");
    let r = call(x.core(), x.me(), None, "GET", "/people/u_mia", None, &[]).await;
    let with: BTreeSet<&str> = r.json["effective"]["chat"]["with"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Json::as_str)
        .collect();
    assert_eq!(
        with,
        BTreeSet::from(["g_hosts", "g_inner_circle", "g_young_ones", football.as_str()])
    );
}

#[tokio::test]
async fn the_asker_is_offered_whom_they_may_talk_with() {
    let x = house().await;
    // A child: the administrator, the grandparent, the other child; the
    // group they are in, whose people they may all talk with.
    let (s, ids) = x.people("u_ted").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(ids, ["u_amy", "u_gran", "u_mia", "g_young_ones"]);
    // A guest: everyone but the children; no group of theirs adds anyone.
    let (_, ids) = x.people("u_gina").await;
    assert_eq!(ids, ["u_amy", "u_carl", "u_gran", "u_leo", "u_pat"]);
    // The administrator sees every group whose people all may be with her.
    let s = session(x.core(), "u_amy");
    let r = call(x.core(), As::Cookie(&s), None, "GET", "/chat/people", None, &[]).await;
    let list = r.json.as_array().unwrap();
    let gran = list.iter().find(|c| c["id"] == "u_gran").unwrap();
    assert_eq!(gran["kind"], "person");
    assert!(gran.get("administrator").is_none());
    let groups: Vec<&str> = list
        .iter()
        .filter(|c| c["kind"] == "group")
        .filter_map(|c| c["id"].as_str())
        .collect();
    assert!(!groups.contains(&"g_hosts"), "Hosts adds nobody but her");
    assert!(groups.contains(&"g_inner_circle") && groups.contains(&"g_guests"));
    // A ready-made group nobody renamed: the name null, with its preset,
    // which the page says in the reader's language (ChatContact).
    let g = list.iter().find(|c| c["id"] == "g_young_ones").unwrap();
    assert_eq!(
        (g["kind"].as_str(), g["preset"].as_str()),
        (Some("group"), Some("young_ones"))
    );
    assert!(g["name"].is_null(), "{g}");
    assert!(list.iter().all(|c| c["id"] != "u_amy"), "not the asker");
    // Renamed, it is named so.
    x.put("PATCH", "/people/groups/g_young_ones", json!({ "name": "Kids" }))
        .await;
    let r = call(x.core(), As::Cookie(&s), None, "GET", "/chat/people", None, &[]).await;
    let g = r
        .json
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "g_young_ones")
        .unwrap();
    assert_eq!(
        (g["name"].as_str(), g["preset"].as_str()),
        (Some("Kids"), Some("young_ones"))
    );
    // Ted sees Amy marked as an administrator.
    let s = session(x.core(), "u_ted");
    let r = call(x.core(), As::Cookie(&s), None, "GET", "/chat/people", None, &[]).await;
    assert_eq!(r.json[0]["administrator"], json!(true));
    // A person without a sign-in has no chat and is not offered.
    lock(&x.core().model).people.get_mut("u_pat").unwrap().user = None;
    assert!(!x.chat("u_pat").has_chat());
    assert!(!x.people("u_gina").await.1.contains(&"u_pat".to_owned()));
}

#[tokio::test]
async fn the_ready_made_groups_show_their_defaults_as_their_own() {
    let x = house().await;
    let r = call(x.core(), x.me(), None, "GET", "/people/groups", None, &[]).await;
    let by = |p: &str| {
        r.json
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["preset"] == p)
            .unwrap()
            .clone()
    };
    assert_eq!(by("hosts")["rights"]["chat"], json!({ "level": "full" }));
    assert_eq!(by("inner_circle")["rights"]["chat"], json!({ "level": "full" }));
    assert_eq!(by("guests")["rights"]["chat"], json!({ "level": "invited" }));
    assert_eq!(
        by("young_ones")["rights"]["chat"],
        json!({ "level": "full", "with": ["g_hosts", "g_inner_circle", "g_young_ones"] })
    );
    assert_eq!(
        by("young_ones")["effective"]["chat"],
        by("young_ones")["rights"]["chat"]
    );
    let football = r
        .json
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["name"] == "Football")
        .unwrap()
        .clone();
    assert!(
        football["rights"].get("chat").is_none(),
        "a group of one's own sets nothing"
    );
    // Nothing is written for them.
    let stored: String = x
        .core()
        .db
        .call(|d| {
            d.home
                .query_row(
                    "SELECT rights FROM person_group WHERE id = 'g_young_ones'",
                    [],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    assert!(!stored.contains("chat"), "{stored}");
    // What a person may do carries chat: Ted's from Young ones.
    let r = call(x.core(), x.me(), None, "GET", "/people/u_ted", None, &[]).await;
    assert_eq!(r.json["effective"]["chat"]["level"], "full");
    let s = session(x.core(), "u_ted");
    let r = call(x.core(), As::Cookie(&s), None, "GET", "/session", None, &[]).await;
    assert_eq!(r.json["rights"]["chat"]["level"], "full");
    assert_eq!(r.json["chat"], json!(true));
    // A `with` naming a group the home does not have is refused.
    let r = call(
        x.core(),
        x.me(),
        None,
        "PATCH",
        "/people/groups/g_guests",
        Some(json!({ "rights": { "home": "none", "chat": { "with": ["g_nope"] } } })),
        &[],
    )
    .await;
    assert_eq!(
        (r.status, r.json["error"]["field"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("/rights/chat/with/0"))
    );
    let r = call(
        x.core(),
        x.me(),
        None,
        "PATCH",
        "/people/u_ted",
        Some(json!({ "rights": { "home": "none", "chat": { "level": "most" } } })),
        &[],
    )
    .await;
    assert!(r.status.is_client_error());
}

#[tokio::test]
async fn levels_and_limits_join_as_the_contract_says() {
    let x = house().await;
    // `none` on a person takes nothing away that a group gives.
    x.put(
        "PATCH",
        "/people/u_ted",
        json!({ "rights": { "home": "none", "chat": { "level": "none" } } }),
    )
    .await;
    assert_eq!(x.chat("u_ted").level, Level::Full);
    // A group set to `none` takes chat from its people who have no other.
    x.set_group_chat("g_young_ones", json!({ "level": "none" })).await;
    assert_eq!(x.chat("u_ted").level, Level::None);
    assert_eq!(x.people("u_ted").await.0, StatusCode::FORBIDDEN);
    let s = session(x.core(), "u_ted");
    let r = call(x.core(), As::Cookie(&s), None, "GET", "/session", None, &[]).await;
    assert!(r.json.get("chat").is_none(), "{}", r.json);
    x.put("PATCH", "/people/u_ted", json!({ "rights": { "home": "none" } }))
        .await;
    // An empty `with` leaves only the home's administrators.
    x.set_group_chat("g_young_ones", json!({ "level": "full", "with": [] }))
        .await;
    assert!(x.talk("u_ted", "u_amy"));
    assert!(!x.talk("u_ted", "u_gran"));
    assert!(!x.talk("u_ted", "u_mia"));
    // `{}` on a ready-made group sets nothing: Ted lives here, so `full`, and no limit.
    x.set_group_chat("g_young_ones", json!({})).await;
    assert_eq!((x.chat("u_ted").level, x.chat("u_ted").with), (Level::Full, None));
    assert!(x.talk("u_ted", "u_leo"));
    // Left out again: the default comes back.
    x.set_group_chat("g_young_ones", Json::Null).await;
    assert!(!x.talk("u_ted", "u_leo"));
    // Any setter imposes `with`: Football's list limits Carl, who has no other.
    let football = x.football.clone();
    x.set_group_chat(&football, json!({ "with": ["g_hosts"] })).await;
    assert_eq!(x.chat("u_carl").with, set(&["g_hosts"]));
    assert!(!x.talk("u_carl", "u_pat"));
    assert!(x.talk("u_carl", "u_amy"));
    // Mia, in Young ones and Football: the lists added together.
    assert_eq!(
        x.chat("u_mia").with,
        set(&["g_hosts", "g_inner_circle", "g_young_ones"])
    );
    // A removed group drops out of every `with`.
    x.set_group_chat(&football, Json::Null).await;
    x.set_group_chat(
        "g_young_ones",
        json!({ "level": "full", "with": ["g_hosts", football] }),
    )
    .await;
    assert!(x.talk("u_ted", "u_carl"));
    let r = call(
        x.core(),
        x.me(),
        None,
        "DELETE",
        &format!("/people/groups/{football}"),
        None,
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{} {}", r.status, r.json);
    assert_eq!(x.chat("u_ted").with, set(&["g_hosts"]));
    let r = call(
        x.core(),
        x.me(),
        None,
        "GET",
        "/people/groups/g_young_ones",
        None,
        &[],
    )
    .await;
    assert_eq!(r.json["rights"]["chat"]["with"], json!(["g_hosts"]), "{}", r.json);
    let r = call(x.core(), x.me(), None, "GET", "/people/u_ted", None, &[]).await;
    assert_eq!(r.json["effective"]["chat"]["with"], json!(["g_hosts"]));
}

#[tokio::test]
async fn every_administrator_is_offered_whatever_their_own_with_says() {
    let x = house().await;
    // Amy, the administrator, limits herself to Hosts.
    x.put(
        "PATCH",
        "/people/u_amy",
        json!({ "rights": { "home": "administer", "protected_kinds": true, "chat": { "with": ["g_hosts"] } } }),
    )
    .await;
    assert!(!x.talk("u_amy", "u_gran"), "her own list holds in a conversation");
    // Gran may still start a direct conversation with her: she is offered.
    let (s, ids) = x.people("u_gran").await;
    assert_eq!(s, StatusCode::OK);
    assert!(ids.contains(&"u_amy".to_owned()), "{ids:?}");
}

#[tokio::test]
async fn a_with_names_each_group_of_the_home_once() {
    let x = house().await;
    let r = call(
        x.core(),
        x.me(),
        None,
        "PATCH",
        "/people/u_ted",
        Some(json!({ "rights": { "home": "none", "chat": { "with": ["g_hosts", "g_hosts"] } } })),
        &[],
    )
    .await;
    assert_eq!(
        (r.status, r.json["error"]["field"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("/rights/chat/with/1"))
    );
}

#[tokio::test]
async fn a_ready_made_group_nobody_renamed_is_named_by_its_preset_in_the_readers_language() {
    let x = house().await;
    let key = |n: u8| format!("{:032x}", u128::from(n) + 0xabc0);
    let ask = |who: &str, method: &'static str, path: String, body: Option<Json>| {
        let s = session(x.core(), who);
        let core = x.core().clone();
        async move { call(&core, As::Cookie(&s), Some("127.0.0.1"), method, &path, body, &[]).await }
    };
    let r = x
        .put(
            "POST",
            "/chat/conversations",
            json!({ "kind": "group", "client_id": key(1), "name": "Corner",
                "members": [{ "kind": "group", "id": "g_young_ones" }] }),
        )
        .await;
    let cv = r["id"].as_str().unwrap().to_owned();
    let member = |h: &Json| {
        h["members"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == json!("g_young_ones"))
            .cloned()
            .unwrap_or_else(|| panic!("{h}"))
    };
    // Its members name it null, with its preset (ChatMember, as ChatContact).
    let g = member(&r);
    assert_eq!(
        (g["kind"].as_str(), g["preset"].as_str()),
        (Some("group"), Some("young_ones"))
    );
    assert!(g["name"].is_null(), "{g}");
    // A mention of it says the preset's name in each reader's language:
    // the core's own words, as `@Home` is.
    lock(&x.core().model)
        .people
        .get_mut("u_ted")
        .unwrap()
        .region
        .language = Some("de".into());
    let r = ask(
        "u_amy",
        "POST",
        format!("/chat/conversations/{cv}/messages"),
        Some(json!({ "client_id": key(2),
            "parts": [{ "kind": "group", "group": "g_young_ones" }, { "kind": "text", "text": " dinner" }] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(r.json["message"]["parts"][0]["alt"], json!("@Young ones"));
    let m = r.json["message"]["id"].as_str().unwrap().to_owned();
    let one = format!("/chat/conversations/{cv}/messages/{m}");
    let r = ask("u_ted", "GET", one.clone(), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["message"]["parts"][0]["alt"], json!("@Kinder"));
    // Renamed, it is named so everywhere, in every language.
    x.put("PATCH", "/people/groups/g_young_ones", json!({ "name": "Kids" }))
        .await;
    let r = ask("u_ted", "GET", format!("/chat/conversations/{cv}"), None).await;
    let g = member(&r.json);
    assert_eq!(
        (g["name"].as_str(), g["preset"].as_str()),
        (Some("Kids"), Some("young_ones"))
    );
    let r = ask("u_ted", "GET", one, None).await;
    assert_eq!(r.json["message"]["parts"][0]["alt"], json!("@Kids"));
}

/// A person's picture's version is given in chat only where `GET
/// /people/{id}/picture` serves that picture to the reader
/// (docs/contracts/api.md, "Chat kept in HomeSM"): in the people one may
/// talk with, in a conversation's people, in the overview's faces and in
/// the writers of what a search found. Gina, a guest, may talk with Amy, an
/// administrator, but learns nothing of her presence and no calendar names
/// Amy to her: before they share a conversation the picture route refuses
/// her, and chat gives her no version of Amy's picture; from their first one
/// on both do. Someone who lives here is served it without one too.
#[tokio::test]
async fn a_pictures_version_is_given_in_chat_only_where_its_route_serves_it() {
    let x = house().await;
    let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    png.extend([0u8; 64]);
    let r = crate::api::tests::call_raw(
        x.core(),
        x.me(),
        None,
        "PUT",
        "/people/u_amy/picture",
        Some(("image/png", png)),
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{} {}", r.status, r.json);
    let ask = |who: &str, method: &'static str, path: String, body: Option<Json>| {
        let s = session(x.core(), who);
        let core = x.core().clone();
        async move { call(&core, As::Cookie(&s), Some("127.0.0.1"), method, &path, body, &[]).await }
    };
    let mut served_to = Vec::new();
    for (n, who) in ["u_gina", "u_ted", "u_leo", "u_pat"].into_iter().enumerate() {
        let served = ask(who, "GET", "/people/u_amy/picture".into(), None).await.status == StatusCode::OK;
        served_to.push(served);
        let has_picture = |v: &Json| v.get("picture").is_some_and(Json::is_string);
        // The people one may talk with: Amy, an administrator, is among them.
        let r = ask(who, "GET", "/chat/people".into(), None).await;
        assert_eq!(r.status, StatusCode::OK, "{who}: {}", r.json);
        let amy = r
            .json
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == "u_amy")
            .cloned();
        let amy = amy.unwrap_or_else(|| panic!("{who} may talk with Amy: {}", r.json));
        assert_eq!(has_picture(&amy), served, "{who}'s contacts: {amy}");
        // Their direct conversation: its people, and its faces in the overview.
        let r = ask(
            who,
            "POST",
            "/chat/conversations".into(),
            Some(
                json!({ "kind": "direct", "client_id": format!("{:032x}", 0xa000 + n),
                "members": [{ "kind": "person", "id": "u_amy" }] }),
            ),
        )
        .await;
        assert!(r.status.is_success(), "{who}: {} {}", r.status, r.json);
        let cv = r.json["id"].as_str().unwrap().to_owned();
        // Now they share one: the route serves it, and chat gives it, among
        // the contacts too.
        let served = ask(who, "GET", "/people/u_amy/picture".into(), None).await.status == StatusCode::OK;
        assert!(served, "{who} talks with Amy");
        let r = ask(who, "GET", "/chat/people".into(), None).await;
        let c = r
            .json
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == "u_amy")
            .cloned();
        assert!(c.as_ref().is_some_and(has_picture), "{who}'s contacts: {c:?}");
        let r = ask(who, "GET", format!("/chat/conversations/{cv}"), None).await;
        assert_eq!(r.status, StatusCode::OK, "{who}: {}", r.json);
        let amy = r.json["people"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == "u_amy")
            .cloned()
            .unwrap();
        assert_eq!(has_picture(&amy), served, "{who}'s conversation: {amy}");
        let r = ask(who, "GET", "/chat/conversations".into(), None).await;
        let summary = r
            .json
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == json!(cv))
            .cloned()
            .unwrap();
        let face = summary["faces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == "u_amy")
            .cloned()
            .unwrap();
        assert_eq!(has_picture(&face), served, "{who}'s overview: {face}");
        // Search's writers: Amy's message found there.
        let r = call(
            x.core(),
            x.me(),
            Some("127.0.0.1"),
            "POST",
            &format!("/chat/conversations/{cv}/messages"),
            Some(json!({ "client_id": format!("{:032x}", 0xb000 + n),
                "parts": [{ "kind": "text", "text": "pianoforte" }] })),
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::CREATED, "{who}: {}", r.json);
        let r = ask(who, "GET", "/chat/search?q=pianoforte".into(), None).await;
        assert_eq!(r.status, StatusCode::OK, "{who}: {}", r.json);
        let writer = r.json["people"]
            .as_array()
            .and_then(|a| a.iter().find(|p| p["id"] == "u_amy").cloned())
            .unwrap_or_else(|| panic!("{who}'s search names Amy: {}", r.json));
        assert_eq!(has_picture(&writer), served, "{who}'s search: {writer}");
        // Amy is served her own, and chat gives it her.
        let r = call(
            x.core(),
            x.me(),
            Some("127.0.0.1"),
            "GET",
            &format!("/chat/conversations/{cv}"),
            None,
            &[],
        )
        .await;
        let own = r.json["people"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == "u_amy")
            .cloned()
            .unwrap();
        assert!(has_picture(&own), "{own}");
    }
    assert!(
        !served_to[0],
        "a guest is not served Amy's picture before they talk"
    );
    assert!(
        served_to.iter().any(|s| *s),
        "someone who lives here is: {served_to:?}"
    );
}

/// The people of one conversation see each other's picture, by its route
/// and in chat alike, and only while they share one (docs/contracts/api.md,
/// "A person's picture"): Gina, a guest, that of Leo, whom she talks with;
/// not Pat's, whom she does not; not Leo's once she left; not by Family
/// alone; not as a wall panel's own person. It lists nobody in `GET
/// /people`. In a direct conversation the other person's shows while they
/// are out of it, as their name does, and not to them.
#[tokio::test]
async fn people_who_share_a_conversation_see_each_others_picture_while_they_do() {
    let x = house().await;
    for u in ["u_leo", "u_pat", "u_ted", "u_gran"] {
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        png.extend([0u8; 64]);
        let path = format!("/people/{u}/picture");
        let body = Some(("image/png", png));
        let r = crate::api::tests::call_raw(x.core(), x.me(), None, "PUT", &path, body, &[]).await;
        assert!(r.status.is_success(), "{} {}", r.status, r.json);
    }
    let ask = |who: &str, method: &'static str, path: String, body: Option<Json>| {
        let s = session(x.core(), who);
        let core = x.core().clone();
        async move { call(&core, As::Cookie(&s), Some("127.0.0.1"), method, &path, body, &[]).await }
    };
    let served = |who: &'static str, of: &'static str| {
        let r = ask(who, "GET", format!("/people/{of}/picture"), None);
        async move {
            match r.await.status {
                StatusCode::OK => true,
                StatusCode::NOT_FOUND => false,
                s => panic!("{who} asks for {of}'s: {s}"),
            }
        }
    };
    // Whether each conversation of `who` shows `of` with a picture: in its
    // people and in the overview's faces, which are alike.
    let shown = |who: &'static str, of: &'static str, cv: String| {
        let page = ask(who, "GET", format!("/chat/conversations/{cv}"), None);
        let all = ask(who, "GET", "/chat/conversations".into(), None);
        async move {
            let has = |v: &Json| -> Option<bool> {
                let p = v.as_array()?.iter().find(|p| p["id"] == json!(of))?;
                Some(p.get("picture").is_some())
            };
            let a = has(&page.await.json["people"]);
            let all = all.await.json;
            let s = all.as_array().unwrap().iter().find(|c| c["id"] == json!(cv));
            assert_eq!(s.and_then(|s| has(&s["faces"])), a, "{who} {of}: {all}");
            a
        }
    };
    // Family gives nobody a picture. The children are taken out of it, so
    // that Leo and Pat, whom they may not write with, are in it, and Gina is
    // added.
    let r = ask("u_amy", "GET", "/chat/conversations".into(), None).await;
    let family = r.json[0]["id"].as_str().unwrap().to_owned();
    assert_eq!(r.json[0]["kind"], json!("home"), "{}", r.json);
    for child in ["u_ted", "u_mia"] {
        let path = format!("/chat/conversations/{family}/members?member={child}");
        let r = ask("u_amy", "DELETE", path, None).await;
        assert!(r.status.is_success(), "{} {}", r.status, r.json);
    }
    let r = ask(
        "u_amy",
        "POST",
        format!("/chat/conversations/{family}/members"),
        Some(json!({ "members": [{ "kind": "person", "id": "u_gina" }] })),
    )
    .await;
    assert!(r.status.is_success(), "{} {}", r.status, r.json);
    for of in ["u_leo", "u_pat"] {
        assert!(!served("u_gina", of).await, "{of}'s by Family");
        assert_eq!(shown("u_gina", of, family.clone()).await, Some(false), "{of}");
    }
    // A conversation with Leo: his picture, hers alone, and no more of him.
    let listed = |r: &Json| r.as_array().unwrap().iter().any(|p| p["id"] == "u_leo");
    let r = ask("u_gina", "GET", "/people".into(), None).await;
    assert!(!listed(&r.json), "{}", r.json);
    let cv = super::tests_live::group(&x, "Trip", &["u_gina", "u_leo"]).await;
    assert!(served("u_gina", "u_leo").await);
    assert_eq!(shown("u_gina", "u_leo", cv.clone()).await, Some(true));
    assert!(!served("u_gina", "u_pat").await, "Pat is not in it");
    assert_eq!(shown("u_gina", "u_pat", family.clone()).await, Some(false));
    assert_eq!(
        shown("u_gina", "u_leo", family.clone()).await,
        Some(false),
        "Family gives none"
    );
    let r = ask("u_gina", "GET", "/people".into(), None).await;
    assert!(!listed(&r.json), "the picture alone: {}", r.json);
    // A token of hers is no session: chat gives it nothing.
    let t = crate::api::tests::token(
        x.core(),
        "u_gina",
        "tool",
        Rights {
            home: Right::None,
            ..Default::default()
        },
    );
    let path = "/people/u_leo/picture";
    let r = call(
        x.core(),
        As::Bearer(&t),
        Some("127.0.0.1"),
        "GET",
        path,
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.json);
    // A wall panel's own person: as without chat, and again once she is not.
    let panel = x
        .put("POST", "/panels", json!({ "name": "Hall", "person": "u_gina" }))
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(!served("u_gina", "u_leo").await, "a wall panel's own person");
    assert_eq!(shown("u_gina", "u_leo", cv.clone()).await, Some(false));
    x.put("PATCH", &format!("/panels/{panel}"), json!({ "person": null }))
        .await;
    assert!(served("u_gina", "u_leo").await);
    // She leaves: no longer, by that address and among her contacts.
    let r = ask("u_gina", "POST", format!("/chat/conversations/{cv}/leave"), None).await;
    assert!(r.status.is_success(), "{} {}", r.status, r.json);
    assert!(!served("u_gina", "u_leo").await, "after leaving");
    let r = ask("u_gina", "GET", "/chat/people".into(), None).await;
    let leo = r.json.as_array().unwrap().iter().find(|c| c["id"] == "u_leo");
    assert!(leo.is_some_and(|c| c.get("picture").is_none()), "{}", r.json);
    // Taken out by the one who runs it: the same.
    let cv = super::tests_live::group(&x, "Garden", &["u_gina", "u_leo"]).await;
    assert!(served("u_gina", "u_leo").await);
    let path = format!("/chat/conversations/{cv}/members?member=u_leo");
    let r = ask("u_amy", "DELETE", path, None).await;
    assert!(r.status.is_success(), "{} {}", r.status, r.json);
    assert!(!served("u_gina", "u_leo").await, "Leo is out of it");
    // Two of whom one has chat no more: the other still reads by the name,
    // and with the picture; the one who is out has what they had before.
    let before = served("u_ted", "u_gran").await;
    let r = ask(
        "u_ted",
        "POST",
        "/chat/conversations".into(),
        Some(json!({ "kind": "direct", "client_id": format!("{:032x}", 0xc000),
            "members": [{ "kind": "person", "id": "u_gran" }] })),
    )
    .await;
    assert!(r.status.is_success(), "{} {}", r.status, r.json);
    let cv = r.json["id"].as_str().unwrap().to_owned();
    assert!(served("u_gran", "u_ted").await && served("u_ted", "u_gran").await);
    x.set_group_chat("g_young_ones", json!({ "level": "none" })).await;
    assert!(served("u_gran", "u_ted").await, "as his name is shown");
    assert_eq!(shown("u_gran", "u_ted", cv).await, Some(true));
    assert_eq!(served("u_ted", "u_gran").await, before, "who is out of it");
}

/// The overview's faces of a conversation of 100 people, each with a
/// picture: the first four by name but the reader, as its page shows its
/// people, each with their picture's version, as the people of one
/// conversation see each other's (to Gina, a guest, too), and in Family only
/// where the reader is served it without that, worked out with at most
/// [`FACES`](super::header::FACES) picture checks, not one for each of its
/// people. It also says how long one summary takes, in this build.
#[tokio::test]
async fn a_summarys_faces_check_the_pictures_of_the_faces_it_keeps_only() {
    use super::header::{self, FACES, Read, VERSIONS};
    use super::store::{self, Conv, Loaded, Member};
    const PEOPLE: usize = 100;
    let x = house().await;
    let mut m = lock(&x.core().model);
    let mut ids: Vec<String> = ["u_amy", "u_ted", "u_gina", "u_leo", "u_pat"]
        .map(str::to_owned)
        .to_vec();
    let pat = m.people["u_pat"].clone();
    for n in 0..PEOPLE - ids.len() {
        let id = format!("u_z{n:03}");
        let mut p = pat.clone();
        p.id = id.clone();
        p.name = format!("Zoe {n:03}");
        m.people.insert(id.clone(), p);
        ids.push(id);
    }
    for (n, id) in ids.iter().enumerate() {
        m.pictures.insert(id.clone(), 0x1000 + i64::try_from(n).unwrap());
    }
    let member = |id: &String| Member {
        kind: store::PERSON.into(),
        id: id.clone(),
        role: "member".into(),
        since: 0,
        own: true,
        through: None,
        start: None,
        read: None,
        alerts: None,
        muted: None,
        left: None,
        left_how: None,
        left_note: None,
    };
    let mut read = Read {
        loaded: Loaded {
            conv: Conv {
                id: "cv_hundred".into(),
                kind: store::GROUP_KIND.into(),
                scope: "p_home".into(),
                name: Some("Hundred".into()),
                home_hears: "mentions".into(),
                pass_on: false,
                made_by: Some("u_amy".into()),
                made_key: None,
                made: 0,
                pair: None,
                expired_before: 0,
            },
            members: ids.iter().map(member).collect(),
            gone: Default::default(),
        },
        seq: 1,
        epoch: "e_hundred".into(),
        newest: None,
        pins: Vec::new(),
        marks: Vec::new(),
    };
    let r = super::roster::get(&mut m, "p_home");
    let now = homesm_base::time::now_ms();
    for (kind, reader, amy_served) in [
        (store::GROUP_KIND, "u_gina", true),
        (store::GROUP_KIND, "u_ted", true),
        (store::FAMILY, "u_gina", false),
        (store::FAMILY, "u_ted", true),
    ] {
        read.loaded.conv.kind = kind.into();
        // As its page shows its people, but the reader, without whether
        // they run it or are in it through a group.
        let page = header::header(&m, "p_home", &r, reader, &read, now);
        let want: Vec<Json> = page["people"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["id"] != json!(reader))
            .take(FACES)
            .map(|p| {
                let mut p = p.clone();
                let o = p.as_object_mut().unwrap();
                o.remove("through");
                o.remove("admin");
                p
            })
            .collect();
        VERSIONS.with(|n| n.set(0));
        let s = header::summary(&m, &r, "p_home", reader, &read, true, now, None);
        let checks = VERSIONS.with(std::cell::Cell::get);
        assert_eq!(s["faces"], json!(want), "{reader}");
        let amy = want.iter().find(|p| p["id"] == "u_amy").unwrap();
        assert_eq!(amy.get("picture").is_some(), amy_served, "{reader}: {amy}");
        // How long one summary takes.
        const TIMES: u32 = 200;
        let t = std::time::Instant::now();
        for _ in 0..TIMES {
            std::hint::black_box(header::summary(&m, &r, "p_home", reader, &read, true, now, None));
        }
        println!(
            "summary of {PEOPLE} people for {reader}: {:?} each ({TIMES} times), {checks} picture checks",
            t.elapsed() / TIMES
        );
        assert!(
            checks <= FACES,
            "{reader}: {checks} picture checks for one summary"
        );
    }
}
