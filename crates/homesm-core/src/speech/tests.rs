#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use std::sync::Mutex;

use futures_util::{SinkExt, StreamExt};
use homesm_protocol::transport::{Listener, endpoint_for, ws_server};
use homesm_protocol::{Incoming, method, rpc};
use http_body_util::BodyExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::tungstenite::Message;
use tower::ServiceExt;

use super::*;
use crate::core::Config;
use crate::host::Host;

#[test]
fn only_clips_on_this_machine_are_taken() {
    assert_eq!(
        local_target("http://127.0.0.1:41877/s/h6t2w9c4.mp3"),
        Some((41877, "/s/h6t2w9c4.mp3".to_owned()))
    );
    for bad in [
        "http://192.168.1.5:41877/s/x.mp3",
        "https://127.0.0.1:41877/s/x.mp3",
        "http://127.0.0.1:0/s/x.mp3",
        "http://127.0.0.1:41877/",
        "http://127.0.0.1:41877/s/x.mp3?y=1",
        "http://127.0.0.1:41877/s/../x",
        "http://127.0.0.1@evil:41877/s/x.mp3",
        "http://127.0.0.1:41873/p/q3vk7m2x9c4h8n1t6w5z0b3f7j2r9d4s.jpg",
        "http://127.0.0.1:8080/api/v1/system",
    ] {
        assert_eq!(local_target(bad), None, "{bad}");
    }
}

#[test]
fn the_address_speakers_reach() {
    assert_eq!(
        address_for("192.168.1.20:8080").unwrap(),
        "http://192.168.1.20:8080"
    );
    let e = address_for("127.0.0.1:8080").unwrap_err();
    assert!(e.contains("--listen 0.0.0.0:8080"), "{e}");
    assert!(address_for("localhost:8080").is_err());
    // Every address: the one of the interface the default route leaves through.
    if let Ok(a) = address_for("0.0.0.0:8085") {
        assert!(
            a.starts_with("http://") && a.ends_with(":8085") && !a.contains("0.0.0.0"),
            "{a}"
        );
    }
}

/// A clip served on this machine as the online module serves it: the
/// bytes, a byte range when asked, and what each request asked for.
async fn clip_server(bytes: Vec<u8>, asked: Arc<Mutex<Vec<String>>>) -> u16 {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let bytes = bytes.clone();
            let asked = asked.clone();
            tokio::spawn(async move {
                let mut head = Vec::new();
                let mut b = [0u8; 1024];
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = s.read(&mut b).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    head.extend_from_slice(&b[..n]);
                }
                let head = String::from_utf8_lossy(&head).into_owned();
                asked.lock().unwrap().push(head.clone());
                let range = head.lines().find_map(|l| {
                    l.to_ascii_lowercase()
                        .strip_prefix("range: bytes=")
                        .map(str::to_owned)
                });
                let (status, body, extra) = match range {
                    Some(r) => {
                        let (a, b) = r.split_once('-').unwrap();
                        let (a, b): (usize, usize) = (a.parse().unwrap(), b.parse().unwrap());
                        (
                            "206 Partial Content",
                            bytes[a..=b].to_vec(),
                            format!("Content-Range: bytes {a}-{b}/{}\r\n", bytes.len()),
                        )
                    }
                    None => ("200 OK", bytes.clone(), String::new()),
                };
                let out = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: audio/mpeg\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\n{extra}Connection: close\r\n\r\n",
                    body.len()
                );
                s.write_all(out.as_bytes()).await.unwrap();
                if !head.starts_with("HEAD") {
                    s.write_all(&body).await.unwrap();
                }
            });
        }
    });
    port
}

