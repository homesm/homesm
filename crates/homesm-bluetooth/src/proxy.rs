//! Hearing through ESPHome's Bluetooth proxies: an ESP32 that runs ESPHome
//! with `bluetooth_proxy:`, or the SMHUB's own proxy, `smhub-broker`, which
//! holds the hub's radio and passes the hub's ESPHome API on at
//! `127.0.0.1:6053`.
//!
//! One task per proxy keeps a session of ESPHome's native API open, plain
//! or encrypted with the proxy's key, and subscribes to the Bluetooth LE
//! advertisements the proxy hears: raw, several in one message, where the
//! proxy offers that, otherwise each taken apart by the proxy. Only what
//! one of the families can read goes on to the module (and names, while a
//! set-up conversation listens), so a phone's advertisements cost one look
//! here and nothing more. The scanner is asked to scan actively only while
//! the module wants that, and given back the mode of its own configuration
//! afterwards; a proxy that does not report its mode, and the hub's own,
//! are left as they are. Nothing is connected to: active connections are
//! never asked for.

use std::time::Duration;

use homesm_ble::adv::{Advert, MAX_BYTES, MAX_ENTRIES, MAX_NAME};
use homesm_ble::{ad, decode};
use homesm_esphome::bluetooth::{self as bt, Mode, feature};
use homesm_esphome::conn::{self, Conn, Session};
use homesm_esphome::proto::{self, id};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;

use crate::radio::Note;

/// Proxies the module listens through, at most, the hub's own included.
pub const MAX_PROXIES: usize = 8;
/// Where the SMHUB's own proxy answers, and the file that says whether it
/// holds the hub's radio (`hci`) or goes through BlueZ (`bluez`).
pub const HUB_ADDR: &str = "127.0.0.1:6053";
pub const HUB_MODE_FILE: &str = "/opt/firmware/bluetooth_proxy_mode";
/// The API key every build of the hub's ESPHome firmware ships with,
/// published with its configuration (`smlight-smhub/rtos-config`; the hub
/// module uses the same). A hub whose key was changed on its ESPHome page
/// needs that key instead.
pub const HUB_KEY: [u8; 32] = *b"TestingTRNGEncryptionKey12345678";
/// Starting a session, at most; in the set-up flow less, so that its step
/// is answered within the protocol's 5 s.
const ESTABLISH: Duration = Duration::from_secs(10);
pub const PROBE: Duration = Duration::from_millis(4500);
/// A ping after this long without a message, and how long its answer may
/// take.
const PING_AFTER: Duration = Duration::from_secs(60);
const PONG_WITHIN: Duration = Duration::from_secs(15);
/// Pauses before connecting again, growing with each failure.
const BACKOFF_S: [u64; 6] = [1, 2, 5, 10, 30, 60];

/// What the module wants of every proxy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Want {
    /// Scan actively (scan requests, for scan responses).
    pub active: bool,
    /// Pass on advertisements that carry only a name: while a set-up
    /// conversation listens.
    pub names: bool,
}

/// How a proxy is doing.
#[derive(Debug, Clone, PartialEq)]
pub enum Link {
    Connecting,
    /// Hearing what the proxy passes on: its node name, whether in raw
    /// form, and its scanner's mode when it reports one.
    Listening {
        name: String,
        raw: bool,
        mode: Option<Mode>,
    },
    /// Nothing is heard through it, and why, in words for a person.
    Down(String),
}

/// One proxy to listen through.
#[derive(Debug, Clone)]
pub struct Spec {
    /// The radio's number in the module's notes; BlueZ is 0.
    pub via: u16,
    pub host: String,
    pub key: Option<[u8; 32]>,
    /// The hub's own: plain when its firmware has no encryption.
    pub hub: bool,
}

/// Opens a session: with the key, or for the hub's own also plain.
pub async fn open(
    host: &str,
    key: Option<[u8; 32]>,
    hub: bool,
    within: Duration,
) -> Result<Session, conn::Error> {
    match conn::establish(host.to_owned(), key, String::new(), within).await {
        Err(conn::Error::NotEncrypted) if hub => {
            conn::establish(host.to_owned(), None, String::new(), within).await
        }
        r => r,
    }
}

