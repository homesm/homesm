//! Device and service descriptions (UDA 2.0, section 2): what a device is,
//! the devices inside it, and each service's control and event addresses;
//! from a service's description, its actions and the range of a variable.

use crate::url::Url;
use homesm_modkit::xml::{self, Item};

/// The largest description read.
pub const MAX_DESCRIPTION: usize = 128 * 1024;
/// Devices read from one description, the root included.
const MAX_DEVICES: usize = 16;
/// Services read from one description.
const MAX_SERVICES: usize = 64;
/// The longest text kept from a description.
const MAX_TEXT: usize = 256;
/// Actions read from one service description.
const MAX_ACTIONS: usize = 128;

/// A device of a description.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Dev {
    pub device_type: String,
    pub friendly_name: String,
    pub manufacturer: String,
    pub model_name: String,
    pub model_number: String,
    pub serial: String,
    pub udn: String,
    /// Sonos: the room the speaker is in, its versions and MAC address.
    pub room_name: String,
    pub software_version: String,
    pub hardware_version: String,
    pub display_version: String,
    pub mac: String,
    pub services: Vec<Svc>,
    pub devices: Vec<Dev>,
}

/// A service of a device, its addresses resolved.
#[derive(Debug, Clone, PartialEq)]
pub struct Svc {
    pub service_type: String,
    pub control: Url,
    pub event: Option<Url>,
    pub scpd: Option<Url>,
}

impl Dev {
    /// This device and every device inside it.
    pub fn all(&self) -> Vec<&Dev> {
        let mut out = vec![self];
        let mut i = 0;
        while i < out.len() {
            let d = out[i];
            out.extend(d.devices.iter());
            i += 1;
        }
        out
    }

    /// The first service of this device whose type starts with `prefix`
    /// (such as `urn:schemas-upnp-org:service:AVTransport:`).
    pub fn service(&self, prefix: &str) -> Option<&Svc> {
        self.services.iter().find(|s| s.service_type.starts_with(prefix))
    }

    /// The first device here, this one included, of a type starting with `prefix`.
    pub fn find(&self, prefix: &str) -> Option<&Dev> {
        self.all().into_iter().find(|d| d.device_type.starts_with(prefix))
    }

    /// The first service anywhere in this device whose type starts with `prefix`.
    pub fn service_anywhere(&self, prefix: &str) -> Option<&Svc> {
        self.all().into_iter().find_map(|d| d.service(prefix))
    }
}

#[derive(Default)]
struct SvcText {
    service_type: String,
    control: String,
    event: String,
    scpd: String,
}

