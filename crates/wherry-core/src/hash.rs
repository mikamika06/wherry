use std::path::Path;

use md5::Md5;
use serde::{Deserialize, Serialize};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;

use crate::error::Result;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HashKind {
    Md5,
    Sha1,
    Sha256,
    S3MultipartMd5 { part_size: u64 },
}

impl HashKind {
    pub fn label(&self) -> &'static str {
        match self {
            HashKind::Md5 => "MD5",
            HashKind::Sha1 => "SHA-1",
            HashKind::Sha256 => "SHA-256",
            HashKind::S3MultipartMd5 { .. } => "S3 multipart ETag",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checksum {
    pub kind: HashKind,
    pub hex: String,
}

impl Checksum {
    pub fn new(kind: HashKind, hex: impl Into<String>) -> Self {
        Checksum { kind, hex: hex.into().to_ascii_lowercase() }
    }

    pub fn matches(&self, other: &Checksum) -> bool {
        self.kind == other.kind && self.hex.eq_ignore_ascii_case(&other.hex)
    }
}

enum Hasher {
    Md5(Md5),
    Sha1(Sha1),
    Sha256(Sha256),
}

impl Hasher {
    fn new(kind: HashKind) -> Self {
        match kind {
            HashKind::Md5 | HashKind::S3MultipartMd5 { .. } => Hasher::Md5(Md5::new()),
            HashKind::Sha1 => Hasher::Sha1(Sha1::new()),
            HashKind::Sha256 => Hasher::Sha256(Sha256::new()),
        }
    }

    fn update(&mut self, data: &[u8]) {
        match self {
            Hasher::Md5(h) => h.update(data),
            Hasher::Sha1(h) => h.update(data),
            Hasher::Sha256(h) => h.update(data),
        }
    }

    fn finish(self) -> Vec<u8> {
        match self {
            Hasher::Md5(h) => h.finalize().to_vec(),
            Hasher::Sha1(h) => h.finalize().to_vec(),
            Hasher::Sha256(h) => h.finalize().to_vec(),
        }
    }
}

pub fn hash_bytes(kind: HashKind, data: &[u8]) -> Checksum {
    match kind {
        HashKind::S3MultipartMd5 { part_size } => {
            let part_size = part_size.max(1) as usize;
            let mut outer = Md5::new();
            let mut parts = 0usize;
            for chunk in data.chunks(part_size) {
                outer.update(Md5::digest(chunk));
                parts += 1;
            }
            if parts == 0 {
                outer.update(Md5::digest([]));
                parts = 1;
            }
            Checksum::new(kind, format!("{}-{}", hex::encode(outer.finalize()), parts))
        }
        _ => {
            let mut h = Hasher::new(kind);
            h.update(data);
            Checksum::new(kind, hex::encode(h.finish()))
        }
    }
}

pub async fn hash_file(path: &Path, kind: HashKind) -> Result<Checksum> {
    let mut file = tokio::fs::File::open(path).await?;
    let mut buf = vec![0u8; 1 << 20];
    match kind {
        HashKind::S3MultipartMd5 { part_size } => {
            let part_size = part_size.max(1);
            let mut outer = Md5::new();
            let mut parts = 0usize;
            let mut part = Md5::new();
            let mut in_part = 0u64;
            loop {
                let want = buf.len().min((part_size - in_part) as usize);
                let n = file.read(&mut buf[..want]).await?;
                if n == 0 {
                    break;
                }
                part.update(&buf[..n]);
                in_part += n as u64;
                if in_part == part_size {
                    outer.update(std::mem::replace(&mut part, Md5::new()).finalize());
                    parts += 1;
                    in_part = 0;
                }
            }
            if in_part > 0 || parts == 0 {
                outer.update(part.finalize());
                parts += 1;
            }
            Ok(Checksum::new(kind, format!("{}-{}", hex::encode(outer.finalize()), parts)))
        }
        _ => {
            let mut h = Hasher::new(kind);
            loop {
                let n = file.read(&mut buf).await?;
                if n == 0 {
                    break;
                }
                h.update(&buf[..n]);
            }
            Ok(Checksum::new(kind, hex::encode(h.finish())))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_vectors() {
        assert_eq!(hash_bytes(HashKind::Md5, b"abc").hex, "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            hash_bytes(HashKind::Sha256, b"abc").hex,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[tokio::test]
    async fn file_matches_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f");
        let data: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&p, &data).unwrap();
        for kind in [HashKind::Md5, HashKind::Sha1, HashKind::Sha256, HashKind::S3MultipartMd5 { part_size: 1 << 20 }] {
            assert_eq!(hash_file(&p, kind).await.unwrap(), hash_bytes(kind, &data));
        }
        assert!(hash_bytes(HashKind::S3MultipartMd5 { part_size: 1 << 20 }, &data).hex.ends_with("-3"));
    }
}
