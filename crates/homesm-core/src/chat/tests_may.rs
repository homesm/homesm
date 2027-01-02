//! The one function that decides every chat action, and its
//! table: a child; a child in one more group; a guest, at home and away; a
//! visitor; out of hours; a removed person; a tool's token and a link to
//! another home; a building's operator; a vacant flat. Each row is run
//! against the routes of conversations; the function itself against every
//! act.

use axum::http::StatusCode;
use homesm_base::time::now_ms;
use serde_json::{Value as Json, json};

use super::may::{self, Act, Asker, View};
use super::rights::{Chat, Level};
use super::tests_rights::{House, house};
use crate::api::tests::{As, PASSWORD, call, home, person, session, token};
use crate::model::{Right, Rights};

const HERE: Option<&str> = Some("127.0.0.1");
const AWAY: Option<&str> = Some("203.0.113.9");

fn key() -> String {
    homesm_base::ids::random(32)
        .chars()
        .map(|c| if c.is_ascii_hexdigit() { c } else { 'a' })
        .collect()
}

/// Family, a group Amy runs with Ted, Mia and Gran, and the direct
/// conversation of Ted and Gran.
async fn conversations(x: &House) -> (String, String, String) {
    let r = call(x.core(), x.me(), HERE, "GET", "/chat/conversations", None, &[]).await;
    let fam = r.json[0]["id"].as_str().unwrap().to_owned();
    let r = x
        .put(
            "POST",
            "/chat/conversations",
            json!({ "kind": "group", "client_id": key(), "name": "Trip",
                    "members": [{ "kind": "person", "id": "u_ted" }, { "kind": "person", "id": "u_mia" }, { "kind": "person", "id": "u_gran" }] }),
        )
        .await;
    let g = r["id"].as_str().unwrap().to_owned();
    let s = session(x.core(), "u_ted");
    let r = call(
        x.core(),
        As::Cookie(&s),
        HERE,
        "POST",
        "/chat/conversations",
        Some(json!({ "kind": "direct", "client_id": key(), "members": [{ "kind": "person", "id": "u_gran" }] })),
        &[],
    )
    .await;
    (fam, g, r.json["id"].as_str().unwrap().to_owned())
}

/// The answers of the routes of conversations to one asker, each as its
/// status, and its code when refused.
async fn probe(x: &House, who: As<'_>, from: Option<&str>, fam: &str, g: &str) -> Vec<String> {
    let probes: Vec<(&str, String, Option<Json>)> = vec![
        ("GET", "/chat/conversations".into(), None),
        (
            "POST",
            "/chat/conversations".into(),
            Some(
                json!({ "kind": "group", "client_id": key(), "members": [{ "kind": "person", "id": "u_amy" }] }),
            ),
        ),
        (
            "POST",
            "/chat/conversations".into(),
            Some(
                json!({ "kind": "direct", "client_id": key(), "members": [{ "kind": "person", "id": "u_amy" }] }),
            ),
        ),
        ("GET", format!("/chat/conversations/{fam}"), None),
        ("GET", format!("/chat/conversations/{g}"), None),
        (
            "PATCH",
            format!("/chat/conversations/{fam}"),
            Some(json!({ "name": "Ours" })),
        ),
        (
            "PATCH",
            format!("/chat/conversations/{g}/mine"),
            Some(json!({ "alerts": "mentions" })),
        ),
    ];
    let mut out = Vec::new();
    for (m, p, b) in probes {
        let r = call(x.core(), who, from, m, &p, b, &[]).await;
        out.push(if r.status.is_success() {
            r.status.as_u16().to_string()
        } else {
            format!("{} {}", r.status.as_u16(), r.code())
        });
    }
    out
}

fn row(s: &[&str]) -> Vec<String> {
    s.iter().map(|x| (*x).to_owned()).collect()
}

