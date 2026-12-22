use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use reqwest::Method;
use reqwest::header::HeaderMap;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use wherry_core::{
    AuthKind, Backend, Caps, Checksum, ConnectCtx, Entry, EntryKind, Error, HashKind, ProgressFn, Protocol, Result,
    Site, path,
};

use crate::client::{Client, Credentials, Req, header_str, transport_error};
use crate::endpoint::{DEFAULT_REGION, Endpoint};
use crate::time;
use crate::xml;

pub const MIB: u64 = 1 << 20;
pub const MAX_PARTS: u64 = 10_000;
pub const MIN_PART_SIZE: u64 = 5 * MIB;
pub const MAX_PART_SIZE: u64 = 5 * 1024 * MIB;
pub const PART_SIZE_META: &str = "x-amz-meta-wherry-part-size";

#[derive(Clone, Debug)]
pub struct S3Options {
    pub multipart_threshold: u64,
    pub min_part_size: u64,
    pub copy_part_threshold: u64,
}

impl Default for S3Options {
    fn default() -> Self {
        S3Options { multipart_threshold: 16 * MIB, min_part_size: 8 * MIB, copy_part_threshold: MAX_PART_SIZE }
    }
}

pub fn part_size_for(total: u64, min_part: u64) -> u64 {
    let needed = total.div_ceil(MAX_PARTS).div_ceil(MIB) * MIB;
    needed.max(min_part).max(1)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartInfo {
    pub number: u32,
    pub etag: String,
    pub size: u64,
}

#[derive(Clone, Debug)]
pub struct UploadInfo {
    pub key: String,
    pub upload_id: String,
    pub initiated: String,
}

#[derive(Clone, Debug)]
struct Pending {
    bucket: String,
    key: String,
    upload_id: String,
    total: u64,
    parts: Vec<PartInfo>,
}

impl Pending {
    fn offset(&self) -> u64 {
        self.parts.iter().map(|p| p.size).sum()
    }
}

#[derive(Clone, Debug, Default)]
pub struct HeadInfo {
    pub size: u64,
    pub modified: Option<i64>,
    pub etag: String,
    pub part_size: Option<u64>,
    pub encryption: Option<String>,
    pub customer_key: bool,
    pub copy_headers: Vec<(String, String)>,
}

fn split(p: &str) -> (Option<String>, Option<String>) {
    let mut parts = path::components(p).into_iter();
    let bucket = parts.next();
    let rest: Vec<String> = parts.collect();
    let key = if rest.is_empty() { None } else { Some(rest.join("/")) };
    (bucket, key)
}

fn object(p: &str) -> Result<(String, String)> {
    match split(p) {
        (Some(b), Some(k)) => Ok((b, k)),
        (Some(_), None) => Err(Error::Unsupported(format!("{p} is a bucket, not an object"))),
        _ => Err(Error::Unsupported("the root of an S3 account holds only buckets".into())),
    }
}

fn parse_u64(s: Option<&str>) -> u64 {
    s.and_then(|v| v.trim().parse().ok()).unwrap_or(0)
}

fn guess_content_type(key: &str) -> &'static str {
    let ext = key.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "json" => "application/json",
        "txt" | "log" | "md" => "text/plain",
        "csv" => "text/csv",
        "xml" => "application/xml",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "gz" | "tgz" => "application/gzip",
        "wasm" => "application/wasm",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}

fn is_fatal(e: &Error) -> bool {
    matches!(
        e,
        Error::Auth(_)
            | Error::Connection(_)
            | Error::Timeout(_)
            | Error::CertRejected(_)
            | Error::HostKeyRejected(_)
            | Error::Cancelled
            | Error::Protocol(_)
    )
}

async fn read_up_to(source: &mut (dyn AsyncRead + Send + Unpin), want: u64) -> Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(want.min(64 * 1024 * 1024) as usize);
    (&mut *source).take(want).read_to_end(&mut buf).await?;
    Ok(buf)
}

pub struct S3Backend {
    client: Client,
    opts: S3Options,
    home: String,
    pending: Option<Pending>,
}

