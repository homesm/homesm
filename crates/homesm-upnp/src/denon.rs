//! Denon and Marantz receivers over their own control protocol, which both
//! makers publish for their AV receivers ("AVR control protocol"): plain
//! text on TCP port 23, a command and its answer each a line ending in a
//! carriage return. The receiver sends a line for every change, whoever
//! made it (its remote, its app, this module), so nothing is polled: the
//! module asks once for everything when it connects and then listens.
//!
//! A receiver is also a UPnP media renderer (its network audio), served by
//! the device's task as any other; this session adds what only the control
//! protocol has: power, the volume and mute of each zone, the input, the
//! sound mode, and zones 2 and 3.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

/// The control protocol's port.
pub const PORT: u16 = 23;
/// A line from the receiver is at most this long; a longer one is dropped.
const MAX_LINE: usize = 256;
/// Lines waiting for the device's task, and commands waiting to be written.
pub const QUEUE: usize = 64;
/// How long a connection may take.
const CONNECT: Duration = Duration::from_secs(3);
/// The protocol asks for at least 50 ms between commands.
const GAP: Duration = Duration::from_millis(60);
/// When a lost connection is tried again; then every 5 minutes.
const RETRY: [Duration; 3] = [
    Duration::from_secs(5),
    Duration::from_secs(30),
    Duration::from_secs(120),
];
const RETRY_LAST: Duration = Duration::from_secs(300);
/// The receiver's main volume scale: 0 to 98 in half steps.
pub const MAX_VOLUME: f64 = 98.0;
/// Zones 2 and 3, as the protocol numbers them.
pub const ZONES: [u8; 2] = [2, 3];
/// Inputs a receiver may list, at most.
pub const MAX_INPUTS: usize = 32;
/// A further zone's input that follows the main zone's (`Z2SOURCE`).
pub const SAME_AS_MAIN: &str = "Same as the main zone";

/// What the module asks for when it connects: power, the main zone, its
/// input and sound mode, zones 2 and 3, and which inputs are in use and
/// what the person named them.
pub const ASK: [&str; 10] = [
    "PW?", "ZM?", "MV?", "MU?", "SI?", "MS?", "Z2?", "Z3?", "SSSOD ?", "SSFUN ?",
];

/// What a receiver is, learned when the module first talks to it and kept.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receiver {
    /// Zones beside the main one that answered: 2, 3.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub zones: Vec<u8>,
    /// Its inputs: the protocol's code and the name shown.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<Input>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub code: String,
    pub name: String,
}

impl Receiver {
    /// The inputs offered: those the receiver lists, else the usual ones.
    pub fn inputs(&self) -> Vec<Input> {
        if !self.inputs.is_empty() {
            return self.inputs.clone();
        }
        USUAL
            .iter()
            .map(|c| Input {
                code: (*c).to_owned(),
                name: input_name(c).to_owned(),
            })
            .collect()
    }

    pub fn input_by_name(&self, name: &str) -> Option<Input> {
        self.inputs().into_iter().find(|i| i.name == name)
    }

    pub fn name_of(&self, code: &str) -> String {
        self.inputs()
            .into_iter()
            .find(|i| i.code == code)
            .map(|i| i.name)
            .unwrap_or_else(|| input_name(code).to_owned())
    }
}

/// The inputs most receivers have, for one that does not list its own.
const USUAL: [&str; 13] = [
    "CD", "DVD", "BD", "TV", "SAT/CBL", "MPLAY", "GAME", "AUX1", "NET", "TUNER", "PHONO", "BT", "USB/IPOD",
];

