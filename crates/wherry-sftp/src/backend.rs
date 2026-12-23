use std::time::Duration;

use async_trait::async_trait;
use futures_util::StreamExt;
use russh::Disconnect;
use russh::client::Handle;
use russh_sftp::client::RawSftpSession;
use russh_sftp::client::rawsession::Limits;
use russh_sftp::protocol::{FileAttributes, OpenFlags};
use tokio::io::{AsyncRead, AsyncWrite};
use wherry_core::{
    Backend, Caps, Checksum, Entry, EntryKind, Error, HashKind, Log, ProgressFn, Protocol, Result, path,
};

use crate::checksum::{self, ExecHash, ExecOutcome};
use crate::connect::ClientHandler;
use crate::errors;
use crate::transfer::{self, ReadPlan, WritePlan};

const LIST_AHEAD: usize = 32;

const MAX_CHUNK: u64 = 255 * 1024;
const IN_FLIGHT: u64 = 8 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tuning {
    pub read_chunk: u32,
    pub read_depth: usize,
    pub write_chunk: usize,
    pub write_depth: usize,
}

impl Tuning {
    pub fn new(limits: Option<Limits>) -> Tuning {
        let read = limits.and_then(|l| l.read_len).map(|r| r.clamp(4096, MAX_CHUNK)).unwrap_or(64 * 1024);
        let mut write = limits.and_then(|l| l.write_len).map(|w| w.clamp(4096, MAX_CHUNK)).unwrap_or(32 * 1024);
        if let Some(p) = limits.and_then(|l| l.packet_len) {
            write = write.min(p.saturating_sub(1024).max(4096));
        }
        let depth = |chunk: u64| (IN_FLIGHT / chunk).clamp(16, 64) as usize;
        Tuning {
            read_chunk: read as u32,
            read_depth: depth(read),
            write_chunk: write as usize,
            write_depth: depth(write),
        }
    }
}

pub struct SftpBackend {
    handle: Handle<ClientHandler>,
    sftp: RawSftpSession,
    log: Log,
    source: String,
    label: String,
    tuning: Tuning,
    posix_rename: bool,
    check_file: bool,
    exec_hash: ExecHash,
}

fn kind_of(attrs: &FileAttributes) -> (EntryKind, bool) {
    match attrs.permissions.map(|p| p & 0o170000) {
        Some(0o040000) => (EntryKind::Dir, false),
        Some(0o100000) | None => (EntryKind::File, false),
        Some(0o120000) => (EntryKind::Other, true),
        Some(_) => (EntryKind::Other, false),
    }
}

fn owner_group(longname: &str) -> Option<(String, String)> {
    let mut it = longname.split_whitespace();
    let perms = it.next()?;
    if perms.len() < 10 || !matches!(perms.as_bytes()[0], b'-' | b'd' | b'l' | b'c' | b'b' | b'p' | b's') {
        return None;
    }
    it.next()?;
    Some((it.next()?.to_string(), it.next()?.to_string()))
}

fn entry(name: String, attrs: &FileAttributes, longname: Option<&str>) -> Entry {
    let (kind, is_link) = kind_of(attrs);
    let (owner, group) = match longname.and_then(owner_group) {
        Some((o, g)) => (Some(o), Some(g)),
        None => (
            attrs.user.clone().or_else(|| attrs.uid.map(|u| u.to_string())),
            attrs.group.clone().or_else(|| attrs.gid.map(|g| g.to_string())),
        ),
    };
    Entry {
        name,
        kind,
        is_link,
        link_target: None,
        size: if kind == EntryKind::File { attrs.size.unwrap_or(0) } else { 0 },
        modified: attrs.mtime.map(i64::from),
        mode: attrs.permissions.map(|p| p & 0o7777),
        owner,
        group,
    }
}

fn resolve_link(e: &mut Entry, target: Option<FileAttributes>, link: Option<String>) {
    e.is_link = true;
    e.link_target = link;
    match target {
        Some(t) => {
            let (kind, _) = kind_of(&t);
            e.kind = kind;
            e.size = if kind == EntryKind::File { t.size.unwrap_or(0) } else { 0 };
            if t.mtime.is_some() {
                e.modified = t.mtime.map(i64::from);
            }
            if t.permissions.is_some() {
                e.mode = t.permissions.map(|p| p & 0o7777);
            }
        }
        None => {
            e.kind = EntryKind::Other;
            e.size = 0;
        }
    }
}

