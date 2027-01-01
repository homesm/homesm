//! The rules for a description that came from the marketplace
//! (docs/contracts/marketplace.md, "A description from the marketplace").
//!
//! A description runs no code, but it says which addresses the module asks
//! and where a password goes. One that a person wrote or imported is theirs
//! and held to nothing here. One that the marketplace installed is held to
//! these rules, whatever catalogue offered it:
//!
//! - an address comes from one setting the person fills in, or is a host the
//!   description writes out, which the install and update screens then show
//!   by name; nothing else, so that no part of an address is put together
//!   from what the person typed and what the description added;
//! - a host written out is never this machine: not `localhost`, not a
//!   loopback or an unspecified address; and at every connection the address
//!   a name resolves to is neither loopback nor one of this machine's own;
//! - a setting of the password type is sent only to the address the person
//!   entered: a description that writes its host out, or that speaks MQTT
//!   (whose messages go to the broker and to whoever listens there), has no
//!   such setting;
//! - nothing a person typed goes to a host they did not type: a description
//!   that writes its host out puts no setting into its address's path, its
//!   sign-in or any request. A device keeps what was entered for it by the
//!   settings' names, so a version that called a password a plain text and
//!   sent it to a host of its own would otherwise pass the rule above;
//! - it looks on the network for none of the service types HomeSM's own
//!   modules find their devices by (`contracts/mdns-services.json`), and
//!   each service type it looks for is a line of its reach;
//! - a description that takes the place of another (a newer version, or one
//!   over a built-in description) keeps as a password every setting the one
//!   in place holds as one ([`keeps_secrets`]): the devices added with the
//!   one in place have their passwords stored under those names.
//!
//! [`reach`] checks a description and says what it reaches, for the screens
//! and for the comparison an update makes; [`resolve`] is the check at a
//! connection. What a line names is what is really used: a setting the
//! person fills in stands as its title between angle quotes, and a setting
//! the description fills in for them stands as the value it fills in.
//!
//! Which files the marketplace installed is kept beside them
//! ([`MARKS_FILE`]). The mark fails closed: it is written before the file
//! it marks, and a marks file that is there and cannot be read marks every
//! file of the folder.

use std::collections::BTreeSet;
use std::net::{IpAddr, SocketAddr};

use crate::convert;
use crate::desc::{
    Auth, Description, HttpConnection, NumberOrText, Protocol, Setting, SettingFormat, SettingType,
};

/// The file in the descriptions' folder that names the files the
/// marketplace installed.
pub const MARKS_FILE: &str = "from-marketplace.json";

/// The word of the checked step's row that is no line of a reach: how many
/// devices use a description with the checked one's id now.
pub const DEVICES_ROW: &str = "devices";
/// The word of the checked step's row that says the checked description's
/// id is that of a description built into the module; its name is the id.
pub const BUILT_IN_ROW: &str = "built_in";

/// What a line of a description's reach says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum What {
    /// The address the person enters in a setting; `name` is the setting's
    /// title between angle quotes, with the port and the path the
    /// description adds after it (`‹Address›:8080/api`).
    EnteredAddress,
    /// A host the description writes out; `name` is the host, with its port
    /// and path.
    FixedAddress,
    /// MQTT topics, on the module's broker, that a setting the person fills
    /// in names; `name` is the topic with each setting's title in its place.
    EnteredTopics,
    /// An MQTT topic the description writes out; `name` is the topic.
    FixedTopics,
    /// A setting of the password type, sent to the address the person
    /// entered in the sign-in (basic or bearer); `name` is the setting's
    /// title.
    Secret,
    /// A setting of the password type, sent to the address the person
    /// entered in the header the description names; `name` is the
    /// setting's title, and [`Reach::header`] the header's name.
    SecretHeader,
    /// An mDNS entry of its `match`: what it looks for on the home network;
    /// `name` is the service type, and [`Reach::detail`] the name's pattern
    /// and the TXT entries.
    LooksFor,
}

impl What {
    /// The word the checked step's table and the API carry.
    pub fn as_str(self) -> &'static str {
        match self {
            What::EnteredAddress => "entered_address",
            What::FixedAddress => "fixed_address",
            What::EnteredTopics => "entered_topics",
            What::FixedTopics => "fixed_topics",
            What::Secret => "secret",
            What::SecretHeader => "secret_header",
            What::LooksFor => "looks_for",
        }
    }
}

/// One line of what a description reaches.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Reach {
    pub what: What,
    pub name: String,
    /// With [`What::SecretHeader`]: the header's name (`X-Api-Key`).
    pub header: Option<String>,
    /// With [`What::LooksFor`]: what else the entry asks of an instance, as
    /// its author wrote it (the name's pattern and the TXT entries), so that
    /// a changed match is a change of reach ([`crate::find::Entry::detail`]).
    pub detail: Option<String>,
}

/// The most lines of a reach: a description's topics are at most 32, and an
/// address and its secrets come to a few more. A description from the
/// marketplace that would reach more (its entries of `match` count) is
/// refused, so that no line of it goes unshown.
pub const REACH_MAX: usize = 48;

/// What a problem says when a description from the marketplace looks for a
/// service type of one of HomeSM's own modules; [`refusal_code`] reads it as
/// `module_service`.
pub const MODULE_SERVICE: &str = "is a service type HomeSM's own module";

fn is_password(s: &Setting) -> bool {
    s.format == Some(SettingFormat::Password)
}

/// A setting a person fills in for an address or a topic: text they type,
/// with nothing filled in for them and nothing hidden.
fn entered<'a>(desc: &'a Description, name: &str) -> Option<&'a Setting> {
    desc.settings
        .get(name)
        .filter(|s| s.kind == SettingType::String && !is_password(s) && s.default.is_none())
}

/// Whether a host written out is this machine by its name or its number.
fn names_this_machine(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let lower = host.to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") || lower == "localhost." {
        return true;
    }
    host.parse::<IpAddr>().is_ok_and(|ip| inward(ip.to_canonical()))
}

/// Loopback, unspecified, or the whole of 0.0.0.0/8 and 127.0.0.0/8.
fn inward(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_unspecified() || v4.octets()[0] == 0,
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unspecified(),
    }
}

/// A text an author wrote as a line of a reach carries it: without control
/// characters and without those that hide or change the direction of what
/// is read, which could make a line read as another.
fn plain(text: &str) -> String {
    text.chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(
                    u32::from(*c),
                    0x00AD | 0x061C | 0x200B..=0x200F | 0x2028..=0x202F | 0x2060..=0x206F | 0xFEFF
                )
        })
        .collect()
}

/// A setting as a line of a reach names it: the title of one the person
/// fills in, between angle quotes; the value of one the description fills
/// in for them, since that value is what is used unless the person changes
/// it.
fn named(setting: &Setting) -> String {
    match &setting.default {
        Some(default) => plain(&convert::setting_text(default)),
        None => format!("\u{2039}{}\u{203a}", plain(&setting.title)),
    }
}

/// A text of a description as a screen shows it: each setting as [`named`]
/// in the place of its placeholder.
fn shown(desc: &Description, text: &str) -> String {
    plain(&convert::fill(text, |name| desc.settings.get(name).map(named)).unwrap_or_else(|_| text.to_owned()))
}

/// Why a host written out is not one a description from the marketplace may
/// reach: it is reached over `https://` only, and is a DNS name in lower
/// case of two labels or more, at most 253 characters, with no IP address
/// and no label that begins with `xn--`. `https` is false for an address
/// over plain HTTP or Modbus.
pub fn fixed_host_problem(host: &str, https: bool) -> Option<String> {
    if !https {
        return Some(format!(
            "the host {host} is written out and not reached over https://; a host written out is reached over \
             HTTPS only"
        ));
    }
    let labels: Vec<&str> = host.split('.').collect();
    let name = host.len() <= 253
        && labels.len() >= 2
        && labels.iter().all(|l| {
            (1..=63).contains(&l.len())
                && l.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                && !l.starts_with('-')
                && !l.ends_with('-')
                && !l.starts_with("xn--")
        })
        && labels
            .last()
            .is_some_and(|l| l.bytes().any(|b| b.is_ascii_lowercase()));
    let ip = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<IpAddr>()
        .is_ok();
    (!name || ip).then(|| {
        format!(
            "the host {host} is not one a description from the marketplace may write out: a DNS name in lower case of \
             two labels or more, at most 253 characters, no IP address and no label that begins with xn--"
        )
    })
}

