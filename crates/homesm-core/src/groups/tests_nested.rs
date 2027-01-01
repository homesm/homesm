//! Groups inside groups (A45): a person in an inner group has what every
//! group around it gives, by the rules for several groups; where a group
//! may sit (never inside itself, four levels at most); moving one, undone;
//! a group removed moving its people and the groups inside it up a level
//! with what it gave; Hosts keeping someone in it; through the API as the
//! program serves it.

use axum::http::StatusCode;
use serde_json::{Value as Json, json};

use super::*;
use crate::api::tests::{As, call, home, person, session};

fn group(id: &str, parent: Option<&str>, rights: Rights, role: Role) -> Group {
    Group {
        id: id.into(),
        home: FIRST_HOME.into(),
        preset: None,
        name: Some(id.into()),
        rights,
        role,
        made: 0,
        parent: parent.map(Into::into),
    }
}

fn tree() -> Groups {
    let mut g = Groups::default();
    for x in [
        group(
            "g_household",
            None,
            Rights {
                home: Right::See,
                ..Default::default()
            },
            Role::Resident,
        ),
        group(
            "g_young",
            Some("g_household"),
            Rights {
                home: Right::Control,
                ..Default::default()
            },
            Role::Visitor,
        ),
        group(
            "g_teens",
            Some("g_young"),
            Rights {
                devices: [("d_garage".to_owned(), Right::Control)].into(),
                protected_kinds: true,
                home_network_only: true,
                ..Default::default()
            },
            Role::Visitor,
        ),
        group(
            "g_drivers",
            Some("g_teens"),
            Rights {
                devices: [("d_charger".to_owned(), Right::Control)].into(),
                ..Default::default()
            },
            Role::Visitor,
        ),
        group(
            "g_guests",
            None,
            Rights {
                home_network_only: true,
                ..Default::default()
            },
            Role::Visitor,
        ),
    ] {
        g.by_id.insert(x.id.clone(), x);
    }
    g.set(FIRST_HOME, "u_tom", &["g_drivers".to_owned()]);
    g.set(
        FIRST_HOME,
        "u_lea",
        &["g_teens".to_owned(), "g_guests".to_owned()],
    );
    g
}

#[test]
fn an_inner_group_has_what_the_groups_around_it_give() {
    let g = tree();
    assert_eq!(
        g.above("g_drivers")
            .iter()
            .map(|x| x.id.as_str())
            .collect::<Vec<_>>(),
        ["g_teens", "g_young", "g_household"],
        "the nearest first"
    );
    assert_eq!((g.level("g_household"), g.level("g_drivers")), (1, 4));
    assert_eq!(
        (g.height("g_household"), g.height("g_teens"), g.height("g_guests")),
        (4, 2, 1)
    );
    assert_eq!(g.inside("g_young").len(), 2);
    assert_eq!(g.children("g_household").len(), 1);
    let mut everyone = g.everyone_in("g_household");
    everyone.sort();
    assert_eq!(everyone, ["u_lea", "u_tom"], "directly or through a group inside");
    assert!(g.everyone_in("g_drivers") == ["u_tom"]);

    // Tom is in Learner drivers, and so in every group around it.
    let tom = of_person(&g, FIRST_HOME, "u_tom").unwrap();
    assert_eq!(tom.home, Right::Control, "from Young ones");
    assert_eq!(
        tom.devices.get("d_garage"),
        Some(&Right::Control),
        "from Teenagers"
    );
    assert_eq!(
        tom.devices.get("d_charger"),
        Some(&Right::Control),
        "his own group's"
    );
    assert!(tom.protected_kinds);
    assert!(
        !tom.home_network_only,
        "the home network only when every group asks for it, as for several groups"
    );
    assert_eq!(
        role_of(&g, &["g_drivers".to_owned()]),
        Some(Role::Resident),
        "Household says so"
    );
    // Lea is in Teenagers and Guests: the rules for several groups again.
    let lea = of_person(&g, FIRST_HOME, "u_lea").unwrap();
    assert_eq!(lea.home, Right::Control);
    assert!(
        !lea.devices.contains_key("d_charger"),
        "nothing from a group inside hers"
    );
    assert_eq!(
        g.all_of(FIRST_HOME, "u_lea").len(),
        4,
        "Household, Young ones, Teenagers and Guests"
    );

    // A loop in what is stored never runs for ever.
    let mut bad = g.clone();
    if let Some(x) = bad.by_id.get_mut("g_household") {
        x.parent = Some("g_drivers".into());
    }
    assert!(bad.above("g_drivers").len() < MAX_LEVELS);
    assert!(of_person(&bad, FIRST_HOME, "u_tom").is_some());
}

