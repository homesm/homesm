//! Plain `http://` addresses, as UPnP devices give them: a host, a port and
//! a path, and relative addresses resolved against a description's address.

use std::fmt;

/// The longest address kept.
pub const MAX_URL: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    pub host: String,
    pub port: u16,
    /// The path with its query, starting with `/`.
    pub path: String,
}

impl Url {
    /// Reads `http://host[:port][/path]`. Other schemes, IPv6 literals,
    /// user names and addresses longer than [`MAX_URL`] are refused.
    pub fn parse(s: &str) -> Option<Url> {
        let s = s.trim();
        if s.len() > MAX_URL {
            return None;
        }
        let rest = s.strip_prefix("http://").or_else(|| s.strip_prefix("HTTP://"))?;
        let (authority, path) = match rest.find(['/', '?']) {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        if authority.is_empty() || authority.contains(['@', '[', ' ']) {
            return None;
        }
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) => (h, p.parse().ok()?),
            None => (authority, 80),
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
            host: host.to_ascii_lowercase(),
            port,
            path: path.split('#').next().unwrap_or("/").to_owned(),
        })
    }

    /// `href` resolved against this address: absolute, from the root
    /// (`/x`), or beside this address's path (`x`).
    pub fn join(&self, href: &str) -> Option<Url> {
        let href = href.trim();
        if href.starts_with("http://") || href.starts_with("HTTP://") {
            return Url::parse(href);
        }
        if href.contains("://") || href.starts_with("//") {
            return None;
        }
        let path = if href.starts_with('/') {
            href.to_owned()
        } else {
            let dir = match self.path.split('?').next().unwrap_or("/").rfind('/') {
                Some(i) => &self.path[..=i],
                None => "/",
            };
            format!("{dir}{href}")
        };
        if path.len() > MAX_URL {
            return None;
        }
        Some(Url {
            host: self.host.clone(),
            port: self.port,
            path,
        })
    }

    /// `host:port`, as a connection is opened.
    pub fn authority(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    /// The `Host` header: the port only when it is not 80.
    pub fn host_header(&self) -> String {
        if self.port == 80 {
            self.host.clone()
        } else {
            self.authority()
        }
    }

    /// The same host and port with another path.
    pub fn with_path(&self, path: &str) -> Url {
        Url {
            host: self.host.clone(),
            port: self.port,
            path: path.to_owned(),
        }
    }
}

impl fmt::Display for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "http://{}{}", self.host_header(), self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_read() {
        let u = Url::parse("http://192.168.1.20:1400/xml/device_description.xml").unwrap();
        assert_eq!((u.host.as_str(), u.port), ("192.168.1.20", 1400));
        assert_eq!(u.path, "/xml/device_description.xml");
        assert_eq!(
            u.to_string(),
            "http://192.168.1.20:1400/xml/device_description.xml"
        );
        let u = Url::parse("http://Router.local").unwrap();
        assert_eq!(
            (u.host.as_str(), u.port, u.path.as_str()),
            ("router.local", 80, "/")
        );
        assert_eq!(u.to_string(), "http://router.local/");
        assert_eq!(Url::parse("http://h:81?x=1").unwrap().path, "/?x=1");
        for bad in [
            "https://x/",
            "ftp://x",
            "http://",
            "http://u@h/",
            "http://[::1]/",
            "http://h:0/",
            "http://h:99999/",
            "x",
        ] {
            assert!(Url::parse(bad).is_none(), "{bad}");
        }
        assert!(Url::parse(&format!("http://h/{}", "a".repeat(MAX_URL))).is_none());
    }

    #[test]
    fn relative_addresses_are_resolved() {
        let base = Url::parse("http://10.0.0.1:49000/igd/desc.xml?v=2").unwrap();
        assert_eq!(
            base.join("/ctl/wan").unwrap().to_string(),
            "http://10.0.0.1:49000/ctl/wan"
        );
        assert_eq!(base.join("wan.xml").unwrap().path, "/igd/wan.xml");
        assert_eq!(base.join("http://10.0.0.2/x").unwrap().authority(), "10.0.0.2:80");
        assert!(base.join("https://elsewhere/x").is_none());
        assert!(base.join("//elsewhere/x").is_none());
    }
}
