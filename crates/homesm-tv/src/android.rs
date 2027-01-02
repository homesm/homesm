//! Android TV and Google TV: the Android TV Remote protocol v2, protobuf
//! messages each after its length (a varint), over TLS with this module's
//! client certificate (`identity.rs`).
//!
//! - **Pairing, port 6467:** a pairing request, the options (a code of six
//!   hexadecimal digits, the module as the input), the configuration; the
//!   TV then shows the code. The secret sent back is SHA-256 over the
//!   client's RSA modulus and exponent, the TV's, and the last four digits
//!   of the code as two bytes; its first byte must be the code's first two
//!   digits, which catches a mistyped code before anything is sent. The TV
//!   then knows the certificate.
//! - **The remote, port 6466:** the TV says what it is and what it allows
//!   (`remote_configure`), the module answers with what it uses (keys,
//!   power, volume, app links, pings, and the app in front); after
//!   `remote_set_active` the TV pushes its power (`remote_start`), its
//!   volume (`remote_set_volume_level`) and the app in front (in
//!   `remote_ime_key_inject`), and pings every 5 seconds, each answered.
//!   A connection on which nothing arrives for 16 seconds is dead.

use std::time::Duration;

use prost::Message;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::Instant;
use tokio_rustls::client::TlsStream;

use crate::der;
use crate::identity::Identity;
use crate::keys;
use crate::link::{Action, Info, Update};
use crate::proto::{self, PairingMessage, RemoteMessage, Status, feature};
use crate::store;
use crate::tls::{self, Expect, Seen};

/// The largest message read.
const MAX_MESSAGE: usize = 64 * 1024;
/// A connection on which nothing arrives this long is dead (the TV pings
/// every 5 s).
const IDLE: Duration = Duration::from_secs(16);
/// The time for each answer while pairing.
const PAIR_STEP: Duration = Duration::from_secs(10);
/// The time to connect and shake hands.
const CONNECT: Duration = Duration::from_secs(4);
/// The service name the pairing request carries.
const SERVICE: &str = "atvremote";
/// What the remote asks the TV for.
pub const FEATURES: i32 =
    feature::PING | feature::KEY | feature::IME | feature::POWER | feature::VOLUME | feature::APP_LINK;
/// Volume presses sent for one command, at most.
pub const MAX_STEPS: i32 = 100;

#[derive(Debug, Clone, Copy)]
pub struct Ports {
    pub remote: u16,
    pub pairing: u16,
}

impl Default for Ports {
    fn default() -> Self {
        Ports {
            remote: 6466,
            pairing: 6467,
        }
    }
}

/// A TLS connection carrying length-prefixed messages.
struct Framed {
    tls: TlsStream<TcpStream>,
    buf: Vec<u8>,
}

/// The length at the start of `buf` and the bytes it took, when complete.
fn length(buf: &[u8]) -> Result<Option<(usize, usize)>, String> {
    let mut len = 0usize;
    for i in 0..5 {
        let Some(&b) = buf.get(i) else {
            return Ok(None);
        };
        len |= ((b & 0x7f) as usize) << (7 * i);
        if b & 0x80 == 0 {
            if len > MAX_MESSAGE {
                return Err(format!("a message of {len} bytes is too long"));
            }
            return Ok(Some((i + 1, len)));
        }
    }
    Err("a malformed length".into())
}

impl Framed {
    async fn send<M: Message>(&mut self, m: &M) -> Result<(), String> {
        let b = m.encode_length_delimited_to_vec();
        self.tls
            .write_all(&b)
            .await
            .map_err(|e| format!("sending failed: {e}"))?;
        self.tls.flush().await.map_err(|e| format!("sending failed: {e}"))
    }

