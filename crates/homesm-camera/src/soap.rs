//! ONVIF's SOAP 1.2 calls: the envelope with a WS-UsernameToken in its
//! header (and WS-Addressing for an event subscription), sent with HTTP
//! digest authentication where the camera asks for that instead, and the
//! camera's fault when it refuses.

use std::fmt;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use base64::Engine;
use bytes::Bytes;

use crate::digest;
use crate::http::{self, Call, DigestLogin};
use crate::url::Url;
use homesm_modkit::xml::{self, Item};

/// The largest answer read: the list of a camera's events is the largest
/// answer asked for.
pub const MAX_ANSWER: usize = 256 * 1024;

const ENV: &str = "http://www.w3.org/2003/05/soap-envelope";
const WSSE: &str = "http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-secext-1.0.xsd";
const WSU: &str = "http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-utility-1.0.xsd";
const DIGEST: &str =
    "http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-username-token-profile-1.0#PasswordDigest";
const BASE64: &str =
    "http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-soap-message-security-1.0#Base64Binary";
const WSA: &str = "http://www.w3.org/2005/08/addressing";

/// A camera's account and its clock: a UsernameToken carries the time as the
/// camera counts it, and cameras refuse one that is minutes away from their
/// own clock.
#[derive(Debug)]
pub struct Account {
    pub login: DigestLogin,
    /// The camera's clock less this machine's, in milliseconds.
    offset_ms: AtomicI64,
}

impl Account {
    pub fn new(user: &str, password: &str) -> Account {
        Account {
            login: DigestLogin::new(user, password),
            offset_ms: AtomicI64::new(0),
        }
    }
    pub fn set_offset(&self, ms: i64) {
        self.offset_ms.store(ms, Ordering::Relaxed);
    }
    pub fn now_ms(&self) -> i64 {
        homesm_base::time::now_ms() + self.offset_ms.load(Ordering::Relaxed)
    }
}

#[derive(Debug)]
pub enum SoapError {
    /// The camera could not be reached, or did not answer in time.
    Net(std::io::Error),
    /// The camera refused the account.
    Refused,
    /// The camera answered with a fault.
    Fault(String),
    /// Any other answer that is not the call's response.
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
            SoapError::Refused => write!(f, "the camera refused the user name or password"),
            SoapError::Fault(s) => write!(f, "the camera refused: {s}"),
            SoapError::Bad(s) => write!(f, "{s}"),
        }
    }
}

/// The security header for `account`: a fresh nonce and the camera's time.
fn security(user: &str, password: &str, now_ms: i64) -> String {
    let nonce = digest::random16();
    let created = homesm_base::time::format_rfc3339(now_ms);
    let pass = digest::password_digest(&nonce, &created, password);
    let nonce = base64::engine::general_purpose::STANDARD.encode(nonce);
    format!(
        "<wsse:Security s:mustUnderstand=\"1\" xmlns:wsse=\"{WSSE}\" xmlns:wsu=\"{WSU}\"><wsse:UsernameToken>\
         <wsse:Username>{}</wsse:Username><wsse:Password Type=\"{DIGEST}\">{pass}</wsse:Password>\
         <wsse:Nonce EncodingType=\"{BASE64}\">{nonce}</wsse:Nonce><wsu:Created>{created}</wsu:Created>\
         </wsse:UsernameToken></wsse:Security>",
        xml::escape(user)
    )
}

/// The whole request. `body` is the body's element, with its namespaces.
pub fn envelope(account: Option<&Account>, addressing: Option<(&str, &str)>, body: &str) -> String {
    let mut s = String::with_capacity(1024 + body.len());
    s.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>");
    s.push_str(&format!("<s:Envelope xmlns:s=\"{ENV}\"><s:Header>"));
    if let Some((action, to)) = addressing {
        s.push_str(&format!(
            "<a:Action xmlns:a=\"{WSA}\" s:mustUnderstand=\"1\">{}</a:Action><a:To xmlns:a=\"{WSA}\" \
             s:mustUnderstand=\"1\">{}</a:To>",
            xml::escape(action),
            xml::escape(to)
        ));
    }
    if let Some(a) = account {
        s.push_str(&security(&a.login.user, &a.login.password, a.now_ms()));
    }
    s.push_str("</s:Header><s:Body>");
    s.push_str(body);
    s.push_str("</s:Body></s:Envelope>");
    s
}

