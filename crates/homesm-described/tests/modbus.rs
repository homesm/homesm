//! End to end over Modbus TCP: a fake server that answers as an Eastron
//! SDM120 behind a gateway (the built-in description) and as a relay with a
//! dimmer and a colour temperature (a description put in the data folder),
//! added through the set-up flow, read, commanded, cut off and back.

// Test code may unwrap and panic (clippy.toml); clippy does not see the
// helpers of an integration test as tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpSocket, TcpStream};
use tokio::task::{JoinHandle, JoinSet};

const S: Duration = Duration::from_secs(5);

const RELAY: &str = r#"
format: 1
id: test.relay_dimmer_modbus
maker: Test
model: Relay dimmer
protocol: modbus
kind: light
settings:
  host: {type: string, format: hostname, title: Address}
  unit: {type: integer, title: Modbus address, minimum: 1, maximum: 247, default: 3}
connection:
  modbus: {host: "{host}", unit: "{unit}", word_order: little}
parts:
  - id: main
    capabilities:
      - capability: onoff
        values:
          "on": {modbus: {table: coil, address: 0, type: bool, every: PT1S}}
        commands:
          turn_on: {modbus: {table: coil, address: 0, type: bool, value: true}}
          turn_off: {modbus: {table: coil, address: 0, type: bool, value: false}}
      - capability: level
        values:
          level: {modbus: {table: holding_register, address: 10, type: u16, every: PT1S, scale: 0.1}}
        commands:
          set_level: {modbus: {table: holding_register, address: 10, type: u16, value: {"$arg": level, scale: 10, round: true}}}
      - capability: color_temperature
        limits:
          kelvin: {min: 2200, max: 6500}
        values:
          kelvin: {modbus: {table: holding_register, address: 20, type: u32, every: PT1S}}
        commands:
          set_color_temperature: {modbus: {table: holding_register, address: 20, type: u32, value: {"$arg": kelvin, round: true}}}
"#;

#[derive(Default)]
struct Registers {
    input: HashMap<u16, u16>,
    holding: HashMap<u16, u16>,
    coils: HashMap<u16, bool>,
    writes: Vec<u8>,
}

fn f32_words(v: f32) -> [u16; 2] {
    let b = v.to_bits();
    [(b >> 16) as u16, b as u16]
}

/// Answers one request PDU, as a strict device does: reading a register it
/// does not have is an exception.
fn answer(regs: &mut Registers, unit: u8, pdu: &[u8]) -> Vec<u8> {
    let fc = pdu[0];
    let a = u16::from_be_bytes([pdu[1], pdu[2]]);
    let n = u16::from_be_bytes([pdu[3], pdu[4]]);
    let exception = |code: u8| vec![fc | 0x80, code];
    match (unit, fc) {
        (1, 4) => {
            let mut out = vec![4, (n * 2) as u8];
            for r in a..a + n {
                let Some(v) = regs.input.get(&r) else {
                    return exception(2);
                };
                out.extend_from_slice(&v.to_be_bytes());
            }
            out
        }
        (3, 1) => {
            let mut bytes = vec![0u8; (n as usize).div_ceil(8)];
            for i in 0..n {
                if *regs.coils.get(&(a + i)).unwrap_or(&false) {
                    bytes[i as usize / 8] |= 1 << (i % 8);
                }
            }
            let mut out = vec![1, bytes.len() as u8];
            out.extend(bytes);
            out
        }
        (3, 3) => {
            let mut out = vec![3, (n * 2) as u8];
            for r in a..a + n {
                out.extend_from_slice(&regs.holding.get(&r).copied().unwrap_or(0).to_be_bytes());
            }
            out
        }
        (3, 5) => {
            regs.writes.push(5);
            regs.coils.insert(a, n == 0xFF00);
            pdu.to_vec()
        }
        (3, 6) => {
            regs.writes.push(6);
            regs.holding.insert(a, n);
            pdu.to_vec()
        }
        (3, 16) => {
            regs.writes.push(16);
            for i in 0..n {
                let at = 6 + 2 * i as usize;
                regs.holding
                    .insert(a + i, u16::from_be_bytes([pdu[at], pdu[at + 1]]));
            }
            pdu[..5].to_vec()
        }
        // No device at this address behind the gateway.
        (u, _) if u != 1 && u != 3 => exception(11),
        _ => exception(1),
    }
}

