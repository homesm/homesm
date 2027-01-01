//! The Docker image's health check (packaging/Dockerfile): the one program in the image beside
//! HomeSM and its modules.
//!
//! It asks HomeSM in the same container for `/api/v1/health` and ends with code 0 when the
//! answer's status is 200, with code 1 otherwise. That is all it can do: it takes no argument
//! and reads no setting, the address and the path are fixed, and it starts no other program.
//! The image therefore holds no shell and no tool that could be made into one.
//!
//! One file with no dependencies, built by packaging/image.sh with the builder's `rustc` as a
//! static program for x86-64 Linux.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream};
use std::process::ExitCode;
use std::time::Duration;

/// Where HomeSM listens inside the container (the image's `--listen 0.0.0.0:8080`).
const ADDRESS: SocketAddr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 8080));
const REQUEST: &[u8] = b"GET /api/v1/health HTTP/1.1\r\nHost: 127.0.0.1:8080\r\nConnection: close\r\n\r\n";
/// How long connecting may take, and how long the answer: together less than the 5 seconds
/// Docker gives the check.
const WAIT: Duration = Duration::from_secs(2);

fn main() -> ExitCode {
    match answers_200() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) | Err(_) => ExitCode::FAILURE,
    }
}

/// Whether the answer begins `HTTP/1.x 200`.
fn answers_200() -> io::Result<bool> {
    let mut stream = TcpStream::connect_timeout(&ADDRESS, WAIT)?;
    stream.set_read_timeout(Some(WAIT))?;
    stream.set_write_timeout(Some(WAIT))?;
    stream.write_all(REQUEST)?;
    let mut status = [0u8; 12];
    stream.read_exact(&mut status)?;
    Ok(status.starts_with(b"HTTP/1.") && status.ends_with(b" 200"))
}
