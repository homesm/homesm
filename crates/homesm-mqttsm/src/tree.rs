//! Subscriptions, kept in a tree of topic levels so that a publish visits only
//! the branches its topic can match: the exact level, `+` and `#`. Shared
//! subscriptions are groups at their filter's node; each message goes to one
//! member of each group, in turn, preferring members that are connected.

use std::cell::Cell;

use homesm_mqtt::SubOptions;

use crate::state::SessionId;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Entry {
    pub session: SessionId,
    pub options: SubOptions,
    /// MQTT 5's subscription identifier, 0 for none.
    pub id: u32,
}

struct Group {
    name: Box<str>,
    members: Vec<Entry>,
    next: Cell<usize>,
}

#[derive(Default)]
struct Node {
    /// Sorted by level, for a binary search.
    children: Vec<(Box<str>, Node)>,
    entries: Vec<Entry>,
    groups: Vec<Group>,
}

impl Node {
    fn child(&self, level: &str) -> Option<&Node> {
        self.children
            .binary_search_by(|(l, _)| (**l).cmp(level))
            .ok()
            .and_then(|i| self.children.get(i))
            .map(|(_, n)| n)
    }

    fn child_mut(&mut self, level: &str) -> &mut Node {
        let i = match self.children.binary_search_by(|(l, _)| (**l).cmp(level)) {
            Ok(i) => i,
            Err(i) => {
                self.children.insert(i, (level.into(), Node::default()));
                i
            }
        };
        // `i` was found or just inserted.
        &mut self.children[i].1
    }

    fn is_empty(&self) -> bool {
        self.children.is_empty() && self.entries.is_empty() && self.groups.is_empty()
    }
}

#[derive(Default)]
pub(crate) struct Tree {
    root: Node,
    count: usize,
}

/// Splits off a topic's first level.
fn first_level(s: &str) -> (&str, Option<&str>) {
    match s.split_once('/') {
        Some((l, rest)) => (l, Some(rest)),
        None => (s, None),
    }
}

impl Tree {
    /// Adds a subscription, or replaces the session's own on the same filter and
    /// group (MQTT-3.8.4-3). True when it replaced one.
    pub(crate) fn insert(&mut self, filter: &str, group: Option<&str>, entry: Entry) -> bool {
        let mut node = &mut self.root;
        let mut rest = Some(filter);
        while let Some(s) = rest {
            let (level, r) = first_level(s);
            node = node.child_mut(level);
            rest = r;
        }
        let list = match group {
            None => &mut node.entries,
            Some(name) => {
                let at = match node.groups.iter().position(|g| &*g.name == name) {
                    Some(i) => i,
                    None => {
                        node.groups.push(Group {
                            name: name.into(),
                            members: Vec::new(),
                            next: Cell::new(0),
                        });
                        node.groups.len() - 1
                    }
                };
                &mut node.groups[at].members
            }
        };
        if let Some(e) = list.iter_mut().find(|e| e.session == entry.session) {
            *e = entry;
            return true;
        }
        list.push(entry);
        self.count += 1;
        false
    }

    /// Removes a session's subscription. True when there was one.
    pub(crate) fn remove(&mut self, filter: &str, group: Option<&str>, session: SessionId) -> bool {
        let removed = remove_in(&mut self.root, Some(filter), group, session);
        if removed {
            self.count -= 1;
        }
        removed
    }

    /// How many subscriptions there are.
    pub(crate) fn len(&self) -> usize {
        self.count
    }

    /// Appends every subscription that matches `topic`: all ordinary ones, and
    /// one member of each shared group.
    pub(crate) fn matches(&self, topic: &str, online: &dyn Fn(SessionId) -> bool, out: &mut Vec<Entry>) {
        let dollar = topic.starts_with('$');
        walk(&self.root, Some(topic), dollar, online, out);
    }
}

fn remove_in(node: &mut Node, rest: Option<&str>, group: Option<&str>, session: SessionId) -> bool {
    let Some(s) = rest else {
        let removed = match group {
            None => {
                let before = node.entries.len();
                node.entries.retain(|e| e.session != session);
                node.entries.len() != before
            }
            Some(name) => {
                let mut removed = false;
                if let Some(g) = node.groups.iter_mut().find(|g| &*g.name == name) {
                    let before = g.members.len();
                    g.members.retain(|e| e.session != session);
                    removed = g.members.len() != before;
                }
                node.groups.retain(|g| !g.members.is_empty());
                removed
            }
        };
        return removed;
    };
    let (level, r) = first_level(s);
    let Ok(i) = node.children.binary_search_by(|(l, _)| (**l).cmp(level)) else {
        return false;
    };
    let removed = remove_in(&mut node.children[i].1, r, group, session);
    if node.children[i].1.is_empty() {
        node.children.remove(i);
    }
    removed
}