impl S3Backend {
    pub async fn connect(site: &Site, ctx: &ConnectCtx, opts: S3Options) -> Result<S3Backend> {
        let endpoint = Endpoint::from_site(site)?;
        let region = endpoint.region_for_site(&site.s3_region);
        let access_key = site.user.trim().to_string();
        let creds = match site.auth {
            AuthKind::Anonymous => None,
            _ if access_key.is_empty() => None,
            AuthKind::Ask if site.secret.is_none() => {
                let secret = ctx
                    .prompter
                    .secret(&site.display_name(), &format!("Secret access key for {access_key}"))
                    .await
                    .ok_or_else(|| Error::Auth("no secret access key given".into()))?;
                Some(Credentials { access_key, secret })
            }
            _ => Some(Credentials { access_key, secret: site.secret_str().unwrap_or("").to_string() }),
        };
        let home = if site.remote_dir.trim().is_empty() { "/".to_string() } else { path::normalize(&site.remote_dir) };
        ctx.log.status(
            &ctx.source,
            format!(
                "Connecting to {}://{}:{} (S3, region {region}{})",
                endpoint.scheme(),
                endpoint.host,
                endpoint.effective_port(),
                if creds.is_none() { ", anonymous" } else { "" }
            ),
        );
        let client = Client::new(endpoint, site.s3_url_style, creds, region, ctx.clone())?;
        let mut backend = S3Backend { client, opts, home, pending: None };
        backend.probe().await?;
        Ok(backend)
    }

    async fn probe(&mut self) -> Result<()> {
        match self.client.send_xml(&Req::new(Method::GET)).await {
            Ok(_) => {
                self.status("Connected; the bucket list is readable");
                return Ok(());
            }
            Err(e) if is_fatal(&e) => return Err(e),
            Err(e) => self.status(format!("Bucket list not available: {e}")),
        }
        if let (Some(bucket), _) = split(&self.home) {
            let req = Req::new(Method::GET).bucket(&bucket).query("list-type", "2").query("max-keys", "1");
            match self.client.send_xml(&req).await {
                Ok(_) => self.status(format!("Connected; bucket {bucket} is readable")),
                Err(e) if is_fatal(&e) => return Err(e),
                Err(e) => self.status(format!("Bucket {bucket} not readable: {e}")),
            }
        } else {
            self.status("Connected");
        }
        Ok(())
    }

    fn status(&self, text: impl Into<String>) {
        self.client.ctx.log.status(&self.client.ctx.source, text);
    }

    pub fn options(&self) -> &S3Options {
        &self.opts
    }

    pub fn region(&self) -> &str {
        &self.client.region
    }

    pub fn bucket_region(&self, bucket: &str) -> String {
        self.client.bucket_region(Some(bucket))
    }

    pub async fn put_bucket_policy(&mut self, bucket: &str, policy_json: &str) -> Result<()> {
        let req = Req::new(Method::PUT)
            .bucket(bucket)
            .query("policy", "")
            .header("content-type", "application/json")
            .body(Bytes::from(policy_json.as_bytes().to_vec()));
        self.client.send_empty(&req).await.map(|_| ())
    }

    pub async fn head_object(&mut self, bucket: &str, key: &str) -> Result<HeadInfo> {
        let headers = self.client.send_empty(&Req::new(Method::HEAD).bucket(bucket).key(key)).await?;
        Ok(head_info(&headers))
    }

    pub async fn list_uploads(&mut self, bucket: &str, key: &str) -> Result<Vec<UploadInfo>> {
        let mut out = Vec::new();
        let mut markers: Option<(String, String)> = None;
        loop {
            let mut req = Req::new(Method::GET)
                .bucket(bucket)
                .query("uploads", "")
                .query("prefix", key)
                .query("encoding-type", "url");
            if let Some((k, u)) = &markers {
                req = req.query("key-marker", k.clone()).query("upload-id-marker", u.clone());
            }
            let doc = self.client.send_xml(&req).await?;
            let encoded = doc.text_of("EncodingType").is_some_and(|e| e.eq_ignore_ascii_case("url"));
            let dec = |s: &str| if encoded { xml::url_decode(s) } else { s.to_string() };
            for u in doc.children("Upload") {
                let k = dec(u.text_of("Key").unwrap_or(""));
                if k != key {
                    continue;
                }
                out.push(UploadInfo {
                    key: k,
                    upload_id: u.text_of("UploadId").unwrap_or("").to_string(),
                    initiated: u.text_of("Initiated").unwrap_or("").to_string(),
                });
            }
            let truncated = doc.text_of("IsTruncated").is_some_and(|t| t.trim() == "true");
            let next_key = doc.text_of("NextKeyMarker").map(&dec).unwrap_or_default();
            let next_id = doc.text_of("NextUploadIdMarker").unwrap_or("").to_string();
            if !truncated || (next_key.is_empty() && next_id.is_empty()) {
                break;
            }
            markers = Some((next_key, next_id));
        }
        out.sort_by(|a, b| b.initiated.cmp(&a.initiated));
        Ok(out)
    }

