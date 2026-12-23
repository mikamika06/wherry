mod common;

use std::time::{Duration, Instant};

use common::*;
use wherry_core::{AuthKind, Backend, EntryKind, Error, HashKind, remove_recursive};
use wherry_testkit::asyncssh::{AsyncSshOptions, AsyncSshServer, PasswordMode};
use wherry_testkit::sshd::Sshd;

async fn upload_bytes(b: &mut Box<dyn Backend>, path: &str, data: &[u8]) -> u64 {
    let mut src = data;
    let mut seen = 0u64;
    let n = b.upload(path, 0, data.len() as u64, &mut src, &mut |d| seen += d).await.unwrap();
    assert_eq!(seen, n);
    n
}

async fn download_bytes(b: &mut Box<dyn Backend>, path: &str, offset: u64) -> Vec<u8> {
    let mut out = Vec::new();
    let mut seen = 0u64;
    let n = b.download(path, offset, &mut out, &mut |d| seen += d).await.unwrap();
    assert_eq!((n, seen), (out.len() as u64, out.len() as u64));
    out
}

async fn exercise(b: &mut Box<dyn Backend>, base: &str, local_base: &std::path::Path) {
    let caps = b.caps();
    assert!(caps.chmod && caps.resume_download && caps.resume_upload && caps.rename_dirs);
    assert!(caps.set_mtime && caps.empty_dirs);
    let d = format!("{base}/dir");
    b.mkdir(&d).await.unwrap();
    assert!(matches!(b.mkdir(&d).await, Err(Error::AlreadyExists(_))));
    let data = pseudo_random(300_000, 7);
    let f = format!("{d}/file.bin");
    assert_eq!(upload_bytes(b, &f, &data).await, data.len() as u64);
    assert_eq!(download_bytes(b, &f, 0).await, data);
    assert_eq!(download_bytes(b, &f, 123_457).await, &data[123_457..]);
    assert!(download_bytes(b, &f, data.len() as u64).await.is_empty());
    let e = b.stat(&f).await.unwrap();
    assert_eq!((e.name.as_str(), e.kind, e.size, e.is_link), ("file.bin", EntryKind::File, data.len() as u64, false));
    assert!(e.modified.is_some());
    b.mkdir(&format!("{d}/sub")).await.unwrap();
    upload_bytes(b, &format!("{d}/empty"), b"").await;
    #[cfg(unix)]
    {
        let ld = local_base.join("dir");
        std::os::unix::fs::symlink("file.bin", ld.join("link-to-file")).unwrap();
        std::os::unix::fs::symlink(ld.join("sub"), ld.join("link-to-dir")).unwrap();
        std::os::unix::fs::symlink("nowhere", ld.join("broken")).unwrap();
    }
    #[cfg(not(unix))]
    let _ = local_base;
    let mut list = b.list(&d).await.unwrap();
    list.sort_by(|a, b| a.name.cmp(&b.name));
    let names: Vec<&str> = list.iter().map(|e| e.name.as_str()).collect();
    if cfg!(unix) {
        assert_eq!(names, ["broken", "empty", "file.bin", "link-to-dir", "link-to-file", "sub"]);
    } else {
        assert_eq!(names, ["empty", "file.bin", "sub"]);
    }
    let get = |n: &str| list.iter().find(|e| e.name == n).unwrap().clone();
    assert_eq!((get("file.bin").kind, get("file.bin").size), (EntryKind::File, data.len() as u64));
    assert_eq!((get("sub").kind, get("sub").is_link), (EntryKind::Dir, false));
    assert_eq!((get("empty").kind, get("empty").size), (EntryKind::File, 0));
    if cfg!(unix) {
        let lf = get("link-to-file");
        assert_eq!((lf.kind, lf.is_link, lf.size), (EntryKind::File, true, data.len() as u64));
        let target = lf.link_target.unwrap();
        assert!(target == "file.bin" || target.ends_with("/dir/file.bin"), "{target}");
        let ldir = get("link-to-dir");
        assert_eq!((ldir.kind, ldir.is_link), (EntryKind::Dir, true));
        assert!(ldir.link_target.unwrap().ends_with("sub"));
        let broken = get("broken");
        assert_eq!((broken.kind, broken.is_link), (EntryKind::Other, true));
        assert!(broken.link_target.unwrap().ends_with("nowhere"));
        let st = b.stat(&format!("{d}/link-to-dir")).await.unwrap();
        assert_eq!((st.kind, st.is_link), (EntryKind::Dir, true));
    }
    assert!(get("file.bin").mode.is_some());
    b.chmod(&f, 0o600).await.unwrap();
    if cfg!(unix) {
        assert_eq!(b.stat(&f).await.unwrap().mode, Some(0o600));
    }
    b.chmod(&f, 0o644).await.unwrap();
    if cfg!(unix) {
        assert_eq!(b.stat(&f).await.unwrap().mode, Some(0o644));
    }
    b.set_mtime(&f, 1_600_000_000).await.unwrap();
    assert_eq!(b.stat(&f).await.unwrap().modified, Some(1_600_000_000));
    let g = format!("{d}/renamed.bin");
    b.rename(&f, &g).await.unwrap();
    assert!(b.stat(&f).await.unwrap_err().is_not_found());
    assert_eq!(b.stat(&g).await.unwrap().size, data.len() as u64);
    let d2 = format!("{base}/dir2");
    b.rename(&d, &d2).await.unwrap();
    assert_eq!(b.stat(&d2).await.unwrap().kind, EntryKind::Dir);
    let g = format!("{d2}/renamed.bin");
    let missing = format!("{base}/missing");
    assert!(matches!(b.stat(&missing).await, Err(Error::NotFound(_))));
    assert!(matches!(b.list(&missing).await, Err(Error::NotFound(_))));
    let mut sink = Vec::new();
    assert!(matches!(b.download(&missing, 0, &mut sink, &mut |_| {}).await, Err(Error::NotFound(_))));
    let mut src: &[u8] = b"x";
    assert!(matches!(b.upload(&format!("{missing}/f"), 0, 1, &mut src, &mut |_| {}).await, Err(Error::NotFound(_))));
    assert!(matches!(b.remove_file(&missing).await, Err(Error::NotFound(_))));
    let not_empty = b.remove_dir(&d2).await.unwrap_err();
    assert!(!not_empty.is_not_found() && !not_empty.is_retryable(), "{not_empty:?}");
    b.remove_file(&g).await.unwrap();
    b.remove_dir(&format!("{d2}/sub")).await.unwrap_or_else(|e| panic!("{e}"));
    let left = if cfg!(unix) { 4 } else { 2 };
    assert!(remove_recursive(b.as_mut(), &d2).await.unwrap() >= left);
    assert!(b.stat(&d2).await.unwrap_err().is_not_found());
    assert!(b.upload_resume_offset(&g, 10).await.unwrap() == 0);
}

