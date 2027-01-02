//! A conversation with one Broadlink remote: a UDP socket connected to its
//! address, the session from its authentication, and the packet counter.
//! A request is asked again after each `answer` without one (an answer can
//! be lost on Wi-Fi), up to its tries; a code to send is asked once, as a
//! code asked twice would press the button twice.

use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use tokio::net::UdpSocket;

use crate::models::Model;
use crate::packet::{self, Fault, Session};

/// An answer is at most this long; a longer one is cut and fails its
/// checksum.
const MAX_ANSWER: usize = 4096;
/// A request asked this often, at most, before it fails.
pub const TRIES: u32 = 3;

/// Why a request failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// Nothing answered.
    NoAnswer,
    /// It refused the sign-in: it is locked in Broadlink's app.
    Locked,
    /// It answered with an error code.
    Refused(i16),
    /// The answer was damaged or not the device's.
    Garbled(&'static str),
    Io(String),
}

impl Failure {
    pub fn words(&self) -> String {
        match self {
            Failure::NoAnswer => "it did not answer".into(),
            Failure::Locked => "it is locked in the Broadlink app".into(),
            Failure::Refused(c) => packet::error_text(*c),
            Failure::Garbled(w) => format!("its answer was {w}"),
            Failure::Io(e) => e.clone(),
        }
    }
}

fn garbled(f: Fault) -> Failure {
    match f {
        Fault::Device(c) => Failure::Refused(c),
        Fault::Short => Failure::Garbled("too short"),
        Fault::Checksum => Failure::Garbled("damaged (its checksum is wrong)"),
        Fault::Blocks => Failure::Garbled("not whole blocks"),
    }
}

pub struct Link {
    pub host: SocketAddr,
    pub mac: [u8; 6],
    pub model: &'static Model,
    answer: Duration,
    socket: Option<UdpSocket>,
    session: Option<Session>,
    count: u16,
}

/// Parses `34:ea:34:c4:3f:31`.
pub fn mac_bytes(mac: &str) -> Option<[u8; 6]> {
    let v: Vec<u8> = mac
        .split(':')
        .map(|h| u8::from_str_radix(h, 16).ok())
        .collect::<Option<_>>()?;
    v.try_into().ok()
}

pub fn mac_text(mac: &[u8; 6]) -> String {
    mac.iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(":")
}

impl Link {
    pub fn new(host: SocketAddr, mac: [u8; 6], model: &'static Model, answer: Duration) -> Link {
        let mut seed = [0u8; 2];
        let _ = homesm_base::ids::fill(&mut seed);
        Link {
            host,
            mac,
            model,
            answer,
            socket: None,
            session: None,
            count: u16::from_le_bytes(seed) | 0x8000,
        }
    }

    /// Talks to it at another address from now on.
    pub fn move_to(&mut self, host: SocketAddr) {
        if host != self.host {
            self.host = host;
            self.socket = None;
            self.session = None;
        }
    }

    async fn ensure_socket(&mut self) -> Result<(), Failure> {
        if self.socket.is_none() {
            let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
                .await
                .map_err(|e| Failure::Io(format!("no socket: {e}")))?;
            s.connect(self.host)
                .await
                .map_err(|e| Failure::Io(format!("{} cannot be reached: {e}", self.host)))?;
            self.socket = Some(s);
        }
        Ok(())
    }

    /// Sends the heartbeat; it gets no answer.
    pub async fn heartbeat(&mut self) {
        if self.ensure_socket().await.is_ok()
            && let Some(s) = &self.socket
        {
            let _ = s.send(&packet::heartbeat()).await;
        }
    }

