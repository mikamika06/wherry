mod common;

use std::time::Instant;

use common::*;
use wherry_core::{AuthKind, AutoPrompter, Error, HashKind, Secret, hash};
use wherry_testkit::proxy::FaultProxy;
use wherry_testkit::webdav::{self, RcloneOpts};

fn rclone() -> webdav::DavServer {
    webdav::rclone(RcloneOpts::default())
}

#[tokio::test]
async fn rclone_conformance() {
    let server = rclone();
    let mut b = connect(&server).await;
    conformance(&server, b.as_mut(), false).await;
}

#[tokio::test]
async fn rclone_base_url_and_remote_dir() {
    let server = webdav::rclone(RcloneOpts { base_url: Some("/files/bob".into()), ..RcloneOpts::default() });
    let mut b = connect(&server).await;
    assert_eq!(b.home().await.unwrap(), "/files/bob");
    conformance(&server, b.as_mut(), false).await;
    b.mkdir("/files/bob/sub").await.unwrap();
    b.mkdir("/files/bob/sub/deeper").await.unwrap();
    assert!(server.local("sub/deeper").is_dir());
    let mut s = site(&server);
    s.remote_dir = "/files/bob/sub/".into();
    let mut b = connect_site(&s, &ctx()).await;
    assert_eq!(b.home().await.unwrap(), "/files/bob/sub");
    let l = b.list("/files/bob/sub").await.unwrap();
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].name, "deeper");
    s.remote_dir = "/files/bob/absent".into();
    let e = wherry_dav::connect(&s, &ctx()).await.err().unwrap();
    assert!(e.is_not_found(), "{e:?}");
}

#[tokio::test]
async fn rclone_resume_download_with_range() {
    let server = rclone();
    let mut b = connect(&server).await;
    resume_download(b.as_mut(), "/resume.bin").await;
}

#[tokio::test]
async fn rclone_resume_after_cut_connection() {
    let server = rclone();
    let proxy = FaultProxy::start(([127, 0, 0, 1], server.port()).into()).await;
    let data = pattern(6 << 20, 11);
    std::fs::write(server.local("big.bin"), &data).unwrap();
    let mut s = site(&server);
    s.host = format!("http://127.0.0.1:{}/", proxy.port);
    let mut b = connect_site(&s, &ctx()).await;
    proxy.cut_after_bytes(2 << 20);
    let mut partial = Vec::new();
    let err = b.download("/big.bin", 0, &mut partial, &mut |_| {}).await.unwrap_err();
    assert!(err.is_retryable(), "{err:?}");
    assert!(err.needs_new_connection(), "{err:?}");
    assert!(!partial.is_empty() && partial.len() < data.len(), "partial {}", partial.len());
    assert_eq!(&partial[..], &data[..partial.len()]);
    let mut b = connect_site(&s, &ctx()).await;
    let rest = get(b.as_mut(), "/big.bin", partial.len() as u64).await;
    partial.extend_from_slice(&rest);
    assert_eq!(partial, data);
}

#[tokio::test]
async fn rclone_large_file_sha256() {
    let server = rclone();
    let mut b = connect(&server).await;
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src.bin");
    let size: u64 = 128 << 20;
    let want = write_pattern_file(&src, size, 42).await;
    let mut f = tokio::fs::File::open(&src).await.unwrap();
    let t = Instant::now();
    let n = b.upload("/large.bin", 0, size, &mut f, &mut |_| {}).await.unwrap();
    let up = t.elapsed();
    assert_eq!(n, size);
    let on_server = hash::hash_file(&server.local("large.bin"), HashKind::Sha256).await.unwrap();
    assert_eq!(on_server.hex, want);
    let dst = dir.path().join("dst.bin");
    let mut out = tokio::fs::File::create(&dst).await.unwrap();
    let t = Instant::now();
    let n = b.download("/large.bin", 0, &mut out, &mut |_| {}).await.unwrap();
    let down = t.elapsed();
    drop(out);
    assert_eq!(n, size);
    assert_eq!(hash::hash_file(&dst, HashKind::Sha256).await.unwrap().hex, want);
    let mib = (size >> 20) as f64;
    println!(
        "rclone 128 MiB over loopback: upload {:.2} s ({:.0} MiB/s), download {:.2} s ({:.0} MiB/s)",
        up.as_secs_f64(),
        mib / up.as_secs_f64(),
        down.as_secs_f64(),
        mib / down.as_secs_f64()
    );
}

#[tokio::test]
async fn rclone_basic_auth_and_wrong_password() {
    let server = rclone();
    let c = ctx();
    let mut b = connect_site(&site(&server), &c).await;
    put(b.as_mut(), "/a.txt", b"a").await;
    let log = log_text(&c);
    assert!(log.contains("authentication: Basic"), "{log}");
    assert!(log.contains("PROPFIND /"), "{log}");
    assert!(log.contains("PUT /a.txt"), "{log}");
    assert!(log.contains("201 Created"), "{log}");
    assert!(!log.contains(&server.password), "password leaked into the log");
    assert!(!log.contains("Authorization"), "{log}");
    let mut s = site(&server);
    s.secret = Some(Secret::new("wrong"));
    let e = wherry_dav::connect(&s, &ctx()).await.err().unwrap();
    assert!(matches!(e, Error::Auth(_)), "{e:?}");
    assert!(!e.is_retryable());
    let mut s = site(&server);
    s.user = String::new();
    s.secret = None;
    let e = wherry_dav::connect(&s, &ctx()).await.err().unwrap();
    assert!(matches!(e, Error::Auth(_)), "{e:?}");
}

