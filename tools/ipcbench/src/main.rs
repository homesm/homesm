//! What does a module boundary cost?
//!
//! Two processes talk JSON-RPC over a Unix socket on a single-threaded Tokio
//! runtime, the way a core and a module would. One binary plays both parts:
//!
//!   ipcbench module <socket>            the module stand-in
//!   ipcbench core <socket> <n> <burst>  the core stand-in; prints the results
//!
//! Measured: a command round trip (request, parse, reply, parse), a stream of
//! value changes in one direction, the same encode and parse without any
//! socket, and the memory of both processes.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::Instant;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

#[derive(Serialize, Deserialize)]
struct Request<'a> {
    jsonrpc: &'a str,
    id: u64,
    method: &'a str,
    #[serde(borrow)]
    params: CommandParams<'a>,
}

#[derive(Serialize, Deserialize)]
struct CommandParams<'a> {
    device: &'a str,
    capability: &'a str,
    command: &'a str,
    args: Args,
    deadline_ms: u32,
    cause: &'a str,
}

#[derive(Serialize, Deserialize)]
struct Args {
    level: u8,
    transition_ms: u32,
}

#[derive(Serialize, Deserialize)]
struct Response<'a> {
    jsonrpc: &'a str,
    id: u64,
    #[serde(borrow)]
    result: OpResult<'a>,
}

#[derive(Serialize, Deserialize)]
struct OpResult<'a> {
    operation: u64,
    outcome: &'a str,
}

#[derive(Serialize, Deserialize)]
struct Notification<'a> {
    jsonrpc: &'a str,
    method: &'a str,
    #[serde(borrow)]
    params: Values<'a>,
}

#[derive(Serialize, Deserialize)]
struct Values<'a> {
    cursor: u64,
    #[serde(borrow)]
    changes: Vec<Change<'a>>,
}

#[derive(Serialize, Deserialize)]
struct Change<'a> {
    id: u32,
    v: f64,
    t: u64,
    q: &'a str,
}

/// CPU time of this process so far, in seconds (user + system).
fn cpu_seconds() -> f64 {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let after = stat.rsplit(')').next().unwrap_or("");
    let fields: Vec<&str> = after.split_whitespace().collect();
    // After the command name: state is field 0, utime is 11, stime is 12.
    let ticks = |i: usize| fields.get(i).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
    (ticks(11) + ticks(12)) / 100.0
}

/// Resident and anonymous (private) memory of this process, in KiB.
fn memory_kib() -> (u64, u64) {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let read = |key: &str| {
        status
            .lines()
            .find(|l| l.starts_with(key))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0)
    };
    (read("VmRSS:"), read("RssAnon:"))
}

fn request(id: u64) -> Request<'static> {
    Request {
        jsonrpc: "2.0",
        id,
        method: "command",
        params: CommandParams {
            device: "d_8f3a2c41",
            capability: "level",
            command: "set",
            args: Args { level: 60, transition_ms: 2000 },
            deadline_ms: 5000,
            cause: "u_17",
        },
    }
}

async fn module(path: &str) -> std::io::Result<()> {
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path)?;
    let (stream, _) = listener.accept().await?;
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read).lines();
    let mut out = Vec::with_capacity(512);
    while let Some(line) = lines.next_line().await? {
        if let Some(count) = line.strip_prefix("BURST ") {
            let count: u64 = count.trim().parse().unwrap_or(0);
            // Value changes as a module reports them: one change per message,
            // written in batches the way a busy socket is.
            let mut batch = Vec::with_capacity(64 * 1024);
            for i in 0..count {
                let note = Notification {
                    jsonrpc: "2.0",
                    method: "values",
                    params: Values {
                        cursor: i,
                        changes: vec![Change {
                            id: (i % 400) as u32,
                            v: 20.0 + (i % 100) as f64 / 10.0,
                            t: 1_793_965_973_410 + i,
                            q: "fresh",
                        }],
                    },
                };
                serde_json::to_writer(&mut batch, &note).map_err(std::io::Error::other)?;
                batch.push(b'\n');
                if batch.len() > 60 * 1024 {
                    write.write_all(&batch).await?;
                    batch.clear();
                }
            }
            batch.extend_from_slice(b"END\n");
            write.write_all(&batch).await?;
            continue;
        }
        let req: Request = serde_json::from_str(&line).map_err(std::io::Error::other)?;
        let reply = Response {
            jsonrpc: "2.0",
            id: req.id,
            result: OpResult { operation: req.id, outcome: "confirmed" },
        };
        out.clear();
        serde_json::to_writer(&mut out, &reply).map_err(std::io::Error::other)?;
        out.push(b'\n');
        write.write_all(&out).await?;
    }
    let (rss, anon) = memory_kib();
    println!("module: cpu {:.2} s, resident {} KiB, private {} KiB", cpu_seconds(), rss, anon);
    Ok(())
}