/// Reads the description found at `location`. Addresses in it are
/// resolved against its `URLBase` (UDA 1.0, which puts it before the
/// device) or else against `location`.
pub fn parse(location: &Url, doc: &str) -> Result<Dev, String> {
    let mut base = location.clone();
    let mut stack: Vec<Dev> = Vec::new();
    let mut svc: Option<SvcText> = None;
    let mut root: Option<Dev> = None;
    let mut devices = 0usize;
    let mut service_count = 0usize;
    let mut err = None;
    xml::walk(doc, |path, item| {
        let name = path.last().map(String::as_str).unwrap_or("");
        match item {
            Item::Open(_) if name == "device" => {
                devices += 1;
                if devices > MAX_DEVICES {
                    err = Some(format!("more than {MAX_DEVICES} devices"));
                    return false;
                }
                stack.push(Dev::default());
            }
            Item::Open(_) if name == "service" && !stack.is_empty() => svc = Some(SvcText::default()),
            Item::Close if name == "service" => {
                if let (Some(s), Some(d)) = (svc.take(), stack.last_mut()) {
                    service_count += 1;
                    if service_count <= MAX_SERVICES
                        && let Some(control) = base.join(&s.control)
                    {
                        d.services.push(Svc {
                            service_type: s.service_type,
                            control,
                            event: (!s.event.is_empty()).then(|| base.join(&s.event)).flatten(),
                            scpd: (!s.scpd.is_empty()).then(|| base.join(&s.scpd)).flatten(),
                        });
                    }
                }
            }
            Item::Close if name == "device" => {
                if let Some(d) = stack.pop() {
                    match stack.last_mut() {
                        Some(parent) => parent.devices.push(d),
                        None if root.is_none() => root = Some(d),
                        None => {}
                    }
                }
            }
            Item::Text(t) => {
                let t = xml::cut(t, MAX_TEXT);
                if let Some(s) = svc.as_mut() {
                    match name {
                        "serviceType" => s.service_type = t,
                        "controlURL" => s.control = t,
                        "eventSubURL" => s.event = t,
                        "SCPDURL" => s.scpd = t,
                        _ => {}
                    }
                } else if let Some(d) = stack.last_mut() {
                    // Only the device's own fields, not those of a list inside it.
                    if path.len() >= 2 && path[path.len() - 2] == "device" {
                        match name {
                            "deviceType" => d.device_type = t,
                            "friendlyName" => d.friendly_name = t,
                            "manufacturer" => d.manufacturer = t,
                            "modelName" => d.model_name = t,
                            "modelNumber" => d.model_number = t,
                            "serialNum" => d.serial = t,
                            "UDN" => d.udn = t,
                            "roomName" => d.room_name = t,
                            "softwareVersion" => d.software_version = t,
                            "hardwareVersion" => d.hardware_version = t,
                            "displayVersion" => d.display_version = t,
                            "MACAddress" => d.mac = t,
                            _ => {}
                        }
                    }
                } else if name == "URLBase"
                    && path.len() == 2
                    && let Some(b) = Url::parse(&t)
                {
                    base = b;
                }
            }
            _ => {}
        }
        true
    })?;
    if let Some(e) = err {
        return Err(e);
    }
    let root = root.ok_or("the description has no device")?;
    if root.udn.is_empty() {
        return Err("the description's device has no UDN".into());
    }
    Ok(root)
}

/// What a service description says that the module needs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Scpd {
    pub actions: Vec<String>,
    /// The allowed range of the state variable asked for: minimum, maximum, step.
    pub range: Option<(i64, i64, i64)>,
}