/// Why an ESPHome device is no proxy, in words.
pub const NOT_A_PROXY: &str =
    "this ESPHome device is not a Bluetooth proxy (its configuration has no bluetooth_proxy)";

enum Ended {
    Stopped,
    Broke(String),
}

/// Listens through one proxy until the module stops the task (by sending
/// or dropping `stop`), connecting again after a failure.
pub async fn run(
    spec: Spec,
    notes: mpsc::Sender<Note>,
    mut want: watch::Receiver<Want>,
    mut stop: oneshot::Receiver<()>,
) {
    let via = spec.via;
    let _ = notes.send(Note::Link(via, Link::Connecting)).await;
    let mut failures = 0usize;
    loop {
        let session = tokio::select! {
            s = open(&spec.host, spec.key, spec.hub, ESTABLISH) => s,
            _ = &mut stop => return,
        };
        let why = match session {
            Ok(s) if !s.info.bluetooth_proxy() => {
                s.conn.close().await;
                NOT_A_PROXY.to_owned()
            }
            Ok(s) => {
                failures = 0;
                match listen(&spec, s, &notes, &mut want, &mut stop).await {
                    Ended::Stopped => return,
                    Ended::Broke(why) => why,
                }
            }
            Err(e) => e.to_string(),
        };
        tracing::info!("Bluetooth proxy at {}: {why}", spec.host);
        if notes.send(Note::Link(via, Link::Down(why))).await.is_err() {
            return;
        }
        let pause = Duration::from_secs(BACKOFF_S[failures.min(BACKOFF_S.len() - 1)]);
        failures += 1;
        tokio::select! {
            _ = tokio::time::sleep(pause) => {}
            _ = &mut stop => return,
        }
    }
}

/// The mode to ask for now, if any: active while wanted (when the scanner
/// is passive), and the configured mode again once it is not.
fn next_mode(want: Want, scanner: Option<bt::Scanner>, asked: bool) -> Option<Mode> {
    let s = scanner?;
    if want.active && s.mode == Mode::Passive {
        Some(Mode::Active)
    } else if !want.active && asked && s.mode != s.configured {
        Some(s.configured)
    } else {
        None
    }
}

/// What a proxy heard, and what of it went on to the module.
#[derive(Default)]
struct Counts {
    heard: u64,
    passed: u64,
    dropped: u64,
}

struct Listener<'a> {
    via: u16,
    name: String,
    raw: bool,
    modes: bool,
    scanner: Option<bt::Scanner>,
    /// This module asked for active scanning and has not given the
    /// configured mode back yet.
    asked: bool,
    want: Want,
    notes: &'a mpsc::Sender<Note>,
    counts: Counts,
}

impl Listener<'_> {
    fn link(&self) -> Link {
        Link::Listening {
            name: self.name.clone(),
            raw: self.raw,
            mode: self.scanner.map(|s| s.mode),
        }
    }

    /// Passes an advertisement on, if a family can read it. Returns false
    /// when the module is gone.
    fn pass(&mut self, a: Advert) -> bool {
        self.counts.heard += 1;
        if !(decode::readable(&a) || (self.want.names && a.name.is_some())) {
            return true;
        }
        match self.notes.try_send(Note::Proxied(self.via, a)) {
            Ok(()) => self.counts.passed += 1,
            Err(mpsc::error::TrySendError::Full(_)) => {
                if self.counts.dropped == 0 {
                    tracing::warn!("{}: the module is behind; advertisements are dropped", self.name);
                }
                self.counts.dropped += 1;
            }
            Err(mpsc::error::TrySendError::Closed(_)) => return false,
        }
        true
    }

    async fn set_mode(&mut self, conn: &mut Conn) -> Result<(), conn::Error> {
        if !self.modes {
            return Ok(());
        }
        let Some(mode) = next_mode(self.want, self.scanner, self.asked) else {
            if !self.want.active {
                self.asked = false;
            }
            return Ok(());
        };
        conn.send(&[(id::BLUETOOTH_SCANNER_SET_MODE, &bt::set_mode_request(mode))])
            .await?;
        self.asked = mode == Mode::Active;
        if let Some(s) = self.scanner.as_mut() {
            s.mode = mode;
        }
        tracing::info!(
            "{}: asked to scan {}",
            self.name,
            if mode == Mode::Active {
                "actively"
            } else {
                "passively"
            }
        );
        Ok(())
    }
}

