//! BlueZ on the D-Bus system bus: the module hears advertisements through
//! BlueZ, which owns the adapter, and never opens the radio itself.
//!
//! Where BlueZ offers its advertisement monitor (`org.bluez.Advertisement-
//! MonitorManager1` on the adapter), the module registers one monitor whose
//! patterns match the families it reads; BlueZ then scans passively and
//! makes device objects only for advertisements that match. Otherwise the
//! module starts discovery for Bluetooth LE with duplicates reported, which
//! scans actively all the time. Either way the data arrives as BlueZ's
//! device objects and their changes; nothing is polled.

use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::mpsc;
use zbus::message::Type as MsgType;
use zbus::{
    Connection, MatchRule, Message, MessageStream, ObjectPath, OwnedObjectPath, OwnedVariant, Variant,
};

use crate::adv::{self, Addr, Advert, MAX_BYTES, MAX_ENTRIES, MAX_NAME};
use crate::radio::{Ctl, Note, State};
use crate::{bthome, ibeacon, ruuvi, switchbot, xiaomi};

const BLUEZ: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const MONITOR_MANAGER: &str = "org.bluez.AdvertisementMonitorManager1";
const APP: &str = "/org/homesm/bluetooth";
const MONITOR: &str = "/org/homesm/bluetooth/m0";
/// Signals queued for this module by the D-Bus library, per stream.
const SIGNAL_QUEUE: usize = 256;
/// How long BlueZ has to activate the monitor once it is registered.
const ACTIVATE_WAIT: Duration = Duration::from_secs(5);
/// A device not heard for this long is reported lost by the monitor
/// (BlueZ's RSSILowTimeout, at most 300 s).
pub const LOST_AFTER_S: u16 = 120;
/// How long to wait before connecting to the system bus again.
const RECONNECT: [u64; 3] = [5, 30, 60];

/// Notes dropped because the module was behind.
static DROPPED: AtomicU64 = AtomicU64::new(0);

/// The advertisement data this module reads, as BlueZ's "or" patterns:
/// (position, AD type, bytes). 0x16 is service data with a 16-bit UUID,
/// 0xFF manufacturer data; both start with the id, least significant byte
/// first.
fn patterns() -> Vec<(u8, u8, Vec<u8>)> {
    let svc = |u: u16| (0u8, 0x16u8, u.to_le_bytes().to_vec());
    let mfr = |c: u16, more: &[u8]| {
        let mut b = c.to_le_bytes().to_vec();
        b.extend_from_slice(more);
        (0u8, 0xFFu8, b)
    };
    vec![
        svc(bthome::UUID_V2),
        svc(bthome::UUID_V1),
        svc(bthome::UUID_V1_ENCRYPTED),
        svc(xiaomi::UUID),
        mfr(ibeacon::COMPANY, &[0x02, 0x15]),
        mfr(ruuvi::COMPANY, &[]),
        mfr(0xEC88, &[]),
        mfr(0x8801, &[]),
        mfr(0x0001, &[]),
        svc(switchbot::UUID),
        svc(switchbot::UUID_OLD),
        mfr(switchbot::COMPANY, &[]),
    ]
}

enum MonitorEvent {
    Activated,
    Released,
    Found(Addr),
    Lost(Addr),
}

/// The advertisement monitor BlueZ calls.
struct Monitor {
    tx: mpsc::Sender<MonitorEvent>,
}

#[zbus::interface(name = "org.bluez.AdvertisementMonitor1")]
impl Monitor {
    fn release(&self) {
        let _ = self.tx.try_send(MonitorEvent::Released);
    }
    fn activate(&self) {
        let _ = self.tx.try_send(MonitorEvent::Activated);
    }
    fn device_found(&self, device: OwnedObjectPath) {
        if let Some(a) = adv::addr_from_path(device.as_str()) {
            let _ = self.tx.try_send(MonitorEvent::Found(a));
        }
    }
    fn device_lost(&self, device: OwnedObjectPath) {
        if let Some(a) = adv::addr_from_path(device.as_str()) {
            let _ = self.tx.try_send(MonitorEvent::Lost(a));
        }
    }
    #[zbus(property, name = "Type")]
    fn kind(&self) -> String {
        "or_patterns".into()
    }
    #[zbus(property, name = "Patterns")]
    fn patterns(&self) -> Vec<(u8, u8, Vec<u8>)> {
        patterns()
    }
    /// Any signal counts: a device is lost when it is not heard at all.
    #[zbus(property, name = "RSSILowThreshold")]
    fn rssi_low(&self) -> i16 {
        -127
    }
    #[zbus(property, name = "RSSIHighThreshold")]
    fn rssi_high(&self) -> i16 {
        -126
    }
    #[zbus(property, name = "RSSILowTimeout")]
    fn low_timeout(&self) -> u16 {
        LOST_AFTER_S
    }
    #[zbus(property, name = "RSSIHighTimeout")]
    fn high_timeout(&self) -> u16 {
        1
    }
    /// Every advertisement is passed on.
    #[zbus(property, name = "RSSISamplingPeriod")]
    fn sampling(&self) -> u16 {
        0
    }
}

