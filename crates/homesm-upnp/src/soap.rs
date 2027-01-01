//! UPnP actions over SOAP (UDA 2.0, section 3): the request envelope, the
//! answer's out arguments, and the device's own error code when it refuses.

use std::fmt;

use crate::http;
use crate::url::Url;
use homesm_modkit::xml::{self, Item};

/// The largest answer read (a Sonos household's group layout is the
/// largest answer asked for).
pub const MAX_ANSWER: usize = 256 * 1024;
/// Out arguments read from one answer.
const MAX_ARGS: usize = 32;
/// The longest out argument kept.
const MAX_ARG: usize = 128 * 1024;

#[derive(Debug)]
pub enum SoapError {
    /// The device could not be reached, or did not answer in time.
    Net(std::io::Error),
    /// The device refused the action with a UPnP error.
    Refused { code: u32, text: String },
    /// Any other answer that is not the action's response.
    Bad(String),
}

impl SoapError {
    pub fn is_net(&self) -> bool {
        matches!(self, SoapError::Net(_))
    }
}

impl fmt::Display for SoapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SoapError::Net(e) => write!(f, "{e}"),
            SoapError::Refused { code, text } if text.is_empty() => write!(f, "UPnP error {code}"),
            SoapError::Refused { code, text } => write!(f, "UPnP error {code} ({text})"),
            SoapError::Bad(s) => write!(f, "{s}"),
        }
    }
}

/// The request body for `action` of `service` with its in arguments.
pub fn envelope(service: &str, action: &str, args: &[(&str, &str)]) -> String {
    let mut s = String::with_capacity(320);
    s.push_str(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
         s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body>",
    );
    s.push_str(&format!("<u:{action} xmlns:u=\"{}\">", xml::escape(service)));
    for (k, v) in args {
        s.push_str(&format!("<{k}>{}</{k}>", xml::escape(v)));
    }
    s.push_str(&format!("</u:{action}></s:Body></s:Envelope>"));
    s
}

/// Calls `action` and returns its out arguments by name.
pub async fn call(
    control: &Url,
    service: &str,
    action: &str,
    args: &[(&str, &str)],
) -> Result<Vec<(String, String)>, SoapError> {
    let body = envelope(service, action, args);
    let soapaction = format!("\"{service}#{action}\"");
    let a = http::exchange(control, "POST", Some(body), MAX_ANSWER, move |_| {
        vec![
            ("content-type", "text/xml; charset=\"utf-8\"".into()),
            ("soapaction", soapaction),
        ]
    })
    .await
    .map_err(SoapError::Net)?;
    let text = a.text();
    if (200..300).contains(&a.status) {
        return response(&text, action).map_err(SoapError::Bad);
    }
    match fault(&text) {
        Some((code, text)) => Err(SoapError::Refused { code, text }),
        None => Err(SoapError::Bad(format!("{action}: HTTP {}", a.status))),
    }
}

/// The out arguments of `<u:{action}Response>`.
pub fn response(body: &str, action: &str) -> Result<Vec<(String, String)>, String> {
    let want = format!("{action}Response");
    let mut found = false;
    let mut out: Vec<(String, String)> = Vec::new();
    let mut at = None;
    xml::walk(body, |path, item| {
        match item {
            Item::Open(_) if path.last().is_some_and(|n| *n == want) => {
                found = true;
                at = Some(path.len());
            }
            Item::Open(_) if at.is_some_and(|d| path.len() == d + 1) && out.len() < MAX_ARGS => {
                out.push((path[path.len() - 1].clone(), String::new()));
            }
            Item::Text(t) if at.is_some_and(|d| path.len() == d + 1) => {
                if let Some(last) = out.last_mut()
                    && last.0 == path[path.len() - 1]
                {
                    last.1 = xml::cut(t, MAX_ARG);
                }
            }
            Item::Close if at.is_some_and(|d| path.len() == d) => return false,
            _ => {}
        }
        true
    })?;
    if !found {
        return Err(format!("the answer has no {want}"));
    }
    Ok(out)
}

/// The UPnP error in a SOAP fault: its code and description.
pub fn fault(body: &str) -> Option<(u32, String)> {
    let mut code = None;
    let mut text = String::new();
    let _ = xml::walk(body, |path, item| {
        if let Item::Text(t) = item {
            match path.last().map(String::as_str) {
                Some("errorCode") => code = t.trim().parse().ok(),
                Some("errorDescription") => text = xml::cut(t, 200),
                _ => {}
            }
        }
        true
    });
    code.map(|c| (c, text))
}

/// The value of out argument `name`.
pub fn arg<'a>(args: &'a [(String, String)], name: &str) -> Option<&'a str> {
    args.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_envelope_escapes_its_arguments() {
        let e = envelope(
            "urn:schemas-upnp-org:service:AVTransport:1",
            "SetAVTransportURI",
            &[("InstanceID", "0"), ("CurrentURI", "http://x/?a=1&b=<2>")],
        );
        assert!(e.contains("<u:SetAVTransportURI xmlns:u=\"urn:schemas-upnp-org:service:AVTransport:1\">"));
        assert!(e.contains("<CurrentURI>http://x/?a=1&amp;b=&lt;2&gt;</CurrentURI>"));
        assert!(e.ends_with("</u:SetAVTransportURI></s:Body></s:Envelope>"));
    }

    #[test]
    fn answers_and_faults_are_read() {
        let ok = r#"<?xml version="1.0"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body>
            <u:GetVolumeResponse xmlns:u="urn:schemas-upnp-org:service:RenderingControl:1"><CurrentVolume>17</CurrentVolume>
            <Empty></Empty></u:GetVolumeResponse></s:Body></s:Envelope>"#;
        let args = response(ok, "GetVolume").unwrap();
        assert_eq!(arg(&args, "CurrentVolume"), Some("17"));
        assert_eq!(arg(&args, "Empty"), Some(""));
        assert!(response(ok, "GetMute").is_err());
        let refused = r#"<s:Envelope xmlns:s="x"><s:Body><s:Fault><faultcode>s:Client</faultcode><faultstring>UPnPError</faultstring>
            <detail><UPnPError xmlns="urn:schemas-upnp-org:control-1-0"><errorCode>701</errorCode>
            <errorDescription>Transition not available</errorDescription></UPnPError></detail></s:Fault></s:Body></s:Envelope>"#;
        assert_eq!(fault(refused), Some((701, "Transition not available".into())));
        assert_eq!(fault("<html>no</html>"), None);
    }
}
