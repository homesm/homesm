//! Finding a described device on the home network by mDNS
//! (`docs/contracts/device-descriptions.md`, "Finding a device on the
//! network"; `docs/modules/described.md`, "Finding a device").
//!
//! The module asks once for the service types its descriptions name and
//! listens for 3 s, only inside a conversation that is open (adding a device,
//! Reconnect, trying a description), through the kit's one question
//! ([`homesm_modkit::mdns`]). An answer is input from anything on the
//! network, so what is taken from it is held to limits here:
//!
//! - it came from an IPv4 address of the home network (private or
//!   link-local) that is not this machine's own; an answer from any other
//!   address is left out (the kit's socket hears IPv4 only);
//! - an instance's name is at most [`NAME_MAX`] bytes, one DNS label, and
//!   holds no control or hidden character; one that breaks either is left
//!   out, never shown;
//! - the kit's own limits hold for every answer: 9,000 bytes read, 64
//!   records, 32 TXT entries of at most 120 characters, 64 answers kept;
//! - at most [`limits::FOUND`] entries are kept in a conversation, and none
//!   is stored: a device added from one keeps its announced name, nothing
//!   else.
//!
//! [`SERVICES`] reads `contracts/mdns-services.json`: the generic service
//! types an entry of `match` must narrow, and the types of HomeSM's own
//! modules, which a description from the marketplace names none of.

use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, LazyLock};

use homesm_modkit::mdns::{self, Answer};
use serde::Deserialize;
use serde_json::Value;

use crate::desc::{Description, Match, Model};
use crate::device::Settings;
use crate::limits;
use crate::pattern::Pattern;

/// The longest instance name taken from an answer, in bytes: one DNS label.
pub const NAME_MAX: usize = 63;
/// TXT keys one entry of `match` names, at most, and the longest value or
/// pattern it gives, in characters (the kit keeps 120 characters of a value).
pub const TXT_KEYS: usize = 16;
pub const TXT_VALUE: usize = 120;
/// The longest TXT key an entry of `match` names, in characters.
pub const TXT_KEY: usize = 32;
/// The longest pattern over an instance's name, in characters.
pub const NAME_PATTERN: usize = 200;

/// The fixed characters a pattern must begin with, in each of its
/// alternatives, to narrow a generic service type.
pub const NARROW: usize = 3;

#[derive(Deserialize)]
struct ServicesFile {
    format: u32,
    generic: Vec<String>,
    modules: BTreeMap<String, Vec<String>>,
    /// The devices a module finds by a generic type and the start of their
    /// name.
    #[serde(default)]
    named: BTreeMap<String, Vec<Named>>,
}

#[derive(Deserialize)]
struct Named {
    service: String,
    prefix: String,
}

/// `contracts/mdns-services.json`, read once. `None` when it cannot be read,
/// which a test rules out: every type then counts as generic and as a
/// module's, so that nothing is let through.
static SERVICES: LazyLock<Option<ServicesFile>> = LazyLock::new(|| {
    serde_json::from_str::<ServicesFile>(include_str!("../../../contracts/mdns-services.json"))
        .ok()
        .filter(|f| f.format == 1)
});

/// Whether many kinds of device announce this service type, so that an
/// entry of `match` must narrow it with a name or a TXT entry.
pub fn generic(service: &str) -> bool {
    SERVICES
        .as_ref()
        .is_none_or(|f| f.generic.iter().any(|g| g == service))
}

/// The module of HomeSM that finds its devices by this service type, if one
/// does.
pub fn module_of(service: &str) -> Option<&'static str> {
    match SERVICES.as_ref() {
        None => Some("HomeSM"),
        Some(f) => f
            .modules
            .iter()
            .find(|(_, types)| types.iter().any(|t| t == service))
            .map(|(m, _)| m.as_str()),
    }
}

/// The module of HomeSM that finds its devices by this generic service type
/// and a start of their name that an entry's name could have: `starts` are
/// the fixed starts of the entry's name pattern ([`crate::pattern::fixed_starts`]),
/// `None` when it has none, which could be any name. Compared without case,
/// as the modules compare.
pub fn named_by(service: &str, starts: Option<&[String]>) -> Option<&'static str> {
    let Some(f) = SERVICES.as_ref() else {
        return Some("HomeSM");
    };
    f.named
        .iter()
        .find(|(_, list)| {
            list.iter().any(|n| {
                n.service == service
                    && starts.is_none_or(|starts| {
                        starts.iter().any(|s| {
                            let s = s.to_lowercase();
                            s.starts_with(&n.prefix) || n.prefix.starts_with(&s)
                        })
                    })
            })
        })
        .map(|(m, _)| m.as_str())
}