    /// One packet and its answer, asked `tries` times, waiting `extra`
    /// longer than usual for each answer.
    async fn exchange(
        &mut self,
        command: u16,
        payload: &[u8],
        session: Session,
        tries: u32,
        extra: Duration,
    ) -> Result<Vec<u8>, Failure> {
        self.count = self.count.wrapping_add(1) | 0x8000;
        let p = packet::request(
            self.model.code,
            command,
            self.count,
            &self.mac,
            session.id,
            &session.key,
            payload,
        );
        let wait = self.answer + extra;
        self.ensure_socket().await?;
        let Some(s) = self.socket.take() else {
            return Err(Failure::Io("no socket".into()));
        };
        let mut buf = vec![0u8; MAX_ANSWER];
        // An answer that came too late for an earlier request is not this one's.
        while s.try_recv(&mut buf).is_ok() {}
        let mut result = Err(Failure::NoAnswer);
        let mut keep = true;
        for _ in 0..tries.max(1) {
            if let Err(e) = s.send(&p).await {
                keep = false;
                result = Err(Failure::Io(format!("sending failed: {e}")));
                break;
            }
            match tokio::time::timeout(wait, s.recv(&mut buf)).await {
                Ok(Ok(n)) => {
                    result = packet::parse_answer(&buf[..n], &session.key).map_err(garbled);
                    break;
                }
                // The address refused it: nothing listens there now.
                Ok(Err(_)) => {
                    keep = false;
                    break;
                }
                Err(_) => {}
            }
        }
        if keep {
            self.socket = Some(s);
        }
        result
    }

    /// Signs in when there is no session: with the default key, a session
    /// id and key come back. A device locked in Broadlink's app refuses
    /// with -1.
    pub async fn session(&mut self) -> Result<Session, Failure> {
        if let Some(s) = self.session {
            return Ok(s);
        }
        let start = Session {
            id: 0,
            key: packet::KEY,
        };
        let s = match self
            .exchange(
                packet::AUTH,
                &packet::auth_payload(),
                start,
                TRIES,
                Duration::ZERO,
            )
            .await
        {
            Ok(p) => packet::parse_auth(&p).ok_or(Failure::Garbled("too short for a session"))?,
            Err(Failure::Refused(-1)) => return Err(Failure::Locked),
            Err(e) => return Err(e),
        };
        self.session = Some(s);
        Ok(s)
    }

    /// The firmware's version.
    pub async fn firmware(&mut self) -> Result<u16, Failure> {
        let s = self.session().await?;
        let p = self
            .exchange(packet::CONTROL, &packet::FIRMWARE, s, TRIES, Duration::ZERO)
            .await?;
        packet::parse_firmware(&p).ok_or(Failure::Garbled("too short for a version"))
    }

    /// A remote's request and the data of its answer. A session the device
    /// ended (-7, -2, -1) is signed in again once and the request asked
    /// again: the device refused it, so it did nothing.
    pub async fn ask(
        &mut self,
        request: u32,
        data: &[u8],
        tries: u32,
        extra: Duration,
    ) -> Result<Vec<u8>, Failure> {
        let payload = packet::rm_payload(self.model.family, request, data);
        for attempt in 0..2 {
            let s = self.session().await?;
            match self.exchange(packet::CONTROL, &payload, s, tries, extra).await {
                Ok(p) => {
                    return packet::rm_data(self.model.family, &p)
                        .map(<[u8]>::to_vec)
                        .ok_or_else(|| {
                            self.session = None;
                            Failure::Garbled("not one of a remote")
                        });
                }
                Err(Failure::Refused(-7 | -2 | -1)) if attempt == 0 => self.session = None,
                Err(e @ (Failure::NoAnswer | Failure::Garbled(_))) => {
                    self.session = None;
                    return Err(e);
                }
                Err(e) => return Err(e),
            }
        }
        Err(Failure::NoAnswer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_addresses_read_and_written() {
        let m = mac_bytes("34:ea:34:c4:3f:31").unwrap();
        assert_eq!(m, [0x34, 0xea, 0x34, 0xc4, 0x3f, 0x31]);
        assert_eq!(mac_text(&m), "34:ea:34:c4:3f:31");
        assert!(mac_bytes("34:ea:34").is_none());
        assert!(mac_bytes("zz:ea:34:c4:3f:31").is_none());
    }
}
