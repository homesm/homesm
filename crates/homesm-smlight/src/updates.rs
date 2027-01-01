//! SLZB-OS's versions and SMLIGHT's update lists
//! (`docs/modules/smlight.md`, "Firmware updates").
//!
//! - **Versions** are written `v<major>.<minor>.<patch>` with an optional
//!   `.dev<n>`: a development build comes before the release of its number.
//! - **SLZB-OS's own list**, `slzb-06x-ota.php?type=ESP` (the classic ESP32)
//!   or `type=ESPs3` (`system.flags.u`), is `{"fw": [{"rev", "ver", "notes",
//!   "link"}]}`: the newest version newer than the installed one in the
//!   device's channel (`release` takes builds without `.dev`, `dev` those
//!   with it, `any` all); on an Ultima (`system.flags.ult`) nothing below
//!   v3.2.
//! - **A radio's list**, `type=ZB&format=slzb&device=<devType>&idx=<idx>&hw=<hwRev>`,
//!   is an array of `{"type", "baud", "prod", "rev", "notes", "link"}`, `type`
//!   and `rev` being texts: the entries of the radio's firmware type (by its
//!   mode), in the channel (`release`: `prod`; `dev`: not `prod`; `any`:
//!   all), newest `rev` first, newer than the radio's `fw.version` (none
//!   while that is not known). The server picks the right chip's firmware for a model with two radios
//!   itself, so the module keeps no model table.
//! - **Notes** are HTML: tags out, entities decoded, white space collapsed,
//!   at most 500 characters.

use serde_json::Value;

/// The lowest SLZB-OS the module works with: the first with API v3.
pub const SLZB_MINIMUM: &str = "v3.4.5.dev1";
/// Characters of notes kept (the protocol's limit).
pub const MAX_NOTES: usize = 500;
/// Entries read from one list, at most.
pub const MAX_ENTRIES: usize = 400;

/// A version as SLZB-OS writes it, for comparing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    major: u32,
    minor: u32,
    patch: u32,
    /// `.dev<n>`; a release sorts after every development build of its number.
    dev: u32,
}

impl Version {
    /// Reads `v3.4.5`, `v3.4.5.dev1`, `3.4.5`; a missing minor or patch is 0.
    pub fn parse(s: &str) -> Option<Version> {
        let s = s.trim();
        let s = s.strip_prefix(['v', 'V']).unwrap_or(s);
        let (base, dev) = match s.split_once(".dev") {
            Some((b, d)) => (b, d.trim().parse::<u32>().ok()?),
            None => (s, u32::MAX),
        };
        let mut n = base.split('.').map(|p| p.trim().parse::<u32>());
        let major = n.next()?.ok()?;
        let minor = n.next().unwrap_or(Ok(0)).ok()?;
        let patch = n.next().unwrap_or(Ok(0)).ok()?;
        Some(Version {
            major,
            minor,
            patch,
            dev,
        })
    }

    pub fn is_dev(&self) -> bool {
        self.dev != u32::MAX
    }
}

/// A firmware a device can take: what the person sees, and what the device
/// is told to install.
#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    /// `v3.4.5` for SLZB-OS, `20260416` for a radio.
    pub version: String,
    pub notes: Option<String>,
    /// The image's `https://` address, which the device downloads itself.
    pub link: String,
    /// For a radio: its serial speed and whether it is a release build.
    pub baud: Option<u64>,
    pub prod: bool,
}

/// The update channel of an SLZB device (`updates.channel`).
fn channel_takes(channel: &str, dev: bool) -> bool {
    match channel {
        "release" => !dev,
        "dev" => dev,
        _ => true,
    }
}

/// The newest SLZB-OS of `list` newer than `installed`, in `channel`.
pub fn core_offer(list: &Value, installed: &str, channel: &str, ultima: bool) -> Option<Offer> {
    let installed = Version::parse(installed)?;
    let floor = Version::parse("v3.2.0.dev0")?;
    list["fw"]
        .as_array()?
        .iter()
        .take(MAX_ENTRIES)
        .filter_map(|e| {
            let ver = e["ver"].as_str()?;
            let v = Version::parse(ver)?;
            let link = e["link"].as_str().filter(|l| l.starts_with("https://"))?;
            Some((v, ver, link, e))
        })
        .filter(|(v, ..)| *v > installed && channel_takes(channel, v.is_dev()))
        .filter(|(v, ..)| !ultima || *v >= floor)
        .max_by_key(|(v, ..)| *v)
        .map(|(_, ver, link, e)| Offer {
            version: ver.to_owned(),
            notes: e["notes"].as_str().map(plain_text).filter(|n| !n.is_empty()),
            link: link.to_owned(),
            baud: None,
            prod: !ver.contains(".dev"),
        })
}

