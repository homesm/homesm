//! The module as the core sees it: the conversations, the state line, what
//! is kept across a restart, against a stand-in of DuckDNS and of the echo
//! service on this machine.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::Path;
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc as chan;

use homesm_oauth::testing::{self, Answer, Core, Fake};

use super::*;

/// The stand-in: `/echo` answers the address set, `/update` DuckDNS's
/// answer set, or, when one is held, an answer that comes when the test
/// sends it.
struct Stand {
    fake: Fake,
    ip: Arc<Mutex<String>>,
    duck: Arc<Mutex<(u16, String)>>,
    held: Arc<Mutex<Option<chan::Receiver<Vec<u8>>>>>,
}

async fn stand() -> Stand {
    let ip = Arc::new(Mutex::new("203.0.113.10".to_owned()));
    let duck = Arc::new(Mutex::new((200, "OK".to_owned())));
    let held = Arc::new(Mutex::new(None));
    let (i, d, h) = (ip.clone(), duck.clone(), held.clone());
    let fake = Fake::start(move |s| {
        if s.path() == "/echo" {
            Answer::bytes(200, "text/plain", format!("{}\n", i.lock().unwrap()).into_bytes())
        } else if let Some(rx) = h.lock().unwrap().take() {
            Answer::stream("text/plain", rx)
        } else {
            let (status, body) = d.lock().unwrap().clone();
            Answer::bytes(status, "text/plain", body.into_bytes())
        }
    })
    .await;
    Stand { fake, ip, duck, held }
}

impl Stand {
    /// The next update's answer waits until the sender sends it and ends.
    fn hold(&self) -> chan::Sender<Vec<u8>> {
        let (tx, rx) = chan::channel(1);
        *self.held.lock().unwrap() = Some(rx);
        tx
    }
    fn updates(&self) -> usize {
        self.fake.count("/update")
    }
    fn endpoints(&self) -> Endpoints {
        Endpoints {
            duckdns: self.fake.url.clone(),
            cloudflare: self.fake.url.clone(),
            desec: self.fake.url.clone(),
            noip: self.fake.url.clone(),
            dynu: self.fake.url.clone(),
            dyndns2_scheme: "http",
            echo_fallback: format!("{}/echo", self.fake.url),
            echo_default: format!("{}/echo", self.fake.url),
        }
    }
}

const TOKEN: &str = "made-up-duck-token-0001";

/// Settings of an earlier name, whose echo is the stand-in's: the module
/// keeps the echo address when it is set up again.
fn earlier(dir: &Path, st: &Stand) {
    let s = Settings {
        format: store::FORMAT,
        provider: Provider::Noip,
        name: "old.example.org".into(),
        user: "u".into(),
        server: String::new(),
        check_minutes: 5,
        ipv6: false,
        echo: format!("{}/echo", st.fake.url),
    };
    store::save_settings(&dir.join("data"), &s).unwrap();
}

/// The module with a router that answers nothing at once.
async fn module(dir: &Path, st: &Stand) -> (Core, JoinHandle<std::io::Result<()>>) {
    let router = Router {
        natpmp: None,
        ssdp: None,
        gateway: None,
    };
    module_with(dir, st, router).await
}

async fn module_with(dir: &Path, st: &Stand, router: Router) -> (Core, JoinHandle<std::io::Result<()>>) {
    let args = testing::args(dir, ID, &[]);
    let endpoint = args.endpoint.clone();
    let task = tokio::spawn(run_with(args, st.endpoints(), Some(router)));
    let (core, _) = Core::begin(&endpoint, ID).await;
    (core, task)
}

/// The state line the module reports last.
async fn line(core: &mut Core, has: &str) -> String {
    let h = core
        .wait("health.changed", |p| {
            p["networks"][0]["detail"]
                .as_str()
                .is_some_and(|d| d.contains(has))
        })
        .await;
    assert_eq!(h["networks"][0]["id"], NETWORK);
    assert!(h["networks"][0].get("type").is_none());
    h["networks"][0]["detail"].as_str().unwrap().to_owned()
}

async fn connect(core: &mut Core) -> Value {
    let (flow, step) = core.start_flow("connect").await;
    assert_eq!(step["kind"], "choice");
    let step = core.step(&flow, json!({"choice": "duckdns"})).await;
    assert_eq!(step["kind"], "form");
    assert_eq!(step["form"]["properties"]["secret"]["format"], "password");
    core.step_through(
        &flow,
        json!({"name": "https://myhome.duckdns.org/", "secret": TOKEN}),
    )
    .await
}

async fn stop(core: Core, task: JoinHandle<std::io::Result<()>>) {
    drop(core);
    task.abort();
    let _ = task.await;
}