/// The name shown for an input the person did not rename.
pub fn input_name(code: &str) -> &str {
    match code {
        "CD" => "CD",
        "DVD" => "DVD",
        "BD" => "Blu-ray",
        "TV" => "TV audio",
        "SAT/CBL" => "Cable/Satellite",
        "SAT" => "Satellite",
        "MPLAY" => "Media player",
        "GAME" => "Game",
        "GAME2" => "Game 2",
        "AUX1" => "AUX 1",
        "AUX2" => "AUX 2",
        "AUX" => "AUX",
        "NET" => "Network",
        "TUNER" => "Tuner",
        "HDRADIO" => "HD Radio",
        "PHONO" => "Phono",
        "BT" => "Bluetooth",
        "USB/IPOD" | "USB" => "USB",
        "8K" => "8K",
        "SERVER" => "Media server",
        "IRADIO" => "Internet radio",
        "FAVORITES" => "Favourites",
        "SPOTIFY" => "Spotify",
        "VCR" => "VCR",
        "DOCK" => "Dock",
        "V.AUX" => "V.AUX",
        other => other,
    }
}

/// The sound modes offered, and the command that chooses each.
pub const SOUND_MODES: [(&str, &str); 9] = [
    ("Auto", "AUTO"),
    ("Stereo", "STEREO"),
    ("Direct", "DIRECT"),
    ("Pure Direct", "PURE DIRECT"),
    ("Movie", "MOVIE"),
    ("Music", "MUSIC"),
    ("Game", "GAME"),
    ("Multi-channel stereo", "MCH STEREO"),
    ("Virtual", "VIRTUAL"),
];

/// The sound mode a receiver reports, as one of [`SOUND_MODES`]: it names
/// the mode it decodes now ("DOLBY ATMOS", "DTS NEURAL:X"), which the
/// person chose as Movie, Music or Auto; a decoder's mode is reported as
/// what it is closest to.
pub fn sound_mode(raw: &str) -> Option<&'static str> {
    let r = raw.trim();
    Some(match r {
        "STEREO" | "ALL ZONE STEREO" => "Stereo",
        "DIRECT" => "Direct",
        "PURE DIRECT" | "PURE" => "Pure Direct",
        "MCH STEREO" | "MULTI CH STEREO" | "7CH STEREO" | "5CH STEREO" => "Multi-channel stereo",
        "MOVIE" => "Movie",
        "MUSIC" => "Music",
        "GAME" => "Game",
        "AUTO" => "Auto",
        "VIRTUAL" => "Virtual",
        _ if r.starts_with("DOLBY")
            || r.starts_with("DTS")
            || r.starts_with("NEURAL")
            || r.starts_with("AURO") =>
        {
            "Movie"
        }
        _ if r.starts_with("MULTI CH IN") || r.starts_with("M CH IN") => "Movie",
        _ if r.ends_with("STEREO") => "Stereo",
        _ => return None,
    })
}

/// One line from a receiver, read.
#[derive(Debug, Clone, PartialEq)]
pub enum Line {
    /// The whole receiver on (`PWON`) or in standby.
    Power(bool),
    /// A zone on or off: 1 the main zone (`ZMON`), 2 and 3.
    ZonePower(u8, bool),
    /// A zone's volume on the receiver's scale (`MV505` is 50.5).
    Volume(u8, f64),
    Mute(u8, bool),
    /// A zone's input, by its code (`SICD`, `Z2TUNER`; `SOURCE` is the
    /// main zone's).
    Input(u8, String),
    /// The sound mode as the receiver names it.
    Mode(String),
    /// Whether an input is in use (`SSSODCD USE`, `SSSODDVD DEL`).
    InUse(String, bool),
    /// An input's name (`SSFUNSAT/CBL Cable box`).
    Named(String, String),
    /// Anything else (the volume's limit, surround channels, the tuner).
    Other,
}

/// The volume digits: `50`, `505` (50.5), `05`, `055`.
fn volume_digits(s: &str) -> Option<f64> {
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let v: f64 = match s.len() {
        1 | 2 => s.parse().ok()?,
        3 => {
            let whole: f64 = s.get(..2)?.parse().ok()?;
            let half = s.get(2..)?;
            whole + if half == "5" { 0.5 } else { 0.0 }
        }
        _ => return None,
    };
    // 99 is the protocol's "minimum" (−∞ dB).
    Some(if v >= 99.0 { 0.0 } else { v })
}

