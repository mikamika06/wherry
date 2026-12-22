mod common;

use common::*;
use wherry_core::{Error, Secret};
use wherry_testkit::webdav::{self, DavAuth};

#[tokio::test]
async fn wsgidav_digest_conformance() {
    let server = webdav::wsgidav(DavAuth::Digest);
    let c = ctx();
    let mut b = connect_site(&site(&server), &c).await;
    assert!(log_text(&c).contains("authentication: Digest (MD5)"), "{}", log_text(&c));
    conformance(&server, b.as_mut(), true).await;
    let log = log_text(&c);
    assert!(!log.contains(&server.password), "password leaked into the log");
}

#[tokio::test]
async fn wsgidav_basic_conformance() {
    let server = webdav::wsgidav(DavAuth::Basic);
    let c = ctx();
    let mut b = connect_site(&site(&server), &c).await;
    assert!(log_text(&c).contains("authentication: Basic"), "{}", log_text(&c));
    conformance(&server, b.as_mut(), true).await;
}

#[tokio::test]
async fn wsgidav_wrong_password() {
    for auth in [DavAuth::Digest, DavAuth::Basic] {
        let server = webdav::wsgidav(auth);
        let mut s = site(&server);
        s.secret = Some(Secret::new("not the password"));
        let e = wherry_dav::connect(&s, &ctx()).await.err().unwrap();
        assert!(matches!(e, Error::Auth(_)), "{auth:?}: {e:?}");
        let mut s = site(&server);
        s.user = "nobody".into();
        let e = wherry_dav::connect(&s, &ctx()).await.err().unwrap();
        assert!(matches!(e, Error::Auth(_)), "{auth:?}: {e:?}");
    }
}

#[tokio::test]
async fn wsgidav_resume_download_with_range() {
    let server = webdav::wsgidav(DavAuth::Digest);
    let mut b = connect(&server).await;
    resume_download(b.as_mut(), "/dav/resume.bin").await;
}

#[tokio::test]
async fn wsgidav_digest_many_requests_and_large_file() {
    let server = webdav::wsgidav(DavAuth::Digest);
    let mut b = connect(&server).await;
    b.mkdir("/dav/many").await.unwrap();
    for i in 0..60 {
        put(b.as_mut(), &format!("/dav/many/f{i}.txt"), format!("{i}").as_bytes()).await;
    }
    assert_eq!(b.list("/dav/many").await.unwrap().len(), 60);
    let data = pattern(24 << 20, 9);
    put(b.as_mut(), "/dav/many/big.bin", &data).await;
    assert_eq!(get(b.as_mut(), "/dav/many/big.bin", 0).await, data);
}

#[tokio::test]
async fn wsgidav_set_mtime_with_getlastmodified() {
    let server = webdav::wsgidav(DavAuth::Digest);
    let c = ctx();
    let mut b = connect_site(&site(&server), &c).await;
    put(b.as_mut(), "/dav/m.txt", b"m").await;
    b.set_mtime("/dav/m.txt", 1_600_000_000).await.unwrap();
    assert_eq!(b.stat("/dav/m.txt").await.unwrap().modified, Some(1_600_000_000));
    let meta = std::fs::metadata(server.local("m.txt")).unwrap();
    assert_eq!(wherry_core::local::system_time_secs(meta.modified().unwrap()), 1_600_000_000);
    assert!(log_text(&c).contains("GetLastModified"), "{}", log_text(&c));
    put(b.as_mut(), "/dav/n.txt", b"n").await;
    b.set_mtime("/dav/n.txt", 1_234_567_890).await.unwrap();
    assert_eq!(b.stat("/dav/n.txt").await.unwrap().modified, Some(1_234_567_890));
}

#[tokio::test]
async fn wsgidav_has_no_checksums() {
    let server = webdav::wsgidav(DavAuth::Digest);
    let mut b = connect(&server).await;
    put(b.as_mut(), "/dav/c.bin", b"abc").await;
    b.stat("/dav/c.bin").await.unwrap();
    let _ = get(b.as_mut(), "/dav/c.bin", 0).await;
    assert_eq!(b.caps().checksum, None);
    assert_eq!(b.checksum("/dav/c.bin").await.unwrap(), None);
}
