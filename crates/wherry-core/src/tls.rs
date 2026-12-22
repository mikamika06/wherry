use std::sync::{Arc, Mutex, OnceLock};

use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::prompt::{CertInfo, TrustDecision};
use crate::site::ConnectCtx;
use crate::trust::TrustStore;

pub fn provider() -> Arc<CryptoProvider> {
    static P: OnceLock<Arc<CryptoProvider>> = OnceLock::new();
    #[allow(deprecated)]
    let make = || Arc::new(rustls::crypto::ring::default_provider());
    P.get_or_init(make).clone()
}

pub fn native_roots() -> Arc<RootCertStore> {
    static ROOTS: OnceLock<Arc<RootCertStore>> = OnceLock::new();
    ROOTS
        .get_or_init(|| {
            let mut store = RootCertStore::empty();
            for cert in rustls_native_certs::load_native_certs().certs {
                let _ = store.add(cert);
            }
            Arc::new(store)
        })
        .clone()
}

pub fn fingerprint(der: &[u8]) -> String {
    let digest = Sha256::digest(der);
    digest.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":")
}

pub fn server_name(host: &str) -> Result<ServerName<'static>> {
    ServerName::try_from(host.to_string())
        .map_err(|e| Error::Connection(format!("invalid TLS server name {host}: {e}")))
}

#[derive(Debug)]
pub struct PromptingVerifier {
    inner: Option<Arc<WebPkiServerVerifier>>,
    provider: Arc<CryptoProvider>,
    trust: Arc<TrustStore>,
    host: String,
    port: u16,
    rejected: Mutex<Option<CertInfo>>,
}

impl PromptingVerifier {
    pub fn new(trust: Arc<TrustStore>, host: &str, port: u16) -> Arc<Self> {
        let provider = provider();
        let roots = native_roots();
        let inner = if roots.is_empty() {
            None
        } else {
            WebPkiServerVerifier::builder_with_provider(roots, provider.clone()).build().ok()
        };
        Arc::new(PromptingVerifier { inner, provider, trust, host: host.to_string(), port, rejected: Mutex::new(None) })
    }

    pub fn take_rejected(&self) -> Option<CertInfo> {
        self.rejected.lock().unwrap().take()
    }

    pub fn client_config(self: &Arc<Self>) -> Arc<ClientConfig> {
        Arc::new(client_config_builder(self.clone()).with_no_client_auth())
    }
}

pub fn client_config_builder(
    verifier: Arc<PromptingVerifier>,
) -> rustls::ConfigBuilder<ClientConfig, rustls::client::WantsClientCert> {
    ClientConfig::builder_with_provider(verifier.provider.clone())
        .with_safe_default_protocol_versions()
        .expect("ring provider supports the default TLS versions")
        .dangerous()
        .with_custom_certificate_verifier(verifier)
}

fn cert_info(der: &[u8], host: &str, port: u16, fp: &str, reason: &rustls::Error) -> CertInfo {
    let mut info = CertInfo {
        host: host.to_string(),
        port,
        subject: String::new(),
        issuer: String::new(),
        not_before: String::new(),
        not_after: String::new(),
        fingerprint_sha256: fp.to_string(),
        reason: reason.to_string(),
    };
    if let Ok((_, cert)) = x509_parser::parse_x509_certificate(der) {
        info.subject = cert.subject().to_string();
        info.issuer = cert.issuer().to_string();
        info.not_before = cert.validity().not_before.to_string();
        info.not_after = cert.validity().not_after.to_string();
    }
    info
}

impl ServerCertVerifier for PromptingVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        let fp = fingerprint(end_entity.as_ref());
        if self.trust.is_cert_trusted(&self.host, self.port, &fp) {
            return Ok(ServerCertVerified::assertion());
        }
        let err = match &self.inner {
            Some(v) => match v.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now) {
                Ok(ok) => return Ok(ok),
                Err(e) => e,
            },
            None => rustls::Error::General("no trusted root certificates found on this system".into()),
        };
        *self.rejected.lock().unwrap() = Some(cert_info(end_entity.as_ref(), &self.host, self.port, &fp, &err));
        Err(err)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

pub async fn ask_about_rejected_cert(ctx: &ConnectCtx, verifier: &PromptingVerifier) -> Result<bool> {
    let Some(info) = verifier.take_rejected() else { return Ok(false) };
    let host = info.host.clone();
    let port = info.port;
    let fp = info.fingerprint_sha256.clone();
    ctx.log.status(&ctx.source, format!("Certificate for {host}:{port} is not trusted: {}", info.reason));
    match ctx.prompter.certificate(info).await {
        TrustDecision::Reject => Err(Error::CertRejected(format!("{host}:{port}"))),
        TrustDecision::AcceptOnce => {
            ctx.trust.trust_cert(&host, port, &fp, false)?;
            Ok(true)
        }
        TrustDecision::AcceptAlways => {
            ctx.trust.trust_cert(&host, port, &fp, true)?;
            Ok(true)
        }
    }
}