/// A module the service manager would run, faked. The voice `voice_ok`
/// speaks (its clip at `clip`, 2.5 s), `voice_gone` fails; a speaker takes
/// its volume and, given an address, plays it for a moment and stops.
async fn fake_module(
    mut listener: Listener,
    id: &'static str,
    devices: Json,
    clip: String,
    log: Arc<Mutex<Vec<Json>>>,
) {
    let stream = listener.accept(None).await.unwrap();
    let mut ws = ws_server(stream).await.unwrap();
    let mut seq = 1;
    let mut cursor = move || {
        seq += 1;
        json!({"session": "s1", "seq": seq})
    };
    let reading = |d: &str, c: &str, v: &str, data: Json| json!({"device": d, "part": "main", "capability": c, "value": v, "data": data, "at": now_ms(), "quality": "fresh"});
    let mut first = Vec::new();
    for d in devices.as_array().unwrap() {
        let dev = d["device"].as_str().unwrap();
        if d["kind"] == "speaker" {
            first.push(reading(dev, "volume", "volume", json!(25)));
            first.push(reading(dev, "media_playback", "state", json!("stopped")));
        }
    }
    while let Some(Ok(msg)) = ws.next().await {
        let Message::Text(text) = msg else { continue };
        let Ok(Incoming::Request {
            id: rid,
            method,
            params,
        }) = Incoming::parse(text.as_str())
        else {
            continue;
        };
        let result = match method.as_str() {
            method::HELLO => {
                json!({"protocol": 1, "module": {"id": id, "name": id, "version": "1", "offers": []}})
            }
            method::INVENTORY_SNAPSHOT => json!({"cursor": cursor(), "devices": devices}),
            method::VALUES_SNAPSHOT => json!({"cursor": cursor(), "readings": first}),
            method::HEALTH => json!({"state": "ok"}),
            _ => json!({}),
        };
        ws.send(Message::text(rpc::response(rid, &result))).await.unwrap();
        if method != method::COMMAND {
            continue;
        }
        log.lock().unwrap().push(params.clone());
        let op = params["op"].clone();
        let dev = params["device"].as_str().unwrap_or_default().to_owned();
        let send = |m: &str, p: Json| Message::text(rpc::notification(m, &p));
        match params["command"].as_str().unwrap_or_default() {
            "speak" if dev == "voice_gone" => {
                let o = json!({"op": op, "state": "failed", "error": "ElevenLabs refused the key (HTTP 401): Invalid API key", "at": 1});
                ws.send(send(method::OPERATION_UPDATED, o)).await.unwrap();
            }
            "speak" => {
                let o = json!({"op": op, "state": "confirmed", "evidence": "ElevenLabs spoke 29 characters in Rachel's voice: a clip of 2.5 s, kept for 15 minutes.",
                    "result": {"clip": clip, "duration": 2.5}, "at": 1});
                ws.send(send(method::OPERATION_UPDATED, o)).await.unwrap();
            }
            "set_volume" => {
                let v = params["args"]["volume"].clone();
                let r = json!({"cursor": cursor(), "readings": [reading(&dev, "volume", "volume", v)]});
                ws.send(send(method::VALUES_CHANGED, r)).await.unwrap();
                let o = json!({"op": op, "state": "confirmed", "evidence": "The device reported the volume.", "at": 1});
                ws.send(send(method::OPERATION_UPDATED, o)).await.unwrap();
            }
            "play_url" => {
                let r = json!({"cursor": cursor(), "readings": [reading(&dev, "media_playback", "state", json!("playing"))]});
                ws.send(send(method::VALUES_CHANGED, r)).await.unwrap();
                let o = json!({"op": op, "state": "confirmed", "evidence": "The device reported playing.", "at": 1});
                ws.send(send(method::OPERATION_UPDATED, o)).await.unwrap();
                tokio::time::sleep(Duration::from_millis(300)).await;
                let r = json!({"cursor": cursor(), "readings": [reading(&dev, "media_playback", "state", json!("stopped"))]});
                ws.send(send(method::VALUES_CHANGED, r)).await.unwrap();
            }
            _ => {}
        }
    }
}

fn device(id: &str, kind: &str, caps: Json) -> Json {
    json!({"device": id, "identifiers": [{"scheme": "vendor", "value": id}], "availability": "online",
        "kind": kind, "parts": [{"part": "main", "capabilities": caps}]})
}