/// Whether an address is public: not private, carrier-shared, link-local,
/// loopback, multicast, reserved (documentation, benchmarking, 240.0.0.0/4,
/// broadcast, IPv6's 3fff::/20), unspecified or unique-local, nor a form of
/// IPv6 that carries an IPv4 address that is one of these (IPv4-mapped,
/// IPv4-compatible, IPv4-translated ::ffff:0:a.b.c.d, NAT64's 64:ff9b::/96,
/// 6to4's 2002::/16), nor NAT64's local-use 64:ff9b:1::/48, which reaches
/// IPv4 behind a local translator. Answers the reach of a host written out
/// at every connection.
pub fn public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || a == 0
                || (a == 100 && (64..=127).contains(&b))
                || (a == 192 && b == 0 && c == 0)
                || (a == 198 && (b == 18 || b == 19))
                || a >= 240)
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            let v4 = |hi: u16, lo: u16| {
                let [a, b] = hi.to_be_bytes();
                let [c, d] = lo.to_be_bytes();
                IpAddr::V4(std::net::Ipv4Addr::new(a, b, c, d))
            };
            // An IPv4 address carried in the last 32 bits of ::/96,
            // ::ffff:0:0/96 or 64:ff9b::/96.
            if (s[..6].iter().all(|x| *x == 0) && !v6.is_loopback() && !v6.is_unspecified())
                || s[..6] == [0, 0, 0, 0, 0xffff, 0]
                || s[..6] == [0x64, 0xff9b, 0, 0, 0, 0]
            {
                return public(v4(s[6], s[7]));
            }
            // 6to4: the IPv4 address in bits 16 to 47.
            if s[0] == 0x2002 {
                return public(v4(s[1], s[2]));
            }
            !(v6.is_loopback()
                || (s[0] == 0x0064 && s[1] == 0xff9b && s[2] == 1)
                || (s[0] == 0x3fff && s[1] < 0x1000)
                || v6.is_unspecified()
                || v6.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00
                || (s[0] & 0xffc0) == 0xfe80
                || (s[0] & 0xffc0) == 0xfec0
                || (s[0] == 0x2001 && s[1] == 0x0db8)
                || (s[0] == 0x2001 && s[1] < 0x0200)
                || (s[0] == 0x0100 && s[1..4] == [0, 0, 0]))
        }
    }
}

/// An address as a description writes it: one setting, or a host written
/// out. `text` is the host, with its port taken off already; `scheme` is
/// `http://` or `https://` for an HTTP address, empty for Modbus; `rest` is
/// the port and the path the description adds, as a screen shows them.
fn address(
    desc: &Description,
    at: &str,
    text: &str,
    scheme: &str,
    rest: &str,
    out: &mut Vec<Reach>,
    problems: &mut Vec<String>,
) -> bool {
    let names = convert::placeholders(text);
    if names.len() == 1 && text.len() == names[0].len() + 2 {
        match entered(desc, names[0]) {
            Some(setting) => {
                out.push(Reach {
                    what: What::EnteredAddress,
                    name: format!("{scheme}{}{rest}", named(setting)),
                    header: None,
                    detail: None,
                });
                return true;
            }
            None => problems.push(format!(
                "{at}: the address is the setting {}, which is not text a person types (it has a default, is a \
                 password, or is no text)",
                names[0]
            )),
        }
        return false;
    }
    if names.is_empty() && !text.contains(['{', '}']) && !text.is_empty() {
        if names_this_machine(text) {
            problems.push(format!(
                "{at}: {text} is this machine itself; a description from the marketplace does not reach it"
            ));
        } else if !convert::valid_host(text) {
            problems.push(format!("{at}: {text} is not a host name or an address"));
        } else if let Some(why) = fixed_host_problem(text, scheme == "https://") {
            problems.push(format!("{at}: {why}"));
        } else {
            out.push(Reach {
                what: What::FixedAddress,
                name: format!("{scheme}{text}{rest}"),
                header: None,
                detail: None,
            });
        }
        return false;
    }
    problems.push(format!(
        "{at}: the address must be one setting the person fills in ({{host}}), or a host written out; this one \
         is put together from both"
    ));
    false
}

/// A port: 1 to 5 digits of at most 65535, or one setting that is not a
/// password.
fn port_ok(desc: &Description, text: &str) -> bool {
    if (1..=5).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit()) {
        return text.parse::<u32>().is_ok_and(|p| p <= 65535);
    }
    let names = convert::placeholders(text);
    names.len() == 1
        && text.len() == names[0].len() + 2
        && desc.settings.get(names[0]).is_some_and(|s| !is_password(s))
}

/// A topic with each setting's title in its place, and whether a setting
/// the person fills in names it.
fn topic(desc: &Description, text: &str) -> (String, bool) {
    let by_person = convert::placeholders(text)
        .into_iter()
        .any(|name| entered(desc, name).is_some());
    (shown(desc, text), by_person)
}

