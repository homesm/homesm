//! The conversation that adds an account (`docs/modules/mqttsm.md#accounts`):
//! a choice between "A program of my own", which asks only a name and fills
//! the topics a program needs, and "Something else", whose topics the person
//! writes. Its words are the languages' files' (`homesm-words`), in the
//! language the conversation starts with.

use homesm_mqtt::topic;
use homesm_protocol::{Choice, Step};
use serde_json::{Value, json};

use crate::AccountConfig;

/// The longest name of a program of one's own.
pub const MAX_PROGRAM: usize = 32;
/// The longest user name of another account.
pub const MAX_USER: usize = 64;
/// The longest list of topic filters as typed.
pub const MAX_FILTERS: usize = 4000;
/// The longest note.
pub const MAX_NOTE: usize = 200;
/// Names a program may not take: its topics would be HomeSM's, the
/// announcements' or a bridge's that HomeSM reads (Zigbee2MQTT, Z-Wave JS UI,
/// Shelly, Tasmota, ESPHome), whether or not an account has them yet.
const RESERVED: &[&str] = &[
    "homeassistant",
    "homesm",
    "zigbee2mqtt",
    "zwave",
    "shellies",
    "tasmota",
    "tele",
    "cmnd",
    "stat",
    "esphome",
];

homesm_words::words! {
    /// Every text of the conversation; `{name}`, `{max}`, `{port}`,
    /// `{tls_port}`, `{password}`, `{publish}` and `{subscribe}` are filled in.
    pub struct Words: "mqtt." {
        choice_title,
        choice_text,
        program,
        program_text,
        other,
        other_text,
        pick,
        program_form_text,
        program_name,
        program_name_text,
        bad_program,
        reserved,
        program_tree,
        bad_filter,
        too_long,
        other_form_text,
        user,
        user_text,
        bad_user,
        publish,
        publish_text,
        subscribe,
        subscribe_text,
        note,
        exists,
        full,
        ready,
        ready_head,
        /// The port, by itself and with TLS's.
        ready_port,
        ready_port_tls,
        program_rules,
        other_rules,
        nothing,
        ready_tail,
    }
}

/// The first step: a program of one's own, or something else.
pub fn choice_step(w: &Words, text: Option<String>) -> Step {
    Step::choice(
        w.choice_title,
        Some(text.unwrap_or_else(|| w.choice_text.to_owned())),
        vec![
            Choice::new("program", w.program).text(w.program_text.to_owned()),
            Choice::new("other", w.other).text(w.other_text.to_owned()),
        ],
    )
}

/// The form of a program of one's own: its name.
pub fn program_form(w: &Words, text: Option<String>) -> Step {
    Step::form(
        w.program,
        Some(text.unwrap_or_else(|| w.program_form_text.to_owned())),
        json!({
            "type": "object",
            "required": ["name"],
            "properties": {
                "name": {
                    "type": "string", "title": w.program_name, "minLength": 1, "maxLength": MAX_PROGRAM,
                    "pattern": "^[a-z][a-z0-9_-]*$",
                    "description": w.program_name_text
                }
            }
        }),
    )
}

/// The form of any other account: its user name, its topics, a note.
pub fn other_form(w: &Words, text: Option<String>) -> Step {
    Step::form(
        w.choice_title,
        Some(text.unwrap_or_else(|| w.other_form_text.to_owned())),
        json!({
            "type": "object",
            "required": ["name"],
            "order": ["name", "publish", "subscribe", "note"],
            "properties": {
                "name": {
                    "type": "string", "title": w.user, "minLength": 1, "maxLength": MAX_USER,
                    "pattern": "^[A-Za-z0-9_.-]+$",
                    "description": w.user_text
                },
                "publish": {
                    "type": "string", "title": w.publish, "maxLength": MAX_FILTERS,
                    "description": w.publish_text
                },
                "subscribe": {
                    "type": "string", "title": w.subscribe, "maxLength": MAX_FILTERS,
                    "description": w.subscribe_text
                },
                "note": { "type": "string", "title": w.note, "maxLength": MAX_NOTE }
            }
        }),
    )
}

/// A program's name, checked; the reason in the person's words otherwise.
pub fn program_name(w: &Words, input: Option<&Value>) -> Result<String, String> {
    let name = input.and_then(Value::as_str).unwrap_or_default().trim();
    let mut chars = name.chars();
    let shaped = chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        && name.len() <= MAX_PROGRAM;
    if !shaped {
        return Err(w.bad_program.to_owned());
    }
    if RESERVED.contains(&name) {
        return Err(w.reserved.replace("{name}", name));
    }
    Ok(name.to_owned())
}