async fn until(what: &str, f: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(tokio::time::Instant::now() < deadline, "never: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

struct Home {
    core: Arc<Core>,
    dir: std::path::PathBuf,
    home: String,
    voice_ok: String,
    voice_gone: String,
    kitchen: String,
    living: String,
    commands: Arc<Mutex<Vec<Json>>>,
    asked: Arc<Mutex<Vec<String>>>,
}

async fn home(listen: &str) -> Home {
    let dir = std::env::temp_dir().join(format!("homesm-speech-{}", homesm_base::ids::random(8)));
    let run_dir = dir.join("run");
    let core = Core::open(Config {
        data_dir: dir.clone(),
        runtime_dir: run_dir.clone(),
        listen: listen.into(),
        link_listen: None,
        ui_dir: None,
        exe: dir.join("no such program"),
        safe_mode: false,
        remote_link: Default::default(),
        zeesm: None,
        zwsm: None,
        mtsm: None,
        thsm: None,
        tssm: None,
        service_modules: vec!["online".into(), "cast".into()],
        developer: Default::default(),
        beside: Default::default(),
    })
    .await
    .unwrap();
    std::fs::create_dir_all(&run_dir).unwrap();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let mp3: Vec<u8> = (0..1000u32).map(|i| (i % 251) as u8).collect();
    let port = clip_server(mp3, asked.clone()).await;
    let clip = format!("http://127.0.0.1:{port}/s/q3vk7m2x9c4h8n1t6w5z0b3f7j2r9d4s.mp3");
    let commands = Arc::new(Mutex::new(Vec::new()));
    let speech = json!([{"capability": "speech", "limits": {"voice": {"options": ["Rachel", "Adam"]}}}]);
    let speaker =
        json!([{"capability": "media_playback", "features": ["play_url"]}, {"capability": "volume"}]);
    let modules = [
        (
            "online",
            json!([
                device("voice_ok", "voice", speech.clone()),
                device("voice_gone", "voice", speech)
            ]),
        ),
        (
            "cast",
            json!([
                device("kitchen", "speaker", speaker.clone()),
                device("living", "speaker", speaker)
            ]),
        ),
    ];
    for (id, devices) in modules {
        let listener = Listener::bind(&endpoint_for(&run_dir, id)).unwrap();
        tokio::spawn(fake_module(listener, id, devices, clip.clone(), commands.clone()));
        Host::start(&core, id);
    }
    let did = |module: &str, d: &str| {
        lock(&core.model)
            .by_module
            .get(&(module.to_owned(), d.to_owned()))
            .cloned()
    };
    until("the devices and their values", || {
        let ids = [
            did("online", "voice_ok"),
            did("online", "voice_gone"),
            did("cast", "kitchen"),
            did("cast", "living"),
        ];
        ids.iter().all(Option::is_some)
            && core.host.is_running("online")
            && core.host.is_running("cast")
            && ids[2]
                .as_deref()
                .is_some_and(|k| number(&core, k, "main", VOLUME, "volume") == Some(25.0))
    })
    .await;
    let voice_ok = did("online", "voice_ok").unwrap();
    let home = lock(&core.model).device_home(&voice_ok).unwrap().to_owned();
    Home {
        voice_gone: did("online", "voice_gone").unwrap(),
        kitchen: did("cast", "kitchen").unwrap(),
        living: did("cast", "living").unwrap(),
        voice_ok,
        home,
        core,
        dir,
        commands,
        asked,
    }
}

type Outcomes = Arc<Mutex<Vec<(String, String, String)>>>;

fn saying(h: &Home, voice: &str, volume: Option<f64>) -> (Saying, Report, Outcomes) {
    let got: Outcomes = Arc::new(Mutex::new(Vec::new()));
    let g = got.clone();
    let report: Report = Box::new(move |op, state, evidence| {
        g.lock()
            .unwrap()
            .push((op.to_owned(), state.to_owned(), evidence.to_owned()));
    });
    let s = Saying {
        who: Who::home(&h.home),
        clip_op: "op_clip".into(),
        voice: (voice.to_owned(), "main".into()),
        text: "Someone is at the front door.".into(),
        voice_name: Some("Adam".into()),
        players: vec![
            ("op_kitchen".into(), h.kitchen.clone(), "main".into()),
            ("op_living".into(), h.living.clone(), "main".into()),
        ],
        volume,
        cause: Cause::new(homesm_base::CauseBy::Rule, "say_at_the_door"),
        play_as: Default::default(),
    };
    (s, report, got)
}

fn outcome_of(got: &Outcomes, op: &str) -> (String, String) {
    got.lock()
        .unwrap()
        .iter()
        .find(|(o, _, _)| o == op)
        .map(|(_, s, e)| (s.clone(), e.clone()))
        .unwrap_or_default()
}

async fn get(
    core: &Arc<Core>,
    path: &str,
    from: &str,
    range: Option<&str>,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let mut b = axum::http::Request::builder().uri(path);
    if let Some(r) = range {
        b = b.header(header::RANGE, r);
    }
    let mut req = b.body(Body::empty()).unwrap();
    // `tunnel:<address>`: through a tunnel module's door, as the door marks it.
    match from.strip_prefix("tunnel:") {
        Some(visitor) => {
            let ip: IpAddr = visitor.parse().unwrap();
            req.extensions_mut()
                .insert(axum::extract::ConnectInfo(crate::access::Tunnel(
                    SocketAddr::new(ip, 50000),
                )));
        }
        None => {
            let ip: IpAddr = from.parse().unwrap();
            req.extensions_mut()
                .insert(axum::extract::ConnectInfo(SocketAddr::new(ip, 50000)));
        }
    }
    let res = routes().with_state(core.clone()).oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let body = res.into_body().collect().await.unwrap().to_bytes().to_vec();
    (status, headers, body)
}

/// The voice makes the clip once; each speaker takes the volume, plays the
/// core's address of the clip, and gets its volume back once it stopped;
/// a speaker on the home network fetches the clip through the core.
#[tokio::test]
async fn a_text_is_said_on_two_speakers_and_their_volume_put_back() {
    let h = home("192.0.2.10:8080").await;
    let (s, report, got) = saying(&h, &h.voice_ok, Some(40.0));
    say(&h.core, s, report);
    until("three outcomes", || got.lock().unwrap().len() == 3).await;
    let (state, evidence) = outcome_of(&got, "op_clip");
    assert_eq!(state, "confirmed");
    assert!(
        evidence.starts_with("ElevenLabs spoke 29 characters"),
        "{evidence}"
    );
    for op in ["op_kitchen", "op_living"] {
        let (state, evidence) = outcome_of(&got, op);
        assert_eq!(state, "confirmed", "{evidence}");
        assert!(evidence.starts_with("It played the clip ("), "{evidence}");
        assert!(evidence.ends_with("the volume is back at 25 %"), "{evidence}");
    }
    let cmds = h.commands.lock().unwrap().clone();
    let speak: Vec<&Json> = cmds.iter().filter(|c| c["command"] == "speak").collect();
    assert_eq!(speak.len(), 1, "one clip for both: {cmds:#?}");
    assert_eq!(
        speak[0]["args"],
        json!({"text": "Someone is at the front door.", "voice": "Adam"})
    );
    assert_eq!(speak[0]["cause"]["id"], "say_at_the_door");
    let mut url = String::new();
    for dev in ["kitchen", "living"] {
        let to: Vec<String> = cmds
            .iter()
            .filter(|c| c["device"] == dev)
            .map(|c| format!("{} {}", c["command"].as_str().unwrap(), c["args"]))
            .collect();
        assert_eq!(to.len(), 3, "{to:#?}");
        assert_eq!(to[0], r#"set_volume {"volume":40.0}"#);
        assert!(
            to[1].starts_with(r#"play_url {"url":"http://192.0.2.10:8080/clips/"#),
            "{to:?}"
        );
        assert_eq!(to[2], r#"set_volume {"volume":25.0}"#);
        let u: Json = serde_json::from_str(to[1].strip_prefix("play_url ").unwrap()).unwrap();
        url = u["url"].as_str().unwrap().to_owned();
    }
    // The clip's address on the home network: from the module, as it is.
    let path = url.strip_prefix("http://192.0.2.10:8080").unwrap().to_owned();
    let token = path.trim_start_matches("/clips/").trim_end_matches(".mp3");
    assert_eq!(token.len(), 32);
    let (status, headers, body) = get(&h.core, &path, "192.168.1.20", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "audio/mpeg");
    assert_eq!(headers[header::CONTENT_LENGTH], "1000");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(body.len(), 1000);
    assert_eq!(body[251], 0);
    let (status, headers, body) = get(&h.core, &path, "192.168.1.20", Some("bytes=10-19")).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(headers[header::CONTENT_RANGE], "bytes 10-19/1000");
    assert_eq!(body, (10..20).map(|i| i as u8).collect::<Vec<_>>());
    {
        let asked = h.asked.lock().unwrap();
        assert!(
            asked[0].starts_with("GET /s/q3vk7m2x9c4h8n1t6w5z0b3f7j2r9d4s.mp3 HTTP/1.1"),
            "{asked:?}"
        );
        assert!(
            asked[1].to_ascii_lowercase().contains("range: bytes=10-19"),
            "{asked:?}"
        );
    }
    // Only the home network, and only a clip it has.
    assert_eq!(
        get(&h.core, &path, "8.8.8.8", None).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(&h.core, &path, "100.101.102.103", None).await.0,
        StatusCode::NOT_FOUND
    );
    // Through a tunnel, whatever private address the tunnel module names.
    for visitor in ["192.168.1.20", "10.8.0.2", "fd7a:115c:a1e0::5"] {
        assert_eq!(
            get(&h.core, &path, &format!("tunnel:{visitor}"), None).await.0,
            StatusCode::NOT_FOUND,
            "{visitor}"
        );
    }
    let other = path.replace(token, &"a".repeat(32));
    assert_eq!(
        get(&h.core, &other, "192.168.1.20", None).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(&h.core, &path.replace(".mp3", ""), "192.168.1.20", None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert!(lock(&h.core.speech).waits.is_empty(), "no wait is left");
    let _ = std::fs::remove_dir_all(&h.dir);
}

/// A clip that is not made: the players do not play, and say why.
#[tokio::test]
async fn a_clip_that_is_not_made_fails_every_player() {
    let h = home("192.0.2.10:8080").await;
    let (s, report, got) = saying(&h, &h.voice_gone, None);
    say(&h.core, s, report);
    until("three outcomes", || got.lock().unwrap().len() == 3).await;
    let (state, evidence) = outcome_of(&got, "op_clip");
    assert_eq!(
        (state.as_str(), evidence.as_str()),
        ("failed", "ElevenLabs refused the key (HTTP 401): Invalid API key")
    );
    let (state, evidence) = outcome_of(&got, "op_living");
    assert_eq!(state, "failed");
    assert_eq!(
        evidence,
        "no clip to play: ElevenLabs refused the key (HTTP 401): Invalid API key"
    );
    let cmds = h.commands.lock().unwrap().clone();
    assert!(
        cmds.iter().all(|c| c["command"] == "speak"),
        "nothing else was sent: {cmds:#?}"
    );
    let _ = std::fs::remove_dir_all(&h.dir);
}

/// A core that answers on this machine only cannot give speakers the clip.
#[tokio::test]
async fn a_core_on_this_machine_only_says_so() {
    let h = home("127.0.0.1:8080").await;
    let (s, report, got) = saying(&h, &h.voice_ok, Some(40.0));
    say(&h.core, s, report);
    until("three outcomes", || got.lock().unwrap().len() == 3).await;
    assert_eq!(outcome_of(&got, "op_clip").0, "confirmed");
    let (state, evidence) = outcome_of(&got, "op_kitchen");
    assert_eq!(state, "failed");
    assert!(evidence.contains("answers only on this machine"), "{evidence}");
    let cmds = h.commands.lock().unwrap().clone();
    assert!(
        !cmds
            .iter()
            .any(|c| c["command"] == "play_url" || c["command"] == "set_volume"),
        "{cmds:#?}"
    );
    let _ = std::fs::remove_dir_all(&h.dir);
}

/// A person tries a sentence from the voice's page: one operation, the
/// clip's part and the player's, ended with their outcomes.
#[tokio::test]
async fn a_person_has_a_sentence_said_through_the_api() {
    use crate::api::tests::{As, call, person, session};
    let h = home("192.0.2.10:8080").await;
    let amy = person(&h.core, "amy", crate::model::Rights::administrator()).await;
    let s = session(&h.core, &amy);
    let path = format!("/devices/{}/say", h.voice_ok);
    let body = json!({"part": "main", "text": "Dinner is ready.", "on": [{"device": h.kitchen, "part": "main"}], "volume": 30});
    let r = call(
        &h.core,
        As::Cookie(&s),
        Some("192.168.1.20"),
        "POST",
        &path,
        Some(body),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.json);
    assert_eq!(r.json["kind"], "say");
    let parts = r.json["parts"].as_array().unwrap();
    assert_eq!(parts.len(), 2);
    assert_eq!(
        (parts[0]["device"].as_str(), parts[0]["state"].as_str()),
        (Some(h.voice_ok.as_str()), Some("queued"))
    );
    let id = r.json["id"].as_str().unwrap().to_owned();
    until("the saying's end", || {
        lock(&h.core.ops).get(&id).is_some_and(Op::is_final)
    })
    .await;
    let op = lock(&h.core.ops).get(&id).unwrap().json();
    assert_eq!(op["state"], "confirmed", "{op}");
    assert_eq!(op["evidence"], "Said on 1 of 1 players.");
    assert!(
        op["parts"][1]["evidence"]
            .as_str()
            .unwrap()
            .ends_with("the volume is back at 25 %"),
        "{op}"
    );
    let cmds = h.commands.lock().unwrap().clone();
    let speak = cmds.iter().find(|c| c["command"] == "speak").unwrap();
    assert_eq!(speak["cause"]["id"], amy.as_str(), "the person's own command");
    // Only players that play addresses; a text of at most 1,000 characters.
    for (body, at) in [
        (
            json!({"part": "main", "text": "Hi", "on": [{"device": h.voice_gone, "part": "main"}]}),
            "/on/0/part",
        ),
        (
            json!({"part": "main", "text": "a".repeat(1001), "on": [{"device": h.kitchen, "part": "main"}]}),
            "/text",
        ),
        (
            json!({"part": "main", "text": "Hi", "voice_name": "Bob", "on": [{"device": h.kitchen, "part": "main"}]}),
            "/voice_name",
        ),
        (json!({"part": "main", "text": "Hi", "on": []}), "/on"),
    ] {
        let r = call(
            &h.core,
            As::Cookie(&s),
            Some("192.168.1.20"),
            "POST",
            &path,
            Some(body),
            &[],
        )
        .await;
        assert_eq!(
            (r.status, r.json["error"]["field"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some(at)),
            "{}",
            r.json
        );
    }
    let _ = std::fs::remove_dir_all(&h.dir);
}

/// A routine's `say` step, through the engine and the core: the clip made,
/// the speaker given the core's address with its volume and the volume
/// back, and the step's outcome in the trace.
#[tokio::test]
async fn a_say_step_is_carried_out_and_its_outcome_comes_back() {
    use crate::api::tests::{As, call, person, session};
    let h = home("192.0.2.10:8080").await;
    let amy = person(&h.core, "amy", crate::model::Rights::administrator()).await;
    let s = session(&h.core, &amy);
    let doc = json!({"format": 1, "type": "routine", "id": "say_hello", "name": "Say hello", "mode": {"kind": "restart"},
        "steps": [{"id": "say", "do": "say", "text": [{"text": "Hello there."}],
                   "voice": {"device": h.voice_ok, "part": "main"}, "on": [{"device": h.kitchen, "part": "main"}], "volume": 30}]});
    let r = call(
        &h.core,
        As::Cookie(&s),
        Some("192.168.1.20"),
        "POST",
        "/automation/routines",
        Some(doc),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let r = call(
        &h.core,
        As::Cookie(&s),
        Some("192.168.1.20"),
        "POST",
        "/automation/routines/say_hello/run",
        Some(json!({})),
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.json);
    let traces = || async {
        call(
            &h.core,
            As::Cookie(&s),
            Some("192.168.1.20"),
            "GET",
            "/automation/routines/say_hello/traces",
            None,
            &[],
        )
        .await
        .json
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let step = loop {
        let t = traces().await;
        let step = t[0]["steps"][0].clone();
        if step["result"].is_string() {
            break step;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the step never ended: {t}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(step["result"], "confirmed", "{step}");
    assert!(
        step["note"].as_str().unwrap().contains("saying “Hello there.”"),
        "{step}"
    );
    let parts = step["operation"]["parts"].as_array().unwrap();
    assert_eq!(parts.len(), 2, "{step}");
    assert!(
        parts[1]["evidence"]
            .as_str()
            .unwrap()
            .ends_with("the volume is back at 25 %"),
        "{step}"
    );
    let cmds = h.commands.lock().unwrap().clone();
    let to: Vec<String> = cmds
        .iter()
        .map(|c| {
            format!(
                "{} {}",
                c["device"].as_str().unwrap(),
                c["command"].as_str().unwrap()
            )
        })
        .collect();
    assert_eq!(
        to,
        [
            "voice_ok speak",
            "kitchen set_volume",
            "kitchen play_url",
            "kitchen set_volume"
        ],
        "{cmds:#?}"
    );
    assert_eq!(cmds[0]["cause"]["by"], "routine");
    let _ = std::fs::remove_dir_all(&h.dir);
}

/// The home of [`home`] with chat on: Amy runs it, Bob lives here and may
/// control the kitchen's speaker alone; both are in Family. Answers a way
/// to ask as one of them, and Family's id.
async fn with_chat(h: &Home) -> String {
    use crate::api::tests::person;
    let core = &h.core;
    // The home as a place, which its groups of people name.
    core.db
        .call(|dbs| {
            dbs.home
                .execute(
                    "INSERT INTO place (id, name, type, parent, ord) VALUES ('p_home', 'p_home', 'home', NULL, 0)",
                    [],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap();
    {
        let mut m = lock(&core.model);
        m.meta.name = "Our home".into();
        m.meta.setup_done = true;
        m.places.insert(
            "p_home".into(),
            crate::model::Place {
                id: "p_home".into(),
                name: "p_home".into(),
                kind: "home".into(),
                parent: None,
                order: 0,
                icon: None,
                home: "p_home".into(),
            },
        );
    }
    crate::groups::settle(core).await.unwrap();
    person(core, "amy", crate::model::Rights::administrator()).await;
    let kitchen_only = crate::model::Rights {
        home: crate::model::Right::None,
        devices: [(h.kitchen.clone(), crate::model::Right::Control)].into(),
        ..Default::default()
    };
    person(core, "bob", kitchen_only).await;
    let flat = asked(
        h,
        "u_amy",
        "POST",
        "/people/groups",
        json!({ "name": "Flatmates", "rights": { "home": "none" }, "role": "resident" }),
    )
    .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    asked(
        h,
        "u_amy",
        "PATCH",
        "/people/u_amy",
        json!({ "groups": ["g_hosts"] }),
    )
    .await;
    asked(h, "u_amy", "PATCH", "/people/u_bob", json!({ "groups": [flat] })).await;
    asked(h, "u_amy", "PUT", "/chat", json!({ "on": true })).await;
    let list = asked(h, "u_amy", "GET", "/chat/conversations", Json::Null).await;
    list[0]["id"].as_str().unwrap().to_owned()
}

/// Asks the API as a person; the answer, which must be a success.
async fn asked(h: &Home, who: &str, method: &str, path: &str, body: Json) -> Json {
    use crate::api::tests::{As, call, session};
    let s = session(&h.core, who);
    let body = (!body.is_null()).then_some(body);
    let r = call(
        &h.core,
        As::Cookie(&s),
        Some("192.168.1.20"),
        method,
        path,
        body,
        &[],
    )
    .await;
    assert!(r.status.is_success(), "{method} {path}: {} {}", r.status, r.json);
    r.json
}

/// Writes "@Home <words>" in Family as `who`.
async fn say_to_home(h: &Home, who: &str, fam: &str, words: &str) {
    let key: String = homesm_base::ids::random(32)
        .chars()
        .map(|c| if c.is_ascii_hexdigit() { c } else { 'a' })
        .collect();
    asked(
        h,
        who,
        "POST",
        &format!("/chat/conversations/{fam}/messages"),
        json!({ "client_id": key, "parts": [{ "kind": "home" }, { "kind": "text", "text": format!(" {words}") }] }),
    )
    .await;
}

/// The newest trace of a rule once it ended.
async fn ended(h: &Home, id: &str) -> homesm_rules::Trace {
    for _ in 0..250 {
        let t = lock(&h.core.auto).engine(&h.home).and_then(|e| {
            e.traces(homesm_rules::DocKind::Rule, id)
                .into_iter()
                .next()
                .filter(|t| t.ended.is_some())
        });
        if let Some(t) = t {
            return t;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the rule {id} did not end");
}

/// A person's words passed on into a `say`, where the conversation allows
/// it: the voice is given them, and the activity log keeps the placeholder
/// in their place (docs/contracts/rules.md, "Saved nowhere").
#[tokio::test]
async fn words_said_on_a_speaker_reach_the_voice_and_no_activity_entry() {
    const SECRET: &str = "xylophone";
    let h = home("192.0.2.10:8080").await;
    let fam = with_chat(&h).await;
    asked(
        &h,
        "u_amy",
        "PATCH",
        &format!("/chat/conversations/{fam}"),
        json!({ "pass_on": true }),
    )
    .await;
    asked(
        &h,
        "u_amy",
        "POST",
        "/automation/rules",
        json!({ "format": 1, "type": "rule", "id": "repeat", "name": "Repeat", "enabled": true,
            "when": [{ "id": "said", "kind": "message", "in": "home" }],
            "then": [{ "id": "say", "do": "say", "text": [{ "expr": { "trigger": "text" } }],
                       "voice": { "device": h.voice_ok, "part": "main" }, "on": [{ "device": h.kitchen, "part": "main" }] }] }),
    )
    .await;
    let words = format!("remind {SECRET}");
    say_to_home(&h, "u_amy", &fam, &words).await;
    let t = ended(&h, "repeat").await;
    assert_eq!(t.result, "finished", "{t:#?}");
    let cmds = h.commands.lock().unwrap().clone();
    let speak = cmds.iter().find(|c| c["command"] == "speak").unwrap();
    assert_eq!(speak["args"]["text"], json!(words), "the voice gets the words");
    h.core.flush(true).await;
    let a = asked(&h, "u_amy", "GET", "/history/activity?limit=500", Json::Null).await;
    let log = a.to_string();
    assert!(!log.contains(SECRET), "{log}");
    let entry = a["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["data"]["command"] == json!("speak"))
        .unwrap_or_else(|| panic!("no entry of the voice's command: {log}"))
        .clone();
    assert_eq!(
        entry["data"]["args"]["text"],
        json!(homesm_rules::words_placeholder(words.chars().count())),
        "{entry}"
    );
    let _ = std::fs::remove_dir_all(&h.dir);
}

/// A `say` in a run with a person behind it plays only on the speakers
/// that person may control, as every command of such a run is judged
/// (docs/contracts/rules.md, "The person behind a run").
#[tokio::test]
async fn a_say_with_a_person_behind_its_run_plays_only_where_they_may_control() {
    let h = home("192.0.2.10:8080").await;
    let fam = with_chat(&h).await;
    asked(
        &h,
        "u_amy",
        "POST",
        "/automation/rules",
        json!({ "format": 1, "type": "rule", "id": "dinner", "name": "Dinner", "enabled": true,
            "when": [{ "id": "said", "kind": "message", "in": "home", "words": { "contains": ["dinner"] } }],
            "then": [{ "id": "say", "do": "say", "text": [{ "text": "Dinner is ready." }],
                       "voice": { "device": h.voice_ok, "part": "main" },
                       "on": [{ "device": h.kitchen, "part": "main" }, { "device": h.living, "part": "main" }] }] }),
    )
    .await;
    say_to_home(&h, "u_bob", &fam, "dinner").await;
    let t = ended(&h, "dinner").await;
    let step = serde_json::to_string(&t.steps[0]).unwrap();
    assert!(step.contains("not_allowed: bob may not control"), "{t:#?}");
    let cmds = h.commands.lock().unwrap().clone();
    let to: Vec<String> = cmds
        .iter()
        .map(|c| {
            format!(
                "{} {}",
                c["device"].as_str().unwrap(),
                c["command"].as_str().unwrap()
            )
        })
        .collect();
    assert!(to.contains(&"kitchen play_url".to_owned()), "{to:?}");
    assert!(
        !to.iter().any(|c| c.starts_with("living")),
        "nothing was sent to the speaker Bob may not control: {to:?}"
    );
    // The clip goes to the kitchen as Bob, judged on the one command path
    // as a command of his own is.
    let played: Vec<(Option<String>, Option<String>)> = lock(&h.core.ops)
        .iter()
        .filter(|o| o.command.as_deref() == Some("play_url"))
        .map(|o| (o.device.clone(), o.person.clone()))
        .collect();
    assert_eq!(
        played,
        [(Some(h.kitchen.clone()), Some("u_bob".to_owned()))],
        "{played:?}"
    );
    let _ = std::fs::remove_dir_all(&h.dir);
}
