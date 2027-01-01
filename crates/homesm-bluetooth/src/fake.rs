//! The simulated radio, for development and tests on a machine without
//! Bluetooth: every 2 s it "hears" a few made-up devices of each family,
//! their readings drifting a little. The Govee thermometer is heard only
//! while the module scans actively, as the real one answers only then.

use std::time::Duration;

use tokio::sync::mpsc;

use crate::adv::{Addr, Advert};
use crate::decode::{Beacon, parse_key};
use crate::radio::{Ctl, Note, State};
use crate::{bthome, ibeacon, switchbot, xiaomi};

/// The made-up devices' addresses and keys, also used by the tests.
pub const BTHOME: Addr = [0x54, 0x48, 0xE6, 0x8F, 0x80, 0xA5];
pub const BTHOME_KEYED: Addr = [0x54, 0x48, 0xE6, 0x8F, 0x80, 0xA6];
pub const BTHOME_KEY: &str = "231d39c1d7cc1ab1aee224cd096db932";
pub const XIAOMI: Addr = [0xA4, 0xC1, 0x38, 0x56, 0x53, 0x84];
pub const XIAOMI_KEY: &str = "b2d46f0b4ed6c1b7ad38ec8bf5ac07f4";
pub const RUUVI: Addr = [0xCB, 0xB8, 0x33, 0x4C, 0x88, 0x4F];
pub const GOVEE: Addr = [0xA4, 0xC1, 0x38, 0x1A, 0x2B, 0x3C];
pub const SWITCHBOT_METER: Addr = [0xDA, 0x2C, 0x1E, 0xB1, 0x86, 0x41];
pub const SWITCHBOT_CONTACT: Addr = [0xE7, 0x20, 0x31, 0x42, 0x53, 0x64];
pub const SWITCHBOT_BOT: Addr = [0xFD, 0x60, 0x30, 0x55, 0x92, 0x57];
pub const PHONE: Addr = [0x5E, 0x11, 0x22, 0x33, 0x44, 0x55];
pub const BEACON: Beacon = Beacon {
    uuid: [
        0xE2, 0xC5, 0x6D, 0xB5, 0xDF, 0xFB, 0x48, 0xD2, 0xB0, 0x60, 0xD0, 0xF5, 0xA7, 0x10, 0x96, 0xE0,
    ],
    major: 1,
    minor: 258,
};
/// A tag that changes its address now and then.
pub const BEACON_ADDRS: [Addr; 2] = [
    [0x7A, 0x00, 0x00, 0x00, 0x00, 0x01],
    [0x7A, 0x00, 0x00, 0x00, 0x00, 0x02],
];

const EVERY: Duration = Duration::from_secs(2);

pub async fn run(notes: mpsc::Sender<Note>, mut ctl: mpsc::Receiver<Ctl>) {
    let mut active = false;
    let state = |active| {
        Note::State(State::Listening {
            adapter: "simulated".into(),
            passive: true,
            active,
        })
    };
    if notes.send(state(active)).await.is_err() {
        return;
    }
    let mut tick = tokio::time::interval(EVERY);
    let mut n: u32 = 0;
    loop {
        tokio::select! {
            c = ctl.recv() => match c {
                Some(Ctl::Active(a)) => {
                    if a != active {
                        active = a;
                        if notes.send(state(active)).await.is_err() {
                            return;
                        }
                    }
                }
                None => return,
            },
            _ = tick.tick() => {
                n = n.wrapping_add(1);
                for adv in adverts(n, active) {
                    // Like a radio that is ahead: drop rather than wait.
                    let _ = notes.try_send(Note::Heard(adv));
                }
            }
        }
    }
}

fn with_service(address: Addr, uuid: u16, data: Vec<u8>, rssi: i16) -> Advert {
    Advert {
        address,
        name: None,
        rssi: Some(rssi),
        manufacturer: None,
        service: Some(vec![(uuid, data)]),
    }
}

fn with_manufacturer(address: Addr, company: u16, data: Vec<u8>, rssi: i16) -> Advert {
    Advert {
        address,
        name: None,
        rssi: Some(rssi),
        manufacturer: Some(vec![(company, data)]),
        service: None,
    }
}