/// The firmware type of the update server for a radio's mode
/// (SLZB-OS's page, `FW_TYPE`).
pub fn firmware_type(mode: &str) -> Option<u32> {
    Some(match mode {
        "coordinator" | "zigbee_hub" => 0,
        "router" => 1,
        "thread_rcp" | "thread_br" => 2,
        "multipan" => 3,
        "zwave_eu" => 5,
        "zwave_us" => 6,
        "zwave_anz" => 7,
        _ => return None,
    })
}

/// A number the list writes as a text or a number.
fn number(v: &Value) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

/// The newest radio firmware of `list` for `mode` in `channel`, newer than
/// `installed` (`fw.version`, the firmware's date). A radio whose firmware
/// the device does not know is offered none: newer cannot be told from
/// older.
pub fn radio_offer(list: &Value, mode: &str, installed: Option<u64>, channel: &str) -> Option<Offer> {
    let installed = installed?;
    let ty = u64::from(firmware_type(mode)?);
    list.as_array()?
        .iter()
        .take(MAX_ENTRIES)
        .filter_map(|e| {
            let rev = number(&e["rev"])?;
            let link = e["link"].as_str().filter(|l| l.starts_with("https://"))?;
            Some((rev, link, e))
        })
        .filter(|(_, _, e)| number(&e["type"]) == Some(ty))
        .filter(|(_, _, e)| {
            let prod = e["prod"].as_bool().unwrap_or(false);
            channel_takes(channel, !prod)
        })
        .filter(|(rev, ..)| *rev > installed)
        .max_by_key(|(rev, ..)| *rev)
        .map(|(rev, link, e)| Offer {
            version: rev.to_string(),
            notes: e["notes"].as_str().map(plain_text).filter(|n| !n.is_empty()),
            link: link.to_owned(),
            baud: number(&e["baud"]),
            prod: e["prod"].as_bool().unwrap_or(false),
        })
}

/// HTML as plain text: tags out (a line break or a list item as a space),
/// the usual entities decoded, white space collapsed, at most
/// [`MAX_NOTES`] characters.
pub fn plain_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len().min(MAX_NOTES * 2));
    let mut in_tag = false;
    let mut chars = html.chars().peekable();
    while let Some(c) = chars.next() {
        if in_tag {
            if c == '>' {
                in_tag = false;
                out.push(' ');
            }
            continue;
        }
        match c {
            '<' => in_tag = true,
            '&' => {
                let mut entity = String::new();
                while let Some(&n) = chars.peek() {
                    if n == ';' || entity.len() > 8 || n.is_whitespace() {
                        break;
                    }
                    entity.push(n);
                    chars.next();
                }
                let ended = chars.peek() == Some(&';');
                let decoded = match entity.as_str() {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" | "#39" => Some('\''),
                    "nbsp" => Some(' '),
                    e if e.starts_with("#x") => {
                        u32::from_str_radix(&e[2..], 16).ok().and_then(char::from_u32)
                    }
                    e if e.starts_with('#') => e[1..].parse::<u32>().ok().and_then(char::from_u32),
                    _ => None,
                };
                match decoded {
                    Some(d) if ended => {
                        chars.next();
                        out.push(d);
                    }
                    _ => {
                        out.push('&');
                        out.push_str(&entity);
                    }
                }
            }
            c => out.push(c),
        }
        if out.len() > MAX_NOTES * 8 {
            break;
        }
    }
    let collapsed = out.split_whitespace().collect::<Vec<_>>().join(" ");
    let collapsed = collapsed.replace(" .", ".").replace(" ,", ",");
    cut(&collapsed, MAX_NOTES)
}