impl SftpBackend {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        handle: Handle<ClientHandler>,
        sftp: RawSftpSession,
        log: Log,
        source: String,
        label: String,
        tuning: Tuning,
        posix_rename: bool,
        check_file: bool,
    ) -> Self {
        SftpBackend { handle, sftp, log, source, label, tuning, posix_rename, check_file, exec_hash: ExecHash::Unknown }
    }

    async fn list_one(&self, dir: &str) -> Result<Vec<Entry>> {
        self.status(format!("Listing {dir}"));
        let handle = self.sftp.opendir(dir).await.map_err(|e| errors::sftp(e, dir))?.handle;
        let mut files = Vec::new();
        loop {
            match self.sftp.readdir(handle.clone()).await {
                Ok(name) => files.extend(name.files),
                Err(e) if errors::is_eof(&e) => break,
                Err(e) => {
                    let _ = self.sftp.close(handle).await;
                    return Err(errors::sftp(e, dir));
                }
            }
        }
        let _ = self.sftp.close(handle).await;
        let mut out = Vec::with_capacity(files.len());
        let mut links = Vec::new();
        for f in files {
            let name = f.filename.clone();
            if name == "." || name == ".." || name.is_empty() {
                continue;
            }
            let e = entry(name, &f.attrs, Some(&f.longname));
            if e.is_link {
                links.push(out.len());
            }
            out.push(e);
        }
        if !links.is_empty() {
            let sftp = &self.sftp;
            let jobs: Vec<(usize, String)> = links.iter().map(|&i| (i, path::join(dir, &out[i].name))).collect();
            let resolved: Vec<(usize, Option<FileAttributes>, Option<String>)> = futures_util::stream::iter(jobs)
                .map(|(i, p)| async move {
                    let target = sftp.stat(p.as_str()).await.ok().map(|a| a.attrs);
                    let link =
                        sftp.readlink(p.as_str()).await.ok().and_then(|n| n.files.first().map(|f| f.filename.clone()));
                    (i, target, link)
                })
                .buffered(32)
                .collect()
                .await;
            for (i, target, link) in resolved {
                resolve_link(&mut out[i], target, link);
            }
        }
        self.status(format!("Listed {dir}: {} entries", out.len()));
        Ok(out)
    }

    fn status(&self, text: impl Into<String>) {
        self.log.status(&self.source, text);
    }

    fn command(&self, text: impl Into<String>) {
        self.log.command(&self.source, text);
    }

    async fn readlink(&self, p: &str) -> Option<String> {
        let name = self.sftp.readlink(p).await.ok()?;
        name.files.first().map(|f| f.filename.clone())
    }

    async fn exists(&self, p: &str) -> bool {
        self.sftp.lstat(p).await.is_ok()
    }

    async fn exec_checksum(&mut self, p: &str) -> Result<Option<String>> {
        if self.exec_hash == ExecHash::Unavailable {
            return Ok(None);
        }
        let size = match self.sftp.stat(p).await {
            Ok(a) => a.attrs.size.unwrap_or(0),
            Err(e) => {
                let e = errors::sftp(e, p);
                return if e.needs_new_connection() || self.handle.is_closed() { Err(e) } else { Ok(None) };
            }
        };
        let limit = Duration::from_secs(15 + size / (50 << 20));
        let candidates = match self.exec_hash {
            ExecHash::Unknown => vec![ExecHash::Sha256sum, ExecHash::Shasum],
            known => vec![known],
        };
        for cand in candidates {
            let Some(cmd) = cand.command() else { return Ok(None) };
            let outcome = checksum::exec_hash(&self.handle, cmd, p, limit).await;
            if !matches!(outcome, ExecOutcome::Hash(_)) && self.handle.is_closed() {
                return Err(Error::Connection(format!("the connection closed while checksumming {p}")));
            }
            match outcome {
                ExecOutcome::Hash(h) => {
                    if self.exec_hash != cand {
                        self.status(format!("Remote checksums use `{cmd}` over exec"));
                    }
                    self.exec_hash = cand;
                    return Ok(Some(h));
                }
                ExecOutcome::Missing => continue,
                ExecOutcome::FileError => return Ok(None),
                ExecOutcome::Refused => {
                    self.exec_hash = ExecHash::Unavailable;
                    self.status("The server does not run commands; remote checksums are not available");
                    return Ok(None);
                }
            }
        }
        if self.exec_hash == ExecHash::Unknown {
            self.exec_hash = ExecHash::Unavailable;
            self.status("Neither sha256sum nor shasum runs on the server; remote checksums are not available");
        }
        Ok(None)
    }
}

#[async_trait]
impl Backend for SftpBackend {
    fn protocol(&self) -> Protocol {
        Protocol::Sftp
    }

    fn caps(&self) -> Caps {
        Caps {
            chmod: true,
            resume_download: true,
            resume_upload: true,
            rename_dirs: true,
            set_mtime: true,
            checksum: if self.check_file || self.exec_hash != ExecHash::Unavailable {
                Some(HashKind::Sha256)
            } else {
                None
            },
            empty_dirs: true,
        }
    }

