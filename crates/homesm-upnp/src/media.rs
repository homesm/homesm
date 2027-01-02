//! What media renderers report: the `LastChange` events of AVTransport and
//! RenderingControl (UPnP AV Architecture), the DIDL-Lite metadata of the
//! track, and for Sonos the group layout (ZoneGroupTopology).

use crate::url::Url;
use homesm_modkit::xml::{self, Item};

/// Variables read from one `LastChange`.
const MAX_VARS: usize = 64;
/// The longest title, artist or album reported.
pub const MAX_TEXT: usize = 256;

/// One variable of a `LastChange` for instance 0: its name, the channel
/// for RenderingControl's per-channel variables, and its value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Var {
    pub name: String,
    pub channel: Option<String>,
    pub val: String,
}

/// Reads a `LastChange` value (itself an XML document) into the variables
/// of instance 0.
pub fn last_change(doc: &str) -> Result<Vec<Var>, String> {
    let mut out = Vec::new();
    let mut in_zero = false;
    xml::walk(doc, |path, item| {
        match item {
            Item::Open(e) if path.len() == 2 && path[1] == "InstanceID" => {
                in_zero = xml::attr(e, "val").is_some_and(|v| v.trim() == "0");
            }
            Item::Open(e) if path.len() == 3 && in_zero => {
                if out.len() < MAX_VARS
                    && let Some(val) = xml::attr(e, "val")
                {
                    out.push(Var {
                        name: path[2].clone(),
                        channel: xml::attr(e, "channel"),
                        val,
                    });
                }
            }
            _ => {}
        }
        true
    })?;
    Ok(out)
}

/// What DIDL-Lite metadata says about the item playing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Meta {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    /// As the device gives it: relative to the device or absolute.
    pub art: Option<String>,
    /// Sonos: what a radio station is playing now.
    pub stream: Option<String>,
}

/// Reads the first item or container of a DIDL-Lite document.
pub fn didl(doc: &str) -> Option<Meta> {
    if doc.trim().is_empty() || doc.trim() == "NOT_IMPLEMENTED" {
        return None;
    }
    let mut m = Meta::default();
    let mut depth = None;
    let _ = xml::walk(doc, |path, item| {
        let name = path.last().map(String::as_str).unwrap_or("");
        match item {
            Item::Open(_) if depth.is_none() && (name == "item" || name == "container") => {
                depth = Some(path.len());
            }
            Item::Text(t) if depth.is_some_and(|d| path.len() == d + 1) => {
                let t = Some(xml::cut(t.trim(), MAX_TEXT));
                match name {
                    "title" => m.title = t,
                    "creator" | "artist" if m.artist.is_none() => m.artist = t,
                    "album" => m.album = t,
                    "albumArtURI" if m.art.is_none() => m.art = t,
                    "streamContent" => m.stream = t,
                    _ => {}
                }
            }
            Item::Close if depth == Some(path.len()) => return false,
            _ => {}
        }
        true
    });
    depth.map(|_| m)
}

/// The playback state as the catalogue names it, from AVTransport's
/// `TransportState`. `TRANSITIONING` (on its way to playing or stopping)
/// gives none: the state it settles in follows.
pub fn playback(state: &str) -> Option<&'static str> {
    match state {
        "PLAYING" => Some("playing"),
        "PAUSED_PLAYBACK" | "PAUSED_RECORDING" => Some("paused"),
        "STOPPED" | "NO_MEDIA_PRESENT" => Some("stopped"),
        _ => None,
    }
}

/// What one AVTransport has reported, kept between its `LastChange`
/// events, which carry only what changed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Transport {
    pub state: Option<String>,
    /// `AVTransportURI`: what was given to play (on Sonos, `x-rincon:` and
    /// the coordinator's id for a speaker in another's group).
    pub uri: Option<String>,
    pub track: Option<Meta>,
    /// Metadata of what was given to play: on Sonos a radio station's name.
    pub source: Option<Meta>,
    /// `CurrentTransportActions`, when the device reports them.
    pub actions: Option<Vec<String>>,
}