#[test]
fn where_a_group_may_sit() {
    let g = tree();
    let field = |r: Result<(), ApiError>| r.err().map(|e| (e.status, e.field));
    let invalid = Some((StatusCode::UNPROCESSABLE_ENTITY, Some("/parent".to_owned())));
    assert_eq!(
        field(check_parent(&g, FIRST_HOME, Some("g_young"), "g_teens")),
        invalid,
        "inside one inside it"
    );
    assert_eq!(
        field(check_parent(&g, FIRST_HOME, Some("g_young"), "g_young")),
        invalid,
        "inside itself"
    );
    assert_eq!(
        field(check_parent(&g, FIRST_HOME, None, "g_drivers")),
        invalid,
        "a fifth level"
    );
    assert_eq!(field(check_parent(&g, FIRST_HOME, None, "g_nowhere")), invalid);
    assert_eq!(
        field(check_parent(&g, "p_flat", None, "g_teens")),
        invalid,
        "another home's"
    );
    assert_eq!(
        field(check_parent(&g, FIRST_HOME, Some("g_household"), "g_guests")),
        invalid,
        "Household takes four levels: under Guests it would take five"
    );
    assert!(
        check_parent(&g, FIRST_HOME, Some("g_young"), "g_guests").is_ok(),
        "Young ones takes three: four under Guests"
    );
    assert!(check_parent(&g, FIRST_HOME, None, "g_teens").is_ok());
}

async fn go(
    core: &Arc<Core>,
    who: As<'_>,
    method: &str,
    path: String,
    body: Option<Json>,
) -> crate::api::tests::Answer {
    call(core, who, None, method, &path, body, &[]).await
}

fn ids(v: &Json) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|g| g["id"].as_str().unwrap_or_default().to_owned())
        .collect()
}

