//! TR-064, the FRITZ!Box's interface for programs on the home network
//! (AVM, "TR-064 First Steps" and the service descriptions it links): a
//! description of the box and its services at `/tr64desc.xml`, and SOAP
//! actions posted to each service's control address, signed with HTTP
//! digest authentication. The box pushes nothing to a client: the module
//! reads it on a timer.

use std::io;
use std::time::Duration;

use homesm_modkit::local::{self, Call, Target};

use crate::auth::{self, Digest};
use crate::xml;

/// TR-064's port on the home network; 49443 is the same over TLS.
pub const PORT: u16 = 49000;
/// The largest answer read: the description of a box with every service is
/// some 30 KiB; a host list of 200 devices some 150 KiB.
pub const MAX_ANSWER: usize = 64 * 1024;
pub const MAX_HOST_LIST: usize = 512 * 1024;
/// The time one request may take in all.
pub const TIMEOUT: Duration = Duration::from_secs(6);
/// Services kept from the description.
const MAX_SERVICES: usize = 64;

pub const DEVICE_INFO: &str = "urn:dslforum-org:service:DeviceInfo:1";
pub const DEVICE_CONFIG: &str = "urn:dslforum-org:service:DeviceConfig:1";
pub const COMMON_IF: &str = "urn:dslforum-org:service:WANCommonInterfaceConfig:1";
pub const HOSTS: &str = "urn:dslforum-org:service:Hosts:1";
const WLAN: &str = "urn:dslforum-org:service:WLANConfiguration:";

/// Why a request did not work.
#[derive(Debug, Clone, PartialEq)]
pub enum Fail {
    /// The box did not answer, or not in time.
    Unreachable(String),
    /// The box refused the user name or the password, or the user may not
    /// do this.
    Refused(String),
    /// The box has no such service or action.
    Missing(String),
    /// AHA-HTTP's session ended: sign in again.
    Session,
    /// Anything else the box answered.
    Other(String),
}

impl std::fmt::Display for Fail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Fail::Unreachable(s) | Fail::Refused(s) | Fail::Missing(s) | Fail::Other(s) => f.write_str(s),
            Fail::Session => f.write_str("the FRITZ!Box ended the session"),
        }
    }
}

fn unreachable(e: io::Error) -> Fail {
    Fail::Unreachable(e.to_string())
}

/// What the description says.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Description {
    pub model: String,
    pub name: String,
    /// The FRITZ!OS version as the box shows it: `164.07.57`.
    pub display: String,
    /// Each service's type and control address.
    pub services: Vec<(String, String)>,
}

impl Description {
    pub fn parse(doc: &str) -> Result<Description, String> {
        let root = xml::parse(doc)?;
        if root.name != "root" {
            return Err("not a TR-064 description".into());
        }
        let device = root.child("device").ok_or("the description names no device")?;
        let mut services = Vec::new();
        for n in root.descendants() {
            if n.name == "service"
                && let (Some(t), Some(c)) = (n.text_of("serviceType"), n.text_of("controlURL"))
                && services.len() < MAX_SERVICES
            {
                services.push((xml::cut(t, 120), xml::cut(c, 120)));
            }
        }
        let display = root
            .child("systemVersion")
            .and_then(|v| v.text_of("Display"))
            .unwrap_or_default();
        Ok(Description {
            model: xml::cut(device.text_of("modelName").unwrap_or_default(), 60),
            name: xml::cut(device.text_of("friendlyName").unwrap_or_default(), 60),
            display: xml::cut(display, 32),
            services,
        })
    }

    /// A service's control address.
    pub fn control(&self, service: &str) -> Option<&str> {
        self.services
            .iter()
            .find(|(t, _)| t == service)
            .map(|(_, c)| c.as_str())
    }

    /// The guest Wi-Fi: the last of the box's Wi-Fi networks
    /// (WLANConfiguration), as AVM numbers them: 1 and 2 (and 3) are the
    /// home network's bands, the last one the guest network. A box with a
    /// single Wi-Fi network has none.
    pub fn guest_wifi(&self) -> Option<String> {
        let n = self.services.iter().filter(|(t, _)| t.starts_with(WLAN)).count();
        (n >= 2).then(|| format!("{WLAN}{n}"))
    }
}

/// A box's TR-064, with its user, password and digest state.
pub struct Tr064 {
    pub target: Target,
    pub user: String,
    password: String,
    digest: Digest,
}

impl std::fmt::Debug for Tr064 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tr064")
            .field("target", &self.target.authority())
            .field("user", &self.user)
            .finish_non_exhaustive()
    }
}

/// The arguments of an answer, by name, `New` dropped: `UpTime`.
pub type Args = Vec<(String, String)>;

pub fn arg<'a>(args: &'a Args, name: &str) -> Option<&'a str> {
    args.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
}

fn envelope(service: &str, action: &str, args: &[(&str, String)]) -> String {
    let mut body = String::new();
    for (k, v) in args {
        body.push_str(&format!("<{k}>{}</{k}>", xml::escape(v)));
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
         <s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
         s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\">\
         <s:Body><u:{action} xmlns:u=\"{service}\">{body}</u:{action}></s:Body></s:Envelope>"
    )
}