    async fn home(&mut self) -> Result<String> {
        let name = self.sftp.realpath(".").await.map_err(|e| errors::sftp(e, "."))?;
        let home = name
            .files
            .first()
            .map(|f| f.filename.clone())
            .ok_or_else(|| Error::Protocol("the server did not resolve the home directory".into()))?;
        let home = if home.starts_with('/') { path::normalize(&home) } else { format!("/{home}") };
        self.status(format!("Home directory: {home}"));
        Ok(home)
    }

    async fn list(&mut self, dir: &str) -> Result<Vec<Entry>> {
        self.list_one(dir).await
    }

    async fn list_many(&mut self, dirs: &[String]) -> Vec<Result<Vec<Entry>>> {
        let this = &*self;
        futures_util::stream::iter(dirs.to_vec())
            .map(|d| async move { this.list_one(&d).await })
            .buffered(LIST_AHEAD)
            .collect()
            .await
    }

    async fn stat(&mut self, p: &str) -> Result<Entry> {
        let attrs = self.sftp.lstat(p).await.map_err(|e| errors::sftp(e, p))?.attrs;
        let mut e = entry(path::file_name(p).to_string(), &attrs, None);
        if e.is_link {
            let target = self.sftp.stat(p).await.ok().map(|a| a.attrs);
            let link = self.readlink(p).await;
            resolve_link(&mut e, target, link);
        }
        Ok(e)
    }

    async fn download(
        &mut self,
        p: &str,
        offset: u64,
        sink: &mut (dyn AsyncWrite + Send + Unpin),
        progress: ProgressFn<'_>,
    ) -> Result<u64> {
        if offset > 0 {
            self.status(format!("Downloading {p} from offset {offset}"));
        } else {
            self.status(format!("Downloading {p}"));
        }
        let handle =
            self.sftp.open(p, OpenFlags::READ, FileAttributes::empty()).await.map_err(|e| errors::sftp(e, p))?.handle;
        let plan = ReadPlan { chunk: self.tuning.read_chunk, depth: self.tuning.read_depth };
        let result = transfer::download(&self.sftp, &handle, offset, sink, progress, plan, p).await;
        let _ = self.sftp.close(handle).await;
        result
    }

    async fn upload(
        &mut self,
        p: &str,
        offset: u64,
        size: u64,
        source: &mut (dyn AsyncRead + Send + Unpin),
        progress: ProgressFn<'_>,
    ) -> Result<u64> {
        let flags = if offset == 0 {
            self.status(format!("Uploading {p} ({size} bytes)"));
            OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE
        } else {
            self.status(format!("Resuming upload of {p} at offset {offset} of {size}"));
            OpenFlags::WRITE
        };
        let handle = self.sftp.open(p, flags, FileAttributes::empty()).await.map_err(|e| errors::sftp(e, p))?.handle;
        if offset > 0 {
            let attrs = FileAttributes { size: Some(offset), ..FileAttributes::empty() };
            if let Err(e) = self.sftp.fsetstat(handle.clone(), attrs).await {
                self.status(format!("Could not cut {p} to {offset} bytes before resuming: {e}"));
            }
        }
        let plan = WritePlan { chunk: self.tuning.write_chunk, depth: self.tuning.write_depth };
        let result = transfer::upload(&self.sftp, &handle, offset, source, progress, plan, p).await;
        let closed = self.sftp.close(handle).await;
        let n = result?;
        closed.map_err(|e| errors::sftp(e, p))?;
        Ok(n)
    }

    async fn upload_resume_offset(&mut self, p: &str, total: u64) -> Result<u64> {
        let attrs = match self.sftp.stat(p).await {
            Ok(a) => a.attrs,
            Err(e) => {
                let e = errors::sftp(e, p);
                return if e.is_not_found() { Ok(0) } else { Err(e) };
            }
        };
        let size = attrs.size.unwrap_or(0);
        if kind_of(&attrs).0 != EntryKind::File || size >= total {
            return Ok(0);
        }
        let window = (self.tuning.write_chunk * self.tuning.write_depth) as u64;
        let chunk = self.tuning.write_chunk as u64;
        let offset = size.saturating_sub(window) / chunk * chunk;
        if offset < size {
            self.status(format!("{p} has {size} bytes; resuming at {offset} to rewrite the last unconfirmed writes"));
        }
        Ok(offset)
    }

    async fn mkdir(&mut self, p: &str) -> Result<()> {
        self.command(format!("mkdir {p}"));
        match self.sftp.mkdir(p, FileAttributes::empty()).await {
            Ok(_) => Ok(()),
            Err(e) if errors::is_failure(&e) && self.exists(p).await => Err(Error::AlreadyExists(p.to_string())),
            Err(e) => Err(errors::sftp(e, p)),
        }
    }

