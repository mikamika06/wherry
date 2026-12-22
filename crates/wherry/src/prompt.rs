use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio::sync::oneshot;
use wherry_core::{CertInfo, HostKeyInfo, Prompter, TrustDecision, TrustStore};

pub enum PromptRequest {
    HostKey { info: HostKeyInfo, reply: oneshot::Sender<TrustDecision> },
    Certificate { info: CertInfo, reply: oneshot::Sender<TrustDecision> },
    Secret { site: String, prompt: String, reply: oneshot::Sender<Option<String>> },
}

impl std::fmt::Debug for PromptRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PromptRequest::HostKey { info, .. } => write!(f, "HostKey({}:{})", info.host, info.port),
            PromptRequest::Certificate { info, .. } => write!(f, "Certificate({}:{})", info.host, info.port),
            PromptRequest::Secret { site, .. } => write!(f, "Secret({site})"),
        }
    }
}

pub type PromptSink = Arc<dyn Fn(PromptRequest) + Send + Sync>;

const RECENT_WINDOW: Duration = Duration::from_secs(5);

pub struct GuiPrompter {
    sink: PromptSink,
    trust: Arc<TrustStore>,
    gate: tokio::sync::Mutex<()>,
    recent: Mutex<HashMap<String, (TrustDecision, Instant)>>,
    secrets: Mutex<HashMap<String, String>>,
}

impl GuiPrompter {
    pub fn new(sink: PromptSink, trust: Arc<TrustStore>) -> GuiPrompter {
        GuiPrompter {
            sink,
            trust,
            gate: tokio::sync::Mutex::new(()),
            recent: Mutex::new(HashMap::new()),
            secrets: Mutex::new(HashMap::new()),
        }
    }

    fn recent_answer(&self, key: &str) -> Option<TrustDecision> {
        let mut r = self.recent.lock().unwrap();
        r.retain(|_, (_, at)| at.elapsed() < RECENT_WINDOW);
        r.get(key).map(|(d, _)| match d {
            TrustDecision::AcceptAlways => TrustDecision::AcceptOnce,
            other => *other,
        })
    }

    fn remember(&self, key: String, d: TrustDecision) {
        self.recent.lock().unwrap().insert(key, (d, Instant::now()));
    }

    pub fn forget_secrets(&self, site_name: &str) {
        let prefix = format!("{site_name}\n");
        self.secrets.lock().unwrap().retain(|k, _| !k.starts_with(&prefix));
    }

    pub fn cached_secret_count(&self) -> usize {
        self.secrets.lock().unwrap().len()
    }
}

#[async_trait]
impl Prompter for GuiPrompter {
    async fn host_key(&self, info: HostKeyInfo) -> TrustDecision {
        let _g = self.gate.lock().await;
        let (host, port, fp) = (info.host.clone(), info.port, info.fingerprint_sha256.clone());
        if self.trust.is_host_key_session_trusted(&host, port, &fp) {
            return TrustDecision::AcceptOnce;
        }
        let key = format!("hostkey|{}|{port}|{fp}", host.to_ascii_lowercase());
        if let Some(d) = self.recent_answer(&key) {
            return d;
        }
        let (tx, rx) = oneshot::channel();
        (self.sink)(PromptRequest::HostKey { info, reply: tx });
        let d = rx.await.unwrap_or(TrustDecision::Reject);
        if d.accepted() {
            self.trust.trust_host_key_session(&host, port, &fp);
        }
        self.remember(key, d);
        d
    }

    async fn certificate(&self, info: CertInfo) -> TrustDecision {
        let _g = self.gate.lock().await;
        let (host, port, fp) = (info.host.clone(), info.port, info.fingerprint_sha256.clone());
        if self.trust.is_cert_trusted(&host, port, &fp) {
            return TrustDecision::AcceptOnce;
        }
        let key = format!("cert|{}|{port}|{fp}", host.to_ascii_lowercase());
        if let Some(d) = self.recent_answer(&key) {
            return d;
        }
        let (tx, rx) = oneshot::channel();
        (self.sink)(PromptRequest::Certificate { info, reply: tx });
        let d = rx.await.unwrap_or(TrustDecision::Reject);
        if d == TrustDecision::AcceptOnce {
            let _ = self.trust.trust_cert(&host, port, &fp, false);
        }
        self.remember(key, d);
        d
    }

