//! A printer as HomeSM sees it: what Get-Printer-Attributes says, turned
//! into a device with its state and one part per supply, and into
//! readings: the state (idle, printing, stopped), what needs attention in
//! plain words, and each ink's or toner's level. What SNMP adds (the page
//! count, the units IPP does not list) is described here too, and read in
//! `mib.rs`.

use homesm_base::Data;
use homesm_protocol::{Availability, Device, Identifier, Part, PartCapability, Versions};
use serde::{Deserialize, Serialize};

use crate::ipp::Answer;

/// Supplies kept per printer, at most; units read over SNMP likewise.
pub const MAX_SUPPLIES: usize = 16;
/// Names are cut to this many characters; what needs attention to this
/// many.
pub(crate) const MAX_LABEL: usize = 60;
const MAX_REASONS: usize = 200;

pub const MAIN: &str = "main";

pub(crate) fn cut(s: &str, n: usize) -> String {
    s.trim().chars().take(n).collect()
}

/// One supply: an ink cartridge, a toner.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Supply {
    /// Its place in the printer's lists (`marker-names` and the others).
    pub index: usize,
    /// The printer's own name for it.
    pub name: String,
    /// `ink-cartridge`, `toner`…
    #[serde(default)]
    pub kind: String,
    /// The printer tells its level.
    #[serde(default)]
    pub level: bool,
}

impl Supply {
    pub fn part(&self) -> String {
        format!("supply_{}", self.index)
    }
}

/// A replaceable unit read over SNMP that IPP does not list: a drum, a
/// belt, a fuser.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Unit {
    /// `supply_mib_N` for the Printer MIB's row N; `drum`, `belt`… for a
    /// Brother's maintenance values.
    pub part: String,
    pub name: String,
    /// `opc`, `fuser`, `transfer-unit`…
    #[serde(default)]
    pub kind: String,
    /// The printer tells its share left.
    #[serde(default)]
    pub level: bool,
}

/// What a printer is, kept so that it is described the same while it
/// cannot be reached.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    /// `printer-uuid` without `urn:uuid:`.
    #[serde(default)]
    pub uuid: String,
    /// `printer-make-and-model`.
    #[serde(default)]
    pub make_and_model: String,
    /// `printer-info`, else `printer-name`: its own name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub firmware: String,
    #[serde(default)]
    pub supplies: Vec<Supply>,
    /// Read over SNMP: it tells how many pages it has printed.
    #[serde(default)]
    pub pages: bool,
    /// Read over SNMP: the units IPP does not list.
    #[serde(default)]
    pub units: Vec<Unit>,
}

/// A container that fills up, as a printer's waste ink or toner: not a
/// supply.
pub(crate) fn is_waste(kind: &str) -> bool {
    kind.starts_with("waste")
}

impl Profile {
    pub fn build(a: &Answer) -> Profile {
        let text = |n: &str| {
            a.first(n)
                .and_then(|v| v.text())
                .map(|s| cut(s, MAX_LABEL))
                .filter(|s| !s.is_empty())
        };
        let names = a.texts("marker-names");
        let kinds = a.texts("marker-types");
        let levels = a.ints("marker-levels");
        let mut supplies = Vec::new();
        for (index, name) in names.iter().enumerate() {
            if supplies.len() >= MAX_SUPPLIES {
                break;
            }
            let kind = kinds.get(index).copied().unwrap_or_default();
            if is_waste(kind) {
                continue;
            }
            supplies.push(Supply {
                index,
                name: cut(name, MAX_LABEL),
                kind: cut(kind, MAX_LABEL),
                level: levels.get(index).copied().flatten().is_some_and(|l| l >= 0),
            });
        }
        let uuid = text("printer-uuid")
            .map(|u| u.strip_prefix("urn:uuid:").unwrap_or(&u).to_ascii_lowercase())
            .unwrap_or_default();
        Profile {
            uuid,
            make_and_model: text("printer-make-and-model").unwrap_or_default(),
            name: text("printer-info").or_else(|| text("printer-name")),
            firmware: text("printer-firmware-string-version").unwrap_or_default(),
            supplies,
            pages: false,
            units: Vec::new(),
        }
    }