impl Transport {
    /// Takes the variables of a `LastChange`, or of an action's answer
    /// renamed to them. Returns whether anything that is reported changed.
    pub fn apply(&mut self, vars: &[Var]) -> bool {
        let before = self.clone();
        for v in vars {
            match v.name.as_str() {
                "TransportState" => self.state = Some(v.val.clone()),
                "AVTransportURI" => self.uri = Some(v.val.clone()),
                "CurrentTrackMetaData" => self.track = didl(&v.val),
                "AVTransportURIMetaData" | "EnqueuedTransportURIMetaData" => {
                    if let Some(m) = didl(&v.val) {
                        self.source = Some(m);
                    } else if v.name == "AVTransportURIMetaData" {
                        self.source = None;
                    }
                }
                "CurrentTransportActions" => {
                    self.actions = Some(
                        v.val
                            .split(',')
                            .map(|a| a.trim().to_owned())
                            .filter(|a| !a.is_empty())
                            .take(32)
                            .collect(),
                    )
                }
                _ => {}
            }
        }
        *self != before
    }

    /// The Sonos speaker whose group this one plays in, when it is not its own.
    pub fn coordinator(&self) -> Option<&str> {
        let rest = self.uri.as_deref()?.strip_prefix("x-rincon:")?;
        rest.starts_with("RINCON_").then_some(rest)
    }

    /// Whether the device says it cannot pause what it plays now (a radio
    /// stream on Sonos), but can stop.
    pub fn cannot_pause(&self) -> bool {
        self.actions.as_ref().is_some_and(|a| {
            !a.iter().any(|x| x.eq_ignore_ascii_case("Pause"))
                && a.iter().any(|x| x.eq_ignore_ascii_case("Stop"))
        })
    }

    /// What plays now, for the catalogue's values: title, artist, album and
    /// the album art's address, resolved against `base`.
    pub fn now_playing(&self, base: &Url) -> [Option<String>; 4] {
        let track = self.track.clone().unwrap_or_default();
        let station = self.source.as_ref().and_then(|s| s.title.clone());
        let looks_like_address = |t: &str| t.contains("://") || t.starts_with("x-");
        let mut title = track
            .title
            .clone()
            .filter(|t| !t.is_empty() && !looks_like_address(t));
        let mut artist = track.artist.clone().filter(|t| !t.is_empty());
        // A radio station: what it plays now ("Artist - Title" or the show),
        // else the station's name.
        if let Some(s) = track
            .stream
            .as_deref()
            .filter(|s| !s.trim().is_empty() && !s.starts_with("ZPSTR_"))
        {
            match s.split_once(" - ") {
                Some((a, t)) if artist.is_none() => {
                    artist = Some(a.trim().to_owned());
                    title = Some(t.trim().to_owned());
                }
                _ => title = Some(s.trim().to_owned()),
            }
        }
        if title.is_none() {
            title = station.filter(|t| !t.is_empty() && !looks_like_address(t));
        }
        let art = track
            .art
            .as_deref()
            .filter(|a| !a.is_empty())
            .and_then(|a| absolute(base, a));
        [title, artist, track.album.filter(|a| !a.is_empty()), art]
    }
}

/// An album art address made absolute: relative ones are on the device;
/// `https` ones are kept as they are.
fn absolute(base: &Url, href: &str) -> Option<String> {
    if href.len() > crate::url::MAX_URL {
        return None;
    }
    if href.starts_with("https://") {
        return Some(href.to_owned());
    }
    base.join(href).map(|u| u.to_string())
}

/// The volume and mute of RenderingControl's master channel.
pub fn master(vars: &[Var]) -> (Option<i64>, Option<bool>) {
    let master = |v: &&Var| v.channel.as_deref().is_none_or(|c| c == "Master");
    let volume = vars
        .iter()
        .filter(master)
        .find(|v| v.name == "Volume")
        .and_then(|v| v.val.trim().parse().ok());
    let mute = vars
        .iter()
        .filter(master)
        .find(|v| v.name == "Mute")
        .and_then(|v| boolean(&v.val));
    (volume, mute)
}

/// A UPnP boolean: `1`, `true`, `yes` or `0`, `false`, `no`.
pub fn boolean(s: &str) -> Option<bool> {
    match s.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" => Some(true),
        "0" | "false" | "no" => Some(false),
        _ => None,
    }
}

