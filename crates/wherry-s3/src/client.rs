use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use base64::Engine;
use bytes::Bytes;
use md5::{Digest, Md5};
use reqwest::header::{AUTHORIZATION, CONTENT_LENGTH, DATE, HeaderMap};
use reqwest::{Method, Response, StatusCode};
use wherry_core::tls::{self, PromptingVerifier};
use wherry_core::{ConnectCtx, Error, Result, S3UrlStyle};

use crate::endpoint::{Endpoint, region_from_endpoint_host};
use crate::sigv4::{self, EMPTY_SHA256};
use crate::time;
use crate::xml::{self, Node};

const MAX_RETRIES: u32 = 3;
const BODY_CHUNK: usize = 64 * 1024;

pub struct Credentials {
    pub access_key: String,
    pub secret: String,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials").field("access_key", &self.access_key).field("secret", &"***").finish()
    }
}

#[derive(Clone, Debug)]
pub struct Req {
    pub method: Method,
    pub bucket: Option<String>,
    pub key: Option<String>,
    pub query: Vec<(String, String)>,
    pub headers: Vec<(String, String)>,
    pub body: Bytes,
    pub idempotent: bool,
    pub accept: Vec<u16>,
    pub progress: Option<Arc<AtomicU64>>,
}

impl Req {
    pub fn new(method: Method) -> Req {
        Req {
            method,
            bucket: None,
            key: None,
            query: Vec::new(),
            headers: Vec::new(),
            body: Bytes::new(),
            idempotent: true,
            accept: Vec::new(),
            progress: None,
        }
    }

    pub fn bucket(mut self, bucket: &str) -> Req {
        self.bucket = Some(bucket.to_string());
        self
    }

    pub fn key(mut self, key: &str) -> Req {
        self.key = Some(key.to_string());
        self
    }

    pub fn query(mut self, name: &str, value: impl Into<String>) -> Req {
        self.query.push((name.to_string(), value.into()));
        self
    }

    pub fn header(mut self, name: &str, value: impl Into<String>) -> Req {
        self.headers.push((name.to_ascii_lowercase(), value.into()));
        self
    }

    pub fn body(mut self, body: Bytes) -> Req {
        self.body = body;
        self
    }

    pub fn not_idempotent(mut self) -> Req {
        self.idempotent = false;
        self
    }

    pub fn accept(mut self, status: u16) -> Req {
        self.accept.push(status);
        self
    }

    pub fn progress(mut self, counter: Arc<AtomicU64>) -> Req {
        self.progress = Some(counter);
        self
    }

    pub fn display(&self) -> String {
        let mut s = String::from("/");
        if let Some(b) = &self.bucket {
            s.push_str(b);
            if let Some(k) = &self.key {
                s.push('/');
                s.push_str(k);
            }
        }
        if !self.query.is_empty() {
            s.push('?');
            let q: Vec<String> =
                self.query.iter().map(|(k, v)| if v.is_empty() { k.clone() } else { format!("{k}={v}") }).collect();
            s.push_str(&q.join("&"));
        }
        s
    }
}

#[derive(Clone, Debug, Default)]
pub struct S3Error {
    pub status: u16,
    pub code: String,
    pub message: String,
    pub region: Option<String>,
    pub endpoint: Option<String>,
}

impl S3Error {
    pub fn from_node(status: u16, node: &Node) -> S3Error {
        let non_empty = |s: Option<&str>| s.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        S3Error {
            status,
            code: node.text_of("Code").unwrap_or("").trim().to_string(),
            message: node.text_of("Message").unwrap_or("").trim().to_string(),
            region: non_empty(node.text_of("Region")),
            endpoint: non_empty(node.text_of("Endpoint")),
        }
    }

    pub fn parse(status: u16, body: &str) -> S3Error {
        match xml::parse(body) {
            Ok(node) if node.name == "Error" => S3Error::from_node(status, &node),
            _ => S3Error { status, ..S3Error::default() },
        }
    }