/// A service type as `match` writes it: `_name._tcp` or `_name._udp`, the
/// name lower-case letters, digits and hyphens.
pub fn valid_service(s: &str) -> bool {
    let Some(name) = s.strip_suffix("._tcp").or_else(|| s.strip_suffix("._udp")) else {
        return false;
    };
    let Some(name) = name.strip_prefix('_') else {
        return false;
    };
    s.len() <= 70
        && !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// What an entry of `match` wants of a TXT key's value.
#[derive(Debug, Clone)]
pub enum Txt {
    /// `*`: the key is there.
    Present,
    Exact(String),
    /// Written anchored, `^...$`.
    Pattern(Pattern),
}

/// An mDNS entry of `match`, checked and compiled.
#[derive(Debug, Clone)]
pub struct Entry {
    /// `_example-plug._tcp`.
    pub service: String,
    pub name: Option<Pattern>,
    /// The pattern as written, for the reach line.
    pub name_text: Option<String>,
    /// The fixed characters each alternative of the name's pattern begins
    /// with ([`crate::pattern::fixed_starts`]).
    pub name_starts: Option<Vec<String>>,
    /// By key, in lower case; with the value as written, for the reach line.
    pub txt: Vec<(String, Txt, String)>,
}

/// A pattern over what a device announces: written anchored as a whole
/// (every alternative `^...$`), within [`crate::pattern::MDNS_PROGRAM`]
/// instructions. Answers it compiled, with the fixed start of each
/// alternative.
fn announced_pattern(p: &str) -> Result<(Pattern, Vec<String>), String> {
    if !crate::pattern::anchored(p)? {
        return Err("each alternative must be written anchored, ^...$".into());
    }
    let compiled = Pattern::within(p, crate::pattern::MDNS_PROGRAM)?;
    Ok((compiled, crate::pattern::fixed_starts(p)?))
}

/// Checks one entry of `match`: one way of finding, and, for mDNS, its
/// service type, its name's pattern and its TXT entries. Answers the mDNS
/// entry compiled, none for a Zigbee or Matter entry, or the problems.
pub fn entry(at: &str, m: &Match) -> Result<Option<Entry>, Vec<String>> {
    let zigbee = m.zigbee_manufacturer.is_some() || m.zigbee_model.is_some();
    let matter = m.matter_vendor_id.is_some() || m.matter_product_id.is_some();
    let found = m.mdns_service.is_some() || m.mdns_name.is_some() || m.mdns_txt.is_some();
    let ways = [zigbee, matter, found].into_iter().filter(|w| *w).count();
    if ways == 0 {
        return Err(vec![format!("{at}: an entry names no way of finding the device")]);
    }
    if ways > 1 {
        return Err(vec![format!(
            "{at}: an entry is for one way of finding the device (Zigbee, Matter or mDNS), never mixed"
        )]);
    }
    if !found {
        return Ok(None);
    }
    let mut problems = Vec::new();
    let service = m.mdns_service.clone().unwrap_or_default();
    if service.is_empty() {
        problems.push(format!("{at}: an mDNS entry needs mdns_service"));
    } else if !valid_service(&service) {
        problems.push(format!(
            "{at}/mdns_service: {service} is not a service type such as _example-plug._tcp"
        ));
    }
    // Whether the entry narrows a generic type: a pattern that begins with
    // at least NARROW fixed characters in each alternative, or an exact TXT
    // value.
    let narrows = |starts: &[String]| starts.iter().all(|s| s.chars().count() >= NARROW);
    let mut narrowed = false;
    let mut name = None;
    let mut name_starts = None;
    if let Some(p) = &m.mdns_name {
        if p.chars().count() > NAME_PATTERN {
            problems.push(format!(
                "{at}/mdns_name: a pattern of at most {NAME_PATTERN} characters"
            ));
        } else {
            match announced_pattern(p) {
                Ok((c, starts)) => {
                    narrowed |= narrows(&starts);
                    name = Some(c);
                    name_starts = Some(starts);
                }
                Err(e) => problems.push(format!("{at}/mdns_name: pattern {p}: {e}")),
            }
        }
    }
    let mut txt = Vec::new();
    if let Some(t) = &m.mdns_txt {
        if t.is_empty() || t.len() > TXT_KEYS {
            problems.push(format!("{at}/mdns_txt: 1 to {TXT_KEYS} keys"));
        }
        for (k, v) in t {
            let key_ok = k.len() <= TXT_KEY
                && k.bytes()
                    .next()
                    .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
                && k.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b'-'));
            if !key_ok {
                problems.push(format!(
                    "{at}/mdns_txt: the key {k} is not 1 to {TXT_KEY} lower-case letters, digits, _ . -, beginning \
                     with a letter or a digit"
                ));
                continue;
            }
            if v.is_empty() || v.chars().count() > TXT_VALUE {
                problems.push(format!("{at}/mdns_txt/{k}: 1 to {TXT_VALUE} characters"));
                continue;
            }
            let want = if v == "*" {
                Txt::Present
            } else if v.starts_with('^') && v.ends_with('$') && v.len() >= 2 {
                match announced_pattern(v) {
                    Ok((p, starts)) => {
                        narrowed |= narrows(&starts);
                        Txt::Pattern(p)
                    }
                    Err(e) => {
                        problems.push(format!("{at}/mdns_txt/{k}: pattern {v}: {e}"));
                        continue;
                    }
                }
            } else {
                narrowed = true;
                Txt::Exact(v.clone())
            };
            txt.push((k.clone(), want, v.clone()));
        }
    }
    if !service.is_empty() && generic(&service) && !narrowed && problems.is_empty() {
        problems.push(format!(
            "{at}: {service} is a generic service type that many kinds of device announce; narrow it with an \
             exact value of mdns_txt, or with a pattern of mdns_name or mdns_txt that begins with at least \
             {NARROW} fixed characters in each of its alternatives"
        ));
    }
    if problems.is_empty() {
        Ok(Some(Entry {
            service,
            name,
            name_text: m.mdns_name.clone(),
            name_starts,
            txt,
        }))
    } else {
        Err(problems)
    }
}

impl Entry {
    /// Whether an instance that answered is one of this entry's.
    #[cfg(test)]
    pub fn matches(&self, h: &Heard) -> bool {
        let mut budget = u64::MAX;
        self.matches_within(h, &mut budget).unwrap_or(false)
    }

    /// As [`Entry::matches`], each step of its patterns counted against
    /// `budget`; `None` once it is spent.
    pub fn matches_within(&self, h: &Heard, budget: &mut u64) -> Option<bool> {
        if h.service != self.service {
            return Some(false);
        }
        if let Some(p) = &self.name
            && !p.is_match_within(&h.name, budget)?
        {
            return Some(false);
        }
        for (k, want, _) in &self.txt {
            let ok = match (h.txt.get(k), want) {
                (None, _) => false,
                (Some(_), Txt::Present) => true,
                (Some(v), Txt::Exact(e)) => v == e,
                (Some(v), Txt::Pattern(p)) => p.is_match_within(v, budget)?,
            };
            if !ok {
                return Some(false);
            }
        }
        Some(true)
    }