/// At most `max` characters, ending with "…" when cut.
pub fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut t: String = s.chars().take(max.saturating_sub(1)).collect();
    t.push('…');
    t
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;
    use serde_json::json;

    const ESPS3: &str = include_str!("../tests/fixtures/ultima3/esps3.json");
    const ZB0: &str = include_str!("../tests/fixtures/ultima3/zb0.json");
    const ZB1: &str = include_str!("../tests/fixtures/ultima3/zb1.json");

    #[test]
    fn versions_compare_as_slzb_os_writes_them() {
        let v = |s| Version::parse(s).unwrap();
        assert!(v("v3.4.5.dev0") < v("v3.4.5.dev1"));
        assert!(v("v3.4.5.dev1") < v("v3.4.5"));
        assert!(v("v3.4.5") < v("v3.4.6.dev0"));
        assert!(v("v2.7.6") < v(SLZB_MINIMUM));
        assert!(v("v3.10.0") > v("v3.9.9"));
        assert_eq!(v("3.4.5"), v("v3.4.5"));
        assert_eq!(v("v2.3"), v("v2.3.0"));
        assert!(v("v3.4.5.dev1").is_dev());
        assert!(Version::parse("abc").is_none());
        assert!(Version::parse("v3.x").is_none());
    }

    #[test]
    fn slzb_os_list_of_the_ultima3_is_read() {
        let list: Value = serde_json::from_str(ESPS3).unwrap();
        let entries = list["fw"].as_array().unwrap();
        assert!(!entries.is_empty());
        // The Ultima3 runs v3.4.5.dev1, the newest the list names: nothing to offer.
        assert_eq!(core_offer(&list, "v3.4.5.dev1", "any", true), None);
        // An older one is offered the newest of its channel.
        let o = core_offer(&list, "v3.2.0", "any", true).unwrap();
        assert!(Version::parse(&o.version).unwrap() > Version::parse("v3.2.0").unwrap());
        assert!(o.link.starts_with("https://"), "{o:?}");
        let notes = o.notes.unwrap();
        assert!(!notes.contains('<'), "{notes}");
        assert!(notes.chars().count() <= MAX_NOTES);
        let r = core_offer(&list, "v3.0.0", "release", true);
        if let Some(r) = r {
            assert!(!r.version.contains(".dev"), "{r:?}");
            assert!(r.prod);
        }
        let d = core_offer(&list, "v3.0.0", "dev", true).unwrap();
        assert!(d.version.contains(".dev"), "{d:?}");
    }

    #[test]
    fn an_ultima_takes_nothing_below_v3_2() {
        let list = json!({"fw": [
            {"rev": "1", "ver": "v3.1.9", "link": "https://u/a.bin"},
            {"rev": "2", "ver": "v2.9.0", "link": "https://u/b.bin"},
        ]});
        assert_eq!(core_offer(&list, "v2.0.0", "any", true), None);
        assert_eq!(
            core_offer(&list, "v2.0.0", "any", false).unwrap().version,
            "v3.1.9"
        );
        // An address that is not https is never offered.
        let plain = json!({"fw": [{"ver": "v9.0.0", "link": "http://u/c.bin"}]});
        assert_eq!(core_offer(&plain, "v2.0.0", "any", false), None);
    }

    #[test]
    fn radio_lists_of_the_ultima3_are_read() {
        let zb0: Value = serde_json::from_str(ZB0).unwrap();
        // Radio 1 (EFR32MG24) runs Thread RCP 20260601: nothing newer.
        assert_eq!(radio_offer(&zb0, "thread_rcp", Some(20260601), "any"), None);
        // With an older one, the newest RCP build of the channel.
        let o = radio_offer(&zb0, "thread_rcp", Some(20251101), "any").unwrap();
        assert_eq!(o.version, "20260416");
        assert_eq!(o.baud, Some(460800));
        assert!(!o.prod);
        let o = radio_offer(&zb0, "thread_rcp", Some(20251101), "release").unwrap();
        assert_eq!(o.version, "20251218");
        assert!(o.prod);
        // A coordinator takes type 0 only.
        let o = radio_offer(&zb0, "coordinator", Some(20240101), "release").unwrap();
        assert_eq!(o.version, "20250212");
        assert_eq!(o.baud, Some(115200));
        // Radio 2 (CC2674P10) has no known version: nothing is offered.
        let zb1: Value = serde_json::from_str(ZB1).unwrap();
        assert_eq!(radio_offer(&zb1, "coordinator", None, "any"), None);
        let o = radio_offer(&zb1, "coordinator", Some(20240101), "any").unwrap();
        assert!(o.version.starts_with("20"), "{o:?}");
        let notes = o.notes.unwrap();
        assert!(!notes.contains("<b>"), "{notes}");
        assert!(notes.chars().count() <= MAX_NOTES);
        // A mode without a firmware type gets nothing.
        assert_eq!(radio_offer(&zb0, "remote_router", None, "any"), None);
    }

    #[test]
    fn notes_become_plain_text() {
        assert_eq!(
            plain_text("<b>Fix</b> &amp; <i>more</i><br>- line&nbsp;two &lt;3 &#39;x&#x27;"),
            "Fix & more - line two <3 'x'"
        );
        assert_eq!(plain_text("a &unknown; b & c"), "a &unknown; b & c");
        let long = "x ".repeat(800);
        assert_eq!(plain_text(&long).chars().count(), MAX_NOTES);
        assert!(plain_text(&long).ends_with('…'));
    }
}
