use std::sync::Arc;

use wherry_core::{AutoPrompter, ConnectCtx, Error, Protocol, Secret, Site, TrustDecision, TrustStore, tls};
use wherry_testkit::minio::Minio;

fn site(m: &Minio) -> Site {
    Site {
        protocol: Protocol::S3,
        host: m.endpoint.clone(),
        user: m.access_key.clone(),
        secret: Some(Secret::new(&m.secret_key)),
        ..Site::default()
    }
}

#[tokio::test]
async fn self_signed_certificate_is_prompted() {
    let m = Minio::start_tls();
    assert!(m.endpoint.starts_with("https://127.0.0.1:"));

    let reject = Arc::new(AutoPrompter::reject_all());
    let err =
        wherry_s3::connect(&site(&m), &ConnectCtx::for_tests(reject.clone(), None)).await.err().expect("rejected");
    assert!(matches!(err, Error::CertRejected(_)), "{err:?}");
    assert_eq!(reject.cert_count(), 1);

    let accept = Arc::new(AutoPrompter::accept_all());
    let ctx = ConnectCtx::for_tests(accept.clone(), None);
    let mut b = wherry_s3::connect(&site(&m), &ctx).await.expect("accepted certificate");
    assert_eq!(accept.cert_count(), 1);
    let info = accept.last_cert.lock().unwrap().clone().expect("certificate details");
    assert_eq!(info.host, "127.0.0.1");
    assert_eq!(info.port, m.port);
    let der = pem_to_der(m.cert_pem.as_deref().unwrap());
    assert_eq!(info.fingerprint_sha256, tls::fingerprint(&der));
    b.mkdir("/tls-bucket").await.unwrap();
    let mut src = &b"over tls"[..];
    b.upload("/tls-bucket/a.txt", 0, 8, &mut src, &mut |_| {}).await.unwrap();
    let mut out = Vec::new();
    b.download("/tls-bucket/a.txt", 0, &mut out, &mut |_| {}).await.unwrap();
    assert_eq!(out, b"over tls");

    let mut again = wherry_s3::connect(&site(&m), &ctx).await.expect("trusted for the session");
    assert_eq!(accept.cert_count(), 1);
    assert!(again.list("/").await.unwrap().iter().any(|e| e.name == "tls-bucket"));

    let dir = tempfile::tempdir().unwrap();
    let store_path = dir.path().join("trusted_certs.json");
    let always = Arc::new(AutoPrompter::new(TrustDecision::Reject, TrustDecision::AcceptAlways));
    let mut ctx2 = ConnectCtx::for_tests(always.clone(), None);
    ctx2.trust = Arc::new(TrustStore::load(&store_path));
    wherry_s3::connect(&site(&m), &ctx2).await.expect("accepted always");
    assert_eq!(always.cert_count(), 1);
    let never = Arc::new(AutoPrompter::reject_all());
    let mut ctx3 = ConnectCtx::for_tests(never.clone(), None);
    ctx3.trust = Arc::new(TrustStore::load(&store_path));
    wherry_s3::connect(&site(&m), &ctx3).await.expect("remembered certificate");
    assert_eq!(never.cert_count(), 0);
}

fn pem_to_der(pem: &str) -> Vec<u8> {
    use base64::Engine;
    let body: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
    base64::engine::general_purpose::STANDARD.decode(body).unwrap()
}
