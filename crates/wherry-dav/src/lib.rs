mod auth;
mod checksum;
mod client;
mod endpoint;
mod props;

use std::collections::HashSet;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use reqwest::header::{
    ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, HeaderMap, HeaderValue, LOCATION,
    RANGE,
};
use reqwest::{Method, StatusCode};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use wherry_core::{
    Backend, Caps, Checksum, ConnectCtx, Entry, Error, HashKind, ProgressFn, Protocol, Result, Site, path, tls,
};

use crate::client::{Body, Conn, drain, error_chain, read_body};
use crate::props::{DAV_NS, MS_NS, Resource};

const XML: &str = "application/xml; charset=utf-8";
const MAX_XML: usize = 512 << 20;
const RECENT_TTL: Duration = Duration::from_secs(30);
const DIGEST_PREFLIGHT_AGE: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MtimeMethod {
    Unknown,
    OcLastModified,
    GetLastModified,
    Win32,
    Unsupported,
}

struct Recent {
    dir: String,
    at: Instant,
    files: HashSet<String>,
}

pub struct DavBackend {
    conn: Conn,
    protocol: Protocol,
    home: String,
    allprop: bool,
    mtime: MtimeMethod,
    prop_checksum: Option<HashKind>,
    header_checksum: Option<HashKind>,
    recent: Option<Recent>,
}

fn method(name: &str) -> Method {
    Method::from_bytes(name.as_bytes()).expect("valid method")
}

fn hash_rank(k: HashKind) -> u8 {
    match k {
        HashKind::Sha256 => 3,
        HashKind::Sha1 => 2,
        HashKind::Md5 => 1,
        HashKind::S3MultipartMd5 { .. } => 0,
    }
}

fn stronger(cur: Option<HashKind>, new: HashKind) -> Option<HashKind> {
    match cur {
        Some(c) if hash_rank(c) >= hash_rank(new) => Some(c),
        _ => Some(new),
    }
}

fn status_error(m: &Method, path: &str, target: Option<&str>, status: StatusCode) -> Error {
    let code = status.as_u16();
    let reason = status.canonical_reason().unwrap_or("");
    let creates = matches!(m.as_str(), "MKCOL" | "PUT" | "MOVE" | "COPY");
    match code {
        401 => Error::Auth(format!("{m} {path}: not authorised")),
        403 => Error::PermissionDenied(path.to_string()),
        404 | 410 => Error::NotFound(path.to_string()),
        405 if m.as_str() == "MKCOL" => Error::AlreadyExists(path.to_string()),
        405 => Error::Unsupported(format!("{m} is not allowed on {path}")),
        409 if creates => {
            let t = target.unwrap_or(path);
            Error::NotFound(format!("parent directory of {t}"))
        }
        409 => Error::NotFound(path.to_string()),
        412 if matches!(m.as_str(), "MOVE" | "COPY") => Error::AlreadyExists(target.unwrap_or(path).to_string()),
        408 => Error::Timeout(format!("{m} {path}: the server timed out the request")),
        423 => Error::Connection(format!("{m} {path}: the file is locked on the server (423)")),
        429 => Error::Connection(format!("{m} {path}: the server is rate limiting (429)")),
        501 => Error::Unsupported(format!("{m} on {path}: not implemented by the server")),
        507 => Error::Other(format!("{m} {path}: insufficient storage on the server")),
        500..=599 => Error::Connection(format!("{m} {path}: server error {code} {reason}")),
        _ => Error::Other(format!("{m} {path}: HTTP {code} {reason}")),
    }
}

pub async fn connect(site: &Site, ctx: &ConnectCtx) -> Result<Box<dyn Backend>> {
    Ok(Box::new(DavBackend::connect(site, ctx).await?))
}