/// Hears advertisements through BlueZ until the module ends.
pub async fn run(notes: mpsc::Sender<Note>, mut ctl: mpsc::Receiver<Ctl>) {
    let mut active = false;
    let mut failures = 0usize;
    loop {
        let why = match Connection::system().await {
            Ok(conn) => {
                failures = 0;
                match session(&conn, &notes, &mut ctl, &mut active).await {
                    Ended::Module => return,
                    Ended::Bus(why) => why,
                }
            }
            Err(e) => format!("The system bus cannot be reached: {e}."),
        };
        if notes.send(Note::State(State::Unavailable(why))).await.is_err() {
            return;
        }
        let pause = Duration::from_secs(RECONNECT[failures.min(RECONNECT.len() - 1)]);
        failures += 1;
        let until = tokio::time::Instant::now() + pause;
        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(until) => break,
                c = ctl.recv() => match c {
                    Some(Ctl::Active(a)) => active = a,
                    None => return,
                },
            }
        }
    }
}

enum Ended {
    /// The module stopped listening: end.
    Module,
    /// The connection to the bus failed: connect again.
    Bus(String),
}

/// What waiting on the bus ended with.
enum Woke {
    Again,
    Ended(Ended),
}

struct Streams {
    signals: MessageStream,
    names: MessageStream,
}

async fn streams(conn: &Connection) -> zbus::Result<Streams> {
    let q = NonZeroUsize::new(SIGNAL_QUEUE);
    let signals = MatchRule::builder()
        .msg_type(MsgType::Signal)
        .sender(BLUEZ)
        .build()?;
    let names = MatchRule::builder()
        .msg_type(MsgType::Signal)
        .sender("org.freedesktop.DBus")
        .interface("org.freedesktop.DBus")
        .member("NameOwnerChanged")
        .arg(0, BLUEZ)
        .build()?;
    Ok(Streams {
        signals: MessageStream::for_match_rule(signals, conn, q).await?,
        names: MessageStream::for_match_rule(names, conn, q).await?,
    })
}

/// A D-Bus error in plain words.
fn words(e: &zbus::Error) -> String {
    match e {
        zbus::Error::FDO(f) => match f.as_ref() {
            zbus::fdo::Error::ServiceUnknown(_) | zbus::fdo::Error::NameHasNoOwner(_) => {
                "BlueZ is not running: nothing answers as org.bluez on the system bus.".into()
            }
            zbus::fdo::Error::AccessDenied(m) => format!(
                "The system bus does not let this user talk to BlueZ ({m}). Where BlueZ admits only a group, the user HomeSM must be in it (often the group bluetooth)."
            ),
            other => format!("BlueZ answered: {other}."),
        },
        zbus::Error::MethodError(name, m, _) => {
            format!(
                "BlueZ answered {}: {}.",
                name.as_str(),
                m.as_deref().unwrap_or("no detail")
            )
        }
        other => format!("Talking to BlueZ failed: {other}."),
    }
}

async fn call<B>(
    conn: &Connection,
    path: &str,
    iface: &str,
    method: &str,
    body: &B,
) -> Result<Message, String>
where
    B: serde::Serialize + zbus::DynamicType,
{
    conn.call_method(Some(BLUEZ), path, Some(iface), method, body)
        .await
        .map_err(|e| words(&e))
}

type Props = HashMap<String, OwnedVariant>;
type Objects = HashMap<OwnedObjectPath, HashMap<String, Props>>;

/// The first adapter BlueZ has (by its path, so hci0 before hci1).
fn adapter(objects: &Objects) -> Option<(String, &HashMap<String, Props>)> {
    let mut found: Vec<(&OwnedObjectPath, &HashMap<String, Props>)> =
        objects.iter().filter(|(_, i)| i.contains_key(ADAPTER)).collect();
    found.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
    found.first().map(|(p, i)| (p.as_str().to_owned(), *i))
}