/// What is heard at the n-th tick.
pub fn adverts(n: u32, active: bool) -> Vec<Advert> {
    let drift = f64::from(n % 20) / 10.0;
    let t = (2150.0 + drift * 10.0) as i16;
    let mut out = Vec::new();
    // A BTHome thermometer: temperature, humidity, battery, a packet id.
    let mut obj = vec![0x00, (n % 256) as u8, 0x01, 0x5F, 0x02];
    obj.extend_from_slice(&t.to_le_bytes());
    obj.extend_from_slice(&[0x03, 0x2C, 0x11]);
    let mut a = with_service(
        BTHOME,
        bthome::UUID_V2,
        bthome::build_v2(&BTHOME, &obj, None, false),
        -61,
    );
    a.name = Some("ATC_8F80A5".into());
    out.push(a);
    // An encrypted BTHome door sensor that also has a button.
    if let Some(key) = parse_key(BTHOME_KEY) {
        let open = u8::from(n % 10 < 5);
        let mut obj = vec![0x01, 0x50, 0x1A, open];
        if n.is_multiple_of(3) {
            obj.extend_from_slice(&[0x3A, 0x01]);
        }
        let data = bthome::build_v2(&BTHOME_KEYED, &obj, Some((&key, 1000 + n)), true);
        out.push(with_service(BTHOME_KEYED, bthome::UUID_V2, data, -70));
    }
    // An encrypted Xiaomi LYWSD03MMC.
    if let Some(key) = parse_key(XIAOMI_KEY) {
        let mut obj = vec![0x0D, 0x10, 0x04];
        obj.extend_from_slice(&(t / 10).to_le_bytes());
        obj.extend_from_slice(&480u16.to_le_bytes());
        out.push(with_service(
            XIAOMI,
            xiaomi::UUID,
            xiaomi::build(&XIAOMI, 0x055B, (n % 256) as u8, &obj, Some((&key, n / 256))),
            -66,
        ));
    }
    // A RuuviTag, format 5.
    let mut r = vec![0x05];
    r.extend_from_slice(&((t as i32 * 2) as i16).to_be_bytes());
    r.extend_from_slice(&[
        0x53, 0x94, 0xC3, 0x7C, 0, 4, 0xFF, 0xFC, 4, 0x0C, 0xAC, 0x36, 0x42,
    ]);
    r.extend_from_slice(&((n % 65535) as u16).to_be_bytes());
    r.extend_from_slice(&RUUVI);
    out.push(with_manufacturer(RUUVI, crate::ruuvi::COMPANY, r, -74));
    // An iBeacon tag, its address changing every 30 ticks.
    let addr = BEACON_ADDRS[(n / 30 % 2) as usize];
    out.push(with_manufacturer(
        addr,
        ibeacon::COMPANY,
        ibeacon::build(&BEACON, -59),
        -65 - (n % 5) as i16 * 4,
    ));
    // A Govee H5075, which answers active scans only.
    if active {
        let mut g = with_manufacturer(GOVEE, 0xEC88, vec![0x00, 0x03, 0x1D, 0x3A, 0x64, 0x00], -80);
        g.name = Some("GVH5075_2B3C".into());
        out.push(g);
    }
    // SwitchBot: a Meter whose readings are in every advertisement and
    // its battery in the scan response; a contact sensor and a Bot heard
    // only in their scan responses.
    let whole = 0x80 | (21 + (n % 3)) as u8;
    let mut mfr = SWITCHBOT_METER.to_vec();
    mfr.extend_from_slice(&[(n % 256) as u8, 0x03, 0x05, whole, 0x2C]);
    let mut m = with_manufacturer(SWITCHBOT_METER, switchbot::COMPANY, mfr, -63);
    if active {
        m.service = Some(vec![(switchbot::UUID, vec![b'T', 0x00, 0x5A, 0x05, whole, 0x2C])]);
    }
    out.push(m);
    if active {
        let open = if n % 10 < 5 { 0x02 } else { 0x00 };
        let svc = vec![b'd', 0x00, 0x46, open, 0, 0, 0, 0, 0x01];
        out.push(with_service(SWITCHBOT_CONTACT, switchbot::UUID, svc, -68));
        out.push(with_service(
            SWITCHBOT_BOT,
            switchbot::UUID_OLD,
            vec![b'H', 0x90, 0xD9],
            -72,
        ));
    }
    // A phone: nothing this module reads.
    out.push(with_manufacturer(
        PHONE,
        0x004C,
        vec![0x10, 0x05, 0x03, 0x1C],
        -55,
    ));
    out
}