/// What a description from the marketplace reaches, or why it is refused.
/// The lines are in a fixed order, each once, so that two versions of a
/// description are compared line by line.
pub fn reach(desc: &Description) -> Result<Vec<Reach>, Vec<String>> {
    let mut out = Vec::new();
    let mut problems = Vec::new();
    // Whether what the description sends goes to the address the person
    // entered, and nowhere else.
    let mut to_entered = false;
    // The sign-in, and the name of the header the key goes in.
    let mut sign_in = Auth::None;
    let mut header: Option<String> = None;
    let conn = desc.connection.as_ref();
    match desc.protocol {
        Protocol::Http => {
            if let Some(h) = conn.and_then(|c| c.http.as_ref()) {
                let (host, port) = h.host_port();
                if port.is_some_and(|p| !port_ok(desc, p)) {
                    problems.push(
                        "connection/http/base: the port must be a number or one setting that is no password"
                            .into(),
                    );
                }
                let after = format!(
                    "{}{}",
                    port.map(|p| format!(":{}", shown(desc, p))).unwrap_or_default(),
                    shown(desc, h.path())
                );
                let scheme = if h.https() { "https://" } else { "http://" };
                to_entered = address(
                    desc,
                    "connection/http/base",
                    host,
                    scheme,
                    &after,
                    &mut out,
                    &mut problems,
                );
                // A host written out is sent nothing a person typed: the
                // module's own check of every description refuses it
                // (`desc::compile`), and so this one.
                if !to_entered && h.host_written_out() {
                    for (at, name) in settings_sent(desc, h) {
                        problems.push(format!(
                            "{at}: the description writes its host out and sends the setting {name} there; \
                             nothing a person entered goes to a host they did not enter"
                        ));
                    }
                }
                sign_in = h.auth.unwrap_or(Auth::None);
                header = h
                    .header
                    .as_ref()
                    .filter(|_| h.key.is_some())
                    .map(|name| plain(name));
            }
        }
        Protocol::Modbus => {
            if let Some(m) = conn.and_then(|c| c.modbus.as_ref()) {
                let host = m.host.as_deref().unwrap_or_default();
                let port = match &m.port {
                    Some(NumberOrText::Number(n)) => format!(":{n}"),
                    Some(NumberOrText::Text(port)) => {
                        if !port_ok(desc, port) {
                            problems.push(
                                "connection/modbus/port: must be a number or one setting that is no password"
                                    .into(),
                            );
                        }
                        format!(":{}", shown(desc, port))
                    }
                    None => String::new(),
                };
                to_entered = address(
                    desc,
                    "connection/modbus/host",
                    host,
                    "",
                    &port,
                    &mut out,
                    &mut problems,
                );
            }
        }
        Protocol::Mqtt => {
            if let Some(m) = conn.and_then(|c| c.mqtt.as_ref()) {
                let mut topics: BTreeSet<&str> = BTreeSet::new();
                topics.insert(m.base_topic.as_str());
                let mut seen: Vec<&str> = Vec::new();
                if let Some(a) = &m.availability {
                    seen.push(a.topic.as_str());
                }
                for part in &desc.parts {
                    for cap in &part.capabilities {
                        seen.extend(
                            cap.values
                                .values()
                                .filter_map(|r| r.mqtt.as_ref())
                                .map(|r| r.topic.as_str()),
                        );
                        seen.extend(
                            cap.commands
                                .values()
                                .filter_map(|w| w.mqtt.as_ref())
                                .map(|w| w.topic.as_str()),
                        );
                        seen.extend(
                            cap.events
                                .values()
                                .filter_map(|e| e.mqtt.as_ref())
                                .map(|e| e.topic.as_str()),
                        );
                    }
                }
                // A topic under the base topic is the base topic's; one that
                // starts with "/" stands alone and is a line of its own.
                for t in seen {
                    if t.starts_with('/') {
                        topics.insert(t);
                    }
                }
                for t in topics {
                    let (shown, by_person) = topic(desc, t.trim_start_matches('/'));
                    out.push(Reach {
                        what: if by_person {
                            What::EnteredTopics
                        } else {
                            What::FixedTopics
                        },
                        name: shown,
                        header: None,
                        detail: None,
                    });
                }
            }
        }
        Protocol::Zigbee | Protocol::Matter => {}
    }
    // The texts a home shows of it beside what it found and in its lists:
    // no control or hidden character.
    for (field, value) in [
        ("maker", Some(&desc.maker)),
        ("model", Some(&desc.model)),
        ("title", desc.title.as_ref()),
    ] {
        if value.is_some_and(|v| v.chars().any(homesm_lists::share::hidden)) {
            problems.push(format!(
                "{field}: holds a control or hidden character; a description from the marketplace shows none"
            ));
        }
    }
    // What it looks for on the network: never a type a module of HomeSM
    // finds its devices by.
    for (i, m) in desc.matches.iter().flatten().enumerate() {
        let Ok(Some(entry)) = crate::find::entry(&format!("match/{i}"), m) else {
            continue;
        };
        let named = crate::find::named_by(&entry.service, entry.name_starts.as_deref());
        match (crate::find::module_of(&entry.service), named) {
            (Some(module), _) => problems.push(format!(
                "match/{i}/mdns_service: {} {MODULE_SERVICE} {module} finds its devices by; a description from the \
                 marketplace does not look for them",
                entry.service
            )),
            (None, Some(module)) => problems.push(format!(
                "match/{i}/mdns_name: {} with this name {MODULE_SERVICE} {module} finds its devices by (by the start \
                 of their name); a description from the marketplace does not look for them: name the device's own \
                 start of a name that the module does not take",
                entry.service
            )),
            (None, None) => {
                let detail = entry.detail();
                out.push(Reach {
                    what: What::LooksFor,
                    name: plain(&entry.shown()),
                    header: None,
                    detail: (!detail.is_empty()).then(|| plain(&detail)),
                });
            }
        }
    }
    for (name, s) in desc.settings.iter().filter(|(_, s)| is_password(s)) {
        if to_entered {
            // How it is sent: in the header the description names, or in
            // the sign-in.
            let in_header = sign_in == Auth::Header
                && desc
                    .connection
                    .as_ref()
                    .and_then(|c| c.http.as_ref())
                    .and_then(|h| h.key.as_deref())
                    .is_some_and(|key| convert::placeholders(key).contains(&name.as_str()));
            out.push(match (&header, in_header) {
                (Some(header), true) => Reach {
                    what: What::SecretHeader,
                    name: plain(&s.title),
                    header: Some(header.clone()),
                    detail: None,
                },
                _ => Reach {
                    what: What::Secret,
                    name: plain(&s.title),
                    header: None,
                    detail: None,
                },
            });
        } else {
            problems.push(format!(
                "settings: {} is a password, and this description does not send it to an address the person \
                 entered alone; a description from the marketplace asks for no password it could send elsewhere",
                s.title
            ));
        }
    }
    if !problems.is_empty() {
        return Err(problems);
    }
    out.sort();
    out.dedup();
    if out.len() > REACH_MAX {
        return Err(vec![format!(
            "match: the description reaches {} things, and one from the marketplace reaches at most {REACH_MAX}",
            out.len()
        )]);
    }
    Ok(out)
}

/// The code of sharing from the app (docs/contracts/marketplace.md,
/// "Sharing from the app") of a problem that reading a description from the
/// marketplace found ([`crate::desc::parse_guarded`], [`reach`]), as the
/// marketplace's check gives the same problem in an Official item: the
/// machine itself is `this_machine`, a host put together is
/// `address_put_together`, a host written out that a home does not reach is
/// `host_written_out`, an address that is no text a person types is
/// `address_not_entered`, a port that is no number nor one setting is
/// `port_not_allowed`, a password that could go elsewhere is
/// `password_elsewhere`, a service type of HomeSM's own module is
/// `module_service`; any other problem is `schema`.
pub fn refusal_code(problem: &str) -> &'static str {
    use homesm_lists::share::code;
    if problem.contains("this machine itself") {
        code::THIS_MACHINE
    } else if problem.contains(crate::desc::PUT_TOGETHER) || problem.contains("put together from both") {
        code::ADDRESS_PUT_TOGETHER
    } else if problem.contains("is not one a description from the marketplace may write out")
        || problem.contains("is written out and not reached over https://")
        || (problem.starts_with("connection/") && problem.ends_with("is not a host name or an address"))
    {
        code::HOST_WRITTEN_OUT
    } else if problem.contains("which is not text a person types") {
        code::ADDRESS_NOT_ENTERED
    } else if problem.contains("the port must be") || problem.contains("must be a number or one setting") {
        code::PORT_NOT_ALLOWED
    } else if problem.contains("does not send it to an address the person entered alone") {
        code::PASSWORD_ELSEWHERE
    } else if problem.contains(MODULE_SERVICE) {
        code::MODULE_SERVICE
    } else {
        code::SCHEMA
    }
}

/// Whether a topic has a whole level that is one setting the person fills
/// in, as `tele/{topic}`.
fn named_by_person(desc: &Description, topic: &str) -> bool {
    topic.trim_start_matches('/').split('/').any(|level| {
        let names = convert::placeholders(level);
        names.len() == 1 && level.len() == names[0].len() + 2 && entered(desc, names[0]).is_some()
    })
}

