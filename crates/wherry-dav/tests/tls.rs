mod common;

use std::sync::Arc;

use common::*;
use wherry_core::{AutoPrompter, ConnectCtx, Error, Log, Protocol, TrustDecision, TrustStore, tls};
use wherry_testkit::webdav::{self, RcloneOpts};

fn tls_server() -> webdav::DavServer {
    webdav::rclone(RcloneOpts { tls: true, ..RcloneOpts::default() })
}

#[tokio::test]
async fn https_accept_once_prompts_once_per_session() {
    let server = tls_server();
    let prompter = Arc::new(AutoPrompter::new(TrustDecision::Reject, TrustDecision::AcceptOnce));
    let c = ctx_with(prompter.clone());
    let s = site(&server);
    assert_eq!(s.protocol, Protocol::WebDavs);
    let mut b = connect_site(&s, &c).await;
    assert_eq!(prompter.cert_count(), 1);
    let info = prompter.last_cert.lock().unwrap().clone().unwrap();
    assert_eq!(info.fingerprint_sha256, tls::fingerprint(server.cert_der.as_ref().unwrap()));
    assert_eq!(info.host, "127.0.0.1");
    assert_eq!(info.port, server.port());
    assert!(!info.reason.is_empty());
    let data = pattern(2_000_000, 5);
    put(b.as_mut(), "/secure.bin", &data).await;
    assert_eq!(get(b.as_mut(), "/secure.bin", 0).await, data);
    assert_eq!(get(b.as_mut(), "/secure.bin", 1_999_000).await, &data[1_999_000..]);
    let mut again = connect_site(&s, &c.with_source("transfer-1")).await;
    assert_eq!(prompter.cert_count(), 1);
    assert_eq!(again.list("/").await.unwrap().len(), 1);
    conformance(&server, again.as_mut(), false).await;
}

#[tokio::test]
async fn https_reject_fails_with_cert_rejected() {
    let server = tls_server();
    let prompter = Arc::new(AutoPrompter::new(TrustDecision::Reject, TrustDecision::Reject));
    let c = ctx_with(prompter.clone());
    let e = wherry_dav::connect(&site(&server), &c).await.err().unwrap();
    assert!(matches!(e, Error::CertRejected(_)), "{e:?}");
    assert_eq!(prompter.cert_count(), 1);
    assert!(!e.is_retryable());
}

#[tokio::test]
async fn https_trusted_fingerprint_needs_no_prompt() {
    let server = tls_server();
    let prompter = Arc::new(AutoPrompter::new(TrustDecision::Reject, TrustDecision::Reject));
    let trust = Arc::new(TrustStore::in_memory());
    trust.trust_cert("127.0.0.1", server.port(), &tls::fingerprint(server.cert_der.as_ref().unwrap()), false).unwrap();
    let c = ConnectCtx::new(prompter.clone(), trust, Log::new(1000));
    let mut b = connect_site(&site(&server), &c).await;
    assert_eq!(prompter.cert_count(), 0);
    put(b.as_mut(), "/t.txt", b"trusted").await;
    assert_eq!(get(b.as_mut(), "/t.txt", 0).await, b"trusted");
}

#[tokio::test]
async fn https_accept_always_persists() {
    let server = tls_server();
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("trusted_certs.json");
    let prompter = Arc::new(AutoPrompter::new(TrustDecision::Reject, TrustDecision::AcceptAlways));
    let c = ConnectCtx::new(prompter.clone(), Arc::new(TrustStore::load(&store)), Log::new(1000));
    connect_site(&site(&server), &c).await;
    assert_eq!(prompter.cert_count(), 1);
    let reject = Arc::new(AutoPrompter::new(TrustDecision::Reject, TrustDecision::Reject));
    let c2 = ConnectCtx::new(reject.clone(), Arc::new(TrustStore::load(&store)), Log::new(1000));
    connect_site(&site(&server), &c2).await;
    assert_eq!(reject.cert_count(), 0);
}

#[tokio::test]
async fn plain_http_to_tls_port_fails_cleanly() {
    let server = tls_server();
    let mut s = site(&server);
    s.protocol = Protocol::WebDav;
    s.host = format!("127.0.0.1:{}", server.port());
    let e = wherry_dav::connect(&s, &ctx()).await.err().unwrap();
    assert!(e.is_retryable() || matches!(e, Error::Other(_) | Error::Unsupported(_)), "{e:?}");
}