fn powered(ifaces: &HashMap<String, Props>) -> bool {
    ifaces
        .get(ADAPTER)
        .and_then(|p| p.get("Powered"))
        .is_some_and(|v| matches!(inner(v), Variant::Bool(true)))
}

fn inner<'a>(v: &'a Variant<'a>) -> &'a Variant<'a> {
    let mut v = v;
    while let Variant::Variant(i) = v {
        v = i;
    }
    v
}

fn bytes(v: &Variant<'_>) -> Option<Vec<u8>> {
    let Variant::Array(a) = inner(v) else { return None };
    let mut out = Vec::with_capacity(a.len().min(MAX_BYTES));
    for x in a.inner().iter().take(MAX_BYTES) {
        let Variant::U8(b) = inner(x) else { return None };
        out.push(*b);
    }
    Some(out)
}

fn manufacturer(v: &Variant<'_>) -> Vec<(u16, Vec<u8>)> {
    let Variant::Dict(d) = inner(v) else {
        return Vec::new();
    };
    d.iter()
        .filter_map(|(k, v)| match inner(k) {
            Variant::U16(c) => Some((*c, bytes(v)?)),
            _ => None,
        })
        .take(MAX_ENTRIES)
        .collect()
}

fn service(v: &Variant<'_>) -> Vec<(u16, Vec<u8>)> {
    let Variant::Dict(d) = inner(v) else {
        return Vec::new();
    };
    d.iter()
        .filter_map(|(k, v)| match inner(k) {
            Variant::Str(s) => Some((adv::uuid16(s.as_str())?, bytes(v)?)),
            _ => None,
        })
        .take(MAX_ENTRIES)
        .collect()
}

/// A device's properties (all of them, or those that changed) as a note.
fn advert(address: Addr, props: &Props) -> Advert {
    Advert {
        address,
        name: props.get("Name").and_then(|v| match inner(v) {
            Variant::Str(s) => Some(s.as_str().chars().take(MAX_NAME).collect()),
            _ => None,
        }),
        rssi: props.get("RSSI").and_then(|v| match inner(v) {
            Variant::I16(r) => Some(*r),
            _ => None,
        }),
        manufacturer: props.get("ManufacturerData").map(|v| manufacturer(v)),
        service: props.get("ServiceData").map(|v| service(v)),
    }
}

/// Passes a note on without waiting: when the module is behind, the newest
/// are dropped and counted.
fn pass(notes: &mpsc::Sender<Note>, note: Note) {
    if notes.try_send(note).is_err() {
        let n = DROPPED.fetch_add(1, Ordering::Relaxed) + 1;
        if n == 1 || n.is_multiple_of(1000) {
            tracing::warn!("{n} notes from BlueZ dropped: the module was behind");
        }
    }
}

/// Of the device's path, whether it is under the adapter, and its address.
fn device_addr(adapter: &str, path: &str) -> Option<Addr> {
    let rest = path.strip_prefix(adapter)?.strip_prefix('/')?;
    if rest.contains('/') {
        return None;
    }
    adv::addr_from_path(path)
}

async fn discovery(conn: &Connection, adapter: &str, duplicates: bool) -> Result<(), String> {
    let mut filter: HashMap<&str, Variant<'_>> = HashMap::new();
    filter.insert("Transport", Variant::from("le"));
    filter.insert("DuplicateData", Variant::from(duplicates));
    call(conn, adapter, ADAPTER, "SetDiscoveryFilter", &(filter,)).await?;
    match call(conn, adapter, ADAPTER, "StartDiscovery", &()).await {
        Ok(_) => Ok(()),
        // Already discovering for this connection.
        Err(e) if e.contains("InProgress") => Ok(()),
        Err(e) => Err(e),
    }
}

async fn stop_discovery(conn: &Connection, adapter: &str) {
    if let Err(e) = call(conn, adapter, ADAPTER, "StopDiscovery", &()).await {
        tracing::debug!("stopping discovery: {e}");
    }
}