/// Calls `action` at `url` and returns the answer's text. A camera that
/// wants HTTP digest authentication besides (or instead of) the
/// UsernameToken gets it.
pub async fn call(
    url: &Url,
    account: Option<&Account>,
    action: &str,
    addressing: bool,
    body: &str,
    total: Duration,
) -> Result<String, SoapError> {
    let to = url.to_string();
    let text = envelope(account, addressing.then_some((action, to.as_str())), body);
    let call = Call {
        method: "POST",
        url,
        expect: None,
        headers: vec![(
            "content-type",
            format!("application/soap+xml; charset=utf-8; action=\"{action}\""),
        )],
        body: Bytes::from(text),
        limit: MAX_ANSWER,
        total,
    };
    let a = match account {
        Some(acc) => http::with_login(&call, &acc.login).await,
        None => http::exchange(&call, None).await,
    }
    .map_err(SoapError::Net)?;
    let text = a.text();
    if (200..300).contains(&a.status) {
        return Ok(text);
    }
    if a.status == 401 {
        return Err(SoapError::Refused);
    }
    match fault(&text) {
        Some(f) if f.contains("NotAuthorized") || f.contains("FailedAuthentication") => {
            Err(SoapError::Refused)
        }
        Some(f) => Err(SoapError::Fault(f)),
        None => Err(SoapError::Bad(format!("HTTP {}", a.status))),
    }
}

/// A fault's codes and reason, as one line: `Sender ter:NotAuthorized: …`.
pub fn fault(body: &str) -> Option<String> {
    let mut codes: Vec<String> = Vec::new();
    let mut reason = String::new();
    let mut found = false;
    let _ = xml::walk(body, |path, item| {
        if path.iter().any(|p| p == "Fault") {
            found = true;
        }
        if let Item::Text(t) = item {
            let parent = path
                .len()
                .checked_sub(2)
                .and_then(|i| path.get(i))
                .map(String::as_str);
            match (parent, path.last().map(String::as_str)) {
                (_, Some("Value")) if codes.len() < 4 => codes.push(xml::cut(t, 80)),
                (Some("Reason"), Some("Text")) | (_, Some("faultstring")) => reason = xml::cut(t, 200),
                _ => {}
            }
        }
        true
    });
    if !found {
        return None;
    }
    let mut s = codes.join(" ");
    if !reason.is_empty() {
        if !s.is_empty() {
            s.push_str(": ");
        }
        s.push_str(&reason);
    }
    Some(if s.is_empty() { "a fault".into() } else { s })
}

/// The text of the first element named `name` inside an element named
/// `inside` (both local names), anywhere in the answer.
pub fn text_in(body: &str, inside: &str, name: &str) -> Option<String> {
    let mut out = None;
    let _ = xml::walk(body, |path, item| {
        if let Item::Text(t) = item
            && path.last().is_some_and(|n| n == name)
            && path.iter().any(|p| p == inside)
        {
            out = Some(xml::cut(t, 1024));
            return false;
        }
        true
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_envelope_carries_the_token_and_addressing() {
        let acc = Account::new("ad<min", "pw");
        acc.set_offset(-3_600_000);
        let e = envelope(
            Some(&acc),
            Some((
                "http://www.onvif.org/ver10/events/wsdl/PullPointSubscription/PullMessagesRequest",
                "http://c/x?a=1&b=2",
            )),
            "<PullMessages xmlns=\"http://www.onvif.org/ver10/events/wsdl\"/>",
        );
        assert!(e.contains("<wsse:Username>ad&lt;min</wsse:Username>"));
        assert!(e.contains("#PasswordDigest\">"));
        assert!(e.contains("<a:To xmlns:a=\"http://www.w3.org/2005/08/addressing\" s:mustUnderstand=\"1\">http://c/x?a=1&amp;b=2</a:To>"));
        assert!(!e.contains(">pw<"), "the password itself never travels");
        let created = e
            .split("<wsu:Created>")
            .nth(1)
            .unwrap()
            .split('<')
            .next()
            .unwrap();
        let at = homesm_base::time::parse_rfc3339(created).unwrap();
        assert!((homesm_base::time::now_ms() - 3_600_000 - at).abs() < 5_000);
        assert!(!envelope(None, None, "<x/>").contains("Security"));
    }

    #[test]
    fn faults_are_read() {
        let f = r#"<?xml version="1.0"?><env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope" xmlns:ter="http://www.onvif.org/ver10/error"><env:Body><env:Fault><env:Code><env:Value>env:Sender</env:Value><env:Subcode><env:Value>ter:NotAuthorized</env:Value></env:Subcode></env:Code><env:Reason><env:Text xml:lang="en">Sender not Authorized</env:Text></env:Reason></env:Fault></env:Body></env:Envelope>"#;
        assert_eq!(
            fault(f).unwrap(),
            "env:Sender ter:NotAuthorized: Sender not Authorized"
        );
        assert!(fault("<a><b>x</b></a>").is_none());
        assert_eq!(
            text_in(f, "Reason", "Text").as_deref(),
            Some("Sender not Authorized")
        );
    }
}
