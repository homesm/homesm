//! The Spotify module end to end, against a fake on this machine of
//! Spotify's accounts service (the authorization code with PKCE, its
//! renewal) and of its Web API (the account, the player, the devices, the
//! playlists and the player's commands), in their published shapes. This
//! test is the core.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use homesm_oauth::testing::{Answer, Core, Fake, Seen, args, reading, temp};
use serde_json::{Value, json};

/// What the fake Spotify holds.
struct Spotify {
    playing: bool,
    device: String,
    volume: f64,
    context: Option<String>,
    title: String,
    shuffle: bool,
    access: Vec<String>,
    revoked: bool,
    renewed: usize,
    product: &'static str,
    user: &'static str,
}

fn device_json(id: &str, active: bool, volume: f64) -> Value {
    let name = if id == "d1" { "Kitchen" } else { "Living room" };
    json!({"id": id, "is_active": active, "is_restricted": false, "name": name, "type": "Speaker",
           "volume_percent": volume, "supports_volume": true})
}

fn spotify(st: &Arc<Mutex<Spotify>>, s: &Seen) -> Answer {
    let mut g = st.lock().unwrap();
    let path = s.path().to_owned();
    if path == "/api/token" {
        assert_eq!(s.form("client_id").as_deref(), Some("cid"));
        return match s.form("grant_type").as_deref() {
            Some("authorization_code") => {
                assert_eq!(
                    s.form("redirect_uri").as_deref(),
                    Some("https://home-sm.com/signed-in/")
                );
                assert!(s.form("code_verifier").is_some_and(|v| v.len() >= 43));
                if s.form("code").as_deref() != Some("AUTH-1") {
                    return Answer::json(
                        400,
                        json!({"error": "invalid_grant", "error_description": "Invalid authorization code"}),
                    );
                }
                g.access.push("BQ-short".into());
                // Short-lived, so that the first read renews it.
                Answer::json(
                    200,
                    json!({"access_token": "BQ-short", "token_type": "Bearer", "expires_in": 30, "refresh_token": "AQ-1",
                                         "scope": "user-read-playback-state user-modify-playback-state"}),
                )
            }
            Some("refresh_token") => {
                if g.revoked {
                    return Answer::json(
                        400,
                        json!({"error": "invalid_grant", "error_description": "Refresh token revoked"}),
                    );
                }
                g.renewed += 1;
                let t = format!("BQ-{}", g.renewed);
                g.access.push(t.clone());
                Answer::json(
                    200,
                    json!({"access_token": t, "token_type": "Bearer", "expires_in": 3600}),
                )
            }
            _ => Answer::json(400, json!({"error": "unsupported_grant_type"})),
        };
    }
    let ok = s.bearer().is_some_and(|b| g.access.iter().any(|a| a == b)) && !g.revoked;
    if !ok {
        return Answer::json(
            401,
            json!({"error": {"status": 401, "message": "The access token expired"}}),
        );
    }
    let premium = g.product == "premium";
    let refuse_free = || {
        Answer::json(
            403,
            json!({"error": {"status": 403, "message": "Player command failed: Premium required", "reason": "PREMIUM_REQUIRED"}}),
        )
    };
    match (s.method.as_str(), path.as_str()) {
        ("GET", "/v1/me") => Answer::json(
            200,
            json!({"id": g.user, "display_name": "Anna", "product": g.product}),
        ),
        ("GET", "/v1/me/player") => Answer::json(
            200,
            json!({
                "device": device_json(&g.device, true, g.volume),
                "shuffle_state": g.shuffle, "repeat_state": "off", "progress_ms": 10_000, "is_playing": g.playing,
                "context": g.context.as_ref().map(|c| json!({"uri": c, "type": "playlist"})),
                "currently_playing_type": "track",
                "item": {"name": g.title, "duration_ms": 200_000, "artists": [{"name": "Amy"}],
                         "album": {"name": "Album", "images": [{"url": "https://i.scdn.co/image/a", "width": 640}]}}
            }),
        ),
        ("GET", "/v1/me/player/devices") => Answer::json(
            200,
            json!({"devices": [device_json("d1", g.device == "d1", g.volume), device_json("d2", g.device == "d2", 20.0)]}),
        ),
        ("GET", "/v1/me/playlists") => Answer::json(
            200,
            json!({"items": [{"name": "Morning", "uri": "spotify:playlist:m1"}, {"name": "Calm", "uri": "spotify:playlist:c1"}]}),
        ),
        _ if !premium => refuse_free(),
        ("PUT", "/v1/me/player/pause") => {
            g.playing = false;
            Answer::status(204)
        }
        ("PUT", "/v1/me/player/play") => {
            if let Some(uri) = s.json()["context_uri"].as_str() {
                assert_eq!(s.query("device_id").as_deref(), Some(g.device.as_str()));
                g.context = Some(uri.to_owned());
                g.title = "First of the playlist".into();
            }
            g.playing = true;
            Answer::status(204)
        }
        ("POST", "/v1/me/player/next") => {
            g.title = "Next song".into();
            Answer::status(204)
        }
        ("PUT", "/v1/me/player/volume") => {
            g.volume = s.query("volume_percent").unwrap().parse().unwrap();
            Answer::status(204)
        }
        ("PUT", "/v1/me/player") => {
            g.device = s.json()["device_ids"][0].as_str().unwrap().to_owned();
            Answer::status(204)
        }
        ("PUT", "/v1/me/player/shuffle") => {
            g.shuffle = s.query("state").as_deref() == Some("true");
            Answer::status(204)
        }
        _ => Answer::json(404, json!({"error": {"status": 404, "message": "Not found"}})),
    }
}

