//! The devices as the protocol describes them: each Broadlink remote, and
//! each remote-controlled device with one part per learned button.

use homesm_protocol::{Availability, Device, Identifier, Part, PartCapability, Versions};

use crate::models::Model;
use crate::store::{RcDevice, Remote, Signal};

/// A learned infrared button.
pub const INFRARED: &str = "infrared";
/// A learned radio button (433 or 315 MHz): a capability the catalogue is
/// to have beside `infrared`, with the same command.
pub const RADIO: &str = "radio_button";
/// The Broadlink's own parts.
pub const MAIN: &str = "main";
pub const SENSOR: &str = "sensor";

pub fn capability(signal: Signal) -> &'static str {
    match signal {
        Signal::Infrared => INFRARED,
        Signal::Radio => RADIO,
    }
}

/// The id of the Broadlink with this MAC address.
pub fn remote_id(mac: &[u8; 6]) -> String {
    let hex: String = mac.iter().map(|b| format!("{b:02x}")).collect();
    format!("broadlink_{hex}")
}

/// A Broadlink remote: its connection, and its sensor once it has shown
/// one.
pub fn remote(r: &Remote, model: &Model, availability: Availability) -> Device {
    let mut parts = vec![
        Part::new(
            MAIN,
            vec![PartCapability::new("network_link").with_values(&["address"])],
        )
        .label(r.label.clone()),
    ];
    let mut sensor = Vec::new();
    if r.temperature {
        sensor.push(PartCapability::new("temperature_measurement"));
    }
    if r.humidity {
        sensor.push(PartCapability::new("humidity_measurement"));
    }
    if !sensor.is_empty() {
        parts.push(Part::new(SENSOR, sensor).kind("climate_sensor"));
    }
    Device::new(
        r.id.clone(),
        vec![Identifier::new("mac", r.mac.clone())],
        availability,
        parts,
    )
    .maker("Broadlink")
    .model(model.name)
    .model_id(format!("0x{:04x}", r.devtype))
    .versions(r.firmware.map(|f| Versions::new().software(f.to_string())))
    .kind("other")
}

/// A remote-controlled device: one part per learned button.
pub fn controlled(d: &RcDevice, availability: Availability, suggested_name: Option<&String>) -> Device {
    let cap = capability(d.signal);
    Device::new(
        d.id.clone(),
        vec![Identifier::new("vendor", format!("broadlink:{}", d.id))],
        availability,
        d.buttons
            .iter()
            .map(|b| Part::new(b.id.clone(), vec![PartCapability::new(cap)]).label(b.label.clone()))
            .collect(),
    )
    .model(match d.signal {
        Signal::Infrared => "Infrared remote",
        Signal::Radio => "Radio remote",
    })
    .kind(d.kind.clone())
    .via(d.via.clone())
    .suggested_name(suggested_name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Button;
    use homesm_base::catalogue::Catalogue;

    fn pro() -> Remote {
        Remote {
            id: "broadlink_34ea34c43f31".into(),
            mac: "34:ea:34:c4:3f:31".into(),
            host: "192.168.1.40:80".into(),
            devtype: 0x6026,
            label: Some("Garage".into()),
            firmware: Some(52),
            temperature: false,
            humidity: false,
        }
    }

    #[test]
    fn a_remote_and_its_sensor() {
        let model = crate::models::find(0x6026).unwrap();
        let mut r = pro();
        assert_eq!(remote_id(&[0x34, 0xea, 0x34, 0xc4, 0x3f, 0x31]), r.id);
        let d = remote(&r, model, Availability::Online);
        assert_eq!(d.parts.len(), 1);
        assert_eq!(d.parts[0].label.as_deref(), Some("Garage"));
        assert_eq!(d.model.as_deref(), Some("RM4 pro"));
        assert_eq!(d.model_id.as_deref(), Some("0x6026"));
        assert_eq!(
            d.versions.as_ref().and_then(|v| v.software.as_deref()),
            Some("52")
        );
        r.temperature = true;
        r.humidity = true;
        let d = remote(&r, model, Availability::Online);
        assert_eq!(d.parts[1].part, SENSOR);
        assert_eq!(d.parts[1].capabilities.len(), 2);
        // Every capability and kind is the catalogue's.
        let cat = Catalogue::get();
        for p in &d.parts {
            for c in &p.capabilities {
                assert!(cat.capability(&c.capability).is_some(), "{}", c.capability);
            }
            if let Some(k) = &p.kind {
                assert!(cat.kind(k).is_some(), "{k}");
            }
        }
        assert!(cat.kind("other").is_some());
    }

    #[test]
    fn a_controlled_device_has_a_part_per_button() {
        let mut d = RcDevice {
            id: "rc_k3m9q2rt".into(),
            kind: "tv".into(),
            via: "broadlink_34ea34c43f31".into(),
            signal: Signal::Infrared,
            buttons: vec![Button {
                id: "b_a1b2c3".into(),
                label: "Power".into(),
                code: None,
                raw: vec![1, 2, 3],
                carrier: 38_000,
                radio: None,
            }],
        };
        let name = "Living room TV".to_owned();
        let dev = controlled(&d, Availability::Online, Some(&name));
        assert_eq!(dev.via.as_deref(), Some("broadlink_34ea34c43f31"));
        assert_eq!(dev.suggested_name.as_deref(), Some("Living room TV"));
        assert_eq!(dev.parts[0].capabilities[0].capability, "infrared");
        assert!(Catalogue::get().kind(&d.kind).is_some());
        d.signal = Signal::Radio;
        let dev = controlled(&d, Availability::Offline, None);
        assert_eq!(dev.parts[0].capabilities[0].capability, RADIO);
        assert_eq!(dev.model.as_deref(), Some("Radio remote"));
    }
}