/// Reads a SOAP answer: its arguments, or the fault the box gave.
pub fn answer(status: u16, doc: &str, action: &str) -> Result<Args, Fail> {
    let root = xml::parse(doc).map_err(|e| Fail::Other(format!("the answer is not SOAP: {e}")))?;
    let body = root
        .child("Body")
        .ok_or_else(|| Fail::Other("the answer has no SOAP body".into()))?;
    if let Some(fault) = body.child("Fault") {
        let err = fault.child("detail").and_then(|d| d.child("UPnPError"));
        let code = err
            .and_then(|e| e.number("errorCode"))
            .map(|c| c as i64)
            .unwrap_or(0);
        let text = err
            .and_then(|e| e.text_of("errorDescription"))
            .unwrap_or("no description");
        let words = format!("the FRITZ!Box refused {action}: {code} {}", xml::cut(text, 80));
        return Err(match code {
            606 => Fail::Refused(format!(
                "{words} (the user may not do this: it needs the right FRITZ!Box settings)"
            )),
            401 => Fail::Missing(words),
            _ => Fail::Other(words),
        });
    }
    if status != 200 {
        return Err(Fail::Other(format!("the FRITZ!Box answered HTTP {status}")));
    }
    let want = format!("{action}Response");
    let r = body
        .child(&want)
        .ok_or_else(|| Fail::Other(format!("the answer is not {want}")))?;
    Ok(r.children
        .iter()
        .map(|c| {
            (
                c.name.strip_prefix("New").unwrap_or(&c.name).to_owned(),
                xml::cut(&c.text, 512),
            )
        })
        .collect())
}

impl Tr064 {
    pub fn new(target: Target, user: String, password: String) -> Tr064 {
        Tr064 {
            target,
            user,
            password,
            digest: Digest::default(),
        }
    }

    /// The description at `/tr64desc.xml`, which needs no sign-in.
    pub async fn describe(&self) -> Result<Description, Fail> {
        let a = local::send(
            &self.target,
            &Call::get("/tr64desc.xml", MAX_ANSWER).timeout(TIMEOUT),
        )
        .await
        .map_err(unreachable)?;
        if a.status == 404 {
            return Err(Fail::Missing(
                "the box has no TR-064 (turn on \"Allow access for applications\" in its Home Network settings)"
                    .into(),
            ));
        }
        if a.status != 200 {
            return Err(Fail::Other(format!("the description: HTTP {}", a.status)));
        }
        Description::parse(&a.text()).map_err(Fail::Other)
    }

    /// A GET signed like an action, for an address an action gave (the host
    /// list).
    pub async fn get(&mut self, path: &str, limit: usize) -> Result<String, Fail> {
        let a = self.signed(|| Call::get(path, limit), "GET", path).await?;
        if a.status != 200 {
            return Err(Fail::Other(format!("the FRITZ!Box answered HTTP {}", a.status)));
        }
        Ok(a.text())
    }

    /// Sends a request, signed with the last challenge when there is one;
    /// a 401 brings a new challenge, and the request goes once more.
    async fn signed(
        &mut self,
        make: impl Fn() -> Call,
        method: &str,
        uri: &str,
    ) -> Result<local::Answer, Fail> {
        for round in 0..2 {
            let mut call = make().timeout(TIMEOUT);
            if let Some(h) = self.digest.header(&self.user, &self.password, method, uri) {
                call = call.header("Authorization", h);
            }
            let a = local::send(&self.target, &call).await.map_err(unreachable)?;
            if a.status != 401 {
                return Ok(a);
            }
            let fresh = a
                .header("www-authenticate")
                .and_then(auth::challenge)
                .ok_or_else(|| {
                    Fail::Other("the FRITZ!Box asks for a sign-in this module does not know".into())
                })?;
            let stale = self
                .digest
                .challenge
                .as_ref()
                .is_some_and(|c| c.nonce != fresh.nonce);
            self.digest.take(fresh);
            // A first request has no challenge yet, and one whose nonce went
            // stale is signed again; a second refusal is the password.
            if round == 1 && !stale {
                break;
            }
        }
        Err(Fail::Refused(
            "the FRITZ!Box refused the user name or password".into(),
        ))
    }

    /// One action of a service.
    pub async fn call(
        &mut self,
        service: &str,
        control: &str,
        action: &str,
        args: &[(&str, String)],
    ) -> Result<Args, Fail> {
        let body = envelope(service, action, args);
        let soap_action = format!("\"{service}#{action}\"");
        let a = self
            .signed(
                || {
                    Call::post(control, MAX_ANSWER)
                        .header("SOAPAction", soap_action.clone())
                        .body("text/xml; charset=\"utf-8\"", body.clone().into_bytes())
                },
                "POST",
                control,
            )
            .await?;
        if a.status == 404 {
            return Err(Fail::Missing(format!("the FRITZ!Box has no {control}")));
        }
        answer(a.status, &a.text(), action)
    }
}