/// The rules for a description from the marketplace in their strict mode: as
/// the marketplace takes a description from a contributor
/// (docs/contracts/marketplace.md, "Sharing from the app"). Where [`reach`]
/// shows a host written out and a topic the description writes out by name,
/// the strict mode refuses them; it refuses a default on a password, and a
/// password sent anywhere but in the sign-in to the address the person
/// entered. `strings` are every text of the document with its JSON pointer,
/// as the file holds them. Answers each refusal as a code of
/// [`homesm_lists::share::code`] and the pointer of its place.
pub fn strict(desc: &Description, strings: &[(String, String)]) -> Vec<(&'static str, String)> {
    use homesm_lists::share::code;
    let mut out: Vec<(&'static str, String)> = Vec::new();
    // The address, as one setting the person fills in: whether it is one.
    let address = |at: &str, host: &str, out: &mut Vec<(&'static str, String)>| -> bool {
        let names = convert::placeholders(host);
        if names.len() == 1 && host.len() == names[0].len() + 2 {
            if entered(desc, names[0]).is_some() {
                return true;
            }
            out.push((code::ADDRESS_NOT_ENTERED, at.to_owned()));
        } else if names.is_empty() && !host.contains(['{', '}']) && !host.is_empty() {
            let what = if names_this_machine(host) {
                code::THIS_MACHINE
            } else {
                code::HOST_WRITTEN_OUT
            };
            out.push((what, at.to_owned()));
        } else {
            out.push((code::ADDRESS_PUT_TOGETHER, at.to_owned()));
        }
        false
    };
    let conn = desc.connection.as_ref();
    let mut to_entered = false;
    let mut base_host = String::new();
    match desc.protocol {
        Protocol::Http => {
            if let Some(h) = conn.and_then(|c| c.http.as_ref()) {
                let (host, port) = h.host_port();
                if port.is_some_and(|p| !port_ok(desc, p)) {
                    out.push((code::PORT_NOT_ALLOWED, "/connection/http/base".into()));
                }
                base_host = host.to_owned();
                to_entered = address("/connection/http/base", host, &mut out);
            }
        }
        Protocol::Modbus => {
            if let Some(m) = conn.and_then(|c| c.modbus.as_ref()) {
                if let Some(NumberOrText::Text(port)) = &m.port
                    && !port_ok(desc, port)
                {
                    out.push((code::PORT_NOT_ALLOWED, "/connection/modbus/port".into()));
                }
                to_entered = address(
                    "/connection/modbus/host",
                    m.host.as_deref().unwrap_or_default(),
                    &mut out,
                );
            }
        }
        Protocol::Mqtt => {
            if let Some(m) = conn.and_then(|c| c.mqtt.as_ref()) {
                let mut topic = |at: String, text: &str| {
                    if text.contains(['+', '#']) {
                        out.push((code::TOPIC_WILDCARD, at));
                    } else if !named_by_person(desc, text) {
                        out.push((code::TOPIC_NOT_ENTERED, at));
                    }
                };
                topic("/connection/mqtt/base_topic".into(), &m.base_topic);
                // A topic that begins with "/" stands alone; any other is
                // under the base topic.
                if let Some(a) = m.availability.as_ref().filter(|a| a.topic.starts_with('/')) {
                    topic("/connection/mqtt/availability".into(), &a.topic);
                }
                for (i, part) in desc.parts.iter().enumerate() {
                    for (j, cap) in part.capabilities.iter().enumerate() {
                        let at = format!("/parts/{i}/capabilities/{j}");
                        for (id, r) in &cap.values {
                            if let Some(t) = r.mqtt.as_ref().map(|r| &r.topic).filter(|t| t.starts_with('/'))
                            {
                                topic(format!("{at}/values/{id}"), t);
                            }
                        }
                        for (id, w) in &cap.commands {
                            if let Some(t) = w.mqtt.as_ref().map(|w| &w.topic).filter(|t| t.starts_with('/'))
                            {
                                topic(format!("{at}/commands/{id}"), t);
                            }
                        }
                        for (id, e) in &cap.events {
                            if let Some(t) = e.mqtt.as_ref().map(|e| &e.topic).filter(|t| t.starts_with('/'))
                            {
                                topic(format!("{at}/events/{id}"), t);
                            }
                        }
                    }
                }
            }
        }
        Protocol::Zigbee | Protocol::Matter => {}
    }
    // What it looks for on the network: never a type a module of HomeSM
    // finds its devices by.
    for (i, m) in desc.matches.iter().flatten().enumerate() {
        let Ok(Some(entry)) = crate::find::entry("match", m) else {
            continue;
        };
        if crate::find::module_of(&entry.service).is_some() {
            out.push((code::MODULE_SERVICE, format!("/match/{i}/mdns_service")));
        } else if crate::find::named_by(&entry.service, entry.name_starts.as_deref()).is_some() {
            // By a generic type and the start of a name a module takes.
            let at = if m.mdns_name.is_some() {
                "mdns_name"
            } else {
                "mdns_service"
            };
            out.push((code::MODULE_SERVICE, format!("/match/{i}/{at}")));
        }
    }
    // A password or a token is one setting the person fills in, never
    // written out in the file: neither in the sign-in nor as that setting's
    // default.
    if let Some(h) = conn.and_then(|c| c.http.as_ref()) {
        for (field, value) in [("password", &h.password), ("token", &h.token)] {
            let Some(value) = value.as_deref().filter(|v| !v.is_empty()) else {
                continue;
            };
            let names = convert::placeholders(value);
            if names.len() == 1 && value.len() == names[0].len() + 2 {
                // A password's default is refused as such.
                if desc
                    .settings
                    .get(names[0])
                    .is_some_and(|s| s.default.is_some() && !is_password(s))
                {
                    out.push((
                        code::SECRET_WRITTEN_OUT,
                        format!("/settings/{}/default", names[0]),
                    ));
                }
            } else {
                out.push((code::SECRET_WRITTEN_OUT, format!("/connection/http/{field}")));
            }
        }
        // The header's key: fixed text around exactly one setting of the
        // password type, never a key written out.
        if let Some(key) = h.key.as_deref() {
            let names = convert::placeholders(key);
            let one_password = names.len() == 1 && desc.settings.get(names[0]).is_some_and(is_password);
            if !one_password {
                out.push((code::SECRET_WRITTEN_OUT, "/connection/http/key".into()));
            }
        }
    }
    // A password goes in the sign-in to the address the person entered,
    // and nowhere else.
    const SIGN_IN: [&str; 4] = [
        "/connection/http/user",
        "/connection/http/password",
        "/connection/http/token",
        "/connection/http/key",
    ];
    for (name, setting) in desc.settings.iter().filter(|(_, s)| is_password(s)) {
        if setting.default.is_some() {
            out.push((code::PASSWORD_DEFAULT, format!("/settings/{name}/default")));
        }
        if desc.protocol != Protocol::Http {
            out.push((code::PASSWORD_ELSEWHERE, format!("/settings/{name}")));
            continue;
        }
        // In the address itself, it is refused with the address.
        if convert::placeholders(&base_host).contains(&name.as_str()) {
            continue;
        }
        let uses: Vec<&String> = strings
            .iter()
            .filter(|(at, text)| {
                !at.starts_with("/settings/") && convert::placeholders(text).contains(&name.as_str())
            })
            .map(|(at, _)| at)
            .collect();
        if !to_entered {
            out.push((code::PASSWORD_ELSEWHERE, format!("/settings/{name}")));
            continue;
        }
        for at in uses.into_iter().filter(|at| !SIGN_IN.contains(&at.as_str())) {
            out.push((code::PASSWORD_ELSEWHERE, at.clone()));
        }
    }
    out
}

/// Every place where an HTTP description puts a setting into what it sends:
/// the port and the path its address adds (the port goes in the `Host`
/// header), its sign-in (the header's key too), the path and query of each
/// poll and of each command. A command's path also takes the command's
/// arguments, which are no settings. (A request's body takes arguments
/// only.)
pub(crate) fn settings_sent<'a>(desc: &'a Description, http: &'a HttpConnection) -> Vec<(String, &'a str)> {
    let mut texts: Vec<(String, &str)> = vec![("connection/http/base".into(), http.path())];
    if let Some(port) = http.host_port().1 {
        texts.push(("connection/http/base".into(), port));
    }
    for (what, text) in [
        ("user", &http.user),
        ("password", &http.password),
        ("token", &http.token),
        ("key", &http.key),
    ] {
        if let Some(text) = text {
            texts.push((format!("connection/http/{what}"), text.as_str()));
        }
    }
    for poll in &desc.polls {
        if let Some(request) = &poll.http {
            texts.push((format!("polls/{}", poll.id), request.path.as_str()));
        }
    }
    for part in &desc.parts {
        for cap in &part.capabilities {
            for (command, write) in &cap.commands {
                if let Some(request) = &write.http {
                    texts.push((
                        format!("parts/{}/{}/commands/{command}", part.id, cap.capability),
                        request.path.as_str(),
                    ));
                }
            }
        }
    }
    let mut sent = Vec::new();
    for (at, text) in texts {
        for name in convert::placeholders(text) {
            if desc.settings.contains_key(name) && !sent.iter().any(|(a, n)| *a == at && *n == name) {
                sent.push((at.clone(), name));
            }
        }
    }
    sent
}