    pub async fn list_parts(&mut self, bucket: &str, key: &str, upload_id: &str) -> Result<Vec<PartInfo>> {
        let mut out = Vec::new();
        let mut marker: Option<String> = None;
        loop {
            let mut req = Req::new(Method::GET).bucket(bucket).key(key).query("uploadId", upload_id);
            if let Some(m) = &marker {
                req = req.query("part-number-marker", m.clone());
            }
            let doc = self.client.send_xml(&req).await?;
            for p in doc.children("Part") {
                out.push(PartInfo {
                    number: parse_u64(p.text_of("PartNumber")) as u32,
                    etag: p.text_of("ETag").unwrap_or("").to_string(),
                    size: parse_u64(p.text_of("Size")),
                });
            }
            let truncated = doc.text_of("IsTruncated").is_some_and(|t| t.trim() == "true");
            let next = doc.text_of("NextPartNumberMarker").unwrap_or("").trim().to_string();
            if !truncated || next.is_empty() || marker.as_deref() == Some(next.as_str()) {
                break;
            }
            marker = Some(next);
        }
        out.sort_by_key(|p| p.number);
        Ok(out)
    }

    pub async fn abort_upload(&mut self, bucket: &str, key: &str, upload_id: &str) -> Result<()> {
        let req = Req::new(Method::DELETE).bucket(bucket).key(key).query("uploadId", upload_id);
        match self.client.send_empty(&req).await {
            Ok(_) => Ok(()),
            Err(e) if e.is_not_found() => Ok(()),
            Err(e) => Err(e),
        }
    }

    async fn abort_stale(&mut self, bucket: &str, key: &str) {
        let uploads = match self.list_uploads(bucket, key).await {
            Ok(u) => u,
            Err(e) => {
                self.status(format!("Cannot list unfinished uploads of {key}: {e}"));
                return;
            }
        };
        for u in uploads {
            self.status(format!("Aborting unfinished upload {} of {key}", u.upload_id));
            if let Err(e) = self.abort_upload(bucket, key, &u.upload_id).await {
                self.status(format!("Cannot abort upload {}: {e}", u.upload_id));
            }
        }
    }

    async fn find_resumable(&mut self, bucket: &str, key: &str, total: u64) -> Result<Option<Pending>> {
        let part_size = part_size_for(total, self.opts.min_part_size);
        for u in self.list_uploads(bucket, key).await? {
            let parts = self.list_parts(bucket, key, &u.upload_id).await?;
            let Some(first) = parts.first() else { continue };
            if first.size != part_size && !(first.size == total && total <= part_size) {
                continue;
            }
            let mut kept = Vec::new();
            let mut offset = 0u64;
            for (i, p) in parts.iter().enumerate() {
                let remaining = total - offset;
                let full = p.size == part_size && remaining > part_size;
                let last = p.size == remaining && remaining <= part_size;
                if p.number as usize != i + 1 || !(full || last) {
                    break;
                }
                offset += p.size;
                kept.push(p.clone());
                if last {
                    break;
                }
            }
            return Ok(Some(Pending {
                bucket: bucket.to_string(),
                key: key.to_string(),
                upload_id: u.upload_id,
                total,
                parts: kept,
            }));
        }
        Ok(None)
    }