    async fn secret(&self, site_name: &str, prompt: &str) -> Option<String> {
        let _g = self.gate.lock().await;
        let key = format!("{site_name}\n{prompt}");
        if let Some(s) = self.secrets.lock().unwrap().get(&key) {
            return Some(s.clone());
        }
        let (tx, rx) = oneshot::channel();
        (self.sink)(PromptRequest::Secret { site: site_name.to_string(), prompt: prompt.to_string(), reply: tx });
        let answer = rx.await.ok().flatten();
        if let Some(s) = &answer {
            self.secrets.lock().unwrap().insert(key, s.clone());
        }
        answer
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use wherry_core::HostKeyCheck;

    fn host_info(fp: &str) -> HostKeyInfo {
        HostKeyInfo {
            host: "Example.com".into(),
            port: 22,
            key_type: "ssh-ed25519".into(),
            fingerprint_sha256: fp.into(),
            check: HostKeyCheck::New,
        }
    }

    fn cert_info() -> CertInfo {
        CertInfo {
            host: "files.example".into(),
            port: 990,
            subject: "CN=files.example".into(),
            issuer: "CN=files.example".into(),
            not_before: "2026-01-01".into(),
            not_after: "2027-01-01".into(),
            fingerprint_sha256: "ab:cd".into(),
            reason: "self-signed".into(),
        }
    }

    fn setup() -> (Arc<GuiPrompter>, mpsc::Receiver<PromptRequest>, Arc<TrustStore>) {
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let trust = Arc::new(TrustStore::in_memory());
        let p = GuiPrompter::new(Arc::new(move |r| tx.lock().unwrap().send(r).unwrap()), trust.clone());
        (Arc::new(p), rx, trust)
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap()
    }

    #[test]
    fn host_key_round_trip_and_session_cache() {
        let rt = rt();
        let (p, rx, trust) = setup();
        let p2 = p.clone();
        let task = rt.spawn(async move { p2.host_key(host_info("SHA256:x")).await });
        match rx.recv_timeout(Duration::from_secs(5)).unwrap() {
            PromptRequest::HostKey { info, reply } => {
                assert_eq!(info.key_type, "ssh-ed25519");
                reply.send(TrustDecision::AcceptOnce).unwrap();
            }
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(rt.block_on(task).unwrap(), TrustDecision::AcceptOnce);
        assert!(trust.is_host_key_session_trusted("example.com", 22, "SHA256:x"));
        let again = rt.block_on(p.host_key(host_info("SHA256:x")));
        assert_eq!(again, TrustDecision::AcceptOnce);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn dropped_dialog_rejects() {
        let rt = rt();
        let (p, rx, _) = setup();
        let p2 = p.clone();
        let task = rt.spawn(async move { p2.host_key(host_info("SHA256:y")).await });
        drop(rx.recv_timeout(Duration::from_secs(5)).unwrap());
        assert_eq!(rt.block_on(task).unwrap(), TrustDecision::Reject);
    }

    #[test]
    fn concurrent_identical_prompts_ask_once() {
        let rt = rt();
        let (p, rx, _) = setup();
        let tasks: Vec<_> = (0..4)
            .map(|_| {
                let p = p.clone();
                rt.spawn(async move { p.host_key(host_info("SHA256:z")).await })
            })
            .collect();
        match rx.recv_timeout(Duration::from_secs(5)).unwrap() {
            PromptRequest::HostKey { reply, .. } => reply.send(TrustDecision::Reject).unwrap(),
            other => panic!("unexpected {other:?}"),
        }
        for t in tasks {
            assert_eq!(rt.block_on(t).unwrap(), TrustDecision::Reject);
        }
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
    }

    #[test]
    fn certificate_accept_once_is_trusted_for_session() {
        let rt = rt();
        let (p, rx, trust) = setup();
        let p2 = p.clone();
        let task = rt.spawn(async move { p2.certificate(cert_info()).await });
        match rx.recv_timeout(Duration::from_secs(5)).unwrap() {
            PromptRequest::Certificate { info, reply } => {
                assert_eq!(info.reason, "self-signed");
                reply.send(TrustDecision::AcceptOnce).unwrap();
            }
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(rt.block_on(task).unwrap(), TrustDecision::AcceptOnce);
        assert!(trust.is_cert_trusted("files.example", 990, "ab:cd"));
        assert_eq!(rt.block_on(p.certificate(cert_info())), TrustDecision::AcceptOnce);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn secrets_are_cached_until_forgotten() {
        let rt = rt();
        let (p, rx, _) = setup();
        let answer = |rx: &mpsc::Receiver<PromptRequest>, v: Option<&str>| match rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
        {
            PromptRequest::Secret { site, prompt, reply } => {
                assert_eq!(site, "work");
                assert_eq!(prompt, "Password");
                reply.send(v.map(str::to_string)).unwrap();
            }
            other => panic!("unexpected {other:?}"),
        };
        let p2 = p.clone();
        let t = rt.spawn(async move { p2.secret("work", "Password").await });
        answer(&rx, Some("hunter2"));
        assert_eq!(rt.block_on(t).unwrap().as_deref(), Some("hunter2"));
        assert_eq!(rt.block_on(p.secret("work", "Password")).as_deref(), Some("hunter2"));
        assert_eq!(p.cached_secret_count(), 1);
        p.forget_secrets("work");
        assert_eq!(p.cached_secret_count(), 0);
        let p3 = p.clone();
        let t = rt.spawn(async move { p3.secret("work", "Password").await });
        answer(&rx, None);
        assert_eq!(rt.block_on(t).unwrap(), None);
        assert_eq!(p.cached_secret_count(), 0);
    }
}