    /// The next whole message. Cancel-safe: what was read stays in `buf`.
    async fn recv(&mut self) -> Result<Vec<u8>, String> {
        loop {
            if let Some((head, len)) = length(&self.buf)?
                && self.buf.len() >= head + len
            {
                let msg = self.buf[head..head + len].to_vec();
                self.buf.drain(..head + len);
                return Ok(msg);
            }
            self.buf.reserve(4096);
            let n = self
                .tls
                .read_buf(&mut self.buf)
                .await
                .map_err(|e| format!("the connection failed: {e}"))?;
            if n == 0 {
                return Err("the TV closed the connection".into());
            }
        }
    }
}

async fn open_tls(host: &str, port: u16, id: &Identity, expect: Expect) -> Result<Framed, crate::ws::Fail> {
    match tls::connect(host, port, expect, Some(id), CONNECT).await {
        Ok(tls) => Ok(Framed { tls, buf: Vec::new() }),
        Err(e) if tls::refused_certificate(&e) => Err(crate::ws::Fail::Certificate),
        Err(e) if tls::refused_by_peer(&e) => Err(crate::ws::Fail::Rejected(
            "the TV no longer knows HomeSM: pair it again".into(),
        )),
        Err(e) => Err(crate::ws::Fail::Net(e)),
    }
}

/// What pairing learns of the TV.
#[derive(Debug, Clone)]
pub struct PairInfo {
    /// From its certificate's common name (`atvremote/…/<model>/<MAC>`).
    pub name: Option<String>,
    pub mac: Option<String>,
}

/// A pairing in progress: the TV shows its code.
pub struct Pairing {
    framed: Framed,
    client: (Vec<u8>, Vec<u8>),
    server: (Vec<u8>, Vec<u8>),
}

/// Why a code was not taken.
#[derive(Debug, PartialEq)]
pub enum CodeError {
    /// Not six hexadecimal digits.
    Form,
    /// It does not fit the two certificates: mistyped.
    Mismatch,
}

/// The secret for `code`, checked against its first two digits.
pub fn secret(
    client: &(Vec<u8>, Vec<u8>),
    server: &(Vec<u8>, Vec<u8>),
    code: &str,
) -> Result<[u8; 32], CodeError> {
    let code = code.trim();
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(CodeError::Form);
    }
    let byte = |i: usize| u8::from_str_radix(&code[i..i + 2], 16).map_err(|_| CodeError::Form);
    let mut h = Sha256::new();
    h.update(&client.0);
    h.update(&client.1);
    h.update(&server.0);
    h.update(&server.1);
    h.update([byte(2)?, byte(4)?]);
    let out: [u8; 32] = h.finalize().into();
    if out[0] != byte(0)? {
        return Err(CodeError::Mismatch);
    }
    Ok(out)
}

/// The name and the network address in a TV's certificate's common name,
/// whose parts are separated by `/` and end with its MAC address.
fn from_common_name(cn: &str) -> PairInfo {
    let parts: Vec<&str> = cn.split('/').collect();
    let mac = parts.last().and_then(|m| store::mac(m));
    let name = if mac.is_some() && parts.len() >= 2 {
        parts.get(parts.len() - 2).map(|n| store::name(n))
    } else {
        None
    };
    PairInfo {
        name: name.filter(|n| !n.is_empty()),
        mac,
    }
}

impl Pairing {
    async fn step(&mut self, m: PairingMessage) -> Result<PairingMessage, String> {
        self.framed.send(&m).await?;
        let raw = tokio::time::timeout(PAIR_STEP, self.framed.recv())
            .await
            .map_err(|_| "the TV did not answer".to_owned())??;
        let r = PairingMessage::decode(raw.as_slice())
            .map_err(|_| "the TV's answer cannot be read".to_owned())?;
        if r.status != Status::Ok as i32 {
            return Err(match Status::try_from(r.status) {
                Ok(Status::BadSecret) => "the TV refused the code".into(),
                Ok(Status::BadConfiguration) => "the TV refused the pairing's options".into(),
                _ => format!("the TV refused (status {})", r.status),
            });
        }
        Ok(r)
    }

