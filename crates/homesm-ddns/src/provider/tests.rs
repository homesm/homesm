#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};

use homesm_oauth::testing::{Answer, Fake, Seen};

use super::*;
use crate::store::{ECHO_DEFAULT, FORMAT};

fn settings(provider: Provider, name: &str) -> Settings {
    Settings {
        format: FORMAT,
        provider,
        name: name.into(),
        user: "me@example.org".into(),
        server: String::new(),
        check_minutes: 5,
        ipv6: false,
        echo: ECHO_DEFAULT.into(),
    }
}

fn endpoints(f: &Fake) -> Endpoints {
    Endpoints {
        duckdns: f.url.clone(),
        cloudflare: f.url.clone(),
        desec: f.url.clone(),
        noip: f.url.clone(),
        dynu: f.url.clone(),
        dyndns2_scheme: "http",
        echo_fallback: f.url.clone(),
        echo_default: f.url.clone(),
    }
}

const V4: Ipv4Addr = Ipv4Addr::new(203, 0, 113, 7);

fn v6() -> Ipv6Addr {
    "2001:db8::7".parse().unwrap()
}

/// One update against a fake that answers `answer`; what it saw and the outcome.
async fn once(
    provider: Provider,
    v6: Option<Ipv6Addr>,
    answer: impl Fn(&Seen) -> Answer + Send + Sync + 'static,
) -> (Seen, Outcome) {
    let f = Fake::start(answer).await;
    let mut s = settings(provider, "home.example.org");
    s.server = f.url.trim_start_matches("http://").to_owned();
    let tpl = format!("{}/u?h=home&token=made-up-token-1&ip={{{{ip}}}}", f.url);
    let u = Update {
        settings: &s,
        secret: "made-up-secret",
        template: &tpl,
        v4: Some(V4),
        v6,
    };
    let o = update(&Client::new(Vec::new()), &endpoints(&f), &u, 0).await;
    (f.seen().pop().unwrap(), o)
}

fn text(status: u16, body: &str) -> Answer {
    Answer::bytes(status, "text/plain", body.as_bytes().to_vec())
}

fn basic_of(seen: &Seen) -> String {
    let b = seen
        .header("authorization")
        .unwrap()
        .strip_prefix("Basic ")
        .unwrap();
    String::from_utf8(base64::engine::general_purpose::STANDARD.decode(b).unwrap()).unwrap()
}

#[tokio::test]
async fn duckdns_takes_the_token_in_the_address() {
    let (seen, o) = once(Provider::Duckdns, Some(v6()), |_| text(200, "OK")).await;
    assert_eq!(o, Outcome::Accepted);
    assert_eq!(seen.method, "GET");
    assert_eq!(seen.path(), "/update");
    // home.example.org is no DuckDNS name: it is sent as it is; a
    // name under duckdns.org is sent without the suffix.
    assert_eq!(seen.query("domains").unwrap(), "home.example.org");
    assert_eq!(seen.query("token").unwrap(), "made-up-secret");
    assert_eq!(seen.query("ip").unwrap(), "203.0.113.7");
    assert_eq!(seen.query("ipv6").unwrap(), "2001:db8::7");
    assert!(seen.header("user-agent").unwrap().starts_with("HomeSM/"));
    assert!(
        seen.header("user-agent")
            .unwrap()
            .ends_with("(+https://home-sm.com)")
    );
    assert_eq!(
        seen.headers
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case("user-agent"))
            .count(),
        1
    );
    let s = settings(Provider::Duckdns, "myhome.duckdns.org");
    let ep = Endpoints::default();
    let r = plain_request(
        &ep,
        &Update {
            settings: &s,
            secret: "t",
            template: "",
            v4: Some(V4),
            v6: None,
        },
    );
    assert_eq!(
        r.url,
        "https://www.duckdns.org/update?domains=myhome&token=t&ip=203.0.113.7"
    );
    // Shown by its host alone.
    assert_eq!(r.shown(), "GET www.duckdns.org");
    assert!(!format!("{r:?}").contains("token=t"));
    let (_, o) = once(Provider::Duckdns, None, |_| text(200, "KO")).await;
    assert!(matches!(o, Outcome::Refused(c) if c.contains("KO")));
}

