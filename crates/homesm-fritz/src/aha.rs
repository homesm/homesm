//! AHA-HTTP, the FRITZ!Box's interface to its smart home (AVM, "AHA-HTTP-
//! Interface"): a session from `/login_sid.lua?version=2`, then
//! `/webservices/homeautoswitch.lua` with the session's id: the whole device
//! list in one request (`getdevicelistinfos`), and one request per command.
//! The box pushes nothing to a client.

use std::time::Duration;

use homesm_modkit::local::{self, Call, Target};

use crate::auth;
use crate::tr064::Fail;
use crate::xml::{self, Node};

/// The largest device list read: a box with 64 devices sends some 60 KiB.
pub const MAX_LIST: usize = 256 * 1024;
const MAX_ANSWER: usize = 16 * 1024;
pub const TIMEOUT: Duration = Duration::from_secs(6);
/// Devices read from a list at most; the box itself takes 64 DECT devices.
pub const MAX_DEVICES: usize = 64;
/// Buttons kept per device: the FRITZ!DECT 440 has four.
const MAX_BUTTONS: usize = 8;
/// A session id the box gives when it refuses one.
const NO_SID: &str = "0000000000000000";
const MAX_NAME: usize = 60;

/// What the box gave for a sign-in.
#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    pub sid: String,
    /// The user may use the smart home (`HomeAuto`).
    pub smart_home: bool,
}

/// What `login_sid.lua` says.
struct Info {
    sid: String,
    challenge: String,
    block: u64,
    smart_home: bool,
}

fn info(doc: &str) -> Result<Info, Fail> {
    let root = xml::parse(doc).map_err(|e| Fail::Other(format!("the sign-in answer: {e}")))?;
    if root.name != "SessionInfo" {
        return Err(Fail::Missing("the box has no smart home sign-in".into()));
    }
    // Rights are pairs of a Name and an Access, side by side.
    let mut smart_home = false;
    if let Some(r) = root.child("Rights") {
        let mut last = "";
        for c in &r.children {
            match c.name.as_str() {
                "Name" => last = c.text.as_str(),
                "Access" if last == "HomeAuto" => smart_home = c.text.trim() != "0",
                _ => {}
            }
        }
    }
    Ok(Info {
        sid: root.text_of("SID").unwrap_or(NO_SID).trim().to_owned(),
        challenge: root.text_of("Challenge").unwrap_or_default().trim().to_owned(),
        block: root.number("BlockTime").unwrap_or(0.0).max(0.0) as u64,
        smart_home,
    })
}

async fn get(target: &Target, path: &str, limit: usize) -> Result<local::Answer, Fail> {
    local::send(target, &Call::get(path, limit).timeout(TIMEOUT))
        .await
        .map_err(|e| Fail::Unreachable(e.to_string()))
}

/// Signs in: the challenge, the response (PBKDF2 where the box asks for it,
/// MD5 otherwise), the session.
pub async fn login(target: &Target, user: &str, password: &str) -> Result<Session, Fail> {
    let a = get(target, "/login_sid.lua?version=2", MAX_ANSWER).await?;
    if a.status == 404 {
        return Err(Fail::Missing("the box has no smart home sign-in".into()));
    }
    let first = info(&a.text())?;
    if first.block > 0 {
        return Err(Fail::Refused(format!(
            "the FRITZ!Box refuses sign-ins for {} seconds after a wrong password",
            first.block
        )));
    }
    let response = if first.challenge.starts_with("2$") {
        auth::pbkdf2_response(&first.challenge, password)
            .ok_or_else(|| Fail::Other("the box's sign-in challenge cannot be read".into()))?
    } else {
        auth::md5_response(&first.challenge, password)
    };
    let body = format!(
        "username={}&response={}",
        homesm_modkit::https::encode_component(user),
        homesm_modkit::https::encode_component(&response)
    );
    let a = local::send(
        target,
        &Call::post("/login_sid.lua?version=2", MAX_ANSWER)
            .body("application/x-www-form-urlencoded", body.into_bytes())
            .timeout(TIMEOUT),
    )
    .await
    .map_err(|e| Fail::Unreachable(e.to_string()))?;
    let done = info(&a.text())?;
    if done.sid == NO_SID || done.sid.is_empty() {
        return Err(Fail::Refused(
            "the FRITZ!Box refused the user name or password".into(),
        ));
    }
    if !done.sid.chars().all(|c| c.is_ascii_hexdigit()) || done.sid.len() > 32 {
        return Err(Fail::Other("the box gave a session it cannot have".into()));
    }
    Ok(Session {
        sid: done.sid,
        smart_home: done.smart_home,
    })
}

