use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWrite, AsyncWriteExt};

use crate::backend::{Backend, Caps, ProgressFn};
use crate::entry::{Entry, EntryKind};
use crate::error::{Error, Result};
use crate::hash::{self, Checksum, HashKind};
use crate::path;
use crate::site::Protocol;

pub struct LocalBackend {
    root: PathBuf,
}

impl LocalBackend {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        LocalBackend { root: root.into() }
    }

    pub fn resolve(&self, remote: &str) -> PathBuf {
        let mut p = self.root.clone();
        for c in path::components(remote) {
            p.push(c);
        }
        p
    }
}

fn map_err(e: std::io::Error, p: &Path) -> Error {
    match e.kind() {
        std::io::ErrorKind::NotFound => Error::NotFound(p.display().to_string()),
        std::io::ErrorKind::PermissionDenied => Error::PermissionDenied(p.display().to_string()),
        std::io::ErrorKind::AlreadyExists => Error::AlreadyExists(p.display().to_string()),
        _ => Error::Io(e),
    }
}

pub fn entry_from_metadata(name: String, meta: &std::fs::Metadata, is_link: bool) -> Entry {
    let kind = if meta.is_dir() {
        EntryKind::Dir
    } else if meta.is_file() {
        EntryKind::File
    } else {
        EntryKind::Other
    };
    let modified = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64);
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        Some(meta.permissions().mode() & 0o7777)
    };
    #[cfg(not(unix))]
    let mode = None;
    Entry {
        name,
        kind,
        is_link,
        link_target: None,
        size: if kind == EntryKind::File { meta.len() } else { 0 },
        modified,
        mode,
        owner: None,
        group: None,
    }
}

pub fn list_dir(dir: &Path) -> std::io::Result<Vec<Entry>> {
    let mut out = Vec::new();
    for item in std::fs::read_dir(dir)? {
        let item = item?;
        let name = item.file_name().to_string_lossy().into_owned();
        let lmeta = match item.path().symlink_metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        let is_link = lmeta.file_type().is_symlink();
        let meta = if is_link { std::fs::metadata(item.path()).unwrap_or(lmeta) } else { lmeta };
        let mut e = entry_from_metadata(name, &meta, is_link);
        if is_link {
            e.link_target = std::fs::read_link(item.path()).ok().map(|p| p.display().to_string());
        }
        out.push(e);
    }
    Ok(out)
}

#[async_trait]
impl Backend for LocalBackend {
    fn protocol(&self) -> Protocol {
        Protocol::Sftp
    }

    fn caps(&self) -> Caps {
        Caps {
            chmod: cfg!(unix),
            resume_download: true,
            resume_upload: true,
            rename_dirs: true,
            set_mtime: true,
            checksum: Some(HashKind::Sha256),
            empty_dirs: true,
        }
    }

    async fn home(&mut self) -> Result<String> {
        Ok("/".to_string())
    }

    async fn list(&mut self, remote: &str) -> Result<Vec<Entry>> {
        let p = self.resolve(remote);
        let p2 = p.clone();
        tokio::task::spawn_blocking(move || list_dir(&p2))
            .await
            .map_err(|e| Error::Other(e.to_string()))?
            .map_err(|e| map_err(e, &p))
    }

    async fn stat(&mut self, remote: &str) -> Result<Entry> {
        let p = self.resolve(remote);
        let meta = tokio::fs::metadata(&p).await.map_err(|e| map_err(e, &p))?;
        let is_link = tokio::fs::symlink_metadata(&p).await.map(|m| m.file_type().is_symlink()).unwrap_or(false);
        Ok(entry_from_metadata(path::file_name(remote).to_string(), &meta, is_link))
    }

    async fn download(
        &mut self,
        remote: &str,
        offset: u64,
        sink: &mut (dyn AsyncWrite + Send + Unpin),
        progress: ProgressFn<'_>,
    ) -> Result<u64> {
        let p = self.resolve(remote);
        let mut f = tokio::fs::File::open(&p).await.map_err(|e| map_err(e, &p))?;
        if offset > 0 {
            f.seek(std::io::SeekFrom::Start(offset)).await?;
        }
        let mut buf = vec![0u8; 256 * 1024];
        let mut total = 0u64;
        loop {
            let n = f.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            sink.write_all(&buf[..n]).await?;
            total += n as u64;
            progress(n as u64);
        }
        Ok(total)
    }