    /// Connects to the pairing port and goes as far as the TV showing its code.
    pub async fn start(
        host: &str,
        port: u16,
        id: &Identity,
        name: &str,
    ) -> Result<(Pairing, PairInfo), String> {
        let (expect, slot) = Expect::learn();
        let framed = open_tls(host, port, id, expect)
            .await
            .map_err(|e| format!("No Android TV answered at {host}: {e}"))?;
        let seen: Seen = tls::seen(&slot).ok_or("the TV showed no certificate")?;
        let theirs = der::cert_info(&seen.der).ok_or("the TV's certificate cannot be read")?;
        let server = theirs.rsa.ok_or("the TV's certificate has no RSA key")?;
        let client = der::cert_info(&id.cert)
            .and_then(|c| c.rsa)
            .ok_or("this module's certificate has no RSA key")?;
        let info = theirs.cn.as_deref().map(from_common_name).unwrap_or(PairInfo {
            name: None,
            mac: None,
        });
        let mut p = Pairing {
            framed,
            client,
            server,
        };
        let hex = proto::Encoding {
            r#type: proto::EncodingType::Hexadecimal as i32,
            symbol_length: 6,
        };
        let r = p
            .step(PairingMessage {
                pairing_request: Some(proto::PairingRequest {
                    service_name: SERVICE.into(),
                    client_name: Some(name.into()),
                }),
                ..PairingMessage::ok()
            })
            .await?;
        if r.pairing_request_ack.is_none() {
            return Err("the TV did not take the pairing request".into());
        }
        let r = p
            .step(PairingMessage {
                options: Some(proto::Options {
                    input_encodings: vec![hex.clone()],
                    output_encodings: Vec::new(),
                    preferred_role: Some(proto::RoleType::Input as i32),
                }),
                ..PairingMessage::ok()
            })
            .await?;
        if r.options.is_none() {
            return Err("the TV did not answer the options".into());
        }
        let r = p
            .step(PairingMessage {
                configuration: Some(proto::Configuration {
                    encoding: hex,
                    client_role: proto::RoleType::Input as i32,
                }),
                ..PairingMessage::ok()
            })
            .await?;
        if r.configuration_ack.is_none() {
            return Err("the TV did not take the configuration".into());
        }
        Ok((p, info))
    }

    /// The secret for a code the person typed, checked here first.
    pub fn check(&self, code: &str) -> Result<[u8; 32], CodeError> {
        secret(&self.client, &self.server, code)
    }

    /// Sends the secret; the TV answers when it takes it.
    pub async fn finish(mut self, secret: [u8; 32]) -> Result<(), String> {
        let r = self
            .step(PairingMessage {
                secret: Some(proto::Secret {
                    secret: secret.to_vec(),
                }),
                ..PairingMessage::ok()
            })
            .await?;
        if r.secret_ack.is_none() {
            return Err("the TV did not confirm the code".into());
        }
        let _ = self.framed.tls.shutdown().await;
        Ok(())
    }
}

/// An open remote.
pub struct Link {
    framed: Framed,
    last: Instant,
}

/// Opens the remote.
pub async fn open(host: &str, port: u16, id: &Identity, expect: Expect) -> Result<Link, crate::ws::Fail> {
    let framed = open_tls(host, port, id, expect).await?;
    Ok(Link {
        framed,
        last: Instant::now(),
    })
}

impl Link {
    async fn send_msg(&mut self, m: RemoteMessage) -> Result<(), String> {
        self.framed.send(&m).await
    }

