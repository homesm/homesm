//! link-client: a phone's end of HomeSM's app link (docs/contracts/app-link.md),
//! for testing a home by hand. Never in a release.
//!
//! ```text
//! link-client pair '<code>' <phone file> [--name N] [--model M] [--via host:port]
//! link-client get <path> <phone file> [--via host:port]
//! link-client advance <phone file> [--via host:port]
//! ```
//!
//! `pair` prints "waiting for the person to confirm at home" and waits; once
//! confirmed it writes what the phone keeps to the phone file (its secret
//! in it: keep the file to yourself). `get` makes one request through the
//! link and prints the answer. `advance` moves the secret forward and
//! writes the file again. The home is reached at the code's addresses in
//! turn, or at `--via` (an address to connect to; the TLS name is still
//! the code's address's host).

use std::process::ExitCode;

use homesm_link::Secret;
use homesm_link::client::{self, Phone, Session};
use homesm_link::code::{Code, split_address};
use homesm_link::inside::Hello;
use serde_json::json;
use tokio::net::TcpStream;

fn usage() -> ExitCode {
    eprintln!(
        "usage:\n  link-client pair '<code>' <phone file> [--name N] [--model M] [--via host:port]\n  link-client get <path> <phone file> [--via host:port]\n  link-client advance <phone file> [--via host:port]"
    );
    ExitCode::from(2)
}

fn option(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1).cloned())
}

fn read_phone(path: &str) -> Result<Phone, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("{path}: {e}"))?;
    let s = |k: &str| v[k].as_str().map(str::to_owned).ok_or(format!("{path}: no {k}"));
    Ok(Phone {
        fingerprint: s("fingerprint")?,
        id: s("id")?,
        generation: v["generation"].as_u64().ok_or(format!("{path}: no generation"))?,
        secret: Secret::from_b64(&s("secret")?).ok_or(format!("{path}: the secret is not one"))?,
        addresses: v["addresses"]
            .as_array()
            .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect())
            .unwrap_or_default(),
        next: v["next"].as_str().and_then(Secret::from_b64),
    })
}

fn write_phone(path: &str, p: &Phone) -> Result<(), String> {
    let v = json!({
        "fingerprint": p.fingerprint, "id": p.id, "generation": p.generation,
        "secret": p.secret.to_b64(), "addresses": p.addresses,
        "next": p.next.as_ref().map(Secret::to_b64),
    });
    std::fs::write(path, format!("{v:#}\n")).map_err(|e| format!("{path}: {e}"))
}

/// A connection to the home: `via`, or each address in turn. With the
/// name the TLS asks for.
async fn connect(addresses: &[String], via: Option<&str>) -> Result<(TcpStream, String), String> {
    let mut last = "no address".to_owned();
    for a in addresses {
        let Some((host, port)) = split_address(a) else {
            continue;
        };
        let target = via.map_or_else(|| format!("{host}:{port}"), str::to_owned);
        let target = if host.contains(':') && via.is_none() {
            format!("[{host}]:{port}")
        } else {
            target
        };
        match TcpStream::connect(&target).await {
            Ok(s) => return Ok((s, host)),
            Err(e) => last = format!("{target}: {e}"),
        }
    }
    Err(last)
}

/// Opens a link: with the next secret first, when the phone holds one whose
/// answer it never got, then with its own; and keeps what the home holds.
async fn open(phone: &mut Phone, via: Option<&str>) -> Result<Session, String> {
    if let Some(next) = phone.candidate() {
        let (io, name) = connect(&phone.addresses, via).await?;
        if let Ok(opened) = client::link(io, &name, &next).await {
            phone.take_next();
            return Session::start(opened).await.map_err(|e| e.to_string());
        }
    }
    let (io, name) = connect(&phone.addresses, via).await?;
    let opened = client::link(io, &name, phone).await.map_err(|e| e.to_string())?;
    phone.drop_next();
    Session::start(opened).await.map_err(|e| e.to_string())
}

async fn run(args: Vec<String>) -> Result<(), String> {
    let via = option(&args, "--via");
    match args.first().map(String::as_str) {
        Some("pair") => {
            let (Some(text), Some(file)) = (args.get(1), args.get(2)) else {
                return Err("pair needs a code and a phone file".into());
            };
            let code = Code::parse(text).map_err(|e| e.to_string())?;
            let hello = Hello {
                name: option(&args, "--name").unwrap_or_else(|| "link-client".into()),
                model: option(&args, "--model").unwrap_or_else(|| "a test program".into()),
            };
            let (io, name) = connect(&code.addresses, via.as_deref()).await?;
            let phone = client::pair(io, &name, &code, &hello, |digits| {
                println!(
                    "this phone shows {} {}: pair it on the page only if the page shows the same",
                    &digits[..3],
                    &digits[3..]
                );
            })
            .await
            .map_err(|e| e.to_string())?;
            write_phone(file, &phone)?;
            println!("paired as {}", phone.id);
            Ok(())
        }
        Some("get") => {
            let (Some(path), Some(file)) = (args.get(1), args.get(2)) else {
                return Err("get needs a path and a phone file".into());
            };
            let mut phone = read_phone(file)?;
            let mut session = open(&mut phone, via.as_deref()).await?;
            write_phone(file, &phone)?;
            let answer = session
                .request("GET", path, None)
                .await
                .map_err(|e| e.to_string())?;
            println!("{}\n{}", answer.status, String::from_utf8_lossy(&answer.body));
            Ok(())
        }
        Some("advance") => {
            let Some(file) = args.get(1) else {
                return Err("advance needs a phone file".into());
            };
            let mut phone = read_phone(file)?;
            let mut session = open(&mut phone, via.as_deref()).await?;
            let moved = session.advance(&mut phone, false).await;
            // The next secret is kept whether the answer came or not.
            write_phone(file, &phone)?;
            moved.map_err(|e| e.to_string())?;
            println!("generation {}", phone.generation);
            Ok(())
        }
        _ => Err(String::new()),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) if e.is_empty() => usage(),
        Err(e) => {
            eprintln!("link-client: {e}");
            ExitCode::FAILURE
        }
    }
}