    async fn upload(
        &mut self,
        remote: &str,
        offset: u64,
        _size: u64,
        source: &mut (dyn AsyncRead + Send + Unpin),
        progress: ProgressFn<'_>,
    ) -> Result<u64> {
        let p = self.resolve(remote);
        let mut f = if offset > 0 {
            let mut f = tokio::fs::OpenOptions::new().write(true).open(&p).await.map_err(|e| map_err(e, &p))?;
            f.set_len(offset).await?;
            f.seek(std::io::SeekFrom::Start(offset)).await?;
            f
        } else {
            tokio::fs::File::create(&p).await.map_err(|e| map_err(e, &p))?
        };
        let mut buf = vec![0u8; 256 * 1024];
        let mut total = 0u64;
        loop {
            let n = source.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            f.write_all(&buf[..n]).await?;
            total += n as u64;
            progress(n as u64);
        }
        f.flush().await?;
        Ok(total)
    }

    async fn mkdir(&mut self, remote: &str) -> Result<()> {
        let p = self.resolve(remote);
        tokio::fs::create_dir(&p).await.map_err(|e| map_err(e, &p))
    }

    async fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        let a = self.resolve(from);
        let b = self.resolve(to);
        tokio::fs::rename(&a, &b).await.map_err(|e| map_err(e, &a))
    }

    async fn remove_file(&mut self, remote: &str) -> Result<()> {
        let p = self.resolve(remote);
        tokio::fs::remove_file(&p).await.map_err(|e| map_err(e, &p))
    }

    async fn remove_dir(&mut self, remote: &str) -> Result<()> {
        let p = self.resolve(remote);
        tokio::fs::remove_dir(&p).await.map_err(|e| map_err(e, &p))
    }

    async fn chmod(&mut self, remote: &str, mode: u32) -> Result<()> {
        let p = self.resolve(remote);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).await.map_err(|e| map_err(e, &p))
        }
        #[cfg(not(unix))]
        {
            let _ = (p, mode);
            Err(Error::Unsupported("chmod on this system".into()))
        }
    }

    async fn set_mtime(&mut self, remote: &str, mtime: i64) -> Result<()> {
        let p = self.resolve(remote);
        let t = UNIX_EPOCH + Duration::from_secs(mtime.max(0) as u64);
        let p2 = p.clone();
        tokio::task::spawn_blocking(move || std::fs::File::options().write(true).open(&p2)?.set_modified(t))
            .await
            .map_err(|e| Error::Other(e.to_string()))?
            .map_err(|e| map_err(e, &p))
    }

    async fn checksum(&mut self, remote: &str) -> Result<Option<Checksum>> {
        let p = self.resolve(remote);
        Ok(Some(hash::hash_file(&p, HashKind::Sha256).await?))
    }
}

pub fn system_time_secs(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::remove_recursive;

    #[tokio::test]
    async fn roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let mut b = LocalBackend::new(dir.path());
        b.mkdir("/d").await.unwrap();
        let data = b"hello world".to_vec();
        let mut src = &data[..];
        let mut n = 0;
        b.upload("/d/f.txt", 0, data.len() as u64, &mut src, &mut |d| n += d).await.unwrap();
        assert_eq!(n, 11);
        let mut rest = &b"!!"[..];
        b.upload("/d/f.txt", 11, 13, &mut rest, &mut |_| {}).await.unwrap();
        let mut out = Vec::new();
        b.download("/d/f.txt", 6, &mut out, &mut |_| {}).await.unwrap();
        assert_eq!(out, b"world!!");
        let l = b.list("/d").await.unwrap();
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].size, 13);
        b.rename("/d/f.txt", "/d/g.txt").await.unwrap();
        assert!(b.stat("/d/f.txt").await.unwrap_err().is_not_found());
        assert_eq!(remove_recursive(&mut b, "/d").await.unwrap(), 2);
    }
}
