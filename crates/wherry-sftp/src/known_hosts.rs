use std::io::Write;
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use ring::{digest, hmac};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Marker {
    Plain,
    Revoked,
    CertAuthority,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Hosts {
    Hashed { salt: Vec<u8>, hash: Vec<u8> },
    Patterns(Vec<String>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownHost {
    pub marker: Marker,
    hosts: Hosts,
    pub key_type: String,
    pub key: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Trusted,
    Revoked,
    Changed { old_fingerprint: String, old_type: String },
    Unknown,
}

pub fn host_label(host: &str, port: u16) -> String {
    let host = host.trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase();
    if port == 22 { host } else { format!("[{host}]:{port}") }
}

pub fn fingerprint(key: &[u8]) -> String {
    format!("SHA256:{}", STANDARD_NO_PAD.encode(digest::digest(&digest::SHA256, key)))
}

pub fn line(host: &str, port: u16, key_type: &str, key: &[u8]) -> String {
    format!("{} {} {}", host_label(host, port), key_type, STANDARD.encode(key))
}

pub fn embedded_type(key: &[u8]) -> Option<&str> {
    let len = u32::from_be_bytes(key.get(..4)?.try_into().ok()?) as usize;
    std::str::from_utf8(key.get(4..4usize.checked_add(len)?)?).ok()
}

pub fn parse(text: &str) -> Vec<KnownHost> {
    text.lines().filter_map(parse_line).collect()
}

fn parse_line(line: &str) -> Option<KnownHost> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let mut fields = line.split_whitespace();
    let mut first = fields.next()?;
    let marker = if first.starts_with('@') {
        let marker = match first {
            "@revoked" => Marker::Revoked,
            "@cert-authority" => Marker::CertAuthority,
            _ => return None,
        };
        first = fields.next()?;
        marker
    } else {
        Marker::Plain
    };
    let hosts = if let Some(rest) = first.strip_prefix("|1|") {
        let (salt, hash) = rest.split_once('|')?;
        Hosts::Hashed { salt: STANDARD.decode(salt).ok()?, hash: STANDARD.decode(hash).ok()? }
    } else {
        let patterns: Vec<String> =
            first.split(',').filter(|p| !p.is_empty()).map(|p| p.to_ascii_lowercase()).collect();
        if patterns.is_empty() {
            return None;
        }
        Hosts::Patterns(patterns)
    };
    let key_type = fields.next()?.to_string();
    let key = STANDARD.decode(fields.next()?).ok()?;
    if embedded_type(&key)? != key_type {
        return None;
    }
    Some(KnownHost { marker, hosts, key_type, key })
}

fn glob(pattern: &str, text: &str) -> bool {
    let p = pattern.as_bytes();
    let t = text.as_bytes();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star = Some((pi, ti));
            pi += 1;
        } else if let Some((sp, st)) = star {
            pi = sp + 1;
            ti = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

impl KnownHost {
    pub fn matches(&self, label: &str) -> bool {
        match &self.hosts {
            Hosts::Hashed { salt, hash } => {
                let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, salt);
                hmac::verify(&key, label.as_bytes(), hash).is_ok()
            }
            Hosts::Patterns(patterns) => {
                let mut matched = false;
                for p in patterns {
                    if let Some(negated) = p.strip_prefix('!') {
                        if glob(negated, label) {
                            return false;
                        }
                    } else if glob(p, label) {
                        matched = true;
                    }
                }
                matched
            }
        }
    }
}

pub fn check(entries: &[KnownHost], host: &str, port: u16, key_type: &str, key: &[u8]) -> Verdict {
    let label = host_label(host, port);
    let mut trusted = false;
    let mut changed: Option<&KnownHost> = None;
    for e in entries.iter().filter(|e| e.matches(&label)) {
        match e.marker {
            Marker::CertAuthority => {}
            Marker::Revoked => {
                if e.key == key {
                    return Verdict::Revoked;
                }
            }
            Marker::Plain => {
                if e.key == key {
                    trusted = true;
                } else if changed.is_none_or(|c| c.key_type != key_type && e.key_type == key_type) {
                    changed = Some(e);
                }
            }
        }
    }
    if trusted {
        return Verdict::Trusted;
    }
    match changed {
        Some(e) => Verdict::Changed { old_fingerprint: fingerprint(&e.key), old_type: e.key_type.clone() },
        None => Verdict::Unknown,
    }
}

pub fn known_types(entries: &[KnownHost], host: &str, port: u16) -> Vec<String> {
    let label = host_label(host, port);
    let mut out: Vec<String> = Vec::new();
    for e in entries {
        if e.marker == Marker::Plain && e.matches(&label) && !out.contains(&e.key_type) {
            out.push(e.key_type.clone());
        }
    }
    out
}

pub fn load(paths: &[PathBuf]) -> Vec<KnownHost> {
    let mut out = Vec::new();
    for p in paths {
        if let Ok(text) = std::fs::read_to_string(p) {
            out.extend(parse(&text));
        }
    }
    out
}

pub fn append(path: &Path, entry: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir)?;
    }
    let needs_newline = match std::fs::read(path) {
        Ok(bytes) => !bytes.is_empty() && !bytes.ends_with(b"\n"),
        Err(_) => false,
    };
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    let mut text = String::new();
    if needs_newline {
        text.push('\n');
    }
    text.push_str(entry);
    text.push('\n');
    f.write_all(text.as_bytes())?;
    f.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    const K1: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIO9MqrLc69l1ssR3A6s2FEllLDtH9P+N4eXUFrObIGG8";
    const K1_FP: &str = "SHA256:Zj6WVgshztNtHl4H7x5bJCO+ZhJRQJ8HmbBRGS2o4Pw";
    const K2: &str = "AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBInyxwxRpfKLe8ubQV3Y6yDYSxUkEjhJx+FQqM6Gf9uEDKjmHmmsAOY+2L9KFb6cgq6AXTW4Fe8f0H9NA2naIKI=";
    const K2_FP: &str = "SHA256:is142uwPntBO3v8eL6m5q+eB09/1ZBQLDcpLcl3sJIk";
    const K3: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIPIHjfStJCheNDyw6FXpBdc9tb9m671cQhggGI2QCKz6";
    const K3_FP: &str = "SHA256:BAQmfvuaQw+A7rQOyiLhhnh9EdReYldc06R8VhsSh2s";

    fn blob(b64: &str) -> Vec<u8> {
        STANDARD.decode(b64).unwrap()
    }

    #[test]
    fn fingerprints_match_ssh_keygen() {
        assert_eq!(fingerprint(&blob(K1)), K1_FP);
        assert_eq!(fingerprint(&blob(K2)), K2_FP);
        assert_eq!(fingerprint(&blob(K3)), K3_FP);
        assert_eq!(embedded_type(&blob(K2)), Some("ecdsa-sha2-nistp256"));
    }

    #[test]
    fn plain_entries_ports_and_several_types() {
        let text = format!(
            "# comment\n\nexample.com,www.example.com ssh-ed25519 {K1} c\n[127.0.0.1]:2222 ecdsa-sha2-nistp256 {K2}\nexample.com ecdsa-sha2-nistp256 {K2}\n"
        );
        let e = parse(&text);
        assert_eq!(e.len(), 3);
        assert_eq!(check(&e, "example.com", 22, "ssh-ed25519", &blob(K1)), Verdict::Trusted);
        assert_eq!(check(&e, "WWW.Example.com", 22, "ssh-ed25519", &blob(K1)), Verdict::Trusted);
        assert_eq!(check(&e, "example.com", 22, "ecdsa-sha2-nistp256", &blob(K2)), Verdict::Trusted);
        assert_eq!(check(&e, "example.com", 2200, "ssh-ed25519", &blob(K1)), Verdict::Unknown);
        assert_eq!(check(&e, "127.0.0.1", 2222, "ecdsa-sha2-nistp256", &blob(K2)), Verdict::Trusted);
        assert_eq!(check(&e, "127.0.0.1", 22, "ecdsa-sha2-nistp256", &blob(K2)), Verdict::Unknown);
        assert_eq!(known_types(&e, "example.com", 22), vec!["ssh-ed25519", "ecdsa-sha2-nistp256"]);
        assert!(known_types(&e, "other", 22).is_empty());
    }

    #[test]
    fn changed_key_reports_old_fingerprint_of_same_type() {
        let text = format!("example.com ecdsa-sha2-nistp256 {K2}\nexample.com ssh-ed25519 {K1}\n");
        let e = parse(&text);
        assert_eq!(
            check(&e, "example.com", 22, "ssh-ed25519", &blob(K3)),
            Verdict::Changed { old_fingerprint: K1_FP.into(), old_type: "ssh-ed25519".into() }
        );
        let only_other_type = parse(&format!("example.com ecdsa-sha2-nistp256 {K2}\n"));
        assert_eq!(
            check(&only_other_type, "example.com", 22, "ssh-ed25519", &blob(K3)),
            Verdict::Changed { old_fingerprint: K2_FP.into(), old_type: "ecdsa-sha2-nistp256".into() }
        );
    }

    #[test]
    fn hashed_entries_from_ssh_keygen() {
        let text = format!(
            "|1|wkXafeEClK/OzYmvZbfxJvaJmi4=|5GZhiJO63ZRvAz4GlvEdTPGG5Pc= ssh-ed25519 {K1}\n|1|uIhxqa+x8Q0l1qDu8rKxtihD/O4=|Hqs3Cs5pAe6IK6esOWTnoHJcAvw= ecdsa-sha2-nistp256 {K2}\n"
        );
        let e = parse(&text);
        assert_eq!(e.len(), 2);
        assert_eq!(check(&e, "example.com", 22, "ssh-ed25519", &blob(K1)), Verdict::Trusted);
        assert_eq!(check(&e, "127.0.0.1", 2222, "ecdsa-sha2-nistp256", &blob(K2)), Verdict::Trusted);
        assert_eq!(check(&e, "127.0.0.1", 2223, "ecdsa-sha2-nistp256", &blob(K2)), Verdict::Unknown);
        assert_eq!(check(&e, "example.org", 22, "ssh-ed25519", &blob(K1)), Verdict::Unknown);
        assert!(matches!(check(&e, "example.com", 22, "ssh-ed25519", &blob(K3)), Verdict::Changed { .. }));
    }

    #[test]
    fn markers_are_handled_safely() {
        let text = format!(
            "@cert-authority *.example.com ssh-ed25519 {K1}\n@revoked * ssh-ed25519 {K3}\nhost.example.com ssh-ed25519 {K3}\n@unknown host ssh-ed25519 {K1}\n"
        );
        let e = parse(&text);
        assert_eq!(e.len(), 3);
        assert_eq!(
            check(&e, "host.example.com", 22, "ssh-ed25519", &blob(K1)),
            Verdict::Changed { old_fingerprint: K3_FP.into(), old_type: "ssh-ed25519".into() }
        );
        assert_eq!(check(&e, "host.example.com", 22, "ssh-ed25519", &blob(K3)), Verdict::Revoked);
        assert_eq!(check(&e, "a.example.com", 22, "ssh-ed25519", &blob(K1)), Verdict::Unknown);
        assert_eq!(known_types(&e, "a.example.com", 22), Vec::<String>::new());
    }

    #[test]
    fn wildcards_and_negation() {
        let text = format!("*.example.com,!bad.example.com ssh-ed25519 {K1}\n[10.0.0.?]:* ssh-ed25519 {K1}\n");
        let e = parse(&text);
        assert_eq!(check(&e, "a.example.com", 22, "ssh-ed25519", &blob(K1)), Verdict::Trusted);
        assert_eq!(check(&e, "bad.example.com", 22, "ssh-ed25519", &blob(K1)), Verdict::Unknown);
        assert_eq!(check(&e, "example.com", 22, "ssh-ed25519", &blob(K1)), Verdict::Unknown);
        assert_eq!(check(&e, "10.0.0.7", 2022, "ssh-ed25519", &blob(K1)), Verdict::Trusted);
        assert!(glob("a*b*c", "axxbyyc"));
        assert!(!glob("a*b*c", "axxbyy"));
        assert!(glob("*", ""));
    }

    #[test]
    fn malformed_lines_are_skipped() {
        let text = format!(
            "example.com\nexample.com ssh-ed25519\nexample.com ssh-ed25519 !!!notbase64\nexample.com ssh-rsa {K1}\n|1|bad ssh-ed25519 {K1}\nexample.com 1024 35 1234567\nok.example.com ssh-ed25519 {K1}\n"
        );
        let e = parse(&text);
        assert_eq!(e.len(), 1);
        assert_eq!(check(&e, "ok.example.com", 22, "ssh-ed25519", &blob(K1)), Verdict::Trusted);
    }

    #[test]
    fn written_lines_parse_back() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("sub").join("known_hosts");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, format!("other ssh-ed25519 {K3}")).unwrap();
        append(&p, &line("127.0.0.1", 2222, "ssh-ed25519", &blob(K1))).unwrap();
        append(&p, &line("Example.COM", 22, "ecdsa-sha2-nistp256", &blob(K2))).unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains(&format!("\n[127.0.0.1]:2222 ssh-ed25519 {K1}\n")));
        assert!(text.contains(&format!("\nexample.com ecdsa-sha2-nistp256 {K2}\n")));
        let e = load(&[p.clone(), dir.path().join("missing")]);
        assert_eq!(e.len(), 3);
        assert_eq!(check(&e, "127.0.0.1", 2222, "ssh-ed25519", &blob(K1)), Verdict::Trusted);
        assert_eq!(check(&e, "example.com", 22, "ecdsa-sha2-nistp256", &blob(K2)), Verdict::Trusted);
        assert_eq!(host_label("::1", 2222), "[::1]:2222");
    }
}