impl DavBackend {
    pub async fn connect(site: &Site, ctx: &ConnectCtx) -> Result<DavBackend> {
        if !matches!(site.protocol, Protocol::WebDav | Protocol::WebDavs) {
            return Err(Error::Unsupported(format!("{} is not WebDAV", site.protocol.label())));
        }
        let conn = Conn::new(site, ctx)?;
        let home = if site.remote_dir.trim().is_empty() {
            conn.endpoint.base_path.clone()
        } else {
            path::normalize(site.remote_dir.trim())
        };
        let mut b = DavBackend {
            conn,
            protocol: site.protocol,
            home,
            allprop: false,
            mtime: MtimeMethod::Unknown,
            prop_checksum: None,
            header_checksum: None,
            recent: None,
        };
        ctx.log.status(&ctx.source, format!("Connecting to {}", b.conn.url(&b.home, true)));
        let mut asked = 0;
        loop {
            let home = b.home.clone();
            match b.propfind(&home, "0", true).await {
                Ok(_) => break,
                Err(e @ (Error::Connection(_) | Error::Timeout(_))) => {
                    if asked < 2 && tls::ask_about_rejected_cert(ctx, &b.conn.verifier).await? {
                        asked += 1;
                        continue;
                    }
                    return Err(e);
                }
                Err(e) => return Err(e),
            }
        }
        ctx.log.status(&ctx.source, format!("Connected (authentication: {})", b.conn.auth_label()));
        Ok(b)
    }

    fn observe(&mut self, rs: &[Resource]) {
        for r in rs {
            if let Some(c) = checksum::best(r.checksums.iter().cloned()) {
                self.prop_checksum = stronger(self.prop_checksum, c.kind);
            }
        }
    }

    fn observe_headers(&mut self, headers: &HeaderMap) -> Option<Checksum> {
        let c = checksum::from_headers(headers)?;
        self.header_checksum = stronger(self.header_checksum, c.kind);
        Some(c)
    }

    async fn propfind(&mut self, p: &str, depth: &'static str, dir: bool) -> Result<Vec<Resource>> {
        let m = method("PROPFIND");
        loop {
            let mut h = HeaderMap::new();
            h.insert("depth", HeaderValue::from_static(depth));
            h.insert(CONTENT_TYPE, HeaderValue::from_static(XML));
            let body = if self.allprop { props::ALLPROP_BODY } else { props::PROPFIND_BODY };
            let mut resp = self.conn.send(m.clone(), p, dir, h, Body::Bytes(body.as_bytes().to_vec())).await?;
            let status = resp.status();
            if status == StatusCode::MULTI_STATUS {
                let req_path = resp.url().path().to_string();
                let bytes = read_body(&mut resp, self.conn.timeout, MAX_XML).await?;
                let rs = props::parse_multistatus(&props::body_text(&bytes), &req_path)?;
                self.observe(&rs);
                return Ok(rs);
            }
            drain(resp, self.conn.timeout).await;
            if matches!(status.as_u16(), 400 | 422) && !self.allprop {
                self.allprop = true;
                self.conn.log.status(&self.conn.source, "Server refused the property list; using allprop");
                continue;
            }
            if status.is_success() {
                return Err(Error::Unsupported(format!(
                    "{p}: the server answered PROPFIND with {status}; it does not look like a WebDAV server"
                )));
            }
            return Err(status_error(&m, p, None, status));
        }
    }

    fn remember_listing(&mut self, dir: &str, entries: &[Entry]) {
        self.recent = Some(Recent {
            dir: path::normalize(dir),
            at: Instant::now(),
            files: entries.iter().filter(|e| e.is_file()).map(|e| e.name.clone()).collect(),
        });
    }

    fn known_file(&self, p: &str) -> bool {
        let Some(r) = &self.recent else { return false };
        r.at.elapsed() < RECENT_TTL
            && path::parent(p).as_deref() == Some(r.dir.as_str())
            && r.files.contains(path::file_name(p))
    }

    fn forget(&mut self, p: &str) {
        if let Some(r) = &mut self.recent
            && path::parent(p).as_deref() == Some(r.dir.as_str())
        {
            r.files.remove(path::file_name(p));
        }
    }

