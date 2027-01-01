//! SNMP over UDP: one socket per read, connected to the printer's address
//! so that only its answers are read; each request waits for its answer
//! for a second, and a read sends a limited number of requests and keeps a
//! limited number of values.

use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use tokio::net::UdpSocket;
use tokio::time::Instant;

use crate::snmp::{self, NO_SUCH_NAME, Pdu, Response, TOO_BIG, Value, Version};

/// The agent's port.
pub const PORT: u16 = 161;
/// The community a printer is asked with unless another is given.
pub const COMMUNITY: &str = "public";
/// How long an agent has to answer one request.
pub const WAIT: Duration = Duration::from_secs(1);
/// The largest answer read; a larger datagram is refused.
pub const MAX_ANSWER: usize = 16 * 1024;
/// Requests in one read, at most.
pub const MAX_REQUESTS: usize = 32;
/// Rows one GetBulkRequest asks for.
pub const REPETITIONS: u32 = 8;

/// Whether an error means that nothing answered.
pub fn unanswered(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::ConnectionRefused | io::ErrorKind::ConnectionReset
    )
}

/// The printer's host from its address: `host:port`, `[v6]:port` or a
/// bare host.
pub fn host_of(authority: &str) -> &str {
    let h = authority.trim().trim_end_matches('/');
    if let Some(rest) = h.strip_prefix('[') {
        return rest.split(']').next().unwrap_or(rest);
    }
    match h.rsplit_once(':') {
        Some((a, p)) if !a.contains(':') && p.parse::<u16>().is_ok() => a,
        _ => h,
    }
}

/// One read's conversation with an agent.
pub struct Agent {
    socket: UdpSocket,
    community: Vec<u8>,
    pub version: Version,
    id: i32,
    requests: usize,
    buf: Vec<u8>,
}

