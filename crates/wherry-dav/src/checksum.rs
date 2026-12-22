use base64::Engine;
use reqwest::header::HeaderMap;
use wherry_core::{Checksum, HashKind};

fn kind_of(name: &str) -> Option<HashKind> {
    let n: String = name.trim().chars().filter(|c| *c != '-' && *c != '_').collect::<String>().to_ascii_uppercase();
    match n.as_str() {
        "MD5" => Some(HashKind::Md5),
        "SHA1" | "SHA" => Some(HashKind::Sha1),
        "SHA256" => Some(HashKind::Sha256),
        _ => None,
    }
}

fn hex_len(kind: HashKind) -> usize {
    match kind {
        HashKind::Md5 | HashKind::S3MultipartMd5 { .. } => 32,
        HashKind::Sha1 => 40,
        HashKind::Sha256 => 64,
    }
}

fn rank(kind: HashKind) -> u8 {
    match kind {
        HashKind::Sha256 => 3,
        HashKind::Sha1 => 2,
        HashKind::Md5 => 1,
        HashKind::S3MultipartMd5 { .. } => 0,
    }
}

fn from_hex(kind: HashKind, value: &str) -> Option<Checksum> {
    let v = value.trim();
    (v.len() == hex_len(kind) && v.bytes().all(|b| b.is_ascii_hexdigit())).then(|| Checksum::new(kind, v))
}

fn from_b64_or_hex(kind: HashKind, value: &str) -> Option<Checksum> {
    let v = value.trim();
    if let Some(c) = from_hex(kind, v) {
        return Some(c);
    }
    let bytes = base64::engine::general_purpose::STANDARD.decode(v).ok()?;
    (bytes.len() * 2 == hex_len(kind)).then(|| Checksum::new(kind, hex::encode(bytes)))
}

pub fn best(list: impl IntoIterator<Item = Checksum>) -> Option<Checksum> {
    list.into_iter().max_by_key(|c| rank(c.kind))
}

pub fn parse_oc_checksums(text: &str) -> Vec<Checksum> {
    text.split_whitespace()
        .filter_map(|tok| {
            let (name, value) = tok.split_once(':')?;
            from_hex(kind_of(name)?, value)
        })
        .collect()
}

pub fn parse_repr_digest(value: &str) -> Vec<Checksum> {
    value
        .split(',')
        .filter_map(|item| {
            let (key, val) = item.split_once('=')?;
            let kind = match key.trim().to_ascii_lowercase().as_str() {
                "sha-256" => HashKind::Sha256,
                "sha" => HashKind::Sha1,
                "md5" => HashKind::Md5,
                _ => return None,
            };
            let val = val.split(';').next()?.trim();
            let inner = val.strip_prefix(':')?.strip_suffix(':')?;
            let bytes = base64::engine::general_purpose::STANDARD.decode(inner).ok()?;
            (bytes.len() * 2 == hex_len(kind)).then(|| Checksum::new(kind, hex::encode(bytes)))
        })
        .collect()
}

pub fn parse_legacy_digest(value: &str) -> Vec<Checksum> {
    value
        .split(',')
        .filter_map(|item| {
            let (key, val) = item.split_once('=')?;
            let kind = match key.trim().to_ascii_uppercase().as_str() {
                "SHA-256" => HashKind::Sha256,
                "SHA" | "SHA-1" => HashKind::Sha1,
                "MD5" => HashKind::Md5,
                _ => return None,
            };
            from_b64_or_hex(kind, val)
        })
        .collect()
}

pub fn from_headers(headers: &HeaderMap) -> Option<Checksum> {
    let mut found = Vec::new();
    for v in headers.get_all("repr-digest") {
        if let Ok(s) = v.to_str() {
            found.extend(parse_repr_digest(s));
        }
    }
    for v in headers.get_all("digest") {
        if let Ok(s) = v.to_str() {
            found.extend(parse_legacy_digest(s));
        }
    }
    for v in headers.get_all("oc-checksum") {
        if let Ok(s) = v.to_str() {
            found.extend(parse_oc_checksums(s));
        }
    }
    best(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderValue;

    #[test]
    fn oc_checksums() {
        let list = parse_oc_checksums(
            "SHA1:a9993e364706816aba3e25717850c26c9cd0d89d MD5:900150983cd24fb0d6963f7d28e17f72 ADLER32:024d0127",
        );
        assert_eq!(list.len(), 2);
        let b = best(list).unwrap();
        assert_eq!(b.kind, HashKind::Sha1);
        assert_eq!(
            parse_oc_checksums("MD5:900150983CD24FB0D6963F7D28E17F72")[0].hex,
            "900150983cd24fb0d6963f7d28e17f72"
        );
        assert!(parse_oc_checksums("MD5:xyz SHA256:00").is_empty());
        assert_eq!(
            parse_oc_checksums("SHA256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")[0].kind,
            HashKind::Sha256
        );
    }

    #[test]
    fn digest_headers() {
        let mut h = HeaderMap::new();
        h.insert(
            "repr-digest",
            HeaderValue::from_static("sha-512=:YWJj:, sha-256=:ungWv48Bz+pBQUDeXa4iI7ADYaOWF3qctBD/YfIAFa0=:"),
        );
        let c = from_headers(&h).unwrap();
        assert_eq!(c.kind, HashKind::Sha256);
        assert_eq!(c.hex, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let mut h = HeaderMap::new();
        h.insert("digest", HeaderValue::from_static("MD5=kAFQmDzST7DWlj99KOF/cg==, UNIXsum=30637"));
        let c = from_headers(&h).unwrap();
        assert_eq!(c, Checksum::new(HashKind::Md5, "900150983cd24fb0d6963f7d28e17f72"));
        let mut h = HeaderMap::new();
        h.insert("oc-checksum", HeaderValue::from_static("SHA1:a9993e364706816aba3e25717850c26c9cd0d89d"));
        assert_eq!(from_headers(&h).unwrap().kind, HashKind::Sha1);
        assert!(from_headers(&HeaderMap::new()).is_none());
        let mut h = HeaderMap::new();
        h.insert("repr-digest", HeaderValue::from_static("sha-256=:dG9vc2hvcnQ=:"));
        assert!(from_headers(&h).is_none());
    }
}