    /// The maker and the model: the first word of its make and model, and
    /// the rest.
    fn maker_model(&self) -> (Option<String>, Option<String>) {
        let mm = self.make_and_model.trim();
        match mm.split_once(' ') {
            Some((maker, model)) if !model.trim().is_empty() => {
                (Some(maker.to_owned()), Some(model.trim().to_owned()))
            }
            _ if !mm.is_empty() => (None, Some(mm.to_owned())),
            _ => (None, None),
        }
    }
}

/// The device id from its UUID: `printer_` and its 32 hexadecimal digits.
pub fn device_id(uuid: &str) -> Option<String> {
    let hex: String = uuid.chars().filter(char::is_ascii_hexdigit).collect();
    (hex.len() == 32).then(|| format!("printer_{}", hex.to_ascii_lowercase()))
}

/// The device as the protocol describes it.
pub fn describe(id: &str, host: &str, p: &Profile, availability: Availability) -> Device {
    let printer = PartCapability::new("printer");
    let printer = if p.pages {
        printer.with_values(&["pages"])
    } else {
        printer
    };
    let mut parts = vec![
        Part::new(MAIN, vec![printer])
            .kind("printer")
            .label(p.name.clone()),
    ];
    let supply = |level: bool| {
        let cap = PartCapability::new("supply_level");
        if level { cap.with_values(&["level"]) } else { cap }
    };
    for s in &p.supplies {
        parts.push(Part::new(s.part(), vec![supply(s.level)]).label(s.name.clone()));
    }
    for u in &p.units {
        parts.push(Part::new(u.part.clone(), vec![supply(u.level)]).label(u.name.clone()));
    }
    let identifier = if p.uuid.is_empty() {
        Identifier::new("ip", host)
    } else {
        Identifier::new("vendor", format!("ipp:urn:uuid:{}", p.uuid))
    };
    let (maker, model) = p.maker_model();
    Device::new(id, vec![identifier], availability, parts)
        .maker(maker)
        .model(model)
        .versions((!p.firmware.is_empty()).then(|| Versions::new().software(p.firmware.clone())))
        .kind("printer")
}

/// A reason in plain words, or nothing for one that says nothing to a
/// person (`none`, a report, a maker's own).
pub fn reason(keyword: &str) -> Option<&'static str> {
    // Reports are the least severe and change nothing about printing.
    if keyword.ends_with("-report") {
        return None;
    }
    let k = keyword
        .strip_suffix("-warning")
        .or_else(|| keyword.strip_suffix("-error"))
        .unwrap_or(keyword);
    Some(match k {
        "media-needed" => "Paper needed",
        "media-jam" => "Paper jam",
        "media-empty" => "Out of paper",
        "media-low" => "Paper low",
        "moving-to-paused" => "Pausing",
        "paused" => "Paused",
        "shutdown" => "Shut down",
        "connecting-to-device" => "Connecting to the printer",
        "timed-out" => "The printer does not answer",
        "stopping" => "Stopping",
        "stopped-partly" => "Partly stopped",
        "toner-low" => "Toner low",
        "toner-empty" => "Out of toner",
        "spool-area-full" => "No room for more print jobs",
        "cover-open" => "A cover is open",
        "interlock-open" => "An interlock is open",
        "door-open" => "A door is open",
        "input-tray-missing" => "A paper tray is missing",
        "output-tray-missing" => "An output tray is missing",
        "output-area-almost-full" => "The output tray is almost full",
        "output-area-full" => "The output tray is full",
        "marker-supply-low" => "Ink or toner low",
        "marker-supply-empty" => "Out of ink or toner",
        "marker-ink-almost-empty" => "Ink low",
        "marker-toner-cartridge-missing" => "A toner cartridge is missing",
        "marker-waste-almost-full" => "The waste container is almost full",
        "marker-waste-full" => "The waste container is full",
        "fuser-over-temp" => "The fuser is too hot",
        "fuser-under-temp" => "The fuser is too cold",
        "opc-near-eol" => "The drum is near the end of its life",
        "opc-life-over" => "The drum is worn out",
        "developer-low" => "Developer low",
        "developer-empty" => "Out of developer",
        "interpreter-resource-unavailable" => "A font or form is missing",
        "deactivated" => "Switched off by its administrator",
        "hold-new-jobs" => "Holding new jobs",
        "offline" => "Offline",
        "other" => "Something needs attention",
        _ => return None,
    })
}