    /// The next things the TV reported; what it asks (its configuration,
    /// pings) is answered on the way. Cancel-safe.
    pub async fn next(&mut self) -> Result<Vec<Update>, String> {
        loop {
            let raw = match tokio::time::timeout_at(self.last + IDLE, self.framed.recv()).await {
                Ok(r) => r?,
                Err(_) => return Err(format!("nothing arrived for {} s", IDLE.as_secs())),
            };
            self.last = Instant::now();
            let Ok(m) = RemoteMessage::decode(raw.as_slice()) else {
                continue;
            };
            let mut out = Vec::new();
            if let Some(c) = m.remote_configure {
                self.send_msg(RemoteMessage {
                    remote_configure: Some(proto::RemoteConfigure {
                        code1: FEATURES & c.code1,
                        device_info: Some(proto::RemoteDeviceInfo {
                            unknown1: 1,
                            unknown2: "1".into(),
                            package_name: SERVICE.into(),
                            app_version: "1.0.0".into(),
                            ..Default::default()
                        }),
                    }),
                    ..Default::default()
                })
                .await?;
                if let Some(d) = c.device_info {
                    let some = |s: &str| Some(store::name(s)).filter(|s| !s.is_empty());
                    out.push(Update::Info(Info {
                        maker: some(&d.vendor),
                        model: some(&d.model),
                        software: None,
                        macs: Vec::new(),
                    }));
                }
            }
            if m.remote_set_active.is_some() {
                self.send_msg(RemoteMessage {
                    remote_set_active: Some(proto::RemoteSetActive { active: FEATURES }),
                    ..Default::default()
                })
                .await?;
            }
            if let Some(p) = m.remote_ping_request {
                self.send_msg(RemoteMessage {
                    remote_ping_response: Some(proto::RemotePingResponse { val1: p.val1 }),
                    ..Default::default()
                })
                .await?;
            }
            if let Some(s) = m.remote_start {
                out.push(Update::Power(s.started));
            }
            if let Some(v) = m.remote_set_volume_level
                && v.volume_max > 0
            {
                let pct = (v.volume_level.min(v.volume_max) as f64 * 100.0 / v.volume_max as f64).round();
                out.push(Update::VolumeSteps(v.volume_max));
                out.push(Update::Volume(pct));
                out.push(Update::Muted(v.volume_muted));
            }
            if let Some(i) = m.remote_ime_key_inject.and_then(|i| i.app_info) {
                let p = i.app_package;
                if !p.is_empty() && p.len() <= 128 {
                    out.push(Update::App(Some(p)));
                }
            }
            if let Some(e) = m.remote_error {
                tracing::debug!("the TV reports an error ({})", e.value);
            }
            if !out.is_empty() {
                return Ok(out);
            }
        }
    }

    async fn key(&mut self, code: u32) -> Result<(), String> {
        self.send_msg(RemoteMessage {
            remote_key_inject: Some(proto::RemoteKeyInject {
                key_code: code as i32,
                direction: proto::Direction::Short as i32,
            }),
            ..Default::default()
        })
        .await
    }

    /// Sends an action. The TV answers none of them: what follows is seen
    /// in what it pushes.
    pub async fn send(&mut self, a: &Action) -> Result<(), String> {
        use keys::android as k;
        match a {
            Action::Key(name) => {
                let code = keys::android(name).ok_or_else(|| format!("the TV has no key {name}"))?;
                self.key(code).await
            }
            Action::PowerOff | Action::PowerOn => self.key(k::POWER).await,
            Action::VolumeSteps(n) => {
                let code = if *n > 0 { k::VOLUME_UP } else { k::VOLUME_DOWN };
                for _ in 0..n.unsigned_abs().min(MAX_STEPS as u32) {
                    self.key(code).await?;
                }
                Ok(())
            }
            Action::Mute(_) => self.key(k::VOLUME_MUTE).await,
            Action::Play => self.key(k::MEDIA_PLAY).await,
            Action::Pause => self.key(k::MEDIA_PAUSE).await,
            Action::Stop => self.key(k::MEDIA_STOP).await,
            Action::Launch(app) => {
                let link = if app.id.contains("://") {
                    app.id.clone()
                } else {
                    format!("market://launch?id={}", app.id)
                };
                self.send_msg(RemoteMessage {
                    remote_app_link_launch_request: Some(proto::RemoteAppLinkLaunchRequest {
                        app_link: link,
                    }),
                    ..Default::default()
                })
                .await
            }
            Action::SetVolume(_) | Action::Input(_) => Err("not on this TV".into()),
        }
    }

    pub async fn close(mut self) {
        let _ = self.framed.tls.shutdown().await;
    }
}