#[tokio::test]
async fn an_update_only_when_the_address_changes_and_what_is_kept() {
    let st = stand().await;
    let dir = testing::temp(ID);
    earlier(&dir, &st);
    let (mut core, task) = module(&dir, &st).await;

    // The first update.
    let done = connect(&mut core).await;
    assert_eq!(done["kind"], "done", "{done}");
    assert_eq!(st.updates(), 1);
    let seen = st.fake.last("/update").unwrap();
    assert_eq!(seen.query("domains").unwrap(), "myhome");
    assert_eq!(seen.query("ip").unwrap(), "203.0.113.10");
    let l = line(&mut core, "points to").await;
    assert!(
        l.starts_with("myhome.duckdns.org points to 203.0.113.10, updated "),
        "{l}"
    );

    // A check after a saved change, with the same address: nothing sent.
    let (flow, step) = core.start_flow("settings").await;
    assert_eq!(step["form"]["properties"]["check_minutes"]["minimum"], 1);
    assert_eq!(step["form"]["properties"]["check_minutes"]["maximum"], 1440);
    // Its hint gives the limits, written as the UI writes them in its error.
    let hint = step["form"]["properties"]["check_minutes"]["description"]
        .as_str()
        .unwrap();
    assert!(hint.starts_with("1 to 1,440 minutes (a day). "), "{hint}");
    let s = core.step(&flow, json!({"check_minutes": 1441})).await;
    assert_eq!(s["kind"], "form", "{s}");
    assert_eq!(s["text"], "Check every 1 to 1,440 minutes.");
    assert_eq!(step["form"]["properties"]["ipv6"]["default"], false);
    let s = core
        .step(&flow, json!({"check_minutes": 10, "echo": "http://x.example/"}))
        .await;
    assert!(s["text"].as_str().unwrap().contains("https://"), "{s}");
    let echoes = st.fake.count("/echo");
    let s = core
        .step(&flow, json!({"check_minutes": 10, "ipv6": false}))
        .await;
    assert_eq!(s["kind"], "done", "{s}");
    st.fake.wait_count("/echo", echoes + 1).await;
    core.settle(300).await;
    assert_eq!(st.updates(), 1);
    assert_eq!(
        store::load_settings(&dir.join("data"))
            .unwrap()
            .unwrap()
            .check_minutes,
        10
    );

    // A restart with the address unchanged sends nothing.
    stop(core, task).await;
    let before = st.fake.count("/echo");
    let (mut core, task) = module(&dir, &st).await;
    let l = line(&mut core, "points to 203.0.113.10").await;
    assert!(l.contains("updated"), "{l}");
    st.fake.wait_count("/echo", before + 1).await;
    core.settle(300).await;
    assert_eq!(st.updates(), 1);

    // A new address: sent at the check a saved change makes.
    *st.ip.lock().unwrap() = "203.0.113.11".into();
    let (flow, _) = core.start_flow("settings").await;
    assert_eq!(
        core.step(&flow, json!({"check_minutes": 10})).await["kind"],
        "done"
    );
    st.fake.wait_count("/update", 2).await;
    line(&mut core, "points to 203.0.113.11").await;
    assert_eq!(
        st.fake.last("/update").unwrap().query("ip").unwrap(),
        "203.0.113.11"
    );

    // No secret in what the module said.
    let said = format!("{:?}", core.seen("health.changed"));
    assert!(!said.contains(TOKEN));
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_refusal_stops_the_calls_until_the_person_acts() {
    let st = stand().await;
    let dir = testing::temp(ID);
    earlier(&dir, &st);
    let (mut core, task) = module(&dir, &st).await;
    *st.duck.lock().unwrap() = (200, "KO".into());
    let done = connect(&mut core).await;
    assert_eq!(done["kind"], "error", "{done}");
    // The error and the state line name the ways that mend it: "Set up"
    // for the token or the name, which "Settings" does not hold, and
    // "Update now" to try once more.
    let ways = "Nothing more is sent until you act: “Set up” takes a new token or name, and “Update now” tries once more.";
    let text = done["text"].as_str().unwrap();
    assert!(
        text.contains("KO") && text.ends_with(&format!("The settings are saved. {ways}")),
        "{done}"
    );
    let l = line(&mut core, "refused").await;
    assert!(l.contains("KO") && l.ends_with(ways), "{l}");
    // Settings saved as they were mend nothing: the refusal holds, and the
    // step names the same ways.
    let (flow, _) = core.start_flow("settings").await;
    let s = core.step(&flow, json!({"check_minutes": 5})).await;
    assert_eq!(s["kind"], "done", "{s}");
    assert_eq!(
        s["text"],
        "Nothing changed: the provider's refusal holds. “Set up” takes a new token or name, and “Update now” tries once more."
    );
    core.settle(500).await;
    assert_eq!(st.updates(), 1);
    assert!(store::load_kept(&dir.join("data")).refused.is_some());
    // The settings were kept: they are there after a restart, and the
    // refusal too; nothing is sent, even with a new address.
    stop(core, task).await;
    *st.ip.lock().unwrap() = "203.0.113.12".into();
    let (mut core, task) = module(&dir, &st).await;
    line(&mut core, "refused").await;
    core.settle(500).await;
    assert_eq!(st.updates(), 1);
    // Update now tells the provider again.
    *st.duck.lock().unwrap() = (200, "OK".into());
    let (_, step) = core.start_flow("update").await;
    assert_eq!(step["kind"], "done", "{step}");
    assert_eq!(st.updates(), 2);
    line(&mut core, "points to 203.0.113.12").await;
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// A refusal of every kind (a token, a name, an account, a template's
/// third refusal in a row) names in its error and in the state line the
/// ways that mend it: "Set up" with what that provider's form takes and
/// the provider checks, and "Update now" to try once more; in the dialog
/// of "Update now", which saved nothing, its "Start again" instead. Never
/// "the settings": "Settings" holds only the interval, IPv6 and the
/// address service.
#[tokio::test]
async fn every_refusal_names_the_ways_that_mend_it() {
    let dir = testing::temp(ID);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let (notifier, _requests, _runner) = homesm_modkit::start(info());
    let mut m = Module::new(data, notifier, Endpoints::default(), None);
    let v4: Ipv4Addr = "203.0.113.10".parse().unwrap();
    let held = |takes: &str| {
        format!(
            "Nothing more is sent until you act: “Set up” takes {takes}, and “Update now” tries once more."
        )
    };
    let set = |m: &mut Module, provider: Provider| {
        m.settings = Some(Settings {
            format: store::FORMAT,
            provider,
            name: "h.example.org".into(),
            user: if provider.has_user() {
                "u".into()
            } else {
                String::new()
            },
            server: if provider == Provider::Dyndns2 {
                "dyn.example.net".into()
            } else {
                String::new()
            },
            check_minutes: 5,
            ipv6: false,
            echo: store::ECHO_DEFAULT.into(),
        });
        let template = if provider == Provider::Template {
            "https://dyn.example.net/u?k=made-up".to_owned()
        } else {
            String::new()
        };
        // Given for these settings: the line is the refusal's, not a
        // secret's that is missing.
        let host = provider::destination(&m.endpoints, m.settings.as_ref().unwrap(), &template).unwrap();
        m.secret = Some(Secret {
            format: store::SECRET_FORMAT,
            provider: Some(provider),
            host,
            user: m.settings.as_ref().unwrap().user.clone(),
            name: "h.example.org".into(),
            secret: if provider == Provider::Template {
                String::new()
            } else {
                "made-up".into()
            },
            template,
        });
        m.kept = Kept::default();
    };
    let said = |m: &Module, not_done: &NotDone, why: &str, takes: &str| {
        let err = not_done.said(false);
        assert!(
            err.starts_with(why) && err.ends_with(&format!("The settings are saved. {}", held(takes))),
            "{err}"
        );
        // "Update now": one way to try once more, the dialog's "Start
        // again" (its Back sends nothing); and nothing of settings, which it
        // did not save.
        let now = not_done.said(true);
        assert_eq!(
            now,
            format!(
                "{why}. Nothing more is sent until you act: “Set up” takes {takes}, and “Start again” tries once more."
            )
        );
        let (state, l) = m.line();
        assert_eq!(state, NetworkState::Failed, "{l}");
        assert_eq!(
            l,
            format!("The provider refused the update: {why}. {}", held(takes))
        );
        for text in [err.as_str(), now.as_str(), l.as_str()] {
            assert!(
                !text.contains("settings or") && !text.contains("change a setting"),
                "{text}"
            );
        }
    };
    let token = "a new token or name";
    let password = "a new user name, password or host name";
    // Another dyndns2 service's form asks for its server too.
    let server = "a new server, user name, password or host name";
    let refusals = [
        // A token.
        (
            Provider::Duckdns,
            "DuckDNS refused the token or the name (KO): check both at duckdns.org",
            token,
        ),
        (
            Provider::Cloudflare,
            "Cloudflare refused the token (HTTP 403): it needs the rights Zone Read and DNS Edit on the name's zone",
            token,
        ),
        (
            Provider::Noip,
            "No-IP: the user name or password is wrong (badauth)",
            password,
        ),
        // A name.
        (
            Provider::Desec,
            "deSEC: the name is not a domain of this account (HTTP 404)",
            token,
        ),
        (
            Provider::Dyndns2,
            "dyn.example.net: the name is not in this account (nohost)",
            server,
        ),
        // An account.
        (
            Provider::Dynu,
            "Dynu: this needs a paid account at the provider (!donator)",
            password,
        ),
        (
            Provider::Noip,
            "No-IP: the provider blocked the name for too many updates; unblock it there (abuse)",
            password,
        ),
    ];
    for (provider, why, takes) in refusals {
        set(&mut m, provider);
        let err = m
            .outcome(Outcome::Refused(why.into()), v4, None, now_ms())
            .unwrap_err();
        said(&m, &err, why, takes);
    }
    // A template's refusals: the first ones try again by themselves, the
    // third in a row holds and names the ways.
    set(&mut m, Provider::Template);
    let why = "the service answered HTTP 400: KO";
    for _ in 1..TEMPLATE_REFUSALS {
        let err = m
            .outcome(Outcome::TemplateRefused(why.into()), v4, None, now_ms())
            .unwrap_err()
            .said(false);
        assert!(
            err.contains("it tries again at") && !err.contains("Set up"),
            "{err}"
        );
    }
    let err = m
        .outcome(Outcome::TemplateRefused(why.into()), v4, None, now_ms())
        .unwrap_err();
    // A template's name is only what the state shows: the update address
    // is all it sends.
    said(
        &m,
        &err,
        &format!("{why} (3 times in a row)"),
        "a new update address",
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn the_providers_trouble_pauses_it() {
    let st = stand().await;
    let dir = testing::temp(ID);
    earlier(&dir, &st);
    let (mut core, task) = module(&dir, &st).await;
    *st.duck.lock().unwrap() = (503, String::new());
    let done = connect(&mut core).await;
    assert_eq!(done["kind"], "error");
    let l = line(&mut core, "trouble").await;
    assert!(l.contains("HTTP 503") && l.contains("next try at"), "{l}");
    let kept = store::load_kept(&dir.join("data"));
    let until = kept.paused_until.unwrap();
    assert!(until - now_ms() > TROUBLE_PAUSE_MS - MINUTE, "{kept:?}");
    // Update now waits for the pause too, and a restart keeps it.
    let (_, step) = core.start_flow("update").await;
    assert_eq!(step["kind"], "error");
    assert!(step["text"].as_str().unwrap().contains("next try"), "{step}");
    // So does Set up again with the same name: saved, sent when it ends.
    let (flow, _) = core.start_flow("connect").await;
    core.step(&flow, json!({"choice": "duckdns"})).await;
    let s = core.step(&flow, json!({"name": "myhome"})).await;
    assert_eq!(s["kind"], "done", "{s}");
    assert!(s["text"].as_str().unwrap().contains("is sent at"), "{s}");
    core.settle(300).await;
    assert_eq!(st.updates(), 1);
    assert_eq!(store::load_kept(&dir.join("data")).paused_until, Some(until));
    stop(core, task).await;
    let (mut core, task) = module(&dir, &st).await;
    line(&mut core, "trouble").await;
    core.settle(300).await;
    assert_eq!(st.updates(), 1);
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn secrets_restores_and_forgetting() {
    let st = stand().await;
    let dir = testing::temp(ID);
    earlier(&dir, &st);
    let (mut core, task) = module(&dir, &st).await;
    assert_eq!(connect(&mut core).await["kind"], "done");
    let data = dir.join("data");
    let secret = std::fs::read_to_string(data.join("private/secret.json")).unwrap();
    assert!(secret.contains(TOKEN));
    for f in ["settings.json", "state.json"] {
        assert!(
            !std::fs::read_to_string(data.join(f)).unwrap().contains(TOKEN),
            "{f}"
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&data.join("private")), 0o700);
        assert_eq!(mode(&data.join("private/secret.json")), 0o600);
    }
    // The settings form shows no secret; connect again keeps the token
    // when its field is left empty.
    let (flow, _) = core.start_flow("connect").await;
    let form = core.step(&flow, json!({"choice": "duckdns"})).await;
    assert!(!form.to_string().contains(TOKEN));
    assert_eq!(
        form["form"]["properties"]["name"]["default"],
        "myhome.duckdns.org"
    );
    assert!(
        !form["form"]["required"]
            .as_array()
            .unwrap()
            .contains(&json!("secret"))
    );
    assert_eq!(
        core.step_through(&flow, json!({"name": "myhome"})).await["kind"],
        "done"
    );
    assert_eq!(st.fake.last("/update").unwrap().query("token").unwrap(), TOKEN);
    stop(core, task).await;

    // A restore from another machine brings no private/: the module says
    // what it misses and asks for it again.
    std::fs::remove_dir_all(data.join("private")).unwrap();
    let (mut core, task) = module(&dir, &st).await;
    let l = line(&mut core, "not on this machine").await;
    assert_eq!(
        l,
        "The token for myhome.duckdns.org is not on this machine (a backup keeps no secrets): “Set up” gives it again."
    );
    let (_, step) = core.start_flow("update").await;
    assert_eq!(step["kind"], "error");
    let (flow, _) = core.start_flow("connect").await;
    let form = core.step(&flow, json!({"choice": "duckdns"})).await;
    assert!(
        form["form"]["required"]
            .as_array()
            .unwrap()
            .contains(&json!("secret"))
    );
    let again = core.step(&flow, json!({"name": "myhome"})).await;
    assert_eq!(again["kind"], "form");
    assert!(
        again["text"].as_str().unwrap().contains("token is needed"),
        "{again}"
    );

    // Keeping it changes nothing, and says so as WireGuard's Forget does.
    let (flow, _) = core.start_flow("forget").await;
    let kept = core.step(&flow, json!({"choice": "keep"})).await;
    assert_eq!(
        (&kept["kind"], &kept["title"], &kept["text"]),
        (&json!("done"), &json!("Kept"), &json!("Nothing was changed.")),
        "{kept}"
    );
    assert!(data.join("settings.json").exists());

    // Forget leaves nothing.
    let (flow, step) = core.start_flow("forget").await;
    assert_eq!(step["kind"], "choice");
    assert_eq!(
        core.step(&flow, json!({"choice": "forget"})).await["kind"],
        "done"
    );
    assert_eq!(std::fs::read_dir(&data).unwrap().count(), 0);
    line(&mut core, "Not set up").await;
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// An address template is kept in private/ alone, and no step shows it
/// whole: not the form after a refusal, nor the step Back leads to.
#[tokio::test]
async fn a_template_is_never_shown_whole_nor_kept_in_the_settings() {
    const KEY: &str = "q7Zx-made-up-key";
    let st = stand().await;
    let dir = testing::temp(ID);
    earlier(&dir, &st);
    let (mut core, task) = module(&dir, &st).await;
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let closed = l.local_addr().unwrap().port();
    drop(l);
    let tpl = format!("https://127.0.0.1:{closed}/dyn?apitoken={KEY}&ip={{{{ip}}}}");
    let (flow, _) = core.start_flow("connect").await;
    core.step(&flow, json!({"choice": "template"})).await;
    // Too long: refused, and the form comes back with the key as ***.
    let long = format!("{tpl}&pad={}", "a".repeat(460));
    let s = core
        .step(&flow, json!({"name": "home.example.org", "address": long}))
        .await;
    assert_eq!(s["kind"], "form", "{s}");
    assert!(!s.to_string().contains(KEY), "{s}");
    // The shown form sent back, shortened: its *** is the key given before.
    let shown = s["form"]["properties"]["address"]["default"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(shown.contains("apitoken=***"), "{shown}");
    let fixed = shown.split("&pad=").next().unwrap().to_owned();
    let done = core
        .step_through(&flow, json!({"name": "home.example.org", "address": fixed}))
        .await;
    // Nothing answers there: the first update fails.
    assert_eq!(done["kind"], "error", "{done}");
    assert!(!done.to_string().contains(KEY), "{done}");
    let back = core.step(&flow, json!({})).await;
    assert_eq!(back["kind"], "form", "{back}");
    assert!(!back.to_string().contains(KEY), "{back}");
    let data = dir.join("data");
    let secret = std::fs::read_to_string(data.join("private/secret.json")).unwrap();
    assert!(secret.contains(&format!("apitoken={KEY}&ip=")), "{secret}");
    let settings = std::fs::read_to_string(data.join("settings.json")).unwrap();
    assert!(!settings.contains("apitoken"), "{settings}");
    // A new conversation shows the saved one as ***.
    let (flow, _) = core.start_flow("connect").await;
    let form = core.step(&flow, json!({"choice": "template"})).await;
    assert!(!form.to_string().contains(KEY), "{form}");
    assert_eq!(
        form["form"]["properties"]["address"]["default"],
        format!("https://127.0.0.1:{closed}/dyn?apitoken=***&ip={{{{ip}}}}")
    );
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn forms_refuse_what_cannot_work() {
    let st = stand().await;
    let dir = testing::temp(ID);
    earlier(&dir, &st);
    let (mut core, task) = module(&dir, &st).await;
    let (flow, _) = core.start_flow("connect").await;
    let _ = core.step(&flow, json!({"choice": "duckdns"})).await;
    let s = core
        .step(&flow, json!({"name": "home.example.org", "secret": TOKEN}))
        .await;
    assert!(s["text"].as_str().unwrap().contains("duckdns.org"), "{s}");
    let (flow, _) = core.start_flow("connect").await;
    let _ = core.step(&flow, json!({"choice": "template"})).await;
    let s = core
        .step(
            &flow,
            json!({"name": "home.example.org", "address": "http://h.example.org/u?ip={{ip}}"}),
        )
        .await;
    assert!(s["text"].as_str().unwrap().contains("https://"), "{s}");
    let (flow, _) = core.start_flow("connect").await;
    let _ = core.step(&flow, json!({"choice": "dyndns2"})).await;
    let s = core
        .step(&flow, json!({"server": "dyn.example.net/nic/update", "name": "h.example.net", "user": "u", "secret": "p"}))
        .await;
    assert!(s["text"].as_str().unwrap().starts_with("Server:"), "{s}");
    assert_eq!(st.updates(), 0);
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// A conversation is answered by its own round: not by a check a saved
/// change queued behind it.
#[tokio::test]
async fn a_conversation_gets_its_own_rounds_answer() {
    let st = stand().await;
    let dir = testing::temp(ID);
    earlier(&dir, &st);
    let (mut core, task) = module(&dir, &st).await;
    let tx = st.hold();
    let (flow, _) = core.start_flow("connect").await;
    core.step(&flow, json!({"choice": "duckdns"})).await;
    let s = core.step(&flow, json!({"name": "myhome", "secret": TOKEN})).await;
    assert_eq!(s["kind"], "progress", "{s}");
    st.fake.wait_count("/update", 1).await;
    // A saved change while the first update waits for its answer.
    let (other, _) = core.start_flow("settings").await;
    assert_eq!(
        core.step(&other, json!({"check_minutes": 7})).await["kind"],
        "done"
    );
    tx.send(b"KO".to_vec()).await.unwrap();
    drop(tx);
    let got = core.moved(&flow).await;
    assert_eq!(got["kind"], "error", "{got}");
    assert!(got["text"].as_str().unwrap().contains("KO"), "{got}");
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn forgetting_ends_a_conversation_that_waits() {
    let st = stand().await;
    let dir = testing::temp(ID);
    earlier(&dir, &st);
    let (mut core, task) = module(&dir, &st).await;
    let tx = st.hold();
    let (flow, _) = core.start_flow("connect").await;
    core.step(&flow, json!({"choice": "duckdns"})).await;
    let s = core.step(&flow, json!({"name": "myhome", "secret": TOKEN})).await;
    assert_eq!(s["kind"], "progress", "{s}");
    let (f, _) = core.start_flow("forget").await;
    assert_eq!(core.step(&f, json!({"choice": "forget"})).await["kind"], "done");
    let got = core.moved(&flow).await;
    assert_eq!(got["kind"], "error", "{got}");
    assert!(got["text"].as_str().unwrap().contains("forgotten"), "{got}");
    drop(tx);
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// Back from an error step goes back (module protocol, "Steps"), to a step
/// that sends and saves nothing by itself: "Update now", whose only step
/// is the update, answers its error again, and "Start again" (a new
/// conversation) tries once more, as its error says; connect's first
/// update goes back to its form, which carries the error's text; a
/// conversation refused at its start begins again. Never a success that
/// did not happen.
#[tokio::test]
async fn back_from_an_error_goes_back() {
    let st = stand().await;
    let dir = testing::temp(ID);
    earlier(&dir, &st);
    let (mut core, task) = module(&dir, &st).await;
    assert_eq!(connect(&mut core).await["kind"], "done");

    // Update now, refused: it names the provider, and the one way it names
    // to try once more is "Start again"; it saved no settings and says none.
    *st.duck.lock().unwrap() = (200, "KO".into());
    let s = core.ok("setup.start", json!({"flow": "update"})).await;
    let flow = s["flow_id"].clone();
    assert_eq!(s["step"]["kind"], "progress", "{s}");
    assert_eq!(
        s["step"]["text"],
        "Telling DuckDNS where myhome.duckdns.org points."
    );
    let refused = core.moved(&flow).await;
    assert_eq!(refused["kind"], "error", "{refused}");
    let text = refused["text"].as_str().unwrap();
    assert!(
        text.contains("KO")
            && text.ends_with(
                "Nothing more is sent until you act: “Set up” takes a new token or name, and “Start again” tries once more."
            )
            && !text.contains("The settings are saved")
            && !text.contains("Update now"),
        "{text}"
    );
    assert_eq!(st.updates(), 2);
    // Back is the error again, word for word, and sends nothing.
    assert_eq!(core.step(&flow, json!({})).await, refused);
    core.settle(300).await;
    assert_eq!(st.updates(), 2);
    // Start again: a new update, refused again.
    let (_, again) = core.start_flow("update").await;
    assert_eq!(again["kind"], "error", "{again}");
    assert_eq!(st.updates(), 3);
    // Accepted the next time: done, and it stays done.
    *st.duck.lock().unwrap() = (200, "OK".into());
    let (flow, ok) = core.start_flow("update").await;
    assert_eq!(ok["kind"], "done", "{ok}");
    assert_eq!(st.updates(), 4);
    assert_eq!(core.step(&flow, json!({})).await, ok);

    // Connect's first update, refused: Back is the form it came from,
    // filled in, with the error's text, and nothing more is sent.
    *st.duck.lock().unwrap() = (200, "KO".into());
    let (flow, _) = core.start_flow("connect").await;
    core.step(&flow, json!({"choice": "duckdns"})).await;
    let refused = core.step_through(&flow, json!({"name": "myhome"})).await;
    assert_eq!(refused["kind"], "error", "{refused}");
    assert!(
        !refused["text"].as_str().unwrap().contains("Start again"),
        "{refused}"
    );
    let back = core.step(&flow, json!({})).await;
    assert_eq!(back["kind"], "form", "{back}");
    assert_eq!(back["title"], "DuckDNS");
    assert_eq!(back["text"], refused["text"], "{back}");
    assert_eq!(back["form"]["properties"]["name"]["default"], "myhome");
    core.settle(300).await;
    assert_eq!(st.updates(), 5);

    // Nothing set up: Update now is refused at its start, and its Back is
    // that error again, also once a name is set up; Start again updates.
    let (f, step) = core.start_flow("forget").await;
    assert_eq!(step["choices"][0]["id"], "keep", "the safe choice first: {step}");
    assert_eq!(core.step(&f, json!({"choice": "forget"})).await["kind"], "done");
    let (flow, step) = core.start_flow("update").await;
    assert_eq!(
        (&step["kind"], &step["title"]),
        (&json!("error"), &json!("Not set up"))
    );
    assert_eq!(core.step(&flow, json!({})).await, step);
    *st.duck.lock().unwrap() = (200, "OK".into());
    assert_eq!(connect(&mut core).await["kind"], "done");
    let before = st.updates();
    assert_eq!(core.step(&flow, json!({})).await, step);
    core.settle(300).await;
    assert_eq!(st.updates(), before);
    let (_, now) = core.start_flow("update").await;
    assert_eq!(now["kind"], "done", "{now}");
    assert_eq!(st.updates(), before + 1);

    // Settings and Forget refused at their start begin again with Back:
    // refused while nothing is set up, their first step once it is.
    let (f, _) = core.start_flow("forget").await;
    assert_eq!(core.step(&f, json!({"choice": "forget"})).await["kind"], "done");
    let (flow, step) = core.start_flow("settings").await;
    assert_eq!(step["title"], "Not set up", "{step}");
    assert_eq!(core.step(&flow, json!({})).await["title"], "Not set up");
    assert_eq!(connect(&mut core).await["kind"], "done");
    assert_eq!(core.step(&flow, json!({})).await["kind"], "form");
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// An answer is read as an answer to the step the module last sent in that
/// conversation (module protocol, "Steps"). `{}`, the UI's "Ask again" on a
/// progress step, and a form's fields or a choice sent to that step change
/// nothing: the answer is the same step, word for word, nothing is saved,
/// the round goes on and the step it ends with still comes. The same
/// answers to a done step are that step again, and change and send
/// nothing. Each conversation's progress and done steps: Set up's first
/// update, "Update now", "Settings" and "Forget".
#[tokio::test]
async fn an_answer_to_a_progress_or_done_step_changes_nothing() {
    let st = stand().await;
    let dir = testing::temp(ID);
    earlier(&dir, &st);
    let (mut core, task) = module(&dir, &st).await;
    let data = dir.join("data");
    let other_form = json!({"name": "other", "secret": "made-up-duck-token-0002"});

    // Set up's first update, its answer held at the provider.
    let tx = st.hold();
    let (flow, _) = core.start_flow("connect").await;
    core.step(&flow, json!({"choice": "duckdns"})).await;
    let first = core.step(&flow, json!({"name": "myhome", "secret": TOKEN})).await;
    assert_eq!(
        (&first["kind"], &first["title"], &first["text"]),
        (
            &json!("progress"),
            &json!("The first update"),
            &json!("Saved. Telling DuckDNS where myhome.duckdns.org points.")
        ),
        "{first}"
    );
    st.fake.wait_count("/update", 1).await;
    for again in [json!({}), other_form.clone(), json!({"choice": "cloudflare"})] {
        assert_eq!(core.step(&flow, again.clone()).await, first, "{again}");
    }
    let saved = store::load_settings(&data).unwrap().unwrap();
    assert_eq!(saved.name, "myhome.duckdns.org");
    assert_eq!(store::load_secret(&data).unwrap().unwrap().secret, TOKEN);
    assert_eq!(st.updates(), 1);
    tx.send(b"OK".to_vec()).await.unwrap();
    drop(tx);
    let done = core.moved(&flow).await;
    assert_eq!(done["kind"], "done", "{done}");
    for again in [json!({}), other_form.clone()] {
        assert_eq!(core.step(&flow, again.clone()).await, done, "{again}");
    }
    assert_eq!(store::load_secret(&data).unwrap().unwrap().secret, TOKEN);

    // "Update now", held as well.
    let tx = st.hold();
    let s = core.ok("setup.start", json!({"flow": "update"})).await;
    let flow = s["flow_id"].clone();
    let updating = s["step"].clone();
    assert_eq!(
        (&updating["kind"], &updating["text"]),
        (
            &json!("progress"),
            &json!("Telling DuckDNS where myhome.duckdns.org points.")
        ),
        "{updating}"
    );
    st.fake.wait_count("/update", 2).await;
    for again in [json!({}), json!({"choice": "keep"})] {
        assert_eq!(core.step(&flow, again.clone()).await, updating, "{again}");
    }
    assert_eq!(st.updates(), 2);
    tx.send(b"OK".to_vec()).await.unwrap();
    drop(tx);
    let done = core.moved(&flow).await;
    assert_eq!(done["kind"], "done", "{done}");
    assert_eq!(core.step(&flow, json!({})).await, done);

    // "Settings": its done step, with the form's fields sent to it again.
    let (flow, _) = core.start_flow("settings").await;
    let saved = core.step(&flow, json!({"check_minutes": 7})).await;
    assert_eq!(saved["kind"], "done", "{saved}");
    for again in [json!({}), json!({"check_minutes": 9})] {
        assert_eq!(core.step(&flow, again.clone()).await, saved, "{again}");
    }
    assert_eq!(store::load_settings(&data).unwrap().unwrap().check_minutes, 7);

    // "Forget": "Kept" stays kept, "Forgotten" stays forgotten.
    let (flow, _) = core.start_flow("forget").await;
    let kept = core.step(&flow, json!({"choice": "keep"})).await;
    assert_eq!((&kept["kind"], &kept["title"]), (&json!("done"), &json!("Kept")));
    for again in [json!({}), json!({"choice": "forget"})] {
        assert_eq!(core.step(&flow, again.clone()).await, kept, "{again}");
    }
    assert!(store::load_settings(&data).unwrap().is_some());
    let (flow, _) = core.start_flow("forget").await;
    let gone = core.step(&flow, json!({"choice": "forget"})).await;
    assert_eq!(gone["title"], "Forgotten", "{gone}");
    for again in [json!({}), json!({"choice": "keep"})] {
        assert_eq!(core.step(&flow, again.clone()).await, gone, "{again}");
    }
    assert!(store::load_settings(&data).unwrap().is_none());
    assert_eq!(st.updates(), 2);
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// The tokens of the updates DuckDNS got, in order.
fn tokens(st: &Stand) -> Vec<String> {
    st.fake
        .seen()
        .iter()
        .filter(|s| s.path().starts_with("/update"))
        .map(|s| s.query("token").unwrap_or_default())
        .collect()
}

/// A `{}` sent to the progress step (the UI's "Ask again") that the module
/// reads after the round's error went out as `setup.updated`: the core
/// passes it on when the update had not reached it yet. It is read as Back
/// from that error (module protocol, "Steps"), which sends and saves
/// nothing: Set up's is its form with the error's text, so that the person
/// reads why; "Update now"'s is the error again, word for word.
#[tokio::test]
async fn an_ask_again_that_crosses_an_error_sends_and_saves_nothing() {
    let st = stand().await;
    let dir = testing::temp(ID);
    earlier(&dir, &st);
    let (mut core, task) = module(&dir, &st).await;
    let data = dir.join("data");

    // Set up's first update, refused while the {} was on its way.
    *st.duck.lock().unwrap() = (200, "KO".into());
    let tx = st.hold();
    let (flow, _) = core.start_flow("connect").await;
    core.step(&flow, json!({"choice": "duckdns"})).await;
    let first = core.step(&flow, json!({"name": "myhome", "secret": TOKEN})).await;
    assert_eq!(first["kind"], "progress", "{first}");
    st.fake.wait_count("/update", 1).await;
    tx.send(b"KO".to_vec()).await.unwrap();
    drop(tx);
    let refused = core.moved(&flow).await;
    assert_eq!(refused["kind"], "error", "{refused}");
    assert!(refused["text"].as_str().unwrap().contains("KO"), "{refused}");
    let crossed = core.step(&flow, json!({})).await;
    assert_eq!(
        (&crossed["kind"], &crossed["title"], &crossed["text"]),
        (&json!("form"), &json!("DuckDNS"), &refused["text"]),
        "{crossed}"
    );
    assert_eq!(crossed["form"]["properties"]["name"]["default"], "myhome");
    core.settle(300).await;
    assert_eq!(st.updates(), 1);
    assert_eq!(store::load_secret(&data).unwrap().unwrap().secret, TOKEN);
    assert!(store::load_kept(&data).refused.is_some());

    // "Update now", refused while the {} was on its way.
    let tx = st.hold();
    let s = core.ok("setup.start", json!({"flow": "update"})).await;
    let flow = s["flow_id"].clone();
    assert_eq!(s["step"]["kind"], "progress", "{s}");
    st.fake.wait_count("/update", 2).await;
    tx.send(b"KO".to_vec()).await.unwrap();
    drop(tx);
    let refused = core.moved(&flow).await;
    assert_eq!(refused["kind"], "error", "{refused}");
    assert_eq!(core.step(&flow, json!({})).await, refused);
    core.settle(500).await;
    assert_eq!(st.updates(), 2, "no update that no one asked for");
    assert!(store::load_kept(&data).refused.is_some());
    assert!(
        !core
            .seen("setup.updated")
            .iter()
            .any(|p| p["flow_id"] == flow && p["step"]["kind"] != "error"),
        "nothing more moves it"
    );
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// The answer to an error step is `{}` (module protocol, "Steps"): any
/// other, a form's fields or a choice, is the error again, word for word,
/// and is neither read as a form nor sent.
#[tokio::test]
async fn an_answer_to_an_error_step_but_back_is_the_error_again() {
    let st = stand().await;
    let dir = testing::temp(ID);
    earlier(&dir, &st);
    let (mut core, task) = module(&dir, &st).await;
    let data = dir.join("data");
    assert_eq!(connect(&mut core).await["kind"], "done");
    let minutes = store::load_settings(&data).unwrap().unwrap().check_minutes;
    let answers = [
        json!({"name": "other", "secret": "made-up-duck-token-0002"}),
        json!({"choice": "keep"}),
        json!({"choice": "duckdns"}),
        json!({"check_minutes": minutes + 4}),
    ];

    // "Update now", refused: none of them sends another update.
    *st.duck.lock().unwrap() = (200, "KO".into());
    let (flow, refused) = core.start_flow("update").await;
    assert_eq!(refused["kind"], "error", "{refused}");
    assert_eq!(st.updates(), 2);
    for answer in &answers {
        assert_eq!(core.step(&flow, answer.clone()).await, refused, "{answer}");
    }
    core.settle(300).await;
    assert_eq!(st.updates(), 2);

    // Set up's first update, refused: none of them saves anything.
    let (flow, _) = core.start_flow("connect").await;
    core.step(&flow, json!({"choice": "duckdns"})).await;
    let refused = core.step_through(&flow, json!({"name": "myhome"})).await;
    assert_eq!(refused["kind"], "error", "{refused}");
    assert_eq!(st.updates(), 3);
    for answer in &answers {
        assert_eq!(core.step(&flow, answer.clone()).await, refused, "{answer}");
    }
    core.settle(300).await;
    assert_eq!(st.updates(), 3);
    let saved = store::load_settings(&data).unwrap().unwrap();
    assert_eq!(
        (saved.name.as_str(), saved.check_minutes),
        ("myhome.duckdns.org", minutes)
    );
    assert_eq!(store::load_secret(&data).unwrap().unwrap().secret, TOKEN);
    assert_eq!(tokens(&st), vec![TOKEN; 3]);
    // Back still goes back.
    assert_eq!(core.step(&flow, json!({})).await["kind"], "form");
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// Room for a ninth conversation is never made with one that waits for its
/// round while others wait for nothing: "Ask again" on it is its progress
/// step, and its result comes. When all wait, the one that has waited
/// longest goes.
#[tokio::test]
async fn a_conversation_that_waits_keeps_its_place_when_more_begin() {
    let st = stand().await;
    let dir = testing::temp(ID);
    earlier(&dir, &st);
    let (mut core, task) = module(&dir, &st).await;
    assert_eq!(connect(&mut core).await["kind"], "done");

    let tx = st.hold();
    let s = core.ok("setup.start", json!({"flow": "update"})).await;
    let flow = s["flow_id"].clone();
    let updating = s["step"].clone();
    assert_eq!(updating["kind"], "progress", "{s}");
    st.fake.wait_count("/update", 2).await;
    for _ in 0..MAX_FLOWS {
        core.ok("setup.start", json!({"flow": "connect"})).await;
    }
    assert_eq!(core.step(&flow, json!({})).await, updating);
    tx.send(b"OK".to_vec()).await.unwrap();
    drop(tx);
    let done = core.moved(&flow).await;
    assert_eq!(done["kind"], "done", "{done}");
    assert_eq!(core.step(&flow, json!({})).await, done);

    // All eight wait: a ninth makes room with the first of them alone.
    let tx = st.hold();
    let mut waiting = Vec::new();
    for _ in 0..MAX_FLOWS {
        let s = core.ok("setup.start", json!({"flow": "update"})).await;
        assert_eq!(s["step"]["kind"], "progress", "{s}");
        waiting.push(s["flow_id"].clone());
    }
    core.ok("setup.start", json!({"flow": "connect"})).await;
    let gone = core.step(&waiting[0], json!({})).await;
    assert_eq!(gone["title"], "This conversation has ended", "{gone}");
    for f in &waiting[1..] {
        assert_eq!(core.step(f, json!({})).await, updating, "{f}");
    }
    st.fake.wait_count("/update", 3).await;
    tx.send(b"OK".to_vec()).await.unwrap();
    drop(tx);
    for f in &waiting[1..] {
        assert_eq!(core.moved(f).await["kind"], "done", "{f}");
    }
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// The router is never waited for: with one that never answers, the
/// provider is told at once (NAT-PMP alone gives up only after 3.75 s).
#[tokio::test]
async fn a_router_that_never_answers_delays_no_update() {
    let st = stand().await;
    let dir = testing::temp(ID);
    earlier(&dir, &st);
    let silent = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let router = Router {
        natpmp: Some(silent.local_addr().unwrap()),
        ssdp: Some(silent.local_addr().unwrap()),
        gateway: None,
    };
    let (mut core, task) = module_with(&dir, &st, router).await;
    let started = std::time::Instant::now();
    let done = connect(&mut core).await;
    assert_eq!(done["kind"], "done", "{done}");
    assert_eq!(st.updates(), 1);
    // Update now, while the router's question of the first update still runs.
    let (_, step) = core.start_flow("update").await;
    assert_eq!(step["kind"], "done", "{step}");
    assert_eq!(st.updates(), 2);
    let took = started.elapsed();
    assert!(took < Duration::from_secs(3), "{took:?}");
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// The router's verdict comes when the router answers, after the update,
/// and changes the state line then.
#[tokio::test]
async fn the_routers_verdict_comes_when_it_answers() {
    let st = stand().await;
    let dir = testing::temp(ID);
    earlier(&dir, &st);
    // A NAT-PMP gateway that answers only when the test lets it: a shared
    // address, 100.64.3.4.
    let gw = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let at = gw.local_addr().unwrap();
    let (go, wait) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = wait.await;
        let mut b = [0u8; 16];
        let (_, from) = gw.recv_from(&mut b).await.unwrap();
        let answer = [0, 128, 0, 0, 0, 0, 1, 0, 100, 64, 3, 4];
        gw.send_to(&answer, from).await.unwrap();
    });
    let router = Router {
        natpmp: Some(at),
        ssdp: None,
        gateway: None,
    };
    let (mut core, task) = module_with(&dir, &st, router).await;
    assert_eq!(connect(&mut core).await["kind"], "done");
    assert_eq!(st.updates(), 1);
    let l = line(&mut core, "points to").await;
    assert!(!l.contains("shares"), "{l}");
    go.send(()).unwrap();
    let l = line(&mut core, "shares one IPv4 address").await;
    assert!(
        l.starts_with("myhome.duckdns.org points to 203.0.113.10, updated "),
        "{l}"
    );
    assert_eq!(st.updates(), 1);
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn times_in_the_state_are_short_and_keep_together() {
    // 25 November 2026, 00:42:30 UTC.
    let at = Civil {
        year: 2026,
        month: 11,
        day: 25,
        hour: 0,
        minute: 42,
        second: 30,
        milli: 0,
    }
    .to_ms_utc();
    assert_eq!(when(at), "00:42\u{a0}UTC");
    assert_eq!(day_and_time(at, at + DAY), "25\u{a0}Nov, 00:42\u{a0}UTC");
    // Another year than now's names it.
    assert_eq!(
        day_and_time(at, at + 60 * DAY),
        "25\u{a0}Nov\u{a0}2026, 00:42\u{a0}UTC"
    );
    // A line breaks only after the comma.
    assert_eq!(day_and_time(at, at).matches(' ').count(), 1);
}

#[tokio::test]
async fn a_wrong_answer_of_the_address_service_is_not_no_connection() {
    let st = stand().await;
    *st.ip.lock().unwrap() = "192.168.1.1".into();
    let dir = testing::temp(ID);
    earlier(&dir, &st);
    let (mut core, task) = module(&dir, &st).await;
    let done = connect(&mut core).await;
    assert_eq!(done["kind"], "error", "{done}");
    let l = line(&mut core, "public IPv4").await;
    assert!(
        l.contains("did not answer with one public IPv4 address") && l.contains("192.168.1.1"),
        "{l}"
    );
    assert!(!l.contains("No connection"), "{l}");
    assert_eq!(st.updates(), 0);
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_clock_not_set_and_a_pause_read_back() {
    assert!(!clock_set(0));
    assert!(!clock_set(CLOCK_SET_MS - 1));
    assert!(clock_set(CLOCK_SET_MS));
    // Saved under a clock far ahead: no longer than it was asked for.
    let now = CLOCK_SET_MS + DAY;
    let mut k = Kept {
        paused_until: Some(now + 56 * 365 * DAY),
        pause_ms: Some(TROUBLE_PAUSE_MS),
        ..Kept::default()
    };
    clamp_pause(&mut k, now);
    assert_eq!(k.paused_until, Some(now + TROUBLE_PAUSE_MS));
    // A file without the length: at most the longest pause.
    let mut k = Kept {
        paused_until: Some(now + 365 * DAY),
        ..Kept::default()
    };
    clamp_pause(&mut k, now);
    assert_eq!(k.paused_until, Some(now + BUSY_MAX_MS));
    // A pause within its length stays as it is.
    let mut k = Kept {
        paused_until: Some(now + MINUTE),
        pause_ms: Some(TROUBLE_PAUSE_MS),
        ..Kept::default()
    };
    clamp_pause(&mut k, now);
    assert_eq!(k.paused_until, Some(now + MINUTE));
}

#[test]
fn host_names_are_cleaned_and_checked() {
    assert_eq!(host("https://Home.Example.org/").unwrap(), "home.example.org");
    assert_eq!(host(" myhome.duckdns.org ").unwrap(), "myhome.duckdns.org");
    for bad in [
        "",
        "home",
        "home.example.org/path",
        "home.example.org:8080",
        "-a.example.org",
        "a b.example.org",
        "a..b",
    ] {
        assert!(host(bad).is_err(), "{bad}");
    }
}

#[test]
fn when_the_provider_is_told() {
    let v4: Ipv4Addr = "203.0.113.7".parse().unwrap();
    let now = 100 * DAY;
    let kept = Kept {
        v4: Some(v4),
        at: Some(now - DAY),
        ..Kept::default()
    };
    assert!(!to_send(Ask::Check, &kept, v4, None, now));
    assert!(to_send(Ask::Force, &kept, v4, None, now));
    assert!(to_send(
        Ask::Check,
        &kept,
        "203.0.113.8".parse().unwrap(),
        None,
        now
    ));
    assert!(to_send(
        Ask::Check,
        &kept,
        v4,
        Some("2001:db8::1".parse().unwrap()),
        now
    ));
    // Once every 25 days regardless.
    let old = Kept {
        at: Some(now - REFRESH_MS),
        ..kept.clone()
    };
    assert!(to_send(Ask::Check, &old, v4, None, now));
    // Never while refused or paused.
    let refused = Kept {
        refused: Some("x".into()),
        ..old.clone()
    };
    assert!(!to_send(
        Ask::Check,
        &refused,
        "198.51.100.1".parse().unwrap(),
        None,
        now
    ));
    let paused = Kept {
        paused_until: Some(now + 1),
        ..old.clone()
    };
    assert!(!to_send(
        Ask::Check,
        &paused,
        "198.51.100.1".parse().unwrap(),
        None,
        now
    ));
    let over = Kept {
        paused_until: Some(now - 1),
        ..old
    };
    assert!(to_send(Ask::Check, &over, v4, None, now));
    // Accepted at a time after now (a clock set wrong): sent again once.
    let ahead = Kept {
        at: Some(now + DAY),
        ..kept.clone()
    };
    assert!(to_send(Ask::Check, &ahead, v4, None, now));
}

#[test]
fn the_retry_steps() {
    let m: Vec<i64> = (0..8).map(|n| retry_ms(n) / MINUTE).collect();
    assert_eq!(m, vec![1, 2, 5, 10, 30, 60, 60, 60]);
}

// ------------------------------------------------- a secret and its settings

const PASSWORD: &str = "made-up-dyn-password-0002";

/// Whether any request the stand-in received carries `secret`: in its
/// address, a header, its body, or as HTTP Basic with `user`.
fn carries(seen: &[homesm_oauth::testing::Seen], user: &str, secret: &str) -> bool {
    use base64::Engine;
    let basic = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{secret}"));
    seen.iter().any(|s| {
        s.target.contains(secret)
            || String::from_utf8_lossy(&s.body).contains(secret)
            || s.headers
                .iter()
                .any(|(_, v)| v.contains(secret) || v.contains(&basic))
    })
}

/// What a restore leaves in the module's folder (the core's backup.rs,
/// `apply_pending`): the backup's settings and state, and this machine's
/// own `private/`, whichever machine the backup came from.
fn restored(dir: &Path, s: &Settings, kept: Option<&[u8]>) {
    let data = dir.join("data");
    store::save_settings(&data, s).unwrap();
    match kept {
        Some(k) => std::fs::write(data.join(store::STATE), k).unwrap(),
        None => {
            let _ = std::fs::remove_file(data.join(store::STATE));
        }
    }
}

fn settings_of(st: &Stand, provider: Provider, name: &str, server: &str) -> Settings {
    Settings {
        format: store::FORMAT,
        provider,
        name: name.into(),
        user: if provider.has_user() {
            "u".into()
        } else {
            String::new()
        },
        server: server.into(),
        check_minutes: 5,
        ipv6: false,
        echo: format!("{}/echo", st.fake.url),
    }
}

/// The conversations the module's network offers, as it reported them last.
fn offers(core: &Core) -> Value {
    core.seen("health.changed").last().unwrap()["networks"][0]["setup"].clone()
}

/// This machine set up DuckDNS; a backup of another machine, whose settings
/// name No-IP, is restored here. The token given for DuckDNS stays in
/// `private/` and is never sent: not to No-IP, not anywhere. The line says
/// the password is missing (never the token), the module offers "Set up"
/// and "Forget" alone, and neither "Update now" nor "Settings" nor an empty
/// field of "Set up" uses it.
#[tokio::test]
async fn a_restore_from_another_machine_sends_this_machines_token_to_no_other_provider() {
    let st = stand().await;
    let dir = testing::temp(ID);
    earlier(&dir, &st);
    let (mut core, task) = module(&dir, &st).await;
    assert_eq!(connect(&mut core).await["kind"], "done");
    assert_eq!(st.updates(), 1);
    stop(core, task).await;
    let data = dir.join("data");
    let mine = store::load_secret(&data).unwrap().unwrap();
    assert_eq!(mine.provider, Some(Provider::Duckdns));
    assert_eq!(mine.host, st.fake.url.trim_start_matches("http://"));

    let before = st.fake.seen().len();
    restored(&dir, &settings_of(&st, Provider::Noip, "home.ddns.net", ""), None);
    let (mut core, task) = module(&dir, &st).await;
    let l = line(&mut core, "not on this machine").await;
    assert_eq!(
        l,
        "The password for home.ddns.net is not on this machine: the one here was given for DuckDNS and is sent nowhere else. “Set up” gives it again."
    );
    assert_eq!(offers(&core), json!(["connect", "forget"]));
    // Asked all the same, "Update now" and "Settings" say what mends it.
    let (_, now) = core.start_flow("update").await;
    assert_eq!(
        (&now["kind"], &now["title"]),
        (&json!("error"), &json!("Not updated")),
        "{now}"
    );
    let (_, set) = core.start_flow("settings").await;
    assert_eq!(
        (&set["kind"], &set["title"]),
        (&json!("error"), &json!("The password is missing")),
        "{set}"
    );
    assert!(
        set["text"].as_str().unwrap().contains("“Set up” gives it again"),
        "{set}"
    );
    // Set up for No-IP with the field empty: the password is needed.
    let (flow, _) = core.start_flow("connect").await;
    let form = core.step(&flow, json!({"choice": "noip"})).await;
    assert!(
        form["form"]["required"]
            .as_array()
            .unwrap()
            .contains(&json!("secret")),
        "{form}"
    );
    let again = core
        .step(&flow, json!({"name": "home.ddns.net", "user": "u"}))
        .await;
    assert_eq!(again["kind"], "form", "{again}");
    assert_eq!(again["text"], "The password is needed.");
    // Nor for DuckDNS: the settings are No-IP's, and the token is not theirs.
    let (flow, _) = core.start_flow("connect").await;
    core.step(&flow, json!({"choice": "duckdns"})).await;
    let duck = core.step(&flow, json!({"name": "myhome"})).await;
    assert_eq!(duck["text"], "The token is needed.", "{duck}");
    core.settle(500).await;
    let after = &st.fake.seen()[before..];
    assert!(after.is_empty(), "{after:?}");
    assert!(!carries(&st.fake.seen()[before..], "u", TOKEN));
    let said = format!("{:?}", core.seen("health.changed"));
    assert!(!said.contains(TOKEN));
    // The token is still this machine's, in private/, untouched.
    assert_eq!(store::load_secret(&data).unwrap().unwrap(), mine);
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// The same with another dyndns2 server: this machine's password, given for
/// dyn-a.example.net, never goes to the server the restored settings name
/// (the stand-in, which records every request). Restored on the machine
/// whose password it is, given for that very server, it is sent there.
#[tokio::test]
async fn a_restored_dyndns2_server_never_gets_a_password_given_for_another() {
    let st = stand().await;
    let dir = testing::temp(ID);
    let data = dir.join("data");
    let server = st.fake.url.trim_start_matches("http://").to_owned();
    let secret = |host: &str| Secret {
        format: store::SECRET_FORMAT,
        provider: Some(Provider::Dyndns2),
        host: host.into(),
        user: "u".into(),
        name: "home.example.net".into(),
        secret: PASSWORD.into(),
        ..Secret::default()
    };
    store::save_secret(&data, &secret("dyn-a.example.net")).unwrap();
    let s = settings_of(&st, Provider::Dyndns2, "home.example.net", &server);
    restored(&dir, &s, None);
    let (mut core, task) = module(&dir, &st).await;
    let l = line(&mut core, "not on this machine").await;
    assert_eq!(
        l,
        "The password for home.example.net is not on this machine: the one here was given for dyn-a.example.net and is sent nowhere else. “Set up” gives it again."
    );
    assert_eq!(offers(&core), json!(["connect", "forget"]));
    let (_, now) = core.start_flow("update").await;
    assert_eq!(now["kind"], "error", "{now}");
    core.settle(500).await;
    assert_eq!(st.fake.count("/nic/update"), 0);
    assert!(!carries(&st.fake.seen(), "u", PASSWORD));
    stop(core, task).await;

    // Given for this server: the restore of its own machine sends it.
    store::save_secret(&data, &secret(&server)).unwrap();
    *st.duck.lock().unwrap() = (200, "good 203.0.113.10".into());
    let (mut core, task) = module(&dir, &st).await;
    st.fake.wait_count("/nic/update", 1).await;
    assert!(carries(&st.fake.seen(), "u", PASSWORD));
    line(&mut core, "home.example.net points to 203.0.113.10").await;
    assert_eq!(offers(&core), json!(["connect", "settings", "update", "forget"]));
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// A dyndns2 server is a host name with a port at most, in the form as in
/// the settings it reads: settings that name a server with its port (as a
/// restore brings them) are taken by "Set up" as they stand, and the update
/// goes there. A port of 0 or past 65535, or a path, is refused, and nothing
/// is sent.
#[tokio::test]
async fn a_dyndns2_server_may_name_its_port_in_the_form_as_in_the_settings() {
    const SERVER: &str = "Server: give a host name, such as dyndns.example.net, or a host name and a port, such as dyndns.example.net:8443, without a path.";
    let st = stand().await;
    let dir = testing::temp(ID);
    earlier(&dir, &st);
    let data = dir.join("data");
    *st.duck.lock().unwrap() = (200, "good 203.0.113.10".into());
    let (mut core, task) = module(&dir, &st).await;
    let server = st.fake.url.trim_start_matches("http://").to_owned();
    assert!(server.contains(':'), "{server}");
    let given =
        |server: &str| json!({"server": server, "name": "home.example.net", "user": "u", "secret": PASSWORD});
    for bad in [
        "dyn.example.net:0",
        "dyn.example.net:65536",
        "dyn.example.net:x",
        "dyn.example.net:",
        "dyn.example.net:8443/nic",
    ] {
        let (flow, _) = core.start_flow("connect").await;
        core.step(&flow, json!({"choice": "dyndns2"})).await;
        let s = core.step(&flow, given(bad)).await;
        assert_eq!(s["kind"], "form", "{bad}: {s}");
        assert_eq!(s["text"], SERVER, "{bad}");
    }
    core.settle(300).await;
    assert_eq!(st.fake.count("/nic/update"), 0);
    // The server with its port, pasted with https:// and a slash: taken.
    let (flow, _) = core.start_flow("connect").await;
    core.step(&flow, json!({"choice": "dyndns2"})).await;
    let done = core
        .step_through(&flow, given(&format!("https://{server}/")))
        .await;
    assert_eq!(done["kind"], "done", "{done}");
    assert_eq!(st.fake.count("/nic/update"), 1);
    assert!(carries(&st.fake.seen(), "u", PASSWORD));
    assert_eq!(store::load_settings(&data).unwrap().unwrap().server, server);
    assert_eq!(store::load_secret(&data).unwrap().unwrap().host, server);
    // The form sent back as it is filled in, the field empty: the password
    // is kept for the same server, and the update goes there.
    let (flow, _) = core.start_flow("connect").await;
    let form = core.step(&flow, json!({"choice": "dyndns2"})).await;
    let p = &form["form"]["properties"];
    assert_eq!(p["server"]["default"], json!(server));
    let again = core
        .step_through(
            &flow,
            json!({"server": p["server"]["default"], "name": p["name"]["default"], "user": p["user"]["default"]}),
        )
        .await;
    assert_eq!(again["kind"], "done", "{again}");
    assert_eq!(st.fake.count("/nic/update"), 2);
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// A restore of another machine's backup whose settings use the same
/// provider as this machine, DuckDNS, with another name (two homes on one
/// DuckDNS account): this machine's token, given for its own name, is
/// never sent with the other's. The line says another name is the cause,
/// never the token; "Set up" and "Forget" alone are offered, and an empty
/// field of "Set up" does not keep it. A restore whose settings name the
/// name it was given for (this machine's own backup) sends it again.
#[tokio::test]
async fn a_restore_with_another_name_at_the_same_provider_sends_the_token_nowhere() {
    let st = stand().await;
    let dir = testing::temp(ID);
    earlier(&dir, &st);
    let data = dir.join("data");
    let (mut core, task) = module(&dir, &st).await;
    assert_eq!(connect(&mut core).await["kind"], "done");
    assert_eq!(st.updates(), 1);
    stop(core, task).await;
    let mine = store::load_secret(&data).unwrap().unwrap();
    assert_eq!(mine.name, "myhome.duckdns.org");
    let own = store::load_settings(&data).unwrap().unwrap();

    let before = st.fake.seen().len();
    restored(
        &dir,
        &settings_of(&st, Provider::Duckdns, "otherhome.duckdns.org", ""),
        None,
    );
    let (mut core, task) = module(&dir, &st).await;
    let l = line(&mut core, "not on this machine").await;
    assert_eq!(
        l,
        "The token for otherhome.duckdns.org is not on this machine: the one here was given for another name at DuckDNS, so it is sent nowhere. “Set up” gives it again."
    );
    let last = core.seen("health.changed").last().unwrap().clone();
    assert_eq!(last["networks"][0]["state"], "failed", "{last}");
    assert_eq!(offers(&core), json!(["connect", "forget"]));
    let (_, now) = core.start_flow("update").await;
    assert_eq!(
        (&now["kind"], &now["title"]),
        (&json!("error"), &json!("Not updated")),
        "{now}"
    );
    let (_, set) = core.start_flow("settings").await;
    assert_eq!(
        (&set["kind"], &set["title"]),
        (&json!("error"), &json!("The token is missing")),
        "{set}"
    );
    // Set up, filled in with the other machine's name: the empty field
    // keeps nothing.
    let (flow, _) = core.start_flow("connect").await;
    let form = core.step(&flow, json!({"choice": "duckdns"})).await;
    assert_eq!(
        form["form"]["properties"]["name"]["default"],
        "otherhome.duckdns.org"
    );
    assert!(
        form["form"]["required"]
            .as_array()
            .unwrap()
            .contains(&json!("secret")),
        "{form}"
    );
    let empty = core.step(&flow, json!({"name": "otherhome.duckdns.org"})).await;
    assert_eq!(empty["text"], "The token is needed.", "{empty}");
    core.settle(500).await;
    let after = &st.fake.seen()[before..];
    assert!(after.is_empty(), "{after:?}");
    assert!(!carries(&st.fake.seen()[before..], "", TOKEN));
    let said = format!("{:?}{now}{set}{form}{empty}", core.seen("health.changed"));
    assert!(!said.contains(TOKEN));
    assert_eq!(store::load_secret(&data).unwrap().unwrap(), mine);
    stop(core, task).await;

    // This machine's own backup, with the name the token was given for.
    restored(&dir, &own, None);
    let (mut core, task) = module(&dir, &st).await;
    st.fake.wait_count("/update", 2).await;
    let sent = st.fake.last("/update").unwrap();
    assert_eq!(
        (
            sent.query("domains").unwrap().as_str(),
            sent.query("token").unwrap().as_str()
        ),
        ("myhome", TOKEN)
    );
    line(&mut core, "myhome.duckdns.org points to 203.0.113.10").await;
    assert_eq!(offers(&core), json!(["connect", "settings", "update", "forget"]));
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// The same for Cloudflare: this machine's token, given for
/// home.example.org, with a restored name in another zone and with another
/// record of the same zone. Neither reaches the stand-in, the line names
/// another zone or record, and only "Set up" and "Forget" are offered; the
/// record it was given for is asked of Cloudflare with it.
#[tokio::test]
async fn a_restore_with_another_cloudflare_zone_or_record_sends_the_token_nowhere() {
    const CF_TOKEN: &str = "made-up-cloudflare-token-0003";
    let st = stand().await;
    let dir = testing::temp(ID);
    let data = dir.join("data");
    let host = st.fake.url.trim_start_matches("http://").to_owned();
    let mine = Secret {
        format: store::SECRET_FORMAT,
        provider: Some(Provider::Cloudflare),
        host,
        name: "home.example.org".into(),
        secret: CF_TOKEN.into(),
        ..Secret::default()
    };
    store::save_secret(&data, &mine).unwrap();
    for name in ["home.example.net", "www.example.org"] {
        restored(&dir, &settings_of(&st, Provider::Cloudflare, name, ""), None);
        let (mut core, task) = module(&dir, &st).await;
        let l = line(&mut core, "not on this machine").await;
        assert_eq!(
            l,
            format!(
                "The token for {name} is not on this machine: the one here was given for another zone or record at Cloudflare, so it is sent nowhere. “Set up” gives it again."
            )
        );
        assert_eq!(offers(&core), json!(["connect", "forget"]), "{name}");
        let (_, now) = core.start_flow("update").await;
        assert_eq!(now["kind"], "error", "{name}: {now}");
        core.settle(500).await;
        assert!(st.fake.seen().is_empty(), "{name}: {:?}", st.fake.seen());
        assert!(!format!("{:?}", core.seen("health.changed")).contains(CF_TOKEN));
        stop(core, task).await;
    }
    assert_eq!(store::load_secret(&data).unwrap().unwrap(), mine);
    // The record it was given for: the zone is looked for with it.
    restored(
        &dir,
        &settings_of(&st, Provider::Cloudflare, "home.example.org", ""),
        None,
    );
    let (mut core, task) = module(&dir, &st).await;
    st.fake.wait_count("/client/v4/zones", 1).await;
    assert!(carries(&st.fake.seen(), "", CF_TOKEN));
    // The stand-in answers as DuckDNS does, which Cloudflare's API does not:
    // a refusal, with every conversation offered.
    line(&mut core, "Cloudflare refused").await;
    assert_eq!(offers(&core), json!(["connect", "settings", "update", "forget"]));
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// No-IP: this machine's password, given with the user name `u` for
/// home.ddns.net, beside restored settings with another user name, another
/// host name, or both. Nothing reaches the stand-in, the line says which
/// differs, and only "Set up" and "Forget" are offered; with the settings it
/// was given with, it is sent.
#[tokio::test]
async fn a_restore_with_another_user_name_or_host_name_sends_the_password_nowhere() {
    let st = stand().await;
    let dir = testing::temp(ID);
    let data = dir.join("data");
    let host = st.fake.url.trim_start_matches("http://").to_owned();
    let mine = Secret {
        format: store::SECRET_FORMAT,
        provider: Some(Provider::Noip),
        host,
        user: "u".into(),
        name: "home.ddns.net".into(),
        secret: PASSWORD.into(),
        ..Secret::default()
    };
    store::save_secret(&data, &mine).unwrap();
    let noip = |user: &str, name: &str| Settings {
        user: user.into(),
        ..settings_of(&st, Provider::Noip, name, "")
    };
    for (user, name, differs) in [
        ("v", "home.ddns.net", "another user name"),
        ("u", "other.ddns.net", "another name"),
        ("v", "other.ddns.net", "another user name and another name"),
    ] {
        restored(&dir, &noip(user, name), None);
        let (mut core, task) = module(&dir, &st).await;
        let l = line(&mut core, "not on this machine").await;
        assert_eq!(
            l,
            format!(
                "The password for {name} is not on this machine: the one here was given for {differs} at No-IP, so it is sent nowhere. “Set up” gives it again."
            )
        );
        assert_eq!(offers(&core), json!(["connect", "forget"]), "{differs}");
        let (_, now) = core.start_flow("update").await;
        assert_eq!(now["kind"], "error", "{differs}: {now}");
        // Set up with the restored user name and the field empty: needed.
        let (flow, _) = core.start_flow("connect").await;
        core.step(&flow, json!({"choice": "noip"})).await;
        let empty = core.step(&flow, json!({"name": name, "user": user})).await;
        assert_eq!(empty["text"], "The password is needed.", "{differs}: {empty}");
        core.settle(500).await;
        assert!(st.fake.seen().is_empty(), "{differs}: {:?}", st.fake.seen());
        for u in ["u", "v"] {
            assert!(!carries(&st.fake.seen(), u, PASSWORD));
        }
        let said = format!("{:?}{l}{now}{empty}", core.seen("health.changed"));
        assert!(!said.contains(PASSWORD), "{said}");
        stop(core, task).await;
    }
    assert_eq!(store::load_secret(&data).unwrap().unwrap(), mine);
    // The settings it was given with: sent.
    *st.duck.lock().unwrap() = (200, "good 203.0.113.10".into());
    restored(&dir, &noip("u", "home.ddns.net"), None);
    let (mut core, task) = module(&dir, &st).await;
    st.fake.wait_count("/nic/update", 1).await;
    assert!(carries(&st.fake.seen(), "u", PASSWORD));
    line(&mut core, "home.ddns.net points to 203.0.113.10").await;
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// "Set up" with the token field empty and only the name changed keeps the
/// token, and the record kept with it names the new name: the first update
/// sends it for the new name, and so does a restart.
#[tokio::test]
async fn set_up_with_a_new_name_keeps_the_token_and_its_record_follows() {
    let st = stand().await;
    let dir = testing::temp(ID);
    earlier(&dir, &st);
    let data = dir.join("data");
    let (mut core, task) = module(&dir, &st).await;
    assert_eq!(connect(&mut core).await["kind"], "done");
    let (flow, _) = core.start_flow("connect").await;
    let form = core.step(&flow, json!({"choice": "duckdns"})).await;
    assert!(
        form["form"]["properties"]["secret"]["description"]
            .as_str()
            .unwrap()
            .ends_with("Leave it empty to keep the saved one."),
        "{form}"
    );
    let done = core.step_through(&flow, json!({"name": "otherhome"})).await;
    assert_eq!(done["kind"], "done", "{done}");
    assert_eq!(st.updates(), 2);
    let sent = st.fake.last("/update").unwrap();
    assert_eq!(
        (
            sent.query("domains").unwrap().as_str(),
            sent.query("token").unwrap().as_str()
        ),
        ("otherhome", TOKEN)
    );
    let kept = store::load_secret(&data).unwrap().unwrap();
    assert_eq!(
        (kept.name.as_str(), kept.secret.as_str(), kept.format),
        ("otherhome.duckdns.org", TOKEN, store::SECRET_FORMAT)
    );
    stop(core, task).await;
    // A restart with a new address: the token fits the settings, and is sent.
    *st.ip.lock().unwrap() = "203.0.113.11".into();
    let (mut core, task) = module(&dir, &st).await;
    st.fake.wait_count("/update", 3).await;
    let sent = st.fake.last("/update").unwrap();
    assert_eq!(
        (
            sent.query("domains").unwrap().as_str(),
            sent.query("token").unwrap().as_str()
        ),
        ("otherhome", TOKEN)
    );
    line(&mut core, "otherhome.duckdns.org points to 203.0.113.11").await;
    assert_eq!(offers(&core), json!(["connect", "settings", "update", "forget"]));
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// "Set up" with the password field empty and another user name is refused
/// with a sentence that says why, and nothing is saved or sent; another host
/// name with the same user name keeps it, and the record follows.
#[tokio::test]
async fn set_up_keeps_a_saved_password_only_for_the_same_user_name() {
    let st = stand().await;
    let dir = testing::temp(ID);
    earlier(&dir, &st);
    let data = dir.join("data");
    *st.duck.lock().unwrap() = (200, "good 203.0.113.10".into());
    let (mut core, task) = module(&dir, &st).await;
    let (flow, _) = core.start_flow("connect").await;
    core.step(&flow, json!({"choice": "noip"})).await;
    let first = core
        .step_through(
            &flow,
            json!({"name": "home.ddns.net", "user": "u", "secret": PASSWORD}),
        )
        .await;
    assert_eq!(first["kind"], "done", "{first}");
    assert_eq!(st.fake.count("/nic/update"), 1);
    let kept = store::load_secret(&data).unwrap().unwrap();
    assert_eq!((kept.user.as_str(), kept.name.as_str()), ("u", "home.ddns.net"));
    let settings = store::load_settings(&data).unwrap().unwrap();

    let (flow, _) = core.start_flow("connect").await;
    let form = core.step(&flow, json!({"choice": "noip"})).await;
    assert!(
        form["form"]["properties"]["secret"]["description"]
            .as_str()
            .unwrap()
            .ends_with("Leave it empty to keep the saved one, for the same user name."),
        "{form}"
    );
    let other = core
        .step(&flow, json!({"name": "home.ddns.net", "user": "v"}))
        .await;
    assert_eq!(other["kind"], "form", "{other}");
    assert_eq!(
        other["text"],
        "The password saved here is used only with the user name it was given with: give the password for this user name."
    );
    core.settle(300).await;
    assert_eq!(st.fake.count("/nic/update"), 1);
    assert_eq!(store::load_secret(&data).unwrap().unwrap(), kept);
    assert_eq!(store::load_settings(&data).unwrap().unwrap(), settings);
    // The same user name, another host name: kept, and sent for it.
    let moved = core
        .step_through(&flow, json!({"name": "other.ddns.net", "user": "u"}))
        .await;
    assert_eq!(moved["kind"], "done", "{moved}");
    assert_eq!(st.fake.count("/nic/update"), 2);
    let sent = st.fake.last("/nic/update").unwrap();
    assert_eq!(sent.query("hostname").unwrap(), "other.ddns.net");
    assert!(carries(&[sent], "u", PASSWORD));
    let now = store::load_secret(&data).unwrap().unwrap();
    assert_eq!(
        (now.user.as_str(), now.name.as_str(), now.secret.as_str()),
        ("u", "other.ddns.net", PASSWORD)
    );
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// "Set up" with the password field empty keeps the saved one only for the
/// same provider and host: another dyndns2 server or another provider must
/// be given one, with a sentence that says so; the same server keeps it.
#[tokio::test]
async fn set_up_keeps_a_saved_password_only_for_the_same_provider_and_host() {
    let st = stand().await;
    let dir = testing::temp(ID);
    earlier(&dir, &st);
    let data = dir.join("data");
    let (mut core, task) = module(&dir, &st).await;
    // A dyndns2 service at 127.0.0.1: over plain HTTP in the tests, port 80,
    // where nothing answers; the settings are saved all the same.
    let dyn2 = |server: &str, name: &str| json!({"server": server, "name": name, "user": "u"});
    let (flow, _) = core.start_flow("connect").await;
    core.step(&flow, json!({"choice": "dyndns2"})).await;
    let mut given = dyn2("127.0.0.1", "home.example.net");
    given["secret"] = json!(PASSWORD);
    let first = core.step_through(&flow, given).await;
    assert_eq!(first["kind"], "error", "{first}");
    let kept = store::load_secret(&data).unwrap().unwrap();
    assert_eq!(
        (kept.provider, kept.host.as_str(), kept.secret.as_str()),
        (Some(Provider::Dyndns2), "127.0.0.1", PASSWORD)
    );

    // Another server, the field empty: refused, nothing saved or sent.
    let (flow, _) = core.start_flow("connect").await;
    let form = core.step(&flow, json!({"choice": "dyndns2"})).await;
    assert!(
        !form["form"]["required"]
            .as_array()
            .unwrap()
            .contains(&json!("secret")),
        "{form}"
    );
    assert!(
        form["form"]["properties"]["secret"]["description"]
            .as_str()
            .unwrap()
            .ends_with("Leave it empty to keep the saved one, for the same server and user name."),
        "{form}"
    );
    let other = core
        .step(&flow, dyn2("dyn-b.example.net", "home.example.net"))
        .await;
    assert_eq!(other["kind"], "form", "{other}");
    assert_eq!(
        other["text"],
        "The password saved here is sent only to 127.0.0.1: give the password for dyn-b.example.net."
    );
    assert_eq!(store::load_secret(&data).unwrap().unwrap(), kept);
    assert_eq!(store::load_settings(&data).unwrap().unwrap().server, "127.0.0.1");
    // Another provider, the field empty: needed.
    let (flow, _) = core.start_flow("connect").await;
    core.step(&flow, json!({"choice": "noip"})).await;
    let noip = core
        .step(&flow, json!({"name": "home.ddns.net", "user": "u"}))
        .await;
    assert_eq!(noip["text"], "The password is needed.", "{noip}");

    // The same server, another name: kept, and the first update goes.
    let (flow, _) = core.start_flow("connect").await;
    core.step(&flow, json!({"choice": "dyndns2"})).await;
    let same = core
        .step_through(&flow, dyn2("127.0.0.1", "other.example.net"))
        .await;
    assert_eq!(same["kind"], "error", "{same}");
    assert!(same["text"].as_str().unwrap().contains("No connection"), "{same}");
    let now = store::load_secret(&data).unwrap().unwrap();
    assert_eq!((now.host.as_str(), now.secret.as_str()), ("127.0.0.1", PASSWORD));
    // The record names the new name, with the user name it was given with.
    assert_eq!((now.name.as_str(), now.user.as_str()), ("other.example.net", "u"));
    assert_eq!(
        store::load_settings(&data).unwrap().unwrap().name,
        "other.example.net"
    );
    assert!(!carries(&st.fake.seen(), "u", PASSWORD));
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// An address template's `***` is put back only into an address of the same
/// host: typed with another host, the secret must be typed itself.
#[tokio::test]
async fn a_templates_secrets_are_put_back_only_for_its_own_host() {
    const KEY: &str = "q7Zx-made-up-key-2";
    let st = stand().await;
    let dir = testing::temp(ID);
    earlier(&dir, &st);
    let data = dir.join("data");
    let (mut core, task) = module(&dir, &st).await;
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let closed = l.local_addr().unwrap().port();
    drop(l);
    let tpl = format!("https://127.0.0.1:{closed}/dyn?apitoken={KEY}&ip={{{{ip}}}}");
    let (flow, _) = core.start_flow("connect").await;
    core.step(&flow, json!({"choice": "template"})).await;
    let done = core
        .step_through(&flow, json!({"name": "home.example.org", "address": tpl}))
        .await;
    assert_eq!(done["kind"], "error", "{done}");
    let kept = store::load_secret(&data).unwrap().unwrap();
    assert_eq!(
        (kept.provider, kept.host.clone(), kept.name.as_str()),
        (
            Some(Provider::Template),
            format!("127.0.0.1:{closed}"),
            "home.example.org"
        )
    );
    // Its *** in an address of another host: refused, nothing saved.
    let (flow, _) = core.start_flow("connect").await;
    core.step(&flow, json!({"choice": "template"})).await;
    let elsewhere = "https://dyn.example.org/dyn?apitoken=***&ip={{ip}}";
    let s = core
        .step(&flow, json!({"name": "home.example.org", "address": elsewhere}))
        .await;
    assert_eq!(s["kind"], "form", "{s}");
    assert_eq!(
        s["text"],
        format!(
            "*** stands for a token or password given for 127.0.0.1:{closed}: for dyn.example.org, type the secret itself."
        )
    );
    assert!(!s.to_string().contains(KEY), "{s}");
    assert_eq!(store::load_secret(&data).unwrap().unwrap(), kept);
    // In an address of the same host: put back.
    let same = format!("https://127.0.0.1:{closed}/v2/dyn?apitoken=***&ip={{{{ip}}}}");
    let s = core
        .step_through(&flow, json!({"name": "home.example.org", "address": same}))
        .await;
    assert_eq!(s["kind"], "error", "{s}");
    assert!(
        store::load_secret(&data)
            .unwrap()
            .unwrap()
            .template
            .contains(&format!("/v2/dyn?apitoken={KEY}&"))
    );
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// An address template's `***` is put back only beside the user name and
/// the values shown as `***` it was given with: another user of
/// `user:password@`, or a value typed in place of a `***` beside one that
/// is put back (`user=` beside `pass=***`), is refused, and nothing is
/// saved; the same user name and values, with another name, keep it.
#[tokio::test]
async fn a_templates_password_is_put_back_only_beside_the_user_name_it_was_given_with() {
    const PW: &str = "Pw-made-up-4471";
    const BESIDE: &str = "*** stands for a token or password used only with the user name and the values shown as *** it was given with: type the secret itself.";
    let st = stand().await;
    let dir = testing::temp(ID);
    earlier(&dir, &st);
    let data = dir.join("data");
    let (mut core, task) = module(&dir, &st).await;
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let closed = l.local_addr().unwrap().port();
    drop(l);
    let address = |form: &Value| form["form"]["properties"]["address"]["default"].clone();
    for (made, shown, other, same) in [
        // The user of user:password@, the password as ***.
        (
            format!("me:{PW}@127.0.0.1:{closed}/nic/update?hostname=home"),
            format!("me:***@127.0.0.1:{closed}/nic/update?hostname=home"),
            format!("other:***@127.0.0.1:{closed}/nic/update?hostname=home"),
            format!("me:***@127.0.0.1:{closed}/nic/update?hostname=away"),
        ),
        // A user name and a password as query values, both as ***.
        (
            format!("127.0.0.1:{closed}/u?user=me&pass={PW}&hostname=home"),
            format!("127.0.0.1:{closed}/u?user=***&pass=***&hostname=home"),
            format!("127.0.0.1:{closed}/u?user=other&pass=***&hostname=home"),
            format!("127.0.0.1:{closed}/u?user=me&pass=***&hostname=away"),
        ),
    ] {
        let url = |rest: &str| format!("https://{rest}.example.org&myip={{{{ip}}}}");
        let (flow, _) = core.start_flow("connect").await;
        core.step(&flow, json!({"choice": "template"})).await;
        let done = core
            .step_through(&flow, json!({"name": "home.example.org", "address": url(&made)}))
            .await;
        // Nothing answers there: the first update fails.
        assert_eq!(done["kind"], "error", "{done}");
        let kept = store::load_secret(&data).unwrap().unwrap();
        assert_eq!(kept.template, url(&made));
        let (flow, _) = core.start_flow("connect").await;
        let form = core.step(&flow, json!({"choice": "template"})).await;
        assert_eq!(address(&form), url(&shown), "{form}");
        // Another user name beside the ***: refused, nothing saved.
        let s = core
            .step(&flow, json!({"name": "home.example.org", "address": url(&other)}))
            .await;
        assert_eq!(s["kind"], "form", "{s}");
        assert_eq!(s["text"], BESIDE, "{s}");
        assert!(!s.to_string().contains(PW), "{s}");
        core.settle(300).await;
        assert_eq!(store::load_secret(&data).unwrap().unwrap(), kept);
        // The same user name, another name: put back, and the record follows.
        let s = core
            .step_through(&flow, json!({"name": "away.example.org", "address": url(&same)}))
            .await;
        assert_eq!(s["kind"], "error", "{s}");
        assert!(s["text"].as_str().unwrap().contains("No connection"), "{s}");
        let now = store::load_secret(&data).unwrap().unwrap();
        assert_eq!(now.template, url(&same).replace("***", PW));
        assert_eq!(now.name, "away.example.org");
    }
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// A secret file without the record of what its secret was given for (made
/// by hand, for example), or with a record without format 1 (the provider
/// and the host alone: incomplete), counts as missing: nothing is checked
/// or sent, and "Set up" asks for it.
#[tokio::test]
async fn a_secret_without_its_record_counts_as_missing() {
    let st = stand().await;
    let dir = testing::temp(ID);
    let data = dir.join("data");
    restored(
        &dir,
        &settings_of(&st, Provider::Duckdns, "myhome.duckdns.org", ""),
        None,
    );
    std::fs::create_dir_all(data.join("private")).unwrap();
    std::fs::write(
        data.join("private/secret.json"),
        format!("{{\"secret\": \"{TOKEN}\"}}"),
    )
    .unwrap();
    let (mut core, task) = module(&dir, &st).await;
    let l = line(&mut core, "not on this machine").await;
    assert_eq!(
        l,
        "The token for myhome.duckdns.org is not on this machine: the one here does not say which settings it was given for, so it is sent nowhere. “Set up” gives it again."
    );
    assert_eq!(offers(&core), json!(["connect", "forget"]));
    let (flow, _) = core.start_flow("connect").await;
    core.step(&flow, json!({"choice": "duckdns"})).await;
    let s = core.step(&flow, json!({"name": "myhome"})).await;
    assert_eq!(s["text"], "The token is needed.", "{s}");
    core.settle(500).await;
    assert_eq!(st.updates(), 0);
    assert!(!carries(&st.fake.seen(), "", TOKEN));
    stop(core, task).await;

    // A record without format 1: the provider and the host alone, with no
    // user name and no name. It counts as missing too.
    let host = st.fake.url.trim_start_matches("http://");
    std::fs::write(
        data.join("private/secret.json"),
        format!("{{\"provider\": \"duckdns\", \"host\": \"{host}\", \"secret\": \"{TOKEN}\"}}"),
    )
    .unwrap();
    let (mut core, task) = module(&dir, &st).await;
    let l = line(&mut core, "not on this machine").await;
    assert_eq!(
        l,
        "The token for myhome.duckdns.org is not on this machine: the one here does not say which settings it was given for, so it is sent nowhere. “Set up” gives it again."
    );
    assert_eq!(offers(&core), json!(["connect", "forget"]));
    let (_, now) = core.start_flow("update").await;
    assert_eq!(now["kind"], "error", "{now}");
    let (flow, _) = core.start_flow("connect").await;
    let form = core.step(&flow, json!({"choice": "duckdns"})).await;
    assert!(
        form["form"]["required"]
            .as_array()
            .unwrap()
            .contains(&json!("secret")),
        "{form}"
    );
    let s = core.step(&flow, json!({"name": "myhome"})).await;
    assert_eq!(s["text"], "The token is needed.", "{s}");
    core.settle(500).await;
    assert!(st.fake.seen().is_empty(), "{:?}", st.fake.seen());
    // Given again, it is kept with its record and sent.
    let done = core
        .step_through(&flow, json!({"name": "myhome", "secret": TOKEN}))
        .await;
    assert_eq!(done["kind"], "done", "{done}");
    assert_eq!(st.fake.last("/update").unwrap().query("token").unwrap(), TOKEN);
    let kept = store::load_secret(&data).unwrap().unwrap();
    assert_eq!(
        (kept.format, kept.provider, kept.name.as_str()),
        (
            store::SECRET_FORMAT,
            Some(Provider::Duckdns),
            "myhome.duckdns.org"
        )
    );
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// A secret file that is there but cannot be read, beside settings that can,
/// counts as missing: nothing is checked or sent, the line says so without a
/// word of the file (a value of the wrong kind would be quoted by the JSON
/// reader), and "Set up" and "Forget" are offered and run: "Set up" writes a
/// new secret in its place, "Forget" removes it.
#[tokio::test]
async fn a_secret_file_that_cannot_be_read_counts_as_missing_and_set_up_replaces_it() {
    let st = stand().await;
    let dir = testing::temp(ID);
    let data = dir.join("data");
    let settings = settings_of(&st, Provider::Duckdns, "myhome.duckdns.org", "");
    restored(&dir, &settings, None);
    std::fs::create_dir_all(data.join("private")).unwrap();
    // The token alone, as a JSON string: not what the module writes.
    std::fs::write(data.join("private/secret.json"), format!("\"{TOKEN}\"")).unwrap();
    let (mut core, task) = module(&dir, &st).await;
    let unreadable = "The token for myhome.duckdns.org is not on this machine: the file that holds it cannot be read (the module's log says why), so it is sent nowhere. “Set up” gives it again.";
    assert_eq!(line(&mut core, "not on this machine").await, unreadable);
    assert_eq!(offers(&core), json!(["connect", "forget"]));
    let (_, now) = core.start_flow("update").await;
    assert_eq!(
        (&now["kind"], &now["title"]),
        (&json!("error"), &json!("Not updated")),
        "{now}"
    );
    let (_, set) = core.start_flow("settings").await;
    assert_eq!(
        (&set["kind"], &set["title"]),
        (&json!("error"), &json!("The token is missing")),
        "{set}"
    );
    // Set up runs: an empty field keeps nothing, a token given is kept with its record and sent.
    let (flow, _) = core.start_flow("connect").await;
    core.step(&flow, json!({"choice": "duckdns"})).await;
    let s = core.step(&flow, json!({"name": "myhome"})).await;
    assert_eq!(s["text"], "The token is needed.", "{s}");
    core.settle(500).await;
    assert!(st.fake.seen().is_empty(), "{:?}", st.fake.seen());
    let said = format!("{:?}{now}{set}{s}", core.seen("health.changed"));
    assert!(!said.contains(TOKEN));
    let done = core
        .step_through(&flow, json!({"name": "myhome", "secret": TOKEN}))
        .await;
    assert_eq!(done["kind"], "done", "{done}");
    assert_eq!(st.fake.last("/update").unwrap().query("token").unwrap(), TOKEN);
    let kept = store::load_secret(&data).unwrap().unwrap();
    assert_eq!(kept.provider, Some(Provider::Duckdns));
    line(&mut core, "myhome.duckdns.org points to 203.0.113.10").await;
    assert_eq!(offers(&core), json!(["connect", "settings", "update", "forget"]));
    stop(core, task).await;

    // A file that is not JSON at all: "Forget" removes it with the rest.
    std::fs::write(data.join("private/secret.json"), "{not json").unwrap();
    let (mut core, task) = module(&dir, &st).await;
    assert_eq!(line(&mut core, "not on this machine").await, unreadable);
    assert_eq!(offers(&core), json!(["connect", "forget"]));
    let (flow, ask) = core.start_flow("forget").await;
    assert_eq!(ask["kind"], "choice", "{ask}");
    let gone = core.step(&flow, json!({"choice": "forget"})).await;
    assert_eq!(
        (&gone["kind"], &gone["title"]),
        (&json!("done"), &json!("Forgotten")),
        "{gone}"
    );
    assert_eq!(std::fs::read_dir(&data).unwrap().count(), 0);
    line(&mut core, "Not set up").await;
    assert_eq!(offers(&core), json!(["connect"]));
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// Settings whose file cannot be read are mended by "Set up", which
/// replaces them. Until then nothing is checked or sent, the network is
/// `failed` and its line says so without a word of the file (here one that
/// names a provider the module does not know, which the JSON reader would
/// quote), "Set up" and "Forget" are offered, and "Settings" and "Update
/// now", asked all the same, say what mends it. Set up's form starts empty,
/// as with nothing set up: the token kept beside the file keeps its record
/// and is not used for an empty field. Taken, it writes new settings in
/// place of the file, and the module runs with them: the provider is told,
/// and a restart reads them. "Forget" removes such a file with the rest.
#[tokio::test]
async fn settings_that_cannot_be_read_are_replaced_by_set_up() {
    const GARBAGE: &str = "made-up-garbage-provider-7";
    const LINE: &str =
        "The saved settings cannot be read; the module's log says why. “Set up” sets it up again.";
    let st = stand().await;
    let dir = testing::temp(ID);
    let data = dir.join("data");
    earlier(&dir, &st);
    let (mut core, task) = module(&dir, &st).await;
    assert_eq!(connect(&mut core).await["kind"], "done");
    stop(core, task).await;
    let mine = store::load_secret(&data).unwrap().unwrap();
    let garbage =
        format!("{{\"format\": 1, \"provider\": \"{GARBAGE}\", \"name\": \"{GARBAGE}.example.org\"}}");
    std::fs::write(data.join(store::SETTINGS), &garbage).unwrap();
    let before = st.fake.seen().len();
    let updates = st.updates();

    let (mut core, task) = module(&dir, &st).await;
    assert_eq!(line(&mut core, "cannot be read").await, LINE);
    let last = core.seen("health.changed").last().unwrap().clone();
    assert_eq!(last["networks"][0]["state"], "failed", "{last}");
    assert_eq!(offers(&core), json!(["connect", "forget"]));
    let (flow, now) = core.start_flow("update").await;
    assert_eq!(
        (&now["kind"], &now["title"], &now["text"]),
        (&json!("error"), &json!("Not updated"), &json!(LINE)),
        "{now}"
    );
    // Back is that error again.
    let again = core.step(&flow, json!({})).await;
    assert_eq!(again, now);
    let (_, set) = core.start_flow("settings").await;
    assert_eq!(
        (&set["kind"], &set["title"], &set["text"]),
        (
            &json!("error"),
            &json!("The settings cannot be read"),
            &json!(LINE)
        ),
        "{set}"
    );
    // Set up: the form starts empty, and an empty field keeps nothing.
    let (flow, choose) = core.start_flow("connect").await;
    assert_eq!(choose["kind"], "choice", "{choose}");
    let form = core.step(&flow, json!({"choice": "duckdns"})).await;
    assert_eq!(form["kind"], "form", "{form}");
    assert_eq!(form["form"]["properties"]["name"]["default"], "", "{form}");
    assert!(
        form["form"]["required"]
            .as_array()
            .unwrap()
            .contains(&json!("secret")),
        "{form}"
    );
    let empty = core.step(&flow, json!({"name": "myhome"})).await;
    assert_eq!(empty["text"], "The token is needed.", "{empty}");
    core.settle(500).await;
    assert!(
        st.fake.seen()[before..].is_empty(),
        "{:?}",
        &st.fake.seen()[before..]
    );
    assert_eq!(store::load_secret(&data).unwrap().unwrap(), mine);
    let said = format!("{:?}{now}{again}{set}{form}{empty}", core.seen("health.changed"));
    assert!(!said.contains(GARBAGE), "{said}");
    // Taken: new settings in place of the file, and the module runs with them.
    let done = core
        .step_through(&flow, json!({"name": "myhome", "secret": TOKEN}))
        .await;
    assert_eq!(done["kind"], "done", "{done}");
    assert_eq!(st.updates(), updates + 1);
    assert_eq!(st.fake.last("/update").unwrap().query("token").unwrap(), TOKEN);
    let s = store::load_settings(&data).unwrap().unwrap();
    assert_eq!(
        (s.provider, s.name.as_str()),
        (Provider::Duckdns, "myhome.duckdns.org")
    );
    assert!(!data.join(format!("{}.tmp", store::SETTINGS)).exists());
    line(&mut core, "myhome.duckdns.org points to 203.0.113.10").await;
    let last = core.seen("health.changed").last().unwrap().clone();
    assert_eq!(last["networks"][0]["state"], "running", "{last}");
    assert_eq!(offers(&core), json!(["connect", "settings", "update", "forget"]));
    assert!(!format!("{:?}{done}", core.seen("health.changed")).contains(GARBAGE));
    stop(core, task).await;
    // A restart reads them: the name stays up to date, nothing more is sent.
    let (mut core, task) = module(&dir, &st).await;
    line(&mut core, "myhome.duckdns.org points to 203.0.113.10").await;
    assert_eq!(offers(&core), json!(["connect", "settings", "update", "forget"]));
    core.settle(500).await;
    assert_eq!(st.updates(), updates + 1);
    stop(core, task).await;

    // Garbage again, and "Forget": the file goes with the rest.
    std::fs::write(data.join(store::SETTINGS), &garbage).unwrap();
    let (mut core, task) = module(&dir, &st).await;
    assert_eq!(line(&mut core, "cannot be read").await, LINE);
    let (flow, ask) = core.start_flow("forget").await;
    assert_eq!(ask["kind"], "choice", "{ask}");
    let gone = core.step(&flow, json!({"choice": "forget"})).await;
    assert_eq!(
        (&gone["kind"], &gone["title"]),
        (&json!("done"), &json!("Forgotten")),
        "{gone}"
    );
    assert_eq!(std::fs::read_dir(&data).unwrap().count(), 0);
    line(&mut core, "Not set up").await;
    assert_eq!(offers(&core), json!(["connect"]));
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// A folder where `settings.json` and `state.json` go, with a file in each
/// (made by hand, or brought by a crafted backup): the settings cannot be
/// read, and "Set up" does what the line says, its new settings in the
/// folder's place. Folders there again go with the rest on "Forget".
#[tokio::test]
async fn a_folder_in_the_settings_place_is_replaced_by_set_up_and_forgotten() {
    const LINE: &str =
        "The saved settings cannot be read; the module's log says why. “Set up” sets it up again.";
    let st = stand().await;
    let dir = testing::temp(ID);
    let data = dir.join("data");
    let folders = |data: &Path| {
        for f in [store::SETTINGS, store::STATE] {
            let _ = std::fs::remove_file(data.join(f));
            std::fs::create_dir_all(data.join(f)).unwrap();
            std::fs::write(data.join(f).join("made-up"), "x").unwrap();
        }
    };
    std::fs::create_dir_all(&data).unwrap();
    folders(&data);
    let (mut core, task) = module(&dir, &st).await;
    assert_eq!(line(&mut core, "cannot be read").await, LINE);
    let last = core.seen("health.changed").last().unwrap().clone();
    assert_eq!(last["networks"][0]["state"], "failed", "{last}");
    assert_eq!(offers(&core), json!(["connect", "forget"]));
    let (flow, _) = core.start_flow("connect").await;
    let form = core.step(&flow, json!({"choice": "duckdns"})).await;
    assert_eq!(form["kind"], "form", "{form}");
    let done = core
        .step_through(&flow, json!({"name": "myhome", "secret": TOKEN}))
        .await;
    assert_eq!(done["kind"], "done", "{done}");
    assert_eq!(st.updates(), 1);
    assert_eq!(st.fake.last("/update").unwrap().query("token").unwrap(), TOKEN);
    let s = store::load_settings(&data).unwrap().unwrap();
    assert_eq!(
        (s.provider, s.name.as_str()),
        (Provider::Duckdns, "myhome.duckdns.org")
    );
    assert!(data.join(store::SETTINGS).is_file() && data.join(store::STATE).is_file());
    line(&mut core, "myhome.duckdns.org points to 203.0.113.10").await;
    assert_eq!(offers(&core), json!(["connect", "settings", "update", "forget"]));
    stop(core, task).await;

    folders(&data);
    let (mut core, task) = module(&dir, &st).await;
    assert_eq!(line(&mut core, "cannot be read").await, LINE);
    let (flow, ask) = core.start_flow("forget").await;
    assert_eq!(ask["kind"], "choice", "{ask}");
    let gone = core.step(&flow, json!({"choice": "forget"})).await;
    assert_eq!(
        (&gone["kind"], &gone["title"]),
        (&json!("done"), &json!("Forgotten")),
        "{gone}"
    );
    assert_eq!(std::fs::read_dir(&data).unwrap().count(), 0);
    line(&mut core, "Not set up").await;
    assert_eq!(offers(&core), json!(["connect"]));
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// Settings of the right shape that the module's own forms would not have
/// written (made by hand, or brought by a crafted backup) count as settings
/// that cannot be read: another format, a name that is no host name or no
/// DuckDNS name, a server or a user name the provider has none of or the
/// form refuses (a dyndns2 server with a port of 0 among them), a check
/// interval out of range (one of 0 would check at
/// once, without end), an echo address over plain HTTP. Beside a token that
/// fits the settings they were made from, nothing is asked or sent, and
/// nothing of them is said. The settings the module wrote run as before.
#[tokio::test]
async fn settings_the_forms_would_not_write_cannot_be_read() {
    const MARK: &str = "made-up-odd-7";
    const LINE: &str =
        "The saved settings cannot be read; the module's log says why. “Set up” sets it up again.";
    let st = stand().await;
    let dir = testing::temp(ID);
    let data = dir.join("data");
    earlier(&dir, &st);
    let (mut core, task) = module(&dir, &st).await;
    assert_eq!(connect(&mut core).await["kind"], "done");
    stop(core, task).await;
    let fine = store::load_settings(&data).unwrap().unwrap();
    let odd = |f: &dyn Fn(&mut Settings)| {
        let mut s = fine.clone();
        f(&mut s);
        s
    };
    let cases = [
        ("the format", odd(&|s| s.format = 99)),
        (
            "a name that is no host name",
            odd(&|s| s.name = format!("{MARK} is no host name")),
        ),
        (
            "no DuckDNS name",
            odd(&|s| s.name = format!("{MARK}.home.duckdns.org")),
        ),
        (
            "a server where DuckDNS has none",
            odd(&|s| s.server = format!("{MARK}.example.org")),
        ),
        ("a user where DuckDNS has none", odd(&|s| s.user = MARK.into())),
        (
            "a dyndns2 server that is no host",
            odd(&|s| {
                s.provider = Provider::Dyndns2;
                s.name = "home.example.net".into();
                s.user = "u".into();
                s.server = format!("{MARK} x");
            }),
        ),
        (
            "a dyndns2 server with a port of 0",
            odd(&|s| {
                s.provider = Provider::Dyndns2;
                s.name = "home.example.net".into();
                s.user = "u".into();
                s.server = format!("{MARK}.example.net:0");
            }),
        ),
        (
            "a user name with a colon",
            odd(&|s| {
                s.provider = Provider::Noip;
                s.name = "home.ddns.net".into();
                s.user = format!("{MARK}:x");
            }),
        ),
        ("a check interval of 0", odd(&|s| s.check_minutes = 0)),
        (
            "a check interval of more than a day",
            odd(&|s| s.check_minutes = store::CHECK_MAX + 1),
        ),
        (
            "an echo over plain HTTP",
            odd(&|s| s.echo = format!("http://127.0.0.1:1/{MARK}")),
        ),
    ];
    for (what, s) in cases {
        store::save_settings(&data, &s).unwrap();
        let before = st.fake.seen().len();
        let (mut core, task) = module(&dir, &st).await;
        assert_eq!(line(&mut core, "cannot be read").await, LINE, "{what}");
        let last = core.seen("health.changed").last().unwrap().clone();
        assert_eq!(last["networks"][0]["state"], "failed", "{what}: {last}");
        assert_eq!(offers(&core), json!(["connect", "forget"]), "{what}");
        core.settle(500).await;
        let seen = st.fake.seen();
        assert!(seen.len() == before, "{what}: {:?}", &seen[before..]);
        let said = format!("{:?}", core.seen("health.changed"));
        assert!(!said.contains(MARK), "{what}: {said}");
        stop(core, task).await;
    }
    // What the module wrote: read, and the name is kept up to date.
    store::save_settings(&data, &fine).unwrap();
    let (mut core, task) = module(&dir, &st).await;
    line(&mut core, "myhome.duckdns.org points to 203.0.113.10").await;
    assert_eq!(offers(&core), json!(["connect", "settings", "update", "forget"]));
    stop(core, task).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// A restore on this machine brings this machine's own settings and keeps
/// its own `private/`: the token matches them and the name keeps being kept
/// up to date.
#[tokio::test]
async fn a_restore_on_this_machine_keeps_the_token_working() {
    let st = stand().await;
    let dir = testing::temp(ID);
    earlier(&dir, &st);
    let data = dir.join("data");
    let (mut core, task) = module(&dir, &st).await;
    assert_eq!(connect(&mut core).await["kind"], "done");
    stop(core, task).await;
    let s = store::load_settings(&data).unwrap().unwrap();
    let k = std::fs::read(data.join(store::STATE)).unwrap();
    for (round, ip) in [(2, "203.0.113.21"), (3, "203.0.113.22")] {
        // The backup's files put in place, the private folder kept.
        for f in [store::SETTINGS, store::STATE] {
            std::fs::remove_file(data.join(f)).unwrap();
        }
        restored(&dir, &s, Some(&k));
        *st.ip.lock().unwrap() = ip.into();
        let (mut core, task) = module(&dir, &st).await;
        st.fake.wait_count("/update", round).await;
        assert_eq!(st.fake.last("/update").unwrap().query("token").unwrap(), TOKEN);
        line(&mut core, &format!("points to {ip}")).await;
        assert_eq!(offers(&core), json!(["connect", "settings", "update", "forget"]));
        stop(core, task).await;
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Every place a round can be started from (the start, the timer, a saved
/// change, "Update now", a set-up's first update) goes through `begin`,
/// which takes the secret only when it may be used with the settings.
#[tokio::test]
async fn no_round_starts_with_a_secret_given_for_other_settings() {
    let dir = testing::temp(ID);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let (notifier, _requests, _runner) = homesm_modkit::start(info());
    let mut m = Module::new(data, notifier, Endpoints::default(), None);
    let mut s = Settings {
        format: store::FORMAT,
        provider: Provider::Dyndns2,
        name: "home.example.net".into(),
        user: "u".into(),
        server: "dyn-b.example.net".into(),
        check_minutes: 5,
        ipv6: false,
        // Nothing answers here: a round that starts ends at once.
        echo: "https://127.0.0.1:1/".into(),
    };
    m.settings = Some(s.clone());
    m.secret = Some(Secret {
        format: store::SECRET_FORMAT,
        provider: Some(Provider::Dyndns2),
        host: "dyn-a.example.net".into(),
        user: "u".into(),
        name: "home.example.net".into(),
        secret: PASSWORD.into(),
        ..Secret::default()
    });
    let none_starts = |m: &mut Module, what: &str| {
        for ask in [Ask::Check, Ask::Force] {
            m.begin(ask, false);
            assert!(m.round.is_none(), "{what}: {ask:?}");
        }
    };
    none_starts(&mut m, "another server");
    // The server it was given for, another user name or another name: none
    // starts either.
    s.server = "dyn-a.example.net".into();
    for (what, user, name) in [
        ("another user name", "v", "home.example.net"),
        ("another name", "u", "other.example.net"),
    ] {
        m.settings = Some(Settings {
            user: user.into(),
            name: name.into(),
            ..s.clone()
        });
        none_starts(&mut m, what);
    }
    // The settings it was given for: a round starts.
    m.settings = Some(s);
    m.begin(Ask::Force, false);
    let round = m.round.take().unwrap();
    round.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_secret_fits_only_the_settings_it_was_given_for() {
    let ep = Endpoints::default();
    let mut s = Settings {
        format: store::FORMAT,
        provider: Provider::Duckdns,
        name: "myhome.duckdns.org".into(),
        user: String::new(),
        server: String::new(),
        check_minutes: 5,
        ipv6: false,
        echo: store::ECHO_DEFAULT.into(),
    };
    let duck = Secret {
        format: store::SECRET_FORMAT,
        provider: Some(Provider::Duckdns),
        host: "www.duckdns.org".into(),
        name: "myhome.duckdns.org".into(),
        secret: "t".into(),
        ..Secret::default()
    };
    assert_eq!(lack(&ep, &s, Some(&duck)), None);
    assert_eq!(lack(&ep, &s, None), Some(Lack::Absent));
    // A record without format 1: the provider and the host alone.
    let unformatted = Secret {
        format: 0,
        name: String::new(),
        ..duck.clone()
    };
    assert_eq!(lack(&ep, &s, Some(&unformatted)), Some(Lack::Unrecorded));
    // Another machine's settings at the same provider: another name.
    s.name = "otherhome.duckdns.org".into();
    assert_eq!(lack(&ep, &s, Some(&duck)), Some(Lack::Other(vec![Differs::Name])));
    s.name = "myhome.duckdns.org".into();
    let empty = Secret {
        secret: String::new(),
        ..duck.clone()
    };
    assert_eq!(lack(&ep, &s, Some(&empty)), Some(Lack::Absent));
    let bare = Secret {
        secret: "t".into(),
        ..Secret::default()
    };
    assert_eq!(lack(&ep, &s, Some(&bare)), Some(Lack::Unrecorded));
    let no_host = Secret {
        host: String::new(),
        ..duck.clone()
    };
    assert_eq!(lack(&ep, &s, Some(&no_host)), Some(Lack::Unrecorded));
    // The provider's host is another than the one it was given for.
    let moved = Secret {
        host: "update.duckdns.example".into(),
        ..duck.clone()
    };
    assert_eq!(
        lack(&ep, &s, Some(&moved)),
        Some(Lack::Elsewhere("update.duckdns.example".into()))
    );
    // Another provider's settings.
    s.provider = Provider::Cloudflare;
    assert_eq!(
        lack(&ep, &s, Some(&duck)),
        Some(Lack::Elsewhere("DuckDNS".into()))
    );
    // Cloudflare: another record of the zone, or a name in another zone.
    let cf = Secret {
        format: store::SECRET_FORMAT,
        provider: Some(Provider::Cloudflare),
        host: "api.cloudflare.com".into(),
        name: "home.example.org".into(),
        secret: "t".into(),
        ..Secret::default()
    };
    s.name = "home.example.org".into();
    assert_eq!(lack(&ep, &s, Some(&cf)), None);
    for other in ["www.example.org", "home.example.net"] {
        s.name = other.into();
        assert_eq!(
            lack(&ep, &s, Some(&cf)),
            Some(Lack::Other(vec![Differs::Name])),
            "{other}"
        );
    }
    // The services with a user name: another user name, another host name,
    // or both.
    for p in [Provider::Noip, Provider::Dynu, Provider::Dyndns2] {
        let mut s = Settings {
            provider: p,
            name: "home.example.net".into(),
            user: "u".into(),
            server: if p == Provider::Dyndns2 {
                "dyn.example.org".into()
            } else {
                String::new()
            },
            ..s.clone()
        };
        let x = Secret {
            format: store::SECRET_FORMAT,
            provider: Some(p),
            host: provider::destination(&ep, &s, "").unwrap(),
            user: "u".into(),
            name: "home.example.net".into(),
            secret: "p".into(),
            ..Secret::default()
        };
        assert_eq!(lack(&ep, &s, Some(&x)), None, "{p:?}");
        s.user = "v".into();
        assert_eq!(
            lack(&ep, &s, Some(&x)),
            Some(Lack::Other(vec![Differs::User])),
            "{p:?}"
        );
        s.name = "other.example.net".into();
        assert_eq!(
            lack(&ep, &s, Some(&x)),
            Some(Lack::Other(vec![Differs::User, Differs::Name])),
            "{p:?}"
        );
        s.user = "u".into();
        assert_eq!(
            lack(&ep, &s, Some(&x)),
            Some(Lack::Other(vec![Differs::Name])),
            "{p:?}"
        );
    }
    assert_eq!(
        differ_words(Provider::Noip, &[Differs::User, Differs::Name]),
        "another user name and another name"
    );
    assert_eq!(
        differ_words(Provider::Cloudflare, &[Differs::Name]),
        "another zone or record"
    );
    // An address template: its own host, and the name it was given with.
    s.provider = Provider::Template;
    s.name = "a.example.org".into();
    let tpl = Secret {
        format: store::SECRET_FORMAT,
        provider: Some(Provider::Template),
        host: "dyn.example.org".into(),
        name: "a.example.org".into(),
        template: "https://me:pw@dyn.example.org/u?k=made-up&ip={{ip}}".into(),
        ..Secret::default()
    };
    assert_eq!(lack(&ep, &s, Some(&tpl)), None);
    s.name = "b.example.org".into();
    assert_eq!(lack(&ep, &s, Some(&tpl)), Some(Lack::Other(vec![Differs::Name])));
    s.name = "a.example.org".into();
    let edited = Secret {
        template: "https://other.example.org/u?k=made-up".into(),
        ..tpl.clone()
    };
    assert_eq!(
        lack(&ep, &s, Some(&edited)),
        Some(Lack::Elsewhere("dyn.example.org".into()))
    );
    // A template's secret for settings of a dyndns2 service, and one of its own.
    s.provider = Provider::Dyndns2;
    s.server = "dyn.example.org".into();
    assert_eq!(
        lack(&ep, &s, Some(&tpl)),
        Some(Lack::Elsewhere("an address template".into()))
    );
    let dyn2 = Secret {
        format: store::SECRET_FORMAT,
        provider: Some(Provider::Dyndns2),
        host: "dyn.example.org".into(),
        name: "a.example.org".into(),
        secret: "p".into(),
        ..Secret::default()
    };
    assert_eq!(lack(&ep, &s, Some(&dyn2)), None);
    s.server = "dyn-b.example.org".into();
    assert_eq!(
        lack(&ep, &s, Some(&dyn2)),
        Some(Lack::Elsewhere("dyn.example.org".into()))
    );
}
