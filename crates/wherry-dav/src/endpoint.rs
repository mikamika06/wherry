use wherry_core::path;
use wherry_core::{Error, Protocol, Result, Site};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub tls: bool,
    pub host: String,
    pub port: u16,
    pub base_path: String,
}

impl Endpoint {
    pub fn from_site(site: &Site) -> Result<Endpoint> {
        let raw = site.host.trim();
        let mut tls = site.protocol == Protocol::WebDavs;
        let rest = match raw.find("://") {
            Some(i) => {
                match raw[..i].to_ascii_lowercase().as_str() {
                    "https" | "davs" | "webdavs" => tls = true,
                    "http" | "dav" | "webdav" => tls = false,
                    other => return Err(Error::Other(format!("unsupported URL scheme {other} for WebDAV"))),
                }
                &raw[i + 3..]
            }
            None => raw,
        };
        let (authority, url_path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, ""),
        };
        let authority = match authority.rfind('@') {
            Some(i) => &authority[i + 1..],
            None => authority,
        };
        let (host, url_port) = split_host_port(authority)?;
        if host.is_empty() {
            return Err(Error::Other("missing host".into()));
        }
        let port = if site.port != 0 {
            site.port
        } else if let Some(p) = url_port {
            p
        } else if tls {
            443
        } else {
            80
        };
        let url_path = url_path.split(['?', '#']).next().unwrap_or("");
        let base_path =
            segments_of_encoded(url_path).map(|s| format!("/{}", s.join("/"))).unwrap_or_else(|| "/".into());
        Ok(Endpoint { tls, host, port, base_path })
    }

    pub fn origin(&self) -> String {
        let scheme = if self.tls { "https" } else { "http" };
        let host = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        let default = if self.tls { 443 } else { 80 };
        if self.port == default { format!("{scheme}://{host}") } else { format!("{scheme}://{host}:{}", self.port) }
    }

    pub fn url(&self, path: &str, dir: bool) -> String {
        format!("{}{}", self.origin(), encode_path(path, dir))
    }
}

fn split_host_port(s: &str) -> Result<(String, Option<u16>)> {
    if let Some(rest) = s.strip_prefix('[') {
        let end = rest.find(']').ok_or_else(|| Error::Other("bad IPv6 address".into()))?;
        let host = rest[..end].to_string();
        let port = match rest[end + 1..].strip_prefix(':') {
            Some(p) if !p.is_empty() => Some(p.parse().map_err(|_| Error::Other(format!("bad port {p}")))?),
            _ => None,
        };
        return Ok((host, port));
    }
    match s.rfind(':') {
        Some(i) if !s[..i].contains(':') => {
            let p = &s[i + 1..];
            let port =
                if p.is_empty() { None } else { Some(p.parse().map_err(|_| Error::Other(format!("bad port {p}")))?) };
            Ok((s[..i].to_string(), port))
        }
        _ => Ok((s.to_string(), None)),
    }
}

fn is_unreserved(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~')
}

