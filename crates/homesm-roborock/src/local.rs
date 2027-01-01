//! A robot at home: one TCP connection to its port 58867, held open. The
//! module greets it (a hello of protocol `1.0` with its own random number),
//! sends its requests as general requests, reads the answers and pushes,
//! and pings every 10 seconds; 30 seconds without anything heard ends it.

use std::time::Duration;

use serde_json::Value as Json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::frame::{self, Message, protocol};
use crate::rpc::{self, Inbound};

/// The robots' port at home.
pub const PORT: u16 = 58867;
const CONNECT: Duration = Duration::from_secs(5);
const PING: Duration = Duration::from_secs(10);
const SILENCE: Duration = Duration::from_secs(30);

/// A request to send.
#[derive(Debug, Clone)]
pub struct Req {
    pub id: u32,
    pub method: String,
    pub params: Json,
}

/// What a connection tells the module.
#[derive(Debug)]
pub enum Note {
    Up(String),
    Down(String, String),
    Inbound(String, Inbound),
}

fn now_s() -> u32 {
    (homesm_base::time::now_ms() / 1000) as u32
}

fn random() -> u32 {
    let mut b = [0u8; 4];
    let _ = homesm_base::ids::fill(&mut b);
    u32::from_be_bytes(b)
}

/// Runs the connection until it ends; says so.
pub async fn run(
    duid: String,
    ip: String,
    port: u16,
    key: String,
    rx: mpsc::Receiver<Req>,
    tx: mpsc::Sender<Note>,
) {
    let why = connection(&duid, &ip, port, &key, rx, &tx).await;
    let _ = tx.send(Note::Down(duid, why)).await;
}

async fn connection(
    duid: &str,
    ip: &str,
    port: u16,
    key: &str,
    mut rx: mpsc::Receiver<Req>,
    tx: &mpsc::Sender<Note>,
) -> String {
    let mut s = match tokio::time::timeout(CONNECT, TcpStream::connect((ip, port))).await {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => return format!("{ip} cannot be reached: {e}"),
        Err(_) => return format!("{ip} did not answer"),
    };
    let _ = s.set_nodelay(true);
    let mut seq: u32 = 1;
    let hello = Message {
        seq,
        random: random() % 22768 + 10000,
        timestamp: now_s(),
        protocol: protocol::HELLO_REQUEST,
        payload: None,
    };
    if s.write_all(&frame::encode_local(&hello, key)).await.is_err() {
        return format!("{ip} closed the connection");
    }
    let mut reader = frame::Reader::default();
    let mut chunk = vec![0u8; 8192];
    let greeted = tokio::time::timeout(CONNECT, async {
        loop {
            let n = s.read(&mut chunk).await.map_err(|e| e.to_string())?;
            if n == 0 {
                return Err("the robot closed the connection".to_owned());
            }
            for m in reader.push(&chunk[..n], key)? {
                if m.protocol == protocol::HELLO_RESPONSE {
                    return Ok(());
                }
            }
        }
    })
    .await;
    match greeted {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return format!("the robot did not take the greeting of protocol 1.0: {e}"),
        Err(_) => return "the robot did not answer the greeting of protocol 1.0".into(),
    }
    let _ = tx.send(Note::Up(duid.to_owned())).await;
    let mut last_sent = Instant::now();
    let mut last_heard = Instant::now();
    loop {
        tokio::select! {
            r = s.read(&mut chunk) => {
                let n = match r {
                    Ok(0) => return "the robot closed the connection".into(),
                    Ok(n) => n,
                    Err(e) => return format!("the connection broke: {e}"),
                };
                last_heard = Instant::now();
                let msgs = match reader.push(&chunk[..n], key) {
                    Ok(m) => m,
                    Err(e) => return format!("the robot sent what cannot be read: {e}"),
                };
                for m in msgs {
                    if let Some(i) = m.payload.as_deref().and_then(rpc::read)
                        && tx.send(Note::Inbound(duid.to_owned(), i)).await.is_err()
                    {
                        return "the module stopped".into();
                    }
                }
            }
            r = rx.recv() => {
                let Some(req) = r else { return "the module stopped".into() };
                seq = seq.wrapping_add(1);
                let ts = now_s();
                let m = Message {
                    seq,
                    random: random(),
                    timestamp: ts,
                    protocol: protocol::GENERAL_REQUEST,
                    payload: Some(rpc::request(req.id, &req.method, &req.params, ts)),
                };
                if let Err(e) = s.write_all(&frame::encode_local(&m, key)).await {
                    return format!("the connection broke: {e}");
                }
                last_sent = Instant::now();
            }
            _ = tokio::time::sleep_until(last_sent + PING) => {
                seq = seq.wrapping_add(1);
                let ping = Message { seq, random: random(), timestamp: now_s(), protocol: protocol::PING_REQUEST, payload: None };
                if let Err(e) = s.write_all(&frame::encode_local(&ping, key)).await {
                    return format!("the connection broke: {e}");
                }
                last_sent = Instant::now();
            }
            _ = tokio::time::sleep_until(last_heard + SILENCE) => {
                return format!("nothing heard for {} s", SILENCE.as_secs());
            }
        }
    }
}