fn start(
    dir: &std::path::Path,
    fake: &Fake,
    client: bool,
) -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
    let mut rest = vec!["--accounts-url", &fake.url, "--api-url", &fake.url];
    if client {
        rest.extend(["--client-id", "cid"]);
    }
    let a = args(dir, "spotify", &rest);
    let endpoint = a.endpoint.clone();
    (endpoint, tokio::spawn(homesm_spotify::run(a)))
}

/// The sign-in's state, from the link to Spotify's page.
fn state_of(step: &Value) -> String {
    let url = step["link"]["url"].as_str().unwrap();
    url.split('&')
        .find_map(|p| p.strip_prefix("state="))
        .unwrap()
        .to_owned()
}

async fn wait_value(core: &mut Core, id: &str, part: &str, value: &str, want: Value) {
    core.wait("values.changed", |p| {
        reading(p, id, part, value).is_some_and(|r| r["data"] == want)
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_core_signs_in_to_spotify_and_controls_what_plays() {
    let st = Arc::new(Mutex::new(Spotify {
        playing: true,
        device: "d1".into(),
        volume: 40.0,
        context: None,
        title: "Song".into(),
        shuffle: false,
        access: Vec::new(),
        revoked: false,
        renewed: 0,
        product: "premium",
        user: "anna1990",
    }));
    let s2 = st.clone();
    let fake = Fake::start(move |s| spotify(&s2, s)).await;
    let dir = temp("spotify");
    let (endpoint, module) = start(&dir, &fake, true);
    let (mut core, inv) = Core::begin(&endpoint, "spotify").await;
    assert_eq!(inv["devices"].as_array().unwrap().len(), 0);

    // The link to Spotify's sign-in page, with PKCE.
    let (flow, step) = core.start_flow("sign_in").await;
    assert_eq!(step["title"], "Sign in with Spotify");
    let url = step["link"]["url"].as_str().unwrap().to_owned();
    assert!(
        url.starts_with(&format!(
            "{}/authorize?response_type=code&client_id=cid&",
            fake.url
        )),
        "{url}"
    );
    assert!(url.contains("code_challenge_method=S256") && url.contains("show_dialog=true"));
    let state = state_of(&step);

    // Another sign-in's address, then a wrong code, then the right one.
    let again = core
        .step(
            &flow,
            json!({"answer": "https://home-sm.com/signed-in/?code=AUTH-1&state=other"}),
        )
        .await;
    assert!(
        again["text"]
            .as_str()
            .unwrap()
            .starts_with("That address belongs to another sign-in"),
        "{again}"
    );
    let step = core
        .step(
            &flow,
            json!({"answer": format!("https://home-sm.com/signed-in/?code=AUTH-1&state={state}")}),
        )
        .await;
    assert_eq!(step["kind"], "progress");
    let done = core.moved(&flow).await;
    assert_eq!(done["kind"], "done", "{done}");

    let added = core.wait("inventory.changed", |p| p.get("added").is_some()).await;
    let dev = &added["added"][0];
    let id = dev["device"].as_str().unwrap().to_owned();
    assert!(id.starts_with("spotify_") && !id.contains("anna"));
    assert_eq!(
        (&dev["kind"], &dev["maker"], &dev["suggested_name"]),
        (
            &json!("media_player"),
            &json!("Spotify"),
            &json!("Spotify (Anna)")
        )
    );
    let parts: Vec<&str> = dev["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["part"].as_str().unwrap())
        .collect();
    assert_eq!(parts, ["main", "device", "playlist", "shuffle"]);

    // The short token renewed first; then what plays, the devices and the playlists.
    wait_value(&mut core, &id, "main", "title", json!("Song")).await;
    wait_value(&mut core, &id, "device", "option", json!("Kitchen")).await;
    assert_eq!(st.lock().unwrap().renewed, 1);
    let options = core
        .wait("inventory.changed", |p| {
            p["updated"][0]["parts"][2]["capabilities"][0]["limits"]["option"]["options"]
                .as_array()
                .is_some_and(|o| o.len() == 2)
        })
        .await;
    assert_eq!(
        options["updated"][0]["parts"][2]["capabilities"][0]["limits"]["option"]["options"],
        json!(["Morning", "Calm"])
    );
    // Only the sign-in's own question used the short token; every read after it the renewed one.
    assert!(
        fake.seen()
            .iter()
            .filter(|s| s.path().starts_with("/v1/me/"))
            .all(|s| s.bearer() == Some("BQ-1"))
    );

    // Commands, each confirmed by the player read a second later.
    let op = core
        .command(&id, "main", "media_playback", "pause", json!({}))
        .await;
    assert_eq!(
        (op["state"].as_str(), op["evidence"].as_str()),
        (Some("confirmed"), Some("Spotify's player reported paused"))
    );
    let op = core
        .command(&id, "playlist", "choice", "choose", json!({"option": "Morning"}))
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    wait_value(&mut core, &id, "playlist", "option", json!("Morning")).await;
    let op = core
        .command(&id, "main", "volume", "set_volume", json!({"volume": 35}))
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    let op = core
        .command(&id, "main", "media_playback", "next", json!({}))
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    let op = core
        .command(
            &id,
            "device",
            "choice",
            "choose",
            json!({"option": "Living room"}),
        )
        .await;
    assert_eq!(op["state"], "confirmed", "{op}");
    let op = core.command(&id, "shuffle", "onoff", "turn_on", json!({})).await;
    assert_eq!(op["state"], "confirmed", "{op}");
    assert!(st.lock().unwrap().shuffle);

    // Refused at once.
    for (part, cap, cmd, args, want) in [
        ("playlist", "choice", "choose", json!({"option": "Nothing"}), 1003),
        ("main", "volume", "set_volume", json!({"volume": 120}), 1003),
        (
            "main",
            "media_playback",
            "play_url",
            json!({"url": "https://x"}),
            1002,
        ),
        ("main", "media_playback", "play", json!({"loud": true}), 1003),
        ("speaker", "onoff", "turn_on", json!({}), 1001),
    ] {
        assert_eq!(
            core.refused(&id, part, cap, cmd, args.clone()).await,
            want,
            "{part} {cmd} {args}"
        );
    }

    // The files: the refresh token in secrets.json (0600), no name anywhere.
    let secrets = std::fs::read_to_string(dir.join("data/secrets.json")).unwrap();
    assert!(secrets.contains("AQ-1") && !secrets.contains("BQ-"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join("data/secrets.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let accounts = std::fs::read_to_string(dir.join("data/accounts.json")).unwrap();
    assert!(
        !accounts.contains("anna") && !accounts.contains("Anna"),
        "{accounts}"
    );

    // Spotify ends the sign-in: a command fails, and the health says so.
    st.lock().unwrap().revoked = true;
    let op = core
        .command(&id, "main", "volume", "set_volume", json!({"volume": 20}))
        .await;
    assert_eq!(op["state"], "failed", "{op}");
    assert!(
        op["error"]
            .as_str()
            .unwrap()
            .contains("Spotify ended the sign-in"),
        "{op}"
    );
    let h = core.ok("health", json!({})).await;
    assert!(h.to_string().contains("sign in with Spotify again"), "{h}");

    // A restart: the account is back from its files, without a name.
    core.ok("shutdown", json!({})).await;
    let _ = module.await;
    {
        let mut g = st.lock().unwrap();
        g.revoked = false;
        g.user = "bob";
        g.product = "free";
    }
    let (endpoint, module) = start(&dir, &fake, true);
    let (mut core, inv) = Core::begin(&endpoint, "spotify").await;
    let back = &inv["devices"][0];
    assert_eq!(back["device"], id.as_str());
    assert!(back.get("suggested_name").is_none());

    // A second account without Premium: shown, but not controlled.
    let (flow, step) = core.start_flow("sign_in").await;
    let state = state_of(&step);
    core.step(&flow, json!({"answer": format!("code=AUTH-1&state={state}")}))
        .await;
    let done = core.moved(&flow).await;
    assert!(
        done["text"]
            .as_str()
            .unwrap()
            .contains("only on a Premium account"),
        "{done}"
    );
    let added = core.wait("inventory.changed", |p| p.get("added").is_some()).await;
    let free = added["added"][0]["device"].as_str().unwrap().to_owned();
    assert_ne!(free, id);
    assert_eq!(
        core.refused(&free, "main", "media_playback", "pause", json!({}))
            .await,
        1002
    );

    // Removed: its token is forgotten.
    core.ok("device.remove", json!({"device": free})).await;
    let secrets = std::fs::read_to_string(dir.join("data/secrets.json")).unwrap();
    assert!(!secrets.contains(&free));
    core.ok("shutdown", json!({})).await;
    let _ = module.await;

    // Without a client id: signing in is not offered, and Spotify not asked.
    let asked = fake.seen().len();
    let (endpoint, module) = start(&dir, &fake, false);
    let (mut core, _) = Core::begin(&endpoint, "spotify").await;
    let s = core.ok("setup.start", json!({"flow": "sign_in"})).await;
    assert_eq!(s["step"]["title"], "Signing in is not available");
    core.ok("shutdown", json!({})).await;
    let _ = module.await;
    assert_eq!(fake.seen().len(), asked);
    let _ = std::fs::remove_dir_all(&dir);
}
