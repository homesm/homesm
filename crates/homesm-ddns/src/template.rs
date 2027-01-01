//! An address template: one `https://` address with `{{ip}}` where this
//! home's IPv4 address goes and `{{ip6}}` where its IPv6 address goes, for a
//! service that has no interface of its own here. Every occurrence is
//! replaced, the address percent-encoded; with no address the placeholder
//! is left empty, and the service takes the address the request came from.
//!
//! A template is shown in its form with what may be secret as `***`: the
//! password of `user:password@`, the user of `token@`, a path segment of
//! 12 or more letters, digits, `-` and `_` with both letters and digits or
//! of [`LONG_SEGMENT`] or more characters of any kind, the value of every
//! query parameter but those of [`PLAIN`], and a query item without `=`
//! (or with `=` only at its end, as base64 pads) of [`BARE_MIN`] or more
//! characters. Each `***` that comes back is the saved secret of the same
//! kind and place in order, and only beside the user of `user:password@`
//! and the other secrets it was given with ([`unmask`]). The template
//! itself is kept only in `private/`: no form of it is written where a
//! backup takes it.
//!
//! An answer counts as accepted when its status is 2xx and its text does
//! not begin with one of [`REFUSALS`] (any case).

use std::ops::Range;

use homesm_modkit::https::encode_component;

pub const V4: &str = "{{ip}}";
pub const V6: &str = "{{ip6}}";
pub const MASK: &str = "***";
/// The longest template.
pub const MAX_LEN: usize = 500;
/// A path segment of letters and digits this long or longer may be a token.
const TOKEN_MIN: usize = 12;
/// A path segment this long or longer, of any characters, may be a token.
pub const LONG_SEGMENT: usize = 20;
/// A query item without `=` this long or longer may be a token.
pub const BARE_MIN: usize = 8;
/// Query parameters whose values are shown: names, record types and
/// switches of the update interfaces, never a secret.
pub const PLAIN: [&str; 22] = [
    "hostname", "host", "domain", "domains", "zone", "name", "system", "type", "ttl", "wildcard", "mx",
    "backmx", "offline", "verbose", "output", "format", "ip", "ipv4", "ipv6", "myip", "myipv4", "myipv6",
];
/// Words an answer begins with when the service refused.
pub const REFUSALS: [&str; 9] = [
    "ko", "bad", "nohost", "notfqdn", "abuse", "911", "!donator", "error", "fail",
];

#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    Password,
    User,
    Path,
    /// A query parameter's value, by the parameter's name (lower case).
    Query(String),
    Bare,
}

fn tokenish(s: &str) -> bool {
    s.len() >= TOKEN_MIN
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        && s.bytes().any(|b| b.is_ascii_alphabetic())
        && s.bytes().any(|b| b.is_ascii_digit())
}

/// The places of a template that hold a secret, or `***`, by kind and in
/// order.
fn spans(url: &str) -> Vec<(Kind, Range<usize>, bool)> {
    let mut out = Vec::new();
    let Some(start) = url.find("://").map(|i| i + 3) else {
        return out;
    };
    let rest = &url[start..];
    let auth_end = start + rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let mut push = |kind: Kind, r: Range<usize>, secret: bool| {
        let text = &url[r.clone()];
        if text == MASK || (secret && !text.contains("{{")) {
            out.push((kind, r, text == MASK));
        }
    };
    if let Some(at) = url[start..auth_end].rfind('@') {
        let info = start..start + at;
        match url[info.clone()].find(':') {
            Some(c) => push(Kind::Password, info.start + c + 1..info.end, true),
            None => push(Kind::User, info, true),
        }
    }
    let after = &url[auth_end..];
    let path_end = auth_end + after.find(['?', '#']).unwrap_or(after.len());
    let mut i = auth_end;
    for seg in url[auth_end..path_end].split('/') {
        if !seg.is_empty() {
            push(
                Kind::Path,
                i..i + seg.len(),
                tokenish(seg) || seg.len() >= LONG_SEGMENT,
            );
        }
        i += seg.len() + 1;
    }
    if url[path_end..].starts_with('?') {
        let q_start = path_end + 1;
        let q = &url[q_start..];
        let q_end = q_start + q.find('#').unwrap_or(q.len());
        let mut i = q_start;
        for item in url[q_start..q_end].split('&') {
            // base64's padding at the end makes no parameter of an item.
            match item.trim_end_matches('=').split_once('=') {
                Some((k, _)) => {
                    let v = &item[k.len() + 1..];
                    let plain = PLAIN.iter().any(|n| n.eq_ignore_ascii_case(k));
                    let vs = i + k.len() + 1;
                    push(
                        Kind::Query(k.to_ascii_lowercase()),
                        vs..vs + v.len(),
                        !plain && !v.is_empty(),
                    );
                }
                None => push(Kind::Bare, i..i + item.len(), item.len() >= BARE_MIN),
            }
            i += item.len() + 1;
        }
    }
    out
}