#[tokio::test]
async fn desec_signs_in_with_the_name_and_keeps_aaaa() {
    let (seen, o) = once(Provider::Desec, None, |_| text(200, "good")).await;
    assert_eq!(o, Outcome::Accepted);
    assert_eq!(seen.path(), "/");
    assert_eq!(seen.query("hostname").unwrap(), "home.example.org");
    assert_eq!(seen.query("myipv4").unwrap(), "203.0.113.7");
    assert_eq!(seen.query("myipv6").unwrap(), "preserve");
    assert_eq!(basic_of(&seen), "home.example.org:made-up-secret");
    assert!(!seen.target.contains("made-up-secret"));
    let (seen, _) = once(Provider::Desec, Some(v6()), |_| text(200, "good")).await;
    assert_eq!(seen.query("myipv6").unwrap(), "2001:db8::7");
    let (_, o) = once(Provider::Desec, None, |_| text(404, "")).await;
    assert!(matches!(o, Outcome::Refused(c) if c.contains("404")));
    let (_, o) = once(Provider::Desec, None, |_| text(400, "")).await;
    assert!(matches!(o, Outcome::Refused(_)));
    let (_, o) = once(Provider::Desec, None, |_| text(401, "")).await;
    assert!(matches!(o, Outcome::Refused(c) if c.contains("401")));
}

#[tokio::test]
async fn noip_and_dynu_and_other_dyndns2_services() {
    let (seen, o) = once(Provider::Noip, Some(v6()), |_| text(200, "good 203.0.113.7")).await;
    assert_eq!(o, Outcome::Accepted);
    assert_eq!(seen.path(), "/nic/update");
    assert_eq!(seen.query("hostname").unwrap(), "home.example.org");
    assert_eq!(seen.query("myip").unwrap(), "203.0.113.7,2001:db8::7");
    assert_eq!(basic_of(&seen), "me@example.org:made-up-secret");

    let (seen, o) = once(Provider::Dynu, None, |_| text(200, "nochg 203.0.113.7")).await;
    assert_eq!(o, Outcome::Accepted);
    assert_eq!(seen.query("myip").unwrap(), "203.0.113.7");
    assert_eq!(seen.query("myipv6").unwrap(), "no");
    let (seen, _) = once(Provider::Dynu, Some(v6()), |_| text(200, "good")).await;
    assert_eq!(seen.query("myipv6").unwrap(), "2001:db8::7");

    let (seen, o) = once(Provider::Dyndns2, Some(v6()), |_| text(200, "good")).await;
    assert_eq!(o, Outcome::Accepted);
    assert_eq!(seen.path(), "/nic/update");
    // dyndns2's own form: both in myip, no parameter dyndns2 does not know.
    assert_eq!(seen.query("myip").unwrap(), "203.0.113.7,2001:db8::7");
    assert!(seen.query("myipv6").is_none());
    assert_eq!(basic_of(&seen), "me@example.org:made-up-secret");
    let (seen, _) = once(Provider::Dyndns2, None, |_| text(200, "good")).await;
    assert_eq!(seen.query("myip").unwrap(), "203.0.113.7");
}

