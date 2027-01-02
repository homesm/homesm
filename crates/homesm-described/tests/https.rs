//! End to end over HTTPS with a key in a header: a plug of the tests' own
//! (`src/testdevice.rs`), described by the contract's example, added
//! through the set-up flow with its certificate remembered, then showing
//! another certificate: offline with that problem, nothing sent with the
//! key, and Reconnect taking the new one with the device's id kept.

// Test code may unwrap and panic (clippy.toml); clippy does not see the
// helpers of an integration test as tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
#[path = "../src/testdevice.rs"]
mod testdevice;

use std::time::Duration;

use serde_json::{Value, json};
use testdevice::{Device, Identity};

const S: Duration = Duration::from_secs(5);
const KEY: &str = "k3y-of-the-plug";
const EXAMPLE: &str =
    include_str!("../../../contracts/examples/device-descriptions/example-https-plug.device.yaml");

fn stored(dir: &std::path::Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(dir.join("data/devices.json")).unwrap()).unwrap()
}

#[tokio::test(flavor = "current_thread")]
async fn a_plug_over_https_with_a_key_its_certificate_changed_and_accepted_again() {
    let own = Identity::own(&["plug.local"]);
    let device = Device::start("127.0.0.1:0", &own, KEY).await;
    let dir = common::temp_dir("https");
    common::describe(
        &dir,
        "example.https_plug.device.yaml",
        &common::without_match(EXAMPLE).replace(":8443", &format!(":{}", device.addr.port())),
    );
    let (module, mut core) = common::start(&dir).await;
    core.open().await;

    // The form says where the key goes, in the module's words.
    let first = core.ok("setup.start", json!({"flow": "add"})).await;
    let flow = first["flow_id"].as_str().unwrap().to_owned();
    let form = core.step(&flow, json!({"choice": "example.https_plug"})).await;
    assert_eq!(form["kind"], "form", "{form}");
    let key_field = &form["form"]["properties"]["api_key"];
    assert_eq!(key_field["format"], "password");
    assert_eq!(
        key_field["description"],
        "Sent only to the address you enter, over HTTPS, in the header X-Api-Key. Leave it empty if none is needed."
    );
    assert!(form["text"].as_str().unwrap().contains("certificate"), "{form}");

    // Added: the certificate it showed is remembered for it.
    let done = core
        .step(&flow, json!({"host": "127.0.0.1", "api_key": KEY}))
        .await;
    assert_eq!(done["kind"], "done", "{done}");
    assert!(
        done["text"]
            .as_str()
            .unwrap()
            .contains("Its certificate is remembered"),
        "{done}"
    );
    let added = core.added(S).await;
    let id = added["device"].as_str().unwrap().to_owned();
    assert_eq!(stored(&dir)["devices"][0]["tls_sha256"], own.sha256());
    assert_eq!(core.reading(&id, "on", S).await["data"], json!(false));

    // A command goes with the key, over the remembered certificate.
    core.command("op_1", &id, "main", "onoff", "turn_on", json!({}))
        .await
        .unwrap();
    assert_eq!(core.outcome("op_1", S).await["state"], "confirmed");
    let seen = device.seen();
    assert!(seen.iter().all(|s| s.headers["x-api-key"] == KEY));
    let asked = seen.len();

    // Another certificate: offline with that problem, and nothing is sent.
    let other = Identity::own(&["plug.local"]);
    device.show(&other);
    core.command("op_2", &id, "main", "onoff", "turn_off", json!({}))
        .await
        .unwrap();
    // Offline first, then held back for the person, then the command's
    // outcome.
    core.wait_for("offline", S, |n| {
        n["method"] == "inventory.changed"
            && n["params"]["updated"][0]["device"] == json!(id)
            && n["params"]["updated"][0]["availability"] == "offline"
    })
    .await;
    core.wait_for("reconnect needed", S, |n| {
        n["method"] == "inventory.changed"
            && n["params"]["updated"][0]["device"] == json!(id)
            && n["params"]["updated"][0]["reconnect"] == "needed"
    })
    .await;
    let outcome = core.outcome("op_2", S).await;
    assert_eq!(outcome["state"], "failed", "{outcome}");
    assert!(
        outcome["error"].as_str().unwrap().contains("another certificate"),
        "{outcome}"
    );
    let mut health = Value::Null;
    for _ in 0..50 {
        health = core.ok("health", json!({})).await;
        if health["detail"]
            .as_str()
            .is_some_and(|d| d.contains("another certificate"))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        health["detail"]
            .as_str()
            .unwrap()
            .contains("The Example HTTPS plug at 127.0.0.1:"),
        "{health}"
    );
    assert!(
        health["detail"]
            .as_str()
            .unwrap()
            .contains(": it shows another certificate"),
        "{health}"
    );
    assert_eq!(device.seen().len(), asked, "nothing reached it with the key");

    // Reconnect: what happened, said before anything is sent; Stop changes nothing.
    let start = core
        .ok("setup.start", json!({"flow": "reconnect", "device": id}))
        .await;
    let step = &start["step"];
    assert_eq!(step["kind"], "choice", "{start}");
    assert!(
        step["text"]
            .as_str()
            .unwrap()
            .contains("after a reset or a firmware update"),
        "{step}"
    );
    let rflow = start["flow_id"].as_str().unwrap().to_owned();
    let stopped = core.step(&rflow, json!({"choice": "stop"})).await;
    assert_eq!(stopped["kind"], "done");
    assert!(stopped.get("device").is_none_or(Value::is_null), "{stopped}");
    assert_eq!(device.seen().len(), asked);
    assert_eq!(stored(&dir)["devices"][0]["tls_sha256"], own.sha256());

    // Accepting pins anew; the device keeps its id.
    let start = core
        .ok("setup.start", json!({"flow": "reconnect", "device": id}))
        .await;
    let rflow = start["flow_id"].as_str().unwrap().to_owned();
    assert_eq!(
        device.seen().len(),
        asked,
        "nothing sent before the person accepts"
    );
    // The step says at once that the module is at it; the outcome follows.
    let accepting = core.step(&rflow, json!({"choice": "accept"})).await;
    assert_eq!(accepting["kind"], "progress", "{accepting}");
    let updated = core
        .wait_for("accepted", Duration::from_secs(10), |n| {
            n["method"] == "setup.updated" && n["params"]["flow_id"] == json!(rflow)
        })
        .await;
    let back = &updated["params"]["step"];
    assert_eq!(back["kind"], "done", "{back}");
    assert_eq!(back["device"], json!(id));
    assert_eq!(stored(&dir)["devices"][0]["id"], json!(id));
    assert_eq!(stored(&dir)["devices"][0]["tls_sha256"], other.sha256());
    let online = core
        .wait_for("online", S, |n| {
            n["method"] == "inventory.changed"
                && n["params"]["updated"][0]["device"] == json!(id)
                && n["params"]["updated"][0]["availability"] == "online"
        })
        .await;
    assert!(
        online["params"]["updated"][0].get("reconnect").is_none(),
        "no longer held back: {online}"
    );
    assert!(device.seen().len() > asked);

    // A device that answers is not reconnected here: the app shows its checklist.
    let e = core
        .call("setup.start", json!({"flow": "reconnect", "device": id}))
        .await
        .unwrap_err();
    assert_eq!(e["code"], 1002, "{e}");
    let e = core
        .call("setup.start", json!({"flow": "reconnect", "device": "dev_nope"}))
        .await
        .unwrap_err();
    assert_eq!(e["code"], 1001, "{e}");

    core.shutdown(module).await;
    let _ = std::fs::remove_dir_all(dir);
}