pub fn parse(line: &str) -> Line {
    let l = line.trim_end_matches(['\r', '\n']);
    match l {
        "PWON" => return Line::Power(true),
        "PWSTANDBY" => return Line::Power(false),
        "ZMON" => return Line::ZonePower(1, true),
        "ZMOFF" => return Line::ZonePower(1, false),
        "MUON" => return Line::Mute(1, true),
        "MUOFF" => return Line::Mute(1, false),
        _ => {}
    }
    if let Some(v) = l.strip_prefix("MV") {
        return volume_digits(v).map_or(Line::Other, |v| Line::Volume(1, v));
    }
    if let Some(s) = l.strip_prefix("SI") {
        return Line::Input(1, s.to_owned());
    }
    if let Some(s) = l.strip_prefix("MS") {
        return Line::Mode(s.to_owned());
    }
    if let Some(rest) = l.strip_prefix("SSSOD") {
        if let Some((code, state)) = rest.rsplit_once(' ') {
            return Line::InUse(code.trim().to_owned(), state.trim() == "USE");
        }
        return Line::Other;
    }
    if let Some(rest) = l.strip_prefix("SSFUN") {
        if rest.starts_with("END") {
            return Line::Other;
        }
        if let Some((code, name)) = rest.split_once(' ') {
            let name = name.trim();
            if !code.is_empty() && !name.is_empty() {
                return Line::Named(code.to_owned(), name.chars().take(40).collect());
            }
        }
        return Line::Other;
    }
    for zone in ZONES {
        let Some(rest) = l.strip_prefix(&format!("Z{zone}")) else {
            continue;
        };
        return match rest {
            "ON" => Line::ZonePower(zone, true),
            "OFF" => Line::ZonePower(zone, false),
            "MUON" => Line::Mute(zone, true),
            "MUOFF" => Line::Mute(zone, false),
            r if !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()) => {
                volume_digits(r).map_or(Line::Other, |v| Line::Volume(zone, v))
            }
            // A zone's settings (`Z2CS`, `Z2CVFL`, `Z2PS`…) are not inputs.
            r if r.starts_with("CS")
                || r.starts_with("CV")
                || r.starts_with("PS")
                || r.starts_with("SLP")
                || r.starts_with("QUICK")
                || r.starts_with("HPF")
                || r.starts_with("HDA") =>
            {
                Line::Other
            }
            r if !r.is_empty()
                && r.bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'/' || b == b'.') =>
            {
                Line::Input(zone, r.to_owned())
            }
            _ => Line::Other,
        };
    }
    Line::Other
}

/// The command for a zone's power.
pub fn power(zone: u8, on: bool) -> String {
    let z = zone_prefix(zone);
    format!("{z}{}", if on { "ON" } else { "OFF" })
}

fn zone_prefix(zone: u8) -> String {
    if zone == 1 {
        "ZM".into()
    } else {
        format!("Z{zone}")
    }
}

/// The command for a zone's volume on the receiver's scale: the main
/// zone in half steps, the others in whole ones.
pub fn volume(zone: u8, v: f64) -> String {
    let v = v.clamp(0.0, MAX_VOLUME);
    if zone == 1 {
        let halves = (v * 2.0).round() as u32;
        let whole = halves / 2;
        if halves % 2 == 1 {
            format!("MV{whole:02}5")
        } else {
            format!("MV{whole:02}")
        }
    } else {
        format!("Z{zone}{:02}", v.round() as u32)
    }
}

pub fn mute(zone: u8, muted: bool) -> String {
    let m = if muted { "MUON" } else { "MUOFF" };
    if zone == 1 {
        m.to_owned()
    } else {
        format!("Z{zone}{m}")
    }
}

pub fn input(zone: u8, code: &str) -> String {
    if zone == 1 {
        format!("SI{code}")
    } else {
        format!("Z{zone}{code}")
    }
}

/// The volume in percent, from the receiver's scale.
pub fn percent(v: f64) -> f64 {
    (v / MAX_VOLUME * 100.0).clamp(0.0, 100.0).round()
}

/// A volume in percent on the receiver's scale.
pub fn level(percent: f64) -> f64 {
    percent.clamp(0.0, 100.0) / 100.0 * MAX_VOLUME
}