async fn core(path: &str, rounds: u64, burst: u64) -> std::io::Result<()> {
    let stream = UnixStream::connect(path).await?;
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read).lines();
    let mut out = Vec::with_capacity(512);

    let (rss, anon) = memory_kib();
    println!("core at start: resident {rss} KiB, private {anon} KiB");

    // 1. Command round trips, one at a time, as a tap or a rule would send them.
    let timed = |n: u64| -> (Instant, f64, u64) { (Instant::now(), cpu_seconds(), n) };
    for phase in 0..2 {
        let n = if phase == 0 { rounds / 20 + 1 } else { rounds };
        let (start, cpu0, n) = timed(n);
        let mut worst = 0u128;
        for id in 0..n {
            let one = Instant::now();
            out.clear();
            serde_json::to_writer(&mut out, &request(id)).map_err(std::io::Error::other)?;
            out.push(b'\n');
            write.write_all(&out).await?;
            let line = lines.next_line().await?.unwrap_or_default();
            let reply: Response = serde_json::from_str(&line).map_err(std::io::Error::other)?;
            assert_eq!(reply.id, id);
            worst = worst.max(one.elapsed().as_micros());
        }
        if phase == 1 {
            let wall = start.elapsed().as_secs_f64();
            println!(
                "round trips: {n} in {wall:.2} s = {:.0} us each (worst {worst} us), core cpu {:.2} s",
                wall * 1e6 / n as f64,
                cpu_seconds() - cpu0
            );
        }
    }

    // 2. A stream of value changes from the module, parsed and stored.
    let mut values: HashMap<u32, f64> = HashMap::with_capacity(512);
    let (start, cpu0) = (Instant::now(), cpu_seconds());
    write.write_all(format!("BURST {burst}\n").as_bytes()).await?;
    let mut got = 0u64;
    while let Some(line) = lines.next_line().await? {
        if line == "END" {
            break;
        }
        let note: Notification = serde_json::from_str(&line).map_err(std::io::Error::other)?;
        for change in &note.params.changes {
            values.insert(change.id, change.v);
        }
        got += 1;
    }
    let wall = start.elapsed().as_secs_f64();
    println!(
        "value changes: {got} in {wall:.2} s = {:.0} per second, {:.1} us each, core cpu {:.2} s, {} values held",
        got as f64 / wall,
        wall * 1e6 / got.max(1) as f64,
        cpu_seconds() - cpu0,
        values.len()
    );

    // 3. The same encode and parse with no socket and no second process.
    let (start, n) = (Instant::now(), rounds);
    let mut check = 0u64;
    for id in 0..n {
        out.clear();
        serde_json::to_writer(&mut out, &request(id)).map_err(std::io::Error::other)?;
        let text = std::str::from_utf8(&out).map_err(std::io::Error::other)?;
        let req: Request = serde_json::from_str(text).map_err(std::io::Error::other)?;
        check += req.id;
    }
    println!(
        "encode and parse only: {:.1} us per message (check {check})",
        start.elapsed().as_secs_f64() * 1e6 / n as f64
    );

    let (rss, anon) = memory_kib();
    println!("core at end: cpu {:.2} s, resident {rss} KiB, private {anon} KiB", cpu_seconds());
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
    let result = match args.get(1).map(String::as_str) {
        Some("module") => runtime.block_on(module(&args[2])),
        Some("core") => {
            let rounds = args.get(3).and_then(|v| v.parse().ok()).unwrap_or(20_000);
            let burst = args.get(4).and_then(|v| v.parse().ok()).unwrap_or(200_000);
            runtime.block_on(core(&args[2], rounds, burst))
        }
        _ => {
            eprintln!("usage: ipcbench module <socket> | ipcbench core <socket> [rounds] [burst]");
            std::process::exit(2);
        }
    };
    if let Err(err) = result {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}
