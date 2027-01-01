//! What the module knows about a device: which family it is, its services'
//! addresses and what it can do, made from its description and kept in
//! `devices.json` so that it is described the same while it cannot be
//! reached; and the device as the module protocol describes it.

use homesm_protocol::{Availability, Device, Identifier, Limits, Part, PartCapability, Versions};
use serde::{Deserialize, Serialize};

use crate::denon::{self, Receiver};
use crate::desc::{Dev, Scpd};
use crate::media;
use crate::url::Url;

pub const AV_TRANSPORT: &str = "urn:schemas-upnp-org:service:AVTransport:";
pub const RENDERING: &str = "urn:schemas-upnp-org:service:RenderingControl:";
pub const ZONE_GROUPS: &str = "urn:schemas-upnp-org:service:ZoneGroupTopology:";
pub const WAN_IP: &str = "urn:schemas-upnp-org:service:WANIPConnection:";
pub const WAN_PPP: &str = "urn:schemas-upnp-org:service:WANPPPConnection:";
pub const WAN_COMMON: &str = "urn:schemas-upnp-org:service:WANCommonInterfaceConfig:";
pub const ZONE_PLAYER: &str = "urn:schemas-upnp-org:device:ZonePlayer:";
pub const RENDERER: &str = "urn:schemas-upnp-org:device:MediaRenderer:";
pub const GATEWAY: &str = "urn:schemas-upnp-org:device:InternetGatewayDevice:";
pub const MEDIA_SERVER: &str = "urn:schemas-upnp-org:device:MediaServer:";
pub const CONTENT_DIRECTORY: &str = "urn:schemas-upnp-org:service:ContentDirectory:";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Family {
    Sonos,
    Renderer,
    Router,
    /// A media server (DLNA): its library.
    Server,
}

impl Family {
    /// The word for the device in what the module says.
    pub fn noun(self) -> &'static str {
        match self {
            Family::Sonos => "speaker",
            Family::Renderer => "player",
            Family::Router => "router",
            Family::Server => "media server",
        }
    }
}

/// A service the module uses: its type, and its control and event addresses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Service {
    #[serde(rename = "type")]
    pub service_type: String,
    pub control: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
}

impl Service {
    fn from(s: &crate::desc::Svc) -> Service {
        Service {
            service_type: s.service_type.clone(),
            control: s.control.to_string(),
            event: s.event.as_ref().map(|e| e.to_string()),
        }
    }
    pub fn control_url(&self) -> Option<Url> {
        Url::parse(&self.control)
    }
    pub fn event_url(&self) -> Option<Url> {
        self.event.as_deref().and_then(Url::parse)
    }
}

/// What a device is and can do, as last seen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub family: Family,
    /// The UDN of the device the module talks to: the root device, or the
    /// renderer inside it.
    pub udn: String,
    /// The address of the root device's description.
    pub location: String,
    /// Its own name: a Sonos speaker's room, otherwise its friendly name.
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub maker: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub model_id: String,
    #[serde(default)]
    pub software: String,
    #[serde(default)]
    pub hardware: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mac: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<Service>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rendering: Option<Service>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub groups: Option<Service>,
    /// The device's volume range when it is not 0–100: minimum, maximum, step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<(i64, i64, i64)>,
    /// Actions the device's description leaves out (`Next`, `SetMute`…).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
    /// A router's connection services: WANIPConnection or WANPPPConnection.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub connections: Vec<Service>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counters: Option<Service>,
    /// A media server's ContentDirectory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory: Option<Service>,
    /// A Denon or Marantz receiver, as its control protocol showed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receiver: Option<Receiver>,
}

/// Actions the module may use, looked for in a renderer's descriptions.
const OPTIONAL_ACTIONS: [&str; 7] = [
    "Pause",
    "Stop",
    "Next",
    "Previous",
    "SetAVTransportURI",
    "GetMute",
    "SetMute",
];