/// What needs attention, in plain words: "Out of paper; Toner low".
pub fn reasons(keywords: &[&str]) -> String {
    let mut out: Vec<&str> = Vec::new();
    for k in keywords {
        if let Some(r) = reason(k)
            && !out.contains(&r)
        {
            out.push(r);
        }
    }
    let s = out.join("; ");
    if s.chars().count() > MAX_REASONS {
        cut(&s, MAX_REASONS)
    } else {
        s
    }
}

/// A reading: part, capability, value, data.
#[derive(Debug, Clone, PartialEq)]
pub struct Read {
    pub part: String,
    pub capability: &'static str,
    pub value: &'static str,
    pub data: Data,
}

/// A supply's state from its level and the printer's low mark: `empty`
/// at 0, `low` at or below the mark, `ok` above it or with "some left"
/// (-3); no value when the printer cannot tell (-1, -2).
fn supply_state(level: Option<i32>, low: Option<i32>) -> Option<&'static str> {
    match level? {
        0 => Some("empty"),
        l if l > 0 => Some(if low.is_some_and(|m| l <= m) { "low" } else { "ok" }),
        -3 => Some("ok"),
        _ => None,
    }
}

/// The readings in an answer.
pub fn readings(p: &Profile, a: &Answer) -> Vec<Read> {
    let mut out = Vec::new();
    let mut push = |part: String, capability, value, data| {
        out.push(Read {
            part,
            capability,
            value,
            data,
        });
    };
    let state = match a.first("printer-state").and_then(|v| v.int()) {
        Some(3) => Some("idle"),
        Some(4) => Some("printing"),
        Some(5) => Some("stopped"),
        _ => None,
    };
    push(
        MAIN.into(),
        "printer",
        "state",
        state.map_or(Data::Null, |s| Data::Text(s.into())),
    );
    push(
        MAIN.into(),
        "printer",
        "reasons",
        Data::Text(reasons(&a.texts("printer-state-reasons"))),
    );
    let levels = a.ints("marker-levels");
    let lows = a.ints("marker-low-levels");
    for s in &p.supplies {
        let level = levels.get(s.index).copied().flatten();
        let low = lows.get(s.index).copied().flatten();
        let st = supply_state(level, low);
        push(
            s.part(),
            "supply_level",
            "state",
            st.map_or(Data::Null, |x| Data::Text(x.into())),
        );
        if s.level {
            let d = match level {
                Some(l) if (0..=100).contains(&l) => Data::Number(f64::from(l)),
                _ => Data::Null,
            };
            push(s.part(), "supply_level", "level", d);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipp::build::*;
    use crate::ipp::parse;
    use homesm_base::catalogue::Catalogue;

    fn inkjet(state: i32, reasons: &[&str], levels: &[i32]) -> Answer {
        parse(&answer(
            0,
            &[
                ints("printer-state", ENUMERATION, &[state]),
                texts("printer-state-reasons", KEY, reasons),
                texts("printer-name", NAME_TAG, &["OfficeJet_Pro_9010"]),
                texts(
                    "printer-info",
                    TEXT_TAG,
                    &["HP OfficeJet Pro 9010 series [8A1B2C]"],
                ),
                texts(
                    "printer-make-and-model",
                    TEXT_TAG,
                    &["HP OfficeJet Pro 9010 series"],
                ),
                texts(
                    "printer-uuid",
                    URI_TAG,
                    &["urn:uuid:4509A320-7AB2-4C5C-8F8A-6C2B8E7D1F30"],
                ),
                texts("printer-firmware-string-version", TEXT_TAG, &["2311A"]),
                texts(
                    "marker-names",
                    NAME_TAG,
                    &[
                        "Black Cartridge",
                        "Cyan Cartridge",
                        "Magenta Cartridge",
                        "Yellow Cartridge",
                        "Waste Ink",
                    ],
                ),
                texts(
                    "marker-types",
                    KEY,
                    &[
                        "ink-cartridge",
                        "ink-cartridge",
                        "ink-cartridge",
                        "ink-cartridge",
                        "waste-ink",
                    ],
                ),
                texts(
                    "marker-colors",
                    NAME_TAG,
                    &["#000000", "#00FFFF", "#FF00FF", "#FFFF00", "none"],
                ),
                ints("marker-levels", INT, levels),
                ints("marker-low-levels", INT, &[10, 10, 10, 10, 0]),
                ints("marker-high-levels", INT, &[100, 100, 100, 100, 90]),
            ],
        ))
        .unwrap()
    }

    fn get(r: &[Read], part: &str, value: &str) -> Option<Data> {
        r.iter()
            .find(|x| x.part == part && x.value == value)
            .map(|x| x.data.clone())
    }

    #[test]
    fn an_inkjet_is_described() {
        let a = inkjet(3, &["none"], &[60, 8, 0, -3, 40]);
        let p = Profile::build(&a);
        assert_eq!(p.uuid, "4509a320-7ab2-4c5c-8f8a-6c2b8e7d1f30");
        assert_eq!(p.supplies.len(), 4, "the waste ink is not a supply");
        assert!(!p.supplies[3].level, "yellow says only that some is left");
        let id = device_id(&p.uuid).unwrap();
        assert_eq!(id, "printer_4509a3207ab24c5c8f8a6c2b8e7d1f30");
        let d = describe(&id, "192.168.1.30:631", &p, Availability::Online);
        assert_eq!(d.maker.as_deref(), Some("HP"));
        assert_eq!(d.model.as_deref(), Some("OfficeJet Pro 9010 series"));
        assert_eq!(d.kind.as_deref(), Some("printer"));
        assert_eq!(
            d.identifiers[0].value,
            "ipp:urn:uuid:4509a320-7ab2-4c5c-8f8a-6c2b8e7d1f30"
        );
        assert_eq!(
            d.parts[0].label.as_deref(),
            Some("HP OfficeJet Pro 9010 series [8A1B2C]")
        );
        assert_eq!(d.parts[2].label.as_deref(), Some("Cyan Cartridge"));
        let cat = Catalogue::get();
        assert!(cat.kind("printer").is_some());
        for part in &d.parts {
            for pc in &part.capabilities {
                let cap = cat.capability(&pc.capability).unwrap();
                for v in &pc.values {
                    assert!(cap.value(v).unwrap().optional, "{v}");
                }
            }
        }
        let r = readings(&p, &a);
        assert_eq!(get(&r, MAIN, "state"), Some(Data::Text("idle".into())));
        assert_eq!(get(&r, MAIN, "reasons"), Some(Data::Text(String::new())));
        assert_eq!(get(&r, "supply_0", "level"), Some(Data::Number(60.0)));
        assert_eq!(get(&r, "supply_0", "state"), Some(Data::Text("ok".into())));
        assert_eq!(get(&r, "supply_1", "state"), Some(Data::Text("low".into())));
        assert_eq!(get(&r, "supply_2", "state"), Some(Data::Text("empty".into())));
        assert_eq!(get(&r, "supply_3", "state"), Some(Data::Text("ok".into())));
        assert_eq!(get(&r, "supply_3", "level"), None);
    }

    #[test]
    fn what_needs_attention_is_said_in_plain_words() {
        let a = inkjet(
            5,
            &[
                "media-empty-error",
                "toner-low-warning",
                "cover-open",
                "other-report",
                "com.hp-vendor-thing",
            ],
            &[60, 8, 5, -2, 40],
        );
        let p = Profile::build(&a);
        let r = readings(&p, &a);
        assert_eq!(get(&r, MAIN, "state"), Some(Data::Text("stopped".into())));
        assert_eq!(
            get(&r, MAIN, "reasons"),
            Some(Data::Text("Out of paper; Toner low; A cover is open".into()))
        );
        assert_eq!(reasons(&["media-low-warning", "media-low"]), "Paper low");
        assert_eq!(reason("none"), None);
        // A level the printer cannot tell has no state.
        assert_eq!(supply_state(Some(-2), Some(10)), None);
        assert_eq!(supply_state(Some(-1), None), None);
    }

    #[test]
    fn what_snmp_adds_is_described() {
        let mut p = Profile {
            uuid: "6f1c2e3d-4a5b-46c7-8899-00aabbccddee".into(),
            make_and_model: "Brother HL-L2350DW series".into(),
            supplies: vec![Supply {
                index: 0,
                name: "Black Toner".into(),
                kind: "toner-cartridge".into(),
                level: false,
            }],
            pages: true,
            units: vec![
                Unit {
                    part: "drum".into(),
                    name: "Drum Unit".into(),
                    kind: "opc".into(),
                    level: true,
                },
                Unit {
                    part: "supply_mib_5".into(),
                    name: "Belt".into(),
                    kind: "transfer-unit".into(),
                    level: false,
                },
            ],
            ..Profile::default()
        };
        let d = describe("printer_x", "10.0.0.9:631", &p, Availability::Online);
        let parts: Vec<&str> = d.parts.iter().map(|p| p.part.as_str()).collect();
        assert_eq!(parts, vec![MAIN, "supply_0", "drum", "supply_mib_5"]);
        assert_eq!(d.parts[0].capabilities[0].values, vec!["pages"]);
        assert_eq!(d.parts[2].label.as_deref(), Some("Drum Unit"));
        assert_eq!(d.parts[2].capabilities[0].values, vec!["level"]);
        assert!(d.parts[3].capabilities[0].values.is_empty());
        let cat = Catalogue::get();
        for part in &d.parts {
            for pc in &part.capabilities {
                let cap = cat.capability(&pc.capability).unwrap();
                for v in &pc.values {
                    assert!(cap.value(v).unwrap().optional, "{v}");
                }
            }
        }
        // The file keeps it, and reads a profile written without it.
        let text = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<Profile>(&text).unwrap(), p);
        let old: Profile = serde_json::from_str(r#"{"uuid": "x", "supplies": []}"#).unwrap();
        assert!(!old.pages && old.units.is_empty());
        p.pages = false;
        let d = describe("printer_x", "10.0.0.9:631", &p, Availability::Online);
        assert!(d.parts[0].capabilities[0].values.is_empty());
    }

    #[test]
    fn a_printer_without_supplies_or_uuid() {
        let a = parse(&answer(
            0,
            &[
                ints("printer-state", ENUMERATION, &[4]),
                texts("printer-make-and-model", TEXT_TAG, &["Generic"]),
            ],
        ))
        .unwrap();
        let p = Profile::build(&a);
        assert!(p.uuid.is_empty() && p.supplies.is_empty());
        assert_eq!(device_id(&p.uuid), None);
        let d = describe("printer_x", "10.0.0.9:631", &p, Availability::Online);
        assert_eq!(d.identifiers[0].scheme, "ip");
        assert_eq!(d.maker, None);
        assert_eq!(d.model.as_deref(), Some("Generic"));
        assert_eq!(d.parts.len(), 1);
        let r = readings(&p, &a);
        assert_eq!(get(&r, MAIN, "state"), Some(Data::Text("printing".into())));
    }
}