/// Registers the monitor and waits for BlueZ to activate it.
async fn register(
    conn: &Connection,
    adapter: &str,
    events: &mut mpsc::Receiver<MonitorEvent>,
) -> Result<(), String> {
    while events.try_recv().is_ok() {}
    let app = ObjectPath::try_from(APP).map_err(|e| e.to_string())?;
    call(conn, adapter, MONITOR_MANAGER, "RegisterMonitor", &(app,)).await?;
    let until = tokio::time::Instant::now() + ACTIVATE_WAIT;
    loop {
        match tokio::time::timeout_at(until, events.recv()).await {
            Ok(Some(MonitorEvent::Activated)) => return Ok(()),
            Ok(Some(MonitorEvent::Released)) => return Err("BlueZ did not accept the monitor".into()),
            Ok(Some(_)) => continue,
            Ok(None) => return Err("the monitor is gone".into()),
            Err(_) => return Err("BlueZ did not activate the monitor within 5 s".into()),
        }
    }
}

async fn unregister(conn: &Connection, adapter: &str) {
    if let Ok(app) = ObjectPath::try_from(APP) {
        let _ = call(conn, adapter, MONITOR_MANAGER, "UnregisterMonitor", &(app,)).await;
    }
}

/// Waits for something on the bus that may change what is possible: BlueZ
/// coming or going, an adapter appearing or changing.
async fn wait(s: &mut Streams, ctl: &mut mpsc::Receiver<Ctl>, active: &mut bool) -> Woke {
    loop {
        tokio::select! {
            m = s.names.next() => match m {
                Some(Ok(_)) => return Woke::Again,
                Some(Err(e)) => return Woke::Ended(Ended::Bus(format!("The system bus failed: {e}."))),
                None => return Woke::Ended(Ended::Bus("The system bus closed the connection.".into())),
            },
            m = s.signals.next() => match m {
                Some(Ok(msg)) => {
                    let h = msg.header();
                    let member = h.member().map(|m| m.as_str().to_owned()).unwrap_or_default();
                    let adapter_change = match member.as_str() {
                        "InterfacesAdded" => msg
                            .body()
                            .deserialize::<(OwnedObjectPath, HashMap<String, Props>)>()
                            .is_ok_and(|(_, i)| i.contains_key(ADAPTER)),
                        "PropertiesChanged" => msg
                            .body()
                            .deserialize::<(String, Props, Vec<String>)>()
                            .is_ok_and(|(i, _, _)| i == ADAPTER),
                        _ => false,
                    };
                    if adapter_change {
                        return Woke::Again;
                    }
                }
                Some(Err(e)) => return Woke::Ended(Ended::Bus(format!("The system bus failed: {e}."))),
                None => return Woke::Ended(Ended::Bus("The system bus closed the connection.".into())),
            },
            c = ctl.recv() => match c {
                Some(Ctl::Active(a)) => *active = a,
                None => return Woke::Ended(Ended::Module),
            },
        }
    }
}