#[tokio::test]
async fn groups_inside_groups_through_the_api() {
    let h = home().await;
    let core = &h.core;
    settle(core).await.unwrap();
    let amy = person(core, "amy", Rights::administrator()).await;
    let bob = person(core, "bob", Rights::default()).await;
    let sa = session(core, &amy);
    let me = As::Cookie(&sa);
    let make = |name: &str, parent: &str| json!({ "name": name, "parent": parent });

    // Made inside Guests: no right of its own, the home network only and
    // visiting, as there.
    let r = go(
        core,
        me,
        "POST",
        "/people/groups".into(),
        Some(make("Weekend guests", "g_guests")),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let weekend = r.json["id"].as_str().unwrap().to_owned();
    assert_eq!(r.json["parent"], json!("g_guests"));
    assert_eq!(r.json["rights"]["home"], json!("none"));
    assert_eq!(r.json["rights"]["home_network_only"], json!(true));
    assert_eq!(r.json["role"], json!("visitor"));
    assert_eq!(r.json["effective"]["home_network_only"], json!(true));
    let r = go(
        core,
        me,
        "POST",
        "/people/groups".into(),
        Some(make("Summer house guests", &weekend)),
    )
    .await;
    let summer = r.json["id"].as_str().unwrap().to_owned();
    let r = go(
        core,
        me,
        "POST",
        "/people/groups".into(),
        Some(make("Pool and sauna", &summer)),
    )
    .await;
    let pool = r.json["id"].as_str().unwrap().to_owned();
    let r = go(
        core,
        me,
        "POST",
        "/people/groups".into(),
        Some(make("Too deep", &pool)),
    )
    .await;
    assert_eq!(
        (r.status, r.json["error"]["field"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("/parent")),
        "a fifth level"
    );
    let r = go(
        core,
        me,
        "PATCH",
        "/people/groups/g_guests".into(),
        Some(json!({ "parent": pool })),
    )
    .await;
    assert_eq!(
        r.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "inside a group inside itself"
    );
    let r = go(
        core,
        me,
        "PATCH",
        format!("/people/groups/{summer}"),
        Some(json!({ "parent": "g_young_ones" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["parent"], json!("g_young_ones"));
    let r = go(
        core,
        me,
        "PATCH",
        format!("/people/groups/{summer}"),
        Some(json!({ "parent": weekend })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);

    // Each level adds.
    let r = go(
        core,
        me,
        "PATCH",
        format!("/people/groups/{weekend}"),
        Some(json!({ "rights": { "home": "see", "protected_kinds": false, "home_network_only": true } })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = go(core, me, "PATCH",
        format!("/people/groups/{pool}"),
        Some(json!({ "rights": { "home": "none", "devices": { "d_sauna": "control" }, "protected_kinds": false } })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["effective"]["home"], json!("see"), "from Weekend guests");
    assert_eq!(r.json["effective"]["devices"]["d_sauna"], json!("control"));
    assert!(
        r.json["effective"].get("home_network_only").is_none(),
        "Pool and sauna does not ask for it: {}",
        r.json
    );
    let r = go(
        core,
        me,
        "PATCH",
        format!("/people/{bob}"),
        Some(json!({ "groups": [pool] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(r.json["groups"], json!([pool]), "the group he is in directly");
    assert_eq!(r.json["effective"]["home"], json!("see"));
    assert_eq!(
        lock(&core.model).people[&bob].rights.home,
        Right::See,
        "what the command path reads"
    );
    assert_eq!(
        lock(&core.model)
            .presence
            .group_roles()
            .get(FIRST_HOME)
            .and_then(|m| m.get(&bob))
            .copied(),
        Some(Role::Visitor)
    );

    // Bob sees the groups he is in, directly and through Pool and sauna.
    let sb = session(core, &bob);
    let r = call(core, As::Cookie(&sb), None, "GET", "/people/groups", None, &[]).await;
    assert_eq!(
        ids(&r.json),
        ["g_guests", weekend.as_str(), summer.as_str(), pool.as_str()]
    );
    let r = call(
        core,
        As::Cookie(&sb),
        None,
        "GET",
        &format!("/people/groups/{weekend}"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.json.get("people").is_none());

    // Out to the top: he no longer has what Weekend guests gives; undone, he has.
    let r = go(
        core,
        me,
        "PATCH",
        format!("/people/groups/{pool}"),
        Some(json!({ "parent": null })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert!(r.json.get("parent").is_none());
    assert_eq!(lock(&core.model).people[&bob].rights.home, Right::None);
    let r = go(core, me, "GET", format!("/changes?subject={pool}"), None).await;
    let c = r.json["entries"][0]["id"].as_str().unwrap().to_owned();
    assert_eq!(r.json["entries"][0]["what"], json!("group.changed"));
    let r = go(core, me, "POST", format!("/changes/{c}/undo"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    assert_eq!(
        lock(&core.model).groups.by_id[&pool].parent.as_deref(),
        Some(summer.as_str())
    );
    assert_eq!(lock(&core.model).people[&bob].rights.home, Right::See);

    // Summer house guests goes: Pool and sauna moves up into Weekend guests
    // with what Summer house gave, and Carol, in it directly, too.
    let r = go(core, me, "PATCH",
        format!("/people/groups/{summer}"),
        Some(json!({ "rights": { "home": "none", "places": { "p_summer_house": "control" }, "protected_kinds": true } })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let carol = person(core, "carol", Rights::default()).await;
    let r = go(
        core,
        me,
        "PATCH",
        format!("/people/{carol}"),
        Some(json!({ "groups": [summer] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let before_bob = lock(&core.model).people[&bob].rights.clone();
    let before_carol = lock(&core.model).people[&carol].rights.clone();
    let r = go(core, me, "DELETE", format!("/people/groups/{summer}"), None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    {
        let m = lock(&core.model);
        let p = &m.groups.by_id[&pool];
        assert_eq!(p.parent.as_deref(), Some(weekend.as_str()), "a level up");
        assert_eq!(p.rights.places.get("p_summer_house"), Some(&Right::Control));
        assert!(p.rights.protected_kinds);
        assert_eq!(m.people[&bob].rights, before_bob, "Bob has exactly what he had");
        assert_eq!(
            m.groups.ids_of(FIRST_HOME, &carol),
            std::slice::from_ref(&weekend),
            "Carol is in Weekend guests"
        );
        assert_eq!(m.people[&carol].rights.home, before_carol.home);
        assert_eq!(m.people[&carol].rights.places, before_carol.places);
        assert_eq!(
            m.people[&carol].own.places.get("p_summer_house"),
            Some(&Right::Control),
            "as her own"
        );
    }
    let r = go(core, me, "GET", format!("/changes?subject={pool}"), None).await;
    assert_eq!(r.json["entries"][0]["what"], json!("group.parent_removed"));
    assert_eq!(r.json["entries"][0]["undo"], json!("not_possible"));
    // What was written comes back from home.db.
    let read = core.db.call(|dbs| load(&dbs.home)).await.unwrap();
    assert_eq!(read.by_id[&pool], lock(&core.model).groups.by_id[&pool]);

    // Hosts keeps someone: Amy may be in Hosts through Owners alone, but
    // Owners does not leave Hosts while it brings the last of them.
    let r = go(
        core,
        me,
        "POST",
        "/people/groups".into(),
        Some(make("Owners", "g_hosts")),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    assert_eq!(r.json["role"], json!("resident"), "as its people count in Hosts");
    let owners = r.json["id"].as_str().unwrap().to_owned();
    let r = go(
        core,
        me,
        "PATCH",
        format!("/people/{amy}"),
        Some(json!({ "groups": [owners] })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let r = go(
        core,
        me,
        "PATCH",
        format!("/people/{amy}"),
        Some(json!({ "rights": { "home": "none" } })),
    )
    .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "an administrator through Owners: {}",
        r.json
    );
    let r = go(
        core,
        me,
        "PATCH",
        format!("/people/groups/{owners}"),
        Some(json!({ "parent": null })),
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json);
    let r = go(core, me, "DELETE", format!("/people/groups/{owners}"), None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.json);
    assert_eq!(
        lock(&core.model).groups.ids_of(FIRST_HOME, &amy),
        ["g_hosts".to_owned()],
        "she is in Hosts directly now"
    );
}