    async fn create_upload(
        &mut self,
        bucket: &str,
        key: &str,
        part_size: u64,
        extra: &[(String, String)],
    ) -> Result<String> {
        let mut req = Req::new(Method::POST).bucket(bucket).key(key).query("uploads", "").not_idempotent();
        let mut has_type = false;
        for (k, v) in extra {
            has_type |= k == "content-type";
            req = req.header(k, v.clone());
        }
        if !has_type {
            req = req.header("content-type", guess_content_type(key));
        }
        req = req.header(PART_SIZE_META, part_size.to_string());
        let doc = self.client.send_xml(&req).await?;
        doc.text_of("UploadId")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error::Protocol("CreateMultipartUpload returned no UploadId".into()))
    }

    async fn complete_upload(
        &mut self,
        bucket: &str,
        key: &str,
        upload_id: &str,
        parts: &[PartInfo],
    ) -> Result<String> {
        let mut body = String::from("<CompleteMultipartUpload xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">");
        for p in parts {
            body.push_str(&format!(
                "<Part><PartNumber>{}</PartNumber><ETag>{}</ETag></Part>",
                p.number,
                xml::escape(&p.etag)
            ));
        }
        body.push_str("</CompleteMultipartUpload>");
        let req = Req::new(Method::POST)
            .bucket(bucket)
            .key(key)
            .query("uploadId", upload_id)
            .header("content-type", "application/xml")
            .body(Bytes::from(body.into_bytes()))
            .not_idempotent();
        let doc = self.client.send_xml(&req).await?;
        Ok(doc.text_of("ETag").unwrap_or("").to_string())
    }

    async fn send_tracked(&mut self, req: Req, progress: ProgressFn<'_>) -> Result<HeaderMap> {
        let len = req.body.len() as u64;
        let counter = Arc::new(AtomicU64::new(0));
        let req = req.progress(counter.clone());
        let mut reported = 0u64;
        let result = {
            let fut = self.client.send_empty(&req);
            tokio::pin!(fut);
            let mut tick = tokio::time::interval(Duration::from_millis(100));
            loop {
                tokio::select! {
                    r = &mut fut => break r,
                    _ = tick.tick() => {
                        let now = counter.load(Ordering::SeqCst).min(len);
                        if now > reported {
                            progress(now - reported);
                            reported = now;
                        }
                    }
                }
            }
        };
        if result.is_ok() && len > reported {
            progress(len - reported);
        }
        result
    }

    async fn put_single(
        &mut self,
        bucket: &str,
        key: &str,
        size: u64,
        source: &mut (dyn AsyncRead + Send + Unpin),
        progress: ProgressFn<'_>,
    ) -> Result<u64> {
        let data = read_up_to(source, size).await?;
        let n = data.len() as u64;
        let req = Req::new(Method::PUT)
            .bucket(bucket)
            .key(key)
            .header("content-type", guess_content_type(key))
            .body(Bytes::from(data));
        self.send_tracked(req, progress).await?;
        Ok(n)
    }

    async fn put_multipart(
        &mut self,
        bucket: &str,
        key: &str,
        offset: u64,
        size: u64,
        source: &mut (dyn AsyncRead + Send + Unpin),
        progress: ProgressFn<'_>,
    ) -> Result<u64> {
        let part_size = part_size_for(size, self.opts.min_part_size);
        let (upload_id, mut parts) = if offset == 0 {
            self.pending = None;
            self.abort_stale(bucket, key).await;
            let id = self.create_upload(bucket, key, part_size, &[]).await?;
            self.status(format!("Started multipart upload of {key}: {part_size} bytes per part"));
            (id, Vec::new())
        } else {
            let pending = match self.pending.take() {
                Some(p) if p.bucket == bucket && p.key == key && p.total == size => Some(p),
                _ => self.find_resumable(bucket, key, size).await?,
            };
            let Some(p) = pending else {
                return Err(Error::Other(format!("no unfinished multipart upload of {key} to continue")));
            };
            if p.offset() != offset {
                return Err(Error::Other(format!(
                    "cannot continue the upload of {key} at byte {offset}: the server has {} bytes in finished parts",
                    p.offset()
                )));
            }
            self.status(format!("Continuing multipart upload {} of {key} at byte {offset}", p.upload_id));
            (p.upload_id, p.parts)
        };
        let mut sent = offset;
        while sent < size {
            let want = part_size.min(size - sent);
            let data = read_up_to(source, want).await?;
            if data.is_empty() {
                break;
            }
            let n = data.len() as u64;
            let number = parts.len() as u32 + 1;
            let req = Req::new(Method::PUT)
                .bucket(bucket)
                .key(key)
                .query("partNumber", number.to_string())
                .query("uploadId", upload_id.clone())
                .body(Bytes::from(data));
            let headers = self.send_tracked(req, &mut *progress).await?;
            let etag = header_str(&headers, "etag").unwrap_or("").to_string();
            if etag.is_empty() {
                return Err(Error::Protocol(format!("part {number} of {key} was stored without an ETag")));
            }
            parts.push(PartInfo { number, etag, size: n });
            sent += n;
            if n < want {
                break;
            }
        }
        if parts.is_empty() {
            return Err(Error::Other(format!("nothing to upload for {key}")));
        }
        self.complete_upload(bucket, key, &upload_id, &parts).await?;
        self.status(format!("Completed multipart upload of {key} in {} parts", parts.len()));
        Ok(sent - offset)
    }

    async fn list_buckets(&mut self) -> Result<Vec<Entry>> {
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let mut req = Req::new(Method::GET);
            if let Some(t) = &token {
                req = req.query("continuation-token", t.clone());
            }
            let doc = self.client.send_xml(&req).await?;
            if let Some(buckets) = doc.child("Buckets") {
                for b in buckets.children("Bucket") {
                    let name = b.text_of("Name").unwrap_or("").to_string();
                    if name.is_empty() {
                        continue;
                    }
                    let mut e = Entry::new(name, EntryKind::Dir, 0);
                    e.modified = b.text_of("CreationDate").and_then(time::parse_iso8601);
                    out.push(e);
                }
            }
            token = doc.text_of("ContinuationToken").map(str::trim).filter(|t| !t.is_empty()).map(str::to_string);
            if token.is_none() {
                break;
            }
        }
        Ok(out)
    }

    async fn list_prefix(&mut self, bucket: &str, prefix: &str, shown: &str) -> Result<Vec<Entry>> {
        let mut out = Vec::new();
        let mut marker_seen = false;
        let mut token: Option<String> = None;
        loop {
            let mut req = Req::new(Method::GET)
                .bucket(bucket)
                .query("list-type", "2")
                .query("delimiter", "/")
                .query("encoding-type", "url")
                .query("prefix", prefix);
            if let Some(t) = &token {
                req = req.query("continuation-token", t.clone());
            }
            let doc = self.client.send_xml(&req).await?;
            let encoded = doc.text_of("EncodingType").is_some_and(|e| e.eq_ignore_ascii_case("url"));
            let dec = |s: &str| if encoded { xml::url_decode(s) } else { s.to_string() };
            for cp in doc.children("CommonPrefixes") {
                let p = dec(cp.text_of("Prefix").unwrap_or(""));
                let Some(rest) = p.strip_prefix(prefix) else { continue };
                let name = rest.strip_suffix('/').unwrap_or(rest);
                if name.is_empty() || name == "." || name == ".." || name.contains('/') {
                    continue;
                }
                out.push(Entry::new(name, EntryKind::Dir, 0));
            }
            for c in doc.children("Contents") {
                let key = dec(c.text_of("Key").unwrap_or(""));
                if key == prefix {
                    marker_seen = true;
                    continue;
                }
                let Some(name) = key.strip_prefix(prefix) else { continue };
                if name.is_empty() || name == "." || name == ".." || name.contains('/') {
                    continue;
                }
                let mut e = Entry::new(name, EntryKind::File, parse_u64(c.text_of("Size")));
                e.modified = c.text_of("LastModified").and_then(time::parse_iso8601);
                out.push(e);
            }
            let truncated = doc.text_of("IsTruncated").is_some_and(|t| t.trim() == "true");
            token = doc.text_of("NextContinuationToken").map(str::trim).filter(|t| !t.is_empty()).map(str::to_string);
            if !truncated || token.is_none() {
                break;
            }
        }
        if out.is_empty() && !marker_seen && !prefix.is_empty() {
            return Err(Error::NotFound(shown.to_string()));
        }
        Ok(out)
    }

    async fn prefix_exists(&mut self, bucket: &str, prefix: &str) -> Result<(bool, bool)> {
        let req = Req::new(Method::GET)
            .bucket(bucket)
            .query("list-type", "2")
            .query("encoding-type", "url")
            .query("max-keys", "2")
            .query("prefix", prefix);
        let doc = self.client.send_xml(&req).await?;
        let encoded = doc.text_of("EncodingType").is_some_and(|e| e.eq_ignore_ascii_case("url"));
        let keys: Vec<String> = doc
            .children("Contents")
            .map(|c| {
                let k = c.text_of("Key").unwrap_or("");
                if encoded { xml::url_decode(k) } else { k.to_string() }
            })
            .collect();
        let marker = keys.iter().any(|k| k == prefix);
        let others = keys.iter().any(|k| k != prefix);
        Ok((marker, others))
    }

    async fn copy_object(
        &mut self,
        src_bucket: &str,
        src_key: &str,
        bucket: &str,
        key: &str,
        head: &HeadInfo,
    ) -> Result<()> {
        let source =
            format!("/{}/{}", crate::sigv4::uri_encode(src_bucket, true), crate::sigv4::uri_encode(src_key, false));
        if head.size <= self.opts.copy_part_threshold {
            let req = Req::new(Method::PUT)
                .bucket(bucket)
                .key(key)
                .header("x-amz-copy-source", source)
                .header("x-amz-metadata-directive", "COPY");
            self.client.send_xml(&req).await?;
            return Ok(());
        }
        let part_size = part_size_for(head.size, self.opts.min_part_size.max(MIN_PART_SIZE)).min(MAX_PART_SIZE);
        let upload_id = self.create_upload(bucket, key, part_size, &head.copy_headers).await?;
        let mut parts = Vec::new();
        let mut start = 0u64;
        while start < head.size {
            let end = (start + part_size).min(head.size) - 1;
            let number = parts.len() as u32 + 1;
            let req = Req::new(Method::PUT)
                .bucket(bucket)
                .key(key)
                .query("partNumber", number.to_string())
                .query("uploadId", upload_id.clone())
                .header("x-amz-copy-source", source.clone())
                .header("x-amz-copy-source-range", format!("bytes={start}-{end}"));
            let doc = match self.client.send_xml(&req).await {
                Ok(d) => d,
                Err(e) => {
                    let _ = self.abort_upload(bucket, key, &upload_id).await;
                    return Err(e);
                }
            };
            parts.push(PartInfo { number, etag: doc.text_of("ETag").unwrap_or("").to_string(), size: end + 1 - start });
            start = end + 1;
        }
        if let Err(e) = self.complete_upload(bucket, key, &upload_id, &parts).await {
            let _ = self.abort_upload(bucket, key, &upload_id).await;
            return Err(e);
        }
        Ok(())
    }
}