/// A device the box knows on its home network (its host list).
#[derive(Debug, Clone, PartialEq)]
pub struct Host {
    /// Twelve lower-case hexadecimal digits.
    pub mac: String,
    pub name: String,
    pub ip: String,
    pub active: bool,
    /// On the guest network.
    pub guest: bool,
}

/// Twelve lower-case hexadecimal digits of a MAC address written with or
/// without separators.
pub fn mac12(s: &str) -> Option<String> {
    let hex: String = s.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    let seps = s.chars().all(|c| c.is_ascii_hexdigit() || c == ':' || c == '-');
    (hex.len() == 12 && seps).then(|| hex.to_ascii_lowercase())
}

/// `aa:bb:cc:dd:ee:ff` of twelve hexadecimal digits.
pub fn mac_colons(mac: &str) -> String {
    mac.as_bytes()
        .chunks(2)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect::<Vec<_>>()
        .join(":")
}

/// Hosts at most read from a list.
pub const MAX_HOSTS: usize = 512;

/// The XML of `X_AVM-DE_GetHostListPath`'s address: `<List><Item>…`.
pub fn hosts(doc: &str) -> Result<Vec<Host>, String> {
    let root = xml::parse(doc)?;
    let mut out = Vec::new();
    for item in root.all("Item") {
        if out.len() >= MAX_HOSTS {
            break;
        }
        let Some(mac) = item.text_of("MACAddress").and_then(mac12) else {
            continue;
        };
        let flag = |n: &str| {
            item.text_of(n)
                .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        };
        out.push(Host {
            mac,
            name: xml::cut(item.text_of("HostName").unwrap_or_default(), 60),
            ip: xml::cut(item.text_of("IPAddress").unwrap_or_default(), 45),
            active: flag("Active"),
            guest: flag("X_AVM-DE_Guest"),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const DESC: &str = include_str!("../tests/fixtures/tr64desc.xml");

    #[test]
    fn the_description_names_the_services() {
        let d = Description::parse(DESC).unwrap();
        assert_eq!(d.model, "FRITZ!Box 7530 AX");
        assert_eq!(d.display, "256.07.29");
        assert_eq!(d.control(DEVICE_INFO), Some("/upnp/control/deviceinfo"));
        assert_eq!(d.control(COMMON_IF), Some("/upnp/control/wancommonifconfig1"));
        assert_eq!(
            d.guest_wifi().as_deref(),
            Some("urn:dslforum-org:service:WLANConfiguration:3")
        );
        assert!(Description::parse("<other/>").is_err());
    }

    #[test]
    fn answers_and_faults_are_read() {
        let ok = r#"<?xml version="1.0"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body>
            <u:GetInfoResponse xmlns:u="urn:dslforum-org:service:DeviceInfo:1"><NewUpTime>2518179</NewUpTime>
            <NewSoftwareVersion>256.07.29</NewSoftwareVersion></u:GetInfoResponse></s:Body></s:Envelope>"#;
        let a = answer(200, ok, "GetInfo").unwrap();
        assert_eq!(arg(&a, "UpTime"), Some("2518179"));
        let fault = r#"<s:Envelope xmlns:s="x"><s:Body><s:Fault><faultcode>s:Client</faultcode>
            <detail><UPnPError xmlns="urn:dslforum-org:control-1-0"><errorCode>606</errorCode>
            <errorDescription>Action Not Authorized</errorDescription></UPnPError></detail></s:Fault></s:Body></s:Envelope>"#;
        assert!(matches!(answer(500, fault, "Reboot"), Err(Fail::Refused(_))));
        let missing = fault.replace("606", "401");
        assert!(matches!(answer(500, &missing, "Reboot"), Err(Fail::Missing(_))));
        let other = fault.replace("606", "820");
        assert!(matches!(answer(500, &other, "Reboot"), Err(Fail::Other(_))));
        assert!(answer(200, ok, "GetOther").is_err());
        let e = envelope(DEVICE_CONFIG, "Reboot", &[("NewEnable", "1&2".into())]);
        assert!(e.contains("<u:Reboot xmlns:u=\"urn:dslforum-org:service:DeviceConfig:1\"><NewEnable>1&amp;2</NewEnable></u:Reboot>"));
    }

    #[test]
    fn host_lists_are_read() {
        let doc = include_str!("../tests/fixtures/hostlist.xml");
        let h = hosts(doc).unwrap();
        assert_eq!(h.len(), 3);
        assert_eq!(h[0].mac, "aabbcc001122");
        assert_eq!(h[0].name, "printer");
        assert!(h[0].active);
        assert_eq!(h[2].name, "server");
        assert_eq!(mac12("AA:BB:CC:33:44:55").as_deref(), Some("aabbcc334455"));
        assert_eq!(mac12("AA:BB:CC:33:44"), None);
        assert_eq!(mac12("AA BB CC 33 44 55"), None);
        assert_eq!(mac_colons("aabbcc334455"), "aa:bb:cc:33:44:55");
    }
}