#[tokio::test]
#[cfg_attr(windows, ignore = "needs the OpenSSH sshd from /usr/sbin/sshd, which Windows lacks")]
async fn every_backend_operation_openssh() {
    let s = Sshd::start();
    let mut b = connect_sshd(&s).await;
    let home = b.home().await.unwrap();
    assert!(home.starts_with('/'));
    exercise(&mut b, &remote(&s.data), &s.data).await;
    b.close().await.unwrap();
}

#[tokio::test]
#[cfg_attr(windows, ignore = "needs the OpenSSH sshd from /usr/sbin/sshd, which Windows lacks")]
async fn many_directories_are_listed_in_one_go_and_in_order() {
    let s = Sshd::start();
    let mut b = connect_sshd(&s).await;
    let base = remote(&s.data);
    let mut dirs = Vec::new();
    for i in 0..40 {
        let d = s.data.join(format!("page-{i:02}"));
        std::fs::create_dir(&d).unwrap();
        for j in 0..i % 3 {
            std::fs::write(d.join(format!("f{j}.html")), b"x").unwrap();
        }
        dirs.push(format!("{base}/page-{i:02}"));
    }
    dirs.insert(7, format!("{base}/missing"));
    let got = b.list_many(&dirs).await;
    assert_eq!(got.len(), dirs.len());
    for (k, r) in got.iter().enumerate() {
        if k == 7 {
            assert!(r.as_ref().is_err_and(|e| e.is_not_found()), "{r:?}");
            continue;
        }
        let i = if k < 7 { k } else { k - 1 };
        let mut names: Vec<String> = r.as_ref().unwrap().iter().map(|e| e.name.clone()).collect();
        names.sort();
        let want: Vec<String> = (0..i % 3).map(|j| format!("f{j}.html")).collect();
        assert_eq!(names, want, "{}", dirs[k]);
    }
    b.close().await.unwrap();
}