impl Profile {
    /// What a description says, for the device the module would serve:
    /// a Sonos speaker, a renderer (the root or inside it), or a router.
    pub fn from_description(location: &Url, root: &Dev) -> Option<Profile> {
        let mut p = Profile {
            family: Family::Renderer,
            udn: root.udn.clone(),
            location: location.to_string(),
            name: root.friendly_name.clone(),
            maker: root.manufacturer.clone(),
            model: root.model_name.clone(),
            model_id: root.model_number.clone(),
            software: root.software_version.clone(),
            hardware: root.hardware_version.clone(),
            mac: String::new(),
            transport: None,
            rendering: None,
            groups: None,
            volume: None,
            missing: Vec::new(),
            connections: Vec::new(),
            counters: None,
            directory: None,
            receiver: None,
        };
        if root.device_type.starts_with(GATEWAY) {
            p.family = Family::Router;
            p.connections = root
                .all()
                .into_iter()
                .flat_map(|d| d.services.iter())
                .filter(|s| s.service_type.starts_with(WAN_IP) || s.service_type.starts_with(WAN_PPP))
                .take(4)
                .map(Service::from)
                .collect();
            p.counters = root.service_anywhere(WAN_COMMON).map(Service::from);
            return (!p.connections.is_empty()).then_some(p);
        }
        let Some(renderer) = root.find(RENDERER) else {
            // A media server alone: its library.
            let server = root.find(MEDIA_SERVER)?;
            p.family = Family::Server;
            p.directory = Some(Service::from(server.service(CONTENT_DIRECTORY)?));
            p.udn = server.udn.clone();
            if !server.friendly_name.is_empty() {
                p.name = server.friendly_name.clone();
            }
            if p.model.is_empty() {
                p.model = server.model_name.clone();
            }
            return Some(p);
        };
        p.transport = Some(Service::from(renderer.service(AV_TRANSPORT)?));
        p.rendering = renderer.service(RENDERING).map(Service::from);
        if root.device_type.starts_with(ZONE_PLAYER) && media::rincon(&root.udn).is_some() {
            p.family = Family::Sonos;
            p.maker = "Sonos".into();
            if !root.room_name.is_empty() {
                p.name = root.room_name.clone();
            }
            if !root.display_version.is_empty() {
                p.software = root.display_version.clone();
            }
            p.mac = mac_of(&root.mac)
                .or_else(|| media::rincon(&root.udn).and_then(|r| mac_of(r.get(7..19)?)))
                .unwrap_or_default();
            p.groups = root.service(ZONE_GROUPS).map(Service::from);
        } else {
            p.udn = renderer.udn.clone();
            if !renderer.friendly_name.is_empty() {
                p.name = renderer.friendly_name.clone();
            }
            if p.model.is_empty() {
                p.model = renderer.model_name.clone();
            }
        }
        Some(p)
    }

    /// Takes what a renderer's service descriptions say: the actions it
    /// has, and its volume range.
    pub fn take_scpd(&mut self, transport: Option<&Scpd>, rendering: Option<&Scpd>) {
        let mut have: Vec<&str> = Vec::new();
        for s in [transport, rendering].into_iter().flatten() {
            have.extend(s.actions.iter().map(String::as_str));
        }
        self.missing = OPTIONAL_ACTIONS
            .iter()
            .filter(|a| {
                let in_transport = !matches!(**a, "GetMute" | "SetMute");
                let known = if in_transport {
                    transport.is_some()
                } else {
                    rendering.is_some()
                };
                known && !have.contains(a)
            })
            .map(|a| (*a).to_owned())
            .collect();
        self.volume = rendering.and_then(|r| r.range).filter(|r| *r != (0, 100, 1));
    }

    pub fn has(&self, action: &str) -> bool {
        !self.missing.iter().any(|m| m == action)
    }

    /// The device's volume range: minimum, maximum, step.
    pub fn volume_range(&self) -> (i64, i64, i64) {
        self.volume.unwrap_or((0, 100, 1))
    }

    /// The module's id for the device: `sonos_` and the speaker's MAC
    /// address, otherwise `upnp_` and its UDN in letters and digits.
    pub fn device_id(&self) -> String {
        if self.family == Family::Sonos
            && let Some(r) = media::rincon(&self.udn)
        {
            let hex: String = r.trim_start_matches("RINCON_").chars().take(12).collect();
            return format!("sonos_{}", hex.to_ascii_lowercase());
        }
        let clean: String = self
            .udn
            .trim_start_matches("uuid:")
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .take(58)
            .collect();
        format!("upnp_{clean}")
    }

    /// Whether the device may be a Denon or Marantz receiver, whose control
    /// port is tried: a renderer of theirs that is not one of their
    /// speakers (HEOS, Denon Home), which have no such port.
    pub fn may_be_receiver(&self) -> bool {
        let model = self.model.to_ascii_lowercase();
        self.family == Family::Renderer
            && denon::is_receiver_maker(&self.maker)
            && !model.starts_with("heos")
            && !model.starts_with("denon home")
            && !model.starts_with("home ")
    }