/// A request to `homeautoswitch.lua`. A session the box no longer knows is
/// [`Fail::Session`]: the caller signs in again.
pub async fn switch(
    target: &Target,
    sid: &str,
    cmd: &str,
    ain: Option<&str>,
    extra: &[(&str, String)],
    limit: usize,
) -> Result<String, Fail> {
    let mut path = format!("/webservices/homeautoswitch.lua?switchcmd={cmd}&sid={sid}");
    if let Some(a) = ain {
        path.push_str(&format!("&ain={}", homesm_modkit::https::encode_component(a)));
    }
    for (k, v) in extra {
        path.push_str(&format!("&{k}={}", homesm_modkit::https::encode_component(v)));
    }
    let a = get(target, &path, limit).await?;
    match a.status {
        200 => Ok(a.text()),
        403 => Err(Fail::Session),
        400 => Err(Fail::Other(format!(
            "the FRITZ!Box did not take {cmd} (HTTP 400)"
        ))),
        500 => Err(Fail::Other(format!(
            "the FRITZ!Box could not do {cmd} (HTTP 500): the device may be out of reach"
        ))),
        s => Err(Fail::Other(format!("the FRITZ!Box answered HTTP {s}"))),
    }
}

/// The function bits of a device (`functionbitmask`).
pub mod bit {
    pub const LIGHT: u32 = 1 << 2;
    pub const ALARM: u32 = 1 << 4;
    pub const BUTTON: u32 = 1 << 5;
    pub const RADIATOR: u32 = 1 << 6;
    pub const ENERGY: u32 = 1 << 7;
    pub const TEMPERATURE: u32 = 1 << 8;
    pub const SOCKET: u32 = 1 << 9;
    pub const SWITCHABLE: u32 = 1 << 15;
    pub const LEVEL: u32 = 1 << 16;
    pub const BLIND: u32 = 1 << 18;
    pub const HUMIDITY: u32 = 1 << 20;
}

/// A radiator valve's state (`hkr`): temperatures in half degrees, 253 off,
/// 254 on.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Hkr {
    pub tist: Option<u32>,
    pub tsoll: Option<u32>,
    pub komfort: Option<u32>,
    pub window_open: Option<bool>,
}

/// A button of a remote.
#[derive(Debug, Clone, PartialEq)]
pub struct Button {
    pub identifier: String,
    pub name: String,
    /// When it was last pressed, seconds since 1970.
    pub last: Option<i64>,
}

/// One device of the list. Values the box leaves empty (a device out of
/// reach) are `None`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AhaDevice {
    pub ain: String,
    pub bits: u32,
    pub firmware: String,
    pub product: String,
    pub maker: String,
    pub present: bool,
    pub name: String,
    pub switch_on: Option<bool>,
    pub simple_on: Option<bool>,
    pub power_w: Option<f64>,
    pub voltage_v: Option<f64>,
    pub energy_wh: Option<f64>,
    pub temperature: Option<f64>,
    pub humidity: Option<f64>,
    pub battery: Option<f64>,
    pub battery_low: Option<bool>,
    pub hkr: Option<Hkr>,
    pub buttons: Vec<Button>,
    /// `levelpercentage`: a lamp's brightness, a blind's share closed.
    pub level: Option<f64>,
    pub alert: Option<bool>,
}