async fn session(
    conn: &Connection,
    notes: &mpsc::Sender<Note>,
    ctl: &mut mpsc::Receiver<Ctl>,
    active: &mut bool,
) -> Ended {
    let mut s = match streams(conn).await {
        Ok(s) => s,
        Err(e) => return Ended::Bus(format!("Listening on the system bus failed: {e}.")),
    };
    let (mon_tx, mut mon_rx) = mpsc::channel(64);
    let server = conn.object_server();
    let served = async {
        server.at(APP, zbus::fdo::ObjectManager).await?;
        server.at(MONITOR, Monitor { tx: mon_tx }).await
    };
    if let Err(e) = served.await {
        tracing::warn!("the advertisement monitor cannot be offered on the bus: {e}");
    }
    let unavailable = |why: String| {
        let n = notes.clone();
        async move { n.send(Note::State(State::Unavailable(why))).await.is_ok() }
    };
    loop {
        // What BlueZ has: its adapter and the devices it already knows.
        let objects: Objects = match call(
            conn,
            "/",
            "org.freedesktop.DBus.ObjectManager",
            "GetManagedObjects",
            &(),
        )
        .await
        .and_then(|m| {
            m.body()
                .deserialize::<Objects>()
                .map_err(|e| format!("BlueZ's objects cannot be read: {e}."))
        }) {
            Ok(o) => o,
            Err(why) => {
                if !unavailable(why).await {
                    return Ended::Module;
                }
                match wait(&mut s, ctl, active).await {
                    Woke::Again => continue,
                    Woke::Ended(e) => return e,
                }
            }
        };
        let Some((path, ifaces)) = adapter(&objects) else {
            if !unavailable("BlueZ has no Bluetooth adapter.".into()).await {
                return Ended::Module;
            }
            match wait(&mut s, ctl, active).await {
                Woke::Again => continue,
                Woke::Ended(e) => return e,
            }
        };
        let name = path.rsplit('/').next().unwrap_or("hci0").to_owned();
        if !powered(ifaces) {
            if !unavailable(format!("The Bluetooth adapter {name} is off.")).await {
                return Ended::Module;
            }
            match wait(&mut s, ctl, active).await {
                Woke::Again => continue,
                Woke::Ended(e) => return e,
            }
        }
        let mut passive = false;
        if ifaces.contains_key(MONITOR_MANAGER) {
            match register(conn, &path, &mut mon_rx).await {
                Ok(()) => passive = true,
                Err(e) => {
                    tracing::info!("the advertisement monitor is not used ({e}); discovery instead");
                    unregister(conn, &path).await;
                }
            }
        } else {
            tracing::info!("BlueZ offers no advertisement monitor on {name}; discovery instead");
        }
        let mut discovering = false;
        if !passive || *active {
            if let Err(why) = discovery(conn, &path, !passive).await {
                if passive {
                    unregister(conn, &path).await;
                }
                if !unavailable(why).await {
                    return Ended::Module;
                }
                match wait(&mut s, ctl, active).await {
                    Woke::Again => continue,
                    Woke::Ended(e) => return e,
                }
            }
            discovering = true;
        }
        tracing::info!(
            "listening on {name}: {}",
            if passive {
                "advertisement monitor, passive scanning"
            } else {
                "discovery, active scanning"
            }
        );
        let listening = |passive: bool, discovering: bool| {
            Note::State(State::Listening {
                adapter: name.clone(),
                passive,
                active: discovering,
            })
        };
        if notes.send(listening(passive, discovering)).await.is_err() {
            return Ended::Module;
        }
        for (p, i) in &objects {
            if let (Some(a), Some(props)) = (device_addr(&path, p.as_str()), i.get(DEVICE)) {
                let adv = advert(a, props);
                if adv.has_data() {
                    pass(notes, Note::Heard(adv));
                }
            }
        }
        // Until BlueZ or the adapter goes away.
        let gone = loop {
            tokio::select! {
                m = s.names.next() => match m {
                    Some(Ok(msg)) => {
                        let gone = msg
                            .body()
                            .deserialize::<(String, String, String)>()
                            .is_ok_and(|(_, _, new)| new.is_empty());
                        if gone {
                            break "BlueZ stopped.".to_owned();
                        }
                        // A new owner while listening: start again with it.
                        break String::new();
                    }
                    Some(Err(e)) => return Ended::Bus(format!("The system bus failed: {e}.")),
                    None => return Ended::Bus("The system bus closed the connection.".into()),
                },
                m = s.signals.next() => match m {
                    Some(Ok(msg)) => {
                        if let Some(why) = signal(&msg, &path, notes) {
                            break why;
                        }
                    }
                    Some(Err(e)) => return Ended::Bus(format!("The system bus failed: {e}.")),
                    None => return Ended::Bus("The system bus closed the connection.".into()),
                },
                e = mon_rx.recv() => match e {
                    Some(MonitorEvent::Found(a)) => pass(notes, Note::Found(a)),
                    Some(MonitorEvent::Lost(a)) => pass(notes, Note::Lost(a)),
                    Some(MonitorEvent::Released) if passive => {
                        tracing::warn!("BlueZ released the advertisement monitor; discovery instead");
                        passive = false;
                        match discovery(conn, &path, true).await {
                            Ok(()) => discovering = true,
                            Err(why) => break why,
                        }
                        if notes.send(listening(passive, discovering)).await.is_err() {
                            return Ended::Module;
                        }
                    }
                    Some(_) => {}
                    None => {}
                },
                c = ctl.recv() => match c {
                    Some(Ctl::Active(a)) => {
                        *active = a;
                        if passive && a != discovering {
                            if a {
                                match discovery(conn, &path, false).await {
                                    Ok(()) => discovering = true,
                                    Err(e) => tracing::warn!("active scanning cannot start: {e}"),
                                }
                            } else {
                                stop_discovery(conn, &path).await;
                                discovering = false;
                            }
                            if notes.send(listening(passive, discovering)).await.is_err() {
                                return Ended::Module;
                            }
                        }
                    }
                    None => {
                        if discovering {
                            stop_discovery(conn, &path).await;
                        }
                        if passive {
                            unregister(conn, &path).await;
                        }
                        return Ended::Module;
                    }
                },
            }
        };
        if !gone.is_empty() && !unavailable(gone).await {
            return Ended::Module;
        }
    }
}