#[tokio::test]
async fn every_backend_operation_asyncssh() {
    let s = AsyncSshServer::start(PasswordMode::Password);
    let t = trusting(s.known_hosts_line());
    let mut b = wherry_sftp::connect(&password_site(&s, AuthKind::Password, Some(&s.password)), &t.ctx).await.unwrap();
    assert_eq!(b.home().await.unwrap(), "/");
    std::fs::create_dir(s.root.join("work")).unwrap();
    exercise(&mut b, "/work", &s.root.join("work")).await;
    b.close().await.unwrap();
}

#[tokio::test]
#[cfg_attr(windows, ignore = "needs the OpenSSH sshd from /usr/sbin/sshd, which Windows lacks")]
async fn checksum_via_exec() {
    let s = Sshd::start();
    let mut b = connect_sshd(&s).await;
    let data = pseudo_random(2_000_000, 11);
    let p = format!("{}/it's a file.bin", remote(&s.data));
    upload_bytes(&mut b, &p, &data).await;
    assert_eq!(b.caps().checksum, Some(HashKind::Sha256));
    let sum = b.checksum(&p).await.unwrap().expect("sha256sum or shasum over exec");
    assert_eq!(sum.kind, HashKind::Sha256);
    assert_eq!(sum.hex, sha256(&data));
    let start = Instant::now();
    assert_eq!(b.checksum(&format!("{}/missing", remote(&s.data))).await.unwrap(), None);
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(b.caps().checksum, Some(HashKind::Sha256));
    let again = b.checksum(&p).await.unwrap().unwrap();
    assert_eq!(again.hex, sha256(&data));
}

#[tokio::test]
async fn checksum_unavailable_is_none_and_fast() {
    let s = AsyncSshServer::start(PasswordMode::Password);
    let t = trusting(s.known_hosts_line());
    let mut b = wherry_sftp::connect(&password_site(&s, AuthKind::Password, Some(&s.password)), &t.ctx).await.unwrap();
    upload_bytes(&mut b, "/f", b"hello").await;
    let start = Instant::now();
    assert_eq!(b.checksum("/f").await.unwrap(), None);
    assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    assert_eq!(b.caps().checksum, None);
    let start = Instant::now();
    assert_eq!(b.checksum("/f").await.unwrap(), None);
    assert!(start.elapsed() < Duration::from_millis(500));
}

#[tokio::test]
async fn checksum_via_check_file_extension() {
    let s = AsyncSshServer::start_with(AsyncSshOptions {
        mode: PasswordMode::Password,
        check_file: true,
        ..AsyncSshOptions::default()
    });
    let t = trusting(s.known_hosts_line());
    let mut b = wherry_sftp::connect(&password_site(&s, AuthKind::Password, Some(&s.password)), &t.ctx).await.unwrap();
    assert_eq!(b.caps().checksum, Some(HashKind::Sha256));
    let data = pseudo_random(1_500_000, 5);
    upload_bytes(&mut b, "/f.bin", &data).await;
    let sum = b.checksum("/f.bin").await.unwrap().expect("check-file-name");
    assert_eq!(sum.hex, sha256(&data));
    assert_eq!(b.checksum("/missing").await.unwrap(), None);
}

#[tokio::test]
async fn short_reads_are_reassembled() {
    let s = AsyncSshServer::start_with(AsyncSshOptions {
        mode: PasswordMode::Password,
        limits: false,
        max_read: Some(20_000),
        ..AsyncSshOptions::default()
    });
    let t = trusting(s.known_hosts_line());
    let mut b = wherry_sftp::connect(&password_site(&s, AuthKind::Password, Some(&s.password)), &t.ctx).await.unwrap();
    let data = pseudo_random(3_000_017, 21);
    std::fs::write(s.root.join("clamped.bin"), &data).unwrap();
    for (name, len, offset) in [
        ("clamped.bin", data.len(), 0),
        ("clamped.bin", data.len(), 1_234_567),
        ("small.bin", 19_999, 0),
        ("exact.bin", 40_000, 0),
        ("chunk.bin", 65_536, 0),
        ("chunk-plus.bin", 65_537, 100),
        ("empty.bin", 0, 0),
    ] {
        std::fs::write(s.root.join(name), &data[..len]).unwrap();
        let got = download_bytes(&mut b, &format!("/{name}"), offset as u64).await;
        assert_eq!((got.len(), sha256(&got)), (len - offset, sha256(&data[offset..len])), "{name} from {offset}");
    }
    let log: String = t.ctx.log.since(0).iter().map(|l| l.text.clone() + "\n").collect();
    assert!(log.contains("64 KiB reads"), "{log}");
}