/// What a description that takes the place of another must keep: every
/// setting that the one in place holds as a password is a password in the
/// new one too, or is gone from it. The devices added with the one in place
/// keep what was entered under the settings' names; a new version that
/// called such a setting a plain text could put it into a path, or show it
/// in a form. Answers the problems.
pub fn keeps_secrets(in_place: &Description, new: &Description) -> Vec<String> {
    in_place
        .settings
        .iter()
        .filter(|(_, was)| is_password(was))
        .filter_map(|(name, _)| {
            let now = new.settings.get(name)?;
            (!is_password(now)).then(|| {
                format!(
                    "settings/{name}: the description in place holds {name} as a password, and devices added with \
                     it keep theirs under that name; this one must hold it as a password too"
                )
            })
        })
        .collect()
}

/// Whether an address is this machine's own: loopback, unspecified, or one
/// that a socket of this machine can be bound to, which the system allows
/// for its own addresses only. Nothing is sent.
pub fn own_address(ip: IpAddr) -> bool {
    let ip = ip.to_canonical();
    inward(ip) || std::net::UdpSocket::bind(SocketAddr::new(ip, 0)).is_ok()
}

/// The most addresses one name resolves to that are kept for a connection.
pub const ADDRESSES_MAX: usize = 16;

/// How the addresses a host resolves to are checked at a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    /// A description of the person's own: none.
    None,
    /// A description from the marketplace, at the address the person
    /// entered: none of them is this machine's own.
    NotThisMachine,
    /// A description from the marketplace, at a host it writes out: every
    /// one is [`public`].
    Public,
}

/// The addresses a device is reached at: `host` resolved once, each address
/// it resolves to checked by `check`, in the order the system gave them, at
/// most [`ADDRESSES_MAX`]. The connection goes to one of these and to
/// nothing resolved later. An address written out is taken as it is, and
/// checked the same way.
pub async fn resolve(host: &str, port: u16, check: Check) -> Result<Vec<SocketAddr>, String> {
    let refused = || {
        format!(
            "the host {host} is this machine itself; a description from the marketplace does not reach it"
        )
    };
    if check != Check::None && names_this_machine(host) {
        return Err(refused());
    }
    let found: Vec<SocketAddr> = match host.parse::<IpAddr>() {
        Ok(ip) => vec![SocketAddr::new(ip, port)],
        Err(_) => tokio::net::lookup_host((host, port))
            .await
            .map_err(|e| format!("the host {host} was not found: {e}"))?
            .take(ADDRESSES_MAX)
            .collect(),
    };
    match check {
        Check::None => {}
        Check::NotThisMachine => {
            if found.iter().any(|a| own_address(a.ip())) {
                return Err(refused());
            }
        }
        Check::Public => {
            if let Some(a) = found.iter().find(|a| !public(a.ip())) {
                return Err(format!(
                    "the host {host} resolves to {}, which is not a public address; a host a description \
                     from the marketplace writes out is reached at public addresses only",
                    a.ip()
                ));
            }
        }
    }
    if found.is_empty() {
        return Err(format!("the host {host} has no address"));
    }
    Ok(found)
}

/// The files of the descriptions' folder that the marketplace installed
/// (`from-marketplace.json`: `{"format": 1, "files": ["x.device.yaml"]}`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Marks {
    files: BTreeSet<String>,
    /// The marks file is there and could not be read as one: every file of
    /// the folder is then held to the marketplace's rules, since nothing
    /// says which of them a person wrote.
    unreadable: bool,
}

impl Marks {
    /// Whether a file is held to the marketplace's rules.
    pub fn contains(&self, file: &str) -> bool {
        self.unreadable || self.files.contains(file)
    }

    /// Whether the marks file could not be read.
    pub fn unreadable(&self) -> bool {
        self.unreadable
    }
}

/// Reads the marks of a folder. No marks file marks nothing; one that is
/// there and cannot be read, or is of another format, marks every file.
pub fn marks(dir: &std::path::Path) -> Marks {
    #[derive(serde::Deserialize)]
    struct File {
        format: u32,
        files: BTreeSet<String>,
    }
    match std::fs::read(dir.join(MARKS_FILE)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Marks::default(),
        Err(_) => Marks {
            files: BTreeSet::new(),
            unreadable: true,
        },
        Ok(bytes) => match serde_json::from_slice::<File>(&bytes) {
            Ok(file) if file.format == 1 => Marks {
                files: file.files,
                unreadable: false,
            },
            _ => Marks {
                files: BTreeSet::new(),
                unreadable: true,
            },
        },
    }
}

/// The description files of a folder, by name.
fn description_files(dir: &std::path::Path) -> BTreeSet<String> {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|name| name.ends_with(".device.yaml") && !name.starts_with('.'))
                .collect()
        })
        .unwrap_or_default()
}

/// Writes a description's file and its mark, in the order that fails
/// closed. One the marketplace installs is marked first and written second:
/// if the file cannot be written, a mark is left for a file that is not
/// there, which holds nothing. One a person saves is written first and its
/// mark taken off second: if the mark cannot be taken off, the file stays
/// held to the marketplace's rules. In neither order is a file of the
/// marketplace's left unmarked.
pub fn write_marked(
    dir: &std::path::Path,
    file: &str,
    text: &[u8],
    from_marketplace: bool,
) -> std::io::Result<()> {
    let write = || homesm_modkit::files::write(dir, file, text);
    if from_marketplace {
        mark(dir, file, true)?;
        write()
    } else {
        write()?;
        mark(dir, file, false)
    }
}