fn head_info(headers: &HeaderMap) -> HeadInfo {
    let mut info = HeadInfo {
        size: parse_u64(header_str(headers, "content-length")),
        modified: header_str(headers, "last-modified").and_then(time::parse_http_date),
        etag: header_str(headers, "etag").unwrap_or("").to_string(),
        part_size: header_str(headers, PART_SIZE_META).and_then(|v| v.trim().parse().ok()),
        encryption: header_str(headers, "x-amz-server-side-encryption").map(str::to_string),
        customer_key: headers.contains_key("x-amz-server-side-encryption-customer-algorithm"),
        copy_headers: Vec::new(),
    };
    for (name, value) in headers {
        let n = name.as_str();
        let keep = matches!(
            n,
            "content-type"
                | "cache-control"
                | "content-disposition"
                | "content-encoding"
                | "content-language"
                | "expires"
        ) || (n.starts_with("x-amz-meta-") && n != PART_SIZE_META);
        if keep && let Ok(v) = value.to_str() {
            info.copy_headers.push((n.to_string(), v.to_string()));
        }
    }
    info
}

pub fn checksum_from_head(head: &HeadInfo) -> Option<Checksum> {
    if head.customer_key || head.encryption.as_deref().is_some_and(|e| e.starts_with("aws:kms")) {
        return None;
    }
    let etag = head.etag.trim().trim_start_matches("W/").trim_matches('"').to_ascii_lowercase();
    let is_md5 = |h: &str| h.len() == 32 && h.bytes().all(|b| b.is_ascii_hexdigit());
    match etag.split_once('-') {
        None if is_md5(&etag) => Some(Checksum::new(HashKind::Md5, etag)),
        Some((hash, count)) if is_md5(hash) => {
            let parts: u64 = count.parse().ok().filter(|n| *n > 0)?;
            let from_meta = head.part_size.filter(|ps| *ps > 0 && head.size.div_ceil(*ps).max(1) == parts);
            let part_size = from_meta.or(if parts == 1 { Some(head.size.max(1)) } else { None })?;
            Some(Checksum::new(HashKind::S3MultipartMd5 { part_size }, etag))
        }
        _ => None,
    }
}