/// Well-known apps on Android TVs: their packages and names, offered to
/// open from the start. Apps seen in front are added as they appear.
pub const KNOWN_APPS: &[(&str, &str)] = &[
    ("com.google.android.youtube.tv", "YouTube"),
    ("com.netflix.ninja", "Netflix"),
    ("com.amazon.amazonvideo.livingroom", "Prime Video"),
    ("com.disney.disneyplus", "Disney+"),
    ("com.spotify.tv.android", "Spotify"),
    ("com.plexapp.android", "Plex"),
    ("org.xbmc.kodi", "Kodi"),
    ("com.google.android.youtube.tvmusic", "YouTube Music"),
    ("com.apple.atve.androidtv.appletv", "Apple TV"),
    ("tv.twitch.android.app", "Twitch"),
];

/// Packages that are the TV's own screens, not apps: the home screen and
/// the settings. The value `app` is no value while they are in front.
pub fn is_system(package: &str) -> bool {
    matches!(
        package,
        "com.google.android.apps.tv.launcherx"
            | "com.google.android.tvlauncher"
            | "com.google.android.leanbacklauncher"
            | "com.android.tv.settings"
            | "com.google.android.tvrecommendations"
    ) || package.ends_with(".launcher")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn broken_lengths_and_names_are_refused() {
        use crate::broken_tests::broken;
        broken::bytes("length", &[&[8u8, 1][..], &[200, 1], &[0xff; 6]], 40_000, |b| {
            if let Ok(Some((head, len))) = length(b) {
                assert!(head <= 5 && len <= MAX_MESSAGE);
            }
        });
        let seeds = ["atvremote/darcy/darcy/SHIELD €/AA:BB:CC:DD:EE:FF", "/"];
        broken::text("common name", &seeds, 20_000, |t| {
            from_common_name(t);
        });
    }

    #[test]
    fn lengths() {
        assert_eq!(length(&[]).unwrap(), None);
        assert_eq!(length(&[5, 1, 2]).unwrap(), Some((1, 5)));
        assert_eq!(length(&[0x80]).unwrap(), None, "incomplete");
        assert_eq!(length(&[0xac, 0x02]).unwrap(), Some((2, 300)));
        assert!(length(&[0x80, 0x80, 0x80, 0x80, 0x80, 0x01]).is_err());
        assert!(length(&[0x81, 0x80, 0x10]).is_err(), "over 64 KiB");
    }

    /// The secret as the protocol computes it, and a code that does not fit.
    #[test]
    fn secrets() {
        let client = (vec![0xc1; 256], vec![1, 0, 1]);
        let server = (vec![0x5e; 256], vec![1, 0, 1]);
        let mut h = Sha256::new();
        h.update(&client.0);
        h.update(&client.1);
        h.update(&server.0);
        h.update(&server.1);
        h.update([0xab, 0xcd]);
        let want: [u8; 32] = h.finalize().into();
        let code = format!("{:02X}ABCD", want[0]);
        assert_eq!(secret(&client, &server, &code).unwrap(), want);
        assert_eq!(secret(&client, &server, &code.to_lowercase()).unwrap(), want);
        let wrong = format!("{:02X}ABCD", want[0].wrapping_add(1));
        assert_eq!(secret(&client, &server, &wrong), Err(CodeError::Mismatch));
        assert_eq!(secret(&client, &server, "12345"), Err(CodeError::Form));
        assert_eq!(secret(&client, &server, "12345G"), Err(CodeError::Form));
    }

    #[test]
    fn common_names() {
        let i = from_common_name("atvremote/sabrina/sabrina/Chromecast/F4:F5:D8:B2:A9:13");
        assert_eq!(i.mac.as_deref(), Some("f4:f5:d8:b2:a9:13"));
        assert_eq!(i.name.as_deref(), Some("Chromecast"));
        let i = from_common_name("Living room TV");
        assert!(i.mac.is_none() && i.name.is_none());
        assert!(is_system("com.google.android.apps.tv.launcherx"));
        assert!(!is_system("com.netflix.ninja"));
    }
}