    async fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        self.command(format!("rename {from} -> {to}"));
        let result =
            if self.posix_rename { self.sftp.posix_rename(from, to).await } else { self.sftp.rename(from, to).await };
        match result {
            Ok(_) => Ok(()),
            Err(e) if errors::is_failure(&e) && self.exists(from).await && self.exists(to).await => {
                Err(Error::AlreadyExists(to.to_string()))
            }
            Err(e) => Err(errors::sftp(e, from)),
        }
    }

    async fn remove_file(&mut self, p: &str) -> Result<()> {
        self.command(format!("rm {p}"));
        self.sftp.remove(p).await.map(|_| ()).map_err(|e| errors::sftp(e, p))
    }

    async fn remove_dir(&mut self, p: &str) -> Result<()> {
        self.command(format!("rmdir {p}"));
        self.sftp.rmdir(p).await.map(|_| ()).map_err(|e| errors::sftp(e, p))
    }

    async fn chmod(&mut self, p: &str, mode: u32) -> Result<()> {
        self.command(format!("chmod {:o} {p}", mode & 0o7777));
        let attrs = FileAttributes { permissions: Some(mode & 0o7777), ..FileAttributes::empty() };
        self.sftp.setstat(p, attrs).await.map(|_| ()).map_err(|e| errors::sftp(e, p))
    }

    async fn set_mtime(&mut self, p: &str, mtime: i64) -> Result<()> {
        let mtime = mtime.clamp(0, u32::MAX as i64) as u32;
        let atime = self.sftp.stat(p).await.map_err(|e| errors::sftp(e, p))?.attrs.atime.unwrap_or(mtime);
        let attrs = FileAttributes { atime: Some(atime), mtime: Some(mtime), ..FileAttributes::empty() };
        self.sftp.setstat(p, attrs).await.map(|_| ()).map_err(|e| errors::sftp(e, p))
    }

    async fn checksum(&mut self, p: &str) -> Result<Option<Checksum>> {
        if self.check_file
            && let Some(h) = checksum::check_file(&self.sftp, p).await
        {
            return Ok(Some(Checksum::new(HashKind::Sha256, h)));
        }
        Ok(self.exec_checksum(p).await?.map(|h| Checksum::new(HashKind::Sha256, h)))
    }

    async fn close(&mut self) -> Result<()> {
        let _ = self.sftp.close_session();
        let _ = self.handle.disconnect(Disconnect::ByApplication, "", "en").await;
        self.status(format!("Disconnected from {}", self.label));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tuning_follows_server_limits() {
        let t = Tuning::new(None);
        assert_eq!((t.read_chunk, t.write_chunk), (64 * 1024, 32 * 1024));
        assert_eq!((t.read_depth, t.write_depth), (64, 64));
        let openssh =
            Limits { packet_len: Some(262144), read_len: Some(261120), write_len: Some(261120), open_handles: None };
        let t = Tuning::new(Some(openssh));
        assert_eq!((t.read_chunk, t.write_chunk), (261120, 261120));
        assert_eq!((t.read_depth, t.write_depth), (32, 32));
        let big =
            Limits { packet_len: Some(1 << 20), read_len: Some(4 << 20), write_len: Some(4 << 20), open_handles: None };
        let t = Tuning::new(Some(big));
        assert_eq!((t.read_chunk, t.write_chunk), (255 * 1024, 255 * 1024));
    }

    #[test]
    fn longnames_give_owner_and_group() {
        assert_eq!(
            owner_group("-rw-r--r--    1 alice    staff        5 Dec 22 12:00 a b"),
            Some(("alice".into(), "staff".into()))
        );
        assert_eq!(owner_group(""), None);
        assert_eq!(owner_group("file"), None);
        let attrs = FileAttributes {
            size: Some(9),
            permissions: Some(0o100644),
            mtime: Some(5),
            uid: Some(7),
            ..FileAttributes::empty()
        };
        let e = entry("f".into(), &attrs, None);
        assert_eq!(
            (e.kind, e.size, e.mode, e.modified, e.owner.as_deref()),
            (EntryKind::File, 9, Some(0o644), Some(5), Some("7"))
        );
        let dir = FileAttributes { size: Some(4096), permissions: Some(0o040755), ..FileAttributes::empty() };
        assert_eq!(entry("d".into(), &dir, None).size, 0);
        let link = FileAttributes { permissions: Some(0o120777), ..FileAttributes::empty() };
        let mut e = entry("l".into(), &link, None);
        assert!(e.is_link);
        resolve_link(&mut e, Some(dir), Some("/d".into()));
        assert_eq!((e.kind, e.link_target.as_deref()), (EntryKind::Dir, Some("/d")));
    }
}
