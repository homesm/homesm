//! Working a conversation out against the home's people, without a file:
//! Family's rule of who is left out, a narrowing taking people out at once,
//! joiners never widening a conversation, the limit of 100 people, ways in
//! through groups and `residents`, those who left staying out, who runs a
//! group after its runner, and the alerts from the start.

use std::collections::{BTreeMap, BTreeSet};

use super::*;
use crate::chat::rights::{Chat, Level};
use crate::chat::roster::Someone;
use crate::chat::store::Conv;

fn chat(with: Option<&[&str]>, admin: bool) -> Chat {
    Chat {
        level: Level::Full,
        with: with.map(|w| w.iter().map(|s| (*s).to_owned()).collect()),
        admin,
    }
}

fn someone(groups: &[&str], with: Option<&[&str]>, lives_here: bool, admin: bool) -> Someone {
    Someone {
        chat: chat(with, admin),
        groups: groups.iter().map(|s| (*s).to_owned()).collect(),
        lives_here,
        since: None,
    }
}

const YOUNG: &[&str] = &["g_hosts", "g_inner_circle", "g_young_ones"];

/// Amy runs the home (Hosts); Ted is a child (Young ones); Leo lodges
/// (Lodgers, no `with`); Gran is in Inner circle and visits; Carl is in
/// Football and visits.
fn roster() -> Roster {
    let mut r = Roster {
        version: 1,
        ..Default::default()
    };
    r.people
        .insert("u_amy".into(), someone(&["g_hosts"], None, true, true));
    r.people.insert(
        "u_ted".into(),
        someone(&["g_young_ones"], Some(YOUNG), true, false),
    );
    r.people
        .insert("u_leo".into(), someone(&["g_lodgers"], None, true, false));
    r.people
        .insert("u_gran".into(), someone(&["g_inner_circle"], None, false, false));
    r.people
        .insert("u_carl".into(), someone(&["g_football"], None, false, false));
    for (g, people) in [
        ("g_hosts", vec!["u_amy"]),
        ("g_young_ones", vec!["u_ted"]),
        ("g_lodgers", vec!["u_leo"]),
        ("g_inner_circle", vec!["u_gran"]),
        ("g_football", vec!["u_carl"]),
    ] {
        r.groups
            .insert(g.into(), people.into_iter().map(str::to_owned).collect());
    }
    r
}

fn conv(kind: &str) -> Conv {
    Conv {
        id: "cv_x".into(),
        kind: kind.into(),
        scope: "home".into(),
        name: None,
        home_hears: "mentions".into(),
        pass_on: false,
        made_by: None,
        made_key: None,
        made: 0,
        pair: None,
        expired_before: 0,
    }
}

fn of_kind(kind: &str, id: &str, since: i64) -> Member {
    Member {
        kind: kind.into(),
        id: id.into(),
        role: "member".into(),
        since,
        own: true,
        through: None,
        start: None,
        read: None,
        alerts: None,
        muted: None,
        left: None,
        left_how: None,
        left_note: None,
    }
}

fn person(id: &str, since: i64, through: Option<&str>) -> Member {
    Member {
        own: through.is_none(),
        through: through.map(str::to_owned),
        start: Some(0),
        ..of_kind(store::PERSON, id, since)
    }
}

fn family(people: Vec<Member>) -> Loaded {
    let mut members = vec![
        of_kind(store::HOME, store::HOME, 0),
        of_kind(store::RESIDENTS, store::RESIDENTS, 0),
    ];
    members.extend(people);
    Loaded {
        conv: conv(store::FAMILY),
        gone: Default::default(),
        members,
    }
}

fn since(order: &'static [(&'static str, i64)]) -> impl Fn(&str) -> i64 {
    move |p| order.iter().find(|(x, _)| *x == p).map_or(i64::MAX, |(_, t)| *t)
}

fn ids<'a>(v: impl IntoIterator<Item = &'a (String, Way)>) -> Vec<&'a str> {
    v.into_iter().map(|(id, _)| id.as_str()).collect()
}