/// The template with its secrets shown as `***`, and whether it held any.
pub fn mask(url: &str) -> (String, bool) {
    let mut out = String::with_capacity(url.len());
    let mut last = 0;
    let mut any = false;
    for (_, r, _) in spans(url) {
        out.push_str(&url[last..r.start]);
        out.push_str(MASK);
        last = r.end;
        any = true;
    }
    out.push_str(&url[last..]);
    (out, any)
}

/// The secrets of `url`, each with its kind, in order.
fn secrets(url: &str) -> Vec<(Kind, String)> {
    spans(url)
        .into_iter()
        .filter(|(_, _, masked)| !masked)
        .map(|(k, r, _)| (k, url[r].to_owned()))
        .collect()
}

/// Every secret value of a template, to keep out of what is shown.
pub fn secret_values(url: &str) -> Vec<String> {
    secrets(url).into_iter().map(|(_, v)| v).collect()
}

/// The user of `user:password@`; none for `token@` or an address without a
/// user.
fn user_of(url: &str) -> Option<&str> {
    let start = url.find("://")? + 3;
    let rest = &url[start..];
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let at = rest[..auth_end].rfind('@')?;
    rest[..at].split_once(':').map(|(u, _)| u)
}

/// `given` with each `***` replaced by the secret of `saved` of the same
/// kind and place (the nth of its kind, counted over every place of that
/// kind in `given`); an error when `saved` has none for one of them. A
/// secret is put back only beside the user name and the other secrets it
/// was given with: when a `***` is put back, the user of `user:password@`
/// and every value typed where `saved` shows `***` must be `saved`'s own,
/// since which of them is the user name no address says. A place of
/// `saved` that `given` leaves out is not sent, and the rest goes without
/// it.
pub fn unmask(given: &str, saved: &str) -> Result<String, String> {
    let old = secrets(saved);
    let mut seen: Vec<Kind> = Vec::new();
    let mut out = String::with_capacity(given.len());
    let mut last = 0;
    let (mut put_back, mut typed_anew) = (false, false);
    for (kind, r, masked) in spans(given) {
        let nth = seen.iter().filter(|k| **k == kind).count();
        let was = old
            .iter()
            .filter(|(k, _)| *k == kind)
            .nth(nth)
            .map(|(_, v)| v.as_str());
        seen.push(kind);
        if !masked {
            typed_anew |= was != Some(&given[r]);
            continue;
        }
        let Some(v) = was else {
            return Err(
                "*** stands for a saved token or password, and none is saved for this place: type the secret itself."
                    .into(),
            );
        };
        out.push_str(&given[last..r.start]);
        out.push_str(v);
        last = r.end;
        put_back = true;
    }
    out.push_str(&given[last..]);
    if out.contains(MASK) {
        return Err(
            "*** stands for a saved token or password: leave it where it was, or type the secret itself."
                .into(),
        );
    }
    if put_back && (typed_anew || user_of(given) != user_of(saved)) {
        return Err(
            "*** stands for a token or password used only with the user name and the values shown as *** it was given with: type the secret itself."
                .into(),
        );
    }
    Ok(out)
}

/// The template with the addresses put in.
pub fn fill(url: &str, v4: Option<std::net::Ipv4Addr>, v6: Option<std::net::Ipv6Addr>) -> String {
    let v4 = v4.map(|a| encode_component(&a.to_string())).unwrap_or_default();
    let v6 = v6.map(|a| encode_component(&a.to_string())).unwrap_or_default();
    url.replace(V6, &v6).replace(V4, &v4)
}

/// Whether a template's answer is a refusal by its text.
pub fn refused(body: &str) -> bool {
    let t = body.trim_start().to_ascii_lowercase();
    REFUSALS.iter().any(|w| t.starts_with(w))
}