    /// The service type it looks for, as a reach line names it.
    pub fn shown(&self) -> String {
        self.service.clone()
    }

    /// What else it asks of an instance, as the author wrote it, for the
    /// reach line's detail: the name's pattern and each TXT entry,
    /// `^example-plug-[0-9a-f]{6}$ model=EP1`. Empty when it asks nothing
    /// else.
    pub fn detail(&self) -> String {
        let mut out: Vec<String> = self.name_text.iter().cloned().collect();
        out.extend(self.txt.iter().map(|(k, _, v)| format!("{k}={v}")));
        out.join(" ")
    }
}

// ---------------------------------------------------------------- listening

/// Where the question goes and what counts as an answer from the home
/// network. The module uses [`Finder::default`]; the tests ask a device of
/// their own on this machine.
#[derive(Debug, Clone, Copy)]
pub struct Finder {
    pub to: SocketAddr,
    /// This machine's own addresses, whose answers are left out.
    pub own: fn(IpAddr) -> bool,
    /// An address of the home network.
    pub home: fn(Ipv4Addr) -> bool,
}

impl Default for Finder {
    fn default() -> Self {
        Finder {
            to: mdns::GROUP,
            own: crate::guard::own_address,
            home: home_network,
        }
    }
}

/// An IPv4 address of the home network: private (RFC 1918) or link-local.
pub fn home_network(ip: Ipv4Addr) -> bool {
    ip.is_private() || ip.is_link_local()
}

/// One instance that answered, as far as it is taken.
#[derive(Debug, Clone, PartialEq)]
pub struct Heard {
    pub ip: Ipv4Addr,
    /// Its service type, as `match` writes it.
    pub service: String,
    /// Its announced name, checked ([`clean_name`]).
    pub name: String,
    pub port: Option<u16>,
    /// Keys in lower case, as the kit reads them.
    pub txt: BTreeMap<String, String>,
}

/// An announced name that may be shown and kept: at most [`NAME_MAX`]
/// bytes, not empty, with no control or hidden character.
pub fn clean_name(name: &str) -> Option<&str> {
    // One label: the kit joins the labels of a longer owner name with dots.
    let ok = !name.is_empty()
        && name.len() <= NAME_MAX
        && !name.contains('.')
        && !name.chars().any(homesm_lists::share::hidden)
        && !name.contains('\u{FFFD}');
    ok.then_some(name)
}

/// What one answer gives: its instances of the service types asked, from
/// an address of the home network that is not this machine's. An answer
/// that came another way gives nothing.
pub fn heard_from(from: IpAddr, a: &Answer, finder: &Finder) -> Vec<Heard> {
    if (finder.own)(from) {
        return Vec::new();
    }
    let IpAddr::V4(ip) = from.to_canonical() else {
        return Vec::new();
    };
    if !(finder.home)(ip) {
        return Vec::new();
    }
    a.instances
        .iter()
        .filter_map(|i| {
            let service = i.service.strip_suffix(".local")?.to_ascii_lowercase();
            let name = clean_name(&i.name)?;
            Some(Heard {
                ip,
                service,
                name: name.to_owned(),
                port: i.port,
                txt: i.txt.clone(),
            })
        })
        .collect()
}

/// The service types to ask for, in order, at most [`limits::SEARCH_SERVICES`],
/// and the rest, which the module's health names.
pub fn wanted<'a>(entries: impl Iterator<Item = &'a Entry>) -> (Vec<String>, Vec<String>) {
    let mut all: Vec<String> = entries.map(|e| e.service.clone()).collect();
    all.sort();
    all.dedup();
    let rest = all.split_off(all.len().min(limits::SEARCH_SERVICES));
    (all, rest)
}

/// One instance heard, with the descriptions whose entries match it.
#[derive(Debug, Clone)]
pub struct Seen {
    pub heard: Heard,
    pub models: Vec<Arc<Model>>,
}

/// The descriptions of `models` an entry of which matches `h`, each step of
/// their patterns counted against `budget`; `None` once it is spent.
fn matching(models: &[Arc<Model>], h: &Heard, budget: &mut u64) -> Option<Vec<Arc<Model>>> {
    let mut out = Vec::new();
    for m in models {
        for e in &m.finds {
            if e.matches_within(h, budget)? {
                out.push(m.clone());
                break;
            }
        }
    }
    Some(out)
}

/// What of `heard` the descriptions of `models` match, within
/// [`limits::MATCH_STEPS`], as a search keeps it.
#[cfg(test)]
pub fn seen(models: &[Arc<Model>], heard: &[Heard]) -> Vec<Seen> {
    let mut budget = limits::MATCH_STEPS;
    let mut out = Vec::new();
    for h in heard {
        match matching(models, h, &mut budget) {
            None => break,
            Some(ms) if ms.is_empty() => {}
            Some(ms) => out.push(Seen {
                heard: h.clone(),
                models: ms,
            }),
        }
    }
    out
}