#[test]
fn family_leaves_out_the_one_the_others_list_does_not_name_never_the_child() {
    let r = roster();
    // Chat turned on: everyone who lives here is new. Leo came to live
    // here first, yet the child's list does not name him: he is left out.
    let p = plan(
        &family(vec![]),
        &r,
        &since(&[("u_leo", 1), ("u_amy", 2), ("u_ted", 3)]),
    );
    assert_eq!(ids(&p.joins), ["u_amy", "u_ted"]);
    assert_eq!(p.not_added, [("u_leo".to_owned(), Some("u_ted".to_owned()))]);
    assert!(p.outs.is_empty());
    // Leo in Family first; the child who comes to live here later still
    // stays, and Leo is taken out.
    let l = family(vec![
        person("u_amy", 1, Some(store::RESIDENTS)),
        person("u_leo", 2, Some(store::RESIDENTS)),
    ]);
    let p = plan(&l, &r, &since(&[]));
    assert_eq!(ids(&p.joins), ["u_ted"]);
    assert_eq!(
        p.outs,
        [(
            "u_leo".to_owned(),
            store::LEFT_OUT,
            None,
            Some("u_ted".to_owned())
        )]
    );
}

#[test]
fn where_each_leaves_the_other_out_the_one_who_came_later_is_left_out() {
    let mut r = roster();
    // Leo now names only Lodgers; Ted's list does not name Lodgers.
    r.people.get_mut("u_leo").unwrap().chat.with = Some(BTreeSet::from(["g_lodgers".to_owned()]));
    let p = plan(&family(vec![]), &r, &since(&[("u_ted", 1), ("u_leo", 5)]));
    assert_eq!(p.not_added, [("u_leo".to_owned(), Some("u_ted".to_owned()))]);
    let p = plan(&family(vec![]), &r, &since(&[("u_leo", 1), ("u_ted", 5)]));
    assert_eq!(p.not_added, [("u_ted".to_owned(), Some("u_leo".to_owned()))]);
    assert!(ids(&p.joins).contains(&"u_leo"));
}

#[test]
fn in_family_a_narrowing_takes_out_the_one_who_came_to_live_here_later_whatever_their_ids() {
    let mut r = roster();
    r.people.get_mut("u_leo").unwrap().chat.with = Some(BTreeSet::from(["g_lodgers".to_owned()]));
    // Both joined Family at one time, when chat was turned on; then each
    // came to leave the other out.
    let l = family(vec![
        person("u_leo", 1, Some(store::RESIDENTS)),
        person("u_ted", 1, Some(store::RESIDENTS)),
    ]);
    let p = plan(&l, &r, &since(&[("u_ted", 1), ("u_leo", 5)]));
    assert_eq!(
        p.outs,
        [(
            "u_leo".to_owned(),
            store::LEFT_OUT,
            None,
            Some("u_ted".to_owned())
        )]
    );
    let p = plan(&l, &r, &since(&[("u_leo", 1), ("u_ted", 5)]));
    assert_eq!(
        p.outs,
        [(
            "u_ted".to_owned(),
            store::LEFT_OUT,
            None,
            Some("u_leo".to_owned())
        )]
    );
}

#[test]
fn a_group_conversation_is_never_widened_and_a_narrowing_takes_out_the_one_not_named() {
    let r = roster();
    // Ted and Amy are in; Leo joins through Lodgers: not added.
    let mut l = Loaded {
        conv: conv(store::GROUP_KIND),
        gone: Default::default(),
        members: vec![
            Member {
                role: "admin".into(),
                ..person("u_amy", 1, None)
            },
            person("u_ted", 2, None),
            of_kind(store::GROUP, "g_lodgers", 3),
        ],
    };
    let p = plan(&l, &r, &since(&[]));
    assert!(p.joins.is_empty());
    assert_eq!(p.not_added, [("u_leo".to_owned(), Some("u_ted".to_owned()))]);
    // Leo was in by name before Ted, then Ted's list narrowed: Ted's list
    // does not name Leo, so Leo is the one taken out, though he came first.
    l.members = vec![
        Member {
            role: "admin".into(),
            ..person("u_amy", 1, None)
        },
        person("u_leo", 2, None),
        person("u_ted", 3, None),
    ];
    let p = plan(&l, &r, &since(&[]));
    assert_eq!(
        p.outs,
        [(
            "u_leo".to_owned(),
            store::LEFT_OUT,
            None,
            Some("u_ted".to_owned())
        )]
    );
    assert_eq!(p.runs, None, "Amy still runs it");
}