/// A template's user and password (`user:password@` or `token@`), taken
/// out of the address: they are sent as HTTP Basic authentication.
pub fn split_user(url: &str) -> (String, Option<(String, String)>) {
    let Some(start) = url.find("://").map(|i| i + 3) else {
        return (url.to_owned(), None);
    };
    let rest = &url[start..];
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    match rest[..auth_end].rfind('@') {
        Some(at) => {
            let info = &rest[..at];
            let (u, p) = info.split_once(':').unwrap_or((info, ""));
            (
                format!("{}{}", &url[..start], &rest[at + 1..]),
                Some((u.to_owned(), p.to_owned())),
            )
        }
        None => (url.to_owned(), None),
    }
}

/// Checks a template a person typed: `https://`, a host, at most
/// [`MAX_LEN`] characters, no spaces or control characters.
pub fn check(url: &str) -> Result<(), String> {
    if url.starts_with("http://") {
        return Err(
            "Only https:// addresses are sent: over plain HTTP the token would travel unencrypted.".into(),
        );
    }
    if !url.starts_with("https://") {
        return Err("The address begins with https://.".into());
    }
    if url.chars().count() > MAX_LEN {
        return Err(format!("The address is longer than {MAX_LEN} characters."));
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("The address has spaces or line breaks in it.".into());
    }
    let (plain, _) = split_user(&fill(
        url,
        Some(std::net::Ipv4Addr::new(192, 0, 2, 1)),
        Some(std::net::Ipv6Addr::LOCALHOST),
    ));
    homesm_modkit::https::parse_url(&plain).map_err(|e| format!("The address cannot be read: {e}."))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    const DUCK: &str = "https://www.duckdns.org/update?domains=home&token=0f3c1a2b-made-up-token&ip={{ip}}";

    #[test]
    fn secrets_are_masked_and_put_back() {
        let (shown, any) = mask(DUCK);
        assert!(any);
        assert_eq!(
            shown,
            "https://www.duckdns.org/update?domains=home&token=***&ip={{ip}}"
        );
        assert_eq!(unmask(&shown, DUCK).unwrap(), DUCK);
        // A new secret typed in its place is taken as it is.
        let typed = "https://www.duckdns.org/update?domains=home&token=another-1234&ip={{ip}}";
        assert_eq!(unmask(typed, DUCK).unwrap(), typed);
        // *** where nothing was saved.
        assert!(unmask("https://h.example/u?pass=***", DUCK).is_err());
        let all = "https://me:pw@h.example/abc123def456ghi/x?apikey=K&q=1&abcdefgh12345&ip={{ip}}";
        let (shown, _) = mask(all);
        assert_eq!(
            shown,
            "https://me:***@h.example/***/x?apikey=***&q=***&***&ip={{ip}}"
        );
        assert_eq!(unmask(&shown, all).unwrap(), all);
        let (shown, _) = mask("https://tok3n@h.example/u");
        assert_eq!(shown, "https://***@h.example/u");
        // A short path segment or one of letters only is no secret.
        assert_eq!(
            mask("https://h.example/nic/update?hostname=x").0,
            "https://h.example/nic/update?hostname=x"
        );
        assert_eq!(
            secret_values(all),
            vec!["pw", "abc123def456ghi", "K", "1", "abcdefgh12345"]
        );
    }

    /// A `***` is put back only beside the user name and the other secrets
    /// it was given with: another user of `user:password@`, or any value
    /// typed where the saved address has a secret, beside a `***`, is
    /// refused. The same values typed again, a name, an address or a path
    /// changed, or no `***` at all, are taken.
    #[test]
    fn a_secret_is_put_back_only_beside_what_it_was_given_with() {
        const BESIDE: &str = "*** stands for a token or password used only with the user name and the values shown as *** it was given with: type the secret itself.";
        let saved = "https://me:pw@h.example/abc123def456ghi/x?user=me&pass=P&k=1&k=2&abcdefgh12345&hostname=a&ip={{ip}}";
        for refused in [
            // Another user of user:password@, none, or a token in its place.
            "https://other:***@h.example/***/x?user=***&pass=***&k=***&k=***&***&hostname=a&ip={{ip}}",
            "https://h.example/***/x?user=***&pass=***&k=***&k=***&***&hostname=a&ip={{ip}}",
            // A value typed where a secret was, beside a ***.
            "https://me:***@h.example/***/x?user=other&pass=***&k=***&k=***&***&hostname=a&ip={{ip}}",
            "https://me:pw2@h.example/***/x?user=***&pass=***&k=***&k=***&***&hostname=a&ip={{ip}}",
            "https://me:***@h.example/zyx987wvu654tsr/x?user=***&pass=***&k=***&k=***&***&hostname=a&ip={{ip}}",
            "https://me:***@h.example/***/x?user=***&pass=***&k=***&k=***&bcdefghi23456&hostname=a&ip={{ip}}",
            // The second of two values of one name typed as the first was.
            "https://me:***@h.example/***/x?user=***&pass=***&k=***&k=1&***&hostname=a&ip={{ip}}",
            // A secret added beside a ***.
            "https://me:***@h.example/***/x?user=***&pass=***&k=***&k=***&***&id=7&hostname=a&ip={{ip}}",
        ] {
            assert_eq!(unmask(refused, saved).unwrap_err(), BESIDE, "{refused}");
        }
        for (given, full) in [
            (
                "https://me:***@h.example/***/x?user=me&pass=***&k=1&k=***&***&hostname=b&ip={{ip}}&ipv6={{ip6}}",
                "https://me:pw@h.example/abc123def456ghi/x?user=me&pass=P&k=1&k=2&abcdefgh12345&hostname=b&ip={{ip}}&ipv6={{ip6}}",
            ),
            (
                "https://me:***@h.example/v2/***/x?pass=***&user=***&k=***&k=***&***&hostname=a",
                "https://me:pw@h.example/v2/abc123def456ghi/x?pass=P&user=me&k=1&k=2&abcdefgh12345&hostname=a",
            ),
            // Nothing put back: everything typed is taken as it is.
            (
                "https://other:pw9@h.example/u?user=other&pass=Q",
                "https://other:pw9@h.example/u?user=other&pass=Q",
            ),
        ] {
            assert_eq!(unmask(given, saved).unwrap(), full, "{given}");
        }
        // A token of token@ is a secret of its own kind.
        assert_eq!(
            unmask("https://***@h.example/u?k=***", "https://tok3n@h.example/u?k=1").unwrap(),
            "https://tok3n@h.example/u?k=1"
        );
        assert_eq!(
            unmask("https://t2@h.example/u?k=***", "https://tok3n@h.example/u?k=1").unwrap_err(),
            BESIDE
        );
    }

    /// Beside a `***`, every part shown as it is may change and the
    /// secrets stay: the path but for a segment that may be secret, the
    /// parameters of [`PLAIN`] and their values, a short query item, `{{ip}}`
    /// and `{{ip6}}`. No address says which plain part is a user name, so a
    /// user name shown as it is (in the path, under `name=`) may change
    /// too. A secret's place is its kind and name: a `***` under another
    /// name has none saved.
    #[test]
    fn parts_shown_as_they_are_may_change_beside_a_secret() {
        let saved = "https://h.example/me/update?hostname=a.example.org&name=me&abc&pass=P&ip={{ip}}";
        assert_eq!(
            unmask(
                "https://h.example/you/v2?host=b.example.org&name=you&xyz&pass=***&myip={{ip}}&ipv6={{ip6}}",
                saved
            )
            .unwrap(),
            "https://h.example/you/v2?host=b.example.org&name=you&xyz&pass=P&myip={{ip}}&ipv6={{ip6}}"
        );
        assert!(
            unmask(
                "https://h.example/me/update?hostname=a.example.org&password=***",
                saved
            )
            .unwrap_err()
            .contains("none is saved for this place")
        );
    }

    /// A value in a place shown as `***` may be left out, but not changed
    /// or added: the secrets put back go without it, to the same host. The
    /// user of `user:password@` may not be left out.
    #[test]
    fn a_value_shown_as_a_secret_may_be_left_out_but_not_changed() {
        let saved = "https://h.example/u?user=me&pass=P0assword1&ip={{ip}}";
        assert_eq!(mask(saved).0, "https://h.example/u?user=***&pass=***&ip={{ip}}");
        for (given, full) in [
            (
                "https://h.example/u?pass=***&ip={{ip}}",
                "https://h.example/u?pass=P0assword1&ip={{ip}}",
            ),
            // Beside a name of the plain list, which may change.
            (
                "https://h.example/u?name=other&pass=***&ip={{ip}}",
                "https://h.example/u?name=other&pass=P0assword1&ip={{ip}}",
            ),
        ] {
            assert_eq!(unmask(given, saved).unwrap(), full, "{given}");
        }
        for refused in [
            "https://h.example/u?user=other&pass=***&ip={{ip}}",
            "https://h.example/u?user=***&pass=***&key=k&ip={{ip}}",
        ] {
            assert!(
                unmask(refused, saved)
                    .unwrap_err()
                    .contains("used only with the user name"),
                "{refused}"
            );
        }
        let userinfo = "https://me:P0assword1@h.example/u?k=K1&ip={{ip}}";
        assert_eq!(
            unmask("https://me:***@h.example/u?ip={{ip}}", userinfo).unwrap(),
            "https://me:P0assword1@h.example/u?ip={{ip}}"
        );
        assert!(unmask("https://h.example/u?k=***&ip={{ip}}", userinfo).is_err());
    }

    /// No guess by a parameter's name: every value is hidden but a name's.
    #[test]
    fn every_query_value_but_a_names_is_masked() {
        for (url, shown) in [
            (
                "https://ipv4.api.hosting.example/dns/v1/dyndns?q=Zm9v.YmFyYmF6",
                "https://ipv4.api.hosting.example/dns/v1/dyndns?q=***",
            ),
            (
                "https://h.example/u?access_token=t0k&apiToken=x&p=y&sig=z&hostname=home.example.org&myip={{ip}}",
                "https://h.example/u?access_token=***&apiToken=***&p=***&sig=***&hostname=home.example.org&myip={{ip}}",
            ),
            // A bare base64 item, padded.
            (
                "https://free.example/dynamic/update.php?VXNlcm5hbWU6MTIzNDU2Nzg5MA==",
                "https://free.example/dynamic/update.php?***",
            ),
            // A long path segment of any kind.
            (
                "https://sync.example/u/Ab.cd~ef.gh~ij.kl~mn.op/?address={{ip}}",
                "https://sync.example/u/***/?address={{ip}}",
            ),
        ] {
            assert_eq!(mask(url).0, shown);
            assert_eq!(unmask(shown, url).unwrap(), url);
        }
        // However many: every one.
        let url = format!(
            "https://h.example/?{}",
            (0..20)
                .map(|i| format!("k{i}=v{i}"))
                .collect::<Vec<_>>()
                .join("&")
        );
        assert_eq!(mask(&url).0.matches(MASK).count(), 20);
        assert_eq!(unmask(&mask(&url).0, &url).unwrap(), url);
    }

    #[test]
    fn addresses_are_put_in_encoded() {
        let url = "https://h.example/u?ip={{ip}}&ip6={{ip6}}&again={{ip}}";
        assert_eq!(
            fill(
                url,
                Some("203.0.113.7".parse().unwrap()),
                Some("2001:db8::7".parse().unwrap())
            ),
            "https://h.example/u?ip=203.0.113.7&ip6=2001%3Adb8%3A%3A7&again=203.0.113.7"
        );
        assert_eq!(fill(url, None, None), "https://h.example/u?ip=&ip6=&again=");
    }

    #[test]
    fn refusal_words_are_read_as_the_firmware_reads_them() {
        for w in [
            "KO",
            "badauth",
            "nohost",
            "notfqdn host",
            "abuse",
            "911",
            "!donator",
            "ERROR: x",
            "failed",
            "  bad",
        ] {
            assert!(refused(w), "{w}");
        }
        for w in ["OK", "good 203.0.113.7", "nochg 203.0.113.7", "", "updated"] {
            assert!(!refused(w), "{w}");
        }
    }

    #[test]
    fn templates_are_checked() {
        assert!(check(DUCK).is_ok());
        assert!(
            check("http://h.example/?ip={{ip}}")
                .unwrap_err()
                .contains("https://")
        );
        assert!(check("ftp://h.example/").is_err());
        assert!(check("https://h.example/a b").is_err());
        assert!(check(&format!("https://h.example/{}", "a".repeat(500))).is_err());
        assert!(check("https://user:pw@h.example/u?ip={{ip}}").is_ok());
        let (plain, user) = split_user("https://user:pw@h.example/u?ip=1");
        assert_eq!(plain, "https://h.example/u?ip=1");
        assert_eq!(user, Some(("user".into(), "pw".into())));
    }
}