impl Agent {
    pub async fn open(host: &str, port: u16, community: &str, version: Version) -> io::Result<Agent> {
        let addr = tokio::net::lookup_host((host, port))
            .await?
            .next()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("{host} has no address")))?;
        let any: SocketAddr = if addr.is_ipv4() {
            (Ipv4Addr::UNSPECIFIED, 0).into()
        } else {
            (Ipv6Addr::UNSPECIFIED, 0).into()
        };
        let socket = UdpSocket::bind(any).await?;
        socket.connect(addr).await?;
        // Request ids differ from one read to the next, so that a late
        // answer to an earlier read is not taken for this one's.
        let id = i32::try_from(homesm_base::time::now_ms() % 0x3FFF_FFFF).unwrap_or(1);
        Ok(Agent {
            socket,
            community: community.as_bytes().to_vec(),
            version,
            id,
            requests: 0,
            buf: vec![0; MAX_ANSWER],
        })
    }

    /// Whether this read may send another request.
    fn may_ask(&self) -> bool {
        self.requests < MAX_REQUESTS
    }

    /// One request and its answer.
    async fn ask(&mut self, pdu: Pdu, oids: &[&[u32]]) -> io::Result<Response> {
        if !self.may_ask() {
            return Err(io::Error::other("too many requests in one read"));
        }
        self.requests += 1;
        self.id = if self.id >= i32::MAX - 1 { 1 } else { self.id + 1 };
        let id = self.id;
        let packet = snmp::request(self.version, &self.community, id, pdu, oids);
        self.socket.send(&packet).await?;
        let deadline = Instant::now() + WAIT;
        loop {
            let n = match tokio::time::timeout_at(deadline, self.socket.recv(&mut self.buf)).await {
                Err(_) => return Err(io::Error::new(io::ErrorKind::TimedOut, "no answer over SNMP")),
                Ok(r) => r?,
            };
            // A datagram that fills the buffer may have been cut.
            if n >= self.buf.len() {
                continue;
            }
            if let Some(r) = self.buf.get(..n).and_then(snmp::parse)
                && r.id == id
            {
                return Ok(r);
            }
        }
    }

    /// The values of `oids`, in their order; one the agent does not have
    /// is `NoSuchObject`.
    pub async fn get(&mut self, oids: &[&[u32]]) -> io::Result<Vec<Value>> {
        let mut out = vec![Value::NoSuchObject; oids.len()];
        let mut asked: Vec<usize> = (0..oids.len()).collect();
        while !asked.is_empty() && self.may_ask() {
            let list: Vec<&[u32]> = asked.iter().filter_map(|&i| oids.get(i).copied()).collect();
            let r = self.ask(Pdu::Get, &list).await?;
            match r.error_status {
                0 => {
                    for (k, (oid, v)) in r.bindings.into_iter().enumerate() {
                        if let Some(&i) = asked.get(k)
                            && oids.get(i).is_some_and(|o| *o == oid.as_slice())
                            && let Some(slot) = out.get_mut(i)
                        {
                            *slot = v;
                        }
                    }
                    break;
                }
                // SNMPv1 names the one it does not have: the rest are
                // asked again without it.
                NO_SUCH_NAME => match usize::try_from(r.error_index).ok().and_then(|i| i.checked_sub(1)) {
                    Some(at) if at < asked.len() => {
                        asked.remove(at);
                    }
                    _ => break,
                },
                _ => break,
            }
        }
        Ok(out)
    }

    /// Walks the columns side by side, with GetBulkRequest (SNMPv2c) or
    /// GetNextRequest (SNMPv1), until each leaves its column, or `max`
    /// values are kept, or the read's requests are used. Each column's
    /// rows come back in their order.
    pub async fn walk(&mut self, columns: &[&[u32]], max: usize) -> io::Result<Vec<Vec<(Vec<u32>, Value)>>> {
        let mut out: Vec<Vec<(Vec<u32>, Value)>> = vec![Vec::new(); columns.len()];
        let mut next: Vec<Option<Vec<u32>>> = columns.iter().map(|c| Some(c.to_vec())).collect();
        let mut repetitions = REPETITIONS;
        let mut kept = 0;
        loop {
            let active: Vec<usize> = (0..columns.len()).filter(|&i| next[i].is_some()).collect();
            if active.is_empty() || kept >= max || !self.may_ask() {
                break;
            }
            let oids: Vec<&[u32]> = active.iter().filter_map(|&i| next[i].as_deref()).collect();
            let pdu = match self.version {
                Version::V2c => Pdu::GetBulk {
                    non_repeaters: 0,
                    max_repetitions: repetitions,
                },
                Version::V1 => Pdu::GetNext,
            };
            let r = self.ask(pdu, &oids).await?;
            match r.error_status {
                0 => {}
                TOO_BIG if repetitions > 1 && self.version == Version::V2c => {
                    repetitions /= 2;
                    continue;
                }
                // SNMPv1 at the end of the MIB: that column is done.
                NO_SUCH_NAME => {
                    match usize::try_from(r.error_index)
                        .ok()
                        .and_then(|i| i.checked_sub(1))
                        .and_then(|j| active.get(j))
                    {
                        Some(&i) => next[i] = None,
                        None => break,
                    }
                    continue;
                }
                _ => break,
            }
            if r.bindings.is_empty() {
                break;
            }
            let n = active.len();
            let mut moved = false;
            for (k, (oid, v)) in r.bindings.into_iter().enumerate() {
                let Some(&i) = active.get(k % n) else { break };
                let Some(at) = next[i].as_ref() else { continue };
                // A column ends where its rows end, or where an agent
                // answers out of order.
                if matches!(v, Value::EndOfMibView) || !oid.starts_with(columns[i]) || oid <= *at {
                    next[i] = None;
                    continue;
                }
                next[i] = Some(oid.clone());
                out[i].push((oid, v));
                moved = true;
                kept += 1;
                if kept >= max {
                    break;
                }
            }
            if !moved {
                break;
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_host_is_taken_from_the_address() {
        assert_eq!(host_of("192.168.1.30:631"), "192.168.1.30");
        assert_eq!(host_of("printer.local"), "printer.local");
        assert_eq!(host_of("[fe80::1]:631"), "fe80::1");
        assert_eq!(host_of("fe80::1"), "fe80::1");
    }
}