#[test]
fn a_direct_conversation_of_two_who_may_no_longer_talk_stays_to_read() {
    let r = roster();
    let l = Loaded {
        conv: conv(store::DIRECT),
        gone: Default::default(),
        members: vec![person("u_ted", 1, None), person("u_leo", 1, None)],
    };
    assert_eq!(plan(&l, &r, &since(&[])), Plan::default());
    assert!(crate::chat::may::read_only(&l, &r));
    // A direct one with an administrator is never only to read.
    let l = Loaded {
        conv: conv(store::DIRECT),
        gone: Default::default(),
        members: vec![person("u_gran", 1, None), person("u_amy", 1, None)],
    };
    assert!(!crate::chat::may::read_only(&l, &r));
}

#[test]
fn one_of_a_direct_conversations_two_out_of_it_leaves_it_to_read_until_they_may_chat_again() {
    let out = |id: &str, how: &str| Member {
        left: Some(5),
        left_how: Some(how.into()),
        ..person(id, 1, None)
    };
    let direct = |ted: Member| Loaded {
        conv: conv(store::DIRECT),
        gone: Default::default(),
        members: vec![person("u_gran", 1, None), ted],
    };
    // Ted has no chat now: Gran alone reads it, and nobody comes back.
    let mut r = roster();
    r.people.remove("u_ted");
    r.without.insert("u_ted".into());
    let l = direct(out("u_ted", store::NO_CHAT));
    assert_eq!(plan(&l, &r, &since(&[])), Plan::default());
    assert!(crate::chat::may::read_only(&l, &r));
    // His chat back, or his membership of the home again: in it again.
    for how in [store::NO_CHAT, store::GONE] {
        let l = direct(out("u_ted", how));
        let p = plan(&l, &roster(), &since(&[]));
        assert_eq!(p.back, ["u_ted"], "{how}");
        assert!(p.joins.is_empty() && p.outs.is_empty(), "{how}");
    }
    // One removed from the home is never in the roster again: it stays to
    // read for good.
    let mut r = roster();
    r.people.remove("u_ted");
    let l = direct(out("u_ted", store::GONE));
    assert!(plan(&l, &r, &since(&[])).back.is_empty());
    assert!(crate::chat::may::read_only(&l, &r));
}

#[test]
fn whoever_is_no_longer_here_or_has_no_chat_is_out_and_a_group_runs_on() {
    let mut r = roster();
    r.people.remove("u_amy");
    r.people.remove("u_gran");
    r.without.insert("u_gran".into());
    let l = Loaded {
        conv: conv(store::GROUP_KIND),
        gone: Default::default(),
        members: vec![
            Member {
                role: "admin".into(),
                ..person("u_amy", 1, None)
            },
            person("u_gran", 2, None),
            person("u_carl", 3, Some("g_football")),
            of_kind(store::GROUP, "g_football", 3),
            person("u_ted", 4, None),
        ],
    };
    let p = plan(&l, &r, &since(&[]));
    assert_eq!(
        p.outs,
        [
            ("u_amy".to_owned(), store::GONE, None, None),
            ("u_gran".to_owned(), store::NO_CHAT, None, None),
            // Carl came in through Football before Ted; Ted's list does not
            // name him.
            (
                "u_carl".to_owned(),
                store::LEFT_OUT,
                None,
                Some("u_ted".to_owned())
            ),
        ]
    );
    assert_eq!(
        p.runs.as_deref(),
        Some("u_ted"),
        "the one in it longest who stays"
    );
}

#[test]
fn ways_in_through_groups_and_residents_and_those_who_left_stay_out() {
    let mut r = roster();
    // Gran moves into Football too, and Carl leaves it.
    r.groups
        .insert("g_football".into(), BTreeSet::from(["u_gran".to_owned()]));
    r.people
        .get_mut("u_gran")
        .unwrap()
        .groups
        .insert("g_football".into());
    let l = Loaded {
        conv: conv(store::GROUP_KIND),
        gone: Default::default(),
        members: vec![
            Member {
                role: "admin".into(),
                ..person("u_amy", 1, None)
            },
            of_kind(store::GROUP, "g_football", 1),
            of_kind(store::GROUP, "g_inner_circle", 1),
            person("u_carl", 2, Some("g_football")),
            person("u_gran", 2, Some("g_inner_circle")),
        ],
    };
    let p = plan(&l, &r, &since(&[]));
    assert_eq!(
        p.outs,
        [(
            "u_carl".to_owned(),
            store::THROUGH,
            Some("g_football".to_owned()),
            None
        )]
    );
    assert!(
        p.retags.is_empty(),
        "Gran stays through the group she is in through"
    );
    // Someone who left, or was taken out, does not come back through a
    // group; someone left out comes back once they may.
    let mut l = l;
    l.members.retain(|m| m.id != "u_carl" && m.id != "u_gran");
    let gone = |id: &str, how: &str| Member {
        left: Some(5),
        left_how: Some(how.into()),
        ..person(id, 2, Some("g_football"))
    };
    l.members.push(gone("u_gran", store::LEFT));
    let p = plan(&l, &r, &since(&[]));
    assert!(p.joins.is_empty(), "{p:?}");
    l.members.retain(|m| m.id != "u_gran");
    l.members.push(gone("u_gran", store::LEFT_OUT));
    let p = plan(&l, &r, &since(&[]));
    assert_eq!(ids(&p.joins), ["u_gran"]);
    assert_eq!(p.joins[0].1, Way::Group("g_football".into()));
}