async fn serve_one(mut s: TcpStream, regs: Arc<Mutex<Registers>>) {
    loop {
        let mut head = [0u8; 7];
        if s.read_exact(&mut head).await.is_err() {
            return;
        }
        let len = u16::from_be_bytes([head[4], head[5]]) as usize;
        let mut pdu = vec![0u8; len - 1];
        if s.read_exact(&mut pdu).await.is_err() {
            return;
        }
        let reply = answer(&mut regs.lock().unwrap(), head[6], &pdu);
        let mut frame = head[..4].to_vec();
        frame.extend_from_slice(&((reply.len() + 1) as u16).to_be_bytes());
        frame.push(head[6]);
        frame.extend(reply);
        if s.write_all(&frame).await.is_err() {
            return;
        }
    }
}

/// Listens on `addr` (port 0 for any); stopping the task closes every
/// connection.
fn listen(addr: SocketAddr, regs: Arc<Mutex<Registers>>) -> (SocketAddr, JoinHandle<()>) {
    let socket = TcpSocket::new_v4().unwrap();
    socket.set_reuseaddr(true).unwrap();
    socket.bind(addr).unwrap();
    let listener = socket.listen(16).unwrap();
    let local = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let mut conns = JoinSet::new();
        while let Ok((s, _)) = listener.accept().await {
            conns.spawn(serve_one(s, regs.clone()));
            while conns.try_join_next().is_some() {}
        }
    });
    (local, task)
}