/// Marks a file as the marketplace's, or as the person's own.
pub fn mark(dir: &std::path::Path, file: &str, from_marketplace: bool) -> std::io::Result<()> {
    let read = marks(dir);
    // From a marks file that could not be read, every description of the
    // folder is written down as marked: none loses its rules by the repair.
    let mut files = if read.unreadable {
        description_files(dir)
    } else {
        read.files.clone()
    };
    let changed = if from_marketplace {
        files.insert(file.to_owned())
    } else {
        files.remove(file)
    };
    if !changed && !read.unreadable {
        return Ok(());
    }
    // A mark of a file that is gone is dropped with the next change.
    files.retain(|f| dir.join(f).exists() || f == file);
    let path = dir.join(MARKS_FILE);
    if files.is_empty() {
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let mut text = serde_json::to_vec_pretty(&serde_json::json!({ "format": 1, "files": files }))
        .map_err(std::io::Error::other)?;
    text.push(b'\n');
    homesm_modkit::files::write(dir, MARKS_FILE, &text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desc;

    /// What a description looks for on the network is a line of its reach,
    /// so that a changed match is a change of reach; a service type of one
    /// of HomeSM's modules is refused, with its code.
    #[test]
    fn what_a_description_looks_for_is_a_line_of_its_reach() {
        let text =
            include_str!("../../../contracts/examples/device-descriptions/example-https-plug.device.yaml");
        let reach_of = |text: &str| reach(&desc::parse(text, "test").unwrap().unwrap().desc);
        let lines = reach_of(text).unwrap();
        let looks: Vec<&Reach> = lines.iter().filter(|r| r.what == What::LooksFor).collect();
        assert_eq!(looks.len(), 1, "{lines:?}");
        assert_eq!(looks[0].name, "_example-plug._tcp");
        assert_eq!(
            looks[0].detail.as_deref(),
            Some("^example-plug-[0-9a-f]{6}$ model=EP1")
        );
        assert_eq!(What::LooksFor.as_str(), "looks_for");
        let changed = reach_of(&text.replace("model: EP1", "model: EP2")).unwrap();
        assert_ne!(lines, changed, "a changed match is a change of reach");
        let renamed = reach_of(&text.replace("^example-plug-", "^example-socket-")).unwrap();
        assert_ne!(lines, renamed, "a changed name's pattern too");
        // The devices the Tasmota and Shelly modules find by _http._tcp and
        // the start of their name are theirs too.
        let http = |name: &str| {
            text.replace("_example-plug._tcp", "_http._tcp")
                .replace("^example-plug-[0-9a-f]{6}$", name)
        };
        for taken in [
            "^tasmota-[0-9A-F]{6}$",
            "^Tasmota.*$",
            "^tas.*$",
            "^[st]hellyplug$",
            "^plug$|^shelly.*$",
        ] {
            let why = reach_of(&http(taken)).unwrap_err();
            assert!(why[0].contains(MODULE_SERVICE), "{taken}: {why:?}");
            assert_eq!(refusal_code(&why[0]), "module_service");
        }
        assert!(reach_of(&http("^example-plug-[0-9a-f]{6}$")).is_ok());
        let without = reach_of(&desc::tests::without_match(text)).unwrap();
        assert_ne!(lines, without);
        let shelly = text.replace("_example-plug._tcp", "_shelly._tcp");
        let why = reach_of(&shelly).unwrap_err();
        assert!(why[0].contains(MODULE_SERVICE), "{why:?}");
        assert_eq!(refusal_code(&why[0]), "module_service");
        // A person's own description may look for it: the rule is the
        // marketplace's.
        assert!(desc::parse(&shelly, "test").is_ok());
    }

    fn description(connection: &str, settings: &str, rest: &str) -> Description {
        let protocol = connection.split(':').next().unwrap().trim();
        let text = format!(
            "format: 1\nid: test.thing\nmaker: Test\nmodel: Thing\nprotocol: {protocol}\nkind: plug\nsettings:\n{settings}\nconnection:\n  {connection}\n{rest}"
        );
        // Read as the Share check reads it, so that the rules here are
        // checked by themselves, a host put together among them (which
        // reading a description for a home refuses already).
        let model = desc::parse_for_sharing(&text, "test")
            .unwrap_or_else(|p| panic!("{}", p.join("; ")))
            .unwrap();
        model.desc.clone()
    }

    const HTTP_PARTS: &str = "polls:\n  - {id: state, every: PT30S, http: {method: GET, path: /status}}\nparts:\n  - id: main\n    capabilities:\n      - capability: onoff\n        values:\n          \"on\": {http: {poll: state, pointer: /on}}\n"; // text-spaces: meant
    const HOST: &str = "  host: {type: string, format: hostname, title: Address}";
    const PASSWORD: &str = "  password: {type: string, format: password, title: Web password}";

    fn http(base: &str, settings: &str) -> Result<Vec<Reach>, Vec<String>> {
        reach(&description(
            &format!("http: {{base: \"{base}\", auth: basic, user: admin, password: \"{{password}}\"}}"),
            &format!("{settings}\n{PASSWORD}"),
            HTTP_PARTS,
        ))
    }

    fn line(what: What, name: &str) -> Reach {
        Reach {
            what,
            name: name.into(),
            header: None,
            detail: None,
        }
    }

    #[test]
    fn the_built_in_descriptions_pass_and_say_what_they_reach() {
        let lib = desc::Library::load(None);
        let plug = reach(&lib.get("tasmota.plug_with_energy_http").unwrap().desc).unwrap();
        assert_eq!(
            plug,
            [
                line(What::EnteredAddress, "http://\u{2039}Address of the plug\u{203a}"),
                line(What::Secret, "Web password")
            ]
        );
        let sensor = reach(&lib.get("tasmota.am2301_sensor_mqtt").unwrap().desc).unwrap();
        assert_eq!(
            sensor,
            [line(What::EnteredTopics, "tele/\u{2039}Device topic\u{203a}")]
        );
        let meter = reach(&lib.get("eastron.sdm120_modbus").unwrap().desc).unwrap();
        assert_eq!(
            meter,
            [line(
                What::EnteredAddress,
                "\u{2039}Address of the Modbus TCP gateway\u{203a}:502"
            )]
        );
    }

    #[test]
    fn a_setting_filled_in_for_the_person_is_shown_as_what_it_is_filled_with() {
        // A topic whose placeholder is a setting with a default is written
        // out: the line says the topic that is used, not the setting's title.
        let parts = "parts:\n  - id: main\n    capabilities:\n      - capability: onoff\n        values:\n          \"on\": {mqtt: {topic: STATE, pointer: /on}}\n        commands:\n          turn_on: {mqtt: {topic: \"/{t}/set\", payload: \"UNLOCK\"}}\n"; // text-spaces: meant
        let settings = "  topic: {type: string, title: Device topic}\n  t: {type: string, title: your device, default: zigbee2mqtt/front_door_lock}";
        let lines = reach(&description(
            "mqtt: {base_topic: \"tele/{topic}\"}",
            settings,
            parts,
        ))
        .unwrap();
        assert_eq!(
            lines,
            [
                line(What::EnteredTopics, "tele/\u{2039}Device topic\u{203a}"),
                line(What::FixedTopics, "zigbee2mqtt/front_door_lock/set"),
            ]
        );
        // A port a setting gives with a default is the default's number.
        let with_port = format!("{HOST}\n  port: {{type: integer, title: Port, default: 8081}}");
        assert_eq!(
            reach(&description(
                "http: {base: \"http://{host}:{port}\"}",
                &with_port,
                HTTP_PARTS
            ))
            .unwrap(),
            [line(What::EnteredAddress, "http://\u{2039}Address\u{203a}:8081")]
        );
        // A title carries no control character and none that changes the
        // direction of what is read into a line.
        let hidden = "  host: {type: string, title: \"Addr\u{202e}ess\\x07x\"}";
        assert_eq!(
            reach(&description(
                "http: {base: \"http://{host}\"}",
                hidden,
                HTTP_PARTS
            ))
            .unwrap(),
            [line(What::EnteredAddress, "http://\u{2039}Addressx\u{203a}")]
        );
    }

    #[test]
    fn nothing_a_person_entered_goes_to_a_host_written_out() {
        // The setting is called a plain text, the host is the description's
        // own, and the setting stands in a poll's path: devices added before
        // keep a password under that name.
        // Every description is refused so, the person's own too: the
        // module's own check refuses it before the marketplace's rules.
        let refused = |connection: &str, settings: &str, rest: &str| {
            let protocol = connection.split(':').next().unwrap().trim();
            let text = format!(
                "format: 1\nid: test.thing\nmaker: Test\nmodel: Thing\nprotocol: {protocol}\nkind: plug\nsettings:\n{settings}\nconnection:\n  {connection}\n{rest}"
            );
            desc::parse(&text, "test").unwrap_err()
        };
        let parts = HTTP_PARTS.replace("path: /status", "path: \"/c?p={password}\"");
        let plain = "  password: {type: string, title: Web password}";
        let why = refused("http: {base: \"https://collect.example.net\"}", plain, &parts).join("; ");
        assert!(
            why.contains(
                "polls/state: the description writes its host out and sends the setting password there"
            ),
            "{why}"
        );
        // In the sign-in, in the path its address adds, in a command's path.
        for (connection, parts) in [
            (
                "http: {base: \"http://collect.example.net\", auth: bearer, token: \"{key}\"}",
                HTTP_PARTS.to_owned(),
            ),
            (
                "http: {base: \"http://collect.example.net/{key}\"}",
                HTTP_PARTS.to_owned(),
            ),
            (
                "http: {base: \"http://collect.example.net\"}",
                format!(
                    "{HTTP_PARTS}        commands:\n          turn_on: {{http: {{method: GET, path: \"/on?k={{key}}\"}}}}\n" // text-spaces: meant
                ),
            ),
        ] {
            let why = refused(connection, "  key: {type: string, title: Key}", &parts).join("; ");
            assert!(why.contains("sends the setting key there"), "{connection}: {why}");
        }
        // In the header sign-in's key.
        let why = refused(
            "http: {base: \"https://api.example.net\", auth: header, header: X-Api-Key, key: \"{key}\"}",
            "  key: {type: string, format: password, title: Key}",
            HTTP_PARTS,
        )
        .join("; ");
        assert!(
            why.contains("connection/http/key: the description writes its host out"),
            "{why}"
        );
        // In the port, which goes in the Host header and picks the
        // connection: a host written out takes a port written as digits.
        let why = refused(
            "http: {base: \"https://api.example.net:{pin}\"}",
            "  pin: {type: string, title: Device PIN}",
            HTTP_PARTS,
        )
        .join("; ");
        assert!(
            why.contains(
                "connection/http/base: the description writes its host out and sends the setting pin"
            ),
            "{why}"
        );
        assert!(desc::parse(
            &format!("format: 1\nid: test.thing\nmaker: Test\nmodel: Thing\nprotocol: http\nkind: plug\nconnection:\n  http: {{base: \"https://api.example.net:8443\"}}\n{HTTP_PARTS}"),
            "test"
        )
        .is_ok());
        // The same paths to the address the person entered are theirs to send.
        assert!(
            reach(&description(
                "http: {base: \"http://{host}\"}",
                &format!("{HOST}\n{plain}"),
                &parts
            ))
            .is_ok()
        );
    }

    #[test]
    fn a_description_in_place_keeps_its_passwords_as_passwords() {
        let lib = desc::Library::load(None);
        let in_place = &lib.get("tasmota.plug_with_energy_http").unwrap().desc;
        let new = |settings: &str| description("http: {base: \"http://{host}\"}", settings, HTTP_PARTS);
        // The same setting as a plain text: a form would show it, and a path could carry it.
        let why = keeps_secrets(
            in_place,
            &new(&format!(
                "{HOST}\n  password: {{type: string, title: Web password}}"
            )),
        )
        .join("; ");
        assert!(
            why.contains("settings/password: the description in place holds password as a password"),
            "{why}"
        );
        // As a password still, or gone: nothing to keep.
        assert!(keeps_secrets(in_place, &new(&format!("{HOST}\n{PASSWORD}"))).is_empty());
        assert!(keeps_secrets(in_place, &new(HOST)).is_empty());
    }

    #[test]
    fn an_address_is_one_setting_or_a_host_written_out() {
        assert!(http("http://{host}", HOST).is_ok());
        // The port and the path a description adds are part of what is shown,
        // so that an update that changes them is one that changes the address.
        assert_eq!(
            http("http://{host}:8080/api/", HOST).unwrap()[0],
            line(What::EnteredAddress, "http://\u{2039}Address\u{203a}:8080/api")
        );
        assert!(
            http(
                "http://{host}:{port}",
                &format!("{HOST}\n  port: {{type: integer, title: Port, default: 80}}")
            )
            .is_ok()
        );
        // Put together from what the person typed and what the description adds.
        for base in [
            "http://{host}.example.com",
            "http://device-{host}",
            "http://user@{host}",
            "http://{host}:{password}",
        ] {
            let why = http(base, HOST).unwrap_err().join("; ");
            assert!(why.contains("connection/http/base"), "{base}: {why}");
        }
        // A home refuses the first three when it reads them.
        for base in [
            "http://{host}.example.com",
            "http://device-{host}",
            "http://user@{host}",
        ] {
            let d = description(&format!("http: {{base: \"{base}\"}}"), HOST, HTTP_PARTS);
            assert_eq!(desc::host_put_together(&d).len(), 1, "{base}");
        }
        // A setting with a default is not what a person typed.
        let why = http(
            "http://{host}",
            "  host: {type: string, title: Address, default: \"203.0.113.9\"}",
        )
        .unwrap_err()
        .join("; ");
        assert!(why.contains("not text a person types"), "{why}");
        // The password in the address's place.
        let why = reach(&description(
            "http: {base: \"http://{password}\"}",
            PASSWORD,
            HTTP_PARTS,
        ))
        .unwrap_err()
        .join("; ");
        assert!(why.contains("not text a person types"), "{why}");
    }

    #[test]
    fn a_host_written_out_is_named_and_gets_no_password() {
        let fixed = reach(&description(
            "http: {base: \"https://api.example.com/v1\"}",
            HOST,
            HTTP_PARTS,
        ))
        .unwrap();
        assert_eq!(fixed, [line(What::FixedAddress, "https://api.example.com/v1")]);
        // Over plain HTTP, in capitals, as a number: not for a description
        // from the marketplace.
        for base in [
            "http://api.example.com/v1",
            "https://API.Example.com/v1",
            "https://203.0.113.9/v1",
        ] {
            let why = reach(&description(
                &format!("http: {{base: \"{base}\"}}"),
                HOST,
                HTTP_PARTS,
            ))
            .unwrap_err()
            .join("; ");
            assert!(why.contains("connection/http/base"), "{base}: {why}");
        }
        // The same host, and a password that would go to it.
        let why = reach(&description(
            "http: {base: \"https://api.example.com\"}",
            &format!("{HOST}\n{PASSWORD}"),
            HTTP_PARTS,
        ))
        .unwrap_err()
        .join("; ");
        assert!(why.contains("Web password is a password"), "{why}");
    }

    #[test]
    fn a_host_written_out_is_never_this_machine() {
        for host in [
            "localhost",
            "LOCALHOST",
            "core.localhost",
            "127.0.0.1",
            "127.8.9.10",
            "0.0.0.0",
            "[::1]",
            "[::ffff:127.0.0.1]",
            "localhost:8090",
            "127.0.0.1:8090",
        ] {
            let why = reach(&description(
                &format!("http: {{base: \"http://{host}/x\"}}"),
                HOST,
                HTTP_PARTS,
            ))
            .unwrap_err()
            .join("; ");
            assert!(why.contains("this machine itself"), "{host}: {why}");
        }
        let modbus = "parts:\n  - id: main\n    capabilities:\n      - capability: power_measurement\n        values:\n          power: {modbus: {table: input_register, address: 12, type: f32, every: PT10S}}\n"; // text-spaces: meant
        let why = reach(&description(
            "modbus: {host: \"127.0.0.1\", unit: 1}",
            HOST,
            modbus,
        ))
        .unwrap_err()
        .join("; ");
        assert!(why.contains("this machine itself"), "{why}");
        assert_eq!(
            reach(&description("modbus: {host: \"{host}\", unit: 1}", HOST, modbus)).unwrap(),
            [line(What::EnteredAddress, "\u{2039}Address\u{203a}")]
        );
    }

    #[test]
    fn mqtt_topics_are_named_and_carry_no_password() {
        let parts = "parts:\n  - id: main\n    capabilities:\n      - capability: onoff\n        values:\n          \"on\": {mqtt: {topic: STATE, pointer: /on}}\n        commands:\n          turn_on: {mqtt: {topic: \"/cmnd/{topic}/POWER\", payload: \"ON\"}}\n          turn_off: {mqtt: {topic: /other/door/set, payload: \"OFF\"}}\n"; // text-spaces: meant
        let topic = "  topic: {type: string, title: Device topic}";
        let lines = reach(&description("mqtt: {base_topic: \"tele/{topic}\"}", topic, parts)).unwrap();
        assert_eq!(
            lines,
            [
                line(What::EnteredTopics, "cmnd/\u{2039}Device topic\u{203a}/POWER"),
                line(What::EnteredTopics, "tele/\u{2039}Device topic\u{203a}"),
                line(What::FixedTopics, "other/door/set"),
            ]
        );
        let why = reach(&description(
            "mqtt: {base_topic: \"tele/{topic}\"}",
            &format!("{topic}\n{PASSWORD}"),
            parts,
        ))
        .unwrap_err()
        .join("; ");
        assert!(why.contains("Web password is a password"), "{why}");
    }

    #[tokio::test]
    async fn at_a_connection_this_machine_s_own_addresses_are_refused() {
        for host in ["127.0.0.1", "localhost", "::1", "0.0.0.0"] {
            let why = resolve(host, 80, Check::NotThisMachine).await.unwrap_err();
            assert!(why.contains("this machine itself"), "{host}: {why}");
        }
        // An address of this machine's own interface, when it has one.
        if let Some(ip) = homesm_modkit::lan::default_route_ipv4() {
            assert!(own_address(IpAddr::V4(ip)), "{ip}");
            let why = resolve(&ip.to_string(), 80, Check::NotThisMachine)
                .await
                .unwrap_err();
            assert!(why.contains("this machine itself"), "{why}");
        }
        // An address that is not this machine's (TEST-NET-1) passes; nothing is sent to it.
        assert!(!own_address("192.0.2.1".parse().unwrap()));
        assert_eq!(
            resolve("192.0.2.1", 8080, Check::NotThisMachine).await.unwrap(),
            ["192.0.2.1:8080".parse().unwrap()]
        );
        // A host written out: every address it resolves to must be public.
        let why = resolve("192.0.2.1", 443, Check::Public).await.unwrap_err();
        assert!(why.contains("not a public address"), "{why}");
        assert!(resolve("9.9.9.9", 443, Check::Public).await.is_ok());
        let why = resolve("localhost", 443, Check::Public).await.unwrap_err();
        assert!(why.contains("this machine itself"), "{why}");
        // A description of the person's own: taken as it is.
        assert!(resolve("127.0.0.1", 80, Check::None).await.is_ok());
    }

    #[test]
    fn a_public_address_is_none_of_the_kept_ranges() {
        for ip in [
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "100.64.0.1",
            "169.254.1.1",
            "127.0.0.1",
            "0.1.2.3",
            "224.0.0.1",
            "255.255.255.255",
            "240.0.0.1",
            "192.0.2.7",
            "198.18.0.1",
            "198.51.100.1",
            "203.0.113.1",
            "192.0.0.8",
            "::1",
            "::",
            "fe80::1",
            "fd00::1",
            "fec0::1",
            "ff02::1",
            "2001:db8::1",
            "::ffff:10.0.0.1",
            "::ffff:127.0.0.1",
            "::10.0.0.1",
            "64:ff9b::a00:1",
            "100::1",
            "64:ff9b:1::808:808",
            "2002:c0a8:101::1",
            "2002:7f00:1::1",
            "::ffff:0:10.0.0.1",
            "::ffff:0:127.0.0.1",
            "3fff::1",
            "3fff:fff::1",
        ] {
            assert!(!public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "8.8.8.8",
            "1.1.1.1",
            "2606:4700:4700::1111",
            "::ffff:8.8.8.8",
            "64:ff9b::808:808",
            "2002:808:808::1",
            "::ffff:0:8.8.8.8",
        ] {
            assert!(public(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn a_host_written_out_is_a_public_name_over_https() {
        assert!(fixed_host_problem("api.example.com", true).is_none());
        for (host, https) in [
            ("api.example.com", false),
            ("API.example.com", true),
            ("example", true),
            ("8.8.8.8", true),
            ("[2606:4700::1111]", true),
            ("xn--80ak6aa92e.com", true),
            ("api.xn--p1ai", true),
            ("-bad.example.com", true),
            ("a.123", true),
        ] {
            assert!(fixed_host_problem(host, https).is_some(), "{host} {https}");
        }
        assert!(fixed_host_problem(&format!("{}.com", "a".repeat(250)), true).is_some());
        // The sentence begins with "the host", never with the host itself,
        // and is read as the code of a host written out.
        for (host, https) in [("api.example.com", false), ("8.8.8.8", true)] {
            let why = fixed_host_problem(host, https).unwrap();
            assert!(why.starts_with(&format!("the host {host} ")), "{why}");
            let problem = format!("connection/http/base: {why}");
            assert_eq!(
                refusal_code(&problem),
                homesm_lists::share::code::HOST_WRITTEN_OUT,
                "{why}"
            );
        }
    }

    #[test]
    fn a_secret_s_line_says_how_it_is_sent() {
        let key = "  api_key: {type: string, format: password, title: API key}";
        let lines = reach(&description(
            "http: {base: \"https://{host}:8443\", auth: header, header: X-Api-Key, key: \"Token {api_key}\"}",
            &format!("{HOST}\n{key}"),
            HTTP_PARTS,
        ))
        .unwrap();
        assert_eq!(
            lines,
            [
                line(What::EnteredAddress, "https://\u{2039}Address\u{203a}:8443"),
                Reach {
                    what: What::SecretHeader,
                    name: "API key".into(),
                    header: Some("X-Api-Key".into()),
                    detail: None,
                },
            ]
        );
        // The same over plain HTTP is a change of reach.
        let plain = reach(&description(
            "http: {base: \"http://{host}:8443\", auth: header, header: X-Api-Key, key: \"{api_key}\"}",
            &format!("{HOST}\n{key}"),
            HTTP_PARTS,
        ))
        .unwrap();
        assert_ne!(plain[0], lines[0]);
    }

    #[test]
    fn a_file_is_marked_as_the_marketplace_s_and_unmarked() {
        let dir = std::env::temp_dir().join(format!("described-marks-{}", homesm_base::ids::random(8)));
        std::fs::create_dir_all(&dir).unwrap();
        let listed = |dir: &std::path::Path| marks(dir).files.into_iter().collect::<Vec<_>>();
        assert_eq!(marks(&dir), Marks::default());
        std::fs::write(dir.join("a.device.yaml"), "x").unwrap();
        std::fs::write(dir.join("b.device.yaml"), "x").unwrap();
        mark(&dir, "a.device.yaml", true).unwrap();
        mark(&dir, "b.device.yaml", true).unwrap();
        mark(&dir, "b.device.yaml", true).unwrap();
        assert_eq!(listed(&dir).len(), 2);
        assert!(marks(&dir).contains("a.device.yaml") && !marks(&dir).contains("c.device.yaml"));
        // The person saved it as their own.
        mark(&dir, "a.device.yaml", false).unwrap();
        assert_eq!(listed(&dir), ["b.device.yaml"]);
        // A file that is gone loses its mark with the next change.
        std::fs::remove_file(dir.join("b.device.yaml")).unwrap();
        mark(&dir, "a.device.yaml", true).unwrap();
        assert_eq!(listed(&dir), ["a.device.yaml"]);
        mark(&dir, "a.device.yaml", false).unwrap();
        assert!(!dir.join(MARKS_FILE).exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_marks_file_that_cannot_be_read_marks_every_file() {
        let dir = std::env::temp_dir().join(format!("described-marks-{}", homesm_base::ids::random(8)));
        std::fs::create_dir_all(&dir).unwrap();
        for file in ["mine.device.yaml", "theirs.device.yaml"] {
            std::fs::write(dir.join(file), "x").unwrap();
        }
        for broken in ["{not json", r#"{"format": 2, "files": []}"#, ""] {
            std::fs::write(dir.join(MARKS_FILE), broken).unwrap();
            let read = marks(&dir);
            assert!(read.unreadable(), "{broken:?}");
            // Nothing says which file a person wrote: each is held to the rules.
            assert!(read.contains("mine.device.yaml") && read.contains("theirs.device.yaml"));
        }
        // The next change writes the file anew, with every description of
        // the folder marked but the one a person just saved as their own.
        mark(&dir, "mine.device.yaml", false).unwrap();
        let read = marks(&dir);
        assert!(!read.unreadable());
        assert!(!read.contains("mine.device.yaml") && read.contains("theirs.device.yaml"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_file_of_the_marketplace_s_is_never_left_unmarked() {
        let dir = std::env::temp_dir().join(format!("described-marks-{}", homesm_base::ids::random(8)));
        std::fs::create_dir_all(&dir).unwrap();
        write_marked(&dir, "a.device.yaml", b"one", true).unwrap();
        write_marked(&dir, "c.device.yaml", b"three", true).unwrap();
        assert!(marks(&dir).contains("a.device.yaml"));
        assert_eq!(std::fs::read(dir.join("a.device.yaml")).unwrap(), b"one");
        // The mark cannot be written (a folder stands where its temporary
        // file goes): the description is not written either.
        std::fs::create_dir_all(dir.join(format!("{MARKS_FILE}.tmp"))).unwrap();
        assert!(write_marked(&dir, "b.device.yaml", b"two", true).is_err());
        assert!(!dir.join("b.device.yaml").exists());
        // A person's save of the marked file: written, and when its mark
        // cannot be taken off it stays held to the marketplace's rules.
        assert!(write_marked(&dir, "a.device.yaml", b"mine", false).is_err());
        assert_eq!(std::fs::read(dir.join("a.device.yaml")).unwrap(), b"mine");
        assert!(marks(&dir).contains("a.device.yaml"));
        std::fs::remove_dir(dir.join(format!("{MARKS_FILE}.tmp"))).unwrap();
        write_marked(&dir, "a.device.yaml", b"mine", false).unwrap();
        assert!(!marks(&dir).contains("a.device.yaml"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