    pub fn summary(&self) -> String {
        let reason = StatusCode::from_u16(self.status).ok().and_then(|s| s.canonical_reason()).unwrap_or("");
        match (self.code.is_empty(), self.message.is_empty()) {
            (true, _) => format!("{} {reason}", self.status),
            (false, true) => format!("{} {}", self.status, self.code),
            (false, false) => format!("{} {}: {}", self.status, self.code, self.message),
        }
    }

    pub fn is_transient(&self) -> bool {
        self.status >= 500
            || self.status == 429
            || matches!(
                self.code.as_str(),
                "SlowDown"
                    | "InternalError"
                    | "ServiceUnavailable"
                    | "RequestTimeout"
                    | "Throttling"
                    | "ThrottlingException"
                    | "RequestLimitExceeded"
                    | "TooManyRequests"
            )
    }

    pub fn into_error(self, what: &str) -> Error {
        let detail = if self.message.is_empty() { what.to_string() } else { format!("{what}: {}", self.message) };
        match self.code.as_str() {
            "AccessDenied" | "AllAccessDisabled" | "AccountProblem" => return Error::PermissionDenied(detail),
            "InvalidAccessKeyId"
            | "SignatureDoesNotMatch"
            | "InvalidToken"
            | "ExpiredToken"
            | "TokenRefreshRequired"
            | "InvalidSecurity"
            | "MissingSecurityHeader"
            | "AuthorizationHeaderMalformed"
            | "RequestTimeTooSkewed"
            | "InvalidClientTokenId"
            | "UnrecognizedClientException" => {
                return Error::Auth(format!("{}: {detail}", self.code));
            }
            "NoSuchKey" | "NoSuchBucket" | "NoSuchUpload" | "NoSuchVersion" | "NotFound" => {
                return Error::NotFound(detail);
            }
            "BucketAlreadyExists" | "BucketAlreadyOwnedByYou" => return Error::AlreadyExists(detail),
            "BucketNotEmpty" => return Error::Other(format!("directory not empty: {what}")),
            "NotImplemented" | "MethodNotAllowed" => return Error::Unsupported(format!("{}: {detail}", self.code)),
            _ => {}
        }
        if self.is_transient() {
            return Error::Connection(format!("{}: {detail}", self.summary()));
        }
        match self.status {
            401 => Error::Auth(detail),
            403 => Error::PermissionDenied(detail),
            404 => Error::NotFound(detail),
            405 | 501 => Error::Unsupported(format!("{}: {what}", self.summary())),
            _ => Error::Other(format!("{} ({what})", self.summary())),
        }
    }
}

pub fn transport_error(e: &reqwest::Error) -> Error {
    let mut msg = e.to_string();
    let mut src = std::error::Error::source(e);
    while let Some(s) = src {
        let text = s.to_string();
        if !msg.contains(&text) {
            msg.push_str(": ");
            msg.push_str(&text);
        }
        src = s.source();
    }
    if e.is_timeout() { Error::Timeout(msg) } else { Error::Connection(msg) }
}

pub fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

fn digests(body: &[u8], sha: bool, md5: bool) -> (Option<String>, Option<String>) {
    let sha = sha.then(|| sigv4::sha256_hex(body));
    let md5 = md5.then(|| base64::engine::general_purpose::STANDARD.encode(Md5::digest(body)));
    (sha, md5)
}

async fn body_digests(body: &Bytes, sha: bool, md5: bool) -> (Option<String>, Option<String>) {
    if body.len() < 1 << 20 {
        return digests(body, sha, md5);
    }
    let b = body.clone();
    match tokio::task::spawn_blocking(move || digests(&b, sha, md5)).await {
        Ok(d) => d,
        Err(_) => digests(body, sha, md5),
    }
}

fn counted_body(data: Bytes, counter: Arc<AtomicU64>) -> reqwest::Body {
    let len = data.len();
    let chunks = (0..len.div_ceil(BODY_CHUNK)).map(move |i| {
        let piece = data.slice(i * BODY_CHUNK..((i + 1) * BODY_CHUNK).min(len));
        counter.fetch_add(piece.len() as u64, Ordering::SeqCst);
        Ok::<Bytes, std::io::Error>(piece)
    });
    reqwest::Body::wrap_stream(futures_util::stream::iter(chunks))
}