#[async_trait]
impl Backend for S3Backend {
    fn protocol(&self) -> Protocol {
        Protocol::S3
    }

    fn caps(&self) -> Caps {
        Caps {
            chmod: false,
            resume_download: true,
            resume_upload: true,
            rename_dirs: false,
            set_mtime: false,
            checksum: Some(HashKind::Md5),
            empty_dirs: true,
        }
    }

    async fn home(&mut self) -> Result<String> {
        Ok(self.home.clone())
    }

    async fn list(&mut self, p: &str) -> Result<Vec<Entry>> {
        match split(p) {
            (None, _) => self.list_buckets().await,
            (Some(bucket), key) => {
                let prefix = key.map(|k| format!("{k}/")).unwrap_or_default();
                self.list_prefix(&bucket, &prefix, &path::normalize(p)).await
            }
        }
    }

    async fn stat(&mut self, p: &str) -> Result<Entry> {
        let name = path::file_name(&path::normalize(p)).to_string();
        match split(p) {
            (None, _) => Ok(Entry::new(name, EntryKind::Dir, 0)),
            (Some(bucket), None) => {
                self.client.send_empty(&Req::new(Method::HEAD).bucket(&bucket)).await?;
                Ok(Entry::new(name, EntryKind::Dir, 0))
            }
            (Some(bucket), Some(key)) => match self.head_object(&bucket, &key).await {
                Ok(h) => {
                    let mut e = Entry::new(name, EntryKind::File, h.size);
                    e.modified = h.modified;
                    Ok(e)
                }
                Err(err) if err.is_not_found() => {
                    let (marker, others) = self.prefix_exists(&bucket, &format!("{key}/")).await?;
                    if marker || others {
                        Ok(Entry::new(name, EntryKind::Dir, 0))
                    } else {
                        Err(Error::NotFound(path::normalize(p)))
                    }
                }
                Err(err) => Err(err),
            },
        }
    }