    /// The parts of a receiver beside `main`: its input and sound mode, and
    /// each further zone with its input.
    fn receiver_parts(r: &Receiver) -> Vec<Part> {
        let inputs: Vec<String> = r.inputs().into_iter().map(|i| i.name).collect();
        let choice = |options: Vec<String>| {
            PartCapability::new("choice").with_limit("option", Limits::new().options(options))
        };
        let modes = denon::SOUND_MODES.iter().map(|(n, _)| (*n).to_owned()).collect();
        let mut parts = vec![
            Part::new("input", vec![choice(inputs.clone())]).label(Some("Input".to_owned())),
            Part::new("sound_mode", vec![choice(modes)]).label(Some("Sound mode".to_owned())),
        ];
        for z in &r.zones {
            parts.push(
                Part::new(
                    format!("zone{z}"),
                    vec![
                        PartCapability::new("onoff"),
                        PartCapability::new("volume").with_values(&["muted"]),
                    ],
                )
                .label(Some(format!("Zone {z}"))),
            );
            let mut zone_inputs = vec![denon::SAME_AS_MAIN.to_owned()];
            zone_inputs.extend(inputs.iter().cloned());
            parts.push(
                Part::new(format!("zone{z}_input"), vec![choice(zone_inputs)])
                    .label(Some(format!("Zone {z} input"))),
            );
        }
        parts
    }

    /// The device's parts: `main`, and a receiver's others.
    pub fn parts(&self) -> Vec<Part> {
        let mut caps = Vec::new();
        match self.family {
            Family::Router => {
                caps.push(PartCapability::new("internet_connection").with_values(&["external_address"]));
                if self.counters.is_some() {
                    caps.push(PartCapability::new("data_rate"));
                }
            }
            Family::Server => caps.push(PartCapability::new("media_library")),
            Family::Sonos | Family::Renderer => {
                if self.receiver.is_some() {
                    caps.push(PartCapability::new("onoff"));
                }
                let mut playback =
                    PartCapability::new("media_playback").with_values(&["title", "artist", "album", "art"]);
                if self.has("SetAVTransportURI") {
                    playback = playback.with_features(&["play_url"]);
                }
                caps.push(playback);
                if self.receiver.is_some() {
                    // The main zone's volume, from the control protocol.
                    caps.push(PartCapability::new("volume").with_values(&["muted"]));
                } else if self.rendering.is_some() {
                    let mut volume = PartCapability::new("volume");
                    if self.has("GetMute") && self.has("SetMute") {
                        volume = volume.with_values(&["muted"]);
                    }
                    caps.push(volume);
                }
            }
        }
        let mut parts =
            vec![Part::new("main", caps).label((!self.name.is_empty()).then(|| self.name.clone()))];
        if let Some(r) = &self.receiver {
            parts.extend(Profile::receiver_parts(r));
        }
        parts
    }

    /// The device as the module protocol describes it. A Sonos speaker's
    /// room goes along as the suggested room when it is first announced.
    pub fn describe(&self, availability: Availability, first: bool) -> Device {
        let mut identifiers = Vec::new();
        if !self.mac.is_empty() {
            identifiers.push(Identifier::new("mac", self.mac.clone()));
        }
        identifiers.push(Identifier::new(
            "vendor",
            homesm_modkit::xml::cut(&format!("upnp:{}", self.udn), 128),
        ));
        let opt = |s: &str| (!s.is_empty()).then(|| homesm_modkit::xml::cut(s, 100));
        Device::new(self.device_id(), identifiers, availability, self.parts())
            .maker(opt(&self.maker))
            .model(opt(&self.model))
            .model_id(opt(&self.model_id).filter(|m| *m != self.model))
            .versions((!self.software.is_empty() || !self.hardware.is_empty()).then(|| {
                Versions::new()
                    .hardware(opt(&self.hardware))
                    .software(opt(&self.software))
            }))
            .kind(match self.family {
                Family::Sonos => "speaker",
                Family::Renderer => "media_player",
                Family::Router => "router",
                Family::Server => "media_server",
            })
            .suggested_room(
                (first && self.family == Family::Sonos)
                    .then(|| opt(&self.name))
                    .flatten(),
            )
    }

    /// The device's volume in percent, from the device's own scale.
    pub fn percent(&self, raw: i64) -> f64 {
        let (lo, hi, _) = self.volume_range();
        let span = (hi as f64 - lo as f64).max(1.0);
        ((raw as f64 - lo as f64) / span * 100.0)
            .clamp(0.0, 100.0)
            .round()
    }

    /// A volume in percent on the device's own scale.
    pub fn raw(&self, percent: f64) -> i64 {
        let (lo, hi, step) = self.volume_range();
        let above = percent.clamp(0.0, 100.0) / 100.0 * (hi as f64 - lo as f64);
        let steps = (above / step as f64).round() as i64;
        lo.saturating_add(steps.saturating_mul(step)).clamp(lo, hi)
    }
}