/// Asks once for the service types the entries of `models` name, at most
/// [`limits::SEARCH_SERVICES`], and listens for the whole of
/// [`limits::SEARCH_WAIT`]. Each answer is matched as it comes, in this
/// task, within [`limits::MATCH_STEPS`] steps for the whole search: only an
/// instance a description matches is kept, at most [`limits::FOUND`], and
/// the same instance answering again from the same address replaces what it
/// said before. A machine without multicast hears nothing.
pub async fn listen(finder: Finder, models: Vec<Arc<Model>>) -> Vec<Seen> {
    let (services, _) = wanted(models.iter().flat_map(|m| m.finds.iter()));
    if services.is_empty() {
        return Vec::new();
    }
    let asked: Vec<String> = services.iter().map(|s| format!("{s}.local")).collect();
    let refs: Vec<&str> = asked.iter().map(String::as_str).collect();
    let mut budget = limits::MATCH_STEPS;
    let mut spent = false;
    let got = mdns::discover_at(finder.to, &refs, limits::SEARCH_WAIT, |from, a| {
        let mut kept: Vec<Seen> = Vec::new();
        for h in heard_from(from, a, &finder) {
            match matching(&models, &h, &mut budget) {
                None => {
                    spent = true;
                    break;
                }
                Some(ms) if ms.is_empty() => {}
                Some(ms) => kept.push(Seen { heard: h, models: ms }),
            }
        }
        let first = kept.first()?;
        // Kept by the address it came from and the names it gave, whatever
        // port it answered from.
        let names: Vec<&str> = kept.iter().map(|s| s.heard.name.as_str()).collect();
        let key = format!("{} {}", first.heard.ip, names.join(" "));
        Some((key, kept))
    })
    .await;
    if spent {
        tracing::warn!(
            "the answers of a search took more than {} steps to match; the rest were left out",
            limits::MATCH_STEPS
        );
    }
    match got {
        Ok(found) => found.into_iter().flatten().take(limits::FOUND).collect(),
        Err(e) => {
            tracing::warn!("the mDNS search could not be asked: {e}");
            Vec::new()
        }
    }
}

// ---------------------------------------------------------------- entries

/// A found entry's place in the order by whose description it is of:
/// Yours, Built in, From the Marketplace. The app says whose it is by the
/// description's label.
pub fn origin(m: &Model) -> u8 {
    if m.source == "built in" {
        1
    } else if m.guarded {
        2
    } else {
        0
    }
}

/// One device found, by one description that matches it.
#[derive(Debug, Clone)]
pub struct Found {
    /// The choice's id: the device's id within the module when it is added
    /// with this description at this address, otherwise one made from what
    /// was found, which means something only while the conversation is
    /// open and is the same in the next search for the same device.
    pub id: String,
    pub model: Arc<Model>,
    pub ip: Ipv4Addr,
    pub port: Option<u16>,
    pub name: String,
    /// Already added: the device's id.
    pub added: Option<String>,
}

/// The entry's id when the device is not added yet.
fn found_id(model: &Model, h: &Heard) -> String {
    let mut s = std::collections::hash_map::DefaultHasher::new();
    (&model.desc.id, h.ip, h.port, &h.service, &h.name).hash(&mut s);
    format!("fd_{:016x}", s.finish())
}

/// The entries of what a search kept: one for each description that matches
/// an instance, Yours first, then Built in, then From the Marketplace, at most
/// [`limits::FOUND`]. `added` names the device already added with that
/// description at that address and port (the settings the entry fills), if
/// one is; it is asked only when the description's port is a setting or the
/// port it writes out is the announced one ([`same_port`]). A device that is added already is listed once: its own entry
/// stands, as added, and another description that matches it at that
/// address and port gives no entry for it.
pub fn entries(seen: &[Seen], added: impl Fn(&Model, &Settings) -> Option<String>) -> Vec<Found> {
    let mut out: Vec<Found> = Vec::new();
    for s in seen {
        let h = &s.heard;
        let mut here: Vec<(&Arc<Model>, Option<String>)> = s
            .models
            .iter()
            .map(|m| {
                let added = same_port(&m.desc, h.port)
                    .then(|| added(m, &settings_for(&m.desc, h.ip, h.port)))
                    .flatten();
                (m, added)
            })
            .collect();
        here.sort_by_key(|(m, _)| (origin(m), m.label().to_lowercase()));
        if here.iter().any(|(_, a)| a.is_some()) {
            here.retain(|(_, a)| a.is_some());
        }
        for (m, added) in here {
            let id = added.clone().unwrap_or_else(|| found_id(m, h));
            if out.iter().any(|f| f.id == id) {
                continue;
            }
            out.push(Found {
                id,
                model: m.clone(),
                ip: h.ip,
                port: h.port,
                name: h.name.clone(),
                added,
            });
            if out.len() >= limits::FOUND {
                return out;
            }
        }
    }
    out
}

/// Whether a device added with this description can be the one that
/// announced this port: its port is a setting (which the found entry fills
/// and compares), or the port it writes out is the announced one.
fn same_port(desc: &Description, port: Option<u16>) -> bool {
    port.is_none() || crate::desc::port_setting(desc).is_some() || crate::desc::written_port(desc) == port
}

