//! The conversation that sets the module's clock, over the protocol: what
//! differs is told with the time that was set, before the answer. Its own
//! test binary, because a process has one clock.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_base::time::parse_rfc3339;
use homesm_modkit::Args;
use homesm_protocol::transport::{connect, endpoint_for, ws_client};
use homesm_protocol::{Incoming, rpc};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

const HOME: &str = r#"
format: 1
place: {latitude: 51.51, longitude: -0.13}
house: {made: "2026-12-30T04:00:00+00:00", homes: {family: {}}}
devices:
  - {id: meter, type: grid_meter, label: Meter}
  - {id: washer, type: washer, label: Washer}
  - {id: watch, type: tracker, label: Watch, who: mia}
  - {id: lamp, type: white_lamp, label: Lamp, values: {onoff.on: {times: [{at: "10:00", to: true}, {at: "12:00", to: false}]}}}
"#;

/// The readings told since `from`, as `(device, value, data, at)`.
fn told(seen: &[(String, Value)], from: usize) -> Vec<(String, String, Value, i64)> {
    seen[from..]
        .iter()
        .filter(|(m, _)| m == "values.changed")
        .flat_map(|(_, p)| p["readings"].as_array().unwrap().clone())
        .map(|r| {
            (
                r["device"].as_str().unwrap().to_owned(),
                r["value"].as_str().unwrap().to_owned(),
                r["data"].clone(),
                r["at"].as_i64().unwrap(),
            )
        })
        .collect()
}

#[tokio::test(flavor = "current_thread")]
async fn the_clock_is_set_and_given_back_by_a_conversation() {
    let dir = std::env::temp_dir().join(format!("homesm-sim-clock-{}", homesm_base::ids::random(8)));
    std::fs::create_dir_all(dir.join("data")).unwrap();
    std::fs::write(dir.join("data/home.yaml"), HOME).unwrap();
    let endpoint = endpoint_for(&dir.join("run"), "sim");
    let module = tokio::spawn(homesm_sim::run(Args {
        endpoint: endpoint.clone(),
        data_dir: dir.join("data"),
        memory_mib: None,
        core_uid: None,
        rest: Vec::new(),
    }));
    let mut stream = None;
    for _ in 0..100 {
        if let Ok(s) = connect(&endpoint).await {
            stream = Some(s);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let ws = tokio::sync::Mutex::new((ws_client(stream.unwrap()).await.unwrap(), 0));
    let mut seen: Vec<(String, Value)> = Vec::new();
    let call = async |method: &str, params: Value, seen: &mut Vec<(String, Value)>| -> Value {
        let mut held = ws.lock().await;
        let (ws, next) = &mut *held;
        *next += 1;
        let id = *next;
        ws.send(Message::text(rpc::request(id, method, &params)))
            .await
            .unwrap();
        loop {
            let msg = tokio::time::timeout(Duration::from_secs(10), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            match Incoming::parse(msg.into_text().unwrap().as_str()).unwrap() {
                Incoming::Response { id: got, result } if got == id => return result,
                Incoming::Error { id: Some(got), error } if got == id => panic!("{method}: {error}"),
                Incoming::Notification { method, params } => seen.push((method, params)),
                _ => {}
            }
        }
    };
    call(
        "hello",
        json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        &mut seen,
    )
    .await;
    let snap = call("values.snapshot", json!({}), &mut seen).await;
    call("subscribe", json!({"from": snap["cursor"]}), &mut seen).await;
    let ms = |t: &str| parse_rfc3339(t).unwrap();
    let set = async |at: Value, seen: &mut Vec<(String, Value)>| -> Value {
        let step = call("setup.start", json!({"flow": "clock"}), seen).await;
        assert_eq!(step["step"]["kind"], "form", "{step}");
        call(
            "setup.step",
            json!({"flow_id": step["flow_id"], "input": {"at": at}}),
            seen,
        )
        .await
    };

    // Before the lamp's hours first: only what differs is told, and while the
    // test runs between 10:00 and 12:00 the lamp is on already.
    set(json!(ms("2026-12-30T09:30:00+00:00")), &mut seen).await;

    // Every reading of it is there when the answer comes, with its time.
    let at = ms("2026-12-30T10:30:00+00:00");
    let from = seen.len();
    let step = set(json!(at), &mut seen).await;
    assert_eq!(step["step"]["kind"], "done", "{step}");
    let got = told(&seen, from);
    let lamp = got.iter().rfind(|r| r.0 == "lamp" && r.1 == "on").unwrap();
    assert_eq!(lamp.2, true);
    assert!((at..at + 2_000).contains(&lamp.3), "{lamp:?}");
    assert!(got.iter().any(|r| r.0 == "meter" && r.1 == "power"));

    // Not back, and not to what is no time.
    let step = set(json!(at - 60_000), &mut seen).await;
    assert_eq!(step["step"]["kind"], "error", "{step}");
    let step = set(json!("noon"), &mut seen).await;
    assert_eq!(step["step"]["kind"], "form", "{step}");

    // On from the time given: the washing machine ends by itself.
    let house = homesm_house::House::new(homesm_house::Params::of(
        homesm_house::Kind::Family,
        ms("2026-12-30T04:00:00+00:00"),
    ));
    let run = house
        .runs(at, ms("2027-01-08T00:00:00+00:00"))
        .into_iter()
        .find(|r| r.what == homesm_house::What::Washer)
        .unwrap();
    let from = seen.len();
    set(json!(run.end - 1_500), &mut seen).await;
    let state = told(&seen, from)
        .into_iter()
        .rfind(|r| r.0 == "washer" && r.1 == "state");
    assert_eq!(state.unwrap().2, "running");
    let ended = |seen: &[(String, Value)]| {
        seen.iter()
            .filter(|(m, _)| m == "events")
            .flat_map(|(_, p)| p["events"].as_array().unwrap().clone())
            .find(|e| e["device"] == "washer" && e["event"] == "finished")
    };
    for _ in 0..600 {
        if ended(&seen).is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        call("health", json!({}), &mut seen).await;
    }
    let e = ended(&seen).expect("the washing machine says that it is done");
    assert!(e["at"].as_i64().unwrap() >= run.end, "{e}");

    // Where someone is comes before the answer too, also right after the
    // last place, however often places go out otherwise.
    use homesm_house::Who;
    let quarters = (0..700).map(|q| run.end + q * 900_000);
    let away = quarters
        .skip(8)
        .find(|t| house.out_at(Who::Mia, *t).is_some() && house.out_at(Who::Mia, *t - 1_800_000).is_none())
        .unwrap();
    set(json!(away - 1_800_000), &mut seen).await;
    let from = seen.len();
    set(json!(away + 900_000), &mut seen).await;
    let place = told(&seen, from)
        .into_iter()
        .rfind(|r| r.0 == "watch" && r.1 == "latitude");
    assert!(place.is_some(), "{:?}", told(&seen, from));

    // Given back: the real time again.
    let from = seen.len();
    let step = set(Value::Null, &mut seen).await;
    assert_eq!(step["step"]["kind"], "done", "{step}");
    let real = homesm_base::time::now_ms();
    let last = told(&seen, from).into_iter().rfind(|r| r.0 == "meter");
    assert!((last.unwrap().3 - real).abs() < 20_000);
    call("shutdown", json!({}), &mut seen).await;
    tokio::time::timeout(Duration::from_secs(10), module)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