fn collect(node: &Node, online: &dyn Fn(SessionId) -> bool, out: &mut Vec<Entry>) {
    out.extend_from_slice(&node.entries);
    for g in &node.groups {
        let n = g.members.len();
        if n == 0 {
            continue;
        }
        let start = g.next.get() % n;
        // The next connected member, else the next one.
        let pick = (0..n)
            .map(|k| (start + k) % n)
            .find(|&i| g.members.get(i).is_some_and(|e| online(e.session)))
            .unwrap_or(start);
        if let Some(e) = g.members.get(pick) {
            out.push(*e);
        }
        g.next.set(pick + 1);
    }
}

fn walk(
    node: &Node,
    rest: Option<&str>,
    dollar: bool,
    online: &dyn Fn(SessionId) -> bool,
    out: &mut Vec<Entry>,
) {
    let Some(s) = rest else {
        collect(node, online, out);
        // `a/#` matches `a` itself.
        if let Some(h) = node.child("#") {
            collect(h, online, out);
        }
        return;
    };
    let (level, r) = first_level(s);
    if let Some(c) = node.child(level) {
        walk(c, r, false, online, out);
    }
    // A wildcard at the first level does not match a `$` topic.
    if !dollar {
        if let Some(c) = node.child("+") {
            walk(c, r, false, online, out);
        }
        if let Some(c) = node.child("#") {
            collect(c, online, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use homesm_mqtt::QoS;

    fn e(session: SessionId) -> Entry {
        Entry {
            session,
            options: SubOptions::qos(QoS::AtMostOnce),
            id: 0,
        }
    }

    fn sessions(t: &Tree, topic: &str) -> Vec<SessionId> {
        let mut out = Vec::new();
        t.matches(topic, &|_| true, &mut out);
        let mut s: Vec<_> = out.iter().map(|e| e.session).collect();
        s.sort_unstable();
        s
    }

    #[test]
    fn exact_plus_and_hash_match_as_mqtt_says() {
        let mut t = Tree::default();
        t.insert("a/b/c", None, e(1));
        t.insert("a/+/c", None, e(2));
        t.insert("a/#", None, e(3));
        t.insert("#", None, e(4));
        t.insert("+/b/+", None, e(5));
        t.insert("a/b", None, e(6));
        assert_eq!(sessions(&t, "a/b/c"), vec![1, 2, 3, 4, 5]);
        assert_eq!(sessions(&t, "a/b"), vec![3, 4, 6]);
        assert_eq!(sessions(&t, "a"), vec![3, 4]);
        assert_eq!(sessions(&t, "x/b/y"), vec![4, 5]);
        assert_eq!(sessions(&t, "$SYS/b/c"), Vec::<SessionId>::new());
        assert_eq!(t.len(), 6);
    }

    #[test]
    fn dollar_topics_match_only_filters_that_name_them() {
        let mut t = Tree::default();
        t.insert("$SYS/#", None, e(1));
        t.insert("#", None, e(2));
        t.insert("+/x", None, e(3));
        assert_eq!(sessions(&t, "$SYS/x"), vec![1]);
        assert_eq!(sessions(&t, "a/x"), vec![2, 3]);
    }

    #[test]
    fn a_second_subscription_on_the_same_filter_replaces_the_first() {
        let mut t = Tree::default();
        assert!(!t.insert("a", None, e(1)));
        let mut again = e(1);
        again.id = 9;
        assert!(t.insert("a", None, again));
        let mut out = Vec::new();
        t.matches("a", &|_| true, &mut out);
        assert_eq!(out, vec![again]);
        assert_eq!(t.len(), 1);
    }

    #[test]
    fn removing_prunes_empty_branches() {
        let mut t = Tree::default();
        t.insert("a/b/c", None, e(1));
        t.insert("a/b/c", None, e(2));
        assert!(t.remove("a/b/c", None, 1));
        assert!(!t.remove("a/b/c", None, 1));
        assert_eq!(sessions(&t, "a/b/c"), vec![2]);
        assert!(t.remove("a/b/c", None, 2));
        assert!(t.root.is_empty());
        assert_eq!(t.len(), 0);
    }

    #[test]
    fn a_shared_group_gets_each_message_once_in_turn() {
        let mut t = Tree::default();
        t.insert("jobs/#", Some("workers"), e(1));
        t.insert("jobs/#", Some("workers"), e(2));
        t.insert("jobs/#", None, e(3));
        let mut got = Vec::new();
        for _ in 0..4 {
            let s = sessions(&t, "jobs/1");
            assert_eq!(s.len(), 2);
            assert!(s.contains(&3));
            got.push(*s.iter().find(|&&x| x != 3).unwrap());
        }
        assert_eq!(got, vec![1, 2, 1, 2]);
    }

    #[test]
    fn a_shared_group_prefers_connected_members() {
        let mut t = Tree::default();
        t.insert("a", Some("g"), e(1));
        t.insert("a", Some("g"), e(2));
        for _ in 0..3 {
            let mut out = Vec::new();
            t.matches("a", &|s| s == 2, &mut out);
            assert_eq!(out.iter().map(|e| e.session).collect::<Vec<_>>(), vec![2]);
        }
        assert!(t.remove("a", Some("g"), 1));
        assert!(t.remove("a", Some("g"), 2));
        assert!(t.root.is_empty());
    }
}
