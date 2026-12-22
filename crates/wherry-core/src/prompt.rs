use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrustDecision {
    Reject,
    AcceptOnce,
    AcceptAlways,
}

impl TrustDecision {
    pub fn accepted(&self) -> bool {
        !matches!(self, TrustDecision::Reject)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostKeyCheck {
    New,
    Changed { old_fingerprint: String },
}

#[derive(Clone, Debug)]
pub struct HostKeyInfo {
    pub host: String,
    pub port: u16,
    pub key_type: String,
    pub fingerprint_sha256: String,
    pub check: HostKeyCheck,
}

#[derive(Clone, Debug)]
pub struct CertInfo {
    pub host: String,
    pub port: u16,
    pub subject: String,
    pub issuer: String,
    pub not_before: String,
    pub not_after: String,
    pub fingerprint_sha256: String,
    pub reason: String,
}

#[async_trait]
pub trait Prompter: Send + Sync {
    async fn host_key(&self, info: HostKeyInfo) -> TrustDecision;
    async fn certificate(&self, info: CertInfo) -> TrustDecision;
    async fn secret(&self, site_name: &str, prompt: &str) -> Option<String>;
}

pub struct AutoPrompter {
    pub host_key: TrustDecision,
    pub certificate: TrustDecision,
    pub secret: Option<String>,
    pub host_key_asked: AtomicUsize,
    pub cert_asked: AtomicUsize,
    pub secret_asked: AtomicUsize,
    pub last_host_key: Mutex<Option<HostKeyInfo>>,
    pub last_cert: Mutex<Option<CertInfo>>,
}

impl AutoPrompter {
    pub fn new(host_key: TrustDecision, certificate: TrustDecision) -> Self {
        AutoPrompter {
            host_key,
            certificate,
            secret: None,
            host_key_asked: AtomicUsize::new(0),
            cert_asked: AtomicUsize::new(0),
            secret_asked: AtomicUsize::new(0),
            last_host_key: Mutex::new(None),
            last_cert: Mutex::new(None),
        }
    }

    pub fn accept_all() -> Self {
        Self::new(TrustDecision::AcceptOnce, TrustDecision::AcceptOnce)
    }

    pub fn reject_all() -> Self {
        Self::new(TrustDecision::Reject, TrustDecision::Reject)
    }

    pub fn with_secret(mut self, secret: impl Into<String>) -> Self {
        self.secret = Some(secret.into());
        self
    }

    pub fn host_key_count(&self) -> usize {
        self.host_key_asked.load(Ordering::SeqCst)
    }

    pub fn cert_count(&self) -> usize {
        self.cert_asked.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Prompter for AutoPrompter {
    async fn host_key(&self, info: HostKeyInfo) -> TrustDecision {
        self.host_key_asked.fetch_add(1, Ordering::SeqCst);
        *self.last_host_key.lock().unwrap() = Some(info);
        self.host_key
    }

    async fn certificate(&self, info: CertInfo) -> TrustDecision {
        self.cert_asked.fetch_add(1, Ordering::SeqCst);
        *self.last_cert.lock().unwrap() = Some(info);
        self.certificate
    }

    async fn secret(&self, _site_name: &str, _prompt: &str) -> Option<String> {
        self.secret_asked.fetch_add(1, Ordering::SeqCst);
        self.secret.clone()
    }
}
