//! `http://` and `https://` addresses as cameras give them (their services,
//! their streams), and the address a person enters: a host, a port and a
//! path.

use std::fmt;

/// The longest address kept.
pub const MAX_URL: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    pub https: bool,
    pub host: String,
    pub port: u16,
    /// The path with its query, starting with `/`.
    pub path: String,
}

impl Url {
    /// Reads `http[s]://host[:port][/path]`. Other schemes, IPv6 literals,
    /// user names and addresses longer than [`MAX_URL`] are refused.
    pub fn parse(s: &str) -> Option<Url> {
        let s = s.trim();
        if s.len() > MAX_URL {
            return None;
        }
        let lower = s.get(..8).unwrap_or(s).to_ascii_lowercase();
        let (https, rest) = if lower.starts_with("https://") {
            (true, &s[8..])
        } else if lower.starts_with("http://") {
            (false, &s[7..])
        } else {
            return None;
        };
        let (authority, path) = match rest.find(['/', '?']) {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        if authority.is_empty() || authority.contains(['@', '[', ' ']) {
            return None;
        }
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) => (h, p.parse().ok()?),
            None => (authority, if https { 443 } else { 80 }),
        };
        if host.is_empty() || host.len() > 253 || port == 0 {
            return None;
        }
        let path = if path.starts_with('?') {
            format!("/{path}")
        } else {
            path.to_owned()
        };
        Some(Url {
            https,
            host: host.to_ascii_lowercase(),
            port,
            path: path.split('#').next().unwrap_or("/").to_owned(),
        })
    }

    pub fn http(host: &str, port: u16, path: &str) -> Url {
        Url {
            https: false,
            host: host.to_owned(),
            port,
            path: path.to_owned(),
        }
    }

    /// `host:port`, as a connection is opened.
    pub fn authority(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    /// The `Host` header: the port only when it is not the scheme's own.
    pub fn host_header(&self) -> String {
        if self.port == if self.https { 443 } else { 80 } {
            self.host.clone()
        } else {
            self.authority()
        }
    }

    /// The same address on another host: a camera that names its services
    /// with an address of another network, or none, is reached where it was
    /// added.
    pub fn on_host(&self, host: &str) -> Url {
        Url {
            host: host.to_owned(),
            ..self.clone()
        }
    }
}

impl fmt::Display for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let scheme = if self.https { "https" } else { "http" };
        write!(f, "{scheme}://{}{}", self.host_header(), self.path)
    }
}

/// A host a person entered, with an optional `:port`: a name or an IPv4
/// address, at most 253 characters.
pub fn host_and_port(s: &str) -> Option<(String, Option<u16>)> {
    let s = s.trim().trim_end_matches('/');
    let s = s
        .strip_prefix("http://")
        .or_else(|| s.strip_prefix("https://"))
        .unwrap_or(s);
    if s.is_empty() || s.len() > 253 + 6 || s.contains(['/', '@', '[', ' ', '?', '#']) {
        return None;
    }
    let (host, port) = match s.rsplit_once(':') {
        Some((h, p)) => (h, Some(p.parse::<u16>().ok().filter(|p| *p != 0)?)),
        None => (s, None),
    };
    let ok = !host.is_empty()
        && host.len() <= 253
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
    ok.then(|| (host.to_ascii_lowercase(), port))
}

/// An RTSP address without the user name and password a camera may have
/// put in it, at most [`MAX_URL`] characters; `None` for anything that is
/// not `rtsp://` or `rtsps://`.
pub fn rtsp_without_login(s: &str) -> Option<String> {
    let s = s.trim();
    let lower = s.get(..8).unwrap_or(s).to_ascii_lowercase();
    let scheme_len = if lower.starts_with("rtsps://") {
        8
    } else if lower.starts_with("rtsp://") {
        7
    } else {
        return None;
    };
    let rest = &s[scheme_len..];
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let authority = authority.rsplit_once('@').map_or(authority, |(_, a)| a);
    if authority.is_empty() || s.chars().any(char::is_whitespace) {
        return None;
    }
    let out = format!("{}{authority}{}", &s[..scheme_len], &rest[end..]);
    (out.len() <= MAX_URL).then_some(out)
}

/// The same RTSP address on another host, keeping its port and path.
pub fn rtsp_on_host(s: &str, host: &str) -> String {
    let Some(i) = s.find("://") else {
        return s.to_owned();
    };
    let rest = &s[i + 3..];
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let port = authority.rsplit_once(':').map(|(_, p)| p);
    match port {
        Some(p) => format!("{}{host}:{p}{}", &s[..i + 3], &rest[end..]),
        None => format!("{}{host}{}", &s[..i + 3], &rest[end..]),
    }
}

/// Percent-decoding, as scopes and query strings carry text.
pub fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(h) = s.get(i + 1..i + 3)
            && let Ok(v) = u8::from_str_radix(h, 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_read() {
        let u = Url::parse("http://192.168.1.30/onvif/device_service").unwrap();
        assert_eq!((u.https, u.host.as_str(), u.port), (false, "192.168.1.30", 80));
        assert_eq!(u.to_string(), "http://192.168.1.30/onvif/device_service");
        let u = Url::parse("HTTPS://Cam.local:8443?x=1").unwrap();
        assert_eq!(
            (u.https, u.host.as_str(), u.port, u.path.as_str()),
            (true, "cam.local", 8443, "/?x=1")
        );
        assert_eq!(Url::parse("https://h/").unwrap().port, 443);
        for bad in [
            "ftp://x",
            "http://",
            "http://u@h/",
            "http://[::1]/",
            "http://h:0/",
            "rtsp://h/",
        ] {
            assert!(Url::parse(bad).is_none(), "{bad}");
        }
        let moved = Url::parse("http://10.0.0.9:8000/onvif/event_service")
            .unwrap()
            .on_host("192.168.1.20");
        assert_eq!(moved.to_string(), "http://192.168.1.20:8000/onvif/event_service");
    }

    #[test]
    fn entered_hosts() {
        assert_eq!(host_and_port("192.168.1.20"), Some(("192.168.1.20".into(), None)));
        assert_eq!(
            host_and_port("http://Cam.local:8000/"),
            Some(("cam.local".into(), Some(8000)))
        );
        for bad in ["", "a b", "x:0", "x:99999", "u@h", "h/p", "[::1]"] {
            assert!(host_and_port(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn stream_addresses_lose_their_login() {
        assert_eq!(
            rtsp_without_login("rtsp://admin:secret@192.168.1.20:554/h264Preview_01_main").as_deref(),
            Some("rtsp://192.168.1.20:554/h264Preview_01_main")
        );
        assert_eq!(
            rtsp_without_login("rtsp://192.168.1.30/Streaming/Channels/101?transportmode=unicast").as_deref(),
            Some("rtsp://192.168.1.30/Streaming/Channels/101?transportmode=unicast")
        );
        assert!(rtsp_without_login("http://x/").is_none());
        assert_eq!(
            rtsp_on_host("rtsp://10.0.0.9:554/live", "192.168.1.20"),
            "rtsp://192.168.1.20:554/live"
        );
        assert_eq!(
            rtsp_on_host("rtsp://10.0.0.9/live?a=1", "cam"),
            "rtsp://cam/live?a=1"
        );
    }

    #[test]
    fn percent_decoding() {
        assert_eq!(decode("Front%20door"), "Front door");
        assert_eq!(decode("100%"), "100%");
        assert_eq!(decode("%C5%BE"), "ž");
    }
}