pub fn encode_segment(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for &b in seg.as_bytes() {
        if is_unreserved(b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn encode_path(p: &str, dir: bool) -> String {
    let parts = path::components(p);
    if parts.is_empty() {
        return "/".into();
    }
    let mut out = String::new();
    for part in &parts {
        out.push('/');
        out.push_str(&encode_segment(part));
    }
    if dir {
        out.push('/');
    }
    out
}

pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn segments_of_encoded(raw_path: &str) -> Option<Vec<String>> {
    let mut segs: Vec<String> = Vec::new();
    for raw in raw_path.split('/') {
        match raw {
            "" | "." => {}
            ".." => {
                segs.pop();
            }
            r => segs.push(percent_decode(r)),
        }
    }
    if segs.iter().any(|s| s.contains('/') || s.contains('\0')) {
        return None;
    }
    Some(segs)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HrefPath {
    pub segments: Vec<String>,
    pub trailing_slash: bool,
}

impl HrefPath {
    pub fn path(&self) -> String {
        format!("/{}", self.segments.join("/"))
    }

    pub fn name(&self) -> Option<&str> {
        self.segments.last().map(String::as_str)
    }
}

pub fn href_path(href: &str, request_path: &str) -> Option<HrefPath> {
    let href = href.trim();
    let raw = if let Some(i) = href.find("://") {
        let after = &href[i + 3..];
        match after.find('/') {
            Some(j) => after[j..].to_string(),
            None => "/".to_string(),
        }
    } else if href.starts_with('/') {
        href.to_string()
    } else {
        let base = match request_path.rfind('/') {
            Some(i) => &request_path[..=i],
            None => "/",
        };
        format!("{base}{href}")
    };
    let trailing_slash = raw.ends_with('/');
    let mut segments: Vec<String> = Vec::new();
    for seg in raw.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            s => segments.push(percent_decode(s)),
        }
    }
    Some(HrefPath { segments, trailing_slash })
}

pub fn safe_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains('/') && !name.contains('\0')
}

pub fn request_target(url: &reqwest::Url) -> String {
    match url.query() {
        Some(q) => format!("{}?{}", url.path(), q),
        None => url.path().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(protocol: Protocol, host: &str, port: u16) -> Site {
        Site { protocol, host: host.into(), port, ..Site::default() }
    }

    #[test]
    fn endpoints() {
        let e = Endpoint::from_site(&site(Protocol::WebDav, "example.com", 0)).unwrap();
        assert_eq!((e.tls, e.host.as_str(), e.port, e.base_path.as_str()), (false, "example.com", 80, "/"));
        assert_eq!(e.url("/a b/c", true), "http://example.com/a%20b/c/");
        let e = Endpoint::from_site(&site(Protocol::WebDav, "https://cloud.example.com/remote.php/dav/files/bob/", 0))
            .unwrap();
        assert!(e.tls);
        assert_eq!(e.port, 443);
        assert_eq!(e.base_path, "/remote.php/dav/files/bob");
        let e = Endpoint::from_site(&site(Protocol::WebDavs, "cloud.example.com:8443/dav/My%20Files", 0)).unwrap();
        assert_eq!(e.port, 8443);
        assert_eq!(e.base_path, "/dav/My Files");
        assert_eq!(e.origin(), "https://cloud.example.com:8443");
        let e = Endpoint::from_site(&site(Protocol::WebDavs, "http://[::1]:9000/x", 7000)).unwrap();
        assert!(!e.tls);
        assert_eq!(e.port, 7000);
        assert_eq!(e.origin(), "http://[::1]:7000");
        assert!(Endpoint::from_site(&site(Protocol::WebDav, "ftp://x", 0)).is_err());
    }

    #[test]
    fn encoding() {
        assert_eq!(encode_path("/", true), "/");
        assert_eq!(encode_path("/a/b", false), "/a/b");
        assert_eq!(encode_path("/x/100% #1 + & = é", false), "/x/100%25%20%231%20%2B%20%26%20%3D%20%C3%A9");
        assert_eq!(percent_decode("100%25%20%231%20%2B%20%26%20%3D%20%C3%A9"), "100% #1 + & = é");
        assert_eq!(percent_decode("bad%zz%4"), "bad%zz%4");
        assert_eq!(percent_decode("%"), "%");
        assert_eq!(percent_decode("a%2"), "a%2");
    }

    #[test]
    fn hrefs() {
        let h = href_path("http://host:80/dav/a%20b/", "/dav/").unwrap();
        assert_eq!(h.path(), "/dav/a b");
        assert!(h.trailing_slash);
        let h = href_path("/dav/f%C3%A9.txt", "/dav/").unwrap();
        assert_eq!(h.name(), Some("fé.txt"));
        let h = href_path("child.txt", "/dav/dir/").unwrap();
        assert_eq!(h.path(), "/dav/dir/child.txt");
        let h = href_path("./sub/", "/dav/dir/").unwrap();
        assert_eq!(h.path(), "/dav/dir/sub");
        let h = href_path("https://h", "/").unwrap();
        assert_eq!(h.path(), "/");
        let h = href_path("/a/%2E%2E", "/").unwrap();
        assert_eq!(h.name(), Some(".."));
        assert!(!safe_name(".."));
        assert!(!safe_name("a/b"));
        assert!(safe_name("a b"));
    }
}