/// A Sonos speaker in the household's group layout.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Member {
    pub id: String,
    /// The address of its description.
    pub location: Option<String>,
    /// The speaker that leads its group.
    pub coordinator: String,
    /// Part of another speaker: a sub, a surround, the second of a pair.
    pub invisible: bool,
}

/// The speakers of a `ZoneGroupState` document, at most 128.
pub fn zone_groups(doc: &str) -> Result<Vec<Member>, String> {
    let mut out: Vec<Member> = Vec::new();
    let mut coordinator = String::new();
    xml::walk(doc, |path, item| {
        if let Item::Open(e) = item {
            match path.last().map(String::as_str) {
                Some("ZoneGroup") => coordinator = xml::attr(e, "Coordinator").unwrap_or_default(),
                Some("ZoneGroupMember") | Some("Satellite") if out.len() < 128 => {
                    if let Some(id) = xml::attr(e, "UUID") {
                        out.push(Member {
                            id,
                            location: xml::attr(e, "Location"),
                            coordinator: coordinator.clone(),
                            invisible: xml::attr(e, "Invisible").as_deref() == Some("1")
                                || path.last().is_some_and(|n| n == "Satellite"),
                        });
                    }
                }
                _ => {}
            }
        }
        true
    })?;
    Ok(out)
}