    async fn check_multistatus(&mut self, mut resp: reqwest::Response, m: &Method, p: &str) -> Result<()> {
        let bytes = read_body(&mut resp, self.conn.timeout, MAX_XML).await?;
        for (href, code) in props::statuses(&props::body_text(&bytes))? {
            if !(200..300).contains(&code) {
                let at = endpoint::href_path(&href, "/").map(|h| h.path()).unwrap_or_else(|| p.to_string());
                return Err(status_error(m, &at, None, StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY)));
            }
        }
        Ok(())
    }

    async fn delete(&mut self, p: &str, dir: bool) -> Result<()> {
        let m = Method::DELETE;
        let resp = self.conn.send(m.clone(), p, dir, HeaderMap::new(), Body::Empty).await?;
        let status = resp.status();
        if status == StatusCode::MULTI_STATUS {
            return self.check_multistatus(resp, &m, p).await;
        }
        drain(resp, self.conn.timeout).await;
        if status.is_success() { Ok(()) } else { Err(status_error(&m, p, None, status)) }
    }

    async fn try_mtime(&mut self, p: &str, mtime: i64, how: MtimeMethod) -> Result<bool> {
        let (ns, name, value) = match how {
            MtimeMethod::OcLastModified => (DAV_NS, "lastmodified", mtime.to_string()),
            MtimeMethod::GetLastModified => (DAV_NS, "getlastmodified", props::format_http_date(mtime)),
            MtimeMethod::Win32 => (MS_NS, "Win32LastModifiedTime", props::format_http_date(mtime)),
            MtimeMethod::Unknown | MtimeMethod::Unsupported => return Ok(false),
        };
        let m = method("PROPPATCH");
        let mut h = HeaderMap::new();
        h.insert(CONTENT_TYPE, HeaderValue::from_static(XML));
        let body = props::proppatch_body(ns, name, &value);
        let mut resp = self.conn.send(m, p, false, h, Body::Bytes(body.into_bytes())).await?;
        let status = resp.status();
        if status == StatusCode::MULTI_STATUS {
            let bytes = read_body(&mut resp, self.conn.timeout, MAX_XML).await?;
            let st = props::statuses(&props::body_text(&bytes))?;
            if st.is_empty() || st.iter().any(|(_, c)| !(200..300).contains(c)) {
                return Ok(false);
            }
        } else {
            drain(resp, self.conn.timeout).await;
            if status == StatusCode::NOT_FOUND {
                return Err(Error::NotFound(p.to_string()));
            }
            if !status.is_success() {
                return Ok(false);
            }
        }
        let e = self.stat(p).await?;
        Ok(e.modified == Some(mtime))
    }

    async fn head_checksum(&mut self, p: &str) -> Result<Option<Checksum>> {
        let mut h = HeaderMap::new();
        h.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
        h.insert("want-repr-digest", HeaderValue::from_static("sha-256=10, sha=3, md5=1"));
        h.insert("want-digest", HeaderValue::from_static("SHA-256;q=1, SHA;q=0.5, MD5;q=0.3"));
        let resp = self.conn.send(Method::HEAD, p, false, h, Body::Empty).await?;
        let status = resp.status();
        let headers = resp.headers().clone();
        drain(resp, self.conn.timeout).await;
        if !status.is_success() {
            if status == StatusCode::NOT_FOUND {
                return Err(Error::NotFound(p.to_string()));
            }
            return Ok(None);
        }
        Ok(self.observe_headers(&headers))
    }
}

fn parse_content_range(v: &str) -> Option<(u64, Option<u64>)> {
    let rest = v.trim().strip_prefix("bytes")?.trim();
    let (range, total) = rest.split_once('/')?;
    let total = total.trim().parse().ok();
    if range.trim() == "*" {
        return Some((u64::MAX, total));
    }
    let (start, _) = range.split_once('-')?;
    Some((start.trim().parse().ok()?, total))
}

#[async_trait]
impl Backend for DavBackend {
    fn protocol(&self) -> Protocol {
        self.protocol
    }

