//! Topic names and topic filters (MQTT 5 section 4.7, 3.1.1 section 4.7):
//! what makes them valid, how a filter matches a name, and shared
//! subscriptions (`$share/<group>/<filter>`, MQTT 5 section 4.8.2).

/// A topic name a client may publish to: at least one character, no wildcard.
/// (Strings are already UTF-8 without U+0000 when they come out of a packet.)
pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(['+', '#'])
}

/// A topic filter a client may subscribe to: `+` stands alone in its level,
/// `#` stands alone in the last level.
pub fn valid_filter(filter: &str) -> bool {
    if filter.is_empty() {
        return false;
    }
    let mut levels = filter.split('/').peekable();
    while let Some(level) = levels.next() {
        match level {
            "#" if levels.peek().is_some() => return false,
            "#" | "+" => {}
            l if l.contains(['+', '#']) => return false,
            _ => {}
        }
    }
    true
}

/// True when `filter` matches the topic `name`. A filter whose first level is a
/// wildcard does not match a name that starts with `$` (MQTT-4.7.2-1). Both are
/// taken as valid.
pub fn matches(filter: &str, name: &str) -> bool {
    if name.starts_with('$') && (filter.starts_with('+') || filter.starts_with('#')) {
        return false;
    }
    let mut f = filter.split('/');
    let mut n = name.split('/');
    loop {
        match (f.next(), n.next()) {
            (Some("#"), _) => return true,
            (Some("+"), Some(_)) => {}
            (Some(fl), Some(nl)) if fl == nl => {}
            (None, None) => return true,
            _ => return false,
        }
    }
}

/// A shared subscription: its group and the filter it shares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shared<'a> {
    pub group: &'a str,
    pub filter: &'a str,
}

/// Reads a shared subscription. `None` for a filter that is not one;
/// `Some(Err(()))` for one that starts with `$share/` but is not valid: an
/// empty group, a group with a wildcard, or no valid filter after it
/// (MQTT-4.8.2-1, -2).
#[allow(clippy::result_unit_err)]
pub fn shared(filter: &str) -> Option<Result<Shared<'_>, ()>> {
    let rest = filter.strip_prefix("$share/")?;
    let Some((group, inner)) = rest.split_once('/') else {
        return Some(Err(()));
    };
    if group.is_empty() || group.contains(['+', '#']) || !valid_filter(inner) {
        return Some(Err(()));
    }
    Some(Ok(Shared { group, filter: inner }))
}

/// True when every topic `inner` can match is also matched by `outer`: the test
/// an account's permissions use for a subscription.
pub fn covers(outer: &str, inner: &str) -> bool {
    let mut o = outer.split('/');
    let mut i = inner.split('/');
    loop {
        match (o.next(), i.next()) {
            (Some("#"), _) => return true,
            // `+` covers one level of anything but `#`, which reaches deeper.
            (Some("+"), Some(l)) if l != "#" => {}
            (Some(ol), Some(il)) if ol == il => {}
            (None, None) => return true,
            _ => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert!(valid_name("a"));
        assert!(valid_name("/"));
        assert!(valid_name("zigbee2mqtt/bridge/devices"));
        assert!(valid_name("$SYS/x"));
        assert!(!valid_name(""));
        assert!(!valid_name("a/+"));
        assert!(!valid_name("a/#"));
        assert!(!valid_name("a#b"));
    }

    #[test]
    fn filters() {
        for ok in [
            "#",
            "+",
            "a/#",
            "a/+/c",
            "+/+",
            "/+",
            "a//b",
            "/",
            "sport/tennis/#",
        ] {
            assert!(valid_filter(ok), "{ok}");
        }
        for bad in ["", "a/#/b", "a#", "a/b#", "+a", "a/+b/c", "##", "#/"] {
            assert!(!valid_filter(bad), "{bad}");
        }
    }

    #[test]
    fn matching_follows_the_specifications_examples() {
        // MQTT 5, 4.7.1.2 and 4.7.1.3.
        assert!(matches("sport/tennis/player1/#", "sport/tennis/player1"));
        assert!(matches("sport/tennis/player1/#", "sport/tennis/player1/ranking"));
        assert!(matches(
            "sport/tennis/player1/#",
            "sport/tennis/player1/score/wimbledon"
        ));
        assert!(matches("sport/#", "sport"));
        assert!(matches("sport/tennis/+", "sport/tennis/player1"));
        assert!(!matches("sport/tennis/+", "sport/tennis/player1/ranking"));
        assert!(!matches("sport/+", "sport"));
        assert!(matches("sport/+", "sport/"));
        assert!(matches("+/+", "/finance"));
        assert!(matches("/+", "/finance"));
        assert!(!matches("+", "/finance"));
        assert!(matches("#", "a/b/c"));
        assert!(matches("a/b", "a/b"));
        assert!(!matches("a/b", "a/b/c"));
        assert!(!matches("a/b/c", "a/b"));
    }

    #[test]
    fn wildcards_at_the_first_level_do_not_match_dollar_topics() {
        assert!(!matches("#", "$SYS/broker"));
        assert!(!matches("+/broker", "$SYS/broker"));
        assert!(matches("$SYS/#", "$SYS/broker"));
        assert!(matches("$SYS/+", "$SYS/broker"));
    }

    #[test]
    fn shared_subscriptions() {
        assert_eq!(shared("a/b"), None);
        assert_eq!(
            shared("$share/g/a/#"),
            Some(Ok(Shared {
                group: "g",
                filter: "a/#"
            }))
        );
        assert_eq!(shared("$share//a"), Some(Err(())));
        assert_eq!(shared("$share/g"), Some(Err(())));
        assert_eq!(shared("$share/g+/a"), Some(Err(())));
        assert_eq!(shared("$share/g/a/#/b"), Some(Err(())));
    }

    #[test]
    fn covering_is_what_permissions_need() {
        assert!(covers("zigbee2mqtt/#", "zigbee2mqtt/#"));
        assert!(covers("zigbee2mqtt/#", "zigbee2mqtt/+/set"));
        assert!(covers("zigbee2mqtt/#", "zigbee2mqtt"));
        assert!(covers("#", "anything/#"));
        assert!(covers("dev/+/set", "dev/+/set"));
        assert!(covers("dev/+/set", "dev/7/set"));
        assert!(!covers("dev/+/set", "dev/#"));
        assert!(!covers("dev/+/set", "dev/7/get"));
        assert!(!covers("zigbee2mqtt/#", "#"));
        assert!(!covers("a/b", "a/+"));
        assert!(!covers("a/+", "a/+/c"));
    }
}