#[tokio::test(flavor = "current_thread")]
async fn an_energy_meter_and_a_relay_over_modbus_tcp() {
    let mut regs = Registers::default();
    for (address, value) in [
        (0x0000, 230.1f32),
        (0x0006, 1.5),
        (0x000C, 345.0),
        (0x0048, 12.345),
    ] {
        let [hi, lo] = f32_words(value);
        regs.input.insert(address, hi);
        regs.input.insert(address + 1, lo);
    }
    regs.holding.insert(10, 250);
    // 4000 K as a u32 with the low word first.
    regs.holding.insert(20, 4000);
    regs.holding.insert(21, 0);
    let regs = Arc::new(Mutex::new(regs));
    let (addr, server) = listen("127.0.0.1:0".parse().unwrap(), regs.clone());

    let dir = common::temp_dir("modbus");
    common::describe(&dir, "relay.device.yaml", RELAY);
    let (module, mut core) = common::start(&dir).await;
    core.open().await;
    let health = core.ok("health", json!({})).await;
    assert_eq!(health["state"], "ok", "{health}");

    // The meter, behind a gateway: a wrong Modbus address is explained.
    let (flow, step) = core
        .add(
            "eastron.sdm120_modbus",
            json!({"host": "127.0.0.1", "port": addr.port(), "unit": 9}),
        )
        .await;
    assert_eq!(step["kind"], "error");
    assert!(
        step["text"].as_str().unwrap().contains("Modbus address"),
        "{step}"
    );
    core.ok("setup.step", json!({"flow_id": flow, "input": {}})).await;
    let done = core
        .ok(
            "setup.step",
            json!({"flow_id": flow, "input": {"host": "127.0.0.1", "port": addr.port(), "unit": 1}}),
        )
        .await;
    assert_eq!(done["step"]["kind"], "done", "{done}");
    let meter = core.added(S).await;
    let meter = meter["device"].as_str().unwrap().to_owned();
    // The meter does not allow reading across its unused registers: the
    // module finds out and reads value by value.
    assert_eq!(core.reading(&meter, "voltage", S).await["data"], json!(230.1));
    assert_eq!(core.reading(&meter, "current", S).await["data"], json!(1.5));
    assert_eq!(core.reading(&meter, "power", S).await["data"], json!(345.0));
    assert_eq!(core.reading(&meter, "imported", S).await["data"], json!(12345.0));

    // The relay, with the port in its address.
    let (_, step) = core
        .add("test.relay_dimmer_modbus", json!({"host": addr.to_string()}))
        .await;
    assert_eq!(step["kind"], "done", "{step}");
    let relay = core.added(S).await;
    assert_eq!(
        relay["parts"][0]["capabilities"][2]["limits"]["kelvin"]["max"],
        json!(6500.0)
    );
    let relay = relay["device"].as_str().unwrap().to_owned();
    assert_eq!(core.reading(&relay, "level", S).await["data"], json!(25.0));
    assert_eq!(core.reading(&relay, "kelvin", S).await["data"], json!(4000.0));

    // Commands, confirmed by reading the state back.
    core.command("op_on", &relay, "main", "onoff", "turn_on", json!({}))
        .await
        .unwrap();
    let o = core.outcome("op_on", S).await;
    assert_eq!(o["state"], "confirmed", "{o}");
    assert_eq!(regs.lock().unwrap().coils.get(&0), Some(&true));
    core.command(
        "op_level",
        &relay,
        "main",
        "level",
        "set_level",
        json!({"level": 60}),
    )
    .await
    .unwrap();
    assert_eq!(core.outcome("op_level", S).await["state"], "confirmed");
    assert_eq!(regs.lock().unwrap().holding.get(&10), Some(&600));
    core.command(
        "op_ct",
        &relay,
        "main",
        "color_temperature",
        "set_color_temperature",
        json!({"kelvin": 2700}),
    )
    .await
    .unwrap();
    assert_eq!(core.outcome("op_ct", S).await["state"], "confirmed");
    {
        let r = regs.lock().unwrap();
        assert_eq!((r.holding.get(&20), r.holding.get(&21)), (Some(&2700), Some(&0)));
        assert_eq!(r.writes, vec![5, 6, 16]);
    }
    // Outside the model's own limits: refused before anything is sent.
    let e = core
        .command(
            "op_hot",
            &relay,
            "main",
            "color_temperature",
            "set_color_temperature",
            json!({"kelvin": 9000}),
        )
        .await
        .unwrap_err();
    assert_eq!(e["code"], 1003);

    // Cut off: offline, its readings unavailable; back by itself.
    server.abort();
    let _ = server.await;
    core.wait_for("the relay offline", Duration::from_secs(10), |n| {
        n["method"] == "inventory.changed"
            && n["params"]["updated"][0]["device"] == json!(relay)
            && n["params"]["updated"][0]["availability"] == "offline"
    })
    .await;
    let r = loop {
        let r = core.reading(&relay, "level", S).await;
        if r["quality"] != "fresh" {
            break r;
        }
    };
    assert_eq!(
        (r["quality"].clone(), r["data"].clone()),
        (json!("unavailable"), json!(null))
    );
    core.forget_readings();
    let (_, server) = listen(addr, regs.clone());
    core.wait_for("the relay back", Duration::from_secs(20), |n| {
        n["method"] == "inventory.changed"
            && n["params"]["updated"][0]["device"] == json!(relay)
            && n["params"]["updated"][0]["availability"] == "online"
    })
    .await;
    let r = core.reading(&relay, "level", S).await;
    assert_eq!(
        (r["quality"].clone(), r["data"].clone()),
        (json!("fresh"), json!(60.0))
    );

    core.shutdown(module).await;
    server.abort();
    let _ = std::fs::remove_dir_all(dir);
}