#[tokio::test]
async fn rclone_ask_for_password() {
    let server = rclone();
    let mut s = site(&server);
    s.auth = AuthKind::Ask;
    s.secret = None;
    let p = std::sync::Arc::new(AutoPrompter::accept_all().with_secret(server.password.clone()));
    let mut b = connect_site(&s, &ctx_with(p.clone())).await;
    assert_eq!(p.secret_asked.load(std::sync::atomic::Ordering::SeqCst), 1);
    put(b.as_mut(), "/asked.txt", b"ok").await;
    assert_eq!(p.secret_asked.load(std::sync::atomic::Ordering::SeqCst), 1);
    let p = std::sync::Arc::new(AutoPrompter::accept_all());
    let e = wherry_dav::connect(&s, &ctx_with(p)).await.err().unwrap();
    assert!(matches!(e, Error::Auth(_)), "{e:?}");
}

#[tokio::test]
async fn rclone_checksums_from_oc_checksums() {
    for (hash_name, kind) in [("MD5", HashKind::Md5), ("SHA1", HashKind::Sha1), ("SHA256", HashKind::Sha256)] {
        let server = webdav::rclone(RcloneOpts { etag_hash: Some(hash_name.into()), ..RcloneOpts::default() });
        let mut b = connect(&server).await;
        assert_eq!(b.caps().checksum, None);
        let data = pattern(300_001, 3);
        put(b.as_mut(), "/sum.bin", &data).await;
        b.stat("/sum.bin").await.unwrap();
        assert_eq!(b.caps().checksum, Some(kind), "{hash_name}");
        let c = b.checksum("/sum.bin").await.unwrap().expect("checksum");
        assert_eq!(c, hash::hash_bytes(kind, &data), "{hash_name}");
        let mut fresh = connect(&server).await;
        fresh.list("/").await.unwrap();
        assert_eq!(fresh.caps().checksum, Some(kind));
        assert!(fresh.checksum("/").await.unwrap().is_none());
    }
}

#[tokio::test]
async fn rclone_no_checksum_without_etag_hash() {
    let server = rclone();
    let mut b = connect(&server).await;
    put(b.as_mut(), "/plain.bin", b"plain").await;
    b.stat("/plain.bin").await.unwrap();
    b.list("/").await.unwrap();
    let _ = get(b.as_mut(), "/plain.bin", 0).await;
    assert_eq!(b.caps().checksum, None);
    assert_eq!(b.checksum("/plain.bin").await.unwrap(), None);
}

#[tokio::test]
async fn rclone_set_mtime_reported_back() {
    let server = rclone();
    let mut b = connect(&server).await;
    put(b.as_mut(), "/m.txt", b"m").await;
    assert!(b.caps().set_mtime);
    b.set_mtime("/m.txt", 1_600_000_000).await.unwrap();
    assert_eq!(b.stat("/m.txt").await.unwrap().modified, Some(1_600_000_000));
    put(b.as_mut(), "/n.txt", b"n").await;
    b.set_mtime("/n.txt", 1_500_000_000).await.unwrap();
    assert_eq!(b.stat("/n.txt").await.unwrap().modified, Some(1_500_000_000));
    assert!(b.caps().set_mtime);
    assert!(b.set_mtime("/absent.txt", 1).await.unwrap_err().is_not_found());
}

#[tokio::test]
async fn rclone_set_mtime_reaches_disk_with_write_cache() {
    let server = webdav::rclone(RcloneOpts {
        extra_args: ["--vfs-cache-mode", "writes", "--vfs-write-back", "0s"].map(String::from).to_vec(),
        ..RcloneOpts::default()
    });
    let mut b = connect(&server).await;
    put(b.as_mut(), "/m.txt", b"m").await;
    b.set_mtime("/m.txt", 1_600_000_000).await.unwrap();
    assert_eq!(b.stat("/m.txt").await.unwrap().modified, Some(1_600_000_000));
    let mut disk = 0;
    for _ in 0..100 {
        if let Ok(meta) = std::fs::metadata(server.local("m.txt")) {
            disk = wherry_core::local::system_time_secs(meta.modified().unwrap());
            if disk == 1_600_000_000 {
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(disk, 1_600_000_000);
}

#[tokio::test]
async fn rclone_paths_outside_and_root() {
    let server = rclone();
    let mut b = connect(&server).await;
    let root = b.stat("/").await.unwrap();
    assert!(root.is_dir());
    assert!(matches!(b.remove_dir("/").await, Err(Error::PermissionDenied(_))));
    std::fs::write(server.local("x.txt"), b"x").unwrap();
    let l = b.list("/").await.unwrap();
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].name, "x.txt");
}