/// Handles a signal from BlueZ. Returns why listening must start again,
/// when the adapter went away or was turned off.
fn signal(msg: &Message, adapter: &str, notes: &mpsc::Sender<Note>) -> Option<String> {
    let h = msg.header();
    let member = h.member()?.as_str().to_owned();
    match member.as_str() {
        "InterfacesAdded" => {
            let (path, ifaces) = msg
                .body()
                .deserialize::<(OwnedObjectPath, HashMap<String, Props>)>()
                .ok()?;
            let a = device_addr(adapter, path.as_str())?;
            let adv = advert(a, ifaces.get(DEVICE)?);
            pass(notes, Note::Heard(adv));
            None
        }
        "InterfacesRemoved" => {
            let (path, ifaces) = msg.body().deserialize::<(OwnedObjectPath, Vec<String>)>().ok()?;
            if path.as_str() == adapter && ifaces.iter().any(|i| i == ADAPTER) {
                return Some("The Bluetooth adapter was removed.".into());
            }
            if ifaces.iter().any(|i| i == DEVICE) {
                pass(notes, Note::Gone(device_addr(adapter, path.as_str())?));
            }
            None
        }
        "PropertiesChanged" => {
            let path = h.path()?.as_str().to_owned();
            let (iface, changed, _) = msg.body().deserialize::<(String, Props, Vec<String>)>().ok()?;
            if iface == ADAPTER && path == adapter {
                let off = changed
                    .get("Powered")
                    .is_some_and(|v| matches!(inner(v), Variant::Bool(false)));
                return off.then(|| "The Bluetooth adapter was turned off.".to_owned());
            }
            if iface != DEVICE {
                return None;
            }
            let a = device_addr(adapter, &path)?;
            let adv = advert(a, &changed);
            if adv.has_data() || adv.rssi.is_some() || adv.name.is_some() {
                pass(notes, Note::Heard(adv));
            }
            None
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::wire::{Dict, Signature};

    #[test]
    fn device_properties() {
        let mut mfr = Dict::new(&Signature::U16, &Signature::Variant);
        mfr.add(0x0499u16, Variant::new(Variant::from(vec![5u8, 0x12, 0xFC])))
            .unwrap();
        let mut svc = Dict::new(&Signature::Str, &Signature::Variant);
        svc.add(
            "0000fcd2-0000-1000-8000-00805f9b34fb",
            Variant::new(Variant::from(vec![0x40u8, 0x01, 0x61])),
        )
        .unwrap();
        svc.add(
            "6e400001-b5a3-f393-e0a9-e50e24dcca9e",
            Variant::new(Variant::from(vec![1u8])),
        )
        .unwrap();
        let mut props: Props = HashMap::new();
        props.insert(
            "ManufacturerData".into(),
            OwnedVariant::try_from(Variant::Dict(mfr)).unwrap(),
        );
        props.insert(
            "ServiceData".into(),
            OwnedVariant::try_from(Variant::Dict(svc)).unwrap(),
        );
        props.insert("RSSI".into(), OwnedVariant::from(-61i16));
        props.insert(
            "Name".into(),
            OwnedVariant::try_from(Variant::from("ATC_8F80A5")).unwrap(),
        );
        let a = advert([1, 2, 3, 4, 5, 6], &props);
        assert_eq!(a.rssi, Some(-61));
        assert_eq!(a.name.as_deref(), Some("ATC_8F80A5"));
        assert_eq!(a.manufacturer(0x0499), Some(&[5u8, 0x12, 0xFC][..]));
        assert_eq!(a.service(0xFCD2), Some(&[0x40u8, 0x01, 0x61][..]));
        assert_eq!(a.service.as_ref().map(Vec::len), Some(1));
        assert_eq!(
            device_addr("/org/bluez/hci0", "/org/bluez/hci0/dev_A4_C1_38_12_34_56"),
            Some([0xA4, 0xC1, 0x38, 0x12, 0x34, 0x56])
        );
        assert_eq!(
            device_addr("/org/bluez/hci0", "/org/bluez/hci1/dev_A4_C1_38_12_34_56"),
            None
        );
        assert_eq!(
            device_addr(
                "/org/bluez/hci0",
                "/org/bluez/hci0/dev_A4_C1_38_12_34_56/service0010"
            ),
            None
        );
        assert_eq!(patterns()[4], (0, 0xFF, vec![0x4C, 0x00, 0x02, 0x15]));
    }
}