#[tokio::test]
async fn the_table_of_who_may_do_what_in_a_household() {
    let x = house().await;
    let (fam, g, _) = conversations(&x).await;
    let core = x.core();
    // Olga lives here, and her hours start tomorrow.
    let tz = crate::core::lock(&core.model).meta.tz.clone();
    let (y, m, d) = homesm_base::time::civil_from_days(tz.local_day(now_ms()) + 1);
    let tomorrow = format!("{y:04}-{m:02}-{d:02}");
    let later = Rights {
        home: Right::Control,
        valid: Some(crate::hours::Validity {
            from: Some(tomorrow),
            ..Default::default()
        }),
        ..Default::default()
    };
    person(core, "olga", later).await;
    crate::groups::apply(&mut crate::core::lock(&core.model));
    let as_ = |who: &str| session(core, who);
    let (ted, mia, gina, gran, olga) = (
        as_("u_ted"),
        as_("u_mia"),
        as_("u_gina"),
        as_("u_gran"),
        as_("u_olga"),
    );
    let table: Vec<(&str, As<'_>, Option<&str>, Vec<String>)> = vec![
        // A child: their own conversations; Family is run by its administrators.
        (
            "child",
            As::Cookie(&ted),
            HERE,
            row(&["200", "201", "201", "200", "200", "403 forbidden", "200"]),
        ),
        // A child in one more group keeps a child's rights.
        (
            "child in one more group",
            As::Cookie(&mia),
            HERE,
            row(&["200", "201", "201", "200", "200", "403 forbidden", "200"]),
        ),
        // A guest takes part where added, and starts only a direct
        // conversation with an administrator; Family is not theirs.
        (
            "guest",
            As::Cookie(&gina),
            HERE,
            row(&[
                "200",
                "403 forbidden",
                "201",
                "404 not_member",
                "404 not_member",
                "404 not_member",
                "404 not_member",
            ]),
        ),
        (
            "guest away",
            As::Cookie(&gina),
            AWAY,
            vec!["403 home_network_only".to_owned(); 7],
        ),
        // A visitor in Inner circle starts conversations, and is not in Family.
        (
            "visitor",
            As::Cookie(&gran),
            HERE,
            row(&[
                "200",
                "201",
                "201",
                "404 not_member",
                "200",
                "404 not_member",
                "200",
            ]),
        ),
        (
            "out of hours",
            As::Cookie(&olga),
            HERE,
            vec!["403 outside_hours".to_owned(); 7],
        ),
    ];
    for (what, who, from, want) in table {
        assert_eq!(probe(&x, who, from, &fam, &g).await, want, "{what}");
    }
    // A child in one more group talks with its people no more than before.
    let r = call(
        core,
        As::Cookie(&mia),
        HERE,
        "POST",
        "/chat/conversations",
        Some(json!({ "kind": "direct", "client_id": key(), "members": [{ "kind": "person", "id": "u_carl" }] })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // Tokens that are not a person's session: refused on every route.
    for kind in ["tool", "home_link"] {
        let t = token(core, "u_amy", kind, Rights::administrator());
        let got = probe(&x, As::Bearer(&t), HERE, &fam, &g).await;
        assert!(got.iter().all(|s| s == "403 forbidden"), "{kind}: {got:?}");
    }
    let t = token(core, "u_amy", crate::mcp::KIND, Rights::administrator());
    let got = probe(&x, As::Bearer(&t), HERE, &fam, &g).await;
    assert!(
        got.iter().all(|s| s.starts_with("401")),
        "an AI connection: {got:?}"
    );
    // Where no request asks (an alert, the rules), the same access check
    // judges the person now: a guest away and someone out of hours get
    // nothing; a removed person is nobody.
    let m = crate::core::lock(&core.model);
    let now = now_ms();
    let local = Some("127.0.0.1".parse().unwrap());
    let judged = |who: &str, peer| Asker::now(core, &m, "p_home", who, peer, now).map(|a| a.chat.level);
    assert_eq!(judged("u_gina", local).unwrap(), Level::Invited);
    assert_eq!(judged("u_gina", None).unwrap_err().code, "home_network_only");
    assert_eq!(judged("u_olga", local).unwrap_err().code, "outside_hours");
    assert_eq!(judged("u_ted", None).unwrap(), Level::Full);
    assert_eq!(judged("u_nobody", local).unwrap_err().code, "unauthorized");
}

#[tokio::test]
async fn a_removed_person_is_out_of_every_conversation_at_once() {
    let x = house().await;
    let (_, g, d) = conversations(&x).await;
    let core = x.core();
    let gran = session(core, "u_gran");
    let r = call(core, x.me(), HERE, "DELETE", "/people/u_gran", None, &[]).await;
    assert!(r.status.is_success(), "{} {}", r.status, r.json);
    // Their session is gone, and so are they from each conversation, with
    // its line; the direct conversation stays for the other person.
    let r = call(
        core,
        As::Cookie(&gran),
        HERE,
        "GET",
        "/chat/conversations",
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let ted = session(core, "u_ted");
    for cv in [&g, &d] {
        let r = call(
            core,
            As::Cookie(&ted),
            HERE,
            "GET",
            &format!("/chat/conversations/{cv}"),
            None,
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        // Among the people of the direct conversation they are named still,
        // gone; among the group's, not at all.
        let people: Vec<(&str, bool)> = r.json["people"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|p| Some((p["id"].as_str()?, p["gone"] == json!(true))))
            .collect();
        let gran: Vec<bool> = people
            .iter()
            .filter(|(id, _)| *id == "u_gran")
            .map(|(_, gone)| *gone)
            .collect();
        let want: &[bool] = if cv == &d { &[true] } else { &[] };
        assert_eq!(gran, want, "{cv}: {people:?}");
    }
    let lines = {
        let g = g.clone();
        core.db
            .call(move |db| {
                let f = db.chat("p_home", crate::db::ChatOpen::Existing, 0)?.unwrap();
                super::store::lines(&f.conn, &g, 1, 100)
            })
            .await
            .unwrap()
    };
    assert_eq!(
        lines.last().unwrap().1,
        json!({ "event": "left", "person": "u_gran" })
    );
}

#[tokio::test]
async fn a_buildings_operator_gets_nothing_of_a_flats_chat_and_a_vacant_flat_has_none() {
    let h = home().await;
    let core = &h.core;
    let amy = person(core, "amy", Rights::administrator()).await;
    let s = session(core, &amy);
    let me = As::Cookie(&s);
    let r = call(
        core,
        me,
        HERE,
        "PATCH",
        "/installation",
        Some(json!({ "use": "building", "kinds": { "p_home": "common" } })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let mut flats = Vec::new();
    for n in ["Flat 1", "Flat 2"] {
        let r = call(
            core,
            me,
            HERE,
            "POST",
            "/installation/homes",
            Some(json!({ "name": n, "kind": "residence" })),
            &[],
        )
        .await;
        flats.push(r.json["id"].as_str().unwrap().to_owned());
    }
    let f = |flat: &str, p: &str| format!("/homes/{flat}/api{p}");
    // Rita lives in the first flat and turns its chat on.
    let r = call(core, me, HERE, "GET", &f(&flats[0], "/people/groups"), None, &[]).await;
    let hosts = r.json[0]["id"].as_str().unwrap().to_owned();
    let r = call(
        core,
        me,
        HERE,
        "POST",
        &f(&flats[0], "/people"),
        Some(json!({ "name": "Rita", "user": "rita", "password": PASSWORD, "rights": { "home": "none" }, "groups": [hosts] })),
        &[],
    )
    .await;
    let rita = session(core, r.json["id"].as_str().unwrap());
    let r = call(
        core,
        As::Cookie(&rita),
        HERE,
        "PUT",
        &f(&flats[0], "/chat"),
        Some(json!({ "on": true })),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = call(
        core,
        As::Cookie(&rita),
        HERE,
        "GET",
        &f(&flats[0], "/chat/conversations"),
        None,
        &[],
    )
    .await;
    let fam = r.json[0]["id"].as_str().unwrap().to_owned();
    // The operator: not even that conversations exist.
    for (m, p) in [
        ("GET", "/chat/conversations".to_owned()),
        ("GET", format!("/chat/conversations/{fam}")),
    ] {
        let r = call(core, me, HERE, m, &f(&flats[0], &p), None, &[]).await;
        assert!(r.status.is_client_error(), "{m} {p}: {} {}", r.status, r.json);
        assert!(r.json.get("id").is_none() && !r.json.is_array(), "{}", r.json);
    }
    // A vacant flat and the common areas have no chat: chat_off.
    for at in [
        f(&flats[1], "/chat/conversations"),
        "/chat/conversations".to_owned(),
    ] {
        let r = call(
            core,
            me,
            HERE,
            "POST",
            &at,
            Some(
                json!({ "kind": "group", "client_id": key(), "members": [{ "kind": "person", "id": amy }] }),
            ),
            &[],
        )
        .await;
        assert_eq!((r.status, r.code()), (StatusCode::CONFLICT, "chat_off"), "{at}");
    }
}

fn asker(level: Level, on: bool) -> Asker {
    Asker {
        person: "u_a".into(),
        home: "p_home".into(),
        chat: Chat {
            level,
            with: None,
            admin: false,
        },
        on,
    }
}

fn view(kind: &str, member: bool, runs: bool, read_only: bool) -> View {
    View {
        kind: kind.into(),
        member,
        runs,
        read_only,
    }
}

fn code(r: Result<(), crate::api::ApiError>) -> &'static str {
    r.err().map_or("ok", |e| e.code)
}

#[test]
fn the_one_function_answers_every_act() {
    let full = asker(Level::Full, true);
    let invited = asker(Level::Invited, true);
    let off = asker(Level::Full, false);
    let none = asker(Level::None, true);
    let group = view("group", true, false, false);
    let runs = view("group", true, true, false);
    let out = view("group", false, false, false);
    let family = view("home", true, true, false);
    let direct = view("direct", true, false, false);
    let read_only = view("direct", true, false, true);
    let cases: Vec<(&Asker, Act<'_>, Option<&View>, &str)> = vec![
        // Chat off: only the list, for names; no chat: nothing.
        (&off, Act::List, None, "ok"),
        (&off, Act::Open, Some(&group), "chat_off"),
        (&none, Act::List, None, "forbidden"),
        (&none, Act::Open, Some(&group), "forbidden"),
        // Starting one.
        (
            &full,
            Act::Start {
                direct: false,
                with_admin: false,
                talk: true,
            },
            None,
            "ok",
        ),
        (
            &invited,
            Act::Start {
                direct: false,
                with_admin: false,
                talk: true,
            },
            None,
            "forbidden",
        ),
        (
            &invited,
            Act::Start {
                direct: true,
                with_admin: false,
                talk: true,
            },
            None,
            "forbidden",
        ),
        (
            &invited,
            Act::Start {
                direct: true,
                with_admin: true,
                talk: true,
            },
            None,
            "ok",
        ),
        // A conversation one is not in, or that is not there.
        (&full, Act::Open, None, "not_member"),
        (&full, Act::Open, Some(&out), "not_member"),
        (&full, Act::Run, Some(&out), "not_member"),
        (&full, Act::Leave, Some(&out), "not_member"),
        (&full, Act::Write, Some(&out), "not_member"),
        // A member, who runs it, and nobody running a direct one.
        (&invited, Act::Open, Some(&group), "ok"),
        (&full, Act::Write, Some(&group), "ok"),
        (&full, Act::Write, Some(&read_only), "conflict"),
        (&full, Act::Run, Some(&group), "forbidden"),
        (&full, Act::Run, Some(&runs), "ok"),
        (&full, Act::Run, Some(&family), "ok"),
        (&full, Act::Run, Some(&direct), "forbidden"),
        (
            &full,
            Act::AddGroup {
                group: "g_x",
                sees: true,
            },
            Some(&runs),
            "ok",
        ),
        (
            &full,
            Act::AddGroup {
                group: "g_x",
                sees: false,
            },
            Some(&runs),
            "invalid",
        ),
        (
            &full,
            Act::AddGroup {
                group: "g_x",
                sees: true,
            },
            Some(&group),
            "forbidden",
        ),
        // Leaving: a group only.
        (&full, Act::Leave, Some(&group), "ok"),
        (&full, Act::Leave, Some(&family), "conflict"),
        (&full, Act::Leave, Some(&direct), "conflict"),
        // Two who may not talk start no direct conversation, unless the
        // other is an administrator of the home, whom no `with` leaves out.
        (
            &full,
            Act::Start {
                direct: true,
                with_admin: false,
                talk: false,
            },
            None,
            "forbidden",
        ),
        (
            &full,
            Act::Start {
                direct: true,
                with_admin: true,
                talk: false,
            },
            None,
            "ok",
        ),
        // A direct conversation gains no third member; only who runs it
        // adds.
        (&full, Act::Add, Some(&direct), "conflict"),
        (&full, Act::Add, Some(&group), "forbidden"),
        (&full, Act::Add, Some(&runs), "ok"),
        (&full, Act::Add, Some(&out), "not_member"),
        (
            &full,
            Act::AddGroup {
                group: "g_x",
                sees: true,
            },
            Some(&direct),
            "conflict",
        ),
        // Taking out: who runs it; oneself is leaving, and nobody leaves
        // Family.
        (&full, Act::TakeOut { own: false }, Some(&runs), "ok"),
        (&full, Act::TakeOut { own: false }, Some(&group), "forbidden"),
        (&full, Act::TakeOut { own: true }, Some(&group), "ok"),
        (&full, Act::TakeOut { own: true }, Some(&family), "conflict"),
        (&full, Act::TakeOut { own: true }, Some(&direct), "conflict"),
        (&full, Act::TakeOut { own: false }, Some(&direct), "forbidden"),
    ];
    for (a, act, v, want) in cases {
        assert_eq!(
            code(may::may(a, &act, v)),
            want,
            "{act:?} {v:?} at {:?} on {}",
            a.chat.level,
            a.on
        );
    }
}