    async fn download(
        &mut self,
        p: &str,
        offset: u64,
        sink: &mut (dyn AsyncWrite + Send + Unpin),
        progress: ProgressFn<'_>,
    ) -> Result<u64> {
        let (bucket, key) = object(p)?;
        let mut req = Req::new(Method::GET).bucket(&bucket).key(&key).accept(416);
        if offset > 0 {
            req = req.header("range", format!("bytes={offset}-"));
        }
        let mut resp = self.client.send(&req).await?;
        let status = resp.status().as_u16();
        if status == 416 {
            let head = self.head_object(&bucket, &key).await?;
            if head.size == offset {
                return Ok(0);
            }
            return Err(Error::Other(format!("cannot read {p} from byte {offset}: it has {} bytes", head.size)));
        }
        let mut skip = 0u64;
        if offset > 0 {
            if status == 206 {
                let range = header_str(resp.headers(), "content-range").unwrap_or("");
                if !range.starts_with(&format!("bytes {offset}-")) {
                    return Err(Error::Protocol(format!(
                        "unexpected Content-Range {range:?} for {p} from byte {offset}"
                    )));
                }
            } else {
                skip = offset;
            }
        }
        let mut total = 0u64;
        loop {
            let chunk = match resp.chunk().await {
                Ok(Some(c)) => c,
                Ok(None) => break,
                Err(e) => return Err(transport_error(&e)),
            };
            let mut data = &chunk[..];
            if skip > 0 {
                let s = skip.min(data.len() as u64) as usize;
                data = &data[s..];
                skip -= s as u64;
            }
            if data.is_empty() {
                continue;
            }
            sink.write_all(data).await?;
            total += data.len() as u64;
            progress(data.len() as u64);
        }
        sink.flush().await?;
        Ok(total)
    }