/// The Sonos id (`RINCON_…`) in a UDN.
pub fn rincon(udn: &str) -> Option<&str> {
    let s = udn.strip_prefix("uuid:")?;
    let rest = s.strip_prefix("RINCON_")?;
    let end = rest.find('_').map_or(s.len(), |i| i + "RINCON_".len());
    Some(&s[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    const AVT: &str = include_str!("../tests/data/sonos-avtransport-lastchange.xml");

    #[test]
    fn a_sonos_transport_change_is_read() {
        let vars = last_change(AVT).unwrap();
        let mut t = Transport::default();
        assert!(t.apply(&vars));
        assert_eq!(t.state.as_deref(), Some("PLAYING"));
        assert_eq!(playback(t.state.as_deref().unwrap()), Some("playing"));
        let base = Url::parse("http://192.168.1.20:1400/xml/device_description.xml").unwrap();
        let [title, artist, album, art] = t.now_playing(&base);
        assert_eq!(title.as_deref(), Some("Paper Boats"));
        assert_eq!(artist.as_deref(), Some("The Small Rooms"));
        assert_eq!(album.as_deref(), Some("Blue Hour"));
        assert_eq!(
            art.as_deref(),
            Some("http://192.168.1.20:1400/getaa?s=1&u=x-file-cifs%3a%2f%2fnas%2fmusic%2fpaper-boats.flac")
        );
        assert!(!t.cannot_pause());
        assert_eq!(t.coordinator(), None);
        assert!(!t.apply(&vars), "the same again changes nothing");
    }

    #[test]
    fn a_radio_station_is_named() {
        let track = "&lt;DIDL-Lite xmlns:dc=&quot;http://purl.org/dc/elements/1.1/&quot; xmlns:r=&quot;urn:schemas-rinconnetworks-com:metadata-1-0/&quot; xmlns=&quot;urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/&quot;&gt;&lt;item id=&quot;-1&quot; parentID=&quot;-1&quot;&gt;&lt;dc:title&gt;x-sonosapi-stream:s1234?sid=254&lt;/dc:title&gt;&lt;r:streamContent&gt;Slow River - Northern Wind&lt;/r:streamContent&gt;&lt;/item&gt;&lt;/DIDL-Lite&gt;";
        let station = "&lt;DIDL-Lite xmlns:dc=&quot;http://purl.org/dc/elements/1.1/&quot; xmlns=&quot;urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/&quot;&gt;&lt;item id=&quot;R:0/0/0&quot; parentID=&quot;R:0/0&quot;&gt;&lt;dc:title&gt;Radio Lantern&lt;/dc:title&gt;&lt;/item&gt;&lt;/DIDL-Lite&gt;";
        let doc = format!(
            r#"<Event xmlns="urn:schemas-upnp-org:metadata-1-0/AVT/" xmlns:r="urn:schemas-rinconnetworks-com:metadata-1-0/"><InstanceID val="0">
            <TransportState val="PLAYING"/><CurrentTrackMetaData val="{track}"/><r:EnqueuedTransportURIMetaData val="{station}"/>
            <CurrentTransportActions val="Set, Stop, Play"/></InstanceID></Event>"#
        );
        let mut t = Transport::default();
        t.apply(&last_change(&doc).unwrap());
        let base = Url::parse("http://10.0.0.5:1400/").unwrap();
        let [title, artist, _, art] = t.now_playing(&base);
        assert_eq!(title.as_deref(), Some("Northern Wind"));
        assert_eq!(artist.as_deref(), Some("Slow River"));
        assert_eq!(art, None);
        assert!(t.cannot_pause());
        // Between songs, only the station's name.
        t.track = Some(Meta {
            title: Some("x-sonosapi-stream:s1234".into()),
            ..Default::default()
        });
        assert_eq!(t.now_playing(&base)[0].as_deref(), Some("Radio Lantern"));
    }

    #[test]
    fn a_group_member_names_its_coordinator() {
        let doc = r#"<Event><InstanceID val="0"><AVTransportURI val="x-rincon:RINCON_000E58A0B1C201400"/>
            <TransportState val="PLAYING"/></InstanceID><InstanceID val="1"><TransportState val="STOPPED"/></InstanceID></Event>"#;
        let mut t = Transport::default();
        t.apply(&last_change(doc).unwrap());
        assert_eq!(t.coordinator(), Some("RINCON_000E58A0B1C201400"));
        assert_eq!(t.state.as_deref(), Some("PLAYING"), "only instance 0");
        t.uri = Some("x-rincon-queue:RINCON_48A6B8C3D2E101400#0".into());
        assert_eq!(t.coordinator(), None);
    }

    #[test]
    fn volume_and_mute_of_the_master_channel() {
        let doc = r#"<Event xmlns="urn:schemas-upnp-org:metadata-1-0/RCS/"><InstanceID val="0"><Volume channel="Master" val="17"/>
            <Volume channel="LF" val="100"/><Mute channel="Master" val="0"/><Bass val="0"/></InstanceID></Event>"#;
        assert_eq!(master(&last_change(doc).unwrap()), (Some(17), Some(false)));
        assert_eq!(boolean("true"), Some(true));
        assert_eq!(boolean("x"), None);
    }

    #[test]
    fn transport_states() {
        assert_eq!(playback("PAUSED_PLAYBACK"), Some("paused"));
        assert_eq!(playback("NO_MEDIA_PRESENT"), Some("stopped"));
        assert_eq!(playback("TRANSITIONING"), None);
    }

    #[test]
    fn the_group_layout_is_read() {
        let doc = r#"<ZoneGroupState><ZoneGroups><ZoneGroup Coordinator="RINCON_A01400" ID="RINCON_A01400:12">
            <ZoneGroupMember UUID="RINCON_A01400" Location="http://192.168.1.21:1400/xml/device_description.xml" ZoneName="Living Room">
            <Satellite UUID="RINCON_S01400" Location="http://192.168.1.22:1400/xml/device_description.xml" ZoneName="Living Room" Invisible="1"/>
            </ZoneGroupMember><ZoneGroupMember UUID="RINCON_B01400" Location="http://192.168.1.20:1400/xml/device_description.xml" ZoneName="Kitchen"/>
            </ZoneGroup></ZoneGroups><VanishedDevices/></ZoneGroupState>"#;
        let m = zone_groups(doc).unwrap();
        assert_eq!(m.len(), 3);
        assert_eq!(m[1].id, "RINCON_S01400");
        assert!(m[1].invisible);
        assert_eq!(m[2].coordinator, "RINCON_A01400");
        assert!(!m[2].invisible);
    }

    #[test]
    fn sonos_ids() {
        assert_eq!(
            rincon("uuid:RINCON_48A6B8C3D2E101400_MR"),
            Some("RINCON_48A6B8C3D2E101400")
        );
        assert_eq!(
            rincon("uuid:RINCON_48A6B8C3D2E101400"),
            Some("RINCON_48A6B8C3D2E101400")
        );
        assert_eq!(rincon("uuid:75802409-bccb"), None);
    }

    #[test]
    fn empty_metadata_is_none() {
        assert_eq!(didl(""), None);
        assert_eq!(didl("NOT_IMPLEMENTED"), None);
        assert_eq!(didl("<DIDL-Lite/>"), None);
    }
}