/// The tree a filter of `account` is in: its first level, with `%u` its
/// user name; none for a first level that is a wildcard or a client's id,
/// which is no one tree.
fn tree<'a>(account: &'a str, filter: &'a str) -> Option<&'a str> {
    match filter.split('/').next().unwrap_or_default() {
        "%u" => Some(account),
        "+" | "#" | "" => None,
        f if f.contains("%c") => None,
        f => Some(f),
    }
}

/// Whether an account is a program of one's own: its filters are exactly
/// the ones "A program of my own" fills for its name.
pub fn is_program(a: &AccountConfig) -> bool {
    program_filters(&a.name) == (a.publish.clone(), a.subscribe.clone())
}

/// Whether the tree `<name>/#` is free for a new program: no filter of any
/// account is in it.
pub fn tree_is_free(name: &str, accounts: &[AccountConfig]) -> bool {
    !accounts.iter().any(|a| {
        a.publish
            .iter()
            .chain(&a.subscribe)
            .any(|f| tree(&a.name, f) == Some(name))
    })
}

/// The first filter of another account, with the program whose tree it is
/// in: one account for each program.
pub fn in_program_tree(
    user: &str,
    filters: &[String],
    accounts: &[AccountConfig],
) -> Option<(String, String)> {
    filters.iter().find_map(|f| {
        let t = tree(user, f)?;
        accounts
            .iter()
            .find(|a| a.name == t && is_program(a))
            .map(|a| (f.clone(), a.name.clone()))
    })
}

/// The first of the filters that is not one, with `%u` and `%c` taken as
/// a user name and a client's id.
pub fn bad_filter(filters: &[String]) -> Option<&String> {
    filters
        .iter()
        .find(|f| !topic::valid_filter(&f.replace("%u", "u").replace("%c", "c")))
}

/// What a program of one's own may publish to and subscribe to.
pub fn program_filters(name: &str) -> (Vec<String>, Vec<String>) {
    (
        vec![
            format!("{name}/#"),
            format!("homeassistant/+/{name}/+/config"),
            format!("homeassistant/device/{name}/config"),
        ],
        vec![format!("{name}/#")],
    )
}

/// Topic filters as typed: split at line ends, commas and spaces.
pub fn filters(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_str)
        .unwrap_or_default()
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The last step's text: the user name, the password, the address and port,
/// and the two rules in words.
pub fn ready_text(
    w: &Words,
    name: &str,
    password: &str,
    port: u16,
    tls_port: Option<u16>,
    rules: &str,
) -> String {
    let port = match tls_port {
        Some(tls) => w.ready_port_tls.replace("{tls_port}", &tls.to_string()),
        None => w.ready_port.to_owned(),
    }
    .replace("{port}", &port.to_string());
    let head = homesm_words::fill(
        w.ready_head,
        &[("name", name), ("password", password), ("port", &port)],
    );
    format!("{head}\n\n{rules}\n\n{}", w.ready_tail)
}