/// The description editor's conversation over Modbus TCP: the meter's
/// registers read one by one and shown with what they held, a wrong address
/// explained, and the relay's level set through a form of its argument and
/// read back.
#[tokio::test(flavor = "current_thread")]
async fn trying_descriptions_over_modbus_tcp() {
    let mut regs = Registers::default();
    for (address, value) in [(0x0000, 230.1f32), (0x0006, 1.5), (0x000C, 345.0)] {
        let [hi, lo] = f32_words(value);
        regs.input.insert(address, hi);
        regs.input.insert(address + 1, lo);
    }
    regs.holding.insert(10, 250);
    regs.holding.insert(20, 4000);
    let regs = Arc::new(Mutex::new(regs));
    let (addr, server) = listen("127.0.0.1:0".parse().unwrap(), regs.clone());
    let dir = common::temp_dir("describe-modbus");
    let (module, mut core) = common::start(&dir).await;
    core.open().await;

    // The meter: each register as read; the one it does not have is said.
    let (flow, form) = core.describe("eastron.sdm120_modbus").await;
    let meter = form["form"]["properties"]["document"]["default"]
        .as_str()
        .unwrap()
        .to_owned();
    let settings = json!({"host": "127.0.0.1", "port": addr.port(), "unit": 1});
    let report = core.try_document(&flow, &meter, settings).await;
    assert!(
        report["title"]
            .as_str()
            .unwrap()
            .starts_with("3 of 4 values read"),
        "{report}"
    );
    let text = report["text"].as_str().unwrap();
    let want = format!("Modbus TCP at 127.0.0.1:{}, unit 1.", addr.port());
    assert!(text.contains(&want), "{want}: {text}");
    for want in [
        "voltage (main, power_measurement) | ok | 230.1 volt | 230.1 | input register 0 (0x0000) = 0x4366 0x199A (f32) | time",
        "imported (main, energy_meter) | failed: The device refused: the register does not exist (illegal data address) (exception 2). | - | - | input register 72 (0x0048) | time",
    ] {
        assert!(
            common::has_row(&report, want),
            "{want}: {:#?}",
            common::rows(&report)
        );
    }

    // A unit that is not behind the gateway.
    let form = core.step(&flow, json!({"choice": "settings"})).await;
    assert_eq!(form["kind"], "form");
    let report = core
        .step(
            &flow,
            json!({"host": "127.0.0.1", "port": addr.port(), "unit": 9}),
        )
        .await;
    assert!(
        common::rows(&report)
            .iter()
            .all(|r| r.contains("| failed: The device refused: the device behind the gateway did not answer; check the Modbus address")),
        "{:#?}",
        common::rows(&report)
    );

    // The relay: an argument asked for, written, and read back.
    let (flow, _) = core.describe("new").await;
    let report = core
        .try_document(&flow, RELAY, json!({"host": addr.to_string()}))
        .await;
    assert!(
        report["title"].as_str().unwrap().starts_with("All 3 values read"),
        "{report}"
    );
    let set_level = report["choices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["title"] == "Send set_level (main, level)")
        .unwrap()["id"]
        .clone();
    let form = core.step(&flow, json!({ "choice": set_level })).await;
    assert_eq!(form["kind"], "form", "{form}");
    assert_eq!(form["form"]["required"], json!(["level"]));
    let step = core.step(&flow, json!({"level": 140})).await;
    assert_eq!(step["kind"], "error", "{step}");
    core.step(&flow, json!({})).await;
    let sent = core.step(&flow, json!({"level": 40})).await;
    let text = sent["text"].as_str().unwrap();
    assert!(
        text.contains("Wrote 400 to holding register 10 (0x000A)"),
        "{text}"
    );
    assert!(
        common::has_row(
            &sent,
            "level (main, level) | ok | 40.0 percent | 400 | holding register 10 (0x000A) = 0x0190 (u16) | time"
        ),
        "{:#?}",
        common::rows(&sent)
    );
    assert_eq!(regs.lock().unwrap().holding.get(&10), Some(&400));

    core.shutdown(module).await;
    server.abort();
    let _ = std::fs::remove_dir_all(dir);
}