/// A plug that stops answering: Reconnect says where it was asked and
/// offers another address, once more, or to stop. Once more fails while it
/// is gone; another address where nothing answers is not taken; the
/// address where it answers with its remembered certificate is, and it
/// keeps its id. At a new address with another certificate, the
/// certificate's step follows, and accepting takes both.
#[tokio::test(flavor = "current_thread")]
async fn a_plug_that_does_not_answer_is_brought_back_at_another_address() {
    let own = Identity::own(&["plug.local"]);
    let device = Device::start("127.0.0.1:0", &own, KEY).await;
    let port = device.addr.port();
    let dir = common::temp_dir("https-moved");
    common::describe(
        &dir,
        "example.https_plug.device.yaml",
        &common::without_match(EXAMPLE)
            .replace(":8443", &format!(":{port}"))
            .replace("every: PT10S", "every: PT1S"),
    );
    let (module, mut core) = common::start(&dir).await;
    core.open().await;
    let (_, done) = core
        .add("example.https_plug", json!({"host": "127.0.0.1", "api_key": KEY}))
        .await;
    assert_eq!(done["kind"], "done", "{done}");
    let added = core.added(S).await;
    // Known by its address over HTTPS as over HTTP.
    assert_eq!(
        added["identifiers"][0],
        json!({"scheme": "ip", "value": "127.0.0.1"}),
        "{added}"
    );
    let id = added["device"].as_str().unwrap().to_owned();
    core.wait_for("online", S, |n| {
        n["method"] == "inventory.changed"
            && n["params"]["updated"][0]["device"] == json!(id)
            && n["params"]["updated"][0]["availability"] == "online"
    })
    .await;

    // Its remembered certificate shown without its key: the secure
    // connection failed, named in the module's health without the
    // library's words, and the device is not held back.
    let thief = Identity::own(&["plug.local"]);
    let asked = device.seen().len();
    device.show_stolen(&own, &thief);
    let mut health = Value::Null;
    for _ in 0..200 {
        health = core.ok("health", json!({})).await;
        if health["detail"]
            .as_str()
            .is_some_and(|d| d.contains("secure connection"))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let detail = health["detail"].as_str().unwrap_or_default().to_owned();
    assert!(
        detail.contains(&format!(
            "The Example HTTPS plug at 127.0.0.1:{port}: its secure connection failed"
        )),
        "{health}"
    );
    assert!(!detail.contains("TLS"), "{health}");
    assert_eq!(device.seen().len(), asked, "nothing was sent");
    device.show(&own);

    // Gone: offline, and not held back (Reconnect applies as listed).
    device.answer(testdevice::Mode::Gone);
    let offline = core
        .wait_for("offline", Duration::from_secs(20), |n| {
            n["method"] == "inventory.changed"
                && n["params"]["updated"][0]["device"] == json!(id)
                && n["params"]["updated"][0]["availability"] == "offline"
        })
        .await;
    assert!(
        offline["params"]["updated"][0].get("reconnect").is_none(),
        "{offline}"
    );
    // It went offline already when its secure connection failed: once it is
    // gone, the health no longer names that, and Reconnect says it does not
    // answer.
    for _ in 0..200 {
        let health = core.ok("health", json!({})).await;
        if !health["detail"]
            .as_str()
            .is_some_and(|d| d.contains("secure connection"))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let start = core
        .ok("setup.start", json!({"flow": "reconnect", "device": id}))
        .await;
    let step = &start["step"];
    assert_eq!(step["kind"], "choice", "{start}");
    assert!(
        step["text"]
            .as_str()
            .unwrap()
            .contains(&format!("at 127.0.0.1:{port} does not answer")),
        "{step}"
    );
    let ids: Vec<&str> = step["choices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["address", "again", "stop"]);
    let titles: Vec<&str> = step["choices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["Enter another address", "Try again", "Stop"]);
    let rflow = start["flow_id"].as_str().unwrap().to_owned();

    // Once more, while it is gone: it did not answer, and back to the choice.
    let again = core.settled(&rflow, json!({"choice": "again"})).await;
    assert_eq!(again["kind"], "error", "{again}");
    let back = core.step(&rflow, json!({})).await;
    assert_eq!(back["kind"], "choice", "{back}");

    // Another address where nothing answers: not taken.
    let form = core.step(&rflow, json!({"choice": "address"})).await;
    assert_eq!(form["kind"], "form", "{form}");
    assert_eq!(form["form"]["properties"]["host"]["default"], "127.0.0.1");
    let nothing = core.settled(&rflow, json!({"host": "127.0.0.3"})).await;
    assert_eq!(nothing["kind"], "error", "{nothing}");
    assert_eq!(stored(&dir)["devices"][0]["settings"]["host"], "127.0.0.1");
    let form = core.step(&rflow, json!({})).await;
    assert_eq!(form["kind"], "form", "{form}");

    // The plug at another address, with its remembered certificate: taken,
    // and the device keeps its id.
    let moved = Device::start(&format!("127.0.0.2:{port}"), &own, KEY).await;
    let done = core.settled(&rflow, json!({"host": "127.0.0.2"})).await;
    assert_eq!(done["kind"], "done", "{done}");
    assert_eq!(done["device"], json!(id));
    assert!(
        done["text"]
            .as_str()
            .unwrap()
            .contains(&format!("127.0.0.2:{port}")),
        "{done}"
    );
    assert_eq!(stored(&dir)["devices"][0]["id"], json!(id));
    assert_eq!(stored(&dir)["devices"][0]["settings"]["host"], "127.0.0.2");
    assert_eq!(stored(&dir)["devices"][0]["tls_sha256"], own.sha256());
    core.wait_for("online at the new address", S, |n| {
        n["method"] == "inventory.changed"
            && n["params"]["updated"][0]["device"] == json!(id)
            && n["params"]["updated"][0]["availability"] == "online"
    })
    .await;
    assert!(!moved.seen().is_empty());

    // Gone again; at a third address another certificate answers: the
    // certificate's step, nothing sent with the key, and accepting takes
    // the certificate and the address together.
    moved.answer(testdevice::Mode::Gone);
    core.wait_for("offline again", Duration::from_secs(20), |n| {
        n["method"] == "inventory.changed"
            && n["params"]["updated"][0]["device"] == json!(id)
            && n["params"]["updated"][0]["availability"] == "offline"
    })
    .await;
    let other = Identity::own(&["plug.local"]);
    let third = Device::start(&format!("127.0.0.4:{port}"), &other, KEY).await;
    let start = core
        .ok("setup.start", json!({"flow": "reconnect", "device": id}))
        .await;
    let rflow = start["flow_id"].as_str().unwrap().to_owned();
    core.step(&rflow, json!({"choice": "address"})).await;
    let certificate = core.settled(&rflow, json!({"host": "127.0.0.4"})).await;
    assert_eq!(certificate["kind"], "choice", "{certificate}");
    assert_eq!(
        certificate["title"], "Another certificate at the new address",
        "{certificate}"
    );
    assert!(
        certificate["text"]
            .as_str()
            .unwrap()
            .contains(&format!("At 127.0.0.4:{port} something answers")),
        "{certificate}"
    );
    assert!(third.seen().is_empty(), "nothing sent with the key");
    let accepting = core.step(&rflow, json!({"choice": "accept"})).await;
    assert_eq!(accepting["kind"], "progress", "{accepting}");
    let updated = core
        .wait_for("accepted", Duration::from_secs(10), |n| {
            n["method"] == "setup.updated" && n["params"]["flow_id"] == json!(rflow)
        })
        .await;
    assert_eq!(updated["params"]["step"]["kind"], "done", "{updated}");
    assert_eq!(stored(&dir)["devices"][0]["settings"]["host"], "127.0.0.4");
    assert_eq!(stored(&dir)["devices"][0]["tls_sha256"], other.sha256());

    core.shutdown(module).await;
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "current_thread")]
async fn trying_a_description_over_https_learns_the_certificate_and_keeps_nothing() {
    let own = Identity::own(&["plug.local"]);
    let device = Device::start("127.0.0.1:0", &own, KEY).await;
    let dir = common::temp_dir("https-try");
    let (module, mut core) = common::start(&dir).await;
    core.open().await;
    let (flow, _) = core.describe("new").await;
    let text = common::without_match(EXAMPLE).replace(":8443", &format!(":{}", device.addr.port()));
    let report = core
        .try_document(&flow, &text, json!({"host": "127.0.0.1", "api_key": KEY}))
        .await;
    let said = report["text"].as_str().unwrap();
    assert!(
        said.contains("accepted for this try and is not stored"),
        "{report}"
    );
    assert!(!said.contains(KEY), "the key is not shown");
    assert!(common::has_row(&report, "on (main, onoff)"), "{report}");
    assert!(!dir.join("data/devices.json").exists() || stored(&dir)["devices"] == json!([]));
    core.shutdown(module).await;
    let _ = std::fs::remove_dir_all(dir);
}
