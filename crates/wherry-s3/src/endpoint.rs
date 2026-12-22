use std::net::IpAddr;

use wherry_core::{Error, Result, S3UrlStyle, Site};

use crate::sigv4::{canonical_query, uri_encode};

pub const DEFAULT_REGION: &str = "us-east-1";

const VIRTUAL_HOST_SUFFIXES: &[&str] =
    &["digitaloceanspaces.com", "aliyuncs.com", "myqcloud.com", "storage.googleapis.com"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Provider {
    Aws { prefix: String, suffix: String },
    VirtualHost,
    Generic,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub https: bool,
    pub host: String,
    pub port: Option<u16>,
    pub provider: Provider,
    pub host_region: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub url: String,
    pub host: String,
    pub canonical_uri: String,
    pub canonical_query: String,
    pub virtual_host: bool,
}

fn split_host_port(authority: &str) -> Result<(String, Option<u16>)> {
    let bad_port = |p: &str| Error::Other(format!("bad port {p} in S3 endpoint"));
    if let Some(rest) = authority.strip_prefix('[') {
        let end = rest.find(']').ok_or_else(|| Error::Other(format!("bad IPv6 address in {authority}")))?;
        let host = rest[..end].to_string();
        let port = match rest[end + 1..].strip_prefix(':') {
            Some(p) if !p.is_empty() => Some(p.parse().map_err(|_| bad_port(p))?),
            _ => None,
        };
        return Ok((host, port));
    }
    match authority.rfind(':') {
        Some(i) if !authority[..i].contains(':') => {
            let p = &authority[i + 1..];
            let port = if p.is_empty() { None } else { Some(p.parse().map_err(|_| bad_port(p))?) };
            Ok((authority[..i].to_string(), port))
        }
        _ => Ok((authority.to_string(), None)),
    }
}

fn strip_scheme(raw: &str) -> Option<(bool, &str)> {
    let lower = raw.get(..8).map(str::to_ascii_lowercase).unwrap_or_default();
    if lower.starts_with("https://") {
        return Some((true, &raw[8..]));
    }
    if lower.starts_with("http://") {
        return Some((false, &raw[7..]));
    }
    None
}

fn is_region_label(s: &str) -> bool {
    !s.is_empty() && !s.contains('.') && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub fn classify(host: &str) -> (Provider, Option<String>) {
    for suffix in ["amazonaws.com.cn", "amazonaws.com"] {
        let Some(head) = host.strip_suffix(suffix).and_then(|h| h.strip_suffix('.')) else { continue };
        let aws = |prefix: &str, region: Option<&str>| {
            (Provider::Aws { prefix: prefix.to_string(), suffix: suffix.to_string() }, region.map(str::to_string))
        };
        if head == "s3" {
            return aws("s3", None);
        }
        if head == "s3-external-1" {
            return aws("s3", Some(DEFAULT_REGION));
        }
        for prefix in ["s3.dualstack", "s3-fips.dualstack", "s3-fips", "s3"] {
            if let Some(region) = head.strip_prefix(prefix).and_then(|r| r.strip_prefix('.'))
                && is_region_label(region)
            {
                return aws(prefix, Some(region));
            }
        }
        if let Some(region) = head.strip_prefix("s3-")
            && is_region_label(region)
            && !region.starts_with("accelerate")
        {
            return aws("s3", Some(region));
        }
        return (Provider::VirtualHost, None);
    }
    if host.ends_with(".r2.cloudflarestorage.com") {
        return (Provider::Generic, Some("auto".to_string()));
    }
    for suffix in ["wasabisys.com", "backblazeb2.com", "scw.cloud"] {
        if let Some(head) = host.strip_suffix(suffix).and_then(|h| h.strip_suffix('.')) {
            if let Some(region) = head.strip_prefix("s3.")
                && is_region_label(region)
            {
                return (Provider::Generic, Some(region.to_string()));
            }
            return (Provider::Generic, None);
        }
    }
    for suffix in VIRTUAL_HOST_SUFFIXES {
        if host == *suffix || host.ends_with(&format!(".{suffix}")) {
            let region = host.strip_suffix(suffix).and_then(|h| h.strip_suffix('.')).filter(|h| is_region_label(h));
            let region = if *suffix == "digitaloceanspaces.com" { region.map(str::to_string) } else { None };
            return (Provider::VirtualHost, region);
        }
    }
    if host.ends_with(".linodeobjects.com") {
        let region = host.strip_suffix(".linodeobjects.com").filter(|h| is_region_label(h)).map(str::to_string);
        return (Provider::Generic, region);
    }
    (Provider::Generic, None)
}

pub fn is_ip(host: &str) -> bool {
    host.parse::<IpAddr>().is_ok()
}

pub fn dns_compatible(bucket: &str) -> bool {
    let b = bucket.as_bytes();
    if b.len() < 3 || b.len() > 63 {
        return false;
    }
    if !b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-' || *c == b'.') {
        return false;
    }
    let alnum = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    if !alnum(b[0]) || !alnum(b[b.len() - 1]) {
        return false;
    }
    if bucket.contains("..") || bucket.contains(".-") || bucket.contains("-.") {
        return false;
    }
    !is_ip(bucket)
}

impl Endpoint {
    pub fn parse(host: &str, port: u16, insecure_http: bool) -> Result<Endpoint> {
        let raw = host.trim();
        let (https, rest) = strip_scheme(raw).unwrap_or((!insecure_http, raw));
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let authority = authority.rsplit('@').next().unwrap_or("");
        let (h, url_port) = split_host_port(authority)?;
        let default_port = if https { 443 } else { 80 };
        let port = url_port.or(if port != 0 { Some(port) } else { None }).filter(|p| *p != default_port);
        let mut h = h.trim_end_matches('.').to_ascii_lowercase();
        if h.is_empty() {
            h = "s3.amazonaws.com".to_string();
        }
        let (provider, host_region) = classify(&h);
        Ok(Endpoint { https, host: h, port, provider, host_region })
    }

    pub fn from_site(site: &Site) -> Result<Endpoint> {
        Endpoint::parse(&site.host, site.port, site.insecure_http)
    }

    pub fn region_for_site(&self, site_region: &str) -> String {
        let site_region = site_region.trim();
        match &self.host_region {
            Some(r) if site_region.is_empty() || site_region == DEFAULT_REGION => r.clone(),
            _ if site_region.is_empty() => DEFAULT_REGION.to_string(),
            _ => site_region.to_string(),
        }
    }

    pub fn is_aws(&self) -> bool {
        matches!(self.provider, Provider::Aws { .. })
    }

    pub fn scheme(&self) -> &'static str {
        if self.https { "https" } else { "http" }
    }

    pub fn effective_port(&self) -> u16 {
        self.port.unwrap_or(if self.https { 443 } else { 80 })
    }

    pub fn service_host(&self, region: &str) -> String {
        match &self.provider {
            Provider::Aws { prefix, suffix } => format!("{prefix}.{region}.{suffix}"),
            _ => self.host.clone(),
        }
    }

    fn authority(&self, host: &str) -> String {
        let h = if host.contains(':') { format!("[{host}]") } else { host.to_string() };
        match self.port {
            Some(p) => format!("{h}:{p}"),
            None => h,
        }
    }

    pub fn use_virtual_host(&self, style: S3UrlStyle, bucket: &str) -> bool {
        if is_ip(&self.host) || !dns_compatible(bucket) {
            return false;
        }
        match style {
            S3UrlStyle::Path => false,
            S3UrlStyle::VirtualHost => true,
            S3UrlStyle::Auto => {
                if self.port.is_some() || self.host == "localhost" || self.host.ends_with(".localhost") {
                    return false;
                }
                match self.provider {
                    Provider::Generic => false,
                    _ => !(self.https && bucket.contains('.')),
                }
            }
        }
    }

    pub fn target(
        &self,
        style: S3UrlStyle,
        region: &str,
        bucket: Option<&str>,
        key: Option<&str>,
        query: &[(String, String)],
    ) -> Target {
        let service_host = self.service_host(region);
        let enc_key = key.filter(|k| !k.is_empty()).map(|k| uri_encode(k, false));
        let (host, canonical_uri, virtual_host) = match bucket {
            None => (service_host, "/".to_string(), false),
            Some(b) if self.use_virtual_host(style, b) => {
                (format!("{b}.{service_host}"), format!("/{}", enc_key.unwrap_or_default()), true)
            }
            Some(b) => {
                let path = match enc_key {
                    Some(k) => format!("/{}/{k}", uri_encode(b, true)),
                    None => format!("/{}", uri_encode(b, true)),
                };
                (service_host, path, false)
            }
        };
        let authority = self.authority(&host);
        let canonical_query = canonical_query(query);
        let mut url = format!("{}://{authority}{canonical_uri}", self.scheme());
        if !canonical_query.is_empty() {
            url.push('?');
            url.push_str(&canonical_query);
        }
        Target { url, host: authority, canonical_uri, canonical_query, virtual_host }
    }
}

pub fn region_from_endpoint_host(host: &str) -> Option<String> {
    let host = host.split(':').next().unwrap_or(host).to_ascii_lowercase();
    let mut parts: Vec<&str> = host.split('.').collect();
    while parts.len() > 2 {
        let tail = parts[1..].join(".");
        if let (Provider::Aws { .. }, Some(r)) = classify(&tail) {
            return Some(r);
        }
        parts.remove(0);
    }
    match classify(&host) {
        (Provider::Aws { .. }, r) => r,
        _ => None,
    }
}