    fn caps(&self) -> Caps {
        let checksum = match (self.prop_checksum, self.header_checksum) {
            (Some(a), Some(b)) => Some(if hash_rank(a) >= hash_rank(b) { a } else { b }),
            (a, b) => a.or(b),
        };
        Caps {
            chmod: false,
            resume_download: true,
            resume_upload: false,
            rename_dirs: true,
            set_mtime: self.mtime != MtimeMethod::Unsupported,
            checksum,
            empty_dirs: true,
        }
    }

    async fn home(&mut self) -> Result<String> {
        Ok(self.home.clone())
    }

    async fn list(&mut self, p: &str) -> Result<Vec<Entry>> {
        let rs = self.propfind(p, "1", true).await?;
        let listing = props::split_listing(rs, p);
        if let Some(t) = &listing.this
            && !t.is_dir()
        {
            return Err(Error::Other(format!("{p} is not a directory")));
        }
        for s in &listing.skipped {
            self.conn.log.status(&self.conn.source, format!("Skipped an entry with an unsafe name: {s:?}"));
        }
        let entries: Vec<Entry> =
            listing.children.iter().filter_map(|r| r.href.name().map(|n| r.to_entry(n.to_string()))).collect();
        self.remember_listing(p, &entries);
        Ok(entries)
    }

    async fn stat(&mut self, p: &str) -> Result<Entry> {
        let rs = self.propfind(p, "0", false).await?;
        let target = props::path_segments(p);
        let r = rs
            .iter()
            .find(|r| r.href.segments == target)
            .or_else(|| rs.iter().find(|r| r.ok))
            .or_else(|| rs.first())
            .ok_or_else(|| Error::NotFound(p.to_string()))?;
        if !r.ok {
            let code = r.status.and_then(|c| StatusCode::from_u16(c).ok()).unwrap_or(StatusCode::NOT_FOUND);
            return Err(status_error(&method("PROPFIND"), p, None, code));
        }
        Ok(r.to_entry(path::file_name(p).to_string()))
    }

    async fn download(
        &mut self,
        p: &str,
        offset: u64,
        sink: &mut (dyn AsyncWrite + Send + Unpin),
        progress: ProgressFn<'_>,
    ) -> Result<u64> {
        let mut h = HeaderMap::new();
        h.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
        h.insert("want-repr-digest", HeaderValue::from_static("sha-256=10, sha=3, md5=1"));
        if offset > 0 {
            h.insert(RANGE, HeaderValue::from_str(&format!("bytes={offset}-")).expect("ascii"));
        }
        let mut resp = self.conn.send(Method::GET, p, false, h, Body::Empty).await?;
        let status = resp.status();
        let mut skip = 0u64;
        match status.as_u16() {
            206 => {
                let cr = resp.headers().get(CONTENT_RANGE).and_then(|v| v.to_str().ok()).and_then(parse_content_range);
                match cr {
                    Some((start, _)) if start == offset => {}
                    other => {
                        drain(resp, self.conn.timeout).await;
                        return Err(Error::Protocol(format!(
                            "GET {p}: asked for bytes from {offset}, the server sent range {:?}",
                            other.map(|o| o.0)
                        )));
                    }
                }
            }
            200 => {
                if offset > 0 {
                    self.conn.log.status(
                        &self.conn.source,
                        format!("The server ignored the Range request; skipping the first {offset} bytes"),
                    );
                    skip = offset;
                }
            }
            416 if offset > 0 => {
                let total =
                    resp.headers().get(CONTENT_RANGE).and_then(|v| v.to_str().ok()).and_then(parse_content_range);
                drain(resp, self.conn.timeout).await;
                let size = match total {
                    Some((_, Some(t))) => t,
                    _ => self.stat(p).await?.size,
                };
                if size == offset {
                    return Ok(0);
                }
                return Err(Error::Other(format!(
                    "cannot resume {p} at byte {offset}: the remote file has {size} bytes"
                )));
            }
            _ => {
                drain(resp, self.conn.timeout).await;
                return Err(status_error(&Method::GET, p, None, status));
            }
        }
        if let Some(enc) = resp.headers().get(CONTENT_ENCODING).and_then(|v| v.to_str().ok())
            && !enc.trim().eq_ignore_ascii_case("identity")
            && !enc.trim().is_empty()
        {
            let enc = enc.to_string();
            drain(resp, self.conn.timeout).await;
            return Err(Error::Unsupported(format!("GET {p}: the server sent {enc}-encoded data")));
        }
        let headers = resp.headers().clone();
        self.observe_headers(&headers);
        let mut written = 0u64;
        loop {
            let chunk = match tokio::time::timeout(self.conn.timeout, resp.chunk()).await {
                Ok(Ok(Some(c))) => c,
                Ok(Ok(None)) => break,
                Ok(Err(e)) => return Err(Error::Connection(format!("GET {p}: {}", error_chain(&e)))),
                Err(_) => {
                    return Err(Error::Timeout(format!("GET {p}: no data for {} s", self.conn.timeout.as_secs())));
                }
            };
            let mut data = &chunk[..];
            if skip > 0 {
                let n = (skip.min(data.len() as u64)) as usize;
                skip -= n as u64;
                data = &data[n..];
                if data.is_empty() {
                    continue;
                }
            }
            sink.write_all(data).await?;
            written += data.len() as u64;
            progress(data.len() as u64);
        }
        if skip > 0 {
            return Err(Error::Other(format!("{p} is shorter than the {offset} bytes already downloaded")));
        }
        sink.flush().await?;
        Ok(written)
    }