/// What the session tells the device's task.
#[derive(Debug, Clone, PartialEq)]
pub enum Note {
    /// Connected; the answers to [`ASK`] follow.
    Up,
    Line(Line),
    /// The connection is gone; it is tried again.
    Down(String),
}

/// Keeps one connection to the receiver until `commands` closes: asks
/// for everything when it connects, passes every line on, writes the
/// commands it is given, and connects again after a loss.
pub async fn run(host: String, port: u16, notes: mpsc::Sender<Note>, mut commands: mpsc::Receiver<String>) {
    let mut failures = 0usize;
    loop {
        let stream = match tokio::time::timeout(CONNECT, TcpStream::connect((host.as_str(), port))).await {
            Ok(Ok(s)) => Some(s),
            Ok(Err(e)) => {
                if notes
                    .send(Note::Down(format!("its control port does not answer: {e}")))
                    .await
                    .is_err()
                {
                    return;
                }
                None
            }
            Err(_) => {
                if notes
                    .send(Note::Down("its control port does not answer".into()))
                    .await
                    .is_err()
                {
                    return;
                }
                None
            }
        };
        if let Some(s) = stream {
            failures = 0;
            keepalive(&s);
            match session(s, &notes, &mut commands).await {
                End::Closed => return,
                End::Lost(why) => {
                    if notes.send(Note::Down(why)).await.is_err() {
                        return;
                    }
                }
            }
        }
        let wait = RETRY.get(failures).copied().unwrap_or(RETRY_LAST);
        failures += 1;
        // Commands that arrive while it is away are dropped: their
        // operations end in the task, which knows the session is down.
        let until = tokio::time::Instant::now() + wait;
        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(until) => break,
                c = commands.recv() => if c.is_none() { return },
            }
        }
    }
}

/// TCP keepalive tells a receiver that was unplugged from one that is
/// quiet, without a line of the protocol.
fn keepalive(s: &TcpStream) {
    let ka = socket2::TcpKeepalive::new()
        .with_time(Duration::from_secs(60))
        .with_interval(Duration::from_secs(10));
    let sock = socket2::SockRef::from(s);
    if let Err(e) = sock.set_tcp_keepalive(&ka) {
        tracing::debug!("keepalive not set: {e}");
    }
}

enum End {
    Closed,
    Lost(String),
}

async fn session(s: TcpStream, notes: &mpsc::Sender<Note>, commands: &mut mpsc::Receiver<String>) -> End {
    let (mut rd, mut wr) = s.into_split();
    if notes.send(Note::Up).await.is_err() {
        return End::Closed;
    }
    for q in ASK {
        if let Err(e) = wr.write_all(format!("{q}\r").as_bytes()).await {
            return End::Lost(format!("the connection broke: {e}"));
        }
        tokio::time::sleep(GAP).await;
    }
    let mut buf = [0u8; 512];
    let mut line: Vec<u8> = Vec::with_capacity(MAX_LINE);
    let mut overlong = false;
    loop {
        tokio::select! {
            r = rd.read(&mut buf) => match r {
                Ok(0) => return End::Lost("the receiver closed the connection".into()),
                Err(e) => return End::Lost(format!("the connection broke: {e}")),
                Ok(n) => {
                    for b in &buf[..n] {
                        if *b == b'\r' || *b == b'\n' {
                            if !line.is_empty() && !overlong {
                                let text = String::from_utf8_lossy(&line).into_owned();
                                // Like a radio that is ahead: drop rather than wait.
                                if notes.try_send(Note::Line(parse(&text))).is_err() && notes.is_closed() {
                                    return End::Closed;
                                }
                            }
                            line.clear();
                            overlong = false;
                        } else if line.len() < MAX_LINE {
                            line.push(*b);
                        } else {
                            overlong = true;
                        }
                    }
                }
            },
            c = commands.recv() => match c {
                None => return End::Closed,
                Some(c) => {
                    if let Err(e) = wr.write_all(format!("{c}\r").as_bytes()).await {
                        return End::Lost(format!("the connection broke: {e}"));
                    }
                    tokio::time::sleep(GAP).await;
                }
            },
        }
    }
}

