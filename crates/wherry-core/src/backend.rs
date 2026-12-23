use async_trait::async_trait;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::entry::Entry;
use crate::error::{Error, Result};
use crate::hash::{Checksum, HashKind};
use crate::path;
use crate::site::{ConnectCtx, Protocol, Site};

pub type ProgressFn<'a> = &'a mut (dyn FnMut(u64) + Send);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Caps {
    pub chmod: bool,
    pub resume_download: bool,
    pub resume_upload: bool,
    pub rename_dirs: bool,
    pub set_mtime: bool,
    pub checksum: Option<HashKind>,
    pub empty_dirs: bool,
}

#[async_trait]
pub trait Backend: Send {
    fn protocol(&self) -> Protocol;

    fn caps(&self) -> Caps;

    async fn home(&mut self) -> Result<String>;

    async fn list(&mut self, path: &str) -> Result<Vec<Entry>>;

    async fn list_many(&mut self, paths: &[String]) -> Vec<Result<Vec<Entry>>> {
        let mut out = Vec::with_capacity(paths.len());
        for p in paths {
            out.push(self.list(p).await);
        }
        out
    }

    async fn stat(&mut self, path: &str) -> Result<Entry>;

    async fn download(
        &mut self,
        path: &str,
        offset: u64,
        sink: &mut (dyn AsyncWrite + Send + Unpin),
        progress: ProgressFn<'_>,
    ) -> Result<u64>;

    async fn upload(
        &mut self,
        path: &str,
        offset: u64,
        size: u64,
        source: &mut (dyn AsyncRead + Send + Unpin),
        progress: ProgressFn<'_>,
    ) -> Result<u64>;

    async fn upload_resume_offset(&mut self, path: &str, total: u64) -> Result<u64> {
        if !self.caps().resume_upload {
            return Ok(0);
        }
        match self.stat(path).await {
            Ok(e) if e.is_file() && e.size < total => Ok(e.size),
            Ok(_) => Ok(0),
            Err(e) if e.is_not_found() => Ok(0),
            Err(e) => Err(e),
        }
    }

    async fn mkdir(&mut self, path: &str) -> Result<()>;

    async fn rename(&mut self, from: &str, to: &str) -> Result<()>;

    async fn remove_file(&mut self, path: &str) -> Result<()>;

    async fn remove_dir(&mut self, path: &str) -> Result<()>;

    async fn chmod(&mut self, path: &str, mode: u32) -> Result<()> {
        let _ = (path, mode);
        Err(Error::Unsupported(format!("chmod over {}", self.protocol().label())))
    }

    async fn set_mtime(&mut self, path: &str, mtime: i64) -> Result<()> {
        let _ = (path, mtime);
        Err(Error::Unsupported(format!("setting modification time over {}", self.protocol().label())))
    }

    async fn checksum(&mut self, path: &str) -> Result<Option<Checksum>> {
        let _ = path;
        Ok(None)
    }

    async fn close(&mut self) -> Result<()> {
        Ok(())
    }
}

#[async_trait]
pub trait Connector: Send + Sync {
    async fn connect(&self, site: &Site, ctx: &ConnectCtx) -> Result<Box<dyn Backend>>;
}

pub async fn mkdir_all(backend: &mut dyn Backend, dir: &str) -> Result<()> {
    let mut cur = String::from("/");
    for part in path::components(dir) {
        cur = path::join(&cur, &part);
        match backend.stat(&cur).await {
            Ok(e) if e.is_dir() => continue,
            Ok(_) => return Err(Error::AlreadyExists(cur)),
            Err(e) if e.is_not_found() => match backend.mkdir(&cur).await {
                Ok(()) => {}
                Err(Error::AlreadyExists(_)) => {}
                Err(e) => return Err(e),
            },
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

pub async fn remove_recursive(backend: &mut dyn Backend, target: &str) -> Result<u64> {
    let entry = backend.stat(target).await?;
    if !entry.is_dir() || entry.is_link {
        backend.remove_file(target).await?;
        return Ok(1);
    }
    let mut removed = 0u64;
    let mut stack = vec![(target.to_string(), false)];
    while let Some((dir, listed)) = stack.pop() {
        if listed {
            backend.remove_dir(&dir).await?;
            removed += 1;
            continue;
        }
        stack.push((dir.clone(), true));
        for child in backend.list(&dir).await? {
            let p = path::join(&dir, &child.name);
            if child.is_dir() && !child.is_link {
                stack.push((p, false));
            } else {
                backend.remove_file(&p).await?;
                removed += 1;
            }
        }
    }
    Ok(removed)
}
