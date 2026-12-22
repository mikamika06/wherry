use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use wherry_core::local::LocalBackend;
use wherry_core::{
    Backend, CertInfo, ConnectCtx, Connector, Error, HostKeyCheck, HostKeyInfo, Result, Site, TrustDecision,
};

pub const ENV_ROOT: &str = "WHERRY_DEV_LOCAL_ROOT";

pub struct DevLocalConnector {
    root: PathBuf,
}

impl DevLocalConnector {
    pub fn new(root: PathBuf) -> DevLocalConnector {
        DevLocalConnector { root }
    }

    pub fn from_env() -> Option<Arc<DevLocalConnector>> {
        let root = std::env::var_os(ENV_ROOT)?;
        let root = PathBuf::from(root);
        root.is_dir().then(|| Arc::new(DevLocalConnector::new(root)))
    }
}

fn fake_fingerprint(seed: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in seed.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    let bytes: Vec<u8> =
        (0..32u64).map(|i| (h.rotate_left((i * 7) as u32) ^ i.wrapping_mul(0x9e37_79b9)) as u8).collect();
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::from("SHA256:");
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |acc, (i, b)| acc | (*b as u32) << (16 - 8 * i));
        let chars = chunk.len() + 1;
        for i in 0..chars {
            out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

#[async_trait]
impl Connector for DevLocalConnector {
    async fn connect(&self, site: &Site, ctx: &ConnectCtx) -> Result<Box<dyn Backend>> {
        let host = site.host.to_ascii_lowercase();
        let port = site.effective_port();
        ctx.log.status(&ctx.source, format!("Test connector: {} opens {}", site.display_name(), self.root.display()));
        if host.starts_with("hostkey") || host.starts_with("changed") {
            let fp = fake_fingerprint(&host);
            if !ctx.trust.is_host_key_session_trusted(&host, port, &fp) {
                let check = if host.starts_with("changed") {
                    HostKeyCheck::Changed { old_fingerprint: fake_fingerprint("old") }
                } else {
                    HostKeyCheck::New
                };
                let info = HostKeyInfo {
                    host: host.clone(),
                    port,
                    key_type: "ssh-ed25519".into(),
                    fingerprint_sha256: fp.clone(),
                    check,
                };
                match ctx.prompter.host_key(info).await {
                    TrustDecision::Reject => return Err(Error::HostKeyRejected(format!("{host}:{port}"))),
                    _ => ctx.trust.trust_host_key_session(&host, port, &fp),
                }
            }
        }
        if host.starts_with("cert") {
            let fp = fake_fingerprint(&format!("cert-{host}"));
            if !ctx.trust.is_cert_trusted(&host, port, &fp) {
                let info = CertInfo {
                    host: host.clone(),
                    port,
                    subject: format!("CN={host}, O=Wherry test"),
                    issuer: format!("CN={host}, O=Wherry test"),
                    not_before: "2026-01-01 00:00:00 UTC".into(),
                    not_after: "2027-01-01 00:00:00 UTC".into(),
                    fingerprint_sha256: fp.clone(),
                    reason: "self-signed certificate".into(),
                };
                match ctx.prompter.certificate(info).await {
                    TrustDecision::Reject => return Err(Error::CertRejected(format!("{host}:{port}"))),
                    TrustDecision::AcceptOnce => ctx.trust.trust_cert(&host, port, &fp, false)?,
                    TrustDecision::AcceptAlways => ctx.trust.trust_cert(&host, port, &fp, true)?,
                }
            }
        }
        if host.starts_with("secret") && site.secret.is_none() {
            let name = site.display_name();
            if ctx.prompter.secret(&name, &format!("Password for {}", site.user)).await.is_none() {
                return Err(Error::Auth("no password given".into()));
            }
        }
        if host.starts_with("fail") {
            return Err(Error::Auth("530 Login incorrect".into()));
        }
        Ok(Box::new(LocalBackend::new(&self.root)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wherry_core::AutoPrompter;

    #[test]
    fn dev_connector_prompts_and_lists() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("x"), b"1").unwrap();
        let c = DevLocalConnector::new(dir.path().to_path_buf());
        let prompter = Arc::new(AutoPrompter::accept_all());
        let ctx = ConnectCtx::for_tests(prompter.clone(), None);
        rt.block_on(async {
            let mut b = c.connect(&Site::from_url("sftp://u@hostkey.test").unwrap(), &ctx).await.unwrap();
            assert_eq!(b.list("/").await.unwrap().len(), 1);
            c.connect(&Site::from_url("sftp://u@hostkey.test").unwrap(), &ctx).await.unwrap();
            c.connect(&Site::from_url("ftps://u@cert.test").unwrap(), &ctx).await.unwrap();
            assert!(c.connect(&Site::from_url("sftp://u@fail.test").unwrap(), &ctx).await.is_err());
        });
        assert_eq!(prompter.host_key_count(), 1);
        assert_eq!(prompter.cert_count(), 1);
        let reject = ConnectCtx::for_tests(Arc::new(AutoPrompter::reject_all()), None);
        let r = rt.block_on(c.connect(&Site::from_url("sftp://u@changed.test").unwrap(), &reject));
        assert!(matches!(r, Err(Error::HostKeyRejected(_))));
    }
}