/// Whether a description's maker is Denon or Marantz.
pub fn is_receiver_maker(maker: &str) -> bool {
    let m = maker.to_ascii_lowercase();
    m.contains("denon") || m.contains("marantz")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines() {
        assert_eq!(parse("PWON\r"), Line::Power(true));
        assert_eq!(parse("PWSTANDBY"), Line::Power(false));
        assert_eq!(parse("ZMOFF"), Line::ZonePower(1, false));
        assert_eq!(parse("MV50"), Line::Volume(1, 50.0));
        assert_eq!(parse("MV505"), Line::Volume(1, 50.5));
        assert_eq!(parse("MV05"), Line::Volume(1, 5.0));
        assert_eq!(parse("MV99"), Line::Volume(1, 0.0));
        assert_eq!(parse("MVMAX 80"), Line::Other);
        assert_eq!(parse("MUON"), Line::Mute(1, true));
        assert_eq!(parse("SISAT/CBL"), Line::Input(1, "SAT/CBL".into()));
        assert_eq!(parse("MSDOLBY ATMOS"), Line::Mode("DOLBY ATMOS".into()));
        assert_eq!(parse("Z2ON"), Line::ZonePower(2, true));
        assert_eq!(parse("Z245"), Line::Volume(2, 45.0));
        assert_eq!(parse("Z2TUNER"), Line::Input(2, "TUNER".into()));
        assert_eq!(parse("Z3MUOFF"), Line::Mute(3, false));
        assert_eq!(parse("Z2CSST"), Line::Other);
        assert_eq!(parse("SSSODCD USE"), Line::InUse("CD".into(), true));
        assert_eq!(parse("SSSODDVD DEL"), Line::InUse("DVD".into(), false));
        assert_eq!(
            parse("SSFUNSAT/CBL Cable box"),
            Line::Named("SAT/CBL".into(), "Cable box".into())
        );
        assert_eq!(parse("SSFUNEND"), Line::Other);
        assert_eq!(parse("CVFL 50"), Line::Other);
    }

    #[test]
    fn commands() {
        assert_eq!(power(1, true), "ZMON");
        assert_eq!(power(2, false), "Z2OFF");
        assert_eq!(volume(1, 50.0), "MV50");
        assert_eq!(volume(1, 50.5), "MV505");
        assert_eq!(volume(1, 4.5), "MV045");
        assert_eq!(volume(1, 120.0), "MV98");
        assert_eq!(volume(2, 30.4), "Z230");
        assert_eq!(mute(1, true), "MUON");
        assert_eq!(mute(3, false), "Z3MUOFF");
        assert_eq!(input(1, "CD"), "SICD");
        assert_eq!(input(2, "SOURCE"), "Z2SOURCE");
        assert_eq!(percent(49.0), 50.0);
        assert_eq!(level(50.0), 49.0);
    }

    #[test]
    fn modes_and_inputs() {
        assert_eq!(sound_mode("STEREO"), Some("Stereo"));
        assert_eq!(sound_mode("DOLBY ATMOS"), Some("Movie"));
        assert_eq!(sound_mode("DTS NEURAL:X"), Some("Movie"));
        assert_eq!(sound_mode("MULTI CH STEREO"), Some("Multi-channel stereo"));
        assert_eq!(sound_mode("ROCK ARENA"), None);
        let r = Receiver::default();
        assert_eq!(r.inputs().len(), USUAL.len());
        assert_eq!(r.name_of("SAT/CBL"), "Cable/Satellite");
        let r = Receiver {
            zones: vec![2],
            inputs: vec![Input {
                code: "SAT/CBL".into(),
                name: "Cable box".into(),
            }],
        };
        assert_eq!(
            r.input_by_name("Cable box").map(|i| i.code),
            Some("SAT/CBL".into())
        );
        assert!(is_receiver_maker("Denon"));
        assert!(is_receiver_maker("Marantz Japan"));
        assert!(!is_receiver_maker("Sonos, Inc."));
    }
}