fn rssi(v: i32) -> Option<i16> {
    (v < 0).then(|| v.clamp(-127, 0) as i16)
}

/// An advertisement the proxy took apart, as the families read one.
fn taken_apart(d: &bt::Decoded<'_>) -> Advert {
    let entries = |list: &[(&[u8], &[u8])]| {
        let v: Vec<(u16, Vec<u8>)> = list
            .iter()
            .filter_map(|(id, data)| {
                Some((bt::short_id(id)?, data.iter().take(MAX_BYTES).copied().collect()))
            })
            .take(MAX_ENTRIES)
            .collect();
        (!v.is_empty()).then_some(v)
    };
    let name = String::from_utf8_lossy(d.name);
    let name = name.trim_end_matches('\0');
    Advert {
        address: ad::addr_from_u64(d.address),
        name: (!name.is_empty()).then(|| name.chars().take(MAX_NAME).collect()),
        rssi: rssi(d.rssi),
        manufacturer: entries(&d.manufacturer_data),
        service: entries(&d.service_data),
    }
}

async fn listen(
    spec: &Spec,
    s: Session,
    notes: &mpsc::Sender<Note>,
    want: &mut watch::Receiver<Want>,
    stop: &mut oneshot::Receiver<()>,
) -> Ended {
    let via = spec.via;
    let Session {
        mut conn,
        info,
        hello,
        ..
    } = s;
    let name = if info.name.is_empty() {
        hello.name
    } else {
        info.name.clone()
    };
    let raw = info.bluetooth_proxy_features & feature::RAW_ADVERTISEMENTS != 0;
    let mut l = Listener {
        via,
        name,
        raw,
        // The hub's own proxy keeps its mode: asked to scan actively, its
        // radio reset over and over until the session ended (seen with
        // smhub-broker 1.0.5).
        modes: !spec.hub && info.bluetooth_proxy_features & feature::STATE_AND_MODE != 0,
        scanner: None,
        asked: false,
        want: *want.borrow_and_update(),
        notes,
        counts: Counts::default(),
    };
    if let Err(e) = conn
        .send(&[(
            id::SUBSCRIBE_BLUETOOTH_ADVERTISEMENTS,
            &bt::subscribe_request(raw),
        )])
        .await
    {
        return Ended::Broke(e.to_string());
    }
    tracing::info!(
        "listening through the Bluetooth proxy {} ({}, features {:#x})",
        l.name,
        if raw {
            "raw advertisements"
        } else {
            "advertisements taken apart"
        },
        info.bluetooth_proxy_features
    );
    if notes.send(Note::Link(via, l.link())).await.is_err() {
        return Ended::Stopped;
    }
    let started = Instant::now();
    let mut ping_at = Instant::now() + PING_AFTER;
    let mut pong_by: Option<Instant> = None;
    let ended = loop {
        tokio::select! {
            m = conn.read() => {
                ping_at = Instant::now() + PING_AFTER;
                pong_by = None;
                let (t, data) = match m {
                    Ok(m) => m,
                    Err(e) => break Ended::Broke(e.to_string()),
                };
                match t {
                    id::BLUETOOTH_RAW_ADVERTISEMENTS => match bt::raw_advertisements(&data) {
                        Ok(list) => {
                            let mut gone = false;
                            for r in list {
                                let a = ad::parse(ad::addr_from_u64(r.address), rssi(r.rssi), r.data);
                                gone |= !l.pass(a);
                            }
                            if gone {
                                break Ended::Stopped;
                            }
                        }
                        Err(e) => break Ended::Broke(format!("a message that cannot be read: {e}")),
                    },
                    id::BLUETOOTH_ADVERTISEMENT => match bt::Decoded::decode(&data) {
                        Ok(d) => {
                            if !l.pass(taken_apart(&d)) {
                                break Ended::Stopped;
                            }
                        }
                        Err(e) => break Ended::Broke(format!("a message that cannot be read: {e}")),
                    },
                    id::BLUETOOTH_SCANNER_STATE => {
                        if let Ok(s) = bt::Scanner::decode(&data) {
                            let changed = l.scanner.map(|x| x.mode) != Some(s.mode);
                            l.scanner = Some(s);
                            if let Err(e) = l.set_mode(&mut conn).await {
                                break Ended::Broke(e.to_string());
                            }
                            if changed && notes.send(Note::Link(via, l.link())).await.is_err() {
                                break Ended::Stopped;
                            }
                        }
                    }
                    id::PING_REQUEST => {
                        if let Err(e) = conn.send(&[(id::PING_RESPONSE, &[])]).await {
                            break Ended::Broke(e.to_string());
                        }
                    }
                    id::GET_TIME_REQUEST => {
                        let now = (homesm_base::time::now_ms() / 1000).max(0) as u32;
                        if let Err(e) = conn.send(&[(id::GET_TIME_RESPONSE, &proto::get_time_response(now))]).await {
                            break Ended::Broke(e.to_string());
                        }
                    }
                    id::DISCONNECT_REQUEST => {
                        let _ = conn.send(&[(id::DISCONNECT_RESPONSE, &[])]).await;
                        break Ended::Broke("the proxy ended the session (it restarts)".into());
                    }
                    _ => {}
                }
            }
            c = want.changed() => {
                if c.is_err() {
                    break Ended::Stopped;
                }
                l.want = *want.borrow_and_update();
                if let Err(e) = l.set_mode(&mut conn).await {
                    break Ended::Broke(e.to_string());
                }
            }
            _ = tokio::time::sleep_until(pong_by.unwrap_or(ping_at)) => {
                if pong_by.is_some() {
                    break Ended::Broke("the proxy did not answer a ping within 15 s".into());
                }
                pong_by = Some(Instant::now() + PONG_WITHIN);
                if let Err(e) = conn.send(&[(id::PING_REQUEST, &[])]).await {
                    break Ended::Broke(e.to_string());
                }
            }
            _ = &mut *stop => {
                // Give back the configured mode, end the subscription, say goodbye.
                l.want.active = false;
                let _ = l.set_mode(&mut conn).await;
                let _ = conn.send(&[(id::UNSUBSCRIBE_BLUETOOTH_ADVERTISEMENTS, &[])]).await;
                conn.close().await;
                break Ended::Stopped;
            }
        }
    };
    tracing::info!(
        "{}: {} advertisements in {} s, {} passed on, {} dropped",
        l.name,
        l.counts.heard,
        started.elapsed().as_secs(),
        l.counts.passed,
        l.counts.dropped
    );
    ended
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes() {
        let s = |mode, configured| {
            Some(bt::Scanner {
                state: bt::ScannerState::Running,
                mode,
                configured,
            })
        };
        let active = Want {
            active: true,
            names: false,
        };
        let quiet = Want::default();
        use Mode::{Active, Passive};
        assert_eq!(next_mode(active, s(Passive, Passive), false), Some(Active));
        assert_eq!(next_mode(active, s(Active, Passive), true), None);
        // Given back only what this module changed.
        assert_eq!(next_mode(quiet, s(Active, Passive), true), Some(Passive));
        assert_eq!(next_mode(quiet, s(Active, Passive), false), None);
        assert_eq!(next_mode(quiet, s(Active, Active), true), None);
        // Nothing is asked of a scanner that has not said its mode.
        assert_eq!(next_mode(active, None, false), None);
    }

    #[test]
    fn advertisements_taken_apart() {
        let d = bt::Decoded {
            address: 0xA4C1_3812_3456,
            name: b"GVH5075_1A2B\0",
            rssi: -70,
            service_data: vec![
                (b"0xFCD2", &[0x40][..]),
                (b"6e400001-b5a3-f393-e0a9-e50e24dcca9e", &[1][..]),
            ],
            manufacturer_data: vec![(b"0xEC88", &[0, 1, 2][..])],
        };
        let a = taken_apart(&d);
        assert_eq!(a.address, [0xA4, 0xC1, 0x38, 0x12, 0x34, 0x56]);
        assert_eq!(a.name.as_deref(), Some("GVH5075_1A2B"));
        assert_eq!(a.rssi, Some(-70));
        assert_eq!(a.service, Some(vec![(0xFCD2, vec![0x40])]));
        assert_eq!(a.manufacturer(0xEC88), Some(&[0u8, 1, 2][..]));
        assert_eq!(rssi(0), None);
        assert_eq!(rssi(-300), Some(-127));
    }
}