pub struct Client {
    http: reqwest::Client,
    pub endpoint: Endpoint,
    pub style: S3UrlStyle,
    creds: Option<Credentials>,
    pub region: String,
    regions: HashMap<String, String>,
    verifier: Arc<PromptingVerifier>,
    pub ctx: ConnectCtx,
    skew: i64,
}

impl Client {
    pub fn new(
        endpoint: Endpoint,
        style: S3UrlStyle,
        creds: Option<Credentials>,
        region: String,
        ctx: ConnectCtx,
    ) -> Result<Client> {
        let verifier = PromptingVerifier::new(ctx.trust.clone(), &endpoint.host, endpoint.effective_port());
        let mut config = tls::client_config_builder(verifier.clone()).with_no_client_auth();
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        let http = reqwest::Client::builder()
            .tls_backend_preconfigured(config)
            .http1_only()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(ctx.timeout)
            .read_timeout(ctx.timeout.max(Duration::from_secs(60)))
            .pool_idle_timeout(Duration::from_secs(15))
            .user_agent(concat!("Wherry/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| Error::Other(format!("cannot set up the HTTP client: {e}")))?;
        Ok(Client { http, endpoint, style, creds, region, regions: HashMap::new(), verifier, ctx, skew: 0 })
    }

    pub fn bucket_region(&self, bucket: Option<&str>) -> String {
        bucket.and_then(|b| self.regions.get(b)).cloned().unwrap_or_else(|| self.region.clone())
    }

    fn log_command(&self, req: &Req) {
        self.ctx.log.command(&self.ctx.source, format!("{} {}", req.method, req.display()));
    }

    fn log_response(&self, text: String) {
        self.ctx.log.response(&self.ctx.source, text);
    }

    pub async fn send(&mut self, req: &Req) -> Result<Response> {
        let what = req.display();
        let signed = self.creds.is_some();
        let (payload_hash, content_md5) = if req.body.is_empty() {
            (EMPTY_SHA256.to_string(), None)
        } else {
            let want_md5 = req.progress.is_none() || !signed;
            let (sha, md5) = body_digests(&req.body, signed, want_md5).await;
            (sha.unwrap_or_else(|| EMPTY_SHA256.to_string()), md5)
        };
        let mut region_retried = false;
        let mut skew_retried = false;
        let mut cert_asked = false;
        let mut attempt = 0u32;
        loop {
            let region = self.bucket_region(req.bucket.as_deref());
            let target =
                self.endpoint.target(self.style, &region, req.bucket.as_deref(), req.key.as_deref(), &req.query);
            let mut headers: Vec<(String, String)> = vec![("host".to_string(), target.host.clone())];
            let amz_date = time::amz_date(time::now_secs() + self.skew);
            if self.creds.is_some() {
                headers.push(("x-amz-date".to_string(), amz_date.clone()));
                headers.push(("x-amz-content-sha256".to_string(), payload_hash.clone()));
            }
            if let Some(md5) = &content_md5
                && !req.headers.iter().any(|(k, _)| k == "content-md5")
            {
                headers.push(("content-md5".to_string(), md5.clone()));
            }
            headers.extend(req.headers.iter().cloned());
            let mut builder = self.http.request(req.method.clone(), &target.url);
            if let Some(c) = &self.creds {
                let sig = sigv4::sign(
                    &sigv4::Request {
                        method: req.method.as_str(),
                        canonical_uri: &target.canonical_uri,
                        query: &req.query,
                        headers: &headers,
                        payload_hash: &payload_hash,
                    },
                    &c.access_key,
                    &c.secret,
                    &amz_date,
                    &region,
                    "s3",
                );
                builder = builder.header(AUTHORIZATION, sig.authorization);
            }
            for (k, v) in &headers {
                builder = builder.header(k.as_str(), v.as_str());
            }
            builder = match &req.progress {
                Some(counter) => {
                    counter.store(0, Ordering::SeqCst);
                    builder
                        .header(CONTENT_LENGTH, req.body.len().to_string())
                        .body(counted_body(req.body.clone(), counter.clone()))
                }
                None if !req.body.is_empty() || matches!(req.method, Method::PUT | Method::POST) => {
                    builder.body(req.body.clone())
                }
                None => builder,
            };
            self.log_command(req);
            let resp = match builder.send().await {
                Ok(r) => r,
                Err(e) => {
                    if !cert_asked && tls::ask_about_rejected_cert(&self.ctx, &self.verifier).await? {
                        cert_asked = true;
                        continue;
                    }
                    let err = transport_error(&e);
                    self.ctx.log.error(&self.ctx.source, format!("{} {what}: {err}", req.method));
                    if req.idempotent && !e.is_timeout() && attempt < MAX_RETRIES {
                        attempt += 1;
                        tokio::time::sleep(Duration::from_millis(100 << attempt)).await;
                        continue;
                    }
                    return Err(err);
                }
            };
            let status = resp.status();
            if status.is_success() || req.accept.contains(&status.as_u16()) {
                self.log_response(format!("{} {}", status.as_u16(), status.canonical_reason().unwrap_or("")));
                return Ok(resp);
            }
            let header_region = header_str(resp.headers(), "x-amz-bucket-region").map(str::to_string);
            let server_date = header_str(resp.headers(), DATE.as_str()).and_then(time::parse_http_date);
            let body = if req.method == Method::HEAD { String::new() } else { resp.text().await.unwrap_or_default() };
            let err = S3Error::parse(status.as_u16(), &body);
            self.ctx.log.error(&self.ctx.source, err.summary());
            if !region_retried {
                let redirect = matches!(status.as_u16(), 301 | 307 | 400)
                    || matches!(
                        err.code.as_str(),
                        "PermanentRedirect" | "AuthorizationHeaderMalformed" | "IllegalLocationConstraintException"
                    );
                let found = header_region
                    .clone()
                    .or_else(|| err.region.clone())
                    .or_else(|| err.endpoint.as_deref().and_then(region_from_endpoint_host));
                if redirect && let Some(found) = found.filter(|r| *r != region && !r.is_empty()) {
                    match &req.bucket {
                        Some(bucket) => {
                            self.ctx.log.status(
                                &self.ctx.source,
                                format!("Bucket {bucket} is in region {found}, retrying there"),
                            );
                            if !self.endpoint.is_aws() {
                                self.region = found.clone();
                            }
                            self.regions.insert(bucket.clone(), found);
                        }
                        None => {
                            self.ctx
                                .log
                                .status(&self.ctx.source, format!("The server expects region {found}, retrying"));
                            self.region = found;
                        }
                    }
                    region_retried = true;
                    continue;
                }
            }
            if err.code == "RequestTimeTooSkewed"
                && !skew_retried
                && let Some(server) = server_date
            {
                self.skew = server - time::now_secs();
                self.ctx
                    .log
                    .status(&self.ctx.source, format!("Clock differs from the server by {} s, adjusting", self.skew));
                skew_retried = true;
                continue;
            }
            if err.is_transient() && attempt < MAX_RETRIES {
                attempt += 1;
                tokio::time::sleep(Duration::from_millis(100 << attempt)).await;
                continue;
            }
            return Err(err.into_error(&what));
        }
    }

    pub async fn send_xml(&mut self, req: &Req) -> Result<Node> {
        let resp = self.send(req).await?;
        let status = resp.status().as_u16();
        let text = resp.text().await.map_err(|e| transport_error(&e))?;
        let node = xml::parse(&text)?;
        if node.name == "Error" {
            let err = S3Error::from_node(status, &node);
            self.ctx.log.error(&self.ctx.source, err.summary());
            return Err(err.into_error(&req.display()));
        }
        Ok(node)
    }

    pub async fn send_empty(&mut self, req: &Req) -> Result<HeaderMap> {
        let resp = self.send(req).await?;
        let headers = resp.headers().clone();
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        if text.contains("<Error>")
            && let Ok(node) = xml::parse(&text)
            && node.name == "Error"
        {
            return Err(S3Error::from_node(status, &node).into_error(&req.display()));
        }
        Ok(headers)
    }
}