/// Reads a service description: its actions, and the range of `variable`.
pub fn scpd(doc: &str, variable: &str) -> Result<Scpd, String> {
    let mut out = Scpd::default();
    let mut var_name = String::new();
    let (mut min, mut max, mut step) = (None, None, None);
    xml::walk(doc, |path, item| {
        let name = path.last().map(String::as_str).unwrap_or("");
        let parent = if path.len() >= 2 {
            path[path.len() - 2].as_str()
        } else {
            ""
        };
        match item {
            Item::Open(_) if name == "stateVariable" => {
                var_name.clear();
                (min, max, step) = (None, None, None);
            }
            Item::Text(t) if name == "name" && parent == "action" && out.actions.len() < MAX_ACTIONS => {
                out.actions.push(xml::cut(t, 64));
            }
            Item::Text(t) if name == "name" && parent == "stateVariable" => var_name = t.to_owned(),
            Item::Text(t) if parent == "allowedValueRange" => {
                let n = t.trim().parse::<i64>().ok();
                match name {
                    "minimum" => min = n,
                    "maximum" => max = n,
                    "step" => step = n,
                    _ => {}
                }
            }
            Item::Close if name == "stateVariable" && var_name == variable => {
                if let (Some(lo), Some(hi)) = (min, max)
                    && hi > lo
                {
                    out.range = Some((lo, hi, step.filter(|s| *s > 0).unwrap_or(1)));
                }
            }
            _ => {}
        }
        true
    })?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub const SONOS: &str = include_str!("../tests/data/sonos-one.xml");
    pub const FRITZ: &str = include_str!("../tests/data/igd-fritzbox.xml");

    #[test]
    fn a_sonos_description_is_read() {
        let loc = Url::parse("http://192.168.1.20:1400/xml/device_description.xml").unwrap();
        let d = parse(&loc, SONOS).unwrap();
        assert_eq!(d.device_type, "urn:schemas-upnp-org:device:ZonePlayer:1");
        assert_eq!(d.udn, "uuid:RINCON_48A6B8C3D2E101400");
        assert_eq!(d.room_name, "Kitchen");
        assert_eq!(d.model_name, "Sonos One");
        assert_eq!(d.model_number, "S18");
        assert_eq!(d.display_version, "16.3");
        let mr = d.find("urn:schemas-upnp-org:device:MediaRenderer:").unwrap();
        assert_eq!(mr.udn, "uuid:RINCON_48A6B8C3D2E101400_MR");
        let av = mr.service("urn:schemas-upnp-org:service:AVTransport:").unwrap();
        assert_eq!(
            av.control.to_string(),
            "http://192.168.1.20:1400/MediaRenderer/AVTransport/Control"
        );
        assert_eq!(
            av.event.as_ref().unwrap().to_string(),
            "http://192.168.1.20:1400/MediaRenderer/AVTransport/Event"
        );
        assert!(
            d.service("urn:schemas-upnp-org:service:ZoneGroupTopology:")
                .is_some()
        );
        assert!(
            d.service("urn:schemas-upnp-org:service:AVTransport:").is_none(),
            "only inside"
        );
    }

    #[test]
    fn a_router_description_is_read() {
        let loc = Url::parse("http://192.168.178.1:49000/igddesc.xml").unwrap();
        let d = parse(&loc, FRITZ).unwrap();
        assert_eq!(
            d.device_type,
            "urn:schemas-upnp-org:device:InternetGatewayDevice:1"
        );
        assert_eq!(d.friendly_name, "FRITZ!Box 7590");
        let wan = d
            .service_anywhere("urn:schemas-upnp-org:service:WANIPConnection:")
            .unwrap();
        assert_eq!(
            wan.control.to_string(),
            "http://192.168.178.1:49000/igdupnp/control/WANIPConn1"
        );
        assert!(
            d.service_anywhere("urn:schemas-upnp-org:service:WANCommonInterfaceConfig:")
                .is_some()
        );
        assert_eq!(d.all().len(), 3);
    }

    #[test]
    fn bad_descriptions_are_refused() {
        let loc = Url::parse("http://h/d.xml").unwrap();
        assert!(parse(&loc, "<root/>").is_err());
        assert!(parse(&loc, "<root><device><deviceType>x</deviceType></device></root>").is_err());
        let many = format!(
            "<root><device><UDN>uuid:a</UDN><deviceList>{}</deviceList></device></root>",
            "<device><UDN>uuid:b</UDN></device>".repeat(MAX_DEVICES)
        );
        assert!(parse(&loc, &many).is_err());
        // URLBase wins over the description's own address.
        let based = "<root><URLBase>http://10.0.0.9:5000/</URLBase><device><UDN>uuid:a</UDN><serviceList><service>\
            <serviceType>urn:x:service:Y:1</serviceType><controlURL>ctl</controlURL></service></serviceList></device></root>";
        let d = parse(&loc, based).unwrap();
        assert_eq!(d.services[0].control.to_string(), "http://10.0.0.9:5000/ctl");
    }

    #[test]
    fn a_service_description_is_read() {
        let doc = r#"<scpd><actionList><action><name>SetVolume</name><argumentList><argument><name>DesiredVolume</name>
            </argument></argumentList></action><action><name>GetVolume</name></action></actionList><serviceStateTable>
            <stateVariable sendEvents="no"><name>Mute</name><dataType>boolean</dataType></stateVariable>
            <stateVariable sendEvents="no"><name>Volume</name><dataType>ui2</dataType><allowedValueRange><minimum>0</minimum>
            <maximum>60</maximum><step>2</step></allowedValueRange></stateVariable></serviceStateTable></scpd>"#;
        let s = scpd(doc, "Volume").unwrap();
        assert_eq!(s.actions, ["SetVolume", "GetVolume"]);
        assert_eq!(s.range, Some((0, 60, 2)));
        assert_eq!(scpd(doc, "Loudness").unwrap().range, None);
    }
}