/// The two rules of another account in words.
pub fn other_rules(w: &Words, publish: &[String], subscribe: &[String]) -> String {
    let list = |l: &[String]| {
        if l.is_empty() {
            w.nothing.to_owned()
        } else {
            l.join(", ")
        }
    };
    w.other_rules
        .replace("{publish}", &list(publish))
        .replace("{subscribe}", &list(subscribe))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_language_has_every_text_and_its_places() {
        for l in homesm_words::LANGUAGES {
            let w = Words::of(l);
            for (text, places) in [
                (w.reserved, &["{name}"][..]),
                (w.program_tree, &["{filter}", "{name}"]),
                (w.bad_filter, &["{filter}"]),
                (w.too_long, &["{max}"]),
                (w.exists, &["{name}"]),
                (w.full, &["{max}"]),
                (w.ready_head, &["{name}", "{password}", "{port}"]),
                (w.ready_port, &["{port}"]),
                (w.ready_port_tls, &["{port}", "{tls_port}"]),
                (
                    w.program_rules,
                    &[
                        "{name}/#",
                        "homeassistant/device/{name}/config",
                        "homeassistant/+/{name}/+/config",
                    ],
                ),
                (w.other_rules, &["{publish}", "{subscribe}"]),
                (
                    w.program_form_text,
                    &[
                        "<name>/#",
                        "homeassistant/device/<name>/config",
                        "homeassistant/+/<name>/+/config",
                    ],
                ),
            ] {
                for p in places {
                    assert!(text.contains(p), "{l:?}: {p} in {text}");
                }
            }
            assert!(!w.program.is_empty() && !w.other.is_empty() && !w.ready_tail.is_empty());
        }
    }

    #[test]
    fn a_program_s_name_and_its_filters() {
        let w = &Words::of("en");
        assert_eq!(
            program_name(w, Some(&json!(" greenhouse "))).as_deref(),
            Ok("greenhouse")
        );
        assert_eq!(program_name(w, Some(&json!("gh_2-a"))).as_deref(), Ok("gh_2-a"));
        for bad in [
            "",
            "Greenhouse",
            "2house",
            "green house",
            "a/b",
            "x".repeat(33).as_str(),
            "grün",
        ] {
            assert!(program_name(w, Some(&json!(bad))).is_err(), "{bad}");
        }
        assert!(program_name(w, Some(&json!("homeassistant"))).is_err());
        assert_eq!(
            program_filters("greenhouse"),
            (
                vec![
                    "greenhouse/#".to_owned(),
                    "homeassistant/+/greenhouse/+/config".to_owned(),
                    "homeassistant/device/greenhouse/config".to_owned()
                ],
                vec!["greenhouse/#".to_owned()]
            )
        );
    }

    fn acc(name: &str, publish: &[&str], subscribe: &[&str]) -> AccountConfig {
        AccountConfig {
            name: name.into(),
            password: "sha256$00".into(),
            publish: publish.iter().map(|s| (*s).to_owned()).collect(),
            subscribe: subscribe.iter().map(|s| (*s).to_owned()).collect(),
            max_packet: None,
            note: String::new(),
        }
    }

    #[test]
    fn a_program_never_takes_a_tree_another_account_or_a_bridge_has() {
        let w = &Words::of("en");
        for name in ["zigbee2mqtt", "homesm", "tasmota", "shellies", "zwave", "esphome"] {
            assert!(program_name(w, Some(&json!(name))).is_err(), "{name}");
        }
        let z2m = acc(
            "bridge",
            &["zigbee2mqtt/#", "homeassistant/#"],
            &["zigbee2mqtt/#"],
        );
        let own = acc("plug", &["%u/state"], &["%u/set"]);
        let wide = acc("node-red", &["#"], &["+/#", "%c/in"]);
        let accounts = [z2m, own, wide];
        assert!(!tree_is_free("zigbee2mqtt", &accounts));
        assert!(!tree_is_free("plug", &accounts), "%u is the account's name");
        // A wildcard or a client's id at the root is no one tree.
        assert!(tree_is_free("greenhouse", &accounts));
        // Another account may not reach into a program's tree.
        let (p, s) = program_filters("greenhouse");
        let mut gh = acc("greenhouse", &[], &[]);
        gh.publish = p;
        gh.subscribe = s;
        assert!(is_program(&gh));
        let accounts = [gh];
        assert_eq!(
            in_program_tree("spy", &["a/#".into(), "greenhouse/+/set".into()], &accounts),
            Some(("greenhouse/+/set".to_owned(), "greenhouse".to_owned()))
        );
        assert_eq!(
            in_program_tree("greenhouse2", &["%u/#".into(), "#".into()], &accounts),
            None
        );
        assert_eq!(
            in_program_tree("greenhouse", &["%u/#".into()], &accounts)
                .map(|x| x.1)
                .as_deref(),
            Some("greenhouse")
        );
    }

    #[test]
    fn a_piece_that_is_not_a_filter_is_named() {
        let f = filters(Some(&json!("a/#, b/#/c, %u/+, clients/%c")));
        assert_eq!(bad_filter(&f).map(String::as_str), Some("b/#/c"));
        assert_eq!(
            bad_filter(&filters(Some(&json!("a/#, x+y/z")))).map(String::as_str),
            Some("x+y/z")
        );
        assert_eq!(bad_filter(&filters(Some(&json!("%u/+, clients/%c/state")))), None);
    }

    #[test]
    fn filters_are_split_at_line_ends_commas_and_spaces() {
        assert!(filters(Some(&json!(""))).is_empty());
        assert!(filters(Some(&json!(" ,\n "))).is_empty());
        assert_eq!(
            filters(Some(&json!("zigbee2mqtt/#, homeassistant/#\n  a/+/b  c/d,,"))),
            ["zigbee2mqtt/#", "homeassistant/#", "a/+/b", "c/d"]
        );
        assert!(filters(None).is_empty());
    }
}