    async fn upload(
        &mut self,
        p: &str,
        offset: u64,
        size: u64,
        source: &mut (dyn AsyncRead + Send + Unpin),
        progress: ProgressFn<'_>,
    ) -> Result<u64> {
        let (bucket, key) = object(p)?;
        if size >= self.opts.multipart_threshold.max(1) {
            return self.put_multipart(&bucket, &key, offset, size, source, progress).await;
        }
        if offset > 0 {
            return Err(Error::Unsupported(format!(
                "{key} is below the multipart threshold, so its upload cannot continue at byte {offset}"
            )));
        }
        self.put_single(&bucket, &key, size, source, progress).await
    }

    async fn upload_resume_offset(&mut self, p: &str, total: u64) -> Result<u64> {
        if total < self.opts.multipart_threshold.max(1) {
            return Ok(0);
        }
        let Ok((bucket, key)) = object(p) else { return Ok(0) };
        match self.find_resumable(&bucket, &key, total).await {
            Ok(Some(pending)) => {
                let offset = pending.offset();
                self.status(format!(
                    "Unfinished upload {} of {key}: {} parts, {offset} bytes already stored",
                    pending.upload_id,
                    pending.parts.len()
                ));
                self.pending = Some(pending);
                Ok(offset)
            }
            Ok(None) => Ok(0),
            Err(Error::PermissionDenied(_) | Error::Unsupported(_)) => Ok(0),
            Err(e) => Err(e),
        }
    }

    async fn mkdir(&mut self, p: &str) -> Result<()> {
        match split(p) {
            (None, _) => Err(Error::AlreadyExists("/".into())),
            (Some(bucket), None) => {
                let region = self.client.region.clone();
                let mut req = Req::new(Method::PUT).bucket(&bucket);
                if region != DEFAULT_REGION && region != "auto" {
                    let body = format!(
                        "<CreateBucketConfiguration xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><LocationConstraint>{}</LocationConstraint></CreateBucketConfiguration>",
                        xml::escape(&region)
                    );
                    req = req.header("content-type", "application/xml").body(Bytes::from(body.into_bytes()));
                }
                self.client.send_empty(&req).await.map(|_| ())
            }
            (Some(bucket), Some(key)) => {
                let req = Req::new(Method::PUT)
                    .bucket(&bucket)
                    .key(&format!("{key}/"))
                    .header("content-type", "application/x-directory");
                self.client.send_empty(&req).await.map(|_| ())
            }
        }
    }

    async fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        let (src_bucket, src_key) = object(from)?;
        let (bucket, key) = object(to)?;
        if src_bucket == bucket && src_key == key {
            return Ok(());
        }
        let head = match self.head_object(&src_bucket, &src_key).await {
            Ok(h) => h,
            Err(e) if e.is_not_found() => {
                let (marker, others) = self.prefix_exists(&src_bucket, &format!("{src_key}/")).await?;
                if marker || others {
                    return Err(Error::Unsupported("renaming directories over S3".into()));
                }
                return Err(e);
            }
            Err(e) => return Err(e),
        };
        self.copy_object(&src_bucket, &src_key, &bucket, &key, &head).await?;
        self.client.send_empty(&Req::new(Method::DELETE).bucket(&src_bucket).key(&src_key)).await?;
        Ok(())
    }

    async fn remove_file(&mut self, p: &str) -> Result<()> {
        let (bucket, key) = object(p)?;
        self.client.send_empty(&Req::new(Method::DELETE).bucket(&bucket).key(&key)).await.map(|_| ())
    }

    async fn remove_dir(&mut self, p: &str) -> Result<()> {
        match split(p) {
            (None, _) => Err(Error::PermissionDenied("the account root cannot be removed".into())),
            (Some(bucket), None) => self.client.send_empty(&Req::new(Method::DELETE).bucket(&bucket)).await.map(|_| ()),
            (Some(bucket), Some(key)) => {
                let prefix = format!("{key}/");
                let (marker, others) = self.prefix_exists(&bucket, &prefix).await?;
                if others {
                    return Err(Error::Other(format!("directory not empty: {}", path::normalize(p))));
                }
                if !marker {
                    return Ok(());
                }
                self.client.send_empty(&Req::new(Method::DELETE).bucket(&bucket).key(&prefix)).await.map(|_| ())
            }
        }
    }

    async fn checksum(&mut self, p: &str) -> Result<Option<Checksum>> {
        let (bucket, key) = object(p)?;
        let head = self.head_object(&bucket, &key).await?;
        Ok(checksum_from_head(&head))
    }
}