/// `48:a6:b8:c3:d2:e1` from a MAC address written with `:` or `-`.
fn mac_of(s: &str) -> Option<String> {
    let hex: String = s.chars().filter(char::is_ascii_hexdigit).collect();
    if hex.len() != 12 {
        return None;
    }
    let lower = hex.to_ascii_lowercase();
    Some(
        (0..6)
            .map(|i| &lower[i * 2..i * 2 + 2])
            .collect::<Vec<_>>()
            .join(":"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desc;

    fn sonos() -> Profile {
        let loc = Url::parse("http://192.168.1.20:1400/xml/device_description.xml").unwrap();
        let d = desc::parse(&loc, include_str!("../tests/data/sonos-one.xml")).unwrap();
        Profile::from_description(&loc, &d).unwrap()
    }

    #[test]
    fn a_speaker_named_oddly_has_no_mac_address() {
        let loc = Url::parse("http://192.168.1.20:1400/xml/device_description.xml").unwrap();
        let mut d = desc::parse(&loc, include_str!("../tests/data/sonos-one.xml")).unwrap();
        d.mac.clear();
        assert_eq!(
            Profile::from_description(&loc, &d).unwrap().mac,
            "48:a6:b8:c3:d2:e1"
        );
        for udn in [
            "uuid:RINCON_",
            "uuid:RINCON_48A6B8C3D2E",
            "uuid:RINCON_48A6B8C3D2€01400",
        ] {
            d.udn = udn.into();
            assert_eq!(Profile::from_description(&loc, &d).unwrap().mac, "", "{udn}");
        }
    }

    #[test]
    fn a_sonos_speaker() {
        let p = sonos();
        assert_eq!(p.family, Family::Sonos);
        assert_eq!(p.device_id(), "sonos_48a6b8c3d2e1");
        assert_eq!(p.name, "Kitchen");
        assert_eq!(p.mac, "48:a6:b8:c3:d2:e1");
        assert_eq!(p.software, "16.3");
        assert!(p.groups.is_some());
        let d = p.describe(Availability::Online, true);
        assert_eq!(d.kind.as_deref(), Some("speaker"));
        assert_eq!(d.suggested_room.as_deref(), Some("Kitchen"));
        assert_eq!(d.model_id.as_deref(), Some("S18"));
        assert!(p.describe(Availability::Online, false).suggested_room.is_none());
        let caps = &d.parts[0].capabilities;
        assert_eq!(caps[0].features, ["play_url"]);
        assert_eq!(caps[1].values, ["muted"]);
        let text = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<Profile>(&text).unwrap(), p);
    }

    #[test]
    fn a_router() {
        let loc = Url::parse("http://192.168.178.1:49000/igddesc.xml").unwrap();
        let d = desc::parse(&loc, include_str!("../tests/data/igd-fritzbox.xml")).unwrap();
        let p = Profile::from_description(&loc, &d).unwrap();
        assert_eq!(p.family, Family::Router);
        assert_eq!(p.device_id(), "upnp_75802409bccb40e7a19c7f9a2e1c0b33");
        assert_eq!(p.connections.len(), 1);
        let caps = &p.parts()[0].capabilities;
        assert_eq!(caps[0].capability, "internet_connection");
        assert_eq!(caps[1].capability, "data_rate");
    }

    #[test]
    fn a_renderer_with_its_own_volume_scale() {
        let mut p = sonos();
        p.family = Family::Renderer;
        let rc = Scpd {
            actions: vec!["SetVolume".into(), "GetVolume".into()],
            range: Some((0, 60, 2)),
        };
        let av = Scpd {
            actions: vec!["Play".into(), "Stop".into(), "SetAVTransportURI".into()],
            range: None,
        };
        p.take_scpd(Some(&av), Some(&rc));
        assert_eq!(p.missing, ["Pause", "Next", "Previous", "GetMute", "SetMute"]);
        assert_eq!(p.percent(30), 50.0);
        assert_eq!(p.raw(50.0), 30);
        assert_eq!(p.raw(51.0), 30, "to the device's step");
        assert_eq!(p.raw(200.0), 60);
        let caps = &p.parts()[0].capabilities;
        assert!(caps[1].values.is_empty(), "no mute");
        // Without descriptions, every action is taken to be there.
        p.take_scpd(None, None);
        assert!(p.missing.is_empty());
        assert_eq!(mac_of("48-A6-B8-C3-D2-E1:5"), None);
        assert_eq!(mac_of("48-A6-B8-C3-D2-E1").as_deref(), Some("48:a6:b8:c3:d2:e1"));
    }
}