#[test]
fn at_most_a_hundred_people_join_and_the_rest_are_not_added() {
    let mut r = Roster::default();
    for i in 0..105 {
        r.people
            .insert(format!("u_p{i:03}"), someone(&[], None, true, false));
    }
    let p = plan(&family(vec![]), &r, &|_| 0);
    assert_eq!(p.joins.len(), MAX_PEOPLE);
    assert_eq!(p.not_added.len(), 5);
    assert!(p.not_added.iter().all(|(_, with)| with.is_none()));
}

#[test]
fn people_added_by_hand_join_unless_they_may_not_talk_with_someone_in_it() {
    let r = roster();
    let l = Loaded {
        conv: conv(store::GROUP_KIND),
        gone: Default::default(),
        members: vec![
            person("u_amy", 1, None),
            person("u_ted", 2, Some("g_young_ones")),
            Member {
                left: Some(3),
                left_how: Some(store::LEFT.into()),
                ..person("u_gran", 2, None)
            },
        ],
    };
    let a = admit(
        &l,
        &r,
        &[
            ("u_leo".into(), Way::Own),
            ("u_ted".into(), Way::Own),
            ("u_gran".into(), Way::Group("g_inner_circle".into())),
            ("u_carl".into(), Way::Own),
            ("u_carl".into(), Way::Own),
        ],
    );
    assert_eq!(
        a.not_added,
        [
            ("u_leo".to_owned(), "u_ted".to_owned()),
            ("u_carl".to_owned(), "u_ted".to_owned())
        ]
    );
    assert!(a.joins.is_empty(), "Gran left: a group does not bring her back");
    assert_eq!(a.own, ["u_ted"], "in it through a group, now in her own name");
    // By name, someone who left comes back.
    let a = admit(&l, &r, &[("u_gran".into(), Way::Own)]);
    assert_eq!(ids(&a.joins), ["u_gran"]);
    assert_eq!(a.people(&l), 3);
}

#[test]
fn alerts_from_the_start_follow_the_kind_and_familys_size() {
    assert_eq!(alerts_from_start(store::DIRECT, 2), "all");
    assert_eq!(alerts_from_start(store::GROUP_KIND, 50), "all");
    assert_eq!(alerts_from_start(store::FAMILY, FAMILY_ALL_UP_TO), "all");
    assert_eq!(alerts_from_start(store::FAMILY, FAMILY_ALL_UP_TO + 1), "mentions");
}

#[test]
fn the_roster_says_who_may_talk_as_the_rights_do() {
    let r = roster();
    let pairs: BTreeMap<(&str, &str), bool> = BTreeMap::from([
        (("u_ted", "u_amy"), true),
        (("u_ted", "u_gran"), true),
        (("u_ted", "u_leo"), false),
        (("u_ted", "u_carl"), false),
        (("u_leo", "u_carl"), true),
    ]);
    for ((a, b), yes) in pairs {
        assert_eq!(r.may_talk(a, b), yes, "{a} {b}");
        assert_eq!(r.may_talk(b, a), yes, "{b} {a}");
    }
    assert!(r.leaves_out("u_ted", "u_leo") && !r.leaves_out("u_leo", "u_ted"));
    assert!(r.may_be_direct("u_leo", "u_amy"));
    assert!(!r.may_be_direct("u_leo", "u_ted"));
    assert!(!r.may_talk("u_ted", "u_nobody"));
}