/// What a found entry puts in the form: the found address in the setting
/// that is the whole host, the announced port in a whole-number setting
/// that is the whole port.
pub fn settings_for(desc: &Description, ip: Ipv4Addr, port: Option<u16>) -> Settings {
    let mut s = Settings::new();
    if let Some(host) = crate::desc::host_setting(desc) {
        s.insert(host.to_owned(), Value::from(ip.to_string()));
    }
    if let (Some(name), Some(port)) = (crate::desc::port_setting(desc), port) {
        s.insert(name.to_owned(), Value::from(port));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desc;

    fn model(text: &str, source: &str) -> Arc<Model> {
        Arc::new(desc::parse(text, source).unwrap().unwrap())
    }

    fn example() -> String {
        include_str!("../../../contracts/examples/device-descriptions/example-https-plug.device.yaml")
            .to_owned()
    }

    fn heard(ip: [u8; 4], name: &str, txt: &[(&str, &str)]) -> Heard {
        Heard {
            ip: Ipv4Addr::from(ip),
            service: "_example-plug._tcp".into(),
            name: name.into(),
            port: Some(8443),
            txt: txt
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        }
    }

    const NOBODY: Finder = Finder {
        to: mdns::GROUP,
        own: |_| false,
        home: home_network,
    };

    #[test]
    fn the_file_of_service_types_is_read() {
        assert!(SERVICES.is_some());
        assert!(generic("_http._tcp"));
        assert!(!generic("_example-plug._tcp"));
        assert_eq!(module_of("_shelly._tcp"), Some("shelly"));
        assert_eq!(module_of("_example-plug._tcp"), None);
    }

    /// Every service type a module of this tree asks for is in the file, as
    /// generic or as that module's: a module that starts asking for another
    /// one must name it there.
    #[test]
    fn every_module_s_service_type_is_in_the_file() {
        let crates = concat!(env!("CARGO_MANIFEST_DIR"), "/..");
        let mut missing = Vec::new();
        let mut files = Vec::new();
        for c in std::fs::read_dir(crates).unwrap().flatten() {
            let name = c.file_name().to_string_lossy().into_owned();
            if name == "homesm-described" || name == "homesm-modkit" {
                continue;
            }
            let mut stack = vec![c.path().join("src")];
            while let Some(dir) = stack.pop() {
                for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                    let p = e.path();
                    if p.is_dir() {
                        stack.push(p);
                    } else if p.extension().is_some_and(|x| x == "rs") {
                        files.push(p);
                    }
                }
            }
        }
        for f in files {
            let text = std::fs::read_to_string(&f).unwrap();
            for piece in text.split('"').skip(1).step_by(2) {
                let Some(service) = piece.strip_suffix(".local") else {
                    continue;
                };
                if valid_service(service) && !generic(service) && module_of(service).is_none() {
                    missing.push(format!("{}: {service}", f.display()));
                }
            }
        }
        assert!(
            missing.is_empty(),
            "not in contracts/mdns-services.json: {missing:?}"
        );
    }

    #[test]
    fn an_entry_is_one_way_of_finding_and_a_generic_type_is_narrowed() {
        let m = |yaml: &str| -> Match { serde_saphyr::from_str(yaml).unwrap() };
        let e = entry("match/0", &m("{mdns_service: _example-plug._tcp}"))
            .unwrap()
            .unwrap();
        assert!(e.name.is_none() && e.txt.is_empty());
        assert!(entry("match/0", &m("{zigbee_model: x}")).unwrap().is_none());
        let mixed = entry("match/0", &m("{zigbee_model: x, mdns_service: _a._tcp}")).unwrap_err();
        assert!(mixed[0].contains("never mixed"), "{mixed:?}");
        let generic = entry("match/0", &m("{mdns_service: _http._tcp}")).unwrap_err();
        assert!(generic[0].contains("generic service type"), "{generic:?}");
        assert!(
            entry(
                "match/0",
                &m("{mdns_service: _http._tcp, mdns_name: \"^plug-.*$\"}")
            )
            .is_ok()
        );
        assert!(
            entry(
                "match/0",
                &m("{mdns_service: _http._tcp, mdns_txt: {vendor: acme}}")
            )
            .is_ok()
        );
        let loose = entry("match/0", &m("{mdns_service: _a._tcp, mdns_name: \"plug-.*\"}")).unwrap_err();
        assert!(loose[0].contains("anchored"), "{loose:?}");
        let upper = entry("match/0", &m("{mdns_service: _a._tcp, mdns_txt: {Model: x}}")).unwrap_err();
        assert!(upper[0].contains("lower-case"), "{upper:?}");
        assert!(entry("match/0", &m("{mdns_service: _A._tcp}")).is_err());
        assert!(entry("match/0", &m("{mdns_name: \"^x$\"}")).is_err());
    }

    #[test]
    fn an_instance_matches_by_its_type_name_and_txt() {
        let m = |yaml: &str| -> Entry {
            entry("m", &serde_saphyr::from_str::<Match>(yaml).unwrap())
                .unwrap()
                .unwrap()
        };
        let e = m(
            "{mdns_service: _example-plug._tcp, mdns_name: \"^example-plug-[0-9a-f]{6}$\", mdns_txt: {model: EP1, fw: \"*\", hw: \"^r[0-9]+$\"}}",
        );
        let good = heard(
            [192, 168, 1, 30],
            "example-plug-1a2b3c",
            &[("model", "EP1"), ("fw", ""), ("hw", "r2")],
        );
        assert!(e.matches(&good));
        let mut other = good.clone();
        other.name = "example-plug-1a2b3c-x".into();
        assert!(!e.matches(&other), "the name's pattern is anchored");
        let mut other = good.clone();
        other.txt.remove("fw");
        assert!(!e.matches(&other), "a key named * must be there");
        let mut other = good.clone();
        other.txt.insert("model".into(), "ep1".into());
        assert!(!e.matches(&other), "a value is exact");
        let mut other = good.clone();
        other.service = "_http._tcp".into();
        assert!(!e.matches(&other));
        assert_eq!(e.shown(), "_example-plug._tcp");
        assert_eq!(
            e.detail(),
            "^example-plug-[0-9a-f]{6}$ fw=* hw=^r[0-9]+$ model=EP1"
        );
    }

    #[test]
    fn only_answers_from_the_home_network_and_not_from_this_machine_are_taken() {
        let p = mdns::build::answer(
            "_example-plug._tcp.local",
            "example-plug-1a2b3c",
            8443,
            &["model=EP1"],
            [192, 168, 1, 30],
        );
        let a = mdns::parse(&p, &["_example-plug._tcp.local"]).unwrap();
        let at = |ip: &str| heard_from(ip.parse().unwrap(), &a, &NOBODY);
        assert_eq!(at("192.168.1.30").len(), 1);
        assert_eq!(at("10.0.0.7").len(), 1);
        assert_eq!(at("172.16.4.2").len(), 1);
        assert_eq!(at("169.254.10.20").len(), 1, "link-local");
        assert!(at("8.8.8.8").is_empty(), "a public address");
        assert!(at("100.64.1.1").is_empty(), "carrier-shared");
        assert!(at("127.0.0.1").is_empty(), "loopback");
        assert!(at("fe80::1").is_empty(), "IPv6");
        assert!(
            at("::ffff:192.168.1.30").len() == 1,
            "an IPv4-mapped form is the IPv4 address"
        );
        let h = &at("192.168.1.30")[0];
        assert_eq!(h.name, "example-plug-1a2b3c");
        assert_eq!(h.port, Some(8443));
        assert_eq!(h.txt["model"], "EP1");
        // This machine's own address is left out, whatever it is.
        let me = Finder {
            own: |ip| ip == IpAddr::V4(Ipv4Addr::new(192, 168, 1, 30)),
            ..NOBODY
        };
        assert!(heard_from("192.168.1.30".parse().unwrap(), &a, &me).is_empty());
        assert!(
            (Finder::default().own)("127.0.0.1".parse().unwrap()),
            "the module's own check holds loopback for this machine"
        );
    }

    #[test]
    fn a_name_with_a_hidden_character_or_too_long_is_never_taken() {
        let take = |name: &str| {
            let p = mdns::build::answer("_example-plug._tcp.local", name, 8443, &[], [192, 168, 1, 30]);
            let a = mdns::parse(&p, &["_example-plug._tcp.local"]).unwrap();
            heard_from("192.168.1.30".parse().unwrap(), &a, &NOBODY)
        };
        assert_eq!(take("Kitchen plug").len(), 1);
        assert!(take("plug\u{7}one").is_empty(), "a control character");
        assert!(take("plug\u{202E}eno").is_empty(), "a change of direction");
        assert!(take("plug\u{200B}one").is_empty(), "a zero-width space");
        assert!(take(&"p".repeat(NAME_MAX)).len() == 1);
        assert!(take(&"p".repeat(NAME_MAX + 1)).is_empty());
        assert!(clean_name("").is_none());
    }

    #[test]
    fn two_descriptions_of_one_device_give_an_entry_each_yours_first() {
        let text = example();
        let yours = model(&text, "descriptions/mine.device.yaml");
        let built = model(
            &text.replace("example.https_plug", "example.https_plug_b"),
            "built in",
        );
        let mut market = desc::parse(
            &text.replace("example.https_plug", "example.https_plug_c"),
            "descriptions/m.device.yaml",
        )
        .unwrap()
        .unwrap();
        market.guarded = true;
        let market = Arc::new(market);
        let other = model(
            &text
                .replace("example.https_plug", "example.other")
                .replace("_example-plug._tcp", "_other-plug._tcp"),
            "descriptions/o.device.yaml",
        );
        let h = heard([192, 168, 1, 30], "example-plug-1a2b3c", &[("model", "EP1")]);
        let found = entries(
            &seen(&[market.clone(), other, built, yours], std::slice::from_ref(&h)),
            |_, _| None,
        );
        let ids: Vec<&str> = found.iter().map(|f| f.model.desc.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "example.https_plug",
                "example.https_plug_b",
                "example.https_plug_c"
            ]
        );
        assert!(found.iter().all(|f| f.id.starts_with("fd_")));
        // The same device found again has the same id; another has another.
        let again = entries(
            &seen(std::slice::from_ref(&market), std::slice::from_ref(&h)),
            |_, _| None,
        );
        assert_eq!(again[0].id, found[2].id);
        let mut moved = h.clone();
        moved.ip = Ipv4Addr::new(192, 168, 1, 31);
        assert_ne!(
            entries(&seen(std::slice::from_ref(&market), &[moved]), |_, _| None)[0].id,
            found[2].id
        );
        // One added with that description at that address is listed by its id.
        let added = entries(&seen(&[market], &[h]), |m, s| {
            (m.desc.id == "example.https_plug_c" && s["host"] == "192.168.1.30").then(|| "dev_x".to_owned())
        });
        assert_eq!(added[0].id, "dev_x");
        assert_eq!(added[0].added.as_deref(), Some("dev_x"));
    }

    /// Two descriptions match one announcing device: before it is added an
    /// entry for each; once it is added with one of them, that one's entry
    /// alone, as added, whichever stands first.
    #[test]
    fn a_found_device_that_is_added_already_is_listed_once() {
        let text = example();
        let yours = model(&text, "descriptions/mine.device.yaml");
        let built = model(
            &text.replace("example.https_plug", "example.https_plug_b"),
            "built in",
        );
        let h = heard([192, 168, 1, 30], "example-plug-1a2b3c", &[("model", "EP1")]);
        let both = [yours, built];
        let before = entries(&seen(&both, std::slice::from_ref(&h)), |_, _| None);
        let ids: Vec<&str> = before.iter().map(|f| f.model.desc.id.as_str()).collect();
        assert_eq!(ids, ["example.https_plug", "example.https_plug_b"]);
        assert!(before.iter().all(|f| f.added.is_none()));
        // Added with the built-in one, which stands second: listed once, as added.
        let at = |m: &Model, s: &Settings| {
            (m.desc.id == "example.https_plug_b" && s["host"] == "192.168.1.30").then(|| "dev_b".to_owned())
        };
        let after = entries(&seen(&both, std::slice::from_ref(&h)), at);
        assert_eq!(after.len(), 1, "{after:?}");
        assert_eq!(after[0].model.desc.id, "example.https_plug_b");
        assert_eq!(after[0].id, "dev_b");
        assert_eq!(after[0].added.as_deref(), Some("dev_b"));
        // A device not added yet keeps its entry for each description, beside the one added.
        let mut other = h.clone();
        other.ip = Ipv4Addr::new(192, 168, 1, 31);
        other.name = "example-plug-4d5e6f".into();
        let two = entries(&seen(&both, &[h.clone(), other]), at);
        let listed: Vec<(&str, Option<&str>)> = two
            .iter()
            .map(|f| (f.model.desc.id.as_str(), f.added.as_deref()))
            .collect();
        assert_eq!(
            listed,
            [
                ("example.https_plug_b", Some("dev_b")),
                ("example.https_plug", None),
                ("example.https_plug_b", None)
            ]
        );
        // The same address at another port is another device: the port 8443
        // that both descriptions write out is not the one announced, so
        // nothing is added there and each description keeps its entry.
        let mut elsewhere = h.clone();
        elsewhere.port = Some(9000);
        let other_port = entries(&seen(&both, std::slice::from_ref(&elsewhere)), at);
        let listed: Vec<(&str, Option<&str>)> = other_port
            .iter()
            .map(|f| (f.model.desc.id.as_str(), f.added.as_deref()))
            .collect();
        assert_eq!(
            listed,
            [("example.https_plug", None), ("example.https_plug_b", None)]
        );
        // A port that a setting holds is filled from the announcement and
        // compared with the device's own.
        let with_setting = text
            .replace("https://{host}:8443", "https://{host}:{port}")
            .replace(
                "  api_key:",
                "  port: {type: integer, title: Port, minimum: 1, maximum: 65535, default: 8443}\n  api_key:",
            );
        let set = model(&with_setting, "descriptions/port.device.yaml");
        let on_8443 = |m: &Model, s: &Settings| {
            (m.desc.id == set.desc.id && s.get("port") == Some(&Value::from(8443)))
                .then(|| "dev_p".to_owned())
        };
        let ports = entries(
            &seen(std::slice::from_ref(&set), &[h.clone(), elsewhere]),
            on_8443,
        );
        let listed: Vec<Option<&str>> = ports.iter().map(|f| f.added.as_deref()).collect();
        assert_eq!(listed, [Some("dev_p"), None]);
    }

    #[test]
    fn at_most_sixty_four_entries_and_sixteen_types() {
        let m = model(&example(), "descriptions/mine.device.yaml");
        let many: Vec<Heard> = (0..100u8)
            .map(|i| {
                heard(
                    [192, 168, 2, i],
                    &format!("example-plug-{i:06x}"),
                    &[("model", "EP1")],
                )
            })
            .collect();
        assert_eq!(entries(&seen(&[m], &many), |_, _| None).len(), limits::FOUND);
        let types: Vec<Entry> = (0..20)
            .map(|i| Entry {
                service: format!("_t{i:02}._tcp"),
                name: None,
                name_text: None,
                name_starts: None,
                txt: Vec::new(),
            })
            .collect();
        let (asked, rest) = wanted(types.iter().chain(types.iter()));
        assert_eq!(asked.len(), limits::SEARCH_SERVICES);
        assert_eq!(rest, ["_t16._tcp", "_t17._tcp", "_t18._tcp", "_t19._tcp"]);
    }

    #[test]
    fn a_found_address_fills_the_host_and_the_port_setting() {
        let m = model(&example(), "x");
        let s = settings_for(&m.desc, Ipv4Addr::new(192, 168, 1, 30), Some(9000));
        assert_eq!(s.len(), 1, "a port written out stays as described: {s:?}");
        assert_eq!(s["host"], "192.168.1.30");
        let text = example()
            .replace("https://{host}:8443", "https://{host}:{port}")
            .replace(
                "  api_key:",
                "  port: {type: integer, title: Port, minimum: 1, maximum: 65535}\n  api_key:",
            );
        let m = model(&text, "x");
        let s = settings_for(&m.desc, Ipv4Addr::new(192, 168, 1, 30), Some(9000));
        assert_eq!(s["port"], 9000);
    }

    /// The network's way: a device on this machine answers the question;
    /// as this machine's own address it is left out (loopback counts as the
    /// home network here, so only the rule of this machine's own addresses
    /// leaves it out), and taken only when a test says this machine is not
    /// its own.
    #[tokio::test(flavor = "current_thread")]
    async fn a_device_of_this_machine_is_left_out() {
        let device = crate::testdevice::Announcer::start(
            "127.0.0.1:0",
            "_example-plug._tcp",
            "example-plug-1a2b3c",
            8443,
            &["model=EP1"],
        )
        .await;
        let models = vec![model(&example(), "descriptions/mine.device.yaml")];
        let at = Finder {
            to: device.addr,
            own: crate::guard::own_address,
            home: |ip| ip.is_loopback() || home_network(ip),
        };
        assert!(listen(at, models.clone()).await.is_empty());
        assert_eq!(device.questions(), 1, "it was asked, and its answer left out");
        let lenient = Finder { own: |_| false, ..at };
        let kept = listen(lenient, models).await;
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].heard.name, "example-plug-1a2b3c");
        assert_eq!(kept[0].heard.txt["model"], "EP1");
    }

    /// An address of this machine that is not loopback is its own too (left
    /// out when the machine has none, as a container without a network).
    #[test]
    fn an_address_of_this_machine_that_is_not_loopback_is_its_own() {
        let Ok(socket) = std::net::UdpSocket::bind("0.0.0.0:0") else {
            return;
        };
        // Connecting a UDP socket sends nothing: it picks the address the
        // machine would send from.
        if socket.connect("192.0.2.1:9").is_err() {
            return;
        }
        let Ok(local) = socket.local_addr() else {
            return;
        };
        let ip = local.ip();
        if ip.is_loopback() || ip.is_unspecified() {
            return;
        }
        assert!(crate::guard::own_address(ip), "{ip}");
    }

    #[test]
    fn a_pattern_is_anchored_as_a_whole_and_a_generic_type_is_narrowed_for_real() {
        let m = |yaml: &str| -> Match { serde_saphyr::from_str(yaml).unwrap() };
        let refused = |yaml: &str| entry("match/0", &m(yaml)).unwrap_err().join("; ");
        // Each alternative anchored, not only the text's ends.
        let alt = refused("{mdns_service: _a._tcp, mdns_name: \"^example|.*$\"}");
        assert!(alt.contains("anchored"), "{alt}");
        let alt = refused("{mdns_service: _a._tcp, mdns_txt: {model: \"^a|b$\"}}");
        assert!(alt.contains("anchored"), "{alt}");
        // A generic type narrowed by nothing that narrows.
        for loose in [
            "{mdns_service: _http._tcp, mdns_name: \"^.*$\"}",
            "{mdns_service: _http._tcp, mdns_name: \"^pl.*$\"}",
            "{mdns_service: _http._tcp, mdns_name: \"^plug-.*$|^.*$\"}",
            "{mdns_service: _http._tcp, mdns_txt: {path: \"*\"}}",
            "{mdns_service: _http._tcp, mdns_txt: {path: \"^.*$\"}}",
        ] {
            assert!(refused(loose).contains("generic service type"), "{loose}");
        }
        for narrow in [
            "{mdns_service: _http._tcp, mdns_name: \"^plug-.*$\"}",
            "{mdns_service: _http._tcp, mdns_name: \"^plug-.*$|^socket$\"}",
            "{mdns_service: _http._tcp, mdns_txt: {vendor: acme}}",
            "{mdns_service: _http._tcp, mdns_txt: {model: \"^EP1-[0-9]+$\"}}",
        ] {
            assert!(entry("match/0", &m(narrow)).is_ok(), "{narrow}");
        }
        // A pattern over what a device announces is small.
        let big = refused("{mdns_service: _a._tcp, mdns_name: \"^a{100}b{100}$\"}");
        assert!(big.contains("too long"), "{big}");
        // A TXT key begins with a letter or a digit, as the schema says.
        assert!(refused("{mdns_service: _a._tcp, mdns_txt: {_x: y}}").contains("beginning"));
    }

    #[test]
    fn a_tasmota_or_shelly_device_by_its_name_is_their_module_s() {
        let starts = |s: &[&str]| s.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            named_by("_http._tcp", Some(&starts(&["tasmota-"]))),
            Some("tasmota")
        );
        assert_eq!(named_by("_http._tcp", Some(&starts(&["Shelly"]))), Some("shelly"));
        assert_eq!(named_by("_http._tcp", Some(&starts(&["tas"]))), Some("tasmota"));
        assert_eq!(named_by("_http._tcp", Some(&starts(&[""]))), Some("shelly"));
        assert_eq!(named_by("_http._tcp", None), Some("shelly"), "no name: any name");
        assert_eq!(named_by("_http._tcp", Some(&starts(&["example-plug-"]))), None);
        assert_eq!(named_by("_example-plug._tcp", None), None);
    }

    /// The worst description the limits allow, 50 entries of one service
    /// type, each with the largest name pattern and 16 TXT patterns, and 64
    /// instances that answer with names and TXT values that pass every
    /// pattern but the last: matching stops at its budget, quickly.
    #[test]
    fn matching_what_was_heard_stays_within_its_budget() {
        let pattern = format!("^{}$", "(?:a|b)".repeat(20));
        let txt: Vec<String> = (0..TXT_KEYS)
            .map(|k| format!("      k{k:02}: \"^(?:a|b){{0,25}}[ab]{{0,25}}$\""))
            .collect();
        let entries: Vec<String> = (0..limits::MATCH_ENTRIES)
            .map(|_| {
                format!(
                    "  - mdns_service: _example-plug._tcp\n    mdns_name: \"{pattern}\"\n    mdns_txt:\n{}\n      last: \"^z$\"", // text-spaces: meant
                    txt[..TXT_KEYS - 1].join("\n")
                )
            })
            .collect();
        let text = example().replace(
            "  - {mdns_service: _example-plug._tcp, mdns_name: \"^example-plug-[0-9a-f]{6}$\", mdns_txt: {model: EP1}}",
            &entries.join("\n"),
        );
        assert_ne!(text, example(), "the example's match is replaced");
        let worst = model(&text, "descriptions/worst.device.yaml");
        assert_eq!(worst.finds.len(), limits::MATCH_ENTRIES);
        let value = "ab".repeat(25);
        let hostile: Vec<Heard> = (0..limits::FOUND as u8)
            .map(|i| {
                let mut txt: Vec<(String, String)> = (0..TXT_KEYS - 1)
                    .map(|k| (format!("k{k:02}"), value.clone()))
                    .collect();
                txt.push(("last".into(), "y".into()));
                Heard {
                    ip: Ipv4Addr::new(192, 168, 3, i),
                    service: "_example-plug._tcp".into(),
                    name: "ab".repeat(10),
                    port: Some(8443),
                    txt: txt.into_iter().collect(),
                }
            })
            .collect();
        let started = std::time::Instant::now();
        let kept = seen(&[worst], &hostile);
        assert!(kept.is_empty());
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
    }

    /// Answers that no description matches neither end the search nor
    /// count among the 64 kept: the device that answers after a hundred of
    /// them is heard.
    #[tokio::test(flavor = "current_thread")]
    async fn a_hundred_answers_no_description_matches_do_not_hide_a_device() {
        let device = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let to = device.local_addr().unwrap();
        let responder = tokio::spawn(async move {
            let mut buf = [0u8; 1500];
            let (_, from) = device.recv_from(&mut buf).await.unwrap();
            for i in 0..100 {
                let a = mdns::build::answer(
                    "_example-plug._tcp.local",
                    &format!("printer-{i}"),
                    80,
                    &["model=EP1"],
                    [127, 0, 0, 1],
                );
                device.send_to(&a, from).await.unwrap();
            }
            let a = mdns::build::answer(
                "_example-plug._tcp.local",
                "example-plug-1a2b3c",
                8443,
                &["model=EP1"],
                [127, 0, 0, 1],
            );
            device.send_to(&a, from).await.unwrap();
        });
        let finder = Finder {
            to,
            own: |_| false,
            home: |ip| ip.is_loopback() || home_network(ip),
        };
        let kept = listen(finder, vec![model(&example(), "descriptions/mine.device.yaml")]).await;
        responder.await.unwrap();
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(kept[0].heard.name, "example-plug-1a2b3c");
    }

    #[test]
    fn a_name_of_more_than_one_label_is_never_taken() {
        assert!(clean_name("plug.kitchen").is_none());
        assert!(clean_name("plug kitchen").is_some());
    }
}