#[tokio::test]
async fn an_answer_dyndns2_does_not_give() {
    // No-IP: any error stops the client until the person acts.
    let (_, o) = once(Provider::Noip, None, |_| text(200, "<html>what</html>")).await;
    assert!(matches!(&o, Outcome::Refused(c) if c.contains("No-IP")), "{o:?}");
    // Others: tried again after the pause; a secret echoed is not shown.
    let (_, o) = once(Provider::Dyndns2, None, |_| {
        text(200, "ERR pw=made-up-secret user=me@example.org")
    })
    .await;
    match o {
        Outcome::Trouble(c) => assert!(
            !c.contains("made-up-secret") && !c.contains("me@example.org"),
            "{c}"
        ),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_refused_sign_in_names_what_the_provider_has() {
    let (_, o) = once(Provider::Duckdns, None, |_| text(401, "")).await;
    assert!(
        matches!(&o, Outcome::Refused(c) if c.contains("the token") && !c.contains("user name")),
        "{o:?}"
    );
    let (_, o) = once(Provider::Desec, None, |_| text(401, "")).await;
    assert!(
        matches!(&o, Outcome::Refused(c) if c.contains("the name and the token")),
        "{o:?}"
    );
    let (_, o) = once(Provider::Dynu, None, |_| text(403, "")).await;
    assert!(
        matches!(&o, Outcome::Refused(c) if c.contains("user name and the password")),
        "{o:?}"
    );
}

/// Every row of the answer table, as a dyndns2 service answers it.
#[tokio::test]
async fn every_answer_of_dyndns2() {
    for (status, body, want) in [
        (200, "good 203.0.113.7", "accepted"),
        (200, "nochg 203.0.113.7", "accepted"),
        (200, "good 127.0.0.1", "refused"),
        (200, "badauth", "refused"),
        (200, "!donator", "refused"),
        (200, "notfqdn", "refused"),
        (200, "nohost", "refused"),
        (200, "numhost", "refused"),
        (200, "abuse", "refused"),
        (200, "badagent", "refused"),
        (401, "", "refused"),
        (403, "", "refused"),
        (200, "dnserr", "trouble"),
        (200, "911", "trouble"),
        (200, "servererror", "trouble"),
        (500, "", "trouble"),
        (503, "", "trouble"),
        (200, "<html>what</html>", "trouble"),
        (429, "", "busy"),
    ] {
        let (_, o) = once(Provider::Dynu, None, move |_| {
            text(status, body).header("Retry-After", "120")
        })
        .await;
        let got = match &o {
            Outcome::Accepted => "accepted",
            Outcome::Refused(_) => "refused",
            Outcome::Trouble(_) => "trouble",
            Outcome::Busy(wait, _) => {
                assert_eq!(*wait, Some(120_000));
                "busy"
            }
            other => panic!("{status} {body}: {other:?}"),
        };
        assert_eq!(got, want, "{status} {body}: {o:?}");
        if let Outcome::Refused(c) | Outcome::Trouble(c) = &o {
            assert!(!c.contains("made-up-secret"), "{c}");
        }
    }
}

#[tokio::test]
async fn no_connection_is_said() {
    // A port nothing listens on.
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    drop(l);
    let ep = Endpoints {
        noip: format!("http://127.0.0.1:{port}"),
        ..Endpoints::default()
    };
    let s = settings(Provider::Noip, "home.example.org");
    let u = Update {
        settings: &s,
        secret: "made-up-secret",
        template: "",
        v4: Some(V4),
        v6: None,
    };
    let o = update(&Client::new(Vec::new()), &ep, &u, 0).await;
    assert!(
        matches!(&o, Outcome::Unreachable(e) if !e.contains("made-up-secret")),
        "{o:?}"
    );
}

#[tokio::test]
async fn a_template_is_read_by_its_refusal_words() {
    let (seen, o) = once(Provider::Template, None, |_| text(200, "OK updated")).await;
    assert_eq!(o, Outcome::Accepted);
    assert_eq!(seen.path(), "/u");
    assert_eq!(seen.query("ip").unwrap(), "203.0.113.7");
    assert_eq!(seen.query("token").unwrap(), "made-up-token-1");
    let (_, o) = once(Provider::Template, None, |_| {
        text(200, "KO token made-up-token-1")
    })
    .await;
    match o {
        Outcome::TemplateRefused(c) => assert!(c.contains("KO") && !c.contains("made-up-token-1"), "{c}"),
        other => panic!("{other:?}"),
    }
    let (_, o) = once(Provider::Template, None, |_| text(404, "not found")).await;
    assert!(matches!(o, Outcome::TemplateRefused(_)));
    let (_, o) = once(Provider::Template, None, |_| text(401, "")).await;
    assert!(matches!(o, Outcome::Refused(_)));
    let (_, o) = once(Provider::Template, None, |_| text(502, "")).await;
    assert!(matches!(o, Outcome::Trouble(_)));
    // A user in the address is sent as Basic authentication.
    let f = Fake::start(|_| text(200, "good")).await;
    let tpl = format!("{}/x?ip={{{{ip}}}}", f.url.replace("http://", "http://user:pw@"));
    let s = settings(Provider::Template, "home.example.org");
    let u = Update {
        settings: &s,
        secret: "",
        template: &tpl,
        v4: Some(V4),
        v6: None,
    };
    assert_eq!(
        update(&Client::new(Vec::new()), &endpoints(&f), &u, 0).await,
        Outcome::Accepted
    );
    assert_eq!(basic_of(&f.seen()[0]), "user:pw");
}

#[test]
fn zones_are_tried_by_suffix() {
    assert_eq!(
        zones_of("home.example.co.uk"),
        vec!["home.example.co.uk", "example.co.uk", "co.uk"]
    );
    assert_eq!(zones_of("example.org"), vec!["example.org"]);
    assert!(zones_of("localhost").is_empty());
}

/// A Cloudflare account with the zone example.org and its records.
fn cloudflare_fake(records: Arc<Mutex<Vec<Value>>>) -> impl Fn(&Seen) -> Answer + Send + Sync + 'static {
    move |s: &Seen| {
        assert_eq!(s.bearer(), Some("made-up-secret"));
        let ok = |result: Value| Answer::json(200, json!({"success": true, "errors": [], "result": result}));
        let path = s.path();
        if path == "/client/v4/zones" {
            return ok(if s.query("name").as_deref() == Some("example.org") {
                json!([{"id": "z1", "name": "example.org"}])
            } else {
                json!([])
            });
        }
        let mut recs = records.lock().unwrap();
        match (s.method.as_str(), path) {
            ("GET", "/client/v4/zones/z1/dns_records") => {
                let ty = s.query("type").unwrap();
                // As Cloudflare's reference: name is an object, name.exact
                // its exact match; a plain name is not documented.
                let name = s.query("name.exact");
                let found: Vec<Value> = recs
                    .iter()
                    .filter(|r| r["type"] == ty && name.as_ref().is_none_or(|n| r["name"] == n.as_str()))
                    .cloned()
                    .collect();
                ok(json!(found))
            }
            ("POST", "/client/v4/zones/z1/dns_records") => {
                let mut r = s.json();
                r["id"] = json!(format!("r{}", recs.len() + 1));
                recs.push(r.clone());
                ok(r)
            }
            ("PATCH", p) if p.starts_with("/client/v4/zones/z1/dns_records/") => {
                let id = p.rsplit('/').next().unwrap();
                let r = recs.iter_mut().find(|r| r["id"] == id).unwrap();
                for (k, v) in s.json().as_object().unwrap() {
                    r[k] = v.clone();
                }
                ok(r.clone())
            }
            _ => Answer::json(
                404,
                json!({"success": false, "errors": [{"code": 7003, "message": "no route"}]}),
            ),
        }
    }
}

#[tokio::test]
async fn cloudflare_finds_the_zone_and_makes_or_changes_the_record() {
    let records = Arc::new(Mutex::new(vec![json!({
        "id": "r0", "type": "A", "name": "home.example.org", "content": "198.51.100.1", "proxied": true, "ttl": 1
    })]));
    let f = Fake::start(cloudflare_fake(records.clone())).await;
    let s = settings(Provider::Cloudflare, "home.example.org");
    let ep = endpoints(&f);
    let client = Client::new(Vec::new());
    let u = Update {
        settings: &s,
        secret: "made-up-secret",
        template: "",
        v4: Some(V4),
        v6: Some(v6()),
    };
    assert_eq!(update(&client, &ep, &u, 0).await, Outcome::Accepted);
    let recs = records.lock().unwrap().clone();
    // The A record changed in its content only: proxied stays as it was.
    assert_eq!(recs[0]["content"], "203.0.113.7");
    assert_eq!(recs[0]["proxied"], true);
    let patch = f.seen().into_iter().find(|x| x.method == "PATCH").unwrap();
    assert_eq!(patch.json(), json!({"content": "203.0.113.7"}));
    // The AAAA record was missing: made with TTL 60, not proxied.
    assert_eq!(recs[1]["type"], "AAAA");
    assert_eq!(recs[1]["content"], "2001:db8::7");
    assert_eq!(recs[1]["ttl"], 60);
    assert_eq!(recs[1]["proxied"], false);
    // The zone was looked for by the name's suffixes.
    let zones: Vec<String> = f
        .seen()
        .iter()
        .filter(|x| x.path() == "/client/v4/zones")
        .map(|x| x.query("name").unwrap())
        .collect();
    assert_eq!(zones, vec!["home.example.org", "example.org"]);
    // Again with the same addresses: nothing is changed.
    let before = f.seen().len();
    assert_eq!(update(&client, &ep, &u, 0).await, Outcome::Accepted);
    assert!(f.seen()[before..].iter().all(|x| x.method == "GET"));
    // A name outside every zone of the token.
    let other = settings(Provider::Cloudflare, "home.example.net");
    let u = Update {
        settings: &other,
        secret: "made-up-secret",
        template: "",
        v4: Some(V4),
        v6: None,
    };
    assert!(
        matches!(update(&client, &ep, &u, 0).await, Outcome::Refused(c) if c.contains("no zone") && c.contains("Zone Read"))
    );
}

/// A filter Cloudflare did not apply, and a name with two A records.
#[tokio::test]
async fn cloudflare_changes_only_the_names_own_record() {
    let records = Arc::new(Mutex::new(vec![
        json!({"id": "apex", "type": "A", "name": "example.org", "content": "198.51.100.9"}),
        json!({"id": "r1", "type": "A", "name": "Home.example.org", "content": "198.51.100.1"}),
    ]));
    // Answers every A record of the zone, whatever the name asked.
    let recs = records.clone();
    let f = Fake::start(move |s: &Seen| {
        let ok = |result: Value| Answer::json(200, json!({"success": true, "errors": [], "result": result}));
        match (s.method.as_str(), s.path()) {
            (_, "/client/v4/zones") => ok(json!([{"id": "z1", "name": "example.org"}])),
            ("GET", _) => ok(json!(recs.lock().unwrap().clone())),
            ("PATCH", p) => {
                let id = p.rsplit('/').next().unwrap().to_owned();
                let mut all = recs.lock().unwrap();
                let r = all.iter_mut().find(|r| r["id"] == id.as_str()).unwrap();
                r["content"] = s.json()["content"].clone();
                ok(r.clone())
            }
            _ => Answer::json(404, json!({"success": false, "errors": []})),
        }
    })
    .await;
    let s = settings(Provider::Cloudflare, "home.example.org");
    let u = Update {
        settings: &s,
        secret: "made-up-secret",
        template: "",
        v4: Some(V4),
        v6: None,
    };
    let client = Client::new(Vec::new());
    assert_eq!(update(&client, &endpoints(&f), &u, 0).await, Outcome::Accepted);
    let got = records.lock().unwrap().clone();
    assert_eq!(got[0]["content"], "198.51.100.9", "the zone's apex is left alone");
    assert_eq!(got[1]["content"], "203.0.113.7");
    let asked = f
        .seen()
        .into_iter()
        .find(|x| x.path().ends_with("/dns_records"))
        .unwrap();
    assert_eq!(asked.query("name.exact").unwrap(), "home.example.org");
    // A second A record of the name: refused, nothing changed.
    records
        .lock()
        .unwrap()
        .push(json!({"id": "r2", "type": "A", "name": "home.example.org", "content": "198.51.100.2"}));
    let before = f.seen().len();
    let o = update(&client, &endpoints(&f), &u, 0).await;
    assert!(
        matches!(&o, Outcome::Refused(c) if c.contains("2 A records")),
        "{o:?}"
    );
    assert!(f.seen()[before..].iter().all(|x| x.method == "GET"));
}

#[tokio::test]
async fn cloudflare_refusals_and_trouble() {
    for (status, want) in [
        (401, "refused"),
        (403, "refused"),
        (429, "busy"),
        (500, "trouble"),
        (400, "refused"),
    ] {
        let f = Fake::start(move |_| {
            Answer::json(
                status,
                json!({"success": false, "errors": [{"code": 9109, "message": "Invalid access token"}]}),
            )
        })
        .await;
        let s = settings(Provider::Cloudflare, "home.example.org");
        let u = Update {
            settings: &s,
            secret: "made-up-secret",
            template: "",
            v4: Some(V4),
            v6: None,
        };
        let o = update(&Client::new(Vec::new()), &endpoints(&f), &u, 0).await;
        let got = match o {
            Outcome::Refused(_) => "refused",
            Outcome::Busy(..) => "busy",
            Outcome::Trouble(_) => "trouble",
            other => panic!("{other:?}"),
        };
        assert_eq!(got, want, "{status}");
    }
}