    async fn upload(
        &mut self,
        p: &str,
        offset: u64,
        size: u64,
        source: &mut (dyn AsyncRead + Send + Unpin),
        progress: ProgressFn<'_>,
    ) -> Result<u64> {
        if offset > 0 {
            return Err(Error::Unsupported("resuming an upload over WebDAV".into()));
        }
        if self.conn.digest_nonce_age().is_some_and(|a| a > DIGEST_PREFLIGHT_AGE) {
            let parent = path::parent(p).unwrap_or_else(|| "/".to_string());
            self.propfind(&parent, "0", true).await?;
            self.conn.digest_touch();
        }
        let url = reqwest::Url::parse(&self.conn.url(p, false)).map_err(|e| Error::Other(e.to_string()))?;
        let (tx, rx) = tokio::sync::mpsc::channel::<std::result::Result<Vec<u8>, std::io::Error>>(4);
        let stream = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|item| (item, rx)) });
        let rb = self
            .conn
            .request(&Method::PUT, &url)
            .header(CONTENT_LENGTH, size)
            .header(CONTENT_TYPE, "application/octet-stream")
            .header("want-repr-digest", "sha-256=10, sha=3, md5=1")
            .body(reqwest::Body::wrap_stream(stream));
        self.conn.log_command(&Method::PUT, p, &format!(" ({size} bytes)"));
        let timeout = self.conn.timeout;
        let path_owned = p.to_string();
        let feed = async move {
            let mut sent = 0u64;
            let mut buf = vec![0u8; 256 * 1024];
            while sent < size {
                let want = (buf.len() as u64).min(size - sent) as usize;
                let n = match source.read(&mut buf[..want]).await {
                    Ok(n) => n,
                    Err(e) => {
                        let _ = tx.try_send(Err(std::io::Error::new(e.kind(), "reading the local file failed")));
                        return Err(Error::Io(e));
                    }
                };
                if n == 0 {
                    let msg = format!("the local file ended after {sent} of {size} bytes");
                    let _ = tx.try_send(Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, msg.clone())));
                    return Err(Error::Io(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, msg)));
                }
                match tokio::time::timeout(timeout, tx.send(Ok(buf[..n].to_vec()))).await {
                    Ok(Ok(())) => {}
                    Ok(Err(_)) => return Ok(sent),
                    Err(_) => {
                        return Err(Error::Timeout(format!(
                            "PUT {path_owned}: the server stopped accepting data for {} s",
                            timeout.as_secs()
                        )));
                    }
                }
                sent += n as u64;
                progress(n as u64);
            }
            Ok(sent)
        };
        let mut send = Box::pin(rb.send());
        let mut feed = Box::pin(feed);
        let mut fed: Option<Result<u64>> = None;
        let finish_wait = timeout.saturating_mul(15).max(Duration::from_secs(60));
        let resp = loop {
            if fed.is_none() {
                tokio::select! {
                    r = &mut send => break r,
                    f = &mut feed => fed = Some(f),
                }
            } else {
                let wait = if matches!(fed, Some(Ok(_))) { finish_wait } else { timeout };
                match tokio::time::timeout(wait, &mut send).await {
                    Ok(r) => break r,
                    Err(_) => {
                        if let Some(Err(e)) = fed.take() {
                            return Err(e);
                        }
                        return Err(Error::Timeout(format!(
                            "PUT {p}: no answer {} s after the upload finished",
                            wait.as_secs()
                        )));
                    }
                }
            }
        };
        drop(feed);
        if let Some(Err(e)) = fed {
            return Err(e);
        }
        let resp = resp.map_err(|e| self.conn.map_send_error(e, &Method::PUT, p))?;
        let status = resp.status();
        self.conn.log_status(status);
        let headers = resp.headers().clone();
        drain(resp, self.conn.timeout).await;
        if status == StatusCode::UNAUTHORIZED {
            if self.conn.handle_unauthorized(&headers).await? {
                return Err(Error::Io(std::io::Error::new(
                    std::io::ErrorKind::Interrupted,
                    "the server asked for credentials during the upload; it will be sent again",
                )));
            }
            return Err(self.conn.auth_failed());
        }
        if status.is_redirection() {
            let loc = headers.get(LOCATION).and_then(|v| v.to_str().ok()).unwrap_or("?").to_string();
            return Err(Error::Other(format!("the server redirected the upload of {p} to {loc}")));
        }
        if !status.is_success() {
            return Err(status_error(&Method::PUT, p, None, status));
        }
        match fed {
            Some(Ok(n)) if n == size => {}
            _ => return Err(Error::Protocol(format!("PUT {p}: the server answered before the upload was complete"))),
        }
        self.observe_headers(&headers);
        if let Some(r) = &mut self.recent
            && path::parent(p).as_deref() == Some(r.dir.as_str())
        {
            r.files.insert(path::file_name(p).to_string());
        }
        Ok(size)
    }

    async fn mkdir(&mut self, p: &str) -> Result<()> {
        let m = method("MKCOL");
        let resp = self.conn.send(m.clone(), p, true, HeaderMap::new(), Body::Empty).await?;
        let status = resp.status();
        drain(resp, self.conn.timeout).await;
        self.forget(p);
        if status.is_success() { Ok(()) } else { Err(status_error(&m, p, None, status)) }
    }

    async fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        let dir = self.stat(from).await?.is_dir();
        let m = method("MOVE");
        let mut h = HeaderMap::new();
        let dest = self.conn.url(to, dir);
        h.insert("destination", HeaderValue::from_str(&dest).map_err(|e| Error::Other(e.to_string()))?);
        h.insert("overwrite", HeaderValue::from_static("F"));
        let resp = self.conn.send(m.clone(), from, dir, h, Body::Empty).await?;
        let status = resp.status();
        self.forget(from);
        self.forget(to);
        if status == StatusCode::MULTI_STATUS {
            return self.check_multistatus(resp, &m, from).await;
        }
        drain(resp, self.conn.timeout).await;
        if status.is_success() { Ok(()) } else { Err(status_error(&m, from, Some(to), status)) }
    }

    async fn remove_file(&mut self, p: &str) -> Result<()> {
        if !self.known_file(p) {
            let e = self.stat(p).await?;
            if e.is_dir() {
                return Err(Error::Other(format!("{p} is a directory")));
            }
        }
        self.delete(p, false).await?;
        self.forget(p);
        Ok(())
    }

    async fn remove_dir(&mut self, p: &str) -> Result<()> {
        if path::normalize(p) == "/" {
            return Err(Error::PermissionDenied("refusing to delete the server root".into()));
        }
        let rs = self.propfind(p, "1", true).await?;
        let listing = props::split_listing(rs, p);
        if let Some(t) = &listing.this
            && !t.is_dir()
        {
            return Err(Error::Other(format!("{p} is not a directory")));
        }
        if !listing.children.is_empty() || !listing.skipped.is_empty() {
            return Err(Error::Other(format!("directory not empty: {p}")));
        }
        self.delete(p, true).await
    }

    async fn set_mtime(&mut self, p: &str, mtime: i64) -> Result<()> {
        let candidates: Vec<MtimeMethod> = match self.mtime {
            MtimeMethod::Unsupported => {
                return Err(Error::Unsupported("setting modification times on this WebDAV server".into()));
            }
            MtimeMethod::Unknown => vec![MtimeMethod::OcLastModified, MtimeMethod::GetLastModified, MtimeMethod::Win32],
            known => vec![known],
        };
        for how in candidates {
            match self.try_mtime(p, mtime, how).await {
                Ok(true) => {
                    if self.mtime != how {
                        self.conn.log.status(&self.conn.source, format!("Modification times are set with {how:?}"));
                    }
                    self.mtime = how;
                    return Ok(());
                }
                Ok(false) => {}
                Err(e @ (Error::NotFound(_) | Error::Auth(_) | Error::Connection(_) | Error::Timeout(_))) => {
                    return Err(e);
                }
                Err(_) => {}
            }
        }
        if self.mtime == MtimeMethod::Unknown {
            self.mtime = MtimeMethod::Unsupported;
            self.conn.log.status(&self.conn.source, "The server does not let clients set modification times");
        }
        Err(Error::Unsupported(format!("setting the modification time of {p}")))
    }

    async fn checksum(&mut self, p: &str) -> Result<Option<Checksum>> {
        if self.prop_checksum.is_some() || self.header_checksum.is_none() {
            let rs = self.propfind(p, "0", false).await?;
            let target = props::path_segments(p);
            let r = rs.iter().find(|r| r.ok && r.href.segments == target).or_else(|| rs.iter().find(|r| r.ok));
            if let Some(c) = r.and_then(|r| checksum::best(r.checksums.iter().cloned())) {
                return Ok(Some(c));
            }
        }
        if self.header_checksum.is_some() {
            return self.head_checksum(p).await;
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_range() {
        assert_eq!(parse_content_range("bytes 100-199/1000"), Some((100, Some(1000))));
        assert_eq!(parse_content_range("bytes 5-9/*"), Some((5, None)));
        assert_eq!(parse_content_range("bytes */77"), Some((u64::MAX, Some(77))));
        assert_eq!(parse_content_range("items 1-2/3"), None);
    }

    #[test]
    fn status_mapping() {
        let mk = method("MKCOL");
        let mv = method("MOVE");
        assert!(matches!(status_error(&mk, "/a", None, StatusCode::METHOD_NOT_ALLOWED), Error::AlreadyExists(_)));
        assert!(
            matches!(status_error(&mk, "/a/b", None, StatusCode::CONFLICT), Error::NotFound(m) if m.contains("parent"))
        );
        assert!(
            matches!(status_error(&mv, "/a", Some("/b"), StatusCode::PRECONDITION_FAILED), Error::AlreadyExists(t) if t == "/b")
        );
        assert!(matches!(status_error(&Method::GET, "/a", None, StatusCode::FORBIDDEN), Error::PermissionDenied(_)));
        assert!(matches!(status_error(&Method::GET, "/a", None, StatusCode::NOT_FOUND), Error::NotFound(_)));
        assert!(status_error(&Method::GET, "/a", None, StatusCode::SERVICE_UNAVAILABLE).needs_new_connection());
        assert!(status_error(&Method::GET, "/a", None, StatusCode::BAD_GATEWAY).is_retryable());
        assert!(!status_error(&Method::PUT, "/a", None, StatusCode::INSUFFICIENT_STORAGE).is_retryable());
        assert!(status_error(&Method::PUT, "/a", None, StatusCode::LOCKED).is_retryable());
        assert!(matches!(status_error(&Method::GET, "/a", None, StatusCode::UNAUTHORIZED), Error::Auth(_)));
    }
}