#[cfg(test)]
impl AhaDevice {
    pub fn has(&self, b: u32) -> bool {
        self.bits & b != 0
    }
}

fn num(n: &Node, name: &str) -> Option<f64> {
    n.number(name).filter(|v| v.is_finite())
}

fn flag(n: &Node, name: &str) -> Option<bool> {
    match n.text_of(name)?.trim() {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

fn whole(n: &Node, name: &str) -> Option<u32> {
    num(n, name)
        .filter(|v| *v >= 0.0 && *v <= 255.0)
        .map(|v| v as u32)
}

fn device(d: &Node) -> Option<AhaDevice> {
    let ain = xml::cut(d.attr("identifier")?, 32);
    if ain.is_empty() {
        return None;
    }
    let bits = d.attr("functionbitmask")?.trim().parse().ok()?;
    let mut dev = AhaDevice {
        ain,
        bits,
        firmware: xml::cut(d.attr("fwversion").unwrap_or_default(), 32),
        product: xml::cut(d.attr("productname").unwrap_or_default(), MAX_NAME),
        maker: xml::cut(d.attr("manufacturer").unwrap_or_default(), MAX_NAME),
        present: flag(d, "present").unwrap_or(false),
        name: xml::cut(d.text_of("name").unwrap_or_default(), MAX_NAME),
        battery: num(d, "battery").filter(|v| (0.0..=100.0).contains(v)),
        battery_low: flag(d, "batterylow"),
        ..AhaDevice::default()
    };
    if let Some(s) = d.child("switch") {
        dev.switch_on = flag(s, "state");
    }
    if let Some(s) = d.child("simpleonoff") {
        dev.simple_on = flag(s, "state");
    }
    if let Some(p) = d.child("powermeter") {
        dev.power_w = num(p, "power").map(|v| v / 1000.0);
        dev.voltage_v = num(p, "voltage").map(|v| v / 1000.0);
        dev.energy_wh = num(p, "energy").filter(|v| *v >= 0.0);
    }
    if let Some(t) = d.child("temperature") {
        dev.temperature = num(t, "celsius").map(|v| v / 10.0);
    }
    if let Some(h) = d.child("humidity") {
        dev.humidity = num(h, "rel_humidity").filter(|v| (0.0..=100.0).contains(v));
    }
    if let Some(h) = d.child("hkr") {
        dev.hkr = Some(Hkr {
            tist: whole(h, "tist"),
            tsoll: whole(h, "tsoll"),
            komfort: whole(h, "komfort"),
            window_open: flag(h, "windowopenactiv"),
        });
        if dev.battery.is_none() {
            dev.battery = num(h, "battery").filter(|v| (0.0..=100.0).contains(v));
        }
        if dev.battery_low.is_none() {
            dev.battery_low = flag(h, "batterylow");
        }
    }
    if let Some(l) = d.child("levelcontrol") {
        dev.level = num(l, "levelpercentage").filter(|v| (0.0..=100.0).contains(v));
    }
    if let Some(a) = d.child("alert") {
        dev.alert = flag(a, "state");
    }
    for b in d.all("button").take(MAX_BUTTONS) {
        let Some(identifier) = b.attr("identifier") else {
            continue;
        };
        dev.buttons.push(Button {
            identifier: xml::cut(identifier, 40),
            name: xml::cut(b.text_of("name").unwrap_or_default(), MAX_NAME),
            last: num(b, "lastpressedtimestamp")
                .filter(|v| *v > 0.0)
                .map(|v| v as i64),
        });
    }
    Some(dev)
}

/// The devices of `getdevicelistinfos`; groups are left out.
pub fn devices(doc: &str) -> Result<Vec<AhaDevice>, String> {
    let root = xml::parse(doc)?;
    if root.name != "devicelist" {
        return Err("not a device list".into());
    }
    Ok(root.all("device").filter_map(device).take(MAX_DEVICES).collect())
}

/// A radiator valve's half degrees as °C, or `None` for off, on and
/// anything out of range.
pub fn celsius(half: u32) -> Option<f64> {
    (16..=56).contains(&half).then(|| f64::from(half) / 2.0)
}

/// `sethkrtsoll`'s value for a temperature: half degrees, 8–28 °C.
pub fn half_degrees(c: f64) -> u32 {
    (c * 2.0).round().clamp(16.0, 56.0) as u32
}

/// `tsoll` of a valve that is off; 254 is fully open, which heats.
pub const HKR_OFF: u32 = 253;

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn the_device_list_is_read() {
        let d = devices(include_str!("../tests/fixtures/devicelist.xml")).unwrap();
        assert_eq!(d.len(), 7, "the group is left out");
        let plug = &d[0];
        assert_eq!(plug.ain, "08761 0114116");
        assert!(plug.has(bit::SOCKET) && plug.has(bit::ENERGY) && plug.has(bit::TEMPERATURE));
        assert_eq!(plug.switch_on, Some(true));
        assert_eq!(plug.power_w, Some(1.673));
        assert_eq!(plug.voltage_v, Some(230.051));
        assert_eq!(plug.energy_wh, Some(5182.0));
        assert_eq!(plug.temperature, Some(22.5));
        let valve = &d[1];
        assert!(valve.has(bit::RADIATOR));
        let h = valve.hkr.clone().unwrap();
        assert_eq!(
            (h.tist, h.tsoll, h.komfort, h.window_open),
            (Some(42), Some(44), Some(42), Some(false))
        );
        assert_eq!(valve.battery, Some(70.0));
        let buttons = &d[2];
        assert_eq!(buttons.buttons.len(), 4);
        assert_eq!(buttons.buttons[0].last, Some(1_608_557_681));
        assert_eq!(buttons.buttons[2].last, None);
        assert_eq!(buttons.humidity, Some(43.0));
        let blind = &d[3];
        assert!(blind.has(bit::BLIND));
        assert_eq!(blind.level, Some(25.0));
        let lamp = &d[4];
        assert!(lamp.has(bit::LIGHT));
        assert_eq!((lamp.simple_on, lamp.level), (Some(false), Some(10.0)));
        assert_eq!(d[5].alert, Some(false));
        let away = &d[6];
        assert!(!away.present);
        assert_eq!(
            (away.switch_on, away.power_w, away.temperature),
            (None, None, None)
        );
        assert!(devices("<other/>").is_err());
    }

    #[test]
    fn half_degrees_both_ways() {
        assert_eq!(celsius(44), Some(22.0));
        assert_eq!(celsius(253), None);
        assert_eq!(celsius(8), None);
        assert_eq!(half_degrees(21.5), 43);
        assert_eq!(half_degrees(4.0), 16);
        assert_eq!(half_degrees(35.0), 56);
    }

    #[test]
    fn session_info_and_rights() {
        let doc = r#"<?xml version="1.0" encoding="utf-8"?><SessionInfo><SID>0000000000000000</SID>
            <Challenge>2$10000$5A1711$2000$5A1722</Challenge><BlockTime>0</BlockTime><Rights></Rights>
            <Users><User last="1">fritz3456</User></Users></SessionInfo>"#;
        let i = info(doc).unwrap();
        assert_eq!(i.sid, NO_SID);
        assert!(i.challenge.starts_with("2$"));
        assert!(!i.smart_home);
        let doc = r#"<SessionInfo><SID>9b8e2a9ab5e3e1a7</SID><Challenge>x</Challenge><BlockTime>0</BlockTime>
            <Rights><Name>Dial</Name><Access>2</Access><Name>HomeAuto</Name><Access>2</Access></Rights></SessionInfo>"#;
        let i = info(doc).unwrap();
        assert_eq!(i.sid, "9b8e2a9ab5e3e1a7");
        assert!(i.smart_home);
    }
}
